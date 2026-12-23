//! What can be told about a turn without asking a model.
//!
//! These are deliberately few and sharp. Running the same test five times while the error keeps
//! changing is ordinary debugging; the same command failing with the same error three times is
//! not. The signals are given to the reviewers as hints and can start a review on their own.

use collab_core::state::TaskState;
use collab_core::text::{estimate_tokens, normalize, one_line, similarity, truncate_chars};
use collab_core::transcript::{ExecStatus, Item, ThreadSnapshot, Turn, TurnStatus};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How many turns back the comparisons reach.
const LOOKBACK_TURNS: usize = 6;
/// Answers and requests shorter than this (in estimated tokens, so that a Chinese sentence and an
/// English one of the same weight count alike) are too short to call "the same" on overlap alone.
const MIN_COMPARED_TOKENS: usize = 8;
const SAME_ANSWER: f64 = 0.8;
const SAME_REQUEST: f64 = 0.75;
/// From this many identical failures or tries on, the turn is treated as going in circles.
pub const LOOPING_FROM: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RepeatedFailure {
    pub command: String,
    pub times: u32,
    /// The turns it failed in, oldest first.
    pub turns: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Signals {
    /// A command that failed with the same error at least twice in recent turns, this one included.
    #[serde(default)]
    pub repeated_failure: Option<RepeatedFailure>,
    /// The assistant's answer says nearly the same as its answer in this earlier turn.
    #[serde(default)]
    pub repeated_answer: Option<u32>,
    /// The user said nearly the same as in this earlier turn.
    #[serde(default)]
    pub repeated_request: Option<u32>,
    /// The host compacted the conversation's context in this turn.
    #[serde(default)]
    pub compacted: bool,
    #[serde(default)]
    pub interrupted: bool,
    #[serde(default)]
    pub failed: bool,
    /// The entry of the attempts ledger that was tried most often without success, and how often.
    #[serde(default)]
    pub worst_attempt: Option<(String, u32)>,
}

impl Signals {
    /// Strong enough to look closer even when no model said so.
    pub fn looping(&self) -> bool {
        self.repeated_failure.as_ref().is_some_and(|f| f.times >= LOOPING_FROM)
            || self.worst_attempt.as_ref().is_some_and(|(_, tries)| *tries >= LOOPING_FROM)
            || (self.repeated_answer.is_some() && self.repeated_request.is_some())
    }

    pub fn is_empty(&self) -> bool {
        *self == Signals::default()
    }

    /// One line per observation, as given to the reviewers.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(f) = &self.repeated_failure {
            let turns: Vec<String> = f.turns.iter().map(|t| t.to_string()).collect();
            out.push(format!("同一条命令带着同样的报错失败了 {} 次（第 {} 轮）：{}", f.times, turns.join("、"), f.command));
        }
        if let Some((what, tries)) = &self.worst_attempt {
            out.push(format!("尝试记录里有一件事已经试了 {tries} 次还没有成功：{what}"));
        }
        if let Some(turn) = self.repeated_answer {
            out.push(format!("GPT 这一轮的回答和第 {turn} 轮的几乎一样"));
        }
        if let Some(turn) = self.repeated_request {
            out.push(format!("用户这一轮说的话和第 {turn} 轮的几乎一样，可能是在重复提同一个要求"));
        }
        if self.compacted {
            out.push("GPT 的上下文在这一轮被压缩过，较早的对话它可能已经看不到原文".to_string());
        }
        if self.interrupted {
            out.push("这一轮被用户中断了".to_string());
        }
        if self.failed {
            out.push("这一轮以出错结束".to_string());
        }
        out
    }
}

fn command_failed(status: ExecStatus, exit_code: Option<i32>) -> bool {
    status == ExecStatus::Failed || exit_code.is_some_and(|code| code != 0)
}

/// What makes two failures "the same": the command and the end of its output, with the parts
/// that change from run to run (numbers: timings, line counts, addresses) left out.
fn failure_signature(command: &str, output: &str) -> String {
    let total = output.chars().count();
    let tail: String = output.chars().skip(total.saturating_sub(400)).collect();
    let squashed: String = normalize(&tail).chars().filter(|c| !c.is_ascii_digit()).collect();
    format!("{}\n{squashed}", normalize(command))
}

fn has_compaction(turn: &Turn) -> bool {
    turn.items.iter().any(|item| matches!(item, Item::Compaction { .. }))
}

fn long_enough(text: &str) -> bool {
    estimate_tokens(text) >= MIN_COMPARED_TOKENS
}

/// Look at turn `turn` (1-based) of the conversation. A turn outside the snapshot gives no signals.
/// It is compared with turns from `from` on only: of those before it, reviewers are told nothing.
pub fn detect(snapshot: &ThreadSnapshot, from: u32, turn: u32, state: &TaskState) -> Signals {
    let index = turn as usize;
    if index == 0 || index > snapshot.turns.len() {
        return Signals::default();
    }
    let current = &snapshot.turns[index - 1];
    let first = index.saturating_sub(LOOKBACK_TURNS).max(from as usize).max(1);
    let recent = || (first..=index).map(|n| (n as u32, &snapshot.turns[n - 1]));

    // The same command failing with the same error.
    let mut failures: BTreeMap<String, RepeatedFailure> = BTreeMap::new();
    for (number, t) in recent() {
        for item in &t.items {
            if let Item::Command { command, exit_code, status, output, .. } = item
                && command_failed(*status, *exit_code)
            {
                let entry = failures.entry(failure_signature(command, output)).or_default();
                entry.command = truncate_chars(&one_line(command), 160);
                entry.times += 1;
                if entry.turns.last() != Some(&number) {
                    entry.turns.push(number);
                }
            }
        }
    }
    // Only a failure that is still happening counts.
    let repeated_failure = failures.into_values().filter(|f| f.times >= 2 && f.turns.last() == Some(&turn)).max_by_key(|f| f.times);

    let answer = current.final_answer().unwrap_or_default();
    let request = current.user_text();
    let earlier = || recent().filter(|(number, _)| *number != turn).collect::<Vec<_>>().into_iter().rev();
    let repeated_answer = long_enough(answer)
        .then(|| earlier().find(|(_, t)| similarity(t.final_answer().unwrap_or_default(), answer) >= SAME_ANSWER).map(|(number, _)| number))
        .flatten();
    let repeated_request =
        long_enough(&request).then(|| earlier().find(|(_, t)| similarity(&t.user_text(), &request) >= SAME_REQUEST).map(|(number, _)| number)).flatten();

    Signals {
        repeated_failure,
        repeated_answer,
        repeated_request,
        compacted: has_compaction(current),
        interrupted: current.status == TurnStatus::Interrupted,
        failed: current.status == TurnStatus::Failed,
        worst_attempt: state.worst_repeat().map(|a| (a.what.clone(), a.tries)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use collab_core::state::{AttemptNote, Outcome, Role, StateUpdate};
    use collab_core::transcript::MessagePhase;

    fn user(text: &str) -> Item {
        Item::UserMessage { id: "u".into(), text: text.into(), attachments: 0 }
    }

    fn answer(text: &str) -> Item {
        Item::AgentMessage { id: "a".into(), text: text.into(), phase: MessagePhase::Final, questions: vec![] }
    }

    fn run(command: &str, exit_code: i32, output: &str) -> Item {
        Item::Command {
            id: "c".into(),
            command: command.into(),
            cwd: None,
            exit_code: Some(exit_code),
            status: if exit_code == 0 { ExecStatus::Completed } else { ExecStatus::Failed },
            output: output.into(),
            duration_ms: None,
        }
    }

    fn turn(items: Vec<Item>) -> Turn {
        Turn { id: "t".into(), items, ..Default::default() }
    }

    fn thread(turns: Vec<Turn>) -> ThreadSnapshot {
        ThreadSnapshot { thread_id: "th".into(), turns, ..Default::default() }
    }

    #[test]
    fn the_same_failure_three_times_is_looping_but_changing_errors_are_not() {
        let same = "error[E0308]: mismatched types\n --> src/import.rs:42:9\ntest result: FAILED. 3 passed; 1 failed; finished in 0.41s";
        let again = "error[E0308]: mismatched types\n --> src/import.rs:57:9\ntest result: FAILED. 3 passed; 1 failed; finished in 0.38s";
        let stuck = thread(vec![
            turn(vec![user("让导入支持断点续传"), run("cargo test", 101, same), answer("我再调整一下类型")]),
            turn(vec![user("继续"), run("cargo  test", 101, again), answer("换个写法试试")]),
            turn(vec![user("好"), run("cargo test", 101, same), answer("还是不行，我再看看")]),
        ]);
        let signals = detect(&stuck, 1, 3, &TaskState::default());
        let failure = signals.repeated_failure.clone().unwrap();
        assert_eq!((failure.times, failure.turns.clone(), failure.command.as_str()), (3, vec![1, 2, 3], "cargo test"));
        assert!(signals.looping());
        assert!(signals.lines()[0].contains("失败了 3 次（第 1、2、3 轮）：cargo test"));
        // Twice is worth mentioning but not yet a reason to escalate.
        let twice = detect(&stuck, 1, 2, &TaskState::default());
        assert_eq!(twice.repeated_failure.as_ref().unwrap().times, 2);
        assert!(!twice.looping());

        // The same command failing differently each time is debugging.
        let debugging = thread(vec![
            turn(vec![user("让导入支持断点续传"), run("cargo test", 101, "error: cannot find function `resume`")]),
            turn(vec![user("继续"), run("cargo test", 101, "error[E0308]: mismatched types")]),
            turn(vec![user("继续"), run("cargo test", 101, "assertion failed: rows == 3"), run("cargo test", 0, "ok")]),
        ]);
        let signals = detect(&debugging, 1, 3, &TaskState::default());
        assert_eq!(signals.repeated_failure, None);
        assert!(!signals.looping());

        // A failure that stopped happening is not reported.
        let fixed = thread(vec![
            turn(vec![run("npm test", 1, "TypeError: x is undefined"), run("npm test", 1, "TypeError: x is undefined")]),
            turn(vec![run("npm test", 0, "ok")]),
        ]);
        assert_eq!(detect(&fixed, 1, 2, &TaskState::default()).repeated_failure, None);
    }

    #[test]
    fn repeated_answers_requests_and_the_ledger_are_noticed() {
        let t = thread(vec![
            turn(vec![user("把订单导入改成断点续传，注意不能丢数据"), answer("我已经把导入改成了断点续传，游标保存在 import_cursor 表里。")]),
            turn(vec![user("重复导入会不会产生重复行？"), answer("不会，写入用的是 upsert。")]),
            turn(vec![user("把订单导入改成断点续传，注意不能丢数据！"), answer("我已经把导入改成了断点续传，游标保存在 import_cursor 表里")]),
        ]);
        let signals = detect(&t, 1, 3, &TaskState::default());
        assert_eq!((signals.repeated_answer, signals.repeated_request), (Some(1), Some(1)));
        assert!(signals.looping(), "the user repeating the request and getting the same answer needs a closer look");
        assert_eq!(detect(&t, 1, 2, &TaskState::default()), Signals::default());
        // Short answers such as "好的" never count as repeats.
        let short = thread(vec![turn(vec![user("继续"), answer("好的")]), turn(vec![user("继续"), answer("好的")])]);
        assert!(detect(&short, 1, 2, &TaskState::default()).is_empty());

        let mut state = TaskState::default();
        for turn in 1..=3 {
            let note = AttemptNote { what: "重跑迁移脚本".into(), outcome: Outcome::Failed, repeats_earlier: turn > 1 };
            state.apply(&StateUpdate { attempt: note, ..Default::default() }, turn, Role::Primary);
        }
        let signals = detect(&short, 1, 1, &state);
        assert_eq!(signals.worst_attempt, Some(("重跑迁移脚本".into(), 3)));
        assert!(signals.looping());
        assert!(signals.lines()[0].contains("已经试了 3 次"));
    }

    #[test]
    fn compaction_interruption_and_failure_are_read_off_the_turn() {
        let mut compacted = turn(vec![user("继续"), Item::Compaction { id: "x".into() }, answer("接着做")]);
        compacted.status = TurnStatus::Interrupted;
        let mut failed = turn(vec![user("继续")]);
        failed.status = TurnStatus::Failed;
        let t = thread(vec![compacted, failed]);
        let first = detect(&t, 1, 1, &TaskState::default());
        assert!(first.compacted && first.interrupted && !first.failed && !first.looping());
        assert_eq!(first.lines().len(), 2);
        assert!(detect(&t, 1, 2, &TaskState::default()).failed);
        assert_eq!(detect(&t, 1, 0, &TaskState::default()), Signals::default());
        assert_eq!(detect(&t, 1, 9, &TaskState::default()), Signals::default());
    }
}
