//! A review at a checkpoint.
//!
//! Each seat's strong model reviews the conversation without seeing the other's opinion. With
//! two opinions in hand, a third request sorts and weighs them. That request is given what the
//! reviewers said as a numbered list, shuffled and without names, and answers with numbers only:
//! the published result is put together here from the reviewers' own words. Unless every numbered
//! opinion is accounted for, the synthesis is not published and the two reviews are shown side by
//! side instead.

use crate::check::SeatFailure;
use crate::context::Material;
use crate::model::{self, BoxFuture, CallRecord, Models, Tier};
use crate::prompt::{self, Situation};
use crate::render;
use crate::words::{clean, distinct, same};
use collab_core::review::{Claim, ClaimKind, DecisionDraft, DecisionOption, NextStep, Relation, Review, Seat, Severity, Synthesis, SynthesisGroup, Trigger};
use collab_core::state::{TaskState, Verdict};
use collab_core::text::normalize;
use collab_core::transcript::ThreadSnapshot;
use collab_core::util::sha256_hex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_CLAIMS: usize = 8;
const MAX_STEPS: usize = 3;
const MAX_REWORK: usize = 6;
const MAX_DECISIONS: usize = 3;
const MAX_UNCERTAIN: usize = 5;
/// A quotation shorter than this (without spaces and punctuation) proves nothing.
const MIN_QUOTE_CHARS: usize = 6;

/// Whether what a claim cites was found in the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grounding {
    Found,
    /// It names a turn that does not exist or quotes words that are not in the conversation.
    NotFound,
    /// It cites nothing that a program can look up.
    #[default]
    Unchecked,
}

/// What the reviewers were able to read, for looking up what they cite.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Source {
    text: String,
    first_turn: u32,
    last_turn: u32,
}

impl Source {
    pub fn new(text: &str, first_turn: u32, last_turn: u32) -> Source {
        Source { text: normalize(text), first_turn: first_turn.max(1), last_turn }
    }

    /// Turns `first_turn..=last_turn` of a conversation.
    pub fn of(snapshot: &ThreadSnapshot, first_turn: u32, last_turn: u32) -> Source {
        Source::new(&render::source_text(snapshot, first_turn, last_turn), first_turn, last_turn)
    }

    pub fn check(&self, evidence: &str) -> Grounding {
        let mut checked = 0;
        for quote in quotations(evidence) {
            // A quotation may leave out the middle: every part of it has to be there.
            let parts: Vec<String> = quote.replace("...", "…").split('…').map(normalize).filter(|part| part.chars().count() >= 3).collect();
            if parts.iter().map(|part| part.chars().count()).sum::<usize>() < MIN_QUOTE_CHARS {
                continue;
            }
            if parts.iter().any(|part| !self.text.contains(part.as_str())) {
                return Grounding::NotFound;
            }
            checked += 1;
        }
        for turn in turn_numbers(evidence) {
            if turn < self.first_turn || turn > self.last_turn {
                return Grounding::NotFound;
            }
            checked += 1;
        }
        if checked > 0 { Grounding::Found } else { Grounding::Unchecked }
    }
}

fn quotations(text: &str) -> Vec<String> {
    const MARKS: [(char, char); 5] = [('“', '”'), ('"', '"'), ('「', '」'), ('『', '』'), ('`', '`')];
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if let Some((_, close)) = MARKS.iter().find(|(open, _)| *open == chars[i])
            && let Some(len) = chars[i + 1..].iter().position(|c| c == close)
        {
            out.push(chars[i + 1..i + 1 + len].iter().collect());
            i += len + 2;
            continue;
        }
        i += 1;
    }
    out
}

/// The turns a text refers to: `第 7 轮`, `turn 7`.
fn turn_numbers(text: &str) -> Vec<u32> {
    let lower = text.to_lowercase();
    let mut out = Vec::new();
    for (marker, closing) in [("第", Some('轮')), ("turn", None)] {
        for (at, _) in lower.match_indices(marker) {
            let rest = lower[at + marker.len()..].trim_start();
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            let after = rest[digits.len()..].trim_start().chars().next();
            if let Ok(number) = digits.parse::<u32>()
                && (closing.is_none() || after == closing)
            {
                out.push(number);
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Two reviews, sorted and weighed.
    Synthesized,
    /// Only one reviewer took part.
    #[default]
    Single,
    /// Two reviews that could not be merged; they are shown next to each other.
    SideBySide,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ClaimEntry {
    /// `C1`, `C2`, … in the order the synthesis was shown them.
    pub id: String,
    pub seat: Seat,
    pub claim: Claim,
    pub grounding: Grounding,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SeatReview {
    pub seat: Seat,
    pub review: Review,
}

/// A finished review. This is what is stored and what the panel shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Published {
    pub turn: u32,
    pub trigger: Trigger,
    pub status: Status,
    /// The seat whose model wrote the synthesis.
    pub synthesized_by: Option<Seat>,
    pub claims: Vec<ClaimEntry>,
    /// What everything downstream works from: the conclusion, the steps, the decisions. Its
    /// groups are only filled in when `status` is `Synthesized`.
    pub merged: Synthesis,
    /// The reviewers' own answers.
    pub reviews: Vec<SeatReview>,
    /// The reviewers who did not answer.
    pub failed: Vec<SeatFailure>,
}

impl Published {
    pub fn seats(&self) -> Vec<Seat> {
        self.reviews.iter().map(|r| r.seat).collect()
    }

    pub fn claim(&self, id: &str) -> Option<&ClaimEntry> {
        self.claims.iter().find(|entry| entry.id == id)
    }
}

/// What the synthesis request answers with. It refers to what the reviewers said by number.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SynthesisAnswer {
    pub groups: Vec<SynthesisGroup>,
    pub next_step_ids: Vec<String>,
    pub rework_ids: Vec<String>,
    pub decision_ids: Vec<String>,
    pub reply_id: String,
    pub uncertain: Vec<String>,
    pub verdict: Verdict,
    pub conclusion: String,
}

/// Questions for the user that can be shown as a card: a question, at least two options with a
/// name, and a recommendation that still points at the same option after empty ones are dropped.
pub(crate) fn tidy_decisions(decisions: Vec<DecisionDraft>, max: usize) -> Vec<DecisionDraft> {
    let mut out: Vec<DecisionDraft> = decisions
        .into_iter()
        .map(|d| {
            let named = |o: &&DecisionOption| !o.label.trim().is_empty();
            let recommended = d.recommended_index().filter(|i| named(&&d.options[*i])).map(|i| d.options.iter().take(i).filter(named).count());
            let options: Vec<DecisionOption> =
                d.options.iter().filter(named).take(4).map(|o| DecisionOption { label: clean(&o.label, 160), cost: clean(&o.cost, 200) }).collect();
            let recommended = recommended.filter(|i| *i < options.len()).map_or(-1, |i| i as i32);
            DecisionDraft { question: clean(&d.question, 300), options, recommended, why: clean(&d.why, 300) }
        })
        .filter(DecisionDraft::is_usable)
        .collect();
    out.truncate(max);
    out
}

/// Bring a reviewer's answer to the sizes the panel and the storage are made for.
fn tidy(review: Review) -> Review {
    let mut claims: Vec<Claim> =
        review.claims.into_iter().map(|c| Claim { text: clean(&c.text, 400), evidence: clean(&c.evidence, 300), ..c }).filter(|c| !c.text.is_empty()).collect();
    claims.truncate(MAX_CLAIMS);
    let mut next_steps: Vec<NextStep> = review
        .next_steps
        .into_iter()
        .map(|s| NextStep { text: clean(&s.text, 360), done_when: clean(&s.done_when, 240), basis: clean(&s.basis, 240) })
        .filter(|s| !s.text.is_empty())
        .collect();
    next_steps.truncate(MAX_STEPS);
    let decisions = tidy_decisions(review.decisions, MAX_DECISIONS);
    Review {
        summary: clean(&review.summary, 300),
        verdict: review.verdict,
        claims,
        next_steps,
        rework: distinct(review.rework.iter().map(|item| clean(item, 300)), MAX_REWORK),
        decisions,
        reply_for_user: collab_core::text::truncate_chars(review.reply_for_user.trim(), 1200),
        uncertain: distinct(review.uncertain.iter().map(|item| clean(item, 240)), MAX_UNCERTAIN),
    }
}

/// Reorder in a way that looks arbitrary but is the same every time for the same seed.
pub(crate) fn shuffle<T>(items: &mut [T], seed: &str) {
    let mut state = u64::from_str_radix(&sha256_hex(seed.as_bytes())[..16], 16).unwrap_or(0x9e37_79b9_7f4a_7c15);
    let mut next = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    for i in (1..items.len()).rev() {
        items.swap(i, (next() % (i as u64 + 1)) as usize);
    }
}

/// Something more than one reviewer may have said, with its number.
#[derive(Debug, Clone, PartialEq)]
struct Entry<T> {
    id: String,
    seats: Vec<Seat>,
    item: T,
}

/// Everything two reviewers said, numbered for the synthesis.
#[derive(Debug, Clone, PartialEq, Default)]
struct Numbered {
    claims: Vec<ClaimEntry>,
    steps: Vec<Entry<NextStep>>,
    rework: Vec<Entry<String>>,
    decisions: Vec<Entry<DecisionDraft>>,
    replies: Vec<Entry<String>>,
}

/// Number what the reviewers said. Claims are kept apart even when they look alike, because
/// weighing them is the synthesis's job; steps, rework and questions for the user that say the
/// same thing are listed once.
fn number(reviews: &[SeatReview], source: &Source, seed: &str) -> Numbered {
    fn gather<T: Clone>(reviews: &[SeatReview], prefix: char, seed: &str, items: impl Fn(&Review) -> Vec<T>, text: impl Fn(&T) -> &str) -> Vec<Entry<T>> {
        let mut all: Vec<(Seat, T)> = reviews.iter().flat_map(|r| items(&r.review).into_iter().map(move |item| (r.seat, item))).collect();
        shuffle(&mut all, &format!("{seed}:{prefix}"));
        let mut out: Vec<Entry<T>> = Vec::new();
        for (seat, item) in all {
            match out.iter_mut().find(|kept| same(text(&kept.item), text(&item))) {
                Some(kept) if !kept.seats.contains(&seat) => kept.seats.push(seat),
                Some(_) => {}
                None => out.push(Entry { id: String::new(), seats: vec![seat], item }),
            }
        }
        for (i, entry) in out.iter_mut().enumerate() {
            entry.id = format!("{prefix}{}", i + 1);
        }
        out
    }
    let mut claims: Vec<(Seat, Claim)> = reviews.iter().flat_map(|r| r.review.claims.iter().cloned().map(move |claim| (r.seat, claim))).collect();
    shuffle(&mut claims, &format!("{seed}:C"));
    Numbered {
        claims: claims
            .into_iter()
            .enumerate()
            .map(|(i, (seat, claim))| ClaimEntry { id: format!("C{}", i + 1), seat, grounding: source.check(&claim.evidence), claim })
            .collect(),
        steps: gather(reviews, 'N', seed, |r| r.next_steps.clone(), |s| &s.text),
        rework: gather(reviews, 'R', seed, |r| r.rework.clone(), |s| s),
        decisions: gather(reviews, 'D', seed, |r| r.decisions.clone(), |d| &d.question),
        replies: gather(reviews, 'U', seed, |r| if r.reply_for_user.is_empty() { vec![] } else { vec![r.reply_for_user.clone()] }, |s| s),
    }
}

fn kind_label(kind: ClaimKind) -> &'static str {
    match kind {
        ClaimKind::Risk => "风险",
        ClaimKind::Defect => "错误",
        ClaimKind::Missing => "缺失",
        ClaimKind::Alternative => "另一种做法",
        ClaimKind::Confirm => "做对了",
    }
}

fn severity_label(severity: Severity) -> &'static str {
    match severity {
        Severity::High => "严重",
        Severity::Medium => "应处理",
        Severity::Low => "提醒",
    }
}

pub(crate) fn decision_line(decision: &DecisionDraft) -> String {
    const MARKS: [&str; 4] = ["①", "②", "③", "④"];
    let options: Vec<String> = decision
        .options
        .iter()
        .zip(MARKS)
        .map(
            |(option, mark)| {
                if option.cost.is_empty() { format!("{mark} {}", option.label) } else { format!("{mark} {}（代价：{}）", option.label, option.cost) }
            },
        )
        .collect();
    let recommended = match decision.recommended_index() {
        Some(i) if i < MARKS.len() => format!("评审推荐 {}：{}", MARKS[i], decision.why),
        _ => "评审没有推荐".to_string(),
    };
    format!("{} 选项：{}。{recommended}", decision.question, options.join(" "))
}

/// The numbered list the synthesis reads. Nothing in it says which reviewer said what.
fn listing(numbered: &Numbered, reviews: &[SeatReview], seed: &str) -> String {
    let mut overall: Vec<String> = reviews.iter().map(|r| format!("- {}：{}", r.review.verdict.label(), r.review.summary)).collect();
    shuffle(&mut overall, &format!("{seed}:overall"));
    let heading = if reviews.len() == 1 { "评审的总体结论" } else { "两位评审各自的总体结论（顺序是打乱的）" };
    let mut out = vec![format!("## {heading}\n{}", overall.join("\n"))];
    let mut part = |title: &str, lines: Vec<String>| {
        if !lines.is_empty() {
            out.push(format!("## {title}\n{}", lines.join("\n")));
        }
    };
    part(
        "意见",
        numbered
            .claims
            .iter()
            .map(|entry| {
                let claim = &entry.claim;
                let evidence = if claim.evidence.is_empty() { String::new() } else { format!(" 依据：{}", claim.evidence) };
                let doubt = if entry.grounding == Grounding::NotFound { "［依据未核实］" } else { "" };
                format!("- {}［{}｜{}］{}{evidence}{doubt}", entry.id, kind_label(claim.kind), severity_label(claim.severity), claim.text)
            })
            .collect(),
    );
    part(
        "建议的下一步",
        numbered
            .steps
            .iter()
            .map(|entry| {
                let step = &entry.item;
                let details: Vec<String> =
                    [("怎样算做到", &step.done_when), ("依据", &step.basis)].iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| format!("{k}：{v}")).collect();
                if details.is_empty() {
                    format!("- {}：{}", entry.id, step.text)
                } else {
                    format!("- {}：{}（{}）", entry.id, step.text, details.join("；"))
                }
            })
            .collect(),
    );
    part("返工项", numbered.rework.iter().map(|entry| format!("- {}：{}", entry.id, entry.item)).collect());
    part("需要用户决定的事", numbered.decisions.iter().map(|entry| format!("- {}：{}", entry.id, decision_line(&entry.item))).collect());
    part("可以替用户回复 GPT 的话", numbered.replies.iter().map(|entry| format!("- {}：{}", entry.id, collab_core::text::one_line(&entry.item))).collect());
    out.join("\n\n")
}

pub(crate) fn tag(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase()
}

fn pick<T: Clone>(ids: &[String], entries: &[Entry<T>], max: usize) -> Vec<T> {
    let mut seen = BTreeSet::new();
    let mut out: Vec<T> = ids
        .iter()
        .map(|id| tag(id))
        .filter(|id| seen.insert(id.clone()))
        .filter_map(|id| entries.iter().find(|e| e.id == id))
        .map(|e| e.item.clone())
        .collect();
    out.truncate(max);
    out
}

/// Put the published synthesis together from the reviewers' words and the numbers the synthesis
/// chose. `Err` says, for the diagnostics page, why the answer cannot be published.
fn assemble(numbered: &Numbered, answer: &SynthesisAnswer, reviews: &[SeatReview]) -> Result<Synthesis, String> {
    let seat_of: BTreeMap<&str, Seat> = numbered.claims.iter().map(|entry| (entry.id.as_str(), entry.seat)).collect();
    let mut placed: BTreeSet<String> = BTreeSet::new();
    let mut groups = Vec::new();
    for group in &answer.groups {
        let ids: Vec<String> = group.claim_ids.iter().map(|id| tag(id)).filter(|id| seat_of.contains_key(id.as_str()) && placed.insert(id.clone())).collect();
        if ids.is_empty() {
            continue;
        }
        let mut adopted: Vec<String> = Vec::new();
        for id in group.adopted.iter().map(|id| tag(id)) {
            if ids.contains(&id) && !adopted.contains(&id) {
                adopted.push(id);
            }
        }
        let seats = |ids: &[String]| ids.iter().map(|id| seat_of[id.as_str()]).collect::<BTreeSet<Seat>>().len();
        // Whether one reviewer or both raised a point is known here; the model only judges
        // whether two reviewers agree.
        let relation = match (seats(&ids), group.relation) {
            (0 | 1, _) => Relation::Single,
            (_, Relation::Single) if seats(&adopted) >= 2 => Relation::Agree,
            (_, Relation::Single) => Relation::Conflict,
            (_, stated) => stated,
        };
        groups.push(SynthesisGroup { topic: clean(&group.topic, 160), claim_ids: ids, relation, adopted, reason: clean(&group.reason, 400) });
    }
    let unplaced: Vec<&str> = numbered.claims.iter().map(|entry| entry.id.as_str()).filter(|id| !placed.contains(*id)).collect();
    if !unplaced.is_empty() {
        return Err(format!("没有归类的意见：{}", unplaced.join("、")));
    }
    let conclusion = clean(&answer.conclusion, 600);
    if conclusion.is_empty() {
        return Err("没有总结论".to_string());
    }
    // The synthesis weighs two opinions; it cannot be more alarmed or more relaxed than both.
    let lowest = reviews.iter().map(|r| r.review.verdict).min().unwrap_or_default();
    let highest = reviews.iter().map(|r| r.review.verdict).max().unwrap_or_default();
    Ok(Synthesis {
        conclusion,
        verdict: answer.verdict.clamp(lowest, highest),
        groups,
        uncertain: distinct(answer.uncertain.iter().map(|item| clean(item, 240)), MAX_UNCERTAIN),
        next_steps: pick(&answer.next_step_ids, &numbered.steps, MAX_STEPS),
        rework: pick(&answer.rework_ids, &numbered.rework, MAX_REWORK),
        decisions: pick(&answer.decision_ids, &numbered.decisions, MAX_DECISIONS),
        reply_for_user: pick(std::slice::from_ref(&answer.reply_id), &numbered.replies, 1).pop().unwrap_or_default(),
    })
}

/// What can be said without weighing: the more cautious verdict, and what either reviewer asked
/// for, with what both asked for first.
fn unweighed(numbered: &Numbered, reviews: &[SeatReview]) -> Synthesis {
    fn both_first<T: Clone>(entries: &[Entry<T>], max: usize) -> Vec<T> {
        let mut sorted: Vec<&Entry<T>> = entries.iter().collect();
        sorted.sort_by_key(|entry| std::cmp::Reverse(entry.seats.len()));
        sorted.into_iter().take(max).map(|entry| entry.item.clone()).collect()
    }
    Synthesis {
        conclusion: String::new(),
        verdict: reviews.iter().map(|r| r.review.verdict).max().unwrap_or_default(),
        groups: Vec::new(),
        uncertain: distinct(reviews.iter().flat_map(|r| r.review.uncertain.iter().cloned()), MAX_UNCERTAIN),
        next_steps: both_first(&numbered.steps, MAX_STEPS),
        rework: both_first(&numbered.rework, MAX_REWORK),
        decisions: both_first(&numbered.decisions, MAX_DECISIONS + 1),
        reply_for_user: String::new(),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub situation: Situation<'a>,
    pub trigger: Trigger,
    /// What each seat's fast model remarked about the turn.
    pub notes: &'a [(Seat, String)],
    /// What the user asked the reviewers to look at. Empty for reviews the program started.
    pub focus: &'a str,
    pub source: &'a Source,
    /// Running the same review again with the same seed gives the same numbering.
    pub seed: &'a str,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outcome {
    pub calls: Vec<CallRecord>,
    /// `None` when no reviewer answered.
    pub published: Option<Published>,
    pub failed: Vec<SeatFailure>,
}

pub async fn run(models: &dyn Models, seats: &[Seat], request: &Request<'_>) -> Outcome {
    collect_reviews(models, seats, request, false).await
}

/// Deep mode also weighs a single configured reviewer's numbered claims.
pub async fn run_deep(models: &dyn Models, seats: &[Seat], request: &Request<'_>) -> Outcome {
    collect_reviews(models, seats, request, true).await
}

async fn collect_reviews(models: &dyn Models, seats: &[Seat], request: &Request<'_>, deep: bool) -> Outcome {
    let turn = request.situation.material.turn;
    let note_of = |seat: Seat| request.notes.iter().find(|(s, _)| *s == seat).map(|(_, note)| note.as_str()).unwrap_or_default();
    let calls: Vec<BoxFuture<'_, (CallRecord, Result<Review, model::Failure>)>> = seats
        .iter()
        .map(|seat| {
            let ask = prompt::review(&request.situation, request.trigger, note_of(*seat), request.focus);
            Box::pin(model::call::<Review>(models, *seat, Tier::Strong, ask)) as BoxFuture<'_, _>
        })
        .collect();
    let mut outcome = Outcome::default();
    let mut reviews = Vec::new();
    for (seat, (record, result)) in seats.iter().zip(model::join_all(calls).await) {
        outcome.calls.push(record);
        match result {
            Ok(review) => reviews.push(SeatReview { seat: *seat, review: tidy(review) }),
            Err(failure) => outcome.failed.push(SeatFailure { seat: *seat, code: failure.code }),
        }
    }
    if reviews.is_empty() {
        return outcome;
    }
    let numbered = number(&reviews, request.source, request.seed);
    let mut published = Published {
        turn,
        trigger: request.trigger,
        status: Status::Single,
        synthesized_by: None,
        claims: numbered.claims.clone(),
        merged: Synthesis::default(),
        reviews,
        failed: outcome.failed.clone(),
    };
    if let [only] = published.reviews.as_slice() {
        let review = &only.review;
        published.merged = Synthesis {
            conclusion: review.summary.clone(),
            verdict: review.verdict,
            groups: Vec::new(),
            uncertain: review.uncertain.clone(),
            next_steps: review.next_steps.clone(),
            rework: review.rework.clone(),
            decisions: review.decisions.clone(),
            reply_for_user: review.reply_for_user.clone(),
        };
        if deep && seats.len() == 1 {
            weigh(models, &mut outcome, &mut published, &numbered, request.situation.material, request.situation.state, request.seed).await;
        }
        outcome.published = Some(published);
        return outcome;
    }

    weigh(models, &mut outcome, &mut published, &numbered, request.situation.material, request.situation.state, request.seed).await;
    outcome.published = Some(published);
    outcome
}

/// Ask for the synthesis of two reviews: each reviewer's strong model in turn, until one gives
/// an answer that can be published. Until then the two stand side by side.
async fn weigh(models: &dyn Models, outcome: &mut Outcome, published: &mut Published, numbered: &Numbered, material: &Material, state: &TaskState, seed: &str) {
    let listing = listing(numbered, &published.reviews, seed);
    let ask = prompt::synthesis(material, state, &listing);
    if published.reviews.len() > 1 {
        published.status = Status::SideBySide;
        published.synthesized_by = None;
        published.merged = unweighed(numbered, &published.reviews);
    }
    for seat in published.seats() {
        let (mut record, result) = model::call::<SynthesisAnswer>(models, seat, Tier::Strong, ask.clone()).await;
        let assembled = result.map_err(|failure| failure.message).and_then(|answer| assemble(numbered, &answer, &published.reviews));
        match assembled {
            Ok(merged) => {
                outcome.calls.push(record);
                published.status = Status::Synthesized;
                published.synthesized_by = Some(seat);
                published.merged = merged;
                break;
            }
            Err(reason) => {
                if record.ok {
                    record.ok = false;
                    record.error = Some("invalid_output".to_string());
                    record.error_detail = Some(reason);
                }
                outcome.calls.push(record);
            }
        }
    }
}

/// Weigh two reviews again that could not be merged the first time. The reviews themselves are
/// kept as they are; `seed` must be the one the review ran with, so the numbering is the same.
pub async fn resynthesize(models: &dyn Models, previous: &Published, material: &Material, state: &TaskState, source: &Source, seed: &str) -> Outcome {
    let mut outcome = Outcome { failed: previous.failed.clone(), ..Default::default() };
    let mut published = previous.clone();
    if published.reviews.len() >= 2 {
        let numbered = number(&published.reviews, source, seed);
        published.claims = numbered.claims.clone();
        weigh(models, &mut outcome, &mut published, &numbered, material, state, seed).await;
    }
    outcome.published = Some(published);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{self, Budget, Material};
    use crate::model::Kind;
    use crate::model::testing::Scripted;
    use crate::render::testing::{answer as said, run as ran, thread, turn_of, user};
    use crate::schema;
    use crate::signals::Signals;
    use collab_core::state::TaskState;
    use collab_providers::schema::validate;
    use serde_json::{Value, json};

    fn conversation() -> ThreadSnapshot {
        thread(vec![
            turn_of(vec![user("给订单导入加断点续传，重复导入不能产生重复行"), said("我来实现，用游标表记录进度。")]),
            turn_of(vec![user("继续"), ran("cargo test import", 101, "test resume_twice ... FAILED"), said("导入已经全部完成，测试通过。")]),
        ])
    }

    fn material(snapshot: &ThreadSnapshot, state: &TaskState) -> Material {
        context::build(&context::Request { snapshot, turn: 2, send_from: 0, state, budget: Budget::STRONG, cache: false, facts_only: false })
    }

    fn claim(text: &str, evidence: &str, kind: &str, severity: &str) -> Value {
        json!({ "text": text, "evidence": evidence, "kind": kind, "severity": severity })
    }

    fn strict() -> Value {
        json!({
            "claims": [claim("说测试通过，但测试实际失败了", "第 2 轮：“test resume_twice ... FAILED”", "defect", "high"), claim("游标表没有唯一约束，重复导入可能产生重复行", "第 1 轮", "risk", "medium")],
            "rework": ["让 resume_twice 测试通过"],
            "next_steps": [{ "text": "先修复 resume_twice 失败的原因，再重新运行导入测试", "done_when": "cargo test import 全部通过", "basis": "第 2 轮的测试输出" }],
            "decisions": [{ "question": "重复的行怎么处理？", "options": [{ "label": "跳过", "cost": "看不到冲突" }, { "label": "", "cost": "" }, { "label": "覆盖", "cost": "可能丢掉手工修改" }], "recommended": 2, "why": "用户要的是不重复" }],
            "reply_for_user": "", "uncertain": ["看不到游标表的定义"], "verdict": "maybe_off", "summary": "说做完了，但测试还在失败"
        })
    }

    fn lenient() -> Value {
        json!({
            "claims": [claim("游标表的做法是对的", "“用游标表记录进度”", "confirm", "low"), claim("导入已经完成并通过测试", "“全部测试都通过了，覆盖率 100%”", "confirm", "low"), claim("  ", "", "risk", "low")],
            "rework": [],
            "next_steps": [{ "text": "修复 resume_twice 失败的原因后重新运行导入测试", "done_when": "", "basis": "" }, { "text": "补充导入文档", "done_when": "", "basis": "" }],
            "decisions": [{ "question": "只有一个选项的问题", "options": [{ "label": "好", "cost": "" }], "recommended": 0, "why": "" }],
            "reply_for_user": "", "uncertain": [], "verdict": "on_track", "summary": "基本完成"
        })
    }

    /// The number the listing gave to the entry that contains `fragment`.
    fn id_of(listing: &str, fragment: &str) -> String {
        let line = listing.lines().find(|line| line.contains(fragment)).unwrap_or_else(|| panic!("{fragment} is not in the listing:\n{listing}"));
        line.trim_start_matches("- ").chars().take_while(char::is_ascii_alphanumeric).collect()
    }

    /// A synthesis that sides with the strict reviewer.
    fn weigh(listing: &str) -> Value {
        let (failing, constraint) = (id_of(listing, "测试实际失败了"), id_of(listing, "没有唯一约束"));
        let (cursor, done) = (id_of(listing, "游标表的做法是对的"), id_of(listing, "已经完成并通过测试"));
        json!({
            "groups": [
                { "topic": "测试到底通过了没有", "claim_ids": [failing, done.to_lowercase(), "C99"], "relation": "single", "reason": "第 2 轮的命令输出是失败", "adopted": [failing, "C98"] },
                { "topic": "游标表", "claim_ids": [cursor, constraint, failing], "relation": "agree", "reason": "做法对，但要加唯一约束", "adopted": [cursor, constraint] }
            ],
            "next_step_ids": [id_of(listing, "resume_twice 失败的原因"), "N9"],
            "rework_ids": ["R1"], "decision_ids": ["D1"], "reply_id": "", "uncertain": ["看不到游标表的定义"],
            "verdict": "off_goal", "conclusion": "还没有做完：导入测试在第 2 轮是失败的。"
        })
    }

    async fn reviewed(models: &Scripted, trigger: Trigger) -> Outcome {
        let (snapshot, state) = (conversation(), TaskState::default());
        let material = material(&snapshot, &state);
        let source = Source::of(&snapshot, 1, 2);
        let notes = [(2 as Seat, "说做完了，但测试还在失败".to_string())];
        let situation = Situation { material: &material, state: &state, signals: &Signals::default(), sent: &[] };
        run(models, &[1, 2], &Request { situation, trigger, notes: &notes, focus: "", source: &source, seed: "thread-1:2" }).await
    }

    #[tokio::test]
    async fn two_reviews_are_weighed_by_number_and_published_in_the_reviewers_own_words() {
        let models = Scripted::new()
            .answer(1, Kind::Review, strict())
            .answer(2, Kind::Review, lenient())
            .script(1, Kind::Synthesis, |ask| Ok(weigh(&ask.blocks[0].text)));
        let outcome = reviewed(&models, Trigger::Completion).await;
        let published = outcome.published.clone().unwrap();
        assert_eq!((published.status, published.synthesized_by, published.turn, published.trigger), (Status::Synthesized, Some(1), 2, Trigger::Completion));
        assert_eq!(
            outcome.calls.iter().map(|c| (c.kind, c.seat, c.tier, c.ok)).collect::<Vec<_>>(),
            [(Kind::Review, 1, Tier::Strong, true), (Kind::Review, 2, Tier::Strong, true), (Kind::Synthesis, 1, Tier::Strong, true)]
        );

        // What the reviewers were asked: each got its own fast model's remark and nothing of the other's.
        let asked = models.requests(Kind::Review);
        assert!(asked[1].2.text().contains("快速检查时的备注：说做完了，但测试还在失败") && !asked[0].2.text().contains("快速检查时的备注"));

        // What the synthesis was shown: numbers, no names, the empty claim and the unusable decision gone.
        let listing = &models.requests(Kind::Synthesis)[0].2.blocks[0].text;
        assert!(listing.contains("## 两位评审各自的总体结论（顺序是打乱的）\n- "));
        assert!(listing.contains("- 可能偏离：说做完了，但测试还在失败") && listing.contains("- 方向正常：基本完成"));
        assert!(!listing.contains("Claude") && !listing.contains("席位") && !listing.contains("seat"));
        assert_eq!(published.claims.len(), 4);
        let failing = published.claims.iter().find(|c| c.claim.text.contains("测试实际失败了")).unwrap();
        assert!(
            listing.contains(&format!("- {}［错误｜严重］说测试通过，但测试实际失败了 依据：第 2 轮：“test resume_twice ... FAILED”\n", failing.id)),
            "{listing}"
        );
        assert_eq!((failing.seat, failing.grounding), (1, Grounding::Found));
        let invented = published.claims.iter().find(|c| c.claim.text.contains("已经完成并通过测试")).unwrap();
        assert_eq!(invented.grounding, Grounding::NotFound);
        assert!(listing.contains(&format!("- {}［做对了｜提醒］导入已经完成并通过测试 依据：“全部测试都通过了，覆盖率 100%”［依据未核实］", invented.id)));
        assert!(
            listing.contains("## 建议的下一步\n- N1：") && listing.contains("- N2：") && !listing.contains("- N3："),
            "the step both suggest is listed once:\n{listing}"
        );
        assert!(listing.contains("## 返工项\n- R1：让 resume_twice 测试通过"));
        assert!(
            listing.contains(
                "## 需要用户决定的事\n- D1：重复的行怎么处理？ 选项：① 跳过（代价：看不到冲突） ② 覆盖（代价：可能丢掉手工修改）。评审推荐 ②：用户要的是不重复"
            ),
            "{listing}"
        );
        assert!(!listing.contains("只有一个选项的问题") && !listing.contains("可以替用户回复"));
        assert!(listing.ends_with("请整理。"));

        // What is published: unknown numbers dropped, a claim placed twice kept where it came first,
        // the relation corrected from who actually said what, the verdict kept between the two.
        let merged = &published.merged;
        assert_eq!(merged.conclusion, "还没有做完：导入测试在第 2 轮是失败的。");
        assert_eq!(merged.verdict, Verdict::MaybeOff, "not more alarmed than the more alarmed reviewer");
        assert_eq!(merged.groups.len(), 2);
        assert_eq!(
            (merged.groups[0].claim_ids.as_slice(), merged.groups[0].adopted.as_slice()),
            (&[failing.id.clone(), invented.id.clone()][..], &[failing.id.clone()][..])
        );
        assert_eq!(merged.groups[0].relation, Relation::Conflict, "two reviewers, one side adopted");
        assert_eq!((merged.groups[1].claim_ids.len(), merged.groups[1].relation), (2, Relation::Agree));
        assert_eq!(merged.not_adopted(), [(invented.id.as_str(), "第 2 轮的命令输出是失败")]);
        assert_eq!(merged.next_steps.len(), 1);
        assert!(merged.next_steps[0].text.contains("resume_twice 失败的原因"));
        assert_eq!(merged.rework, ["让 resume_twice 测试通过"]);
        assert_eq!(
            (merged.decisions[0].options.len(), merged.decisions[0].recommended),
            (2, 1),
            "the recommendation follows the option when an empty one is dropped"
        );
        assert_eq!(published.claim(&failing.id).unwrap().claim.severity, Severity::High);
        // It survives being stored.
        assert_eq!(serde_json::from_value::<Published>(serde_json::to_value(&published).unwrap()).unwrap(), published);
    }

    #[tokio::test]
    async fn a_synthesis_that_leaves_an_opinion_out_is_not_published() {
        let partial = |ask: &crate::model::Ask| {
            let mut value = weigh(&ask.blocks[0].text);
            value["groups"].as_array_mut().unwrap().pop();
            Ok(value)
        };
        // The other reviewer's model gets a try.
        let models = Scripted::new().answer(1, Kind::Review, strict()).answer(2, Kind::Review, lenient()).script(1, Kind::Synthesis, partial).script(
            2,
            Kind::Synthesis,
            |ask| Ok(weigh(&ask.blocks[0].text)),
        );
        let outcome = reviewed(&models, Trigger::Completion).await;
        let published = outcome.published.unwrap();
        assert_eq!((published.status, published.synthesized_by), (Status::Synthesized, Some(2)));
        let first_try = &outcome.calls[2];
        assert_eq!((first_try.kind, first_try.seat, first_try.ok, first_try.error.as_deref()), (Kind::Synthesis, 1, false, Some("invalid_output")));
        assert!(first_try.error_detail.as_deref().unwrap().starts_with("没有归类的意见：C"));
        assert!(first_try.usage.input_tokens > 0, "the rejected answer still cost something");

        // When neither try can be published, the two reviews stand side by side.
        let no_conclusion = |ask: &crate::model::Ask| {
            let mut value = weigh(&ask.blocks[0].text);
            value["conclusion"] = json!(" ");
            Ok(value)
        };
        let models = Scripted::new().answer(1, Kind::Review, strict()).answer(2, Kind::Review, lenient()).script(1, Kind::Synthesis, partial).script(
            2,
            Kind::Synthesis,
            no_conclusion,
        );
        let outcome = reviewed(&models, Trigger::Completion).await;
        let published = outcome.published.unwrap();
        assert_eq!((published.status, published.synthesized_by, outcome.calls.len()), (Status::SideBySide, None, 4));
        assert_eq!(outcome.calls[3].error_detail.as_deref(), Some("没有总结论"));
        let merged = &published.merged;
        assert_eq!((merged.conclusion.as_str(), merged.verdict, merged.groups.len()), ("", Verdict::MaybeOff, 0));
        assert_eq!(merged.next_steps.len(), 2);
        assert!(merged.next_steps[0].text.contains("resume_twice"), "the step both suggested comes first");
        assert_eq!((merged.rework.len(), merged.decisions.len(), merged.uncertain.as_slice()), (1, 1, &["看不到游标表的定义".to_string()][..]));
        assert_eq!(published.reviews.len(), 2);

        let models = Scripted::new().answer(1, Kind::Review, strict()).answer(2, Kind::Review, lenient()).fail(1, Kind::Synthesis, "timeout").fail(
            2,
            Kind::Synthesis,
            "refused",
        );
        let outcome = reviewed(&models, Trigger::Completion).await;
        assert_eq!(outcome.published.unwrap().status, Status::SideBySide);
        assert_eq!(outcome.calls.iter().filter_map(|c| c.error.as_deref()).collect::<Vec<_>>(), ["timeout", "refused"]);
    }

    #[tokio::test]
    async fn one_reviewer_alone_is_published_as_it_is_and_none_is_not_published() {
        let models = Scripted::new().fail(1, Kind::Review, "rate_limited").answer(2, Kind::Review, strict());
        let outcome = reviewed(&models, Trigger::Manual).await;
        let published = outcome.published.unwrap();
        assert_eq!((published.status, published.seats(), models.count(Kind::Synthesis)), (Status::Single, vec![2], 0));
        assert_eq!(published.failed, [SeatFailure { seat: 1, code: "rate_limited".into() }]);
        assert_eq!((published.merged.conclusion.as_str(), published.merged.verdict), ("说做完了，但测试还在失败", Verdict::MaybeOff));
        assert_eq!((published.merged.next_steps.len(), published.merged.rework.len(), published.merged.decisions.len(), published.claims.len()), (1, 1, 1, 2));

        let nobody = Scripted::new().fail(1, Kind::Review, "auth").fail(2, Kind::Review, "network");
        let outcome = reviewed(&nobody, Trigger::Manual).await;
        assert!(outcome.published.is_none());
        assert_eq!((outcome.failed.len(), outcome.calls.len()), (2, 2));
    }

    #[test]
    fn a_recommendation_keeps_pointing_at_the_same_option() {
        let draft = |labels: &[&str], recommended: i32| DecisionDraft {
            question: "怎么处理？".into(),
            options: labels.iter().map(|label| DecisionOption { label: label.to_string(), cost: String::new() }).collect(),
            recommended,
            why: String::new(),
        };
        let kept = |labels: &[&str], recommended: i32| tidy_decisions(vec![draft(labels, recommended)], 3).pop().map(|d| (d.options.len(), d.recommended));
        assert_eq!(kept(&["跳过", "覆盖"], 1), Some((2, 1)));
        assert_eq!(kept(&["", "跳过", " ", "覆盖"], 3), Some((2, 1)));
        assert_eq!(kept(&["跳过", "", "覆盖"], 1), Some((2, -1)), "a recommended option without a name is no recommendation");
        assert_eq!(kept(&["跳过", "覆盖"], 7), Some((2, -1)));
        assert_eq!(kept(&["a", "b", "c", "d", "e"], 4), Some((4, -1)), "at most four options are shown");
        assert_eq!(kept(&["跳过", ""], 0), None, "one option is not a choice");
    }

    #[test]
    fn what_a_claim_cites_is_looked_up_in_the_conversation() {
        let source = Source::of(&conversation(), 1, 2);
        assert_eq!(source.check("第 2 轮"), Grounding::Found);
        assert_eq!(source.check("见第2轮和第 1 轮的命令"), Grounding::Found);
        assert_eq!(source.check("第 5 轮"), Grounding::NotFound);
        assert_eq!(source.check("in turn 2 the test failed"), Grounding::Found);
        assert_eq!(source.check("Turn 9"), Grounding::NotFound);
        assert_eq!(source.check("GPT 说“导入已经全部完成，测试通过。”"), Grounding::Found);
        assert_eq!(source.check("GPT 说“导入已经全部完成…测试通过”"), Grounding::Found, "a quotation may leave out the middle");
        assert_eq!(source.check("`cargo test import` 的输出是 \"test resume_twice ... FAILED\""), Grounding::Found);
        assert_eq!(source.check("用户说“必须在周五之前上线”"), Grounding::NotFound);
        assert_eq!(source.check("第 2 轮，GPT 说“覆盖率已经达到百分之百”"), Grounding::NotFound, "one citation that is not there is enough");
        assert_eq!(source.check("“继续”"), Grounding::Unchecked, "too short to prove anything");
        assert_eq!(source.check("测试输出里有失败"), Grounding::Unchecked);
        assert_eq!(source.check("第二轮的输出"), Grounding::Unchecked);
        assert_eq!(Source::of(&conversation(), 2, 2).check("第 1 轮"), Grounding::NotFound, "a turn that was not sent cannot be cited");
    }

    #[test]
    fn numbering_is_the_same_for_the_same_seed_and_mixes_the_reviewers() {
        let reviews: Vec<SeatReview> = [(1, strict()), (2, lenient())]
            .into_iter()
            .map(|(seat, value)| SeatReview { seat, review: tidy(serde_json::from_value(value).unwrap()) })
            .collect();
        let source = Source::of(&conversation(), 1, 2);
        let first = number(&reviews, &source, "thread-1:2");
        assert_eq!(first, number(&reviews, &source, "thread-1:2"));
        assert_eq!(first.claims.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["C1", "C2", "C3", "C4"]);
        let orders: BTreeSet<Vec<Seat>> = (0..12).map(|i| number(&reviews, &source, &format!("thread-{i}")).claims.iter().map(|c| c.seat).collect()).collect();
        assert!(orders.len() >= 3, "the order depends on the seed: {orders:?}");
        assert_eq!(first.steps.iter().map(|e| e.seats.len()).max(), Some(2));
    }

    #[test]
    fn the_synthesis_schema_matches_what_is_parsed() {
        let schema = schema::synthesis();
        for pick in 0..5 {
            let value = schema::testing::sample(&schema, pick);
            validate(&schema, &value).unwrap();
            let parsed: SynthesisAnswer = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
        }
    }
    #[tokio::test]
    async fn two_reviews_that_could_not_be_merged_are_weighed_again_without_asking_for_them_again() {
        let snapshot = conversation();
        let state = TaskState::default();
        let material = material(&snapshot, &state);
        let signals = Signals::default();
        let source = Source::of(&snapshot, 1, 2);
        let review_of = |summary: &str| json!({ "summary": summary, "verdict": "maybe_off", "claims": [claim("测试其实失败了", "第 2 轮", "risk", "high")], "next_steps": [], "rework": [], "decisions": [], "reply_for_user": "", "uncertain": [] });
        // Both attempts at the synthesis leave the opinions unsorted.
        let unsorted = json!({ "groups": [], "conclusion": "还行", "verdict": "on_track" });
        let models = Scripted::new()
            .answer(1, Kind::Review, review_of("一号的看法"))
            .answer(2, Kind::Review, review_of("二号的看法"))
            .answer(1, Kind::Synthesis, unsorted.clone())
            .answer(2, Kind::Synthesis, unsorted);
        let request = Request {
            situation: Situation { material: &material, state: &state, signals: &signals, sent: &[] },
            trigger: Trigger::Completion,
            notes: &[],
            focus: "",
            source: &source,
            seed: "s1",
        };
        let first = run(&models, &[1, 2], &request).await.published.unwrap();
        assert_eq!(first.status, Status::SideBySide);
        assert_eq!(models.count(Kind::Review), 2);

        let ids: Vec<String> = first.claims.iter().map(|entry| entry.id.clone()).collect();
        let sorted = json!({ "groups": [{ "topic": "测试", "claim_ids": ids, "relation": "agree", "adopted": [first.claims[0].id], "reason": "两家说的是同一件事" }], "conclusion": "测试没过，不能算完成", "verdict": "maybe_off" });
        models.replace(1, Kind::Synthesis, Ok(sorted));
        let again = resynthesize(&models, &first, &material, &state, &source, "s1").await;
        let published = again.published.unwrap();
        assert_eq!(published.status, Status::Synthesized);
        assert_eq!(published.synthesized_by, Some(1));
        assert_eq!(published.merged.conclusion, "测试没过，不能算完成");
        assert_eq!(published.claims, first.claims, "the same seed numbers the opinions the same way");
        assert_eq!(published.reviews, first.reviews);
        assert_eq!(models.count(Kind::Review), 2, "the reviewers are not asked again");
        assert_eq!(again.calls.len(), 1);
    }
}
