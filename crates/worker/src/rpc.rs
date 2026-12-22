//! The worker's side of the local protocol: which method does what.

use crate::app::{App, db};
use crate::{giveback, home, intake, panel, snapshot};
use collab_ipc::{Handler, Request, RpcError};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// The longest a snapshot request is held open waiting for something to change.
const MAX_WAIT: Duration = Duration::from_secs(25);

impl Handler for App {
    async fn handle(&self, request: Request) -> Result<Value, RpcError> {
        let params = &request.params;
        match request.method.as_str() {
            "hook" => intake::hook(self, params).await,
            "gate_wait" => giveback::gate_wait(self, params).await,
            "health" => home::health(self, params).await,
            "panel.open" => open_panel(self, params),
            "panel.snapshot" => wait_for_snapshot(self, params).await,
            "panel.review_detail" => panel::review_detail(self, params),
            "panel.decide" => panel::decide(self, params),
            "panel.deliver" => panel::deliver(self, params),
            "panel.edit_goal" => panel::edit_goal(self, params),
            "panel.ask" => panel::ask(self, params),
            "panel.convene" => panel::convene(self, params),
            "panel.pause" => panel::pause(self, params),
            "panel.supervise" => panel::supervise(self, params),
            "panel.clear_data" => panel::clear_data(self, params),
            "home.open" | "home.overview" => home::overview(self, params),
            "home.settings_read" => home::settings_read(self),
            "home.settings_update" => home::settings_update(self, params),
            "home.models" => home::models(self, params).await,
            "home.open_settings" => home::open_settings(self),
            // From the key window, which runs on this machine and is not reachable from the host.
            "settings.connections" => home::connections(self, params),
            "shutdown" => {
                collab_platform::info!("shutdown requested by {}", request.client);
                self.request_shutdown();
                Ok(json!({}))
            }
            other => Err(RpcError::not_found(format!("后台进程不认识这个请求：{other}"))),
        }
    }
}

/// The thread a panel request is about.
///
/// The panel proves which conversation it belongs to with the token it was given when it was
/// opened. When the host also stamps the call with a thread id, the two must agree.
pub fn panel_thread(app: &App, params: &Value) -> Result<String, RpcError> {
    let host_thread = params.get("host_thread_id").and_then(Value::as_str).filter(|s| !s.is_empty());
    let token = params.get("args").and_then(|a| a.get("token")).and_then(Value::as_str).unwrap_or_default();
    let Some(thread_id) = app.tokens.verify(token) else {
        return Err(RpcError::new("bad_token", "没能确认这个面板对应哪条对话，所以不显示任何内容。"));
    };
    match host_thread {
        Some(stamped) if stamped != thread_id => Err(RpcError::new("thread_mismatch", "没能确认这个面板对应哪条对话，所以不显示任何内容。")),
        _ => Ok(thread_id),
    }
}

/// The entry tool: the host opened the panel inside a conversation.
fn open_panel(app: &App, params: &Value) -> Result<Value, RpcError> {
    if let Some(host) = params.get("host") {
        app.note_host(host);
    }
    let Some(thread_id) = params.get("host_thread_id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        // Without the host's stamp there is no way to know the conversation, and the panel
        // must not guess or ask.
        return Err(RpcError::new("no_thread", "没能确认这个面板对应哪条对话，所以不显示任何内容。"));
    };
    app.note_watched(thread_id);
    // The conversation may have moved on while no worker was running to hear of it.
    app.kick(thread_id);
    Ok(json!({ "token": app.tokens.issue(thread_id), "snapshot": snapshot::build(app, thread_id).map_err(db)? }))
}

/// Answer with the thread's current snapshot; when the caller already has that version, wait a
/// while for a newer one first.
async fn wait_for_snapshot(app: &App, params: &Value) -> Result<Value, RpcError> {
    let thread_id = panel_thread(app, params)?;
    app.note_watched(&thread_id);
    app.follow_running(&thread_id);
    let args = params.get("args").cloned().unwrap_or(Value::Null);
    let known = args.get("known_version").and_then(Value::as_i64);
    let wait = Duration::from_millis(args.get("wait_ms").and_then(Value::as_u64).unwrap_or(0)).min(MAX_WAIT);
    let deadline = Instant::now() + wait;
    loop {
        // A panel that is waiting here is still looking.
        app.note_watched(&thread_id);
        // Register for the signal before looking, so a change in between is not missed.
        let changed = app.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let version = app.store.thread_version(&thread_id).map_err(db)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if known != Some(version) || remaining.is_zero() || app.shutting_down() {
            break;
        }
        let _ = tokio::time::timeout(remaining, changed).await;
    }
    let snapshot = snapshot::build(app, &thread_id).map_err(db)?;
    if known == snapshot.get("version").and_then(Value::as_i64) {
        return Ok(json!({ "unchanged": true, "version": known }));
    }
    Ok(json!({ "snapshot": snapshot }))
}
