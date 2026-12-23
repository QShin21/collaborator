//! What is done about a conversation: the steps every look takes on its own, and the ones the
//! user asks for through the panel.
//!
//! Each step asks the reviewer models and can take minutes. The panel may change the thread in
//! the meantime (a new goal, a pause), so every step reads the thread's row again when the
//! answers are in, and a result that was made for a goal that has since been replaced is kept
//! for the record but changes nothing.

use crate::app::App;
use crate::models::{self, Gateway, Place};
use crate::publish::{self, log_db, set_extra};
use crate::sync::Ctx;
use collab_core::review::{DecisionDraft, FollowStatus, NextStep, Seat, Trigger, TurnType};
use collab_core::settings::Intensity;
use collab_core::state::{Role, Verdict};
use collab_core::text::{one_line, truncate_chars};
use collab_core::util::now_ms;
use collab_storage::{EventRow, JobRow, RoundRow, TurnRow, s};
use collab_supervision::check::{self, Checked, Coverage, Pace, SeatFailure};
use collab_supervision::context::{self, Budget, Material};
use collab_supervision::model::{Tier, reason_for};
use collab_supervision::plan::{self, SeatProposal};
use collab_supervision::prompt::{SentDecision, Situation};
use collab_supervision::review::{self, Published, Source, Status};
use collab_supervision::signals::{self, Signals};
use collab_supervision::{ask, render};
use serde_json::{Value, json};

/// Turns that were missed (the worker was not running) are looked at only this far back.
const CATCH_UP_TURNS: usize = 3;
/// A decision the assistant was told about is followed up for this many turns.
const FOLLOW_UP_TURNS: u32 = 12;
/// Enough of the event log to place a decision among the turns it is followed up over.
const FOLLOW_UP_EVENTS: u32 = 120;
/// The reusable part of a request is only marked for reuse while the conversation is moving.
const CACHE_WARM_MS: i64 = 4 * 60 * 1000;
const REVIEW_CHANGED: &str = "原消息已变更，请重新发起评审。";

fn gateway<'a>(app: &'a App, ctx: &'a Ctx) -> Gateway<'a> {
    Gateway { app, settings: &ctx.settings, thread_id: &ctx.thread.thread_id }
}

fn material(app: &App, ctx: &Ctx, turn: u32, tier: Tier, facts_only: bool) -> Material {
    let cache = app.store.last_call_ms(ctx.thread_id()).ok().flatten().is_some_and(|at| now_ms() - at < CACHE_WARM_MS);
    context::build(&context::Request {
        snapshot: &ctx.snapshot,
        turn,
        send_from: ctx.send_from(),
        state: &ctx.thread.state,
        budget: Budget::for_tier(tier),
        cache,
        facts_only,
    })
}

fn working(app: &App, ctx: &mut Ctx, on: Option<String>) {
    set_extra(app, ctx, |extra| extra.working_on = on);
    app.touch();
}

/// Calls are billed even when the user replaced the message. Close the old request
/// without publishing its answer, failure notices or follow-up work.
async fn current_round<'a>(app: &'a App, ctx: &mut Ctx, number: u32, round: i64) -> Option<std::sync::MutexGuard<'a, ()>> {
    let guard = ctx.lock_current(app, number).await;
    if guard.is_none() {
        // Only a review that somebody asked for has to be asked for again.
        let asked = matches!(app.store.round(round), Ok(Some(row)) if row.kind == s::ROUND_KIND_REVIEW && row.trigger == Trigger::Manual.as_str());
        let summary = if asked { REVIEW_CHANGED } else { "原消息已变更。" };
        let detail = json!({ "superseded": true });
        log_db("a round could not be closed", app.store.finish_round(round, s::ROUND_FAILED, summary, &detail, now_ms()));
        working(app, ctx, None);
    }
    guard
}

fn place<'a>(ctx: &'a Ctx, round_id: Option<i64>, turn: u32) -> Place<'a> {
    Place { thread_id: &ctx.thread.thread_id, round_id, turn, goal_version: ctx.thread.state.goal_version() }
}

/// The turn that was the newest when something happened at `at_ms`. It goes by this program's
/// own record of when each message arrived: the host only tells the second a turn began in,
/// which cannot say whether a click came before or after it. A message that arrived at the very
/// moment counts as coming after: it is the one that was sent by the click.
fn turn_at(rows: &[TurnRow], events: &[EventRow], at_ms: i64, fallback: u32) -> u32 {
    let mut began: Vec<&EventRow> = events.iter().filter(|event| event.name == "UserPromptSubmit" && event.received_ms < at_ms).collect();
    began.sort_by_key(|event| std::cmp::Reverse(event.received_ms));
    began.into_iter().find_map(|event| rows.iter().find(|row| Some(row.turn_id.as_str()) == event.turn_id.as_deref()).map(|row| row.number)).unwrap_or(fallback)
}

/// The user's decisions the assistant was told about and may not have acted on yet.
fn sent_decisions(app: &App, ctx: &Ctx, turn: u32) -> Vec<SentDecision> {
    let rows = app.store.turns(ctx.thread_id()).unwrap_or_default();
    let events = app.store.events(ctx.thread_id(), FOLLOW_UP_EVENTS).unwrap_or_default();
    let version = ctx.thread.state.goal_version();
    app.store
        .live_decisions(ctx.thread_id())
        .unwrap_or_default()
        .into_iter()
        .filter(|d| d.status == s::DECISION_SENT && d.kind == s::DECISION_CHOICE && d.follow != s::FOLLOW_FOLLOWED && d.goal_version == version)
        .filter_map(|d| {
            let choice = d.options.get(d.chosen?)?.label.clone();
            let sent_after = turn_at(&rows, &events, d.decided_ms.unwrap_or(d.created_ms), d.turn_number);
            (sent_after < turn && turn - sent_after <= FOLLOW_UP_TURNS).then(|| SentDecision {
                id: format!("D{}", d.id),
                question: d.question,
                choice,
                turn: sent_after,
            })
        })
        .collect()
}

fn failure_summary(ctx: &Ctx, failed: &[SeatFailure]) -> String {
    match failed {
        [] => "没有监督方可以回应。".to_string(),
        [one] => format!("{}：{}", ctx.name_of(one.seat), reason_for(&one.code)),
        many => many.iter().map(|f| format!("{}：{}", ctx.name_of(f.seat), reason_for(&f.code))).collect::<Vec<_>>().join("；"),
    }
}

fn failed_json(failed: &[SeatFailure]) -> Value {
    json!(failed.iter().map(|f| json!({ "seat": f.seat, "code": f.code, "reason": reason_for(&f.code) })).collect::<Vec<_>>())
}

// ---- the automatic steps -------------------------------------------------------------------

/// What every look does on its own: take in the newest message, check the turns that are over,
/// and call the strong models in when a check says so.
pub(crate) async fn automatic(app: &App, ctx: &mut Ctx) {
    if ctx.seats.is_empty() {
        return;
    }
    let newest = ctx.turn_count();
    if newest >= ctx.send_from()
        && let Some(turn) = ctx.turn(newest)
        && ctx.thread.extra.intake_done_turn.as_deref() != Some(turn.id.as_str())
        && !turn.user_text().trim().is_empty()
    {
        take_in(app, ctx, newest).await;
    }

    let due = turns_due(app, ctx);
    let last = due.last().copied();
    for number in due {
        if app.shutting_down() {
            return;
        }
        if let Some((checked, signals)) = check_turn(app, ctx, number).await
            && Some(number) == last
            // The end of this turn is being held and the check says it is not done: the assistant
            // is about to be sent back to it. The strong models look at what it ends with.
            && !held_back(ctx, &checked)
        {
            follow_up(app, ctx, number, &checked, &signals).await;
        }
    }
}

/// Whether the automatic gate is waiting for this check and will send the assistant back.
fn held_back(ctx: &Ctx, checked: &Checked) -> bool {
    let extra = &ctx.thread.extra;
    let waiting =
        extra.gate_phase.as_deref() == Some("waiting") && extra.gate_since_ms.is_some_and(|since| now_ms() - since < crate::giveback::GATE_WAIT_MS as i64);
    waiting && ctx.settings.auto_gate && !checked.blocking.is_empty()
}

/// The finished turns that still have to be checked, oldest first.
fn turns_due(app: &App, ctx: &Ctx) -> Vec<u32> {
    let rows = app.store.turns(ctx.thread_id()).unwrap_or_default();
    let last_done = rows.iter().filter(|row| row.check_status == s::CHECK_DONE).map(|row| row.number).max().unwrap_or(0);
    let last_finished = (1..=ctx.turn_count()).rev().find(|n| ctx.finished(*n)).unwrap_or(0);
    let mut due = Vec::new();
    for row in &rows {
        let Some(turn) = ctx.turn(row.number) else { continue };
        if row.number < ctx.send_from() || !ctx.finished(row.number) {
            continue;
        }
        let untouched = matches!(row.check_status.as_str(), s::CHECK_NONE | s::CHECK_RUNNING);
        let changed =
            row.number == last_finished && row.check_status == s::CHECK_DONE && row.fingerprint.as_deref() != Some(render::fingerprint(turn).as_str());
        if (untouched && row.number > last_done) || changed {
            due.push(row.number);
        } else if untouched {
            skip(app, ctx, row, "catch_up");
        }
    }
    while due.len() > CATCH_UP_TURNS {
        let number = due.remove(0);
        if let Some(row) = rows.iter().find(|row| row.number == number) {
            skip(app, ctx, row, "catch_up");
        }
    }
    due
}

fn skip(app: &App, ctx: &Ctx, row: &TurnRow, why: &str) {
    let fingerprint = ctx.turn(row.number).map(render::fingerprint);
    log_db(
        "a turn could not be marked",
        app.store.set_turn_check(ctx.thread_id(), &row.turn_id, s::CHECK_SKIPPED, Some(why), fingerprint.as_deref(), None, row.goal_version, now_ms()),
    );
}

/// The user sent a message: is it a new task or a change of the goal? If so, each reviewer
/// writes its own plan now, before the assistant has shown one.
async fn take_in(app: &App, ctx: &mut Ctx, number: u32) {
    let Some(turn) = ctx.turn(number) else { return };
    let (turn_id, said) = (turn.id.clone(), turn.user_text());
    if let Some(limit) = models::exhausted(app, &ctx.settings, ctx.thread_id(), 0.0) {
        publish::budget_hit(app, ctx, limit);
        return;
    }
    let outcome = {
        let material = material(app, ctx, number, Tier::Fast, true);
        plan::intake(&gateway(app, ctx), &ctx.seats, &material, &ctx.thread.state).await
    };
    let limit = models::record(app, &ctx.settings, &place(ctx, None, number), &outcome.calls);
    let Some(publication) = ctx.lock_current(app, number).await else { return };
    // Looked at, whatever came of it: the turn's check reads the same message again.
    set_extra(app, ctx, |extra| extra.intake_done_turn = Some(turn_id.clone()));
    publish::trouble(app, ctx, &outcome.failed, &[], limit);
    let Some(intake) = outcome.intake.clone() else { return };

    if let Some(update) = plan::state_update(&intake, &ctx.thread.state, number, &said) {
        // Not when the user set another goal in the panel while the model was answering.
        let version = ctx.thread.state.goal_version();
        let applied = app.store.update_state(ctx.thread_id(), |state| (state.goal_version() == version).then(|| state.apply(&update, number, Role::Primary)));
        let report = log_db("the task state could not be saved", applied).flatten().and_then(|(_, report)| report);
        ctx.refresh(app);
        if let Some(report) = report {
            publish::goal_moved(app, ctx, number, report.goal_replaced, report.goal_proposal.as_ref());
        }
    }
    if !outcome.wants_plans() || app.shutting_down() {
        return;
    }
    // One set of plans per goal: a fast model that calls the next message a new task as well
    // does not get the strong models asked again for the task they have already planned.
    let version = ctx.thread.state.goal_version();
    let planned = app.store.current_rounds(ctx.thread_id(), &[s::ROUND_KIND_PROPOSAL], 20).unwrap_or_default();
    if planned.iter().any(|round| round.goal_version == version && round.status != s::ROUND_FAILED) {
        return;
    }

    let trigger = serde_json::to_value(intake.kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    let Some(round) = log_db(
        "a round could not be opened",
        app.store.add_round(ctx.thread_id(), s::ROUND_KIND_PROPOSAL, &trigger, number, ctx.thread.state.goal_version(), &intake.task, now_ms()),
    ) else {
        return;
    };
    working(app, ctx, Some(format!("planning:{number}")));
    drop(publication);
    let proposed = {
        let material = material(app, ctx, number, Tier::Strong, true);
        plan::propose(&gateway(app, ctx), &ctx.seats, &material, &ctx.thread.state, &intake).await
    };
    let limit = models::record(app, &ctx.settings, &place(ctx, Some(round), number), &proposed.calls);
    let Some(_publication) = current_round(app, ctx, number, round).await else { return };
    let answered: Vec<Seat> = proposed.proposals.iter().map(|p| p.seat).collect();
    publish::trouble(app, ctx, &proposed.failed, &answered, limit);
    let (status, summary) = match (proposed.proposals.len(), proposed.failed.is_empty()) {
        (0, _) => (s::ROUND_FAILED, failure_summary(ctx, &proposed.failed)),
        (1, true) => (s::ROUND_DONE, format!("{} 出了一份独立方案", ctx.name_of(answered[0]))),
        (_, true) => (s::ROUND_DONE, "各监督方各出了一份独立方案".to_string()),
        (_, false) => (s::ROUND_PARTIAL, format!("只有 {} 出了独立方案", answered.iter().map(|s| ctx.name_of(*s)).collect::<Vec<_>>().join("、"))),
    };
    let detail = json!({ "intake": intake, "proposals": proposed.proposals, "failed": failed_json(&proposed.failed) });
    log_db("a round could not be closed", app.store.finish_round(round, status, &summary, &detail, now_ms()));
    working(app, ctx, None);
}

fn turn_signals(app: &App, ctx: &Ctx, number: u32) -> Signals {
    let mut signals = signals::detect(&ctx.snapshot, ctx.send_from(), number, &ctx.thread.state);
    // Some histories omit compaction even though the host announced it.
    if !signals.compacted
        && let Some(turn) = ctx.turn(number)
    {
        signals.compacted = app.store.was_compacted(ctx.thread_id(), &turn.id).unwrap_or(false);
    }
    signals
}

/// Ask the fast models about one finished turn and write down what they say.
async fn check_turn(app: &App, ctx: &mut Ctx, number: u32) -> Option<(Checked, Signals)> {
    // Paused since this look began: nothing may be asked, and that is not a failed check. The look
    // the pause set off passes the turn over, and it can be made up for afterwards. The same when
    // the user has said since that what is there now is not to be sent.
    ctx.refresh(app);
    if ctx.thread.paused || ctx.kept_back() {
        return None;
    }
    ctx.begun = ctx.begun.max(number);
    let turn = ctx.turn(number)?;
    let (turn_id, fingerprint) = (turn.id.clone(), render::fingerprint(turn));
    let thread_id = ctx.thread_id().to_string();
    let version = ctx.thread.state.goal_version();
    if let Some(limit) = models::exhausted(app, &ctx.settings, &thread_id, 0.0) {
        publish::budget_hit(app, ctx, limit);
        let why = if limit == models::THREAD { "budget_thread" } else { "budget_daily" };
        log_db(
            "a turn could not be marked",
            app.store.set_turn_check(&thread_id, &turn_id, s::CHECK_SKIPPED, Some(why), Some(&fingerprint), None, version, now_ms()),
        );
        return None;
    }
    let before = app
        .store
        .turns(&thread_id)
        .unwrap_or_default()
        .iter()
        .filter(|row| row.check_status == s::CHECK_DONE && row.number <= number)
        .max_by_key(|row| row.number)
        .and_then(|row| row.merged.clone())
        .and_then(|merged| serde_json::from_value::<Checked>(merged).ok())
        .map(|checked| checked.verdict)
        .unwrap_or(Verdict::OnTrack);
    log_db("a turn could not be marked", app.store.set_turn_check(&thread_id, &turn_id, s::CHECK_RUNNING, None, None, None, version, now_ms()));
    working(app, ctx, Some(format!("checking:{number}")));

    let signals = turn_signals(app, ctx, number);
    let sent = sent_decisions(app, ctx, number);
    let coverage = if ctx.settings.intensity == Intensity::Economy { Coverage::One } else { Coverage::All };
    let outcome = {
        let material = material(app, ctx, number, Tier::Fast, false);
        let situation = Situation { material: &material, state: &ctx.thread.state, signals: &signals, sent: &sent };
        check::run(&gateway(app, ctx), &ctx.seats, coverage, &situation).await
    };
    let limit = models::record(app, &ctx.settings, &place(ctx, None, number), &outcome.calls);
    let Some(_publication) = ctx.lock_current(app, number).await else {
        working(app, ctx, None);
        return None;
    };
    // Paused while the models were being asked, and nobody answered: the same as above.
    ctx.refresh(app);
    if ctx.thread.paused && outcome.answers.is_empty() {
        working(app, ctx, None);
        return None;
    }
    let source = publish::source_of(ctx);
    let mut checked = check::merge(number, &outcome, &sent);
    publish::clean(&mut checked, &source);
    let answered: Vec<Seat> = outcome.answers.iter().map(|(seat, _)| *seat).collect();
    publish::trouble(app, ctx, &checked.failed, &answered, limit);
    if !checked.answered() {
        let code = checked.failed.first().map(|f| f.code.clone()).unwrap_or_else(|| "failed".to_string());
        log_db(
            "a turn could not be marked",
            app.store.set_turn_check(&thread_id, &turn_id, s::CHECK_FAILED, Some(&code), Some(&fingerprint), None, version, now_ms()),
        );
        working(app, ctx, None);
        return None;
    }

    // The user may have set a new goal while the models were answering. What they said was
    // about the old one: it is kept with the turn and changes nothing else.
    let applied = app.store.update_state(&thread_id, |state| (state.goal_version() == version).then(|| check::apply(state, number, &outcome.answers)));
    let change = log_db("the task state could not be saved", applied).flatten().and_then(|(_, change)| change);
    ctx.refresh(app);
    let stored_version = if change.is_some() { ctx.thread.state.goal_version() } else { version };
    let merged = serde_json::to_value(&checked).unwrap_or(Value::Null);
    log_db(
        "a check could not be saved",
        app.store.set_turn_check(&thread_id, &turn_id, s::CHECK_DONE, None, Some(&fingerprint), Some(&merged), stored_version, now_ms()),
    );
    if let Some(change) = change {
        publish::goal_moved(app, ctx, number, change.goal_replaced, change.goal_proposal.as_ref());
        // Results for the new goal are in: what was said for an older one and never taken up
        // goes away.
        log_db("old advice could not be retired", app.store.supersede_stale(&thread_id, ctx.thread.state.goal_version()));
        let steps: Vec<(NextStep, Vec<Seat>)> = checked
            .next_steps
            .iter()
            .map(|step| (NextStep { text: step.text.clone(), done_when: step.done_when.clone(), basis: step.basis.clone() }, step.seats.clone()))
            .collect();
        publish::next_steps(app, ctx, number, None, &steps, &source, false);
        for follow in &checked.decisions {
            let status = match follow.status {
                FollowStatus::Followed => s::FOLLOW_FOLLOWED,
                FollowStatus::NotFollowed => s::FOLLOW_NOT_FOLLOWED,
                FollowStatus::Unclear => continue,
            };
            if let Some(id) = follow.id.strip_prefix('D').and_then(|id| id.parse::<i64>().ok()) {
                log_db("a decision could not be updated", app.store.set_decision_follow(id, status));
            }
        }
        publish::direction_notice(app, ctx, &checked, before);
    }
    set_extra(app, ctx, |extra| {
        extra.working_on = None;
        extra.held_back = None;
    });
    app.touch();
    Some((checked, signals))
}

fn recent_reviews(app: &App, thread_id: &str) -> Vec<RoundRow> {
    app.store.current_rounds(thread_id, &[s::ROUND_KIND_REVIEW, s::ROUND_KIND_COMPARE], 12).unwrap_or_default()
}

/// The independent plans written for the current goal that the assistant's plan has not been
/// set against yet.
fn open_proposals(app: &App, ctx: &Ctx) -> Option<Vec<SeatProposal>> {
    let version = ctx.thread.state.goal_version();
    let compared = app.store.current_rounds(ctx.thread_id(), &[s::ROUND_KIND_COMPARE], 20).unwrap_or_default();
    if compared.iter().any(|round| round.goal_version == version && round.status == s::ROUND_DONE) {
        return None;
    }
    let rounds = app.store.current_rounds(ctx.thread_id(), &[s::ROUND_KIND_PROPOSAL], 20).unwrap_or_default();
    let round = rounds.iter().find(|round| round.goal_version == version && matches!(round.status.as_str(), s::ROUND_DONE | s::ROUND_PARTIAL))?;
    let proposals: Vec<SeatProposal> = serde_json::from_value(round.detail.get("proposals")?.clone()).ok()?;
    (!proposals.is_empty()).then_some(proposals)
}

/// After a check: does the turn call for the strong models?
async fn follow_up(app: &App, ctx: &mut Ctx, number: u32, checked: &Checked, signals: &Signals) {
    let recent = recent_reviews(app, ctx.thread_id());
    let pace = Pace {
        turns_since_review: number.saturating_sub(ctx.thread.last_review_turn).saturating_sub(1),
        review_every: ctx.settings.periodic_review_turns,
        recent: recent.iter().filter_map(|round| Some((Trigger::parse(&round.trigger)?, round.turn_number))).collect(),
        every_turn: ctx.settings.intensity == Intensity::Deep,
    };
    // A turn the strong models have already looked at is not looked at again because it was
    // checked again.
    if recent.iter().any(|round| round.turn_number == number && round.status != s::ROUND_FAILED && round.trigger != Trigger::Manual.as_str()) {
        return;
    }
    let Some(trigger) = check::trigger(checked, signals, &pace) else { return };
    if app.shutting_down() || ctx.thread.paused {
        return;
    }
    if (trigger == Trigger::Plan || checked.turn_type == TurnType::PlanProposed)
        && let Some(proposals) = open_proposals(app, ctx)
    {
        compare(app, ctx, number, &proposals).await;
    } else {
        review_turn(app, ctx, number, trigger, "", Some(checked), None).await;
    }
}

/// Set the assistant's plan against the plans the reviewers wrote on their own.
async fn compare(app: &App, ctx: &mut Ctx, number: u32, proposals: &[SeatProposal]) -> bool {
    if let Some(limit) = models::exhausted(app, &ctx.settings, ctx.thread_id(), 0.0) {
        publish::budget_hit(app, ctx, limit);
        return false;
    }
    let version = ctx.thread.state.goal_version();
    let Some(round) = log_db(
        "a round could not be opened",
        app.store.add_round(ctx.thread_id(), s::ROUND_KIND_COMPARE, Trigger::Plan.as_str(), number, version, "", now_ms()),
    ) else {
        return false;
    };
    working(app, ctx, Some(format!("comparing:{number}")));
    let seed = format!("{}:{round}", ctx.thread_id());
    let outcome = {
        let material = material(app, ctx, number, Tier::Strong, false);
        plan::compare(&gateway(app, ctx), &ctx.seats, &material, &ctx.thread.state, proposals, &seed).await
    };
    let limit = models::record(app, &ctx.settings, &place(ctx, Some(round), number), &outcome.calls);
    let Some(_publication) = current_round(app, ctx, number, round).await else { return false };
    publish::trouble(app, ctx, &outcome.failed, &[], limit);
    let done = match &outcome.compared {
        None => {
            let detail = json!({ "failed": failed_json(&outcome.failed) });
            log_db("a round could not be closed", app.store.finish_round(round, s::ROUND_FAILED, &failure_summary(ctx, &outcome.failed), &detail, now_ms()));
            false
        }
        Some(compared) => {
            let summary = format!("对照各方的独立方案，看了 {} 个决策点", compared.points.len());
            let detail = json!({ "compared": compared, "proposals": proposals });
            if finish_review(app, ctx, round, s::ROUND_DONE, &summary, detail, number) && ctx.thread.state.goal_version() == version {
                let source = publish::source_of(ctx);
                publish::decisions(app, ctx, Some(round), number, &compared.decisions, &source);
            }
            true
        }
    };
    working(app, ctx, None);
    done
}

/// Keep the record even when the user edited the message during the call. Only a
/// current result can affect the next automatic review or publish advice.
fn finish_review(app: &App, ctx: &mut Ctx, round: i64, status: &str, summary: &str, mut detail: Value, number: u32) -> bool {
    let current = matches!(app.store.round(round), Ok(Some(row)) if !row.superseded() && row.turn_number == number);
    if !current {
        detail["superseded"] = json!(true);
    }
    let saved = log_db("a round could not be closed", app.store.finish_round(round, status, summary, &detail, now_ms())).is_some();
    // 0.5.0 kept the number of a turn that had been rolled back since. No review could pass that.
    if current && saved && (number > ctx.thread.last_review_turn || ctx.thread.last_review_turn > ctx.turn_count()) {
        log_db("the review turn could not be saved", app.store.set_last_review_turn(ctx.thread_id(), number));
    }
    ctx.refresh(app);
    current && saved
}

/// Write a finished review's results where the panel and the relay find them.
fn publish_review(app: &App, ctx: &Ctx, round: i64, published: &Published) {
    let source = publish::source_of(ctx);
    let seats = published.seats();
    let merged = &published.merged;
    // Each step is shown with who suggested it: the reviewers whose own list has it.
    let steps: Vec<(NextStep, Vec<Seat>)> = merged
        .next_steps
        .iter()
        .map(|step| {
            let from: Vec<Seat> = published
                .reviews
                .iter()
                .filter(|own| own.review.next_steps.iter().any(|theirs| publish::same_question(&theirs.text, &step.text)))
                .map(|own| own.seat)
                .collect();
            (step.clone(), if from.is_empty() { seats.clone() } else { from })
        })
        .collect();
    // A review asked for on an earlier reply can come in after a later turn has been looked at.
    // What was found about that one stays, for as long as that turn does.
    let version = ctx.thread.state.goal_version();
    let checked = app.store.last_checked_turn(ctx.thread_id()).ok().flatten().filter(|row| row.goal_version >= version).map_or(0, |row| row.number);
    let finished = |row: &RoundRow| matches!(row.status.as_str(), s::ROUND_DONE | s::ROUND_PARTIAL | s::ROUND_SYNTHESIS_FAILED);
    let reviews = app.store.current_rounds(ctx.thread_id(), &[s::ROUND_KIND_REVIEW], 12).unwrap_or_default();
    let reviewed = reviews.iter().filter(|row| row.goal_version >= version && finished(row)).map(|row| row.turn_number).max().unwrap_or(0);
    publish::next_steps(app, ctx, published.turn, Some(round), &steps, &source, checked.max(reviewed) > published.turn);
    publish::review_results(app, ctx, round, published, &source, reviewed > published.turn);
    let drafts: Vec<DecisionDraft> = merged.decisions.clone();
    publish::decisions(app, ctx, Some(round), published.turn, &drafts, &source);
}

fn review_status(published: &Published) -> (&'static str, String) {
    let conclusion = truncate_chars(&one_line(&published.merged.conclusion), 200);
    match published.status {
        Status::SideBySide => (s::ROUND_SYNTHESIS_FAILED, "两家意见已收到，暂时无法生成综合结论。".to_string()),
        _ if !published.failed.is_empty() => (s::ROUND_PARTIAL, conclusion),
        _ => (s::ROUND_DONE, conclusion),
    }
}

/// A review by the strong models. `existing` is a round the panel already opened.
async fn review_turn(app: &App, ctx: &mut Ctx, number: u32, trigger: Trigger, focus: &str, checked: Option<&Checked>, existing: Option<i64>) -> bool {
    let version = ctx.thread.state.goal_version();
    let round = match existing {
        Some(round) => {
            if !matches!(app.store.start_queued_review(ctx.thread_id(), round, number, version), Ok(true)) {
                close_failed(app, existing, REVIEW_CHANGED);
                return false;
            }
            round
        }
        None => match log_db(
            "a round could not be opened",
            app.store.add_round(ctx.thread_id(), s::ROUND_KIND_REVIEW, trigger.as_str(), number, version, focus, now_ms()),
        ) {
            Some(round) => round,
            None => return false,
        },
    };
    if let Some(limit) = models::exhausted(app, &ctx.settings, ctx.thread_id(), 0.0) {
        publish::budget_hit(app, ctx, limit);
        let failed = [SeatFailure { seat: ctx.seats.first().copied().unwrap_or(1), code: "budget".to_string() }];
        log_db(
            "a round could not be closed",
            app.store.finish_round(round, s::ROUND_FAILED, reason_for("budget"), &json!({ "failed": failed_json(&failed) }), now_ms()),
        );
        return false;
    }
    working(app, ctx, Some(format!("reviewing:{number}")));
    let seed = format!("{}:{round}", ctx.thread_id());
    let signals = turn_signals(app, ctx, number);
    let sent = sent_decisions(app, ctx, number);
    let notes: Vec<(Seat, String)> = checked.map(|c| ctx.seats.iter().map(|seat| (*seat, c.note_of(*seat))).collect()).unwrap_or_default();
    let (outcome, first_turn) = {
        let material = material(app, ctx, number, Tier::Strong, false);
        let source = Source::of(&ctx.snapshot, material.first_turn, number);
        let situation = Situation { material: &material, state: &ctx.thread.state, signals: &signals, sent: &sent };
        let request = review::Request { situation, trigger, notes: &notes, focus, source: &source, seed: &seed };
        (review::run(&gateway(app, ctx), &ctx.seats, &request).await, material.first_turn)
    };
    let limit = models::record(app, &ctx.settings, &place(ctx, Some(round), number), &outcome.calls);
    let Some(_publication) = current_round(app, ctx, number, round).await else { return false };
    let answered: Vec<Seat> = outcome.published.as_ref().map(|p| p.seats()).unwrap_or_default();
    publish::trouble(app, ctx, &outcome.failed, &answered, limit);
    let done = match &outcome.published {
        None => {
            let detail = json!({ "failed": failed_json(&outcome.failed) });
            log_db("a round could not be closed", app.store.finish_round(round, s::ROUND_FAILED, &failure_summary(ctx, &outcome.failed), &detail, now_ms()));
            false
        }
        Some(published) => {
            let (status, summary) = review_status(published);
            let detail = json!({ "review": published, "seed": seed, "first_turn": first_turn });
            if finish_review(app, ctx, round, status, &summary, detail, number) && ctx.thread.state.goal_version() == version {
                publish_review(app, ctx, round, published);
            }
            true
        }
    };
    working(app, ctx, None);
    done
}

// ---- what the user asks for ----------------------------------------------------------------

/// The newest turn that may be sent.
fn newest_sendable(ctx: &Ctx) -> Option<u32> {
    let newest = ctx.turn_count();
    (newest >= ctx.send_from() && newest > 0).then_some(newest)
}

fn close_failed(app: &App, round: Option<i64>, why: &str) {
    if let Some(round) = round {
        log_db("a round could not be closed", app.store.finish_round(round, s::ROUND_FAILED, why, &json!({}), now_ms()));
    }
}

/// Whether the message a review was asked for on was gone by the time of the click, with no other
/// in its place: taken back, or stopped by another hook. Asking again would not help then, and
/// the click is about what is left.
fn gone_before_the_click(app: &App, thread_id: &str, round: Option<i64>, turn_id: &Value) -> bool {
    let unnumbered = round.and_then(|id| app.store.round(id).ok()?).is_some_and(|row| row.turn_number == 0);
    let events = app.store.events(thread_id, 16).unwrap_or_default();
    unnumbered && events.iter().rfind(|event| event.name == "UserPromptSubmit").is_some_and(|event| event.turn_id.as_deref() == turn_id.as_str())
}

/// Run one request from the panel. False when it could not be done.
pub(crate) async fn requested(app: &App, ctx: Option<&mut Ctx>, job: &JobRow) -> bool {
    let round = job.payload.get("round_id").and_then(Value::as_i64);
    let Some(ctx) = ctx else {
        close_failed(app, round, "现在没法处理这条对话，原因见面板顶部。");
        return false;
    };
    if ctx.seats.is_empty() {
        close_failed(app, round, reason_for("not_configured"));
        return false;
    }
    match job.kind.as_str() {
        "convene" => {
            let about = job.payload["turn_id"].as_str().map(|id| ctx.snapshot.turn_number(id));
            if about == Some(None) && !gone_before_the_click(app, ctx.thread_id(), round, &job.payload["turn_id"]) {
                close_failed(app, round, REVIEW_CHANGED);
                return false;
            }
            let Some(number) = about.flatten().filter(|number| *number >= ctx.send_from()).or_else(|| newest_sendable(ctx)) else {
                close_failed(app, round, "这条对话还没有可以交给监督方的内容。");
                return false;
            };
            let focus = job.payload.get("focus").and_then(Value::as_str).unwrap_or_default().to_string();
            let checked = app
                .store
                .turn_by_number(ctx.thread_id(), number)
                .ok()
                .flatten()
                .and_then(|row| row.merged)
                .and_then(|merged| serde_json::from_value::<Checked>(merged).ok());
            review_turn(app, ctx, number, Trigger::Manual, &focus, checked.as_ref(), round).await
        }
        "ask" => {
            let question = job.payload.get("question").and_then(Value::as_str).unwrap_or_default().to_string();
            answer(app, ctx, round, &question).await
        }
        "recheck" => {
            let Some(number) = (1..=ctx.turn_count()).rev().find(|n| ctx.finished(*n) && *n >= ctx.send_from()) else { return false };
            match check_turn(app, ctx, number).await {
                Some((checked, signals)) => {
                    follow_up(app, ctx, number, &checked, &signals).await;
                    true
                }
                None => false,
            }
        }
        "resynthesize" => match round {
            Some(round) => weigh_again(app, ctx, round).await,
            None => false,
        },
        other => {
            collab_platform::warn!("unknown request kind {other}");
            false
        }
    }
}

/// A question from the user to the reviewers.
async fn answer(app: &App, ctx: &mut Ctx, round: Option<i64>, question: &str) -> bool {
    let Some(round) = round else { return false };
    let Some(number) = newest_sendable(ctx) else {
        close_failed(app, Some(round), "这条对话还没有可以交给监督方的内容。");
        return false;
    };
    if let Some(limit) = models::exhausted(app, &ctx.settings, ctx.thread_id(), 0.0) {
        publish::budget_hit(app, ctx, limit);
        close_failed(app, Some(round), reason_for("budget"));
        return false;
    }
    working(app, ctx, Some("answering".to_string()));
    let seed = format!("{}:{round}", ctx.thread_id());
    let signals = signals::detect(&ctx.snapshot, ctx.send_from(), number, &ctx.thread.state);
    let outcome = {
        let material = material(app, ctx, number, Tier::Strong, false);
        let situation = Situation { material: &material, state: &ctx.thread.state, signals: &signals, sent: &[] };
        ask::run(&gateway(app, ctx), &ctx.seats, &situation, question, &seed).await
    };
    let limit = models::record(app, &ctx.settings, &place(ctx, Some(round), number), &outcome.calls);
    let Some(_publication) = current_round(app, ctx, number, round).await else { return false };
    let answered: Vec<Seat> = outcome.asked.as_ref().map(|a| a.answers.iter().map(|x| x.seat).collect()).unwrap_or_default();
    publish::trouble(app, ctx, &outcome.failed, &answered, limit);
    let done = match &outcome.asked {
        None => {
            let detail = json!({ "failed": failed_json(&outcome.failed) });
            log_db("a round could not be closed", app.store.finish_round(round, s::ROUND_FAILED, &failure_summary(ctx, &outcome.failed), &detail, now_ms()));
            false
        }
        Some(asked) => {
            let text = asked.merged.as_ref().map(|m| m.answer.as_str()).or_else(|| asked.answers.first().map(|a| a.answer.answer.as_str())).unwrap_or_default();
            let status = if asked.failed.is_empty() { s::ROUND_DONE } else { s::ROUND_PARTIAL };
            let detail = json!({ "asked": asked });
            log_db("a round could not be closed", app.store.finish_round(round, status, &truncate_chars(&one_line(text), 200), &detail, now_ms()));
            true
        }
    };
    working(app, ctx, None);
    done
}

/// Two reviews that could not be merged: try the synthesis again, without asking the reviewers
/// again.
async fn weigh_again(app: &App, ctx: &mut Ctx, round: i64) -> bool {
    let Some(row) = app.store.round(round).ok().flatten().filter(|row| row.thread_id == ctx.thread_id() && row.kind == s::ROUND_KIND_REVIEW) else {
        return false;
    };
    let Ok(previous) = serde_json::from_value::<Published>(row.detail.get("review").cloned().unwrap_or(Value::Null)) else { return false };
    if row.superseded() || previous.status != Status::SideBySide || ctx.turn(previous.turn).is_none() || previous.turn < ctx.send_from() {
        return false;
    }
    if let Some(limit) = models::exhausted(app, &ctx.settings, ctx.thread_id(), 0.0) {
        publish::budget_hit(app, ctx, limit);
        return false;
    }
    let seed = row.detail.get("seed").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("{}:{round}", ctx.thread_id()));
    let version = ctx.thread.state.goal_version();
    working(app, ctx, Some(format!("reviewing:{}", previous.turn)));
    let (outcome, first_turn) = {
        let material = material(app, ctx, previous.turn, Tier::Strong, false);
        let first_turn = row.detail.get("first_turn").and_then(Value::as_u64).map(|n| n as u32).unwrap_or(material.first_turn);
        let source = Source::of(&ctx.snapshot, first_turn, previous.turn);
        (review::resynthesize(&gateway(app, ctx), &previous, &material, &ctx.thread.state, &source, &seed).await, first_turn)
    };
    let limit = models::record(app, &ctx.settings, &place(ctx, Some(round), previous.turn), &outcome.calls);
    let Some(_publication) = current_round(app, ctx, previous.turn, round).await else { return false };
    publish::trouble(app, ctx, &[], &previous.seats(), limit);
    let mut merged = false;
    if let Some(published) = outcome.published.as_ref().filter(|p| p.status == Status::Synthesized) {
        let (status, summary) = review_status(published);
        let detail = json!({ "review": published, "seed": seed, "first_turn": first_turn });
        if finish_review(app, ctx, round, status, &summary, detail, previous.turn) && ctx.thread.state.goal_version() == version && row.goal_version == version
        {
            publish_review(app, ctx, round, published);
        }
        merged = true;
    } else {
        // Still side by side; the round stays as it was, and the panel is told to look again.
        log_db("the thread could not be marked changed", app.store.bump(ctx.thread_id()));
    }
    working(app, ctx, None);
    merged
}
