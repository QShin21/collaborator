//! Taking in hook events.
//!
//! An event is written down first. Only feedback on a new prompt needs to verify the history
//! before answering. The thread's own task asks the reviewers afterwards.

use crate::app::{App, db, lock};
use crate::giveback;
use crate::sync::{LAG_MS, Scope, stored_scope};
use collab_core::event::{HookEnvelope, HookEvent, HookOutput};
use collab_core::settings::Settings;
use collab_core::text::truncate_chars;
use collab_ipc::RpcError;
use collab_storage::{Notice, ThreadMeta, ThreadRow, ThreadSeed};
use serde_json::{Value, json};

/// The longest piece of hook text kept with an event. The full text stays in the host's history.
const MAX_EVENT_TEXT: usize = 32_000;

/// The `hook` method of the local protocol.
pub async fn hook(app: &App, params: &Value) -> Result<Value, RpcError> {
    let envelope: HookEnvelope =
        serde_json::from_value(params.get("envelope").cloned().unwrap_or(Value::Null)).map_err(|e| RpcError::bad_params(format!("事件格式不对：{e}")))?;
    if let Some(host) = params.get("host") {
        app.note_host(host);
    }
    if envelope.is_subagent() {
        return Ok(json!({ "output": HookOutput::default() }));
    }
    let settings = app.store.settings().map_err(db)?;
    let thread = record(app, &settings, &envelope)?;
    let answer = answer(app, &settings, &envelope, &thread).await?;
    // Everything slow is done by the thread's own task, from what was just written down.
    app.kick(&envelope.thread_id);
    app.touch();
    Ok(answer)
}

/// Take in an event that was queued while no worker was running. It is written down like any
/// other; nothing is answered, because the host stopped waiting for an answer long ago.
pub fn replay(app: &App, envelope: &HookEnvelope, host: &Value) -> Result<(), RpcError> {
    app.note_host(host);
    if envelope.is_subagent() {
        return Ok(());
    }
    let settings = app.store.settings().map_err(db)?;
    record(app, &settings, envelope)?;
    app.kick(&envelope.thread_id);
    app.touch();
    Ok(())
}

/// Write an event down and bring the thread's row up to date.
pub fn record(app: &App, settings: &Settings, envelope: &HookEnvelope) -> Result<ThreadRow, RpcError> {
    // An event from the queue can arrive after newer ones. It is kept, but it does not get to
    // turn back the thread's picture of what is running now.
    let before = app.store.thread(&envelope.thread_id).map_err(db)?;
    let late = before.as_ref().is_some_and(|thread| envelope.received_at_ms < thread.last_event_ms);
    let cwd = match &envelope.event {
        HookEvent::SessionStart { cwd, .. } => cwd.as_deref(),
        _ => None,
    };
    let host = app.host();
    let seed = ThreadSeed {
        thread_id: &envelope.thread_id,
        session_id: envelope.session_id.as_deref(),
        cwd,
        codex_home: host.codex_home.as_deref(),
        now_ms: envelope.received_at_ms,
    };
    let (mut thread, created) = app.store.touch_thread(&seed).map_err(db)?;
    let delivery = serde_json::to_value(envelope.delivery).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    // A conversation in a directory the user excluded is not read, and what its events carry of
    // it is not kept either. That the events happened is still recorded.
    let excluded = thread.cwd.as_deref().is_some_and(|cwd| settings.is_excluded(cwd));
    let keep_text = !excluded;
    // It can leave the directory. What was said in there stays unsent, also when another excluded
    // directory it goes to is freed. The host has begun the turn this event is from a little earlier.
    let left = before.as_ref().filter(|before| before.cwd != thread.cwd && before.may_be_excluded(settings));
    let left = left.map(|before| (before.last_event_ms + 1).min(envelope.received_at_ms).max(envelope.received_at_ms - LAG_MS));
    // PostCompact may omit the id. Only a live event can safely inherit the active turn.
    let turn_id = match &envelope.event {
        HookEvent::PostCompact { .. } if !late => envelope.event.turn_id().or(thread.extra.active_turn.as_deref()),
        event => event.turn_id(),
    };
    app.store
        .add_event(&envelope.thread_id, envelope.event.name(), turn_id, envelope.received_at_ms, &delivery, &detail(&envelope.event, keep_text))
        .map_err(db)?;

    let at = envelope.received_at_ms;
    let updated = app.store.update_extra(&envelope.thread_id, |extra| {
        if excluded {
            extra.excluded_until_ms = extra.excluded_until_ms.max(at + 1);
        }
        if let Some(until) = left {
            extra.private_until_ms = extra.private_until_ms.max(until);
        }
        match &envelope.event {
            HookEvent::SessionStart { transcript_path, model, .. } => {
                if transcript_path.is_some() {
                    extra.transcript_path = transcript_path.clone();
                }
                if model.is_some() {
                    extra.model = model.clone();
                }
            }
            HookEvent::UserPromptSubmit { turn_id, .. } if !late => {
                extra.active_turn = Some(turn_id.clone()).filter(|t| !t.is_empty());
                extra.active_since_ms = Some(at);
                extra.now_doing = None;
                extra.gate_phase = None;
                extra.gate_since_ms = None;
            }
            HookEvent::Stop { .. } | HookEvent::Interrupt { .. } if !late => {
                extra.active_turn = None;
                extra.active_since_ms = None;
                extra.now_doing = None;
                if matches!(envelope.event, HookEvent::Interrupt { .. }) {
                    extra.gate_phase = None;
                    extra.gate_since_ms = None;
                }
            }
            _ => {}
        }
    });
    if let Some(extra) = updated.map_err(db)? {
        thread.extra = extra;
    }
    if created {
        collab_platform::info!("new thread registered ({})", envelope.event.name());
    }
    Ok(thread)
}

fn detail(event: &HookEvent, keep_text: bool) -> Value {
    match event {
        HookEvent::SessionStart { source, cwd, model, transcript_path } => {
            json!({ "source": source, "cwd": cwd, "model": model, "transcript_path": transcript_path })
        }
        HookEvent::UserPromptSubmit { prompt, .. } => {
            json!({ "prompt": keep_text.then(|| truncate_chars(prompt, MAX_EVENT_TEXT)), "chars": prompt.chars().count() })
        }
        HookEvent::Stop { last_assistant_message, stop_hook_active, .. } => json!({
            "last_assistant_message": last_assistant_message.as_deref().filter(|_| keep_text).map(|m| truncate_chars(m, MAX_EVENT_TEXT)),
            "stop_hook_active": stop_hook_active,
        }),
        HookEvent::Interrupt { .. } => json!({}),
        HookEvent::PostCompact { trigger, .. } => json!({ "trigger": trigger }),
    }
}

/// Only a history that includes this submit can prove that older messages are gone.
/// A slow or lagging reader must leave the usual relay intact.
async fn reconcile_submit(app: &App, thread: &ThreadRow, turn_id: &str) -> Option<u32> {
    let history = app.history.read(thread, &app.host()).await.ok()?;
    let number = history.turn_number(turn_id)?;
    let keep: Vec<_> = history.turns.iter().map(|turn| turn.id.as_str()).collect();
    let _publishing = lock(&app.publication);
    // The next message may have come in during a slow read that does not have it yet.
    let events = app.store.events(&thread.thread_id, 16).ok()?;
    if events.iter().rfind(|event| event.name == "UserPromptSubmit")?.turn_id.as_deref() != Some(turn_id) {
        return None;
    }
    // The lane may have caught up while this read was in flight.
    if let Ok(Some(row)) = app.store.turn(&thread.thread_id, turn_id) {
        return Some(row.number);
    }
    match app.store.drop_turns_except(&thread.thread_id, &keep) {
        Ok(0) => {}
        Ok(_) => {
            // The lane will record the new turn. Until then the old tail must not make
            // advice on the retained turns look too old to relay. Never zero, though: that
            // would tell the panel that the conversation has not begun.
            let meta = ThreadMeta { origin: thread.origin, turns_seen: Some((number - 1).max(1)), ..Default::default() };
            if let Err(e) = app.store.set_thread_meta(&thread.thread_id, &meta) {
                collab_platform::error!("thread facts could not be saved: {e}");
            }
        }
        Err(e) => collab_platform::error!("turn records could not be tidied: {e}"),
    }
    Some(number)
}

/// What the host is told in return. Lines for the chat are only given on the two events where
/// the user is looking at the conversation: sending a message and the end of a turn.
async fn answer(app: &App, settings: &Settings, envelope: &HookEnvelope, thread: &ThreadRow) -> Result<Value, RpcError> {
    let mut output = HookOutput::default();
    match &envelope.event {
        HookEvent::UserPromptSubmit { prompt, turn_id } => {
            let id = &thread.thread_id;
            giveback::settle_drafts(app, id, prompt, envelope.received_at_ms);
            // SessionStart can have reconciled this turn already. A follow-up in a
            // running turn also uses its existing number.
            let mut number = app.store.turn(id, turn_id).map_err(db)?.map(|row| row.number);
            let before = |number: Option<u32>, thread: &ThreadRow| number.map_or(thread.turns_seen, |n| n - 1);
            // A rewrite of the last relay's message can make its attachments due again.
            let waiting = app.store.has_pending_notices(id).map_err(db)?
                || giveback::pending_relay(app, settings, thread, before(number, thread)).is_some()
                || match thread.extra.last_relay_round {
                    Some(round) if settings.auto_relay => app.store.round(round).map_err(db)?.is_some_and(|r| r.turn_number >= thread.turns_seen),
                    _ => false,
                };
            if number.is_none() && thread.turns_seen > 0 && matches!(stored_scope(settings, thread), Scope::Ready | Scope::Paused) {
                if waiting {
                    // The user is waiting too: stay well within the four-second hook deadline.
                    let read = reconcile_submit(app, thread, turn_id);
                    number = tokio::time::timeout(std::time::Duration::from_millis(500), read).await.ok().flatten();
                }
                if number.is_none()
                    && app.busy_with(id)
                    && let Some(app) = app.shared()
                {
                    let (thread, turn_id) = (thread.clone(), turn_id.clone());
                    tokio::spawn(async move {
                        reconcile_submit(&app, &thread, &turn_id).await;
                        app.touch();
                    });
                }
            }
            if !waiting {
                return Ok(json!({ "output": output }));
            }
            let _publishing = lock(&app.publication);
            let settings = app.store.settings().map_err(db)?;
            if number.is_none() {
                number = app.store.turn(id, turn_id).map_err(db)?.map(|row| row.number);
            }
            if let Some(thread) = app.store.thread(id).map_err(db)?
                && let Some(pending) = giveback::pending_relay(app, &settings, &thread, before(number, &thread))
            {
                let turn = number.unwrap_or(thread.turns_seen + 1);
                output.additional_context = Some(giveback::relay(app, &settings, &thread, turn_id, turn, pending, envelope.received_at_ms));
            }
        }
        HookEvent::Stop { turn_id, stop_hook_active, .. }
            if giveback::gate_wanted(app, settings, thread, turn_id, *stop_hook_active, envelope.received_at_ms) =>
        {
            // The caller comes back with `gate_wait`; the lines for the chat are given then.
            return Ok(json!({ "output": output, "gate_wait_ms": giveback::GATE_WAIT_MS }));
        }
        _ => {}
    }
    if matches!(envelope.event, HookEvent::UserPromptSubmit { .. } | HookEvent::Stop { .. }) {
        let notices = app.store.take_notices(&envelope.thread_id, envelope.received_at_ms).map_err(db)?;
        output.system_message = merge_notices(&notices);
    }
    Ok(json!({ "output": output }))
}

/// One thing to mention is shown as written. Several at the same moment become one line built
/// from their short forms: `Collaborator：方向可能偏离；有 1 件事需要你决定。详情见 Collaborator 面板。`
pub fn merge_notices(notices: &[Notice]) -> Option<String> {
    match notices {
        [] => None,
        [one] => Some(one.text.clone()),
        many => {
            let parts: Vec<&str> = many.iter().map(|n| n.short.trim()).filter(|p| !p.is_empty()).collect();
            Some(format!("Collaborator：{}。详情见 Collaborator 面板。", parts.join("；")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use collab_core::event::Delivery;
    use collab_platform::Paths;
    use collab_storage::Store;

    fn app() -> (std::sync::Arc<App>, tempfile::TempDir) {
        let tmp = tempfile::tempdir().unwrap();
        let (app, _rx) = App::new(Paths::at(tmp.path()), Store::open_in_memory().unwrap()).unwrap();
        (app, tmp)
    }

    fn params(thread: &str, at: i64, event: HookEvent) -> Value {
        let envelope =
            HookEnvelope { thread_id: thread.into(), session_id: Some(thread.into()), received_at_ms: at, delivery: Delivery::McpTool, agent_id: None, event };
        json!({ "envelope": envelope, "host": { "codex_path": "/opt/codex", "codex_home": "/home/u/.codex", "client_version": "0.178.0" } })
    }

    #[tokio::test]
    async fn events_register_the_thread_and_follow_the_running_turn() {
        let (app, _tmp) = app();
        let start = HookEvent::SessionStart {
            source: "startup".into(),
            cwd: Some("/work/app".into()),
            model: Some("gpt-x".into()),
            transcript_path: Some("/h/s.jsonl".into()),
        };
        assert_eq!(hook(&app, &params("th-1", 100, start)).await.unwrap(), json!({ "output": {} }));
        hook(&app, &params("th-1", 200, HookEvent::UserPromptSubmit { turn_id: "turn-1".into(), prompt: "把导入改成断点续传".into() })).await.unwrap();
        let thread = app.store.thread("th-1").unwrap().unwrap();
        assert_eq!(thread.cwd.as_deref(), Some("/work/app"));
        assert_eq!(thread.codex_home.as_deref(), Some("/home/u/.codex"));
        assert_eq!(thread.extra.transcript_path.as_deref(), Some("/h/s.jsonl"));
        assert_eq!((thread.extra.active_turn.as_deref(), thread.extra.active_since_ms), (Some("turn-1"), Some(200)));
        assert_eq!(thread.send_from_turn, None, "nothing may be sent for a thread until consent decides");
        hook(&app, &params("th-1", 300, HookEvent::Stop { turn_id: "turn-1".into(), last_assistant_message: Some("好了".into()), stop_hook_active: false }))
            .await
            .unwrap();
        let thread = app.store.thread("th-1").unwrap().unwrap();
        assert_eq!(thread.extra.active_turn, None);
        let events = app.store.events("th-1", 10).unwrap();
        assert_eq!(events.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["SessionStart", "UserPromptSubmit", "Stop"]);
        assert_eq!(events[1].detail["prompt"], "把导入改成断点续传");
        assert_eq!(events[1].turn_id.as_deref(), Some("turn-1"));
        assert_eq!(events[2].delivery, "mcp_tool");
        assert_eq!(app.host().codex_path.as_deref(), Some("/opt/codex"));
    }

    #[tokio::test]
    async fn a_late_event_from_the_queue_is_kept_without_turning_the_thread_back() {
        let (app, _tmp) = app();
        let notice = Notice::new("Collaborator：有 1 件事需要你决定。详情见 Collaborator 面板。", "有 1 件事需要你决定");
        app.store.add_notice("th-1", "decision:1", &notice, 1).unwrap();
        // The second turn's events arrived directly; the first turn's were still in the queue.
        hook(&app, &params("th-1", 500, HookEvent::Interrupt { turn_id: "turn-2".into() })).await.unwrap();
        hook(&app, &params("th-1", 600, HookEvent::UserPromptSubmit { turn_id: "turn-3".into(), prompt: "接着做".into() })).await.unwrap();
        let shown = app.store.has_notice("th-1", "decision:1").unwrap();
        let queued =
            |at, event| HookEnvelope { thread_id: "th-1".into(), session_id: None, received_at_ms: at, delivery: Delivery::Queue, agent_id: None, event };
        replay(&app, &queued(100, HookEvent::UserPromptSubmit { turn_id: "turn-1".into(), prompt: "第一轮".into() }), &json!({})).unwrap();
        replay(&app, &queued(200, HookEvent::Stop { turn_id: "turn-1".into(), last_assistant_message: None, stop_hook_active: false }), &json!({})).unwrap();
        let thread = app.store.thread("th-1").unwrap().unwrap();
        assert_eq!(thread.extra.active_turn.as_deref(), Some("turn-3"), "the running turn is still the newest one");
        assert_eq!(thread.last_event_ms, 600);
        assert_eq!(app.store.event_count("th-1").unwrap(), 4);
        assert_eq!(app.store.has_notice("th-1", "decision:1").unwrap(), shown, "a replayed event shows nothing and uses nothing up");
        assert_eq!(app.host().codex_path.as_deref(), Some("/opt/codex"), "an empty host record does not erase what is known");
    }

    #[tokio::test]
    async fn events_of_sub_agents_are_not_collected() {
        let (app, _tmp) = app();
        hook(&app, &params("parent", 1, HookEvent::UserPromptSubmit { turn_id: "t1".into(), prompt: "分头去查".into() })).await.unwrap();
        // Over the MCP hook the sub-agent has its own thread id but its parent's session id.
        let mut by_session = HookEnvelope {
            thread_id: "child".into(),
            session_id: Some("parent".into()),
            received_at_ms: 2,
            delivery: Delivery::McpTool,
            agent_id: None,
            event: HookEvent::UserPromptSubmit { turn_id: "c1".into(), prompt: "子任务".into() },
        };
        assert_eq!(hook(&app, &json!({ "envelope": by_session })).await.unwrap(), json!({ "output": {} }));
        // Over the command hook the host names the agent.
        by_session.session_id = None;
        by_session.agent_id = Some("child".into());
        by_session.delivery = Delivery::Queue;
        replay(&app, &by_session, &json!({})).unwrap();
        assert_eq!(app.store.thread_count().unwrap(), 1);
        assert!(app.store.thread("child").unwrap().is_none());
        assert_eq!(app.store.event_count("parent").unwrap(), 1, "nothing of the sub-agent lands on its parent");
        assert_eq!(app.store.thread("parent").unwrap().unwrap().extra.active_turn.as_deref(), Some("t1"));
    }

    #[tokio::test]
    async fn two_threads_never_share_rows() {
        let (app, _tmp) = app();
        hook(&app, &params("th-a", 1, HookEvent::UserPromptSubmit { turn_id: "t1".into(), prompt: "甲".into() })).await.unwrap();
        hook(&app, &params("th-b", 2, HookEvent::UserPromptSubmit { turn_id: "t1".into(), prompt: "乙".into() })).await.unwrap();
        hook(&app, &params("th-a", 3, HookEvent::Stop { turn_id: "t1".into(), last_assistant_message: None, stop_hook_active: false })).await.unwrap();
        assert_eq!(app.store.event_count("th-a").unwrap(), 2);
        assert_eq!(app.store.event_count("th-b").unwrap(), 1);
        assert_eq!(app.store.events("th-b", 5).unwrap()[0].detail["prompt"], "乙");
        assert!(app.store.thread("th-b").unwrap().unwrap().extra.active_turn.is_some());
    }

    #[tokio::test]
    async fn queued_lines_are_shown_once_and_only_when_the_user_is_looking() {
        let (app, _tmp) = app();
        let notice = Notice::new("Collaborator：Claude 认为方向可能偏离：优化查询不在目标里。详情见 Collaborator 面板。", "方向可能偏离");
        app.store.add_notice("th-1", "direction:3", &notice, 1).unwrap();
        let quiet = hook(&app, &params("th-1", 2, HookEvent::Interrupt { turn_id: "t".into() })).await.unwrap();
        assert_eq!(quiet, json!({ "output": {} }));
        let shown =
            hook(&app, &params("th-1", 3, HookEvent::Stop { turn_id: "t".into(), last_assistant_message: None, stop_hook_active: false })).await.unwrap();
        assert!(shown["output"]["system_message"].as_str().unwrap().contains("方向可能偏离"));
        let again = hook(&app, &params("th-1", 4, HookEvent::UserPromptSubmit { turn_id: "t2".into(), prompt: "继续".into() })).await.unwrap();
        assert_eq!(again, json!({ "output": {} }));
    }

    #[test]
    fn several_lines_become_one() {
        assert_eq!(merge_notices(&[]), None);
        let direction = Notice::new("Collaborator：Claude 和 Gemini 都认为方向可能偏离：优化查询不在目标里。详情见 Collaborator 面板。", "方向可能偏离");
        let decide = Notice::new("Collaborator：评审有结论了，有 1 件事需要你决定。详情见 Collaborator 面板。", "有 1 件事需要你决定");
        assert_eq!(merge_notices(std::slice::from_ref(&decide)).unwrap(), decide.text);
        assert_eq!(merge_notices(&[direction, decide]).unwrap(), "Collaborator：方向可能偏离；有 1 件事需要你决定。详情见 Collaborator 面板。");
    }

    #[tokio::test]
    async fn a_malformed_event_is_refused() {
        let (app, _tmp) = app();
        let err = hook(&app, &json!({ "envelope": { "thread_id": "x" } })).await.unwrap_err();
        assert_eq!(err.code, "bad_params");
    }
}
