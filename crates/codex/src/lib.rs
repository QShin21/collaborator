//! Read-only access to app-server history and its on-disk fallback.

mod convert;
mod hooks;
mod process;
mod protocol;
mod rollout;

pub use hooks::{HookInfo, HookTrust, list_hooks};
pub use protocol::{Connection, Connector};
pub use rollout::read_rollout;

use collab_core::transcript::ThreadSnapshot;
use process::AppServer;
use protocol::Client;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub const PAGE_SIZE: u32 = 50;
pub const MAX_TURNS: usize = 5000;
pub const MAX_OUTPUT_CHARS: usize = 4000;

pub struct ReaderConfig {
    pub codex_path: PathBuf,
    pub codex_home: Option<PathBuf>,
    pub request_timeout: Duration,
    pub idle_shutdown: Duration,
}

impl ReaderConfig {
    pub fn new(codex_path: impl Into<PathBuf>, codex_home: Option<PathBuf>) -> ReaderConfig {
        ReaderConfig { codex_path: codex_path.into(), codex_home, request_timeout: Duration::from_secs(15), idle_shutdown: Duration::from_secs(120) }
    }
}

/// Clones share one lazily started app-server.
#[derive(Clone)]
pub struct HistoryReader {
    client: Arc<Client>,
}

impl protocol::Session {
    async fn read_meta(&self, thread_id: &str) -> Result<ThreadSnapshot, HistoryError> {
        let result = self.call("thread/read", json!({ "threadId": thread_id })).await?;
        convert::thread(&result["thread"])
    }
}

impl HistoryReader {
    pub fn new(config: ReaderConfig) -> HistoryReader {
        let server = AppServer { path: config.codex_path, home: config.codex_home, plugins: false };
        Self::with_connector(Arc::new(server), config.request_timeout, config.idle_shutdown)
    }

    pub fn with_connector(connector: Arc<dyn Connector>, request_timeout: Duration, idle_shutdown: Duration) -> HistoryReader {
        HistoryReader { client: Arc::new(Client::new(connector, request_timeout, idle_shutdown)) }
    }

    /// The metadata request omits turns even when the host includes them.
    pub async fn read_meta(&self, thread_id: &str) -> Result<ThreadSnapshot, HistoryError> {
        self.client.session().read_meta(thread_id).await
    }

    /// Returns all pages in chronological order or fails the entire read.
    pub async fn read_thread(&self, thread_id: &str) -> Result<ThreadSnapshot, HistoryError> {
        // Never splice pages from a replacement connection into an interrupted read.
        let session = self.client.session();
        let mut snapshot = session.read_meta(thread_id).await?;
        let mut params = json!({ "threadId": thread_id, "itemsView": "full", "sortDirection": "asc", "limit": PAGE_SIZE, "deferImages": true });
        let mut cursors = HashSet::new();
        let mut count = 0;
        loop {
            let result = session.call("thread/turns/list", params.clone()).await?;
            let data = result["data"].as_array().ok_or_else(|| HistoryError::Protocol("expected an array of turns".into()))?;
            // Count host turns before folding compactions. Even empty pages must not loop forever.
            count += data.len();
            if count > MAX_TURNS || (count == MAX_TURNS && !result["nextCursor"].is_null()) {
                return Err(HistoryError::Protocol("turn limit exceeded".into()));
            }
            for raw in data {
                convert::append_turn(&mut snapshot.turns, convert::turn(raw)?, convert::array(&raw["items"]).len());
            }
            match &result["nextCursor"] {
                Value::Null => return Ok(snapshot),
                Value::String(cursor) if cursors.len() < MAX_TURNS && cursors.insert(cursor.clone()) => params["cursor"] = cursor.clone().into(),
                _ => return Err(HistoryError::Protocol("invalid or repeated turn cursor".into())),
            }
        }
    }

    pub async fn shutdown(&self) {
        self.client.shutdown().await;
    }

    pub fn is_running(&self) -> bool {
        self.client.is_running()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HistoryError {
    #[error("could not start codex: {0}")]
    Spawn(String),
    #[error("app-server request timed out")]
    Timeout,
    #[error("app-server disconnected")]
    Disconnected,
    #[error("thread not found")]
    ThreadNotFound,
    #[error("app-server error {code}: {message}")]
    Server { code: i64, message: String },
    #[error("invalid history data: {0}")]
    Protocol(String),
    #[error("could not read rollout: {0}")]
    Io(String),
    #[error("unsupported rollout: {0}")]
    Unsupported(String),
    #[error("incomplete rollout: {0}")]
    Incomplete(String),
}

impl HistoryError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Spawn(_) => "spawn",
            Self::Timeout => "timeout",
            Self::Disconnected => "disconnected",
            Self::ThreadNotFound => "thread_not_found",
            Self::Server { .. } => "server",
            Self::Protocol(_) => "protocol",
            Self::Io(_) => "io",
            Self::Unsupported(_) => "unsupported",
            Self::Incomplete(_) => "incomplete",
        }
    }

    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Timeout | Self::Disconnected | Self::ThreadNotFound)
    }
}
