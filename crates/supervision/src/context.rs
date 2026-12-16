//! Choosing which part of a long conversation a reviewer reads.
//!
//! The turn being looked at is shown in full. Before it come as many earlier turns as the budget
//! allows, in compact form, grouped into blocks that are cut at fixed turn numbers. Because a
//! turn that is no longer the latest always renders the same way, those blocks stay
//! byte-identical from one call to the next, and the model service can reuse them. The window
//! start only ever moves forward, and only from one block boundary to the next.
//!
//! What fell out of the window is not lost: the task state carries the goal, the constraints and
//! what was tried, and the user's own words from the turns those came from are quoted again,
//! together with old turns that resemble the current one.

use crate::model::{Block, Tier};
use crate::render::{self, Detail, MAX_FULL_TOKENS};
use crate::words::{overlap, tokens};
use collab_core::redact::redact;
use collab_core::state::TaskState;
use collab_core::text::{estimate_tokens, one_line, truncate_chars};
use collab_core::transcript::{ThreadSnapshot, Turn};
use std::collections::BTreeSet;

/// Earlier turns are sent in blocks of this many, cut at fixed turn numbers (1–4, 5–8, …).
pub const CHUNK_TURNS: u32 = 4;
const MAX_PINNED: usize = 6;
const MAX_SIMILAR: usize = 2;
/// An old turn whose request shares this much of its wording with the current one is worth
/// quoting again: the user may be asking for the same thing a second time.
const SIMILAR_FROM: f64 = 0.4;
/// Requests with fewer tokens than this ("继续", "好的") resemble everything.
const MIN_TOKENS: usize = 6;
/// Room kept for the system prompt, the task state and the instructions when a model's context
/// window is known to be small.
const FIXED_TOKENS: usize = 4_000;

/// How many (estimated) tokens the turns before the current one may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub earlier_tokens: usize,
}

impl Budget {
    pub const FAST: Budget = Budget { earlier_tokens: 8_000 };
    pub const STRONG: Budget = Budget { earlier_tokens: 28_000 };

    pub fn for_tier(tier: Tier) -> Budget {
        match tier {
            Tier::Fast => Budget::FAST,
            Tier::Strong => Budget::STRONG,
        }
    }

    /// Stay within 60% of a model's context window when the window is known.
    pub fn within(self, context_tokens: Option<u64>) -> Budget {
        match context_tokens {
            Some(limit) if limit > 0 => {
                let room = (usize::try_from(limit).unwrap_or(usize::MAX) / 10).saturating_mul(6).saturating_sub(MAX_FULL_TOKENS + FIXED_TOKENS);
                Budget { earlier_tokens: self.earlier_tokens.min(room) }
            }
            _ => self,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub snapshot: &'a ThreadSnapshot,
    /// The turn being looked at, 1-based.
    pub turn: u32,
    /// Turns before this one are never sent. Zero and one both mean that all may be.
    pub send_from: u32,
    pub state: &'a TaskState,
    pub budget: Budget,
    /// Mark the part that stays the same for reuse by the model service.
    pub cache: bool,
    /// Leave out everything the assistant said, in every turn.
    pub facts_only: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Material {
    /// The turns before the current one, oldest first.
    pub history: Vec<Block>,
    /// The turn being looked at.
    pub current: String,
    /// Quotations from turns that are not in `history` any more. Empty when there are none.
    pub earlier: String,
    pub turn: u32,
    /// The first turn in `history`, or `turn` when there is no history.
    pub first_turn: u32,
    /// How many secrets the filter replaced in all of it.
    pub redactions: usize,
}

impl Material {
    pub fn tokens(&self) -> usize {
        self.history.iter().map(|b| estimate_tokens(&b.text)).sum::<usize>() + estimate_tokens(&self.current) + estimate_tokens(&self.earlier)
    }
}

fn chunk_of(turn: u32) -> u32 {
    (turn - 1) / CHUNK_TURNS
}

fn chunk_start_at_or_after(turn: u32) -> u32 {
    (turn - 1).div_ceil(CHUNK_TURNS) * CHUNK_TURNS + 1
}

/// The wording of what the user said in a turn.
fn wording(turn: &Turn) -> BTreeSet<String> {
    tokens(&truncate_chars(&turn.user_text(), 1500))
}

pub fn build(request: &Request<'_>) -> Material {
    let turns = &request.snapshot.turns;
    let total = turns.len() as u32;
    if total == 0 {
        return Material::default();
    }
    let turn = request.turn.clamp(1, total);
    let first_allowed = request.send_from.clamp(1, turn);
    let at = |n: u32| &turns[n as usize - 1];
    let (earlier_detail, current_detail) = if request.facts_only { (Detail::Facts, Detail::Facts) } else { (Detail::Compact, Detail::Full) };
    let current = render::turn(at(turn), turn, current_detail);
    let mut redactions = current.redactions;

    // Walk back from the turn before this one for as long as the budget lasts.
    let mut window = Vec::new();
    let mut used = 0usize;
    for n in (first_allowed..turn).rev() {
        let rendered = render::turn(at(n), n, earlier_detail);
        used += estimate_tokens(&rendered.text);
        if used > request.budget.earlier_tokens {
            break;
        }
        window.push((n, rendered));
    }
    let reached = window.last().map(|(n, _)| *n).unwrap_or(turn);
    // Everything that may be sent fits: start there. Otherwise start at a block boundary, so that
    // the start stays put while the conversation grows by a few turns.
    let aligned = if reached <= first_allowed { first_allowed } else { chunk_start_at_or_after(reached) };
    let first_turn = if aligned < turn { aligned } else { reached };

    let mut history: Vec<(u32, Vec<String>)> = Vec::new();
    for (n, rendered) in window.into_iter().rev().filter(|(n, _)| *n >= first_turn) {
        redactions += rendered.redactions;
        match history.last_mut() {
            Some((chunk, texts)) if *chunk == chunk_of(n) => texts.push(rendered.text),
            _ => history.push((chunk_of(n), vec![rendered.text])),
        }
    }
    let heading = if first_turn <= 1 {
        "## 对话记录".to_string()
    } else {
        format!("## 对话记录（从第 {first_turn} 轮起，更早的轮次没有放进来）")
    };
    let reusable = history.iter().rposition(|(chunk, _)| *chunk < chunk_of(turn));
    let history: Vec<Block> = history
        .into_iter()
        .enumerate()
        .map(|(i, (_, texts))| {
            let body = texts.join("\n\n");
            Block { text: if i == 0 { format!("{heading}\n\n{body}") } else { body }, cache: request.cache && reusable == Some(i) }
        })
        .collect();

    let (earlier, hidden) = earlier_turns(request, turn, first_allowed, first_turn);
    Material { history, current: current.text, earlier, turn, first_turn, redactions: redactions + hidden }
}

/// Quotations from the turns in `first_allowed..first_turn`: the ones the goal, the constraints
/// and the acceptance criteria came from, and the ones in which the user asked for much the same as now.
fn earlier_turns(request: &Request<'_>, turn: u32, first_allowed: u32, first_turn: u32) -> (String, usize) {
    let turns = &request.snapshot.turns;
    let outside = |n: &u32| *n >= first_allowed && *n < first_turn;
    if first_allowed >= first_turn {
        return (String::new(), 0);
    }
    let state = request.state;
    // In order of importance: where the goal came from, where the conversation began, then the
    // sources of constraints and criteria, most recent first.
    let mut pinned: Vec<u32> = Vec::new();
    let mut sources: Vec<u32> = state.constraints.iter().map(|c| c.source_turn).chain(state.acceptance.iter().map(|a| a.source_turn)).collect();
    sources.sort_unstable_by(|a, b| b.cmp(a));
    for n in state.goal.iter().map(|g| g.source_turn).chain([first_allowed]).chain(sources) {
        if outside(&n) && !pinned.contains(&n) && pinned.len() < MAX_PINNED {
            pinned.push(n);
        }
    }
    pinned.sort_unstable();

    let current = wording(&turns[turn as usize - 1]);
    let mut similar: Vec<(f64, u32)> = (first_allowed..first_turn)
        .filter(|n| !pinned.contains(n))
        .map(|n| (overlap(&current, &wording(&turns[n as usize - 1]), MIN_TOKENS), n))
        .filter(|(score, _)| *score >= SIMILAR_FROM)
        .collect();
    similar.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
    similar.truncate(MAX_SIMILAR);
    similar.sort_by_key(|(_, n)| *n);

    let said = |n: u32, max: usize| truncate_chars(&one_line(&turns[n as usize - 1].user_text()), max);
    let mut out = Vec::new();
    if !pinned.is_empty() {
        out.push("## 更早的轮次（节选）".to_string());
        out.push("下面这些轮次不在上面的记录里。任务状态里的目标、约束和验收标准出自它们，这里只摘用户的原话：".to_string());
        out.extend(pinned.iter().map(|n| format!("- 第 {n} 轮，用户：{}", said(*n, 500))));
    }
    if !similar.is_empty() {
        out.push(if pinned.is_empty() { "## 更早的轮次（节选）".to_string() } else { String::new() });
        out.push("下面这些旧轮次和当前这一轮内容相近，也不在上面的记录里：".to_string());
        for (_, n) in &similar {
            out.push(format!("- 第 {n} 轮，用户：{}", said(*n, 300)));
            if let Some(answer) = turns[*n as usize - 1].final_answer().filter(|_| !request.facts_only) {
                out.push(format!("  GPT：{}", truncate_chars(&one_line(answer), 400)));
            }
        }
    }
    out.retain(|line| !line.is_empty());
    redact(&out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testing::*;
    use collab_core::state::{GoalChange, Role, StateUpdate};

    /// A conversation of `count` turns, each of a few hundred tokens.
    fn conversation(count: u32) -> ThreadSnapshot {
        thread(
            (1..=count)
                .map(|n| {
                    turn_of(vec![
                        user(&format!("第 {n} 件事：把模块 {n} 的导入改成断点续传，注意兼容旧数据。")),
                        note("先看现有实现"),
                        run(&format!("cargo test module_{n}"), 0, "ok"),
                        files(&[&format!("update src/module_{n}.rs")]),
                        answer(&format!("模块 {n} 改完了。{}", "这里是一段比较长的说明。".repeat(30))),
                    ])
                })
                .collect(),
        )
    }

    fn request<'a>(snapshot: &'a ThreadSnapshot, state: &'a TaskState, turn: u32) -> Request<'a> {
        Request { snapshot, turn, send_from: 0, state, budget: Budget { earlier_tokens: 4_000 }, cache: true, facts_only: false }
    }

    #[test]
    fn a_short_conversation_is_sent_whole_in_blocks_of_four_turns() {
        let (snapshot, state) = (conversation(6), TaskState::default());
        let material = build(&request(&snapshot, &state, 6));
        assert_eq!((material.turn, material.first_turn), (6, 1));
        assert_eq!(material.history.len(), 2);
        assert!(material.history[0].text.starts_with("## 对话记录\n\n### 第 1 轮（已完成）\n【用户】\n第 1 件事"));
        assert!(material.history[0].text.contains("### 第 4 轮") && !material.history[0].text.contains("### 第 5 轮"));
        assert!(material.history[1].text.starts_with("### 第 5 轮") && !material.history[1].text.contains("### 第 6 轮"));
        // The block of turns 1–4 will not change again; the one holding turn 5 still grows.
        assert_eq!(material.history.iter().map(|b| b.cache).collect::<Vec<_>>(), [true, false]);
        assert!(material.current.starts_with("### 第 6 轮（已完成）"));
        assert!(material.current.contains("│ ok"), "the current turn is shown in full");
        assert!(!material.history[0].text.contains("│ ok"), "earlier turns are compact");
        assert_eq!(material.earlier, "");

        let first = build(&request(&snapshot, &state, 1));
        assert!(first.history.is_empty() && first.first_turn == 1 && first.current.starts_with("### 第 1 轮"));
        assert_eq!(build(&request(&thread(vec![]), &state, 1)), Material::default());
        // A turn number past the end means the last turn.
        assert_eq!(build(&request(&snapshot, &state, 99)).turn, 6);
    }

    #[test]
    fn the_window_moves_forward_block_by_block_and_what_it_keeps_stays_identical() {
        let (snapshot, state) = (conversation(40), TaskState::default());
        let mut previous: Option<Material> = None;
        let mut starts = Vec::new();
        let mut reused = 0;
        for turn in 2..=40 {
            let material = build(&request(&snapshot, &state, turn));
            assert!(material.history.iter().map(|b| estimate_tokens(&b.text)).sum::<usize>() <= 4_000 + 40);
            assert!(material.history.iter().filter(|b| b.cache).count() <= 1);
            if let Some(before) = &previous {
                assert!(material.first_turn >= before.first_turn, "the start never moves back");
                if material.first_turn == before.first_turn {
                    // Every block that was marked for reuse is still there, byte for byte.
                    if let Some(marked) = before.history.iter().rposition(|b| b.cache) {
                        for i in 0..=marked {
                            assert_eq!(material.history[i].text, before.history[i].text, "turn {turn}, block {i}");
                        }
                        reused += 1;
                    }
                }
            }
            starts.push(material.first_turn);
            previous = Some(material);
        }
        starts.dedup();
        assert!(starts.len() >= 4, "the window slides in a long conversation: {starts:?}");
        assert!(starts.iter().all(|s| (s - 1) % CHUNK_TURNS == 0), "it starts at block boundaries: {starts:?}");
        assert!(reused >= 20, "most calls can reuse the earlier part: {reused}");
        let last = previous.unwrap();
        assert!(last.history[0].text.starts_with(&format!("## 对话记录（从第 {} 轮起，更早的轮次没有放进来）", last.first_turn)));
    }

    #[test]
    fn turns_before_the_allowed_one_are_never_sent() {
        let (snapshot, mut state) = (conversation(12), TaskState::default());
        state.apply(&StateUpdate { goal_change: GoalChange::Refined, goal_text: "全部模块支持断点续传".into(), ..Default::default() }, 2, Role::Primary);
        let material = build(&Request { send_from: 7, budget: Budget::STRONG, ..request(&snapshot, &state, 12) });
        assert_eq!(material.first_turn, 7);
        let everything =
            format!("{}\n{}\n{}", material.history.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join("\n"), material.current, material.earlier);
        for n in 1..=6 {
            assert!(!everything.contains(&format!("第 {n} 件事")), "turn {n} leaked:\n{everything}");
        }
        assert!(everything.contains("第 7 件事") && everything.contains("第 12 件事"));
        assert!(material.history[0].text.starts_with("## 对话记录（从第 7 轮起"));
        // The boundary also holds when the window is tight and old turns would be quoted.
        let tight = build(&Request { send_from: 3, budget: Budget { earlier_tokens: 1_500 }, ..request(&snapshot, &state, 12) });
        assert!(tight.first_turn > 3);
        assert!(!tight.earlier.contains("第 1 件事") && !tight.earlier.contains("第 2 件事"), "{}", tight.earlier);
        assert!(tight.earlier.contains("- 第 3 轮，用户：第 3 件事"), "{}", tight.earlier);
    }

    #[test]
    fn what_fell_out_of_the_window_is_quoted_where_it_still_matters() {
        let mut turns: Vec<_> = conversation(30).turns;
        turns[2] = turn_of(vec![user("导出报表要支持按月份筛选，文件名带上月份。"), answer("好的，我来加月份筛选。")]);
        turns[29] = turn_of(vec![user("导出报表按月份筛选又不对了，文件名里的月份也没了。"), answer("我看一下月份筛选。")]);
        let snapshot = thread(turns);
        let mut state = TaskState::default();
        state.apply(
            &StateUpdate {
                goal_change: GoalChange::Refined,
                goal_text: "全部模块支持断点续传".into(),
                add_constraints: vec!["兼容旧数据".into()],
                ..Default::default()
            },
            1,
            Role::Primary,
        );
        state.apply(&StateUpdate { add_acceptance: vec!["旧数据导入后行数不变".into()], ..Default::default() }, 5, Role::Primary);
        let material = build(&request(&snapshot, &state, 30));
        assert!(material.first_turn > 5);
        let expected_start = "## 更早的轮次（节选）\n下面这些轮次不在上面的记录里。任务状态里的目标、约束和验收标准出自它们，这里只摘用户的原话：\n- 第 1 轮，用户：第 1 件事：把模块 1 的导入改成断点续传，注意兼容旧数据。\n- 第 5 轮，用户：第 5 件事";
        assert!(material.earlier.starts_with(expected_start), "{}", material.earlier);
        assert!(material.earlier.contains("下面这些旧轮次和当前这一轮内容相近，也不在上面的记录里：\n- 第 3 轮，用户：导出报表要支持按月份筛选，文件名带上月份。\n  GPT：好的，我来加月份筛选。"), "{}", material.earlier);

        let facts = build(&Request { facts_only: true, ..request(&snapshot, &state, 30) });
        let everything = format!("{}\n{}\n{}", facts.history.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join("\n"), facts.current, facts.earlier);
        assert!(!everything.contains("GPT") && !everything.contains("改完了") && !everything.contains("我来加月份筛选"), "{everything}");
        assert!(everything.contains("【命令】cargo test module_29 → 成功") && everything.contains("【改动的文件】update src/module_29.rs"));
    }

    #[test]
    fn no_block_is_marked_when_reuse_is_off_and_small_models_get_less() {
        let (snapshot, state) = (conversation(12), TaskState::default());
        let material = build(&Request { cache: false, ..request(&snapshot, &state, 12) });
        assert!(material.history.iter().all(|b| !b.cache));
        assert_eq!(Budget::for_tier(Tier::Fast), Budget::FAST);
        assert_eq!(Budget::STRONG.within(None), Budget::STRONG);
        assert_eq!(Budget::STRONG.within(Some(1_000_000)), Budget::STRONG);
        assert_eq!(Budget::STRONG.within(Some(32_000)), Budget { earlier_tokens: 19_200 - MAX_FULL_TOKENS - FIXED_TOKENS });
        assert_eq!(Budget::FAST.within(Some(8_000)), Budget { earlier_tokens: 0 });
        let alone = build(&Request { budget: Budget { earlier_tokens: 0 }, ..request(&snapshot, &state, 12) });
        assert!(alone.history.is_empty() && alone.first_turn == 12);
        assert!(alone.tokens() > 0);
    }
}
