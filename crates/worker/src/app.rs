//! What the worker holds while it runs.

use crate::history::{HistorySource, HostHistory};
use crate::token::Tokens;
use collab_core::util::now_ms;
use collab_ipc::RpcError;
use collab_platform::Paths;
use collab_platform::creds::CredentialStore;
use collab_providers::Provider;
use collab_storage::{Store, StoreError};
use collab_supervision::model::Models;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use tokio::sync::{Notify, watch};

/// What the worker has been told about the host application.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostFacts {
    /// The `codex` executable that runs the conversations; history is read through it.
    #[serde(default)]
    pub codex_path: Option<String>,
    #[serde(default)]
    pub codex_home: Option<String>,
    #[serde(default)]
    pub client_version: Option<String>,
}

/// Money set aside for model calls that are under way, in US dollars.
#[derive(Debug, Default)]
pub struct Reserved {
    pub total: f64,
    pub by_thread: HashMap<String, f64>,
}

/// Which conversations are being worked on. One task per conversation at a time.
#[derive(Debug, Default)]
pub(crate) struct Lanes {
    pub running: HashSet<String>,
    /// Something happened while the conversation was being worked on: look again afterwards.
    pub again: HashSet<String>,
}

/// The parts of the worker that reach outside the process. Tests put their own in.
pub struct Parts {
    pub creds: Box<dyn CredentialStore>,
    pub history: Box<dyn HistorySource>,
    /// Stands in for the model services when set.
    pub models: Option<Arc<dyn Models>>,
}

impl Parts {
    pub fn real(paths: &Paths) -> Parts {
        Parts { creds: collab_platform::creds::default_store(paths), history: Box::new(HostHistory::default()), models: None }
    }
}

pub struct App {
    pub paths: Paths,
    pub store: Store,
    pub tokens: Tokens,
    pub started_ms: i64,
    pub creds: Box<dyn CredentialStore>,
    pub history: Box<dyn HistorySource>,
    pub models: Option<Arc<dyn Models>>,
    host: Mutex<HostFacts>,
    /// Signalled whenever something a panel shows may have changed.
    pub changed: Notify,
    shutdown: watch::Sender<bool>,
    me: Weak<App>,
    pub(crate) lanes: Mutex<Lanes>,
    /// A submit can retire turns outside their lane. It must not split the id check
    /// from the writes that publish a model result. Never held during a host or model call.
    pub(crate) publication: Mutex<()>,
    /// When a panel last asked for each conversation (Unix ms). What the assistant is doing right
    /// now is only followed while somebody is looking.
    pub(crate) watched: Mutex<HashMap<String, i64>>,
    pub(crate) reserved: Mutex<Reserved>,
    pub(crate) providers: Mutex<HashMap<String, Arc<Provider>>>,
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl App {
    pub fn new(paths: Paths, store: Store) -> Result<(Arc<App>, watch::Receiver<bool>), StoreError> {
        let parts = Parts::real(&paths);
        App::with(paths, store, parts)
    }

    pub fn with(paths: Paths, store: Store, parts: Parts) -> Result<(Arc<App>, watch::Receiver<bool>), StoreError> {
        let tokens = Tokens::load(&store)?;
        let host = store.get_value::<HostFacts>("host")?.unwrap_or_default();
        let (shutdown, shutdown_rx) = watch::channel(false);
        let app = Arc::new_cyclic(|me| App {
            paths,
            store,
            tokens,
            started_ms: now_ms(),
            creds: parts.creds,
            history: parts.history,
            models: parts.models,
            host: Mutex::new(host),
            changed: Notify::new(),
            shutdown,
            me: me.clone(),
            lanes: Mutex::new(Lanes::default()),
            publication: Mutex::new(()),
            watched: Mutex::new(HashMap::new()),
            reserved: Mutex::new(Reserved::default()),
            providers: Mutex::new(HashMap::new()),
        });
        Ok((app, shutdown_rx))
    }

    /// The worker itself, for work that outlives the request that started it.
    pub fn shared(&self) -> Option<Arc<App>> {
        self.me.upgrade()
    }

    pub fn host(&self) -> HostFacts {
        lock(&self.host).clone()
    }

    /// Merge what a caller reported about the host. Known facts are kept when a caller does not
    /// know them (the command hook, for one, cannot see which `codex` started it).
    pub fn note_host(&self, reported: &Value) {
        let Ok(reported) = serde_json::from_value::<HostFacts>(reported.clone()) else { return };
        let mut host = lock(&self.host);
        let merged = HostFacts {
            codex_path: reported.codex_path.or_else(|| host.codex_path.clone()),
            codex_home: reported.codex_home.or_else(|| host.codex_home.clone()),
            client_version: reported.client_version.or_else(|| host.client_version.clone()),
        };
        if merged != *host {
            *host = merged;
            if let Err(e) = self.store.set_value("host", &*host) {
                collab_platform::warn!("could not remember the host facts: {e}");
            }
        }
    }

    pub fn request_shutdown(&self) {
        let _ = self.shutdown.send(true);
    }

    pub fn shutting_down(&self) -> bool {
        *self.shutdown.borrow()
    }

    /// Tell waiting panels to look again.
    pub fn touch(&self) {
        self.changed.notify_waiters();
    }
}

/// Database failures reach a caller as an internal error; the detail goes to the log.
pub fn db(e: StoreError) -> RpcError {
    collab_platform::error!("database: {e}");
    RpcError::internal("本机数据库出错，详情见日志")
}
