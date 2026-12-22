//! What the user does in a conversation's panel.
//!
//! Every request here answers at once. Anything that needs a model is queued for the thread's
//! own task, and its result reaches the panel with the next snapshot.

use crate::app::{App, db};
use crate::giveback::lang_of;
use crate::models;
use crate::rpc::panel_thread;
use crate::sync::{Scope, stored_scope};
use collab_core::review::{NextStep, Trigger};
use collab_core::util::now_ms;
use collab_ipc::RpcError;
use collab_storage::{DecisionRow, RoundRow, ThreadRow, s};
use collab_supervision::deliver;
use collab_supervision::model::reason_for;
use serde_json::{Value, json};

const MAX_QUESTION_CHARS: usize = 2000;
const MAX_FOCUS_CHARS: usize = 500;
const PAGE: u32 = 20;

fn args(params: &Value) -> &Value {
    params.get("args").unwrap_or(&Value::Null)
}

fn text_arg(params: &Value, name: &str) -> String {
    args(params).get(name).and_then(Value::as_str).unwrap_or_default().trim().to_string()
}

fn lines_arg(params: &Value, name: &str) -> Vec<String> {
    match args(params).get(name) {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Some(Value::String(text)) => text.lines().map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

fn thread_of(app: &App, params: &Value) -> Result<ThreadRow, RpcError> {
    let thread_id = panel_thread(app, params)?;
    app.store.thread(&thread_id).map_err(db)?.ok_or_else(|| RpcError::new("no_content", "还没有收到这条对话的消息。"))
}

fn done(app: &App, thread_id: &str, answer: Value) -> Result<Value, RpcError> {
    app.touch();
    let _ = thread_id;
    Ok(answer)
}

/// Why nothing can be asked of the reviewers for this conversation right now, if so.
fn not_now(app: &App, thread: &ThreadRow) -> Result<(), RpcError> {
    let settings = app.store.settings().map_err(db)?;
    let refuse = |code: &str, message: &str| Err(RpcError::new(code, message));
    match stored_scope(&settings, thread) {
        Scope::Ready => {}
        Scope::Unconfigured => return refuse("unconfigured", "还没有配置监督模型。"),
        Scope::Excluded => return refuse("excluded", "这个项目在“不监督的项目”里，Collaborator 没有读取这条对话。"),
        Scope::Cloud => return refuse("cloud", "这条对话由云端协调，暂不支持监督。请换一条在本机运行的对话。"),
        Scope::SubAgent => return refuse("sub_agent", "这是 GPT 自己开的子任务，不单独监督。"),
        Scope::Undecided => return refuse("undecided", "这条对话开始于你开启监督之前，默认不监督。"),
        Scope::Paused => return refuse("paused", "监督已暂停。恢复之后再试。"),
        Scope::Unreadable => return refuse("unreadable", crate::history::reason_for(thread.extra.history_error.as_deref().unwrap_or_default())),
    }
    match models::exhausted(app, &settings, &thread.thread_id, 0.0) {
        Some(models::THREAD) => refuse("budget_thread", "这条对话的评审预算已用完。调高对话预算后可继续检查。"),
        Some(_) => refuse("budget_daily", "今天的评审预算已用完。明天恢复模型检查，本机仍会记录进展。"),
        None => Ok(()),
    }
}

fn busy(app: &App, thread_id: &str, kinds: &[&str]) -> Result<bool, RpcError> {
    Ok(app.store.current_rounds(thread_id, kinds, 5).map_err(db)?.iter().any(|round| round.status == s::ROUND_RUNNING))
}

// ---- decisions -----------------------------------------------------------------------------

fn decision_text(thread: &ThreadRow, decision: &DecisionRow, chosen: usize) -> String {
    let Some(option) = decision.options.get(chosen) else { return String::new() };
    // The reason given is the reason for the recommended option; it says nothing for another.
    let why = if decision.recommended == Some(chosen) { decision.why.as_str() } else { "" };
    let source = format!("{}\n{}\n{}", decision.question, option.label, decision.why);
    deliver::decision(&decision.question, &option.label, why, lang_of(thread), &source)
}

/// `decide`: the user picked an option of a decision card, or closed the card.
pub(crate) fn decide(app: &App, params: &Value) -> Result<Value, RpcError> {
    let thread = thread_of(app, params)?;
    let thread_id = thread.thread_id.as_str();
    let id = args(params).get("id").and_then(Value::as_i64).ok_or_else(|| RpcError::bad_params("缺少要决定的事项"))?;
    let decision = app.store.decision(id).map_err(db)?.filter(|d| d.thread_id == thread_id && d.status != s::DECISION_SUPERSEDED);
    let Some(decision) = decision else { return Err(RpcError::not_found("这件事已经不在了，可能是目标变了。")) };
    let how = text_arg(params, "how");
    let now = now_ms();
    let choice = args(params).get("choice").and_then(Value::as_u64).map(|n| n as usize).or(decision.chosen);
    let chosen = || match choice {
        Some(index) if index < decision.options.len() => Ok(index),
        _ => Err(RpcError::bad_params("请先选一个选项")),
    };

    match how.as_str() {
        "preview" => {
            let index = chosen()?;
            Ok(json!({ "text": decision_text(&thread, &decision, index), "status": decision.status }))
        }
        "self" => {
            app.store.set_decision(id, s::DECISION_SELF, None, now).map_err(db)?;
            done(app, thread_id, json!({ "status": s::DECISION_SELF }))
        }
        "reopen" => {
            app.store.set_decision(id, s::DECISION_PENDING, None, now).map_err(db)?;
            done(app, thread_id, json!({ "status": s::DECISION_PENDING }))
        }
        "send" | "draft" | "record" => {
            let index = chosen()?;
            if decision.kind == s::DECISION_GOAL_CHANGE {
                // A reviewer thinks the goal has changed. Nothing goes to the assistant: it is
                // the user telling Collaborator which goal to hold the conversation to.
                if index == 0 {
                    let text = decision.options[0].label.clone();
                    let turn = thread.turns_seen.max(decision.turn_number);
                    app.store.update_state(thread_id, |state| state.accept_goal_proposal(&text, turn)).map_err(db)?;
                    app.store.update_extra(thread_id, |extra| extra.goal_changed_turn = Some(turn)).map_err(db)?;
                    queue_recheck(app, thread_id)?;
                }
                app.store.set_decision(id, s::DECISION_RECORDED, Some(index), now).map_err(db)?;
                return done(app, thread_id, json!({ "status": s::DECISION_RECORDED }));
            }
            let status = match how.as_str() {
                "send" => s::DECISION_SENT,
                "draft" => s::DECISION_DRAFTED,
                _ => s::DECISION_RECORDED,
            };
            let text = decision_text(&thread, &decision, index);
            if text.is_empty() && status != s::DECISION_RECORDED {
                return Err(RpcError::bad_params("这个选项是空的，没有可以发的内容"));
            }
            app.store.set_decision(id, status, Some(index), now).map_err(db)?;
            // What is followed up afterwards starts from here.
            app.store.set_decision_follow(id, s::FOLLOW_UNKNOWN).map_err(db)?;
            done(app, thread_id, json!({ "status": status, "text": text }))
        }
        _ => Err(RpcError::bad_params("不认识这个操作")),
    }
}

// ---- advice --------------------------------------------------------------------------------

/// `deliver`: the text of a suggestion as it goes to the assistant, and what the user did with it.
pub(crate) fn deliver(app: &App, params: &Value) -> Result<Value, RpcError> {
    let thread = thread_of(app, params)?;
    let thread_id = thread.thread_id.as_str();
    let how = text_arg(params, "how");
    let lang = lang_of(&thread);
    let live = app.store.live_advice(thread_id).map_err(db)?;
    let (ids, text) = if let Some(id) = args(params).get("advice_id").and_then(Value::as_i64) {
        let Some(row) = live.iter().find(|a| a.id == id) else { return Err(RpcError::not_found("这条建议已经被新的结果替换了。")) };
        let source = format!("{}\n{}\n{}", row.text, row.done_when, row.basis);
        let text = match row.kind.as_str() {
            s::ADVICE_NEXT_STEP => {
                deliver::advice(&NextStep { text: row.text.clone(), done_when: row.done_when.clone(), basis: row.basis.clone() }, lang, &source)
            }
            s::ADVICE_REWORK => deliver::rework(std::slice::from_ref(&row.text), lang, &source),
            _ => String::new(),
        };
        (vec![id], text)
    } else if let Some(round) = args(params).get("round_id").and_then(Value::as_i64) {
        // Everything a review wants redone, as one message.
        let rows: Vec<_> = live.iter().filter(|a| a.round_id == Some(round) && a.kind == s::ADVICE_REWORK).collect();
        let texts: Vec<String> = rows.iter().map(|a| a.text.clone()).collect();
        (rows.iter().map(|a| a.id).collect(), deliver::rework(&texts, lang, &texts.join("\n")))
    } else {
        return Err(RpcError::bad_params("缺少要发送的建议"));
    };
    if text.is_empty() {
        return Err(RpcError::not_found("这条建议没有可以发的内容。"));
    }
    let state = match how.as_str() {
        "preview" => None,
        "send" => Some(s::ADVICE_SENT),
        "draft" => Some(s::ADVICE_DRAFTED),
        _ => return Err(RpcError::bad_params("不认识这个操作")),
    };
    if let Some(state) = state {
        let now = now_ms();
        for id in &ids {
            app.store.set_advice_state(*id, state, now).map_err(db)?;
        }
    }
    done(app, thread_id, json!({ "text": text, "state": state }))
}

// ---- the goal ------------------------------------------------------------------------------

fn queue_recheck(app: &App, thread_id: &str) -> Result<(), RpcError> {
    // One that is running already may have started from the goal before this one.
    if !app.store.has_waiting_job(thread_id, "recheck").map_err(db)? {
        app.store.add_job(thread_id, "recheck", &json!({}), now_ms()).map_err(db)?;
    }
    app.kick(thread_id);
    Ok(())
}

/// `edit_goal`: the user rewrote the goal box. What they wrote counts as confirmed, and the
/// last turn is looked at again in its light.
pub(crate) fn edit_goal(app: &App, params: &Value) -> Result<Value, RpcError> {
    let thread = thread_of(app, params)?;
    let thread_id = thread.thread_id.as_str();
    let goal = text_arg(params, "goal");
    let (constraints, acceptance) = (lines_arg(params, "constraints"), lines_arg(params, "acceptance"));
    if goal.is_empty() && thread.state.goal.is_none() {
        return Err(RpcError::bad_params("目标不能空着"));
    }
    let turn = thread.turns_seen.max(1);
    let before = thread.state.goal_version();
    let updated = app.store.update_state(thread_id, |state| state.user_edit(&goal, &constraints, &acceptance, turn)).map_err(db)?;
    let after = updated.map(|(state, _)| state.goal_version()).unwrap_or(before);
    if after != before && turn > 1 {
        app.store.update_extra(thread_id, |extra| extra.goal_changed_turn = Some(turn)).map_err(db)?;
    }
    let settings = app.store.settings().map_err(db)?;
    if stored_scope(&settings, &thread) == Scope::Ready {
        queue_recheck(app, thread_id)?;
    }
    done(app, thread_id, json!({ "goal_version": after }))
}

// ---- asking for work -----------------------------------------------------------------------

/// `ask`: a question from the user to the reviewers.
pub(crate) fn ask(app: &App, params: &Value) -> Result<Value, RpcError> {
    let thread = thread_of(app, params)?;
    let thread_id = thread.thread_id.as_str();
    let question = text_arg(params, "question");
    if question.is_empty() {
        return Err(RpcError::bad_params("想问什么？"));
    }
    if question.chars().count() > MAX_QUESTION_CHARS {
        return Err(RpcError::bad_params("问题太长了，请缩短到 2000 字以内"));
    }
    not_now(app, &thread)?;
    if busy(app, thread_id, &[s::ROUND_KIND_ASK])? {
        return Err(RpcError::new("busy", "上一个问题还在等回答。"));
    }
    let now = now_ms();
    let round = app
        .store
        .add_round(thread_id, s::ROUND_KIND_ASK, Trigger::Manual.as_str(), thread.turns_seen, thread.state.goal_version(), &question, now)
        .map_err(db)?;
    app.store.add_job(thread_id, "ask", &json!({ "round_id": round, "question": question }), now).map_err(db)?;
    app.kick(thread_id);
    done(app, thread_id, json!({ "round_id": round }))
}

/// `convene`: a review by the strong models now, the last check again, or another try at
/// merging two reviews.
pub(crate) fn convene(app: &App, params: &Value) -> Result<Value, RpcError> {
    let thread = thread_of(app, params)?;
    let thread_id = thread.thread_id.as_str();
    not_now(app, &thread)?;
    let now = now_ms();
    match text_arg(params, "what").as_str() {
        "recheck" => {
            queue_recheck(app, thread_id)?;
            done(app, thread_id, json!({}))
        }
        "resynthesize" => {
            let round = args(params).get("round_id").and_then(Value::as_i64).ok_or_else(|| RpcError::bad_params("缺少要重新综合的评审"))?;
            match app.store.round(round).map_err(db)? {
                Some(r) if r.thread_id == thread_id && r.status == s::ROUND_SYNTHESIS_FAILED => {
                    if r.superseded() {
                        return Err(RpcError::not_found("原消息已变更，这次评审不再算数。"));
                    }
                }
                _ => return Err(RpcError::not_found("这次评审不需要重新综合。")),
            }
            if !app.store.has_queued_jobs(thread_id, "resynthesize").map_err(db)? {
                app.store.add_job(thread_id, "resynthesize", &json!({ "round_id": round }), now).map_err(db)?;
            }
            app.kick(thread_id);
            done(app, thread_id, json!({ "round_id": round }))
        }
        "" | "review" => {
            let focus: String = text_arg(params, "focus").chars().take(MAX_FOCUS_CHARS).collect();
            if busy(app, thread_id, &[s::ROUND_KIND_REVIEW, s::ROUND_KIND_COMPARE])? {
                return Err(RpcError::new("busy", "已经有一次评审在进行。"));
            }
            // The click is about the newest message, also when another one is sent before the
            // request is taken up. A click can beat the background cleanup: until this message has
            // a number, the round stays outside the discarded tail. The host runs /compact as a
            // turn of its own that never gets a number, so it does not say which message is newest.
            let events = app.store.events(thread_id, 16).map_err(db)?;
            let latest = events.into_iter().rev().find(|event| event.turn_id.is_some() && event.name != "PostCompact").and_then(|event| event.turn_id);
            let row = latest.as_deref().map(|id| app.store.turn(thread_id, id)).transpose().map_err(db)?.flatten();
            let (turn, about) = match (latest, row) {
                (Some(id), None) => (0, Some(id)),
                // It can have got its number since the thread's row was read.
                (_, row) => {
                    let newest = row.map_or(0, |row| row.number).max(thread.turns_seen);
                    (newest, app.store.turn_by_number(thread_id, newest).map_err(db)?.map(|row| row.turn_id))
                }
            };
            let round =
                app.store.add_round(thread_id, s::ROUND_KIND_REVIEW, Trigger::Manual.as_str(), turn, thread.state.goal_version(), &focus, now).map_err(db)?;
            let request = json!({ "round_id": round, "focus": focus, "turn_id": about });
            app.store.add_job(thread_id, "convene", &request, now).map_err(db)?;
            app.kick(thread_id);
            done(app, thread_id, json!({ "round_id": round, "message": "评审已开始。你可以继续聊天，结果会显示在这里。" }))
        }
        _ => Err(RpcError::bad_params("不认识这个操作")),
    }
}

// ---- scope ---------------------------------------------------------------------------------

/// `pause`: stop or resume supervising this conversation.
pub(crate) fn pause(app: &App, params: &Value) -> Result<Value, RpcError> {
    let thread = thread_of(app, params)?;
    let thread_id = thread.thread_id.as_str();
    let paused = args(params).get("paused").and_then(Value::as_bool).ok_or_else(|| RpcError::bad_params("缺少要暂停还是恢复"))?;
    let backfill = args(params).get("backfill").and_then(Value::as_bool).unwrap_or(false);
    if paused == thread.paused {
        return Ok(json!({ "paused": paused }));
    }
    app.store.set_paused(thread_id, paused).map_err(db)?;
    if !paused {
        if backfill {
            app.store.requeue_skipped_turns(thread_id, "paused").map_err(db)?;
        } else if thread.send_from_turn.is_some() {
            // Nothing from the pause may be sent, and what is sent has no gaps in it: the
            // reviewers start again from the next turn, with the task state as it stands.
            app.store.update_extra(thread_id, |extra| extra.from_next_read = true).map_err(db)?;
            app.store.set_send_from_turn(thread_id, None).map_err(db)?;
        }
    }
    app.kick(thread_id);
    done(app, thread_id, json!({ "paused": paused }))
}

/// `supervise`: a conversation from before the user agreed is supervised from here on. Nothing
/// that is in it now is sent.
pub(crate) fn supervise(app: &App, params: &Value) -> Result<Value, RpcError> {
    let thread = thread_of(app, params)?;
    let thread_id = thread.thread_id.as_str();
    if thread.send_from_turn.is_none() {
        app.store
            .update_extra(thread_id, |extra| {
                extra.from_next_read = true;
                extra.consent_needed = false;
            })
            .map_err(db)?;
        app.store.log_consent(now_ms(), &format!("supervise an earlier conversation from now on ({thread_id})")).map_err(db)?;
    }
    app.kick(thread_id);
    done(app, thread_id, json!({}))
}

/// `clear_data`: delete what Collaborator keeps, for this conversation or for all of them.
pub(crate) fn clear_data(app: &App, params: &Value) -> Result<Value, RpcError> {
    match text_arg(params, "scope").as_str() {
        "all" => {
            app.store.clear_all().map_err(db)?;
            collab_platform::info!("all supervision records were cleared on request");
            app.touch();
            Ok(json!({ "cleared": "all" }))
        }
        "thread" => {
            let thread_id = panel_thread(app, params)?;
            app.store.clear_thread(&thread_id).map_err(db)?;
            collab_platform::info!("the records of one conversation were cleared on request");
            app.kick(&thread_id);
            app.touch();
            Ok(json!({ "cleared": "thread" }))
        }
        _ => Err(RpcError::bad_params("缺少要清除的范围")),
    }
}

// ---- records -------------------------------------------------------------------------------

pub(crate) fn trigger_label(round: &RoundRow) -> String {
    match round.kind.as_str() {
        s::ROUND_KIND_RELAY => "自动转达".to_string(),
        s::ROUND_KIND_GATE => "自动把关".to_string(),
        s::ROUND_KIND_ASK => "你的提问".to_string(),
        s::ROUND_KIND_PROPOSAL => "独立方案".to_string(),
        s::ROUND_KIND_COMPARE => "方案对比".to_string(),
        _ => Trigger::parse(&round.trigger).map(|t| t.label().to_string()).unwrap_or_else(|| "评审".to_string()),
    }
}

pub(crate) fn round_line(round: &RoundRow) -> Value {
    let mut line = json!({
        "id": round.id,
        "kind": round.kind,
        "trigger": round.trigger,
        "trigger_label": trigger_label(round),
        "turn": round.turn_number,
        "goal_version": round.goal_version,
        "status": round.status,
        "summary": round.summary,
        "question": round.question,
        "created_ms": round.created_ms,
        "finished_ms": round.finished_ms,
    });
    if round.superseded() {
        line["superseded"] = json!(true);
    }
    line
}

pub(crate) const RECORD_KINDS: &[&str] = &[s::ROUND_KIND_REVIEW, s::ROUND_KIND_COMPARE, s::ROUND_KIND_RELAY, s::ROUND_KIND_GATE];

/// `review_detail`: one record in full, or (without an id) an older page of the list.
pub(crate) fn review_detail(app: &App, params: &Value) -> Result<Value, RpcError> {
    let thread_id = panel_thread(app, params)?;
    let Some(id) = args(params).get("round_id").and_then(Value::as_i64) else {
        let before = args(params).get("before_id").and_then(Value::as_i64);
        let items: Vec<Value> = app.store.rounds(&thread_id, RECORD_KINDS, before, PAGE).map_err(db)?.iter().map(round_line).collect();
        return Ok(json!({ "items": items, "more": items.len() as u32 == PAGE }));
    };
    let Some(round) = app.store.round(id).map_err(db)?.filter(|round| round.thread_id == thread_id) else {
        return Err(RpcError::not_found("找不到这条记录，可能已经被清除了。"));
    };
    let settings = app.store.settings().map_err(db)?;
    let names = settings.display_names();
    let calls: Vec<Value> = app
        .store
        .calls_for_round(id)
        .map_err(db)?
        .iter()
        .map(|call| {
            json!({
                "seat": call.seat,
                "name": crate::sync::name_of(&names, call.seat),
                "kind": call.kind,
                "model": call.model,
                "ok": call.ok,
                "error": call.error,
                "reason": call.error.as_deref().map(reason_for),
                "duration_ms": call.duration_ms,
                "tokens": call.input_tokens + call.output_tokens,
                "cost_usd": call.cost_usd,
            })
        })
        .collect();
    let mut line = round_line(&round);
    line["detail"] = round.detail.clone();
    Ok(json!({ "round": line, "calls": calls, "supervisors": names.iter().map(|(seat, name)| json!({ "seat": seat, "name": name })).collect::<Vec<_>>() }))
}
