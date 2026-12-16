//! What a panel shows for one conversation, as one JSON document.

use crate::app::App;
use collab_storage::Result;
use serde_json::{Value, json};

/// Build the snapshot of a thread. A thread nothing is known about yet gives an empty snapshot
/// rather than an error: the panel may be opened before the first message.
pub fn build(app: &App, thread_id: &str) -> Result<Value> {
    let settings = app.store.settings()?;
    let thread = app.store.thread(thread_id)?;
    let events = app.store.event_count(thread_id)?;
    Ok(json!({
        "version": thread.as_ref().map(|t| t.version).unwrap_or(-1),
        "setup_complete": settings.setup_complete(),
        "known": thread.is_some(),
        "events": events,
        "last_event_ms": thread.as_ref().map(|t| t.last_event_ms),
        "paused": thread.as_ref().is_some_and(|t| t.paused),
    }))
}
