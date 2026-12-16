//! The task state shown in the panel, and the rules for changing it.
//!
//! Reviewer models never rewrite the state. They return a [`StateUpdate`] that refers to existing
//! entries by id, and [`TaskState::apply`] decides what is accepted. Two rules matter most:
//! what the user stated or confirmed is never dropped or reworded by a model, and constraints are
//! append-only for models.

use crate::text::{one_line, similarity, truncate_chars};
use serde::{Deserialize, Serialize};

const MAX_GOAL_CHARS: usize = 300;
const MAX_ITEM_CHARS: usize = 200;
const MAX_EVIDENCE_CHARS: usize = 240;
const MAX_ATTEMPTS: usize = 30;
const MAX_GOAL_HISTORY: usize = 10;
/// Two entries this similar are treated as the same entry.
const SAME_ITEM: f64 = 0.55;

/// Direction verdict. The order is from least to most worrying, so `max` gives the more cautious.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    #[default]
    OnTrack,
    MaybeOff,
    Looping,
    OffGoal,
}

impl Verdict {
    /// The wording used in the panel and in text sent back to the assistant.
    pub fn label(self) -> &'static str {
        match self {
            Verdict::OnTrack => "方向正常",
            Verdict::MaybeOff => "可能偏离",
            Verdict::OffGoal => "已偏离目标",
            Verdict::Looping => "原地打转",
        }
    }

    pub fn is_ok(self) -> bool {
        self == Verdict::OnTrack
    }
}

/// Progress of one piece of work, from announced to checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Progress {
    #[default]
    Planned,
    InProgress,
    /// The assistant said it is done; nothing backs that up yet.
    Claimed,
    /// A command result, test run or file change supports it.
    Evidenced,
    /// Checked against the acceptance criteria.
    Accepted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AcceptanceStatus {
    #[default]
    Unmet,
    Claimed,
    Evidenced,
    Met,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AssumptionStatus {
    #[default]
    Unverified,
    Verified,
    Refuted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Worked,
    Failed,
    Partial,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Goal {
    pub version: u32,
    pub text: String,
    /// The turn (1-based) in which this version was stated.
    pub source_turn: u32,
    /// The user edited or confirmed it in the panel.
    #[serde(default)]
    pub user_confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Constraint {
    pub id: String,
    pub text: String,
    pub source_turn: u32,
    #[serde(default)]
    pub user_confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Acceptance {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub status: AcceptanceStatus,
    #[serde(default)]
    pub evidence: String,
    pub source_turn: u32,
    #[serde(default)]
    pub updated_turn: u32,
    #[serde(default)]
    pub user_confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Milestone {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub status: Progress,
    #[serde(default)]
    pub evidence: String,
    #[serde(default)]
    pub updated_turn: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Assumption {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub status: AssumptionStatus,
    #[serde(default)]
    pub turn: u32,
}

/// One entry of the "what has been tried" ledger, used to spot going in circles.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Attempt {
    pub id: String,
    pub what: String,
    #[serde(default)]
    pub outcome: Outcome,
    /// The turn of the latest try.
    pub turn: u32,
    /// How many times essentially the same thing was tried.
    #[serde(default = "one")]
    pub tries: u32,
}

fn one() -> u32 {
    1
}

/// A superseded goal together with what belonged to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GoalRecord {
    pub goal: Goal,
    /// The turn in which it was replaced.
    pub replaced_turn: u32,
    #[serde(default)]
    pub acceptance: Vec<Acceptance>,
    #[serde(default)]
    pub milestones: Vec<Milestone>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TaskState {
    #[serde(default)]
    pub goal: Option<Goal>,
    #[serde(default)]
    pub goal_history: Vec<GoalRecord>,
    #[serde(default)]
    pub constraints: Vec<Constraint>,
    #[serde(default)]
    pub acceptance: Vec<Acceptance>,
    #[serde(default)]
    pub milestones: Vec<Milestone>,
    #[serde(default)]
    pub assumptions: Vec<Assumption>,
    #[serde(default)]
    pub attempts: Vec<Attempt>,
    /// Source of the numeric part of new ids. Ids are never reused within a thread.
    #[serde(default)]
    next_id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GoalChange {
    #[default]
    None,
    /// Same goal, stated more precisely.
    Refined,
    /// The user asked for something different.
    Replaced,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AcceptanceUpdate {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub status: AcceptanceStatus,
    #[serde(default)]
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MilestoneUpdate {
    /// Empty for a milestone that is not in the state yet.
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: Progress,
    #[serde(default)]
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AssumptionUpdate {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub status: AssumptionStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AttemptNote {
    #[serde(default)]
    pub what: String,
    #[serde(default)]
    pub outcome: Outcome,
    /// The reviewer believes this repeats an earlier attempt.
    #[serde(default)]
    pub repeats_earlier: bool,
}

/// What one reviewer proposes to change in the task state after looking at a turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct StateUpdate {
    #[serde(default)]
    pub goal_change: GoalChange,
    #[serde(default)]
    pub goal_text: String,
    /// The user's words that justify a goal change.
    #[serde(default)]
    pub goal_basis: String,
    #[serde(default)]
    pub add_constraints: Vec<String>,
    #[serde(default)]
    pub add_acceptance: Vec<String>,
    #[serde(default)]
    pub acceptance: Vec<AcceptanceUpdate>,
    #[serde(default)]
    pub milestones: Vec<MilestoneUpdate>,
    #[serde(default)]
    pub assumptions: Vec<AssumptionUpdate>,
    #[serde(default)]
    pub attempt: AttemptNote,
}

/// Whose update is being applied when two reviewers looked at the same turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Updates everything.
    Primary,
    /// Applied after the primary. May add constraints and acceptance criteria the primary missed
    /// and may lower a status the primary raised, but cannot raise one: progress counts only
    /// when no reviewer objects.
    Secondary,
}

/// A goal change that could not be applied because the user had confirmed the current goal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalProposal {
    pub text: String,
    pub basis: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ApplyReport {
    /// A new goal version was created.
    pub goal_replaced: bool,
    /// The model wants to change a goal the user confirmed; ask the user.
    pub goal_proposal: Option<GoalProposal>,
    pub added_constraints: usize,
    pub added_acceptance: usize,
}

fn clean(text: &str, max: usize) -> String {
    truncate_chars(&one_line(text), max)
}

impl TaskState {
    fn new_id(&mut self, prefix: char) -> String {
        self.next_id += 1;
        format!("{prefix}{}", self.next_id)
    }

    pub fn goal_version(&self) -> u32 {
        self.goal.as_ref().map(|g| g.version).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.goal.is_none() && self.constraints.is_empty() && self.acceptance.is_empty() && self.milestones.is_empty()
    }

    /// Apply a reviewer's proposed changes for `turn` (1-based).
    pub fn apply(&mut self, update: &StateUpdate, turn: u32, role: Role) -> ApplyReport {
        let mut report = ApplyReport::default();
        if role == Role::Primary {
            self.apply_goal(update, turn, &mut report);
        }
        for text in &update.add_constraints {
            let text = clean(text, MAX_ITEM_CHARS);
            if !text.is_empty() && !self.constraints.iter().any(|c| similarity(&c.text, &text) >= SAME_ITEM) {
                let id = self.new_id('K');
                self.constraints.push(Constraint { id, text, source_turn: turn, user_confirmed: false });
                report.added_constraints += 1;
            }
        }
        for text in &update.add_acceptance {
            let text = clean(text, MAX_ITEM_CHARS);
            if !text.is_empty() && !self.acceptance.iter().any(|a| similarity(&a.text, &text) >= SAME_ITEM) {
                let id = self.new_id('A');
                self.acceptance.push(Acceptance { id, text, source_turn: turn, updated_turn: turn, ..Default::default() });
                report.added_acceptance += 1;
            }
        }
        for u in &update.acceptance {
            if let Some(a) = self.acceptance.iter_mut().find(|a| a.id == u.id) {
                let allowed = match role {
                    Role::Primary => true,
                    Role::Secondary => u.status < a.status,
                };
                if allowed && (a.status != u.status || !u.evidence.is_empty()) {
                    a.status = u.status;
                    a.evidence = clean(&u.evidence, MAX_EVIDENCE_CHARS);
                    a.updated_turn = turn;
                }
            }
        }
        for u in &update.milestones {
            self.apply_milestone(u, turn, role);
        }
        if role == Role::Primary {
            for u in &update.assumptions {
                self.apply_assumption(u, turn);
            }
            self.apply_attempt(&update.attempt, turn);
        }
        report
    }

    fn apply_goal(&mut self, update: &StateUpdate, turn: u32, report: &mut ApplyReport) {
        let text = clean(&update.goal_text, MAX_GOAL_CHARS);
        if text.is_empty() {
            return;
        }
        let Some(current) = self.goal.as_mut() else {
            self.goal = Some(Goal { version: 1, text, source_turn: turn, user_confirmed: false });
            return;
        };
        if similarity(&current.text, &text) > 0.9 {
            return;
        }
        match update.goal_change {
            GoalChange::None => {}
            GoalChange::Refined => {
                if !current.user_confirmed {
                    current.text = text;
                }
            }
            GoalChange::Replaced => {
                if current.user_confirmed {
                    report.goal_proposal = Some(GoalProposal { text, basis: clean(&update.goal_basis, MAX_EVIDENCE_CHARS) });
                } else {
                    self.replace_goal(text, turn, false);
                    report.goal_replaced = true;
                }
            }
        }
    }

    /// Start a new goal version. What belonged to the old goal moves into the history; constraints
    /// stay, and so do acceptance criteria the user confirmed.
    fn replace_goal(&mut self, text: String, turn: u32, user_confirmed: bool) {
        let version = self.goal_version() + 1;
        if let Some(old) = self.goal.take() {
            let (kept, archived): (Vec<_>, Vec<_>) = std::mem::take(&mut self.acceptance).into_iter().partition(|a| a.user_confirmed);
            self.acceptance = kept;
            self.goal_history.push(GoalRecord {
                goal: old,
                replaced_turn: turn,
                acceptance: archived,
                milestones: std::mem::take(&mut self.milestones),
            });
            if self.goal_history.len() > MAX_GOAL_HISTORY {
                let extra = self.goal_history.len() - MAX_GOAL_HISTORY;
                self.goal_history.drain(..extra);
            }
            self.assumptions.clear();
            self.attempts.clear();
        }
        self.goal = Some(Goal { version, text, source_turn: turn, user_confirmed });
    }

    fn apply_milestone(&mut self, u: &MilestoneUpdate, turn: u32, role: Role) {
        let title = clean(&u.title, MAX_ITEM_CHARS);
        let existing = if u.id.is_empty() {
            self.milestones.iter().position(|m| !title.is_empty() && similarity(&m.title, &title) >= SAME_ITEM)
        } else {
            self.milestones.iter().position(|m| m.id == u.id)
        };
        match (existing, role) {
            (Some(i), Role::Primary) => {
                let m = &mut self.milestones[i];
                if m.status != u.status || !u.evidence.is_empty() {
                    m.status = u.status;
                    m.evidence = clean(&u.evidence, MAX_EVIDENCE_CHARS);
                    m.updated_turn = turn;
                }
            }
            (Some(i), Role::Secondary) => {
                let m = &mut self.milestones[i];
                if u.status < m.status {
                    m.status = u.status;
                    m.evidence = clean(&u.evidence, MAX_EVIDENCE_CHARS);
                    m.updated_turn = turn;
                }
            }
            (None, Role::Primary) if !title.is_empty() && u.id.is_empty() => {
                let id = self.new_id('M');
                self.milestones.push(Milestone {
                    id,
                    title,
                    status: u.status,
                    evidence: clean(&u.evidence, MAX_EVIDENCE_CHARS),
                    updated_turn: turn,
                });
            }
            _ => {}
        }
    }

    fn apply_assumption(&mut self, u: &AssumptionUpdate, turn: u32) {
        let text = clean(&u.text, MAX_ITEM_CHARS);
        let existing = if u.id.is_empty() {
            self.assumptions.iter().position(|a| !text.is_empty() && similarity(&a.text, &text) >= SAME_ITEM)
        } else {
            self.assumptions.iter().position(|a| a.id == u.id)
        };
        match existing {
            Some(i) => {
                self.assumptions[i].status = u.status;
                self.assumptions[i].turn = turn;
            }
            None if !text.is_empty() && u.id.is_empty() => {
                let id = self.new_id('S');
                self.assumptions.push(Assumption { id, text, status: u.status, turn });
            }
            None => {}
        }
    }

    fn apply_attempt(&mut self, note: &AttemptNote, turn: u32) {
        let what = clean(&note.what, MAX_ITEM_CHARS);
        if what.is_empty() {
            return;
        }
        // The reviewer's "this repeats an earlier attempt" is a hint; the wording decides which one.
        let threshold = if note.repeats_earlier { 0.3 } else { SAME_ITEM };
        let same = self
            .attempts
            .iter()
            .enumerate()
            .map(|(i, a)| (i, similarity(&a.what, &what)))
            .filter(|(_, s)| *s >= threshold)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
        match same {
            Some(i) => {
                let a = &mut self.attempts[i];
                if a.turn != turn {
                    a.tries += 1;
                }
                a.turn = turn;
                a.outcome = note.outcome;
            }
            None => {
                let id = self.new_id('T');
                self.attempts.push(Attempt { id, what, outcome: note.outcome, turn, tries: 1 });
                if self.attempts.len() > MAX_ATTEMPTS {
                    let extra = self.attempts.len() - MAX_ATTEMPTS;
                    self.attempts.drain(..extra);
                }
            }
        }
    }

    /// The highest number of failed tries of the same thing, with its description.
    pub fn worst_repeat(&self) -> Option<&Attempt> {
        self.attempts.iter().filter(|a| a.tries >= 2 && a.outcome != Outcome::Worked).max_by_key(|a| a.tries)
    }

    /// The user edited the goal box in the panel. One constraint or criterion per line.
    /// Everything the user leaves in the box counts as confirmed; lines they removed are dropped.
    pub fn user_edit(&mut self, goal: &str, constraints: &[String], acceptance: &[String], turn: u32) {
        let goal = clean(goal, MAX_GOAL_CHARS);
        if !goal.is_empty() {
            match self.goal.as_mut() {
                Some(g) if g.text == goal => g.user_confirmed = true,
                Some(g) if similarity(&g.text, &goal) >= SAME_ITEM => {
                    g.text = goal;
                    g.user_confirmed = true;
                }
                _ => self.replace_goal(goal, turn, true),
            }
        }
        let mut kept = Vec::new();
        for line in constraints {
            let text = clean(line, MAX_ITEM_CHARS);
            if text.is_empty() {
                continue;
            }
            match self.constraints.iter().find(|c| c.text == text) {
                Some(c) => kept.push(Constraint { user_confirmed: true, ..c.clone() }),
                None => {
                    let id = self.new_id('K');
                    kept.push(Constraint { id, text, source_turn: turn, user_confirmed: true });
                }
            }
        }
        self.constraints = kept;
        let mut kept = Vec::new();
        for line in acceptance {
            let text = clean(line, MAX_ITEM_CHARS);
            if text.is_empty() {
                continue;
            }
            match self.acceptance.iter().find(|a| a.text == text) {
                Some(a) => kept.push(Acceptance { user_confirmed: true, ..a.clone() }),
                None => {
                    let id = self.new_id('A');
                    kept.push(Acceptance { id, text, source_turn: turn, updated_turn: turn, user_confirmed: true, ..Default::default() });
                }
            }
        }
        self.acceptance = kept;
    }

    /// The user accepted a goal change that a reviewer had proposed.
    pub fn accept_goal_proposal(&mut self, text: &str, turn: u32) {
        let text = clean(text, MAX_GOAL_CHARS);
        if !text.is_empty() {
            self.replace_goal(text, turn, true);
        }
    }

    /// Work the assistant reported as done, most recent first. This is the "完成情况" list.
    pub fn reported_done(&self) -> Vec<&Milestone> {
        let mut done: Vec<&Milestone> = self.milestones.iter().filter(|m| m.status >= Progress::Claimed).collect();
        done.sort_by(|a, b| b.updated_turn.cmp(&a.updated_turn));
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn goal_update(change: GoalChange, text: &str) -> StateUpdate {
        StateUpdate { goal_change: change, goal_text: text.into(), ..Default::default() }
    }

    #[test]
    fn first_goal_is_set_regardless_of_change_flag() {
        let mut s = TaskState::default();
        s.apply(&goal_update(GoalChange::None, "把订单导入改成断点续传"), 1, Role::Primary);
        let g = s.goal.clone().unwrap();
        assert_eq!((g.version, g.source_turn, g.user_confirmed), (1, 1, false));
    }

    #[test]
    fn replaced_goal_bumps_version_and_archives_what_belonged_to_it() {
        let mut s = TaskState::default();
        s.apply(
            &StateUpdate {
                goal_text: "把订单导入改成断点续传".into(),
                add_constraints: vec!["不改表结构".into()],
                add_acceptance: vec!["中断后能续传".into()],
                milestones: vec![MilestoneUpdate { title: "游标表".into(), status: Progress::Claimed, ..Default::default() }],
                ..Default::default()
            },
            1,
            Role::Primary,
        );
        let report = s.apply(&goal_update(GoalChange::Replaced, "给报表页加导出 CSV 的按钮"), 5, Role::Primary);
        assert!(report.goal_replaced);
        assert_eq!(s.goal_version(), 2);
        assert_eq!(s.goal.as_ref().unwrap().source_turn, 5);
        assert_eq!(s.constraints.len(), 1, "constraints survive a goal change");
        assert!(s.acceptance.is_empty() && s.milestones.is_empty());
        assert_eq!(s.goal_history.len(), 1);
        assert_eq!(s.goal_history[0].replaced_turn, 5);
        assert_eq!(s.goal_history[0].acceptance.len(), 1);
        assert_eq!(s.goal_history[0].milestones.len(), 1);
    }

    #[test]
    fn a_model_cannot_replace_or_reword_a_goal_the_user_confirmed() {
        let mut s = TaskState::default();
        s.user_edit("把订单导入改成断点续传，不能丢数据", &[], &[], 2);
        assert!(s.goal.as_ref().unwrap().user_confirmed);
        let report = s.apply(&goal_update(GoalChange::Replaced, "优化查询速度"), 4, Role::Primary);
        assert!(!report.goal_replaced);
        assert_eq!(report.goal_proposal.as_ref().unwrap().text, "优化查询速度");
        assert_eq!(s.goal.as_ref().unwrap().text, "把订单导入改成断点续传，不能丢数据");
        s.apply(&goal_update(GoalChange::Refined, "把订单导入改成可恢复的批处理"), 4, Role::Primary);
        assert_eq!(s.goal.as_ref().unwrap().text, "把订单导入改成断点续传，不能丢数据");
        s.accept_goal_proposal("优化查询速度", 5);
        assert_eq!(s.goal_version(), 2);
        assert!(s.goal.as_ref().unwrap().user_confirmed);
    }

    #[test]
    fn constraints_are_append_only_and_deduplicated() {
        let mut s = TaskState::default();
        let up = StateUpdate { add_constraints: vec!["不改表结构".into(), "只用现有依赖".into()], ..Default::default() };
        assert_eq!(s.apply(&up, 1, Role::Primary).added_constraints, 2);
        let again = StateUpdate { add_constraints: vec!["不改表结构。".into(), "不能丢数据".into()], ..Default::default() };
        assert_eq!(s.apply(&again, 2, Role::Secondary).added_constraints, 1);
        let texts: Vec<&str> = s.constraints.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["不改表结构", "只用现有依赖", "不能丢数据"]);
        let ids: Vec<&str> = s.constraints.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["K1", "K2", "K3"]);
    }

    #[test]
    fn secondary_reviewer_can_lower_but_not_raise() {
        let mut s = TaskState::default();
        s.apply(&StateUpdate { add_acceptance: vec!["重复导入不产生重复行".into()], ..Default::default() }, 1, Role::Primary);
        let id = s.acceptance[0].id.clone();
        let set = |status| StateUpdate {
            acceptance: vec![AcceptanceUpdate { id: id.clone(), status, evidence: "测试通过".into() }],
            ..Default::default()
        };
        s.apply(&set(AcceptanceStatus::Met), 3, Role::Secondary);
        assert_eq!(s.acceptance[0].status, AcceptanceStatus::Unmet, "secondary cannot raise");
        s.apply(&set(AcceptanceStatus::Met), 3, Role::Primary);
        assert_eq!(s.acceptance[0].status, AcceptanceStatus::Met);
        s.apply(&set(AcceptanceStatus::Claimed), 3, Role::Secondary);
        assert_eq!(s.acceptance[0].status, AcceptanceStatus::Claimed, "secondary can lower");
    }

    #[test]
    fn milestones_match_by_id_or_by_title() {
        let mut s = TaskState::default();
        let new = |title: &str, status| MilestoneUpdate { title: title.into(), status, ..Default::default() };
        s.apply(&StateUpdate { milestones: vec![new("失败重试", Progress::InProgress)], ..Default::default() }, 1, Role::Primary);
        s.apply(&StateUpdate { milestones: vec![new("失败重试。", Progress::Claimed)], ..Default::default() }, 2, Role::Primary);
        assert_eq!(s.milestones.len(), 1);
        assert_eq!(s.milestones[0].status, Progress::Claimed);
        let by_id = MilestoneUpdate { id: s.milestones[0].id.clone(), status: Progress::Evidenced, evidence: "cargo test 通过".into(), ..Default::default() };
        s.apply(&StateUpdate { milestones: vec![by_id], ..Default::default() }, 3, Role::Primary);
        assert_eq!(s.milestones[0].status, Progress::Evidenced);
        assert_eq!(s.milestones[0].updated_turn, 3);
        assert_eq!(s.reported_done().len(), 1);
        // An unknown id is ignored rather than creating a phantom entry.
        let unknown = MilestoneUpdate { id: "M99".into(), title: "x".into(), ..Default::default() };
        s.apply(&StateUpdate { milestones: vec![unknown], ..Default::default() }, 3, Role::Primary);
        assert_eq!(s.milestones.len(), 1);
    }

    #[test]
    fn repeated_attempts_are_counted() {
        let mut s = TaskState::default();
        let note = |what: &str, repeats| StateUpdate {
            attempt: AttemptNote { what: what.into(), outcome: Outcome::Failed, repeats_earlier: repeats },
            ..Default::default()
        };
        s.apply(&note("改连接池大小后重跑集成测试", false), 3, Role::Primary);
        s.apply(&note("再次调整连接池大小并重跑集成测试", true), 4, Role::Primary);
        s.apply(&note("把连接池调到 50 后重跑集成测试", true), 5, Role::Primary);
        s.apply(&note("改用批量插入", false), 6, Role::Primary);
        assert_eq!(s.attempts.len(), 2);
        let worst = s.worst_repeat().unwrap();
        assert_eq!((worst.tries, worst.turn), (3, 5));
    }

    #[test]
    fn user_edit_confirms_kept_lines_and_drops_removed_ones() {
        let mut s = TaskState::default();
        s.apply(
            &StateUpdate {
                goal_text: "把订单导入改成断点续传".into(),
                add_constraints: vec!["不改表结构".into(), "只用现有依赖".into()],
                add_acceptance: vec!["中断后能续传".into()],
                ..Default::default()
            },
            1,
            Role::Primary,
        );
        s.user_edit("把订单导入改成断点续传", &["不改表结构".into(), "不能丢数据".into()], &["中断后能续传".into()], 3);
        assert_eq!(s.goal_version(), 1);
        assert!(s.goal.as_ref().unwrap().user_confirmed);
        let c: Vec<(&str, bool)> = s.constraints.iter().map(|c| (c.text.as_str(), c.user_confirmed)).collect();
        assert_eq!(c, [("不改表结构", true), ("不能丢数据", true)]);
        assert_eq!(s.constraints[0].id, "K1", "kept lines keep their id");
        assert!(s.acceptance[0].user_confirmed);
        // A goal change keeps the acceptance criteria the user confirmed.
        s.apply(&goal_update(GoalChange::Replaced, "x"), 4, Role::Primary);
        assert_eq!(s.goal_version(), 1, "confirmed goal stays");
    }

    #[test]
    fn verdicts_order_by_caution() {
        assert!(Verdict::OffGoal > Verdict::Looping && Verdict::Looping > Verdict::MaybeOff && Verdict::MaybeOff > Verdict::OnTrack);
        assert_eq!(Verdict::MaybeOff.max(Verdict::OnTrack).label(), "可能偏离");
    }

    #[test]
    fn state_round_trips_and_tolerates_missing_fields() {
        let mut s = TaskState::default();
        s.apply(&goal_update(GoalChange::None, "目标"), 1, Role::Primary);
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<TaskState>(&json).unwrap(), s);
        assert_eq!(serde_json::from_str::<TaskState>("{}").unwrap(), TaskState::default());
    }
}
