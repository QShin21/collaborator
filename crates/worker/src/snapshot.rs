//! What a panel shows for one conversation, as one JSON document.
//!
//! The panel draws nothing it has to work out for itself: which verdict stands, what is stale,
//! what the status line says are all decided here, from what is stored. Nothing is read from
//! the host and no model is asked.

use crate::app::App;
use crate::giveback::{self, Standing, lang_of};
use crate::models;
use crate::panel::{RECORD_KINDS, round_line};
use crate::sync::{Scope, name_of, stored_scope};
use collab_core::review::{NextStep, Seat};
use collab_core::settings::Settings;
use collab_core::state::{Progress, TaskState, Verdict};
use collab_core::text::{one_line, truncate_chars};
use collab_core::util::now_ms;
use collab_storage::{AdviceRow, Result, RoundRow, ThreadRow, TurnRow, s};
use collab_supervision::check::Checked;
use collab_supervision::deliver;
use collab_supervision::model::reason_for;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const RECORDS_SHOWN: u32 = 20;
const TRAIL_SHOWN: usize = 16;
const DECIDED_SHOWN: usize = 5;

fn scope_note(scope: Scope, thread: Option<&ThreadRow>) -> &'static str {
    match scope {
        Scope::Ready => "",
        Scope::Unconfigured => "还没有配置监督模型。",
        Scope::Excluded => "这个项目在“不监督的项目”里，Collaborator 没有读取这条对话。",
        Scope::Cloud => "这条对话由云端协调，暂不支持监督。请换一条在本机运行的对话。",
        Scope::SubAgent => "这是 GPT 自己开的子任务，不单独监督。",
        Scope::Undecided => "这条对话开始于你开启监督之前，默认不监督。",
        Scope::Paused => "监督已暂停。暂停期间的消息不会发送给监督方，恢复后也不会自动补发。",
        Scope::Unreadable => crate::history::reason_for(thread.and_then(|thread| thread.extra.history_error.as_deref()).unwrap_or_default()),
    }
}

fn supervisors(names: &[(Seat, String)]) -> Vec<Value> {
    names.iter().map(|(seat, name)| json!({ "seat": seat, "name": name })).collect()
}

/// The yellow bars at the top: things that keep the reviewers from working.
fn banners(app: &App, settings: &Settings, thread_id: &str) -> Vec<Value> {
    let mut banners = Vec::new();
    match models::exhausted(app, settings, thread_id, 0.0) {
        Some(models::THREAD) => {
            banners.push(json!({ "code": "budget_thread", "text": "这条对话的评审预算已用完。调高对话预算后可继续检查。", "action": "raise_budget", "action_label": "调高上限" }))
        }
        Some(_) => banners.push(json!({ "code": "budget_daily", "text": "今天的评审预算已用完。明天恢复模型检查，本机仍会记录进展。", "action": "raise_budget", "action_label": "调高上限" })),
        None => {}
    }
    if settings.consent.agreed_at_ms.is_some() {
        for supervisor in settings.supervisors.iter().filter(|s| s.models_chosen() && !s.consented()) {
            let text = format!("{} 的服务地址改过，确认发送范围之前不会向它发送对话。", supervisor.display_name());
            banners.push(json!({ "code": "consent_needed", "seat": supervisor.seat, "text": text, "action": "confirm_scope", "action_label": "去确认" }));
        }
    }
    banners
}

fn working_turn(thread: &ThreadRow, what: &str) -> Option<u32> {
    thread.extra.working_on.as_deref()?.strip_prefix(what)?.strip_prefix(':')?.parse().ok()
}

/// The one status the third line shows.
fn status(scope: Scope, thread: &ThreadRow, turns: &[TurnRow]) -> Value {
    if scope == Scope::Paused {
        return json!({ "code": "paused", "text": "已暂停" });
    }
    if scope != Scope::Ready {
        return json!({ "code": scope.as_str(), "text": "" });
    }
    if let Some(turn) = working_turn(thread, "checking") {
        return json!({ "code": "checking", "turn": turn, "text": format!("正在检查第 {turn} 轮…") });
    }
    let last = turns.iter().rev().find(|row| matches!(row.check_status.as_str(), s::CHECK_DONE | s::CHECK_FAILED));
    match last {
        Some(row) if row.check_status == s::CHECK_FAILED => json!({ "code": "failed", "turn": row.number, "text": format!("第 {} 轮检查失败", row.number) }),
        Some(row) => {
            let at = row.checked_ms.unwrap_or(0);
            json!({ "code": "checked", "turn": row.number, "at_ms": at, "text": format!("第 {} 轮已检查 {}", row.number, collab_platform::time::local_hm(at)) })
        }
        None if turns.is_empty() && thread.turns_seen == 0 => json!({ "code": "no_content", "text": "" }),
        None => json!({ "code": "idle", "text": "" }),
    }
}

fn top(scope: Scope, thread: &ThreadRow, turns: &[TurnRow], standing: Option<&Standing>) -> Value {
    let version = thread.state.goal_version();
    let status = status(scope, thread, turns);
    // While a newer turn is being checked the older result stays, and says which turn it is of.
    let stale_note = match (standing, working_turn(thread, "checking")) {
        (Some(st), Some(checking)) if checking > st.turn => Some(format!("以下是第 {} 轮的评审结果，第 {checking} 轮正在检查", st.turn)),
        _ => None,
    };
    match standing {
        Some(st) => json!({
            "verdict": st.verdict,
            "label": st.verdict.label(),
            "turn": st.turn,
            "reason": st.reason,
            "differs": st.differs,
            "from_review": st.round_id,
            "stale": st.goal_version < version,
            "status": status,
            "stale_note": stale_note,
        }),
        None => json!({ "verdict": null, "label": "还没有判断", "status": status, "stale_note": stale_note }),
    }
}

fn trail_point(row: &TurnRow, review: Option<(Verdict, &str)>, standing: Option<&Standing>) -> Option<Value> {
    let turn = row.number;
    let checked;
    let (verdict, reason, reviewed) = match (review, row.check_status.as_str()) {
        (Some((verdict, reason)), _) => (Some(verdict), reason, true),
        (None, s::CHECK_FAILED) => (None, "", false),
        (None, s::CHECK_DONE) => {
            // Checked defaults a missing verdict to OnTrack. Old records must not invent a point.
            let merged = row.merged.as_ref()?;
            merged.get("verdict")?.as_str()?;
            checked = Checked::deserialize(merged).ok()?;
            if checked.turn != turn || !checked.answered() {
                return None;
            }
            (Some(checked.verdict), checked.reason(), false)
        }
        _ => return None,
    };
    // A round may be stored before its conclusion is published. When the verdicts
    // agree, keep the review's explanation even if its advice has already been retired.
    let (verdict, reason, reviewed) = match standing {
        Some(st) if st.turn == turn && (Some(st.verdict) != verdict || (!reviewed && st.round_id.is_some())) => {
            (Some(st.verdict), st.reason.as_str(), st.round_id.is_some())
        }
        _ => (verdict, reason, reviewed),
    };
    Some(json!({ "turn": turn, "verdict": verdict, "reason": truncate_chars(&one_line(reason), 80), "reviewed": reviewed }))
}

fn trail(turns: &[TurnRow], rounds: &[RoundRow], standing: Option<&Standing>) -> Vec<Value> {
    // Rounds arrive newest first. Even a failed synthesis has a fallback verdict in merged,
    // whereas a partial review can be a published conclusion from a single reviewer.
    let mut reviews = BTreeMap::new();
    for round in rounds {
        if round.kind != s::ROUND_KIND_REVIEW || !matches!(round.status.as_str(), s::ROUND_DONE | s::ROUND_PARTIAL) {
            continue;
        }
        // Use the last edit of this number without another database read.
        let Ok(index) = turns.binary_search_by_key(&round.turn_number, |row| row.number) else { continue };
        if !round.applies_to(&turns[index]) {
            continue;
        }
        let merged = &round.detail["review"]["merged"];
        if let Ok(verdict) = Verdict::deserialize(&merged["verdict"]) {
            reviews.entry(round.turn_number).or_insert((verdict, merged["conclusion"].as_str().unwrap_or_default()));
        }
    }

    // Count only the turns that make it onto the trail, so a run of skipped turns cannot push them out.
    let mut points: Vec<_> = turns.iter().rev().filter_map(|row| trail_point(row, reviews.get(&row.number).copied(), standing)).take(TRAIL_SHOWN).collect();
    points.reverse();
    points
}

fn decisions(app: &App, thread: &ThreadRow) -> Result<Vec<Value>> {
    let version = thread.state.goal_version();
    let live = app.store.live_decisions(&thread.thread_id)?;
    let (pending, decided): (Vec<_>, Vec<_>) = live.iter().partition(|d| d.status == s::DECISION_PENDING);
    let skip = decided.len().saturating_sub(DECIDED_SHOWN);
    Ok(pending
        .into_iter()
        .chain(decided.into_iter().skip(skip))
        .map(|d| {
            json!({
                "id": d.id,
                "kind": d.kind,
                "question": d.question,
                "options": d.options,
                "recommended": d.recommended,
                "why": d.why,
                "status": d.status,
                "chosen": d.chosen,
                "follow": d.follow,
                "round_id": d.round_id,
                "turn": d.turn_number,
                "stale": d.goal_version < version,
                "created_ms": d.created_ms,
                "decided_ms": d.decided_ms,
            })
        })
        .collect())
}

fn goal(thread: &ThreadRow) -> Value {
    let state: &TaskState = &thread.state;
    let Some(goal) = &state.goal else { return Value::Null };
    json!({
        "text": goal.text,
        "version": goal.version,
        "user_confirmed": goal.user_confirmed,
        "source_turn": goal.source_turn,
        "constraints": state.constraints.iter().map(|c| json!({ "text": c.text, "user_confirmed": c.user_confirmed })).collect::<Vec<_>>(),
        "acceptance": state.acceptance.iter().map(|a| json!({ "id": a.id, "text": a.text, "status": a.status, "evidence": a.evidence, "user_confirmed": a.user_confirmed })).collect::<Vec<_>>(),
        "changed_turn": thread.extra.goal_changed_turn,
        "history": state.goal_history.iter().map(|record| json!({ "text": record.goal.text, "version": record.goal.version, "replaced_turn": record.replaced_turn })).collect::<Vec<_>>(),
    })
}

fn progress(state: &TaskState) -> Vec<Value> {
    state.reported_done().iter().map(|m| json!({ "title": m.title, "status": m.status, "evidence": m.evidence, "turn": m.updated_turn })).collect()
}

fn activity(thread: &ThreadRow) -> Value {
    let extra = &thread.extra;
    let state = &thread.state;
    let titles = |status: Progress| state.milestones.iter().filter(|m| m.status == status).map(|m| m.title.clone()).collect::<Vec<_>>();
    let gate = extra.gate_phase.as_ref().map(|phase| {
        let text = match phase.as_str() {
            "waiting" => "正在核实本轮结果，GPT 暂未结束",
            "timed_out" => "评审未及时完成，本轮已结束。",
            "blocked" => "本轮已自动返工一次，不再继续拦截。",
            _ => "",
        };
        json!({ "phase": phase, "since_ms": extra.gate_since_ms, "text": text })
    });
    json!({
        "running": extra.active_turn.is_some(),
        "doing": extra.now_doing,
        "since_ms": extra.active_since_ms,
        "phases": titles(Progress::InProgress),
        "not_started": titles(Progress::Planned).len(),
        "gate": gate,
        "working_on": extra.working_on,
    })
}

/// The reviewers' own lines about the last turn that was checked.
fn direction(thread: &ThreadRow, names: &[(Seat, String)], check: Option<&(Checked, u32)>, rounds: &[RoundRow]) -> Value {
    let Some((checked, goal_version)) = check else { return Value::Null };
    let notes: Vec<Value> = checked
        .notes
        .iter()
        .map(|note| json!({ "seat": note.seat, "name": name_of(names, note.seat), "verdict": note.verdict, "label": note.verdict.label(), "reason": note.reason }))
        .collect();
    let failed: Vec<Value> =
        checked.failed.iter().map(|f| json!({ "seat": f.seat, "name": name_of(names, f.seat), "code": f.code, "reason": reason_for(&f.code) })).collect();
    let partial_note = match (checked.notes.as_slice(), checked.failed.as_slice()) {
        ([only], [down, ..]) => Some(format!("本轮仅有 {} 的检查结果，{} {}。", name_of(names, only.seat), name_of(names, down.seat), reason_for(&down.code))),
        _ => None,
    };
    let review = rounds
        .iter()
        .take(6)
        .find(|round| round.turn_number == checked.turn && round.goal_version >= *goal_version)
        .map(|round| json!({ "round_id": round.id, "status": round.status, "kind": round.kind }));
    json!({
        "turn": checked.turn,
        "notes": notes,
        "failed": failed,
        "differs": checked.differs,
        "missing": checked.missing,
        "concerns": checked.concerns.iter().map(|c| json!({ "seat": c.seat, "name": name_of(names, c.seat), "text": c.text })).collect::<Vec<_>>(),
        "blocking": checked.blocking,
        "review": review,
        "partial_note": partial_note,
        "stale": *goal_version < thread.state.goal_version(),
    })
}

fn source_label(names: &[(Seat, String)], seats: &[Seat]) -> String {
    match seats {
        [] => String::new(),
        [one] => name_of(names, *one),
        _ if names.len() == 2 => "两家都提了".to_string(),
        many => many.iter().map(|seat| name_of(names, *seat)).collect::<Vec<_>>().join("、"),
    }
}

fn advice(app: &App, thread: &ThreadRow, names: &[(Seat, String)], rows: &[AdviceRow]) -> Result<Value> {
    let version = thread.state.goal_version();
    let lang = lang_of(thread);
    // Only the newest batch of suggestions is shown; older ones were replaced or taken up.
    let newest = rows.iter().rev().find(|a| a.kind == s::ADVICE_NEXT_STEP).map(|a| (a.turn_number, a.round_id));
    let items: Vec<Value> = rows
        .iter()
        .filter(|a| a.kind == s::ADVICE_NEXT_STEP && Some((a.turn_number, a.round_id)) == newest)
        .map(|a| {
            let step = NextStep { text: a.text.clone(), done_when: a.done_when.clone(), basis: a.basis.clone() };
            let source = format!("{}\n{}\n{}", a.text, a.done_when, a.basis);
            json!({
                "id": a.id,
                "text": a.text,
                "done_when": a.done_when,
                "basis": a.basis,
                "seats": a.seats,
                "source": source_label(names, &a.seats),
                "state": a.state,
                "stale": a.goal_version < version,
                "turn": a.turn_number,
                "round_id": a.round_id,
                "preview": deliver::advice(&step, lang, &source),
            })
        })
        .collect();
    let newest_review = rows.iter().rev().find(|a| a.kind == s::ADVICE_REWORK).and_then(|a| a.round_id);
    let rework: Vec<Value> = rows
        .iter()
        .filter(|a| a.kind == s::ADVICE_REWORK && a.round_id == newest_review)
        .map(|a| json!({ "id": a.id, "text": a.text, "state": a.state, "stale": a.goal_version < version, "turn": a.turn_number, "round_id": a.round_id }))
        .collect();
    let last_relay = match thread.extra.last_relay_round {
        Some(id) => app
            .store
            .round(id)?
            .map(|round| json!({ "round_id": round.id, "turn": round.turn_number, "count": round.detail.get("count"), "text": round.summary })),
        None => None,
    };
    Ok(json!({ "items": items, "rework": rework, "last_relay": last_relay }))
}

/// The independent plans and their comparison with the assistant's, for the current goal.
fn plans(app: &App, thread: &ThreadRow) -> Result<Value> {
    let version = thread.state.goal_version();
    let rounds = app.store.current_rounds(&thread.thread_id, &[s::ROUND_KIND_PROPOSAL, s::ROUND_KIND_COMPARE], 12)?;
    let of_goal = |kind: &str| rounds.iter().find(|round| round.kind == kind && round.goal_version == version);
    let (proposal, compare) = (of_goal(s::ROUND_KIND_PROPOSAL), of_goal(s::ROUND_KIND_COMPARE));
    let state = match (proposal, compare) {
        (_, Some(round)) if round.status == s::ROUND_RUNNING => "comparing",
        (_, Some(round)) if round.status == s::ROUND_DONE => "compared",
        (Some(round), _) if round.status == s::ROUND_RUNNING => "planning",
        (Some(round), _) if matches!(round.status.as_str(), s::ROUND_DONE | s::ROUND_PARTIAL) => "proposed",
        (Some(_), _) | (_, Some(_)) => "failed",
        (None, None) => "none",
    };
    let done = compare.filter(|round| round.status == s::ROUND_DONE);
    Ok(json!({
        "state": state,
        "proposal_round": proposal.map(|round| round.id),
        "compare_round": compare.map(|round| round.id),
        "summary": done.or(proposal).map(|round| round.summary.clone()),
        "points": done.and_then(|round| round.detail.get("compared").and_then(|c| c.get("points")).cloned()),
    }))
}

fn asked(app: &App, thread: &ThreadRow, names: &[(Seat, String)]) -> Result<Value> {
    let Some(round) = app.store.rounds(&thread.thread_id, &[s::ROUND_KIND_ASK], None, 1)?.into_iter().next() else { return Ok(Value::Null) };
    let waiting = names.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>().join("、");
    let note = match round.status.as_str() {
        s::ROUND_RUNNING => Some(format!("正在问 {waiting}…")),
        s::ROUND_FAILED => Some("这次提问未能完成，请重试。".to_string()),
        _ => None,
    };
    // The page shows who could not answer and why; the record only has the seat and the code.
    let mut asked = round.detail.get("asked").cloned().unwrap_or(Value::Null);
    if let Some(failed) = asked.get_mut("failed").and_then(Value::as_array_mut) {
        for entry in failed {
            let seat = entry.get("seat").and_then(Value::as_u64).unwrap_or(0) as Seat;
            let reason = reason_for(entry.get("code").and_then(Value::as_str).unwrap_or_default());
            entry["name"] = json!(name_of(names, seat));
            entry["reason"] = json!(reason);
        }
    }
    Ok(json!({
        "round_id": round.id,
        "question": round.question,
        "status": round.status,
        "busy": round.status == s::ROUND_RUNNING,
        "note": note,
        "asked": asked,
        "created_ms": round.created_ms,
    }))
}

fn usage(app: &App, settings: &Settings, thread_id: &str, names: &[(Seat, String)]) -> Result<Value> {
    let today = app.store.spend_since(collab_platform::time::local_day_start_ms(now_ms()))?;
    let by_seat: Vec<Value> = app
        .store
        .usage_by_seat(thread_id)?
        .iter()
        .map(|u| json!({ "seat": u.seat, "name": name_of(names, u.seat), "tokens": u.tokens, "cost_usd": u.cost_usd, "calls": u.calls }))
        .collect();
    Ok(json!({
        "thread_usd": app.store.spend_thread(thread_id)?,
        "thread_cap_usd": settings.thread_budget_usd,
        "today_usd": today,
        "daily_cap_usd": settings.daily_budget_usd,
        "by_seat": by_seat,
    }))
}

/// A check that could not be done, when it is the newest thing known about the conversation.
fn check_failed(turns: &[TurnRow], names: &[(Seat, String)]) -> Value {
    let last_done = turns.iter().filter(|row| row.check_status == s::CHECK_DONE).map(|row| row.number).max().unwrap_or(0);
    let Some(row) = turns.iter().rev().find(|row| row.check_status == s::CHECK_FAILED && row.number > last_done) else { return Value::Null };
    let note = match names {
        [(_, only)] => format!("{only} 暂时无法连接，本轮尚未完成检查。"),
        _ => format!("第 {} 轮已记录，暂时无法完成检查。", row.number),
    };
    json!({ "turn": row.number, "code": row.check_error, "note": note, "last_done": last_done })
}

/// Build the snapshot of a thread. A thread nothing is known about yet gives an empty snapshot
/// rather than an error: the panel may be opened before the first message.
pub fn build(app: &App, thread_id: &str) -> Result<Value> {
    let settings = app.store.settings()?;
    let names = settings.display_names();
    let events = app.store.event_count(thread_id)?;
    let Some(thread) = app.store.thread(thread_id)? else {
        // Its records can have been cleared during a pause, which goes on.
        let paused = app.store.is_paused(thread_id)?.unwrap_or(false);
        let scope = match (settings.setup_complete(), paused) {
            (false, _) => Scope::Unconfigured,
            (true, true) => Scope::Paused,
            (true, false) => Scope::Ready,
        };
        return Ok(json!({
            "version": -1,
            "now_ms": now_ms(),
            "setup_complete": settings.setup_complete(),
            "known": false,
            "scope": scope.as_str(),
            "scope_note": scope_note(scope, None),
            "supervisors": supervisors(&names),
            "banners": banners(app, &settings, thread_id),
            "top": { "verdict": null, "label": "还没有判断", "status": { "code": "no_content", "text": "" } },
            "trail": [],
            "events": events,
            "paused": paused,
        }));
    };
    let scope = stored_scope(&settings, &thread);
    // Status, failures and the trail must all see only the last edit, even before
    // reconciliation removes the older rows.
    let mut turns = app.store.turns(thread_id)?;
    turns.dedup_by(|new, old| {
        if new.number != old.number {
            return false;
        }
        std::mem::swap(new, old);
        true
    });
    let rounds = app.store.current_rounds(thread_id, &[s::ROUND_KIND_REVIEW, s::ROUND_KIND_COMPARE], RECORDS_SHOWN)?;
    let rows = app.store.live_advice(thread_id)?;
    let check = giveback::last_check(app, thread_id);
    let standing = giveback::standing(app, thread_id);
    Ok(json!({
        "version": thread.version,
        "now_ms": now_ms(),
        "setup_complete": settings.setup_complete(),
        "known": true,
        "scope": scope.as_str(),
        "scope_note": scope_note(scope, Some(&thread)),
        "title": thread.title,
        "supervisors": supervisors(&names),
        "banners": banners(app, &settings, thread_id),
        "top": top(scope, &thread, &turns, standing.as_ref()),
        "trail": trail(&turns, &rounds, standing.as_ref()),
        "decisions": decisions(app, &thread)?,
        "goal": goal(&thread),
        "goal_version": thread.state.goal_version(),
        "progress": progress(&thread.state),
        "activity": activity(&thread),
        "direction": direction(&thread, &names, check.as_ref(), &rounds),
        "advice": advice(app, &thread, &names, &rows)?,
        "plans": plans(app, &thread)?,
        "reviews": {
            "count": app.store.round_count(thread_id, RECORD_KINDS)?,
            "items": app.store.rounds(thread_id, RECORD_KINDS, None, RECORDS_SHOWN)?.iter().map(round_line).collect::<Vec<_>>(),
        },
        "ask": asked(app, &thread, &names)?,
        "usage": usage(app, &settings, thread_id, &names)?,
        "check_failed": check_failed(&turns, &names),
        "held_back": thread.extra.held_back,
        "turns_seen": thread.turns_seen,
        "send_from_turn": thread.send_from_turn,
        "events": events,
        "last_event_ms": thread.last_event_ms,
        "paused": thread.paused,
        "auto_relay": settings.auto_relay,
        "auto_gate": settings.auto_gate,
    }))
}
