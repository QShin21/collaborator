//! What the worker holds while it runs.

use crate::token::Tokens;
use collab_core::util::now_ms;
use collab_ipc::RpcError;
use collab_platform::Paths;
use collab_storage::{Store, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Mutex;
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

pub struct App {
    pub paths: Paths,
    pub store: Store,
    pub tokens: Tokens,
    pub started_ms: i64,
    host: Mutex<HostFacts>,
    /// Signalled whenever something a panel shows may have changed.
    pub changed: Notify,
    shutdown: watch::Sender<bool>,
}

impl App {
    pub fn new(paths: Paths, store: Store) -> Result<(App, watch::Receiver<bool>), StoreError> {
        let tokens = Tokens::load(&store)?;
        let host = store.get_value::<HostFacts>("host")?.unwrap_or_default();
        let (shutdown, shutdown_rx) = watch::channel(false);
        let app = App { paths, store, tokens, started_ms: now_ms(), host: Mutex::new(host), changed: Notify::new(), shutdown };
        Ok((app, shutdown_rx))
    }

    pub fn host(&self) -> HostFacts {
        self.host.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Merge what a caller reported about the host. Known facts are kept when a caller does not
    /// know them (the command hook, for one, cannot see which `codex` started it).
    pub fn note_host(&self, reported: &Value) {
        let Ok(reported) = serde_json::from_value::<HostFacts>(reported.clone()) else { return };
        let mut host = self.host.lock().unwrap_or_else(|e| e.into_inner());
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
