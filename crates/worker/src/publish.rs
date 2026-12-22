//! Writing down what the reviewers said: advice, questions for the user, lines for the chat.

use crate::app::App;
use crate::models;
use crate::sync::Ctx;
use collab_core::review::{DecisionDraft, DecisionOption, NextStep, Seat};
use collab_core::state::{GoalProposal, Verdict};
use collab_core::text::{normalize, one_line, similarity, strip_unknown_urls, truncate_chars};
use collab_core::util::now_ms;
use collab_storage::{NewAdvice, NewDecision, Notice, s};
use collab_supervision::check::{Checked, SeatFailure};
use collab_supervision::deliver::{self, Line};
use collab_supervision::render;
use collab_supervision::review::Published;

/// Failures that mean a reviewer could not be reached, as opposed to one that answered badly.
const UNREACHABLE: &[&str] = &[
    "auth",
    "forbidden",
    "location",
    "billing",
    "not_found",
    "rate_limited",
    "overloaded",
    "server",
    "network",
    "timeout",
    "wrong_service",
    "no_key",
    "config",
];

pub(crate) fn log_db<T>(what: &str, result: collab_storage::Result<T>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(e) => {
            collab_platform::error!("{what}: {e}");
            None
        }
    }
}

/// The conversation's own text, against which links in model output are checked: a link that is
/// not in the conversation is not passed on.
pub(crate) fn source_of(ctx: &Ctx) -> String {
    render::source_text(&ctx.snapshot, ctx.send_from(), ctx.turn_count())
}

pub(crate) fn tidy(text: &str, source: &str, max: usize) -> String {
    truncate_chars(&strip_unknown_urls(&one_line(text), source), max)
}

/// Take out of a check's free text every link the conversation did not contain, before it is
/// stored: what is shown or passed on later is taken from the stored form.
pub(crate) fn clean(checked: &mut Checked, source: &str) {
    for note in &mut checked.notes {
        note.reason = tidy(&note.reason, source, 400);
    }
    for text in checked.blocking.iter_mut().chain(checked.missing.iter_mut()) {
        *text = tidy(text, source, 400);
    }
    for remark in checked.concerns.iter_mut().chain(checked.escalations.iter_mut()) {
        remark.text = tidy(&remark.text, source, 400);
    }
    for step in &mut checked.next_steps {
        (step.text, step.done_when, step.basis) = (tidy(&step.text, source, 400), tidy(&step.done_when, source, 400), tidy(&step.basis, source, 400));
    }
    checked.blocking.retain(|text| !text.is_empty());
}

/// Queue a line for the chat. The key makes sure the same thing is said once.
pub(crate) fn tell(app: &App, thread_id: &str, key: &str, line: &Line) {
    log_db("a notice could not be queued", app.store.add_notice(thread_id, key, &Notice::new(&line.text, &line.short), now_ms()));
}

fn today() -> String {
    collab_platform::time::local_day(now_ms())
}

/// A limit the user set has been reached: remember why nothing is checked, and say so once a day.
pub(crate) fn budget_hit(app: &App, ctx: &mut Ctx, limit: &str) {
    let (code, line) =
        if limit == models::THREAD { ("budget_thread", deliver::notice_thread_budget()) } else { ("budget_daily", deliver::notice_daily_budget()) };
    tell(app, ctx.thread_id(), &format!("{code}:{}", today()), &line);
    set_extra(app, ctx, |extra| extra.held_back = Some(code.to_string()));
}

pub(crate) fn set_extra(app: &App, ctx: &mut Ctx, change: impl FnOnce(&mut collab_storage::ThreadExtra)) {
    // The change is made to what is stored now, not to what this look started with.
    log_db("thread facts could not be saved", app.store.update_extra(ctx.thread_id(), change));
    ctx.refresh(app);
}

/// Say which reviewers could not be reached (once a day each), and note a budget that ran out
/// in the middle of the calls.
pub(crate) fn trouble(app: &App, ctx: &mut Ctx, failed: &[SeatFailure], answered: &[Seat], limit: Option<&str>) {
    if let Some(limit) = limit {
        budget_hit(app, ctx, limit);
    }
    for failure in failed.iter().filter(|f| UNREACHABLE.contains(&f.code.as_str())) {
        let up = answered.first().map(|seat| ctx.name_of(*seat));
        let line = deliver::notice_seat_down(&ctx.name_of(failure.seat), up.as_deref());
        tell(app, ctx.thread_id(), &format!("seat_down:{}:{}", failure.seat, today()), &line);
    }
}

/// The direction got worse than it was at the last look: say so in the chat.
pub(crate) fn direction_notice(app: &App, ctx: &Ctx, checked: &Checked, before: Verdict) {
    if checked.verdict <= before {
        return;
    }
    let holders: Vec<String> = checked.holders().into_iter().map(|seat| ctx.name_of(seat)).collect();
    tell(app, ctx.thread_id(), &format!("direction:{}", checked.turn), &deliver::notice_direction(&holders, checked.verdict, checked.reason()));
}

/// Replace the suggested next steps with new ones. `late`: a later turn has been looked at
/// already. What was found about that one stays, and these are only kept in case it is discarded.
pub(crate) fn next_steps(app: &App, ctx: &Ctx, turn: u32, round_id: Option<i64>, steps: &[(NextStep, Vec<Seat>)], source: &str, late: bool) {
    if !late {
        log_db("old advice could not be retired", app.store.supersede_advice(ctx.thread_id(), &[s::ADVICE_NEXT_STEP]));
    }
    for (step, seats) in steps.iter().take(3) {
        let text = tidy(&step.text, source, 400);
        if text.is_empty() {
            continue;
        }
        let (done_when, basis) = (tidy(&step.done_when, source, 400), tidy(&step.basis, source, 400));
        let row = NewAdvice {
            thread_id: ctx.thread_id(),
            kind: s::ADVICE_NEXT_STEP,
            turn_number: turn,
            goal_version: ctx.thread.state.goal_version(),
            round_id,
            text: &text,
            done_when: &done_when,
            basis: &basis,
            seats,
            created_ms: now_ms(),
            superseded: late,
        };
        log_db("advice could not be saved", app.store.add_advice(&row));
    }
}

/// Replace the review's other results: things to redo, and its conclusion. `late` as above.
pub(crate) fn review_results(app: &App, ctx: &Ctx, round_id: i64, published: &Published, source: &str, late: bool) {
    let merged = &published.merged;
    let (rework, conclusion, verdict) = (&merged.rework, merged.conclusion.as_str(), merged.verdict);
    if !late {
        log_db("old advice could not be retired", app.store.supersede_advice(ctx.thread_id(), &[s::ADVICE_REWORK, s::ADVICE_CONCLUSION]));
    }
    let base = NewAdvice {
        thread_id: ctx.thread_id(),
        turn_number: published.turn,
        goal_version: ctx.thread.state.goal_version(),
        round_id: Some(round_id),
        seats: &published.seats(),
        created_ms: now_ms(),
        superseded: late,
        ..Default::default()
    };
    for item in rework.iter().take(6) {
        let text = tidy(item, source, 400);
        if !text.is_empty() {
            log_db("advice could not be saved", app.store.add_advice(&NewAdvice { kind: s::ADVICE_REWORK, text: &text, ..base.clone() }));
        }
    }
    let text = tidy(conclusion, source, 600);
    if !text.is_empty() {
        // The verdict travels with the conclusion, so that what is attached for the assistant
        // later says the same as the review did.
        let verdict = serde_json::to_value(verdict).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        log_db("advice could not be saved", app.store.add_advice(&NewAdvice { kind: s::ADVICE_CONCLUSION, text: &text, basis: &verdict, ..base.clone() }));
    }
}

/// Two wordings of the same thing.
pub(crate) fn same_question(a: &str, b: &str) -> bool {
    normalize(a) == normalize(b) || similarity(a, b) >= 0.6
}

/// Put questions to the user. One that is already open (or answered) for this goal is not
/// asked again. Returns how many were added.
pub(crate) fn decisions(app: &App, ctx: &Ctx, round_id: Option<i64>, turn: u32, drafts: &[DecisionDraft], source: &str) -> usize {
    let thread_id = ctx.thread_id();
    let version = ctx.thread.state.goal_version();
    let mut live = app.store.live_decisions(thread_id).unwrap_or_default();
    let mut added = 0;
    for draft in drafts.iter().filter(|d| d.is_usable()).take(3) {
        let question = tidy(&draft.question, source, 300);
        if question.is_empty() || live.iter().any(|d| d.goal_version == version && d.kind == s::DECISION_CHOICE && same_question(&d.question, &question)) {
            continue;
        }
        let options: Vec<DecisionOption> =
            draft.options.iter().map(|o| DecisionOption { label: tidy(&o.label, source, 200), cost: tidy(&o.cost, source, 300) }).collect();
        let why = tidy(&draft.why, source, 400);
        let row = NewDecision {
            thread_id,
            round_id,
            turn_number: turn,
            goal_version: version,
            kind: s::DECISION_CHOICE,
            question: &question,
            options: &options,
            recommended: draft.recommended_index(),
            why: &why,
            created_ms: now_ms(),
        };
        if let Some(id) = log_db("a decision could not be saved", app.store.add_decision(&row)) {
            added += 1;
            if let Ok(Some(saved)) = app.store.decision(id) {
                live.push(saved);
            }
        }
    }
    if added > 0 {
        let pending = live.iter().filter(|d| d.status == s::DECISION_PENDING).count();
        let key = match round_id {
            Some(round) => format!("decision:round:{round}"),
            None => format!("decision:turn:{turn}"),
        };
        tell(app, thread_id, &key, &deliver::notice_decisions(pending.max(added)));
    }
    added
}

/// What follows from a change to the goal: remember when it changed, and when a reviewer wants
/// to change a goal the user confirmed, ask instead of changing it.
pub(crate) fn goal_moved(app: &App, ctx: &mut Ctx, turn: u32, replaced: bool, proposal: Option<&GoalProposal>) {
    if replaced && turn > 1 {
        set_extra(app, ctx, |extra| extra.goal_changed_turn = Some(turn));
    }
    let Some(proposal) = proposal else { return };
    let thread_id = ctx.thread_id();
    let version = ctx.thread.state.goal_version();
    let text = truncate_chars(&one_line(&proposal.text), 300);
    let open = app.store.live_decisions(thread_id).unwrap_or_default();
    if text.is_empty()
        || open
            .iter()
            .any(|d| d.kind == s::DECISION_GOAL_CHANGE && d.goal_version == version && d.options.first().is_some_and(|o| same_question(&o.label, &text)))
    {
        return;
    }
    let options = [
        DecisionOption { label: text, cost: "原目标下还没验收的进度会归档".to_string() },
        DecisionOption { label: "保留原目标".to_string(), cost: String::new() },
    ];
    let why = truncate_chars(&one_line(&proposal.basis), 400);
    let row = NewDecision {
        thread_id,
        round_id: None,
        turn_number: turn,
        goal_version: version,
        kind: s::DECISION_GOAL_CHANGE,
        question: "目标是不是变了？",
        options: &options,
        recommended: None,
        why: &why,
        created_ms: now_ms(),
    };
    if log_db("a goal proposal could not be saved", app.store.add_decision(&row)).is_some() {
        let pending = app.store.live_decisions(thread_id).unwrap_or_default().iter().filter(|d| d.status == s::DECISION_PENDING).count();
        tell(app, thread_id, &format!("decision:goal:{turn}"), &deliver::notice_decisions(pending.max(1)));
    }
}
