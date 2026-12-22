//! What goes back into the conversation without the user pressing anything: the reviewers'
//! remarks attached to the user's next message, and the end of a turn held until it is checked.

use crate::app::{App, db, lock};
use crate::intake::merge_notices;
use crate::models;
use crate::publish::{log_db, tell};
use crate::sync::{Scope, stored_scope};
use collab_core::event::HookOutput;
use collab_core::review::NextStep;
use collab_core::settings::Settings;
use collab_core::state::Verdict;
use collab_core::text::{normalize, truncate_chars};
use collab_core::util::now_ms;
use collab_ipc::RpcError;
use collab_storage::{AdviceRow, ThreadRow, s};
use collab_supervision::check::Checked;
use collab_supervision::deliver::{self, Lang};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// How long the end of a turn waits for its check. The host gives the hook 75 seconds.
pub(crate) const GATE_WAIT_MS: u64 = 60_000;
/// A safety net on top of "once per user turn".
const MAX_BLOCKS_PER_HOUR: usize = 6;
const HOUR_MS: i64 = 60 * 60 * 1000;

pub(crate) fn lang_of(thread: &ThreadRow) -> Lang {
    match thread.extra.lang.as_deref() {
        Some("en") => Lang::En,
        _ => Lang::Zh,
    }
}

/// Whether a message the user sent carries a text the panel put into the composer. The user may
/// have edited around it, so only its beginning is looked for.
fn mentions(prompt: &str, text: &str) -> bool {
    let wanted: String = normalize(text).chars().take(40).collect();
    let wanted = wanted.trim_end_matches(['。', '.', '；', ';', '，', ',', '：', ':', ' ', '…']);
    !wanted.is_empty() && normalize(prompt).contains(wanted)
}

/// The user sent a message: what was waiting in the composer either went out with it or did not.
pub(crate) fn settle_drafts(app: &App, thread_id: &str, prompt: &str, now: i64) {
    for advice in app.store.live_advice(thread_id).unwrap_or_default().iter().filter(|a| a.state == s::ADVICE_DRAFTED) {
        if mentions(prompt, &advice.text) {
            log_db("advice could not be updated", app.store.set_advice_state(advice.id, s::ADVICE_SENT, now));
        }
    }
    for decision in app.store.live_decisions(thread_id).unwrap_or_default().iter().filter(|d| d.status == s::DECISION_DRAFTED) {
        let label = decision.chosen.and_then(|i| decision.options.get(i)).map(|o| o.label.as_str()).unwrap_or_default();
        // A decision that did not go out stays on record, and is not passed on behind the user's back.
        let status = if mentions(prompt, label) { s::DECISION_SENT } else { s::DECISION_RECORDED };
        // It keeps the time the user made it: the message that carried it began the turn after
        // that, which is the turn the assistant is expected to act on it in.
        log_db("a decision could not be updated", app.store.set_decision(decision.id, status, decision.chosen, decision.decided_ms.unwrap_or(now)));
    }
}

/// The direction verdict that stands for a conversation: the newest check's, unless the strong
/// models have looked at that turn (or a later one) since.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Standing {
    pub verdict: Verdict,
    pub reason: String,
    pub turn: u32,
    pub goal_version: u32,
    /// The review the verdict comes from; `None` when it is a check's.
    pub round_id: Option<i64>,
    /// The advice row that carries a review's conclusion.
    pub conclusion_id: Option<i64>,
    pub conclusion_new: bool,
    pub differs: bool,
}

fn verdict_of(text: &str) -> Option<Verdict> {
    serde_json::from_value(Value::String(text.to_string())).ok()
}

pub(crate) fn last_check(app: &App, thread_id: &str) -> Option<(Checked, u32)> {
    let row = app.store.last_checked_turn(thread_id).ok().flatten()?;
    let checked: Checked = serde_json::from_value(row.merged?).ok()?;
    Some((checked, row.goal_version))
}

pub(crate) fn standing(app: &App, thread_id: &str) -> Option<Standing> {
    let check = last_check(app, thread_id);
    let conclusion = app.store.last_conclusion(thread_id).ok().flatten();
    let from_review = conclusion.and_then(|row| {
        let round = app.store.round(row.round_id?).ok()??;
        let turn = app.store.turn_by_number(thread_id, row.turn_number).ok()??;
        if !round.applies_to(&turn) {
            return None;
        }
        let verdict = verdict_of(&row.basis)?;
        let newer_check = check.as_ref().is_some_and(|(checked, version)| checked.turn > row.turn_number || *version > row.goal_version);
        (!newer_check).then(|| Standing {
            verdict,
            reason: row.text,
            turn: row.turn_number,
            goal_version: row.goal_version,
            round_id: row.round_id,
            conclusion_id: Some(row.id),
            conclusion_new: row.state == s::ADVICE_NEW,
            differs: false,
        })
    });
    from_review.or_else(|| {
        let (checked, goal_version) = check?;
        Some(Standing {
            verdict: checked.verdict,
            reason: checked.reason().to_string(),
            turn: checked.turn,
            goal_version,
            round_id: None,
            conclusion_id: None,
            conclusion_new: false,
            differs: checked.differs,
        })
    })
}

pub(crate) struct PendingRelay {
    relayed: deliver::RelayText,
    ids: Vec<i64>,
    told_turn: u32,
}

/// Work out whether there is anything to attach before waiting for the host's history.
/// `before` counts the turns before this message, which may already be on record itself.
pub(crate) fn pending_relay(app: &App, settings: &Settings, thread: &ThreadRow, before: u32) -> Option<PendingRelay> {
    if !settings.auto_relay || stored_scope(settings, thread) != Scope::Ready {
        return None;
    }
    let thread_id = thread.thread_id.as_str();
    let version = thread.state.goal_version();
    // Only what was said about the last turn or two: older remarks are about a conversation that
    // has moved on.
    let recent_from = before.saturating_sub(1);
    let advice = app.store.live_advice(thread_id).ok()?;
    let fresh = |a: &&AdviceRow| a.state == s::ADVICE_NEW && a.goal_version == version && a.turn_number >= recent_from;

    let standing = standing(app, thread_id).filter(|st| (!st.verdict.is_ok() || st.conclusion_new) && st.goal_version == version && st.turn >= recent_from);
    let direction = standing.filter(|st| match st.conclusion_id {
        Some(_) => st.conclusion_new,
        None => st.turn > thread.extra.relayed_check_turn,
    });

    // What a check suggested is only worth interrupting for when the direction is off; what a
    // review concluded is always passed on.
    let steps: Vec<&AdviceRow> =
        advice.iter().filter(fresh).filter(|a| a.kind == s::ADVICE_NEXT_STEP && (a.round_id.is_some() || direction.is_some())).collect();
    let rework: Vec<&AdviceRow> = advice.iter().filter(fresh).filter(|a| a.kind == s::ADVICE_REWORK).collect();
    let next_steps: Vec<NextStep> = steps.iter().map(|a| NextStep { text: a.text.clone(), done_when: a.done_when.clone(), basis: a.basis.clone() }).collect();
    let rework_texts: Vec<String> = rework.iter().map(|a| a.text.clone()).collect();
    let reason = direction.as_ref().map(|st| st.reason.as_str()).unwrap_or_default();
    // Everything here was checked against the conversation when it was stored.
    let source = advice.iter().map(|a| format!("{}\n{}\n{}", a.text, a.done_when, a.basis)).collect::<Vec<_>>().join("\n");
    let items =
        deliver::Relay { verdict: direction.as_ref().map(|st| st.verdict).unwrap_or(Verdict::OnTrack), reason, next_steps: &next_steps, rework: &rework_texts };
    let relayed = if direction.as_ref().is_some_and(|st| st.conclusion_new) {
        deliver::relay_review(&items, lang_of(thread), &source)?
    } else {
        deliver::relay(&items, lang_of(thread), &source)?
    };

    let mut ids: Vec<i64> = steps.iter().chain(&rework).map(|a| a.id).collect();
    ids.extend(direction.as_ref().and_then(|st| st.conclusion_id));
    Some(PendingRelay { relayed, ids, told_turn: direction.as_ref().map(|st| st.turn).unwrap_or(0) })
}

pub(crate) fn relay(app: &App, settings: &Settings, thread: &ThreadRow, turn_id: &str, turn: u32, pending: PendingRelay, now: i64) -> String {
    let PendingRelay { relayed, ids, told_turn } = pending;
    let thread_id = thread.thread_id.as_str();
    let version = thread.state.goal_version();
    for id in &ids {
        log_db("advice could not be updated", app.store.set_advice_state(*id, s::ADVICE_RELAYED, now));
    }
    let summary = format!("已自动转达 {} 条意见", relayed.count);
    let round = log_db("a relay could not be recorded", app.store.add_round(thread_id, s::ROUND_KIND_RELAY, "relay", turn, version, "", now));
    if let Some(round) = round {
        let detail = json!({ "text": relayed.text, "advice_ids": ids, "count": relayed.count, "turn_id": turn_id, "check_turn": told_turn });
        log_db("a relay could not be recorded", app.store.finish_round(round, s::ROUND_DONE, &summary, &detail, now));
    }
    log_db(
        "thread facts could not be saved",
        app.store.update_extra(thread_id, |extra| {
            extra.last_relay_round = round.or(extra.last_relay_round);
            extra.relayed_check_turn = extra.relayed_check_turn.max(told_turn);
        }),
    );
    if !thread.relay_notified || settings.notify_every_relay {
        let key = format!("relay:{}", round.unwrap_or(now));
        tell(app, thread_id, &key, &deliver::notice_relay(relayed.count, !thread.relay_notified && !settings.notify_every_relay));
        log_db("thread facts could not be saved", app.store.set_relay_notified(thread_id));
    }
    relayed.text
}

/// A turn is ending: should its end wait for the check? When yes, the gate is marked as waiting
/// from the moment the event arrived.
pub(crate) fn gate_wanted(app: &App, settings: &Settings, thread: &ThreadRow, turn_id: &str, stop_hook_active: bool, at_ms: i64) -> bool {
    let extra = &thread.extra;
    let wanted = settings.auto_gate
        && !turn_id.is_empty()
        // The assistant is finishing the extra work the gate asked for: it is not sent back twice.
        && !stop_hook_active
        && extra.gate_last_turn.as_deref() != Some(turn_id)
        && stored_scope(settings, thread) == Scope::Ready
        && thread.send_from_turn.is_some()
        && extra.gate_blocks_ms.iter().filter(|at| at_ms - **at < HOUR_MS).count() < MAX_BLOCKS_PER_HOUR
        && models::exhausted(app, settings, &thread.thread_id, 0.0).is_none();
    if wanted {
        log_db(
            "thread facts could not be saved",
            app.store.update_extra(&thread.thread_id, |extra| {
                extra.gate_phase = Some("waiting".to_string());
                extra.gate_since_ms = Some(at_ms);
            }),
        );
    }
    wanted
}

fn notices(app: &App, thread_id: &str) -> Option<String> {
    merge_notices(&app.store.take_notices(thread_id, now_ms()).unwrap_or_default())
}

fn set_gate_phase(app: &App, thread_id: &str, phase: Option<&str>) {
    log_db(
        "thread facts could not be saved",
        app.store.update_extra(thread_id, |extra| {
            extra.gate_phase = phase.map(str::to_string);
            if phase.is_none() {
                extra.gate_since_ms = None;
            }
        }),
    );
}

/// The `gate_wait` method: hold the hook until the turn's check is in, then say whether the turn
/// may end. Only the per-turn check is waited for, never a review by the strong models.
pub(crate) async fn gate_wait(app: &App, params: &Value) -> Result<Value, RpcError> {
    let field = |name: &str| params.get(name).and_then(Value::as_str).unwrap_or_default().to_string();
    let (thread_id, turn_id) = (field("thread_id"), field("turn_id"));
    let wait = Duration::from_millis(params.get("wait_ms").and_then(Value::as_u64).unwrap_or(GATE_WAIT_MS).min(GATE_WAIT_MS));
    let Some(thread) = app.store.thread(&thread_id).map_err(db)? else { return Ok(json!(HookOutput::default())) };
    let since = thread.extra.gate_since_ms.unwrap_or(thread.last_event_ms);
    let deadline = Instant::now() + wait;
    let checked = loop {
        // Register for the signal before looking, so a change in between is not missed.
        let changed = app.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let row = app.store.turn(&thread_id, &turn_id).map_err(db)?;
        let settled = row.filter(|row| {
            matches!(row.check_status.as_str(), s::CHECK_DONE | s::CHECK_FAILED | s::CHECK_SKIPPED) && row.checked_ms.is_some_and(|at| at >= since)
        });
        if let Some(row) = settled {
            break Some(row);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        // Nobody is looking at the conversation any more: there will be no check to wait for.
        let idle = !lock(&app.lanes).running.contains(&thread_id);
        if remaining.is_zero() || idle || app.shutting_down() {
            break None;
        }
        let _ = tokio::time::timeout(remaining.min(Duration::from_millis(500)), changed).await;
    };

    let Some(row) = checked else {
        let timed_out = Instant::now() >= deadline;
        set_gate_phase(app, &thread_id, timed_out.then_some("timed_out"));
        app.touch();
        return Ok(json!(HookOutput { system_message: notices(app, &thread_id), ..Default::default() }));
    };
    let blocking =
        row.merged.as_ref().and_then(|merged| serde_json::from_value::<Checked>(merged.clone()).ok()).map(|checked| checked.blocking).unwrap_or_default();
    // The thread as it is now: the check has changed it since the event arrived.
    let thread = app.store.thread(&thread_id).map_err(db)?.unwrap_or(thread);
    // The user can pause or withdraw consent while the check is in flight.
    let settings = app.store.settings().map_err(db)?;
    let reason = if row.check_status == s::CHECK_DONE
        && app.store.turn_by_number(&thread_id, row.number).map_err(db)?.is_some_and(|latest| latest.turn_id == turn_id)
        && row.goal_version == thread.state.goal_version()
        && settings.auto_gate
        && stored_scope(&settings, &thread) == Scope::Ready
        && thread.extra.gate_phase.as_deref() == Some("waiting")
        && models::exhausted(app, &settings, &thread_id, 0.0).is_none()
    {
        deliver::gate(&blocking, lang_of(&thread), &blocking.join("\n"))
    } else {
        None
    };
    let Some(reason) = reason else {
        set_gate_phase(app, &thread_id, None);
        app.touch();
        return Ok(json!(HookOutput { system_message: notices(app, &thread_id), ..Default::default() }));
    };

    let now = now_ms();
    let first = blocking.first().map(|b| truncate_chars(b, 120)).unwrap_or_default();
    log_db(
        "thread facts could not be saved",
        app.store.update_extra(&thread_id, |extra| {
            extra.gate_last_turn = Some(turn_id.clone());
            extra.gate_blocks_ms.push(now);
            let keep_from = extra.gate_blocks_ms.len().saturating_sub(MAX_BLOCKS_PER_HOUR * 2);
            extra.gate_blocks_ms.drain(..keep_from);
            extra.gate_phase = Some("blocked".to_string());
            // The turn goes on.
            extra.active_turn = Some(turn_id.clone());
            extra.active_since_ms = extra.active_since_ms.or(Some(now));
            extra.now_doing = None;
        }),
    );
    if let Some(round) =
        log_db("a gate could not be recorded", app.store.add_round(&thread_id, s::ROUND_KIND_GATE, "gate", row.number, row.goal_version, "", now))
    {
        let detail = json!({ "text": reason, "blocking": blocking });
        log_db("a gate could not be recorded", app.store.finish_round(round, s::ROUND_DONE, &first, &detail, now));
    }
    tell(app, &thread_id, &format!("gate:{turn_id}"), &deliver::notice_gate(&first));
    app.touch();
    Ok(json!(HookOutput { system_message: notices(app, &thread_id), additional_context: None, block_reason: Some(reason) }))
}
