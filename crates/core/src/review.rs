//! The structured results reviewer models return.
//!
//! Every type here is parsed leniently (`serde(default)` everywhere): a model that leaves a field
//! out gets the neutral default instead of a rejected answer. The JSON Schemas the models are
//! asked to follow live in `schemas/` and mirror these types.

use crate::state::{StateUpdate, Verdict};
use serde::{Deserialize, Serialize};

/// Which reviewer ("监督方 1" or "监督方 2").
pub type Seat = u8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TurnType {
    /// The user asked for something new.
    NewTask,
    /// Work on the current task continued.
    #[default]
    Continue,
    /// The assistant proposed a plan or switched approach.
    PlanProposed,
    /// The assistant ended the turn by asking the user something.
    QuestionToUser,
    /// The assistant said the task (or a major part) is finished.
    ClaimsDone,
    /// Small talk or a side question; nothing to supervise.
    Chat,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct NextStep {
    #[serde(default)]
    pub text: String,
    /// How to tell that the step is done.
    #[serde(default)]
    pub done_when: String,
    /// Why this step, tied to the goal, a constraint or an observed fact.
    #[serde(default)]
    pub basis: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DirectionNote {
    #[serde(default)]
    pub verdict: Verdict,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Escalate {
    #[serde(default)]
    pub needed: bool,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FollowStatus {
    Followed,
    NotFollowed,
    #[default]
    Unclear,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DecisionFollowup {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub status: FollowStatus,
}

/// Result of the per-turn check by one reviewer's fast model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct QuickCheck {
    #[serde(default)]
    pub turn_type: TurnType,
    #[serde(default)]
    pub state: StateUpdate,
    #[serde(default)]
    pub direction: DirectionNote,
    /// What is still missing for the goal, in the reviewer's view.
    #[serde(default)]
    pub missing: Vec<String>,
    #[serde(default)]
    pub next_steps: Vec<NextStep>,
    #[serde(default)]
    pub escalate: Escalate,
    /// Problems serious enough that the turn should not end here. Empty when there are none.
    #[serde(default)]
    pub blocking: Vec<String>,
    /// Whether the assistant acted on decisions the user sent it earlier.
    #[serde(default)]
    pub decisions: Vec<DecisionFollowup>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IntakeKind {
    NewTask,
    GoalChange,
    #[default]
    FollowUp,
    /// The user answered a question the assistant had asked.
    Answer,
    Chat,
}

/// Result of looking at a user message the moment it arrives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Intake {
    #[serde(default)]
    pub kind: IntakeKind,
    /// The task is open enough that independent plans are worth their cost.
    #[serde(default)]
    pub worth_planning: bool,
    /// The requirement restated in one or two sentences, from the user's words only.
    #[serde(default)]
    pub task: String,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub acceptance: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProposalPoint {
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub choice: String,
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub alternatives: String,
}

/// An independent plan written by one reviewer without seeing the assistant's plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Proposal {
    #[serde(default)]
    pub approach: String,
    #[serde(default)]
    pub points: Vec<ProposalPoint>,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default)]
    pub risks: Vec<String>,
    #[serde(default)]
    pub acceptance: Vec<String>,
    #[serde(default)]
    pub questions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    /// Something that can go wrong with the current approach.
    #[default]
    Risk,
    /// Something that is wrong now.
    Defect,
    /// Something required that has not been done or shown.
    Missing,
    /// A different way of doing it.
    Alternative,
    /// The current approach is right on this point.
    Confirm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Low,
    #[default]
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Claim {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub kind: ClaimKind,
    #[serde(default)]
    pub severity: Severity,
    /// What in the conversation supports it (a quote or "第 N 轮").
    #[serde(default)]
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DecisionOption {
    #[serde(default)]
    pub label: String,
    /// What choosing it costs.
    #[serde(default)]
    pub cost: String,
}

/// Something only the user can decide, as a reviewer phrases it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DecisionDraft {
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub options: Vec<DecisionOption>,
    /// Index into `options`; negative when the reviewer recommends none.
    #[serde(default = "no_recommendation")]
    pub recommended: i32,
    #[serde(default)]
    pub why: String,
}

fn no_recommendation() -> i32 {
    -1
}

impl DecisionDraft {
    pub fn recommended_index(&self) -> Option<usize> {
        usize::try_from(self.recommended).ok().filter(|i| *i < self.options.len())
    }

    /// Usable as a decision card: a question and at least two distinct options.
    pub fn is_usable(&self) -> bool {
        !self.question.trim().is_empty() && self.options.iter().filter(|o| !o.label.trim().is_empty()).count() >= 2
    }
}

/// One reviewer's opinion at a checkpoint, from its strong model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Review {
    /// One-sentence conclusion.
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub verdict: Verdict,
    #[serde(default)]
    pub claims: Vec<Claim>,
    #[serde(default)]
    pub next_steps: Vec<NextStep>,
    /// Things that must be redone or shown before the work counts as finished.
    #[serde(default)]
    pub rework: Vec<String>,
    #[serde(default)]
    pub decisions: Vec<DecisionDraft>,
    /// When the assistant asked the user a question: what this reviewer would answer, worded so
    /// the user can send it as is.
    #[serde(default)]
    pub reply_for_user: String,
    #[serde(default)]
    pub uncertain: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    /// Several reviewers say the same thing.
    Agree,
    /// Reviewers contradict each other.
    Conflict,
    /// Only one reviewer raised it.
    #[default]
    Single,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SynthesisGroup {
    #[serde(default)]
    pub topic: String,
    /// Claim numbers ("C1", "C2", ...) that belong to this topic.
    #[serde(default)]
    pub claim_ids: Vec<String>,
    #[serde(default)]
    pub relation: Relation,
    /// The claims the synthesis sides with. Empty when it sides with none.
    #[serde(default)]
    pub adopted: Vec<String>,
    #[serde(default)]
    pub reason: String,
}

/// The merged view of several reviewers' opinions. It only sorts and weighs numbered claims; it
/// does not introduce claims of its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Synthesis {
    #[serde(default)]
    pub conclusion: String,
    #[serde(default)]
    pub verdict: Verdict,
    #[serde(default)]
    pub groups: Vec<SynthesisGroup>,
    #[serde(default)]
    pub uncertain: Vec<String>,
    #[serde(default)]
    pub next_steps: Vec<NextStep>,
    #[serde(default)]
    pub rework: Vec<String>,
    #[serde(default)]
    pub decisions: Vec<DecisionDraft>,
    #[serde(default)]
    pub reply_for_user: String,
}

impl Synthesis {
    /// Claim numbers the synthesis did not side with, each with the reason given for its topic.
    pub fn not_adopted(&self) -> Vec<(&str, &str)> {
        let mut out = Vec::new();
        for g in &self.groups {
            for id in &g.claim_ids {
                if !g.adopted.contains(id) {
                    out.push((id.as_str(), g.reason.as_str()));
                }
            }
        }
        out
    }
}

/// One decision point in the comparison of plans.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ComparePoint {
    #[serde(default)]
    pub question: String,
    /// What the assistant's own plan says on this point; empty when it says nothing.
    #[serde(default)]
    pub gpt: String,
    /// Numbers ("P1", "P2", ...) of the reviewers' proposal points that address this question.
    #[serde(default)]
    pub point_ids: Vec<String>,
    #[serde(default)]
    pub recommendation: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Comparison {
    #[serde(default)]
    pub points: Vec<ComparePoint>,
    #[serde(default)]
    pub decisions: Vec<DecisionDraft>,
}

/// A reviewer's answer to a question the user put to the panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Answer {
    #[serde(default)]
    pub answer: String,
    #[serde(default)]
    pub caveats: Vec<String>,
}

/// Why a review was started. The labels are the "起因" shown in the review list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Plan,
    Question,
    Completion,
    Looping,
    Drift,
    Disagreement,
    Manual,
    Periodic,
    PostCompact,
    /// The reviewer's quick check asked for a closer look without fitting another category.
    Escalated,
}

impl Trigger {
    pub fn label(self) -> &'static str {
        match self {
            Trigger::Plan => "GPT 提了方案",
            Trigger::Question => "GPT 在问你",
            Trigger::Completion => "GPT 说做完了",
            Trigger::Looping => "可能在打转",
            Trigger::Drift => "可能偏离目标",
            Trigger::Disagreement => "两家看法不同",
            Trigger::Manual => "你手动发起",
            Trigger::Periodic => "例行检查",
            Trigger::PostCompact => "上下文压缩之后",
            Trigger::Escalated => "监督方要求细看",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Trigger::Plan => "plan",
            Trigger::Question => "question",
            Trigger::Completion => "completion",
            Trigger::Looping => "looping",
            Trigger::Drift => "drift",
            Trigger::Disagreement => "disagreement",
            Trigger::Manual => "manual",
            Trigger::Periodic => "periodic",
            Trigger::PostCompact => "post_compact",
            Trigger::Escalated => "escalated",
        }
    }

    pub fn parse(s: &str) -> Option<Trigger> {
        Some(match s {
            "plan" => Trigger::Plan,
            "question" => Trigger::Question,
            "completion" => Trigger::Completion,
            "looping" => Trigger::Looping,
            "drift" => Trigger::Drift,
            "disagreement" => Trigger::Disagreement,
            "manual" => Trigger::Manual,
            "periodic" => Trigger::Periodic,
            "post_compact" => Trigger::PostCompact,
            "escalated" => Trigger::Escalated,
            _ => return None,
        })
    }
}

/// Extract the first JSON object from model output.
///
/// Models asked for JSON still sometimes wrap it in a code fence or add a sentence before it.
/// This finds the first balanced `{...}` (respecting strings) and parses it.
pub fn extract_json(text: &str) -> Option<serde_json::Value> {
    let trimmed = text.trim();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed)
        && v.is_object()
    {
        return Some(v);
    }
    let bytes = text.as_bytes();
    let mut start = None;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' if start.is_some() => in_string = true,
            b'{' => {
                if start.is_none() {
                    start = Some(i);
                }
                depth += 1;
            }
            b'}' if start.is_some() => {
                depth -= 1;
                if depth == 0 {
                    let candidate = &text[start.unwrap()..=i];
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(candidate) {
                        return Some(v);
                    }
                    start = None;
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quick_check_parses_a_partial_answer() {
        let v = json!({
            "turn_type": "claims_done",
            "direction": { "verdict": "maybe_off", "reason": "优化查询不在目标里" },
            "next_steps": [{ "text": "先写重复导入的测试", "done_when": "同一文件导两次，行数不变" }],
            "blocking": ["没有看到失败重试的测试结果"],
            "state": { "goal_change": "none", "milestones": [{ "title": "失败重试", "status": "claimed" }] }
        });
        let q: QuickCheck = serde_json::from_value(v).unwrap();
        assert_eq!(q.turn_type, TurnType::ClaimsDone);
        assert_eq!(q.direction.verdict, Verdict::MaybeOff);
        assert_eq!(q.next_steps[0].basis, "");
        assert_eq!(q.state.milestones[0].status, crate::state::Progress::Claimed);
        assert!(!q.escalate.needed);
        assert_eq!(serde_json::from_value::<QuickCheck>(json!({})).unwrap(), QuickCheck::default());
    }

    #[test]
    fn decision_draft_validates_recommendation_and_options() {
        let mut d = DecisionDraft {
            question: "失败的行怎么处理？".into(),
            options: vec![
                DecisionOption { label: "整批回滚".into(), cost: "一行出错，整批重来".into() },
                DecisionOption { label: "跳过并记录".into(), cost: "数据不完整".into() },
            ],
            recommended: 0,
            why: "用户说过不能丢数据".into(),
        };
        assert!(d.is_usable());
        assert_eq!(d.recommended_index(), Some(0));
        d.recommended = 7;
        assert_eq!(d.recommended_index(), None);
        d.recommended = -1;
        assert_eq!(d.recommended_index(), None);
        d.options.truncate(1);
        assert!(!d.is_usable());
        let parsed: DecisionDraft = serde_json::from_value(json!({ "question": "q" })).unwrap();
        assert_eq!(parsed.recommended, -1);
    }

    #[test]
    fn synthesis_lists_claims_it_did_not_adopt() {
        let s = Synthesis {
            groups: vec![
                SynthesisGroup {
                    topic: "失败行".into(),
                    claim_ids: vec!["C1".into(), "C3".into()],
                    relation: Relation::Conflict,
                    adopted: vec!["C1".into()],
                    reason: "用户要求不丢数据".into(),
                },
                SynthesisGroup { topic: "索引".into(), claim_ids: vec!["C2".into()], adopted: vec!["C2".into()], ..Default::default() },
            ],
            ..Default::default()
        };
        assert_eq!(s.not_adopted(), vec![("C3", "用户要求不丢数据")]);
    }

    #[test]
    fn triggers_round_trip_through_their_names() {
        for t in [
            Trigger::Plan,
            Trigger::Question,
            Trigger::Completion,
            Trigger::Looping,
            Trigger::Drift,
            Trigger::Disagreement,
            Trigger::Manual,
            Trigger::Periodic,
            Trigger::PostCompact,
            Trigger::Escalated,
        ] {
            assert_eq!(Trigger::parse(t.as_str()), Some(t));
            assert!(!t.label().is_empty());
        }
        assert_eq!(Trigger::parse("nope"), None);
    }

    #[test]
    fn extract_json_handles_fences_prose_and_braces_in_strings() {
        assert_eq!(extract_json("{\"a\":1}"), Some(json!({ "a": 1 })));
        assert_eq!(extract_json("```json\n{\"a\": {\"b\": \"}\"}}\n```"), Some(json!({ "a": { "b": "}" } })));
        assert_eq!(extract_json("好的，结果如下：\n{\"a\": \"x \\\" {y\"}\n以上。"), Some(json!({ "a": "x \" {y" })));
        assert_eq!(extract_json("这里有 {不是 JSON} 然后 {\"ok\": true}"), Some(json!({ "ok": true })));
        assert_eq!(extract_json("no json here"), None);
        assert_eq!(extract_json("[1,2,3]"), None);
        assert_eq!(extract_json("{\"a\": 1"), None);
    }
}
