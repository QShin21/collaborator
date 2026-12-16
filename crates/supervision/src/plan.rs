//! Independent plans.
//!
//! When the user states a new task, each seat's strong model writes its own plan before it can
//! see what the assistant proposes: it is shown the user's words and the facts of the
//! conversation, and nothing the assistant said. Once the assistant has proposed its plan, one
//! request lays that plan next to the independent ones, decision by decision.

use crate::check::SeatFailure;
use crate::context::Material;
use crate::model::{self, BoxFuture, CallRecord, Failure, Models, Tier};
use crate::prompt;
use crate::review::{decision_line, shuffle, tag, tidy_decisions};
use crate::words::{clean, distinct};
use collab_core::review::{ComparePoint, Comparison, DecisionDraft, Intake, IntakeKind, Proposal, ProposalPoint, Seat};
use collab_core::state::{GoalChange, StateUpdate, TaskState};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const MAX_POINTS: usize = 6;
const MAX_COMPARED: usize = 10;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct IntakeOutcome {
    pub calls: Vec<CallRecord>,
    /// `None` when no model answered.
    pub intake: Option<Intake>,
    pub failed: Vec<SeatFailure>,
}

impl IntakeOutcome {
    /// The message opens a task for which independent plans are worth their cost.
    pub fn wants_plans(&self) -> bool {
        self.intake.as_ref().is_some_and(|intake| {
            matches!(intake.kind, IntakeKind::NewTask | IntakeKind::GoalChange) && intake.worth_planning && !intake.task.trim().is_empty()
        })
    }
}

/// Look at the message the user has just sent. One fast model is enough; the next seat's is asked
/// only when the one before it failed.
pub async fn intake(models: &dyn Models, seats: &[Seat], material: &Material, state: &TaskState) -> IntakeOutcome {
    let mut outcome = IntakeOutcome::default();
    let ask = prompt::intake(material, state);
    for seat in seats {
        let (record, result) = model::call::<Intake>(models, *seat, Tier::Fast, ask.clone()).await;
        outcome.calls.push(record);
        match result {
            Ok(intake) => {
                outcome.intake = Some(Intake {
                    task: clean(&intake.task, 600),
                    constraints: distinct(intake.constraints.iter().map(|item| clean(item, 300)), 6),
                    acceptance: distinct(intake.acceptance.iter().map(|item| clean(item, 300)), 6),
                    ..intake
                });
                break;
            }
            Err(failure) => outcome.failed.push(SeatFailure { seat: *seat, code: failure.code }),
        }
    }
    outcome
}

/// What the user's message changes in the task state, before the assistant has answered.
/// `turn` is the turn the message opened and `said` the message itself.
pub fn state_update(intake: &Intake, state: &TaskState, turn: u32, said: &str) -> Option<StateUpdate> {
    let confirmed = state.goal.as_ref().is_some_and(|goal| goal.user_confirmed);
    let goal_change = match intake.kind {
        IntakeKind::Chat => return None,
        IntakeKind::NewTask => GoalChange::Replaced,
        // A change of scope keeps what was agreed for the task so far. A goal the user confirmed
        // by hand is not rewritten silently, though: there, the change is put to them.
        IntakeKind::GoalChange if confirmed => GoalChange::Replaced,
        IntakeKind::GoalChange => GoalChange::Refined,
        IntakeKind::FollowUp | IntakeKind::Answer => GoalChange::None,
    };
    let changes_goal = goal_change != GoalChange::None && !intake.task.is_empty();
    if !changes_goal && intake.constraints.is_empty() && intake.acceptance.is_empty() {
        return None;
    }
    Some(StateUpdate {
        goal_change: if changes_goal { goal_change } else { GoalChange::None },
        goal_text: if changes_goal { intake.task.clone() } else { String::new() },
        goal_basis: if changes_goal { format!("用户在第 {turn} 轮说：{}", clean(said, 200)) } else { String::new() },
        add_constraints: intake.constraints.clone(),
        add_acceptance: intake.acceptance.clone(),
        ..Default::default()
    })
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SeatProposal {
    pub seat: Seat,
    pub proposal: Proposal,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProposalOutcome {
    pub calls: Vec<CallRecord>,
    pub proposals: Vec<SeatProposal>,
    pub failed: Vec<SeatFailure>,
}

fn tidy(proposal: Proposal) -> Proposal {
    let mut points: Vec<ProposalPoint> = proposal
        .points
        .into_iter()
        .map(|p| ProposalPoint {
            question: clean(&p.question, 240),
            choice: clean(&p.choice, 300),
            why: clean(&p.why, 300),
            alternatives: clean(&p.alternatives, 300),
        })
        .filter(|p| !p.question.is_empty() && !p.choice.is_empty())
        .collect();
    points.truncate(MAX_POINTS);
    let list = |items: &[String], max: usize| distinct(items.iter().map(|item| clean(item, 300)), max);
    Proposal {
        approach: clean(&proposal.approach, 600),
        points,
        steps: list(&proposal.steps, 8),
        risks: list(&proposal.risks, 5),
        acceptance: list(&proposal.acceptance, 6),
        questions: list(&proposal.questions, 4),
    }
}

/// Ask every seat's strong model for a plan of its own. `material` must have been built with
/// `facts_only`, so that nothing the assistant said is in it.
pub async fn propose(models: &dyn Models, seats: &[Seat], material: &Material, state: &TaskState, task: &Intake) -> ProposalOutcome {
    let ask = prompt::proposal(material, state, task);
    let calls: Vec<BoxFuture<'_, (CallRecord, Result<Proposal, Failure>)>> =
        seats.iter().map(|seat| Box::pin(model::call::<Proposal>(models, *seat, Tier::Strong, ask.clone())) as BoxFuture<'_, _>).collect();
    let mut outcome = ProposalOutcome::default();
    for (seat, (record, result)) in seats.iter().zip(model::join_all(calls).await) {
        outcome.calls.push(record);
        match result.map(tidy) {
            Ok(proposal) if !proposal.approach.is_empty() || !proposal.points.is_empty() => outcome.proposals.push(SeatProposal { seat: *seat, proposal }),
            Ok(_) => outcome.failed.push(SeatFailure { seat: *seat, code: "invalid_output".to_string() }),
            Err(failure) => outcome.failed.push(SeatFailure { seat: *seat, code: failure.code }),
        }
    }
    outcome
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PointEntry {
    /// `P1`, `P2`, … in the order the comparison was shown them.
    pub id: String,
    pub seat: Seat,
    pub point: ProposalPoint,
}

/// The assistant's plan next to the independent ones. This is what is stored and shown.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Compared {
    /// The turn in which the assistant proposed its plan.
    pub turn: u32,
    pub points: Vec<ComparePoint>,
    /// The independent plans' decision points that `points` refers to.
    pub entries: Vec<PointEntry>,
    pub decisions: Vec<DecisionDraft>,
    /// The seat whose model made the comparison.
    pub by: Seat,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompareOutcome {
    pub calls: Vec<CallRecord>,
    /// `None` when no model could make the comparison.
    pub compared: Option<Compared>,
    pub failed: Vec<SeatFailure>,
}

fn number(proposals: &[SeatProposal], seed: &str) -> Vec<PointEntry> {
    let mut points: Vec<(Seat, ProposalPoint)> = proposals.iter().flat_map(|p| p.proposal.points.iter().cloned().map(move |point| (p.seat, point))).collect();
    shuffle(&mut points, &format!("{seed}:P"));
    points.into_iter().enumerate().map(|(i, (seat, point))| PointEntry { id: format!("P{}", i + 1), seat, point }).collect()
}

/// The numbered list the comparison reads. Nothing in it says which reviewer wrote what.
fn listing(proposals: &[SeatProposal], entries: &[PointEntry], seed: &str) -> String {
    let mut approaches: Vec<&str> = proposals.iter().map(|p| p.proposal.approach.as_str()).filter(|a| !a.is_empty()).collect();
    shuffle(&mut approaches, &format!("{seed}:S"));
    let mut out = Vec::new();
    let mut part = |title: &str, lines: Vec<String>| {
        if !lines.is_empty() {
            out.push(format!("## {title}\n{}", lines.join("\n")));
        }
    };
    part("独立方案的整体思路（顺序是打乱的）", approaches.iter().enumerate().map(|(i, approach)| format!("- S{}：{approach}", i + 1)).collect());
    part(
        "独立方案的决策点",
        entries
            .iter()
            .map(|entry| {
                let point = &entry.point;
                let mut line = format!("- {}：{} 选择：{}", entry.id, point.question, point.choice);
                for (label, value) in [("理由", &point.why), ("放弃的做法", &point.alternatives)] {
                    if !value.is_empty() {
                        line.push_str(&format!("；{label}：{value}"));
                    }
                }
                line
            })
            .collect(),
    );
    let gather = |items: fn(&Proposal) -> &Vec<String>, tag: &str| {
        let mut all: Vec<String> = proposals.iter().flat_map(|p| items(&p.proposal).iter().cloned()).collect();
        shuffle(&mut all, &format!("{seed}:{tag}"));
        distinct(all, 8).into_iter().map(|item| format!("- {item}")).collect::<Vec<_>>()
    };
    part("独立方案提到的风险", gather(|p| &p.risks, "risks"));
    part("独立方案的验证办法", gather(|p| &p.acceptance, "acceptance"));
    out.join("\n\n")
}

fn settle(answer: Comparison, entries: &[PointEntry]) -> (Vec<ComparePoint>, Vec<DecisionDraft>) {
    let mut covered: BTreeSet<String> = BTreeSet::new();
    let mut points = Vec::new();
    for point in answer.points {
        let mut ids: Vec<String> = Vec::new();
        for id in point.point_ids.iter().map(|id| tag(id)) {
            if entries.iter().any(|entry| entry.id == id) && !ids.contains(&id) {
                ids.push(id);
            }
        }
        let question = clean(&point.question, 240);
        if question.is_empty() || points.len() >= MAX_COMPARED {
            continue;
        }
        covered.extend(ids.iter().cloned());
        points.push(ComparePoint {
            question,
            gpt: clean(&point.gpt, 400),
            point_ids: ids,
            recommendation: clean(&point.recommendation, 300),
            reason: clean(&point.reason, 400),
        });
    }
    // A decision point the comparison passed over is still shown, as a point of its own without
    // a recommendation.
    for entry in entries.iter().filter(|entry| !covered.contains(&entry.id)) {
        points.push(ComparePoint { question: entry.point.question.clone(), point_ids: vec![entry.id.clone()], ..Default::default() });
    }
    (points, tidy_decisions(answer.decisions, 3))
}

/// Lay the assistant's plan (the current turn of `material`) next to the independent ones.
pub async fn compare(models: &dyn Models, seats: &[Seat], material: &Material, state: &TaskState, proposals: &[SeatProposal], seed: &str) -> CompareOutcome {
    let mut outcome = CompareOutcome::default();
    if proposals.is_empty() {
        return outcome;
    }
    let entries = number(proposals, seed);
    let ask = prompt::compare(material, state, &listing(proposals, &entries, seed));
    for seat in seats {
        let (mut record, result) = model::call::<Comparison>(models, *seat, Tier::Strong, ask.clone()).await;
        let usable = result
            .map_err(|failure| failure.code)
            .and_then(|answer| if answer.points.iter().any(|p| !p.question.trim().is_empty()) { Ok(answer) } else { Err("invalid_output".to_string()) });
        match usable {
            Ok(answer) => {
                outcome.calls.push(record);
                let (points, decisions) = settle(answer, &entries);
                outcome.compared = Some(Compared { turn: material.turn, points, entries, decisions, by: *seat });
                break;
            }
            Err(code) => {
                if record.ok {
                    record.ok = false;
                    record.error = Some(code.clone());
                    record.error_detail = Some("对比里没有任何一点".to_string());
                }
                outcome.calls.push(record);
                outcome.failed.push(SeatFailure { seat: *seat, code });
            }
        }
    }
    outcome
}

/// For the comparison's decision cards in a notice or a log line.
pub fn decision_summary(decision: &DecisionDraft) -> String {
    decision_line(decision)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{self, Budget, Request};
    use crate::model::Kind;
    use crate::model::testing::Scripted;
    use crate::render::testing::{answer as said, run as ran, thread, turn_of, user};
    use collab_core::state::Role;
    use collab_core::transcript::ThreadSnapshot;
    use serde_json::{Value, json};

    fn conversation() -> ThreadSnapshot {
        thread(vec![
            turn_of(vec![
                user("看一下导入模块现在怎么处理中断"),
                ran("rg resume src/import", 0, "src/import/job.rs: // TODO resume"),
                said("现在中断后只能从头重跑。"),
            ]),
            turn_of(vec![
                user("给订单导入加断点续传，重复导入不能产生重复行，不要引入新的依赖"),
                said("我的方案：把进度写进本地文件，重启后从文件里的偏移继续。"),
            ]),
        ])
    }

    fn material(snapshot: &ThreadSnapshot, state: &TaskState, facts_only: bool) -> Material {
        context::build(&Request { snapshot, turn: 2, send_from: 0, state, budget: Budget::STRONG, cache: false, facts_only })
    }

    fn intake_answer(kind: &str, worth: bool) -> Value {
        json!({ "kind": kind, "task": "给订单导入加断点续传", "constraints": ["不引入新的依赖", "不要引入新依赖"], "acceptance": ["重复导入不产生重复行"], "worth_planning": worth })
    }

    fn plan(approach: &str, points: Value) -> Value {
        json!({ "approach": approach, "points": points, "steps": ["建游标表", "改导入循环"], "risks": ["游标和数据不在一个事务里会不一致"], "acceptance": ["中断后重跑，行数不变"], "questions": [] })
    }

    fn point(question: &str, choice: &str) -> Value {
        json!({ "question": question, "choice": choice, "why": "和数据在同一个事务里", "alternatives": "本地文件，简单但会和数据不一致" })
    }

    #[tokio::test]
    async fn a_new_task_is_recognised_before_the_assistant_answers() {
        let (snapshot, state) = (conversation(), TaskState::default());
        let material = material(&snapshot, &state, true);
        let models = Scripted::new().fail(1, Kind::Intake, "overloaded").answer(2, Kind::Intake, intake_answer("new_task", true));
        let outcome = intake(&models, &[1, 2], &material, &state).await;
        assert!(outcome.wants_plans());
        assert_eq!((outcome.calls.len(), outcome.failed.as_slice()), (2, &[SeatFailure { seat: 1, code: "overloaded".into() }][..]));
        let found = outcome.intake.unwrap();
        assert_eq!(found.constraints, ["不引入新的依赖"], "the same constraint twice is one constraint");
        assert!(models.requests(Kind::Intake).iter().all(|(_, tier, _)| *tier == Tier::Fast));

        // The task state has the goal before the first check of the turn.
        let mut state = TaskState::default();
        let update = state_update(&found, &state, 2, "给订单导入加断点续传，重复导入不能产生重复行，不要引入新的依赖").unwrap();
        assert_eq!(update.goal_basis, "用户在第 2 轮说：给订单导入加断点续传，重复导入不能产生重复行，不要引入新的依赖");
        state.apply(&update, 2, Role::Primary);
        assert_eq!((state.goal_version(), state.constraints.len(), state.acceptance.len()), (1, 1, 1));

        let not_worth = IntakeOutcome { intake: Some(Intake { worth_planning: false, ..found.clone() }), ..Default::default() };
        let follow_up = IntakeOutcome { intake: Some(Intake { kind: IntakeKind::FollowUp, ..found.clone() }), ..Default::default() };
        assert!(!not_worth.wants_plans() && !follow_up.wants_plans() && !IntakeOutcome::default().wants_plans());
        let nobody = intake(&Scripted::new().fail(1, Kind::Intake, "auth"), &[1], &material, &state).await;
        assert!(nobody.intake.is_none() && !nobody.wants_plans());
    }

    #[test]
    fn what_a_message_changes_depends_on_its_kind_and_on_what_the_user_confirmed() {
        let message = |kind, task: &str| Intake { kind, task: task.into(), constraints: vec!["不动支付模块".into()], ..Default::default() };
        let mut state = TaskState::default();
        state.apply(&state_update(&message(IntakeKind::NewTask, "导入支持断点续传"), &state, 1, "…").unwrap(), 1, Role::Primary);
        state.apply(&StateUpdate { add_acceptance: vec!["重复导入不产生重复行".into()], ..Default::default() }, 1, Role::Primary);

        // A change of scope keeps the version and what was agreed so far.
        let wider = state_update(&message(IntakeKind::GoalChange, "导入支持断点续传，也支持 CSV"), &state, 3, "也要支持 CSV").unwrap();
        assert_eq!(wider.goal_change, GoalChange::Refined);
        state.apply(&wider, 3, Role::Primary);
        assert_eq!((state.goal_version(), state.goal.as_ref().unwrap().text.as_str(), state.acceptance.len()), (1, "导入支持断点续传，也支持 CSV", 1));

        // A follow-up only adds what the user newly asked for; small talk changes nothing.
        let follow = state_update(
            &Intake { kind: IntakeKind::FollowUp, task: "x".into(), acceptance: vec!["导入一万行不超过十秒".into()], ..Default::default() },
            &state,
            4,
            "…",
        )
        .unwrap();
        assert_eq!((follow.goal_change, follow.goal_text.as_str(), follow.add_acceptance.len()), (GoalChange::None, "", 1));
        assert_eq!(state_update(&Intake { kind: IntakeKind::Answer, ..Default::default() }, &state, 4, "好"), None);
        assert_eq!(state_update(&message(IntakeKind::Chat, "x"), &state, 4, "…"), None);

        // A new task starts a new version. Constraints stay.
        state.apply(&state_update(&message(IntakeKind::NewTask, "给报表加导出功能"), &state, 5, "…").unwrap(), 5, Role::Primary);
        assert_eq!((state.goal_version(), state.constraints.len(), state.acceptance.len()), (2, 1, 0));

        // Once the user confirmed the goal by hand, a change is proposed to them instead.
        let current = state.goal.as_ref().unwrap().text.clone();
        state.user_edit(&current, &["不动支付模块".to_string()], &[], 5);
        let update = state_update(&message(IntakeKind::GoalChange, "报表导出改成后台任务并发邮件"), &state, 6, "改成后台任务，做完发邮件").unwrap();
        let report = state.apply(&update, 6, Role::Primary);
        assert_eq!(report.goal_proposal.unwrap().basis, "用户在第 6 轮说：改成后台任务，做完发邮件");
        assert_eq!(state.goal_version(), 2);
    }

    #[tokio::test]
    async fn plans_are_written_without_the_assistants_words_and_compared_point_by_point() {
        let (snapshot, state) = (conversation(), TaskState::default());
        let task = Intake { kind: IntakeKind::NewTask, worth_planning: true, task: "给订单导入加断点续传".into(), ..Default::default() };
        let models = Scripted::new()
            .answer(1, Kind::Proposal, plan("用数据库里的游标表记录进度", json!([point("进度记在哪里", "数据库的游标表"), point("怎样保证不重复", "唯一键加 upsert"), point("", "没有问题的点")])))
            .answer(2, Kind::Proposal, plan("每批提交后记录偏移", json!([point("进度记在哪里", "和数据同一个事务里的偏移表")])))
            .script(1, Kind::Compare, |ask| {
                let listing = &ask.blocks[0].text;
                let ids: Vec<String> = listing.lines().filter(|l| l.contains("进度记在哪里")).map(|l| l.trim_start_matches("- ").chars().take_while(char::is_ascii_alphanumeric).collect()).collect();
                Ok(json!({
                    "points": [
                        { "question": "进度记在哪里", "gpt": "本地文件", "point_ids": [ids[0].to_lowercase(), ids[1], "P9"], "reason": "文件和数据不在一个事务里，崩溃后会不一致", "recommendation": "记在数据库里" },
                        { "question": "要不要加超时", "gpt": "没有提", "point_ids": [], "reason": "", "recommendation": "" },
                        { "question": " ", "gpt": "", "point_ids": [], "reason": "", "recommendation": "" }
                    ],
                    "decisions": [{ "question": "旧的导入记录要不要迁移？", "options": [{ "label": "迁移", "cost": "要停机" }, { "label": "不迁移", "cost": "旧任务不能续传" }], "recommended": -1, "why": "" }]
                }))
            });
        let facts = material(&snapshot, &state, true);
        let proposed = propose(&models, &[1, 2], &facts, &state, &task).await;
        assert_eq!((proposed.proposals.len(), proposed.failed.len(), proposed.calls.len()), (2, 0, 2));
        assert_eq!(proposed.proposals[0].proposal.points.len(), 2, "a point without a question is dropped");
        for (_, tier, ask) in models.requests(Kind::Proposal) {
            let text = ask.text();
            assert_eq!(tier, Tier::Strong);
            assert!(text.contains("不要引入新的依赖") && text.contains("【命令】rg resume src/import → 成功"));
            assert!(!text.contains("本地文件") && !text.contains("只能从头重跑"), "the assistant's words must not reach a planner");
        }

        let full = material(&snapshot, &state, false);
        let outcome = compare(&models, &[1, 2], &full, &state, &proposed.proposals, "thread-1:2").await;
        let listing = &models.requests(Kind::Compare)[0].2.blocks[0].text;
        assert!(listing.starts_with("## GPT 的方案（第 2 轮）\n### 第 2 轮") && listing.contains("【GPT 的回答】\n我的方案：把进度写进本地文件"));
        assert!(listing.contains("## 独立方案的整体思路（顺序是打乱的）\n- S1：") && listing.contains("- S2："));
        assert!(listing.contains("选择：数据库的游标表；理由：和数据在同一个事务里；放弃的做法：本地文件，简单但会和数据不一致"), "{listing}");
        assert!(listing.contains("## 独立方案提到的风险\n- 游标和数据不在一个事务里会不一致\n\n## 独立方案的验证办法\n- 中断后重跑，行数不变"), "{listing}");
        let compared = outcome.compared.unwrap();
        assert_eq!((compared.turn, compared.by, compared.entries.len(), outcome.calls.len()), (2, 1, 3, 1));
        assert_eq!(compared.points.len(), 3);
        assert_eq!((compared.points[0].point_ids.len(), compared.points[0].recommendation.as_str()), (2, "记在数据库里"));
        assert!(compared.points[1].point_ids.is_empty());
        // The point the comparison passed over is still there.
        let passed_over = &compared.points[2];
        assert_eq!((passed_over.question.as_str(), passed_over.recommendation.as_str()), ("怎样保证不重复", ""));
        let entry = compared.entries.iter().find(|e| e.id == passed_over.point_ids[0]).unwrap();
        assert_eq!((entry.seat, entry.point.choice.as_str()), (1, "唯一键加 upsert"));
        assert_eq!(compared.decisions.len(), 1);
        assert!(decision_summary(&compared.decisions[0]).ends_with("评审没有推荐"));
        assert_eq!(serde_json::from_value::<Compared>(serde_json::to_value(&compared).unwrap()).unwrap(), compared);
    }

    #[tokio::test]
    async fn a_failed_planner_or_comparison_is_reported_and_the_rest_goes_on() {
        let (snapshot, state) = (conversation(), TaskState::default());
        let facts = material(&snapshot, &state, true);
        let task = Intake { task: "给订单导入加断点续传".into(), ..Default::default() };
        let models = Scripted::new()
            .answer(1, Kind::Proposal, plan("", json!([])))
            .answer(2, Kind::Proposal, plan("每批提交后记录偏移", json!([point("进度记在哪里", "偏移表")])))
            .answer(1, Kind::Compare, json!({ "points": [], "decisions": [] }))
            .fail(2, Kind::Compare, "timeout");
        let proposed = propose(&models, &[1, 2], &facts, &state, &task).await;
        assert_eq!(proposed.proposals.iter().map(|p| p.seat).collect::<Vec<_>>(), [2]);
        assert_eq!(proposed.failed, [SeatFailure { seat: 1, code: "invalid_output".into() }]);

        let outcome = compare(&models, &[1, 2], &material(&snapshot, &state, false), &state, &proposed.proposals, "s").await;
        assert!(outcome.compared.is_none());
        assert_eq!(outcome.failed.iter().map(|f| f.code.as_str()).collect::<Vec<_>>(), ["invalid_output", "timeout"]);
        assert_eq!(outcome.calls.iter().map(|c| c.ok).collect::<Vec<_>>(), [false, false]);
        let none = compare(&models, &[1, 2], &material(&snapshot, &state, false), &state, &[], "s").await;
        assert_eq!(none, CompareOutcome::default());
    }
}
