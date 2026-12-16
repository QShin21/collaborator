//! The pending queue: hook events that arrived while the worker was not reachable.
//!
//! The MCP server and the command-hook entry point write one small file per event; the worker
//! reads and deletes them when it starts and whenever it is told there is something waiting.
//! Files are written under a temporary name and renamed, so the worker never sees half a file.

use collab_core::event::{Delivery, HookEnvelope};
use collab_core::util::random_hex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Events older than this are dropped instead of replayed: the conversation has moved on and the
/// worker reconciles from the host's history anyway.
const MAX_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// A queue this long means the worker has been unable to start for a long time; stop growing it.
const MAX_FILES: usize = 2000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingEvent {
    pub envelope: HookEnvelope,
    /// What the sender knew about the host (path of the `codex` executable, its home directory).
    #[serde(default)]
    pub host: Value,
}

/// Write one event to the queue. Failing to write is not fatal for the caller: the worker
/// reconciles from the host's history, and the event only speeds that up.
pub fn write(dir: &Path, envelope: &HookEnvelope, host: &Value) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    if std::fs::read_dir(dir)?.count() >= MAX_FILES {
        return Err(std::io::Error::other("待处理队列已满"));
    }
    let name = format!("{:013}-{}.json", envelope.received_at_ms.max(0), random_hex(6));
    let tmp = dir.join(format!("{name}.tmp"));
    let path = dir.join(&name);
    let body = serde_json::to_vec(&PendingEvent { envelope: envelope.clone(), host: host.clone() })?;
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Read and remove everything in the queue, oldest first. Unreadable and outdated files are
/// removed without being returned. Events come back marked as replayed from the queue.
pub fn drain(dir: &Path, now_ms: i64) -> Vec<PendingEvent> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = Vec::new();
    for path in entries.flatten().map(|e| e.path()) {
        match path.extension().and_then(|x| x.to_str()) {
            Some("json") => files.push(path),
            // A writer that died between writing and renaming leaves its temporary file behind.
            Some("tmp") if modified_long_ago(&path) => {
                let _ = std::fs::remove_file(&path);
            }
            _ => {}
        }
    }
    files.sort();
    let mut events = Vec::new();
    for path in files {
        let parsed = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice::<PendingEvent>(&bytes).ok());
        let _ = std::fs::remove_file(&path);
        if let Some(mut event) = parsed
            && now_ms - event.envelope.received_at_ms <= MAX_AGE_MS
        {
            event.envelope.delivery = Delivery::Queue;
            events.push(event);
        }
    }
    events
}

fn modified_long_ago(path: &Path) -> bool {
    let age = std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    age.is_some_and(|a| a > std::time::Duration::from_secs(3600))
}

/// How many events are waiting.
pub fn len(dir: &Path) -> usize {
    std::fs::read_dir(dir).map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")).count()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use collab_core::event::HookEvent;
    use serde_json::json;

    fn envelope(thread: &str, at: i64) -> HookEnvelope {
        HookEnvelope {
            thread_id: thread.into(),
            session_id: None,
            received_at_ms: at,
            delivery: Delivery::McpTool,
            agent_id: None,
            event: HookEvent::Stop { turn_id: "t".into(), last_assistant_message: None, stop_hook_active: false },
        }
    }

    #[test]
    fn events_come_back_oldest_first_marked_as_replayed_and_are_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("pending");
        write(&dir, &envelope("b", 2_000), &json!({ "codex_path": "/x/codex" })).unwrap();
        write(&dir, &envelope("a", 1_000), &Value::Null).unwrap();
        assert_eq!(len(&dir), 2);
        let events = drain(&dir, 3_000);
        assert_eq!(events.iter().map(|e| e.envelope.thread_id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert!(events.iter().all(|e| e.envelope.delivery == Delivery::Queue));
        assert_eq!(events[1].host["codex_path"], "/x/codex");
        assert_eq!(len(&dir), 0);
        assert!(drain(&dir, 3_000).is_empty());
    }

    #[test]
    fn broken_half_written_and_outdated_files_are_dropped() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::write(dir.join("0000000000001-aaaa.json"), b"{not json").unwrap();
        std::fs::write(dir.join("0000000000002-bbbb.json.tmp"), b"{}").unwrap();
        write(&dir, &envelope("old", 1_000), &Value::Null).unwrap();
        write(&dir, &envelope("new", MAX_AGE_MS + 5_000), &Value::Null).unwrap();
        let events = drain(&dir, MAX_AGE_MS + 6_000);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].envelope.thread_id, "new");
        assert!(dir.join("0000000000002-bbbb.json.tmp").exists(), "a file still being written is left alone");
        assert_eq!(len(&dir), 0);
    }

    #[test]
    fn a_missing_directory_is_an_empty_queue() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(drain(&tmp.path().join("nope"), 0).is_empty());
        assert_eq!(len(&tmp.path().join("nope")), 0);
    }
}
