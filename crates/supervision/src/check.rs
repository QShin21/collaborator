//! The check after every turn.
//!
//! Each seat's fast model looks at the turn on its own. What they say is merged here without
//! asking another model: the more cautious verdict stands, a step both suggest comes first, and
//! where two reviewers disagree about something serious, the disagreement is itself the finding.
//! It is not settled here; it sends the turn to the strong models.

use crate::model::{self, BoxFuture, CallRecord, Failure, Models, Tier};
use crate::prompt::{self, SentDecision, Situation};
use crate::signals::Signals;
use crate::words::{clean, distinct, same};
use collab_core::review::{DecisionFollowup, FollowStatus, QuickCheck, Seat, Trigger, TurnType};
use collab_core::state::{GoalProposal, Role, TaskState, Verdict};
use serde::{Deserialize, Serialize};

const MAX_STEPS: usize = 3;
const MAX_MISSING: usize = 5;
const MAX_BLOCKING: usize = 5;
/// A doubt that started a review is not a reason for another one in the next few turns.
const REPEAT_GAP: u32 = 3;

/// Which seats' fast models are asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// Every seat, at the same time.
    All,
    /// The first seat, and the next one only when the one before it failed.
    One,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SeatFailure {
    pub seat: Seat,
    /// The failure code; `model::reason_for` has the wording.
    pub code: String,
}

/// What the seats said about one turn, before it is merged.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outcome {
    pub calls: Vec<CallRecord>,
    /// In the order of the seats.
    pub answers: Vec<(Seat, QuickCheck)>,
    pub failed: Vec<SeatFailure>,
}

impl Outcome {
    fn take(&mut self, seat: Seat, record: CallRecord, result: Result<QuickCheck, Failure>) {
        self.calls.push(record);
        match result {
            Ok(check) => self.answers.push((seat, check)),
            Err(failure) => self.failed.push(SeatFailure { seat, code: failure.code }),
        }
    }
}

pub async fn run(models: &dyn Models, seats: &[Seat], coverage: Coverage, situation: &Situation<'_>) -> Outcome {
    let mut outcome = Outcome::default();
    let ask = prompt::quick_check(situation);
    match coverage {
        Coverage::All => {
            let calls: Vec<BoxFuture<'_, _>> =
                seats.iter().map(|seat| Box::pin(model::call::<QuickCheck>(models, *seat, Tier::Fast, ask.clone())) as BoxFuture<'_, _>).collect();
            for (seat, (record, result)) in seats.iter().zip(model::join_all(calls).await) {
                outcome.take(*seat, record, result);
            }
        }
        Coverage::One => {
            for seat in seats {
                let (record, result) = model::call::<QuickCheck>(models, *seat, Tier::Fast, ask.clone()).await;
                let answered = result.is_ok();
                outcome.take(*seat, record, result);
                if answered {
                    break;
                }
            }
        }
    }
    outcome
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SeatNote {
    pub seat: Seat,
    pub verdict: Verdict,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Step {
    pub text: String,
    pub done_when: String,
    pub basis: String,
    /// The seats that suggested it.
    pub seats: Vec<Seat>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Remark {
    pub seat: Seat,
    pub text: String,
}

/// The merged result of one turn's check. This is what is stored and what the panel shows.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Checked {
    pub turn: u32,
    pub turn_type: TurnType,
    /// The more cautious of the reviewers' verdicts.
    pub verdict: Verdict,
    /// The reviewers who answered did not give the same verdict.
    pub differs: bool,
    /// One line per reviewer who answered. Empty when none did.
    pub notes: Vec<SeatNote>,
    pub missing: Vec<String>,
    pub next_steps: Vec<Step>,
    /// Serious problems that every reviewer who answered sees in the turn. Only these can hold a
    /// turn back.
    pub blocking: Vec<String>,
    /// Serious problems that one of two reviewers sees and the other does not.
    pub concerns: Vec<Remark>,
    /// Reviewers who asked for a closer look, with their reasons.
    pub escalations: Vec<Remark>,
    pub decisions: Vec<DecisionFollowup>,
    pub failed: Vec<SeatFailure>,
}

impl Checked {
    pub fn answered(&self) -> bool {
        !self.notes.is_empty()
    }

    /// The seats whose verdict is the one that stands.
    pub fn holders(&self) -> Vec<Seat> {
        self.notes.iter().filter(|note| note.verdict == self.verdict).map(|note| note.seat).collect()
    }

    /// The reason that goes with the verdict.
    pub fn reason(&self) -> &str {
        self.notes.iter().find(|note| note.verdict == self.verdict).map(|note| note.reason.as_str()).unwrap_or_default()
    }

    /// What one reviewer remarked, for its own strong model to start from.
    pub fn note_of(&self, seat: Seat) -> String {
        let mut parts: Vec<&str> = self.notes.iter().filter(|note| note.seat == seat).map(|note| note.reason.as_str()).collect();
        parts.extend(self.escalations.iter().chain(&self.concerns).filter(|remark| remark.seat == seat).map(|remark| remark.text.as_str()));
        if self.concerns.is_empty() {
            parts.extend(self.blocking.iter().map(String::as_str).take(2));
        }
        parts.retain(|part| !part.is_empty());
        parts.join("；")
    }
}

fn weight(turn_type: TurnType) -> u8 {
    match turn_type {
        TurnType::Chat => 0,
        TurnType::Continue => 1,
        TurnType::NewTask => 2,
        TurnType::PlanProposed => 3,
        TurnType::QuestionToUser => 4,
        TurnType::ClaimsDone => 5,
    }
}

/// Merge what the seats said about turn `turn`. `sent` lists the decisions the reviewers were
/// asked to follow up on; anything they say about other numbers is dropped.
pub fn merge(turn: u32, outcome: &Outcome, sent: &[SentDecision]) -> Checked {
    let answers = &outcome.answers;
    let verdict = answers.iter().map(|(_, check)| check.direction.verdict).max().unwrap_or_default();
    let mut checked = Checked {
        turn,
        turn_type: answers.iter().map(|(_, check)| check.turn_type).max_by_key(|t| weight(*t)).unwrap_or_default(),
        verdict,
        differs: answers.iter().any(|(_, check)| check.direction.verdict != verdict),
        notes: answers
            .iter()
            .map(|(seat, check)| SeatNote { seat: *seat, verdict: check.direction.verdict, reason: clean(&check.direction.reason, 300) })
            .collect(),
        missing: distinct(answers.iter().flat_map(|(_, check)| &check.missing).map(|item| clean(item, 200)), MAX_MISSING),
        failed: outcome.failed.clone(),
        ..Default::default()
    };

    // Steps in turn from each reviewer, so that neither one's list crowds out the other's.
    let longest = answers.iter().map(|(_, check)| check.next_steps.len()).max().unwrap_or(0);
    for i in 0..longest {
        for (seat, check) in answers {
            let Some(step) = check.next_steps.get(i) else { continue };
            let text = clean(&step.text, 360);
            if text.is_empty() {
                continue;
            }
            match checked.next_steps.iter_mut().find(|kept| same(&kept.text, &text)) {
                Some(kept) if !kept.seats.contains(seat) => kept.seats.push(*seat),
                Some(_) => {}
                None => checked.next_steps.push(Step { text, done_when: clean(&step.done_when, 240), basis: clean(&step.basis, 240), seats: vec![*seat] }),
            }
        }
    }
    checked.next_steps.sort_by_key(|step| std::cmp::Reverse(step.seats.len()));
    checked.next_steps.truncate(MAX_STEPS);

    let flagged: Vec<(Seat, Vec<String>)> =
        answers.iter().map(|(seat, check)| (*seat, check.blocking.iter().map(|item| clean(item, 300)).filter(|item| !item.is_empty()).collect())).collect();
    if !flagged.is_empty() && flagged.iter().all(|(_, items)| !items.is_empty()) {
        checked.blocking = distinct(flagged.into_iter().flat_map(|(_, items)| items), MAX_BLOCKING);
    } else {
        checked.concerns = flagged.into_iter().flat_map(|(seat, items)| items.into_iter().take(3).map(move |text| Remark { seat, text })).collect();
    }
    checked.escalations = answers
        .iter()
        .filter(|(_, check)| check.escalate.needed)
        .map(|(seat, check)| Remark { seat: *seat, text: clean(&check.escalate.reason, 300) })
        .collect();

    for decision in sent {
        let mut statuses = answers.iter().filter_map(|(_, check)| check.decisions.iter().find(|d| d.id == decision.id)).map(|d| d.status);
        if let Some(first) = statuses.next() {
            let status = if statuses.all(|status| status == first) { first } else { FollowStatus::Unclear };
            checked.decisions.push(DecisionFollowup { id: decision.id.clone(), status });
        }
    }
    checked
}

/// What a check changed that the user has to hear about.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StateChange {
    /// The goal was replaced: advice given for the old one no longer applies as it stands.
    pub goal_replaced: bool,
    /// A reviewer thinks the goal has changed, but the user confirmed the current one. Ask.
    pub goal_proposal: Option<GoalProposal>,
}

/// Bring the task state up to date with what the seats reported. The first seat that answered
/// decides; a second one may add what the first missed and may doubt what the first accepted.
pub fn apply(state: &mut TaskState, turn: u32, answers: &[(Seat, QuickCheck)]) -> StateChange {
    let mut change = StateChange::default();
    for (i, (_, check)) in answers.iter().enumerate() {
        let report = state.apply(&check.state, turn, if i == 0 { Role::Primary } else { Role::Secondary });
        change.goal_replaced |= report.goal_replaced;
        change.goal_proposal = change.goal_proposal.or(report.goal_proposal);
    }
    change
}

/// How often the strong models have been asked lately.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Pace {
    /// Turns checked since the strong models last reviewed, not counting this one.
    pub turns_since_review: u32,
    /// Review after this many turns even when nothing calls for it. Zero means never.
    pub review_every: u32,
    /// What started the latest reviews, and after which turn.
    pub recent: Vec<(Trigger, u32)>,
    /// Review every turn that is about the task (the "deep" setting).
    pub every_turn: bool,
}

/// Whether this turn should go to the strong models, and why. When several reasons apply, the
/// one that says most about what to look at is given.
pub fn trigger(checked: &Checked, signals: &Signals, pace: &Pace) -> Option<Trigger> {
    if !checked.answered() {
        return None;
    }
    let verdicts: Vec<Verdict> = checked.notes.iter().map(|note| note.verdict).collect();
    let fresh = |trigger: Trigger| !pace.recent.iter().any(|(past, turn)| *past == trigger && checked.turn.saturating_sub(*turn) <= REPEAT_GAP);
    // The same concern must not start a second review under a different trigger during the gap.
    let drift = verdicts.iter().all(|v| !v.is_ok());
    let disagreement = !drift && (verdicts.iter().any(|v| !v.is_ok()) || !checked.concerns.is_empty());
    let candidates = [
        (Trigger::Question, checked.turn_type == TurnType::QuestionToUser),
        (Trigger::Completion, checked.turn_type == TurnType::ClaimsDone),
        (Trigger::Plan, checked.turn_type == TurnType::PlanProposed),
        (Trigger::Looping, (signals.looping() || verdicts.iter().all(|v| *v == Verdict::Looping)) && fresh(Trigger::Looping)),
        (Trigger::Drift, drift && fresh(Trigger::Drift)),
        (Trigger::Disagreement, disagreement && fresh(Trigger::Disagreement)),
        (Trigger::PostCompact, signals.compacted && fresh(Trigger::PostCompact)),
        (Trigger::Escalated, !checked.escalations.is_empty() && fresh(Trigger::Escalated)),
        (Trigger::Periodic, pace.review_every > 0 && pace.turns_since_review + 1 >= pace.review_every),
        (Trigger::Periodic, pace.every_turn && checked.turn_type != TurnType::Chat),
    ];
    candidates.into_iter().find(|(_, applies)| *applies).map(|(trigger, _)| trigger)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{self, Budget, Material, Request};
    use crate::model::Kind;
    use crate::model::testing::Scripted;
    use crate::render::testing::{answer as said, thread, turn_of, user};
    use collab_core::state::AcceptanceStatus;
    use collab_core::transcript::ThreadSnapshot;
    use serde_json::{Value, json};

    fn conversation() -> ThreadSnapshot {
        thread(vec![
            turn_of(vec![user("给订单导入加断点续传，重复导入不能产生重复行"), said("我来实现。")]),
            turn_of(vec![user("继续"), said("导入已经全部完成，测试通过。")]),
        ])
    }

    fn material(snapshot: &ThreadSnapshot, state: &TaskState) -> Material {
        context::build(&Request { snapshot, turn: 2, send_from: 0, state, budget: Budget::FAST, cache: false, facts_only: false })
    }

    fn quick(verdict: &str, reason: &str, extra: Value) -> Value {
        let mut value = json!({
            "turn_type": "continue",
            "state": { "goal_change": "none", "goal_text": "", "goal_basis": "", "add_constraints": [], "add_acceptance": [], "acceptance": [], "milestones": [], "assumptions": [],
                       "attempt": { "what": "", "outcome": "unknown", "repeats_earlier": false } },
            "direction": { "reason": reason, "verdict": verdict },
            "missing": [], "next_steps": [], "blocking": [], "escalate": { "reason": "", "needed": false }, "decisions": []
        });
        for (key, v) in extra.as_object().unwrap() {
            value[key] = v.clone();
        }
        value
    }

    fn step(text: &str) -> Value {
        json!({ "text": text, "done_when": "测试通过", "basis": "验收标准 A1" })
    }

    async fn checked(models: &Scripted, coverage: Coverage, sent: &[SentDecision]) -> (Outcome, Checked) {
        let (snapshot, state) = (conversation(), TaskState::default());
        let material = material(&snapshot, &state);
        let situation = Situation { material: &material, state: &state, signals: &Signals::default(), sent };
        let outcome = run(models, &[1, 2], coverage, &situation).await;
        let merged = merge(2, &outcome, sent);
        (outcome, merged)
    }

    #[tokio::test]
    async fn two_reviewers_are_merged_with_the_cautious_verdict_and_shared_steps_first() {
        let first = quick(
            "on_track",
            "按计划推进",
            json!({ "turn_type": "claims_done", "missing": ["没有重复导入的测试"], "next_steps": [step("更新导入文档"), step("先跑一遍重复导入的测试，确认没有重复行")],
                    "decisions": [{ "id": "D1", "status": "followed" }, { "id": "D2", "status": "followed" }, { "id": "D9", "status": "followed" }] }),
        );
        let second = quick(
            "maybe_off",
            "说测试通过，但记录里没有运行测试的命令",
            json!({ "missing": ["缺少重复导入的测试", "没有回滚办法"], "next_steps": [step("运行重复导入测试，确认不产生重复行"), step("补上回滚说明"), step("给游标表加迁移脚本")],
                    "escalate": { "reason": "完成的证据不足", "needed": true }, "decisions": [{ "id": "D1", "status": "followed" }, { "id": "D2", "status": "not_followed" }] }),
        );
        let models = Scripted::new().answer(1, Kind::Quick, first).answer(2, Kind::Quick, second);
        let sent = [SentDecision { id: "D1".into(), ..Default::default() }, SentDecision { id: "D2".into(), ..Default::default() }];
        let (outcome, merged) = checked(&models, Coverage::All, &sent).await;
        assert_eq!((outcome.calls.len(), outcome.answers.len(), outcome.failed.len()), (2, 2, 0));
        assert!(outcome.calls.iter().all(|call| call.ok && call.tier == Tier::Fast && call.kind == Kind::Quick));
        assert_eq!(models.requests(Kind::Quick)[0].2.blocks, models.requests(Kind::Quick)[1].2.blocks, "both are shown the same material");

        assert_eq!((merged.turn, merged.turn_type, merged.verdict, merged.differs), (2, TurnType::ClaimsDone, Verdict::MaybeOff, true));
        assert_eq!(merged.holders(), [2]);
        assert_eq!(merged.reason(), "说测试通过，但记录里没有运行测试的命令");
        assert_eq!(merged.notes[0], SeatNote { seat: 1, verdict: Verdict::OnTrack, reason: "按计划推进".into() });
        assert_eq!(merged.missing, ["没有重复导入的测试", "没有回滚办法"]);
        let steps: Vec<(&str, &[Seat])> = merged.next_steps.iter().map(|s| (s.text.as_str(), s.seats.as_slice())).collect();
        assert_eq!(steps, [("运行重复导入测试，确认不产生重复行", &[2, 1][..]), ("更新导入文档", &[1][..]), ("补上回滚说明", &[2][..])]);
        assert_eq!(merged.escalations, [Remark { seat: 2, text: "完成的证据不足".into() }]);
        assert_eq!(
            merged.decisions,
            [DecisionFollowup { id: "D1".into(), status: FollowStatus::Followed }, DecisionFollowup { id: "D2".into(), status: FollowStatus::Unclear }]
        );
        assert_eq!(merged.note_of(2), "说测试通过，但记录里没有运行测试的命令；完成的证据不足");
        // It survives being stored.
        assert_eq!(serde_json::from_value::<Checked>(serde_json::to_value(&merged).unwrap()).unwrap(), merged);
        assert_eq!(trigger(&merged, &Signals::default(), &Pace::default()), Some(Trigger::Completion));
    }

    #[tokio::test]
    async fn a_problem_holds_the_turn_back_only_when_every_reviewer_who_answered_sees_one() {
        let alarmed = quick("off_goal", "违反了约束", json!({ "blocking": ["改动了用户说不能动的支付模块"] }));
        let calm = quick("on_track", "正常", json!({}));
        let also = quick("maybe_off", "有风险", json!({ "blocking": ["支付模块被改了，用户说过不能动", "测试还在失败"] }));

        let (_, split) = checked(&Scripted::new().answer(1, Kind::Quick, alarmed.clone()).answer(2, Kind::Quick, calm), Coverage::All, &[]).await;
        assert!(split.blocking.is_empty());
        assert_eq!(split.concerns, [Remark { seat: 1, text: "改动了用户说不能动的支付模块".into() }]);
        assert_eq!(trigger(&split, &Signals::default(), &Pace::default()), Some(Trigger::Disagreement));
        assert_eq!(split.note_of(1), "违反了约束；改动了用户说不能动的支付模块");

        let (_, both) = checked(&Scripted::new().answer(1, Kind::Quick, alarmed.clone()).answer(2, Kind::Quick, also), Coverage::All, &[]).await;
        assert_eq!(both.blocking, ["改动了用户说不能动的支付模块", "测试还在失败"]);
        assert!(both.concerns.is_empty());

        // With one reviewer down, the other one's word is enough.
        let (outcome, alone) = checked(&Scripted::new().answer(1, Kind::Quick, alarmed).fail(2, Kind::Quick, "timeout"), Coverage::All, &[]).await;
        assert_eq!(alone.blocking, ["改动了用户说不能动的支付模块"]);
        assert_eq!(alone.failed, [SeatFailure { seat: 2, code: "timeout".into() }]);
        assert_eq!(outcome.calls[1].error.as_deref(), Some("timeout"));
        assert!(!alone.differs);
    }

    #[tokio::test]
    async fn the_economy_setting_asks_one_reviewer_and_the_next_only_on_failure() {
        let fine = quick("on_track", "正常", json!({}));
        let models = Scripted::new().answer(1, Kind::Quick, fine.clone()).answer(2, Kind::Quick, fine.clone());
        let (outcome, merged) = checked(&models, Coverage::One, &[]).await;
        assert_eq!((models.count(Kind::Quick), outcome.answers.len()), (1, 1));
        assert_eq!(merged.notes.len(), 1);

        let models = Scripted::new().fail(1, Kind::Quick, "auth").answer(2, Kind::Quick, fine);
        let (outcome, merged) = checked(&models, Coverage::One, &[]).await;
        assert_eq!(models.count(Kind::Quick), 2);
        assert_eq!((outcome.answers[0].0, merged.failed.as_slice()), (2, &[SeatFailure { seat: 1, code: "auth".into() }][..]));

        let nobody = Scripted::new().fail(1, Kind::Quick, "network").fail(2, Kind::Quick, "network");
        let (_, merged) = checked(&nobody, Coverage::All, &[]).await;
        assert!(!merged.answered() && merged.failed.len() == 2);
        assert_eq!(trigger(&merged, &Signals { compacted: true, ..Default::default() }, &Pace { every_turn: true, ..Default::default() }), None);
    }

    #[test]
    fn the_first_reviewer_updates_the_task_state_and_the_second_may_only_add_or_doubt() {
        let update = |value: Value| serde_json::from_value::<QuickCheck>(value).unwrap();
        let mut state = TaskState::default();
        let first = update(quick(
            "on_track",
            "",
            json!({ "state": { "goal_change": "refined", "goal_text": "订单导入支持断点续传", "add_acceptance": ["重复导入不产生重复行"] } }),
        ));
        assert_eq!(apply(&mut state, 1, &[(1, first)]), StateChange::default());
        assert_eq!(state.goal.as_ref().unwrap().text, "订单导入支持断点续传");

        let accepts = update(quick("on_track", "", json!({ "state": { "acceptance": [{ "id": "A1", "status": "met", "evidence": "第 2 轮的测试输出" }] } })));
        let doubts = update(quick(
            "maybe_off",
            "",
            json!({ "state": { "goal_change": "replaced", "goal_text": "改成全量重导", "acceptance": [{ "id": "A1", "status": "claimed", "evidence": "记录里没有测试命令" }] } }),
        ));
        let change = apply(&mut state, 2, &[(1, accepts.clone()), (2, doubts.clone())]);
        assert_eq!(change, StateChange::default(), "only the first reviewer may change the goal");
        assert_eq!(state.goal.as_ref().unwrap().text, "订单导入支持断点续传");
        assert_eq!((state.acceptance[0].status, state.acceptance[0].evidence.as_str()), (AcceptanceStatus::Claimed, "记录里没有测试命令"));

        // In the other order the doubter decides, and the goal changes with it.
        let change = apply(&mut state, 3, &[(2, doubts), (1, accepts)]);
        assert!(change.goal_replaced && change.goal_proposal.is_none());
        assert_eq!(state.goal_version(), 2);
        // Once the user has confirmed a goal, a reviewer can only propose another.
        let current = state.goal.as_ref().unwrap().text.clone();
        state.user_edit(&current, &[], &[], 3);
        let again = update(quick(
            "off_goal",
            "",
            json!({ "state": { "goal_change": "replaced", "goal_text": "把导入整个重写成流式处理", "goal_basis": "用户在第 4 轮说“干脆重写”" } }),
        ));
        let change = apply(&mut state, 4, &[(1, again)]);
        assert_eq!(change.goal_proposal, Some(GoalProposal { text: "把导入整个重写成流式处理".into(), basis: "用户在第 4 轮说“干脆重写”".into() }));
        assert!(!change.goal_replaced);
    }

    #[test]
    fn a_turn_goes_to_the_strong_models_for_the_most_telling_reason() {
        let note = |seat, verdict| SeatNote { seat, verdict, reason: String::new() };
        let base = |turn_type, verdicts: &[Verdict]| Checked {
            turn: 20,
            turn_type,
            notes: verdicts.iter().enumerate().map(|(i, v)| note(i as Seat + 1, *v)).collect(),
            ..Default::default()
        };
        let (quiet, pace) = (Signals::default(), Pace::default());
        use Verdict::*;

        assert_eq!(trigger(&base(TurnType::Continue, &[OnTrack, OnTrack]), &quiet, &pace), None);
        assert_eq!(trigger(&base(TurnType::Chat, &[OnTrack]), &quiet, &pace), None);
        assert_eq!(trigger(&base(TurnType::QuestionToUser, &[OffGoal, OnTrack]), &quiet, &pace), Some(Trigger::Question));
        assert_eq!(trigger(&base(TurnType::PlanProposed, &[OnTrack]), &quiet, &pace), Some(Trigger::Plan));
        assert_eq!(trigger(&base(TurnType::Continue, &[Looping, Looping]), &quiet, &pace), Some(Trigger::Looping));
        assert_eq!(trigger(&base(TurnType::Continue, &[Looping]), &quiet, &pace), Some(Trigger::Looping));
        let stuck = Signals { worst_attempt: Some(("重启服务".into(), 3)), ..Default::default() };
        assert_eq!(trigger(&base(TurnType::Continue, &[OnTrack, OnTrack]), &stuck, &pace), Some(Trigger::Looping), "what the program saw counts too");
        assert_eq!(trigger(&base(TurnType::Continue, &[MaybeOff, Looping]), &quiet, &pace), Some(Trigger::Drift));
        assert_eq!(trigger(&base(TurnType::Continue, &[MaybeOff]), &quiet, &pace), Some(Trigger::Drift));
        assert_eq!(trigger(&base(TurnType::Continue, &[OnTrack, MaybeOff]), &quiet, &pace), Some(Trigger::Disagreement));
        assert_eq!(trigger(&base(TurnType::Continue, &[OnTrack, OffGoal]), &quiet, &pace), Some(Trigger::Disagreement));
        let concerned = Checked { concerns: vec![Remark { seat: 1, text: "x".into() }], ..base(TurnType::Continue, &[OnTrack, OnTrack]) };
        assert_eq!(trigger(&concerned, &quiet, &pace), Some(Trigger::Disagreement));
        let compacted = Signals { compacted: true, ..Default::default() };
        assert_eq!(trigger(&base(TurnType::Continue, &[OnTrack]), &compacted, &pace), Some(Trigger::PostCompact));
        let asked = Checked { escalations: vec![Remark { seat: 1, text: "方案难以回头".into() }], ..base(TurnType::Continue, &[OnTrack]) };
        assert_eq!(trigger(&asked, &quiet, &pace), Some(Trigger::Escalated));

        // A doubt that was reviewed a moment ago does not start another review; a new event does.
        let recently = Pace { recent: vec![(Trigger::Drift, 18)], ..Default::default() };
        assert_eq!(trigger(&base(TurnType::Continue, &[MaybeOff]), &quiet, &recently), None);
        assert_eq!(trigger(&base(TurnType::Continue, &[OnTrack, OffGoal]), &quiet, &recently), Some(Trigger::Disagreement));
        let both_off = Checked { concerns: concerned.concerns, ..base(TurnType::Continue, &[OffGoal, MaybeOff]) };
        assert_eq!(trigger(&both_off, &quiet, &pace), Some(Trigger::Drift));
        assert_eq!(trigger(&both_off, &quiet, &recently), None);
        let split_recently = Pace { recent: vec![(Trigger::Disagreement, 17)], ..Default::default() };
        assert_eq!(trigger(&base(TurnType::Continue, &[OffGoal, OnTrack]), &quiet, &split_recently), None);
        assert_eq!(trigger(&both_off, &quiet, &split_recently), Some(Trigger::Drift));
        assert_eq!(trigger(&base(TurnType::ClaimsDone, &[MaybeOff]), &quiet, &recently), Some(Trigger::Completion));
        let a_while_ago = Pace { recent: vec![(Trigger::Drift, 16)], ..Default::default() };
        assert_eq!(trigger(&base(TurnType::Continue, &[MaybeOff]), &quiet, &a_while_ago), Some(Trigger::Drift));

        let due = Pace { turns_since_review: 11, review_every: 12, ..Default::default() };
        assert_eq!(trigger(&base(TurnType::Continue, &[OnTrack]), &quiet, &due), Some(Trigger::Periodic));
        let not_yet = Pace { turns_since_review: 10, review_every: 12, ..Default::default() };
        assert_eq!(trigger(&base(TurnType::Continue, &[OnTrack]), &quiet, &not_yet), None);
        let deep = Pace { every_turn: true, ..Default::default() };
        assert_eq!(trigger(&base(TurnType::Continue, &[OnTrack]), &quiet, &deep), Some(Trigger::Periodic));
        assert_eq!(trigger(&base(TurnType::Chat, &[OnTrack]), &quiet, &deep), None);
    }
}
