//! A question the user puts to the reviewers.
//!
//! Each seat's strong model answers on its own. With two answers, one more request merges them
//! and says where they differ; when that fails, the two answers are simply shown as they are.

use crate::check::SeatFailure;
use crate::model::{self, BoxFuture, CallRecord, Failure, Models, Tier};
use crate::prompt::{self, Situation};
use crate::review::shuffle;
use crate::words::{clean, distinct};
use collab_core::review::{Answer, Seat};
use collab_core::text::truncate_chars;
use serde::{Deserialize, Serialize};

const MAX_ANSWER_CHARS: usize = 4000;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SeatAnswer {
    pub seat: Seat,
    pub answer: Answer,
}

/// Two answers made into one.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Merged {
    /// Where the two answers really differ. Empty when they do not.
    pub differences: Vec<String>,
    pub agree: bool,
    pub answer: String,
    pub caveats: Vec<String>,
}

/// The reviewers' answer to one question. This is what is stored and shown.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Asked {
    pub question: String,
    /// The last turn the reviewers could see.
    pub turn: u32,
    pub answers: Vec<SeatAnswer>,
    /// Only when two reviewers answered and their answers could be merged.
    pub merged: Option<Merged>,
    pub merged_by: Option<Seat>,
    pub failed: Vec<SeatFailure>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outcome {
    pub calls: Vec<CallRecord>,
    /// `None` when no reviewer answered.
    pub asked: Option<Asked>,
    pub failed: Vec<SeatFailure>,
}

fn tidy(answer: Answer) -> Answer {
    Answer { answer: truncate_chars(answer.answer.trim(), MAX_ANSWER_CHARS), caveats: distinct(answer.caveats.iter().map(|item| clean(item, 300)), 5) }
}

pub async fn run(models: &dyn Models, seats: &[Seat], situation: &Situation<'_>, question: &str, seed: &str) -> Outcome {
    let ask = prompt::answer(situation, question);
    let calls: Vec<BoxFuture<'_, (CallRecord, Result<Answer, Failure>)>> =
        seats.iter().map(|seat| Box::pin(model::call::<Answer>(models, *seat, Tier::Strong, ask.clone())) as BoxFuture<'_, _>).collect();
    let mut outcome = Outcome::default();
    let mut answers = Vec::new();
    for (seat, (record, result)) in seats.iter().zip(model::join_all(calls).await) {
        outcome.calls.push(record);
        match result.map(tidy) {
            Ok(answer) if !answer.answer.is_empty() => answers.push(SeatAnswer { seat: *seat, answer }),
            Ok(_) => outcome.failed.push(SeatFailure { seat: *seat, code: "invalid_output".to_string() }),
            Err(failure) => outcome.failed.push(SeatFailure { seat: *seat, code: failure.code }),
        }
    }
    if answers.is_empty() {
        return outcome;
    }
    let mut asked = Asked {
        question: truncate_chars(question.trim(), 2000),
        turn: situation.material.turn,
        answers,
        merged: None,
        merged_by: None,
        failed: outcome.failed.clone(),
    };
    if asked.answers.len() >= 2 {
        // Which answer is shown first does not depend on who gave it.
        let mut texts: Vec<String> = asked
            .answers
            .iter()
            .map(|a| {
                if a.answer.caveats.is_empty() {
                    a.answer.answer.clone()
                } else {
                    format!("{}\n前提和不确定的地方：{}", a.answer.answer, a.answer.caveats.join("；"))
                }
            })
            .collect();
        shuffle(&mut texts, seed);
        let ask = prompt::merge_answers(question, &texts[0], &texts[1]);
        for seat in asked.answers.iter().map(|a| a.seat).collect::<Vec<_>>() {
            let (mut record, result) = model::call::<Merged>(models, seat, Tier::Strong, ask.clone()).await;
            let usable = result.ok().filter(|merged| !merged.answer.trim().is_empty());
            if usable.is_none() && record.ok {
                record.ok = false;
                record.error = Some("invalid_output".to_string());
                record.error_detail = Some("合并后的回答是空的".to_string());
            }
            outcome.calls.push(record);
            if let Some(merged) = usable {
                asked.merged = Some(Merged {
                    differences: distinct(merged.differences.iter().map(|item| clean(item, 300)), 5),
                    agree: merged.agree,
                    answer: truncate_chars(merged.answer.trim(), MAX_ANSWER_CHARS),
                    caveats: distinct(merged.caveats.iter().map(|item| clean(item, 300)), 6),
                });
                asked.merged_by = Some(seat);
                break;
            }
        }
    }
    outcome.asked = Some(asked);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{self, Budget, Material, Request};
    use crate::model::Kind;
    use crate::model::testing::Scripted;
    use crate::render::testing::{answer as said, thread, turn_of, user};
    use crate::schema;
    use crate::signals::Signals;
    use collab_core::state::TaskState;
    use collab_core::transcript::ThreadSnapshot;
    use collab_providers::schema::validate;
    use serde_json::json;

    fn conversation() -> ThreadSnapshot {
        thread(vec![turn_of(vec![user("给订单导入加断点续传"), said("做完了，测试通过。")])])
    }

    fn material(snapshot: &ThreadSnapshot, state: &TaskState) -> Material {
        context::build(&Request { snapshot, turn: 1, send_from: 0, state, budget: Budget::STRONG, cache: false, facts_only: false })
    }

    async fn asked(models: &Scripted) -> Outcome {
        let (snapshot, state) = (conversation(), TaskState::default());
        let material = material(&snapshot, &state);
        let situation = Situation { material: &material, state: &state, signals: &Signals::default(), sent: &[] };
        run(models, &[1, 2], &situation, "  它说测试通过了，是真的吗？ ", "thread-1:1").await
    }

    #[tokio::test]
    async fn two_answers_are_merged_and_their_differences_named() {
        let models = Scripted::new()
            .answer(1, Kind::Answer, json!({ "answer": "看不出来。\n记录里没有运行测试的命令。", "caveats": ["只看到了第 1 轮"] }))
            .answer(2, Kind::Answer, json!({ "answer": "应该是真的。", "caveats": [] }))
            .answer(1, Kind::AnswerSynthesis, json!({ "differences": ["一位认为没有证据，另一位认为可信"], "agree": false, "answer": "没有证据能说明测试通过了。", "caveats": ["只看到了第 1 轮", "只看到第 1 轮"] }));
        let outcome = asked(&models).await;
        let result = outcome.asked.unwrap();
        assert_eq!((result.question.as_str(), result.turn, result.answers.len(), result.merged_by), ("它说测试通过了，是真的吗？", 1, 2, Some(1)));
        assert_eq!(result.answers[0].answer.answer, "看不出来。\n记录里没有运行测试的命令。", "an answer keeps its line breaks");
        let merged = result.merged.clone().unwrap();
        assert_eq!((merged.agree, merged.answer.as_str(), merged.caveats.len(), merged.differences.len()), (false, "没有证据能说明测试通过了。", 1, 1));
        assert_eq!(outcome.calls.iter().map(|c| (c.kind, c.seat)).collect::<Vec<_>>(), [(Kind::Answer, 1), (Kind::Answer, 2), (Kind::AnswerSynthesis, 1)]);
        let merge_request = &models.requests(Kind::AnswerSynthesis)[0].2.blocks[0].text;
        assert!(merge_request.starts_with("## 用户的问题\n它说测试通过了，是真的吗？\n\n## 一位评审的回答\n"));
        assert!(
            merge_request.contains("看不出来。\n记录里没有运行测试的命令。\n前提和不确定的地方：只看到了第 1 轮")
                && merge_request.contains("评审的回答\n应该是真的。")
        );
        assert_eq!(serde_json::from_value::<Asked>(serde_json::to_value(&result).unwrap()).unwrap(), result);
    }

    #[tokio::test]
    async fn answers_that_cannot_be_merged_are_shown_as_they_are() {
        let both = || {
            Scripted::new().answer(1, Kind::Answer, json!({ "answer": "看不出来。", "caveats": [] })).answer(
                2,
                Kind::Answer,
                json!({ "answer": "应该是真的。", "caveats": [] }),
            )
        };
        let models = both().answer(1, Kind::AnswerSynthesis, json!({ "differences": [], "agree": true, "answer": " ", "caveats": [] })).fail(
            2,
            Kind::AnswerSynthesis,
            "timeout",
        );
        let outcome = asked(&models).await;
        let result = outcome.asked.unwrap();
        assert_eq!((result.merged.is_none(), result.merged_by, result.answers.len(), outcome.calls.len()), (true, None, 2, 4));
        assert_eq!(outcome.calls[2].error.as_deref(), Some("invalid_output"));

        let one = Scripted::new().answer(1, Kind::Answer, json!({ "answer": "看不出来。", "caveats": [] })).fail(2, Kind::Answer, "billing");
        let outcome = asked(&one).await;
        let result = outcome.asked.unwrap();
        assert_eq!((result.answers.len(), result.merged.is_none(), one.count(Kind::AnswerSynthesis)), (1, true, 0));
        assert_eq!(result.failed, [SeatFailure { seat: 2, code: "billing".into() }]);

        let nobody = Scripted::new().answer(1, Kind::Answer, json!({ "answer": "", "caveats": [] })).fail(2, Kind::Answer, "auth");
        let outcome = asked(&nobody).await;
        assert!(outcome.asked.is_none());
        assert_eq!(outcome.failed.iter().map(|f| f.code.as_str()).collect::<Vec<_>>(), ["invalid_output", "auth"]);
    }

    #[test]
    fn the_merged_answer_schema_matches_what_is_parsed() {
        let schema = schema::merged_answer();
        for pick in 0..3 {
            let value = schema::testing::sample(&schema, pick);
            validate(&schema, &value).unwrap();
            let parsed: Merged = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
        }
    }
}
