//! Reading a conversation from the host.
//!
//! The first choice is a second app-server of the host's own `codex`, which reads the
//! conversation the way the host does. When that cannot be used, the host's record of the
//! conversation on disk is read instead.

use crate::app::{HostFacts, lock};
use collab_codex::{HistoryError, HistoryReader, ReaderConfig, read_rollout};
use collab_core::transcript::ThreadSnapshot;
use collab_storage::ThreadRow;
use collab_supervision::model::BoxFuture;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryFailure {
    /// A stable short code: `no_codex`, `spawn`, `timeout`, `thread_not_found`, …
    pub code: String,
    /// Detail for the log.
    pub message: String,
}

impl HistoryFailure {
    pub fn new(code: &str, message: impl Into<String>) -> HistoryFailure {
        HistoryFailure { code: code.to_string(), message: message.into() }
    }

    /// The sentence the panel shows.
    pub fn reason(&self) -> &'static str {
        reason_for(&self.code)
    }
}

pub fn reason_for(code: &str) -> &'static str {
    match code {
        "no_codex" => "没有找到 ChatGPT 桌面应用自带的 codex，所以读不到这条对话的内容。",
        "spawn" => "没能启动 codex 来读取这条对话的内容。",
        "timeout" | "disconnected" => "读取这条对话的内容超时了。",
        "thread_not_found" => "宿主里找不到这条对话的记录。",
        _ => "暂时读不到这条对话的内容。",
    }
}

pub trait HistorySource: Send + Sync {
    /// The whole conversation as the host has it now.
    fn read<'a>(&'a self, thread: &'a ThreadRow, host: &'a HostFacts) -> BoxFuture<'a, Result<ThreadSnapshot, HistoryFailure>>;

    /// What the host says about the conversation (its directory, where it came from) without
    /// any of its content. The snapshot has no turns.
    fn meta<'a>(&'a self, thread: &'a ThreadRow, host: &'a HostFacts) -> BoxFuture<'a, Result<ThreadSnapshot, HistoryFailure>>;
}

/// The real thing.
#[derive(Default)]
pub struct HostHistory {
    /// One reader (and one app-server process) per `codex` and data directory.
    readers: Mutex<HashMap<(PathBuf, Option<PathBuf>), HistoryReader>>,
}

impl HostHistory {
    fn reader(&self, codex: PathBuf, home: Option<PathBuf>) -> HistoryReader {
        lock(&self.readers).entry((codex.clone(), home.clone())).or_insert_with(|| HistoryReader::new(ReaderConfig::new(codex, home))).clone()
    }
}

pub(crate) fn codex_path(host: &HostFacts) -> Option<PathBuf> {
    host.codex_path.as_deref().map(PathBuf::from).filter(|path| path.is_file()).or_else(|| collab_platform::process::codex_candidates().into_iter().next())
}

impl HistorySource for HostHistory {
    fn read<'a>(&'a self, thread: &'a ThreadRow, host: &'a HostFacts) -> BoxFuture<'a, Result<ThreadSnapshot, HistoryFailure>> {
        Box::pin(async move {
            let home = thread.codex_home.clone().or_else(|| host.codex_home.clone()).map(PathBuf::from);
            let first: HistoryFailure = match codex_path(host) {
                Some(codex) => {
                    let reader = self.reader(codex, home);
                    let mut attempt = reader.read_thread(&thread.thread_id).await;
                    if attempt.as_ref().is_err_and(HistoryError::is_transient) {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        attempt = reader.read_thread(&thread.thread_id).await;
                    }
                    match attempt {
                        Ok(snapshot) => return Ok(snapshot),
                        Err(e) => HistoryFailure::new(e.code(), e.to_string()),
                    }
                }
                None => HistoryFailure::new("no_codex", "no codex executable is known"),
            };
            // The host's own record on disk.
            let Some(path) = thread.extra.transcript_path.clone().map(PathBuf::from) else { return Err(first) };
            match tokio::task::spawn_blocking(move || read_rollout(&path)).await {
                Ok(Ok(mut snapshot)) => {
                    collab_platform::warn!("history was read from the record on disk ({})", first.code);
                    if snapshot.thread_id.is_empty() {
                        snapshot.thread_id = thread.thread_id.clone();
                    }
                    Ok(snapshot)
                }
                Ok(Err(e)) => {
                    collab_platform::warn!("the record on disk could not be used either: {}", e.code());
                    Err(first)
                }
                Err(_) => Err(first),
            }
        })
    }

    fn meta<'a>(&'a self, thread: &'a ThreadRow, host: &'a HostFacts) -> BoxFuture<'a, Result<ThreadSnapshot, HistoryFailure>> {
        Box::pin(async move {
            let home = thread.codex_home.clone().or_else(|| host.codex_home.clone()).map(PathBuf::from);
            let Some(codex) = codex_path(host) else { return Err(HistoryFailure::new("no_codex", "no codex executable is known")) };
            self.reader(codex, home).read_meta(&thread.thread_id).await.map_err(|e| HistoryFailure::new(e.code(), e.to_string()))
        })
    }
}

/// A conversation source for tests: what it holds is what is read.
#[cfg(test)]
#[derive(Default)]
pub struct ScriptedHistory {
    pub threads: Mutex<HashMap<String, Result<ThreadSnapshot, HistoryFailure>>>,
    pub reads: std::sync::atomic::AtomicUsize,
    pub hold_next: Mutex<Option<std::sync::Arc<tokio::sync::Notify>>>,
}

#[cfg(test)]
impl ScriptedHistory {
    pub fn set(&self, thread_id: &str, snapshot: ThreadSnapshot) {
        lock(&self.threads).insert(thread_id.to_string(), Ok(snapshot));
    }

    pub fn fail(&self, thread_id: &str, code: &str) {
        lock(&self.threads).insert(thread_id.to_string(), Err(HistoryFailure::new(code, "scripted")));
    }
}

#[cfg(test)]
impl HistorySource for std::sync::Arc<ScriptedHistory> {
    fn read<'a>(&'a self, thread: &'a ThreadRow, _host: &'a HostFacts) -> BoxFuture<'a, Result<ThreadSnapshot, HistoryFailure>> {
        Box::pin(async move {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let hold = lock(&self.hold_next).take();
            if let Some(release) = hold {
                release.notified().await;
            }
            lock(&self.threads).get(&thread.thread_id).cloned().unwrap_or_else(|| Err(HistoryFailure::new("thread_not_found", "no such scripted thread")))
        })
    }

    fn meta<'a>(&'a self, thread: &'a ThreadRow, _host: &'a HostFacts) -> BoxFuture<'a, Result<ThreadSnapshot, HistoryFailure>> {
        Box::pin(async move {
            let found =
                lock(&self.threads).get(&thread.thread_id).cloned().unwrap_or_else(|| Err(HistoryFailure::new("thread_not_found", "no such scripted thread")));
            found.map(|snapshot| ThreadSnapshot { turns: Vec::new(), ..snapshot })
        })
    }
}
