//! Asking a reviewer model, without knowing which service answers.
//!
//! The worker supplies a [`Models`] that maps a seat and a tier to a real connection. Everything
//! in this crate goes through it, which is also what lets the tests run on scripted answers.

use collab_core::pricing::Usage;
use collab_core::review::Seat;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::task::Poll;
use std::time::{Duration, Instant};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Which of a seat's two models is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tier {
    /// The model for the per-turn check.
    Fast,
    /// The model for reviews at checkpoints.
    Strong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
}

/// What a call is for. The names are the values of the `kind` column of recorded calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Quick,
    Intake,
    Proposal,
    Review,
    Synthesis,
    Compare,
    Answer,
    AnswerSynthesis,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Quick => "quick",
            Kind::Intake => "intake",
            Kind::Proposal => "proposal",
            Kind::Review => "review",
            Kind::Synthesis => "synthesis",
            Kind::Compare => "compare",
            Kind::Answer => "answer",
            Kind::AnswerSynthesis => "answer_synthesis",
        }
    }
}

/// One piece of the user content of a request.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub text: String,
    /// Everything up to the end of this piece will appear unchanged in later requests, so it is
    /// worth caching on the service's side.
    pub cache: bool,
}

impl Block {
    pub fn plain(text: impl Into<String>) -> Block {
        Block { text: text.into(), cache: false }
    }
}

/// A request to one model. The answer must be a JSON object that follows `schema`.
#[derive(Debug, Clone)]
pub struct Ask {
    pub kind: Kind,
    pub system: String,
    pub blocks: Vec<Block>,
    pub schema_name: &'static str,
    pub schema: Value,
    pub max_output_tokens: u32,
    pub effort: Effort,
    /// For the whole call, retries included.
    pub timeout: Duration,
}

impl Ask {
    /// Everything the model is given, as one text. For tests and for size estimates.
    pub fn text(&self) -> String {
        let mut out = self.system.clone();
        for block in &self.blocks {
            out.push_str("\n\n");
            out.push_str(&block.text);
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    /// The answer, already checked against the schema.
    pub json: Value,
    pub usage: Usage,
    pub usage_estimated: bool,
    /// The model that actually answered.
    pub model: String,
    pub served_by_fallback: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    /// A stable short code: the model service's (`auth`, `timeout`, `refused`, …) or one of the
    /// worker's own (`budget`, `no_key`, `not_configured`).
    pub code: String,
    /// Detail for the log and the diagnostics page. Never shown as is in the panel.
    pub message: String,
    /// What the failed call still cost.
    pub usage: Usage,
    /// The model that was asked; empty when the call never got that far.
    pub model: String,
}

impl Failure {
    pub fn new(code: &str, message: impl Into<String>) -> Failure {
        Failure { code: code.to_string(), message: message.into(), usage: Usage::default(), model: String::new() }
    }

    /// The few words the panel puts after a reviewer's name: `Gemini：连接超时`.
    pub fn reason(&self) -> &'static str {
        reason_for(&self.code)
    }
}

/// The panel's wording for a failure code.
pub fn reason_for(code: &str) -> &'static str {
    match code {
        "auth" => "密钥无效",
        "forbidden" => "没有权限",
        "location" => "当前网络被服务拒绝",
        "billing" => "余额不足",
        "not_found" => "模型不可用",
        "rate_limited" => "被限流",
        "overloaded" => "服务繁忙",
        "server" => "服务出错",
        "bad_request" => "请求被拒绝",
        "network" => "连接失败",
        "timeout" => "连接超时",
        "wrong_service" => "服务地址不对",
        "refused" => "拒绝作答",
        "truncated" => "回答不完整",
        "invalid_output" => "回答格式不对",
        "config" => "配置有误",
        "budget" => "预算已用完",
        "no_key" => "没有保存密钥",
        "not_configured" => "还没有选模型",
        _ => "调用失败",
    }
}

pub trait Models: Send + Sync {
    fn ask(&self, seat: Seat, tier: Tier, ask: Ask) -> BoxFuture<'_, Result<Reply, Failure>>;
}

/// What happened in one call, for the record of calls and the usage totals.
#[derive(Debug, Clone, PartialEq)]
pub struct CallRecord {
    pub kind: Kind,
    pub seat: Seat,
    pub tier: Tier,
    pub model: String,
    pub ok: bool,
    /// The failure code, when the call failed.
    pub error: Option<String>,
    pub error_detail: Option<String>,
    pub output: Option<Value>,
    pub usage: Usage,
    pub usage_estimated: bool,
    pub duration_ms: i64,
    pub served_by_fallback: bool,
}

/// Ask one model and read its answer as `T`. Returns the record of the call either way.
pub async fn call<T: DeserializeOwned>(models: &dyn Models, seat: Seat, tier: Tier, ask: Ask) -> (CallRecord, Result<T, Failure>) {
    let kind = ask.kind;
    let started = Instant::now();
    let answer = models.ask(seat, tier, ask).await;
    let duration_ms = started.elapsed().as_millis() as i64;
    match answer {
        Ok(reply) => {
            let parsed = serde_json::from_value::<T>(reply.json.clone());
            let record = CallRecord {
                kind,
                seat,
                tier,
                model: reply.model.clone(),
                ok: parsed.is_ok(),
                error: parsed.as_ref().err().map(|_| "invalid_output".to_string()),
                error_detail: parsed.as_ref().err().map(|e| e.to_string()),
                output: Some(reply.json),
                usage: reply.usage,
                usage_estimated: reply.usage_estimated,
                duration_ms,
                served_by_fallback: reply.served_by_fallback,
            };
            let result = parsed.map_err(|e| Failure { code: "invalid_output".into(), message: e.to_string(), usage: Usage::default(), model: reply.model });
            (record, result)
        }
        Err(failure) => {
            let record = CallRecord {
                kind,
                seat,
                tier,
                model: failure.model.clone(),
                ok: false,
                error: Some(failure.code.clone()),
                error_detail: Some(failure.message.clone()),
                output: None,
                usage: failure.usage,
                usage_estimated: false,
                duration_ms,
                served_by_fallback: false,
            };
            (record, Err(failure))
        }
    }
}

/// Run all the futures at the same time and return their results in order.
pub async fn join_all<T>(mut futures: Vec<BoxFuture<'_, T>>) -> Vec<T> {
    let mut results: Vec<Option<T>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (future, slot) in futures.iter_mut().zip(results.iter_mut()) {
            if slot.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *slot = Some(value),
                    Poll::Pending => pending = true,
                }
            }
        }
        if pending { Poll::Pending } else { Poll::Ready(()) }
    })
    .await;
    results.into_iter().flatten().collect()
}

#[cfg(any(test, feature = "testing"))]
pub mod testing {
    //! A scripted stand-in for the model services.

    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    type Script = Box<dyn Fn(&Ask) -> Result<Value, Failure> + Send + Sync>;

    type Queue = ((Seat, Kind), VecDeque<Result<Value, Failure>>);

    /// Answers by `(seat, kind)`. Each entry is a queue; the last answer of a queue repeats.
    #[derive(Default)]
    pub struct Scripted {
        answers: Mutex<Vec<Queue>>,
        scripts: Vec<((Seat, Kind), Script)>,
        pub asked: Mutex<Vec<(Seat, Tier, Ask)>>,
    }

    impl Scripted {
        pub fn new() -> Scripted {
            Scripted::default()
        }

        pub fn answer(self, seat: Seat, kind: Kind, json: Value) -> Scripted {
            self.push(seat, kind, Ok(json))
        }

        pub fn fail(self, seat: Seat, kind: Kind, code: &str) -> Scripted {
            self.push(seat, kind, Err(Failure::new(code, format!("scripted {code}"))))
        }

        /// Compute the answer from the request.
        pub fn script(mut self, seat: Seat, kind: Kind, f: impl Fn(&Ask) -> Result<Value, Failure> + Send + Sync + 'static) -> Scripted {
            self.scripts.push(((seat, kind), Box::new(f)));
            self
        }

        fn push(self, seat: Seat, kind: Kind, answer: Result<Value, Failure>) -> Scripted {
            {
                let mut answers = self.answers.lock().unwrap();
                match answers.iter_mut().find(|(key, _)| *key == (seat, kind)) {
                    Some((_, queue)) => queue.push_back(answer),
                    None => answers.push(((seat, kind), VecDeque::from([answer]))),
                }
            }
            self
        }

        /// From now on, answer this seat's requests of this kind with `answer` only.
        pub fn replace(&self, seat: Seat, kind: Kind, answer: Result<Value, Failure>) {
            let mut answers = self.answers.lock().unwrap();
            answers.retain(|(key, _)| *key != (seat, kind));
            answers.push(((seat, kind), VecDeque::from([answer])));
        }

        pub fn count(&self, kind: Kind) -> usize {
            self.asked.lock().unwrap().iter().filter(|(_, _, ask)| ask.kind == kind).count()
        }

        pub fn requests(&self, kind: Kind) -> Vec<(Seat, Tier, Ask)> {
            self.asked.lock().unwrap().iter().filter(|(_, _, ask)| ask.kind == kind).cloned().collect()
        }
    }

    impl Models for Scripted {
        fn ask(&self, seat: Seat, tier: Tier, ask: Ask) -> BoxFuture<'_, Result<Reply, Failure>> {
            Box::pin(async move {
                self.asked.lock().unwrap().push((seat, tier, ask.clone()));
                let scripted = self.scripts.iter().find(|(key, _)| *key == (seat, ask.kind)).map(|(_, f)| f(&ask));
                let answer = match scripted {
                    Some(answer) => answer,
                    None => {
                        let mut answers = self.answers.lock().unwrap();
                        match answers.iter_mut().find(|(key, _)| *key == (seat, ask.kind)) {
                            Some((_, queue)) if queue.len() > 1 => queue.pop_front().unwrap(),
                            Some((_, queue)) => queue.front().cloned().unwrap(),
                            None => Err(Failure::new("not_configured", format!("no scripted answer for seat {seat} {}", ask.kind.as_str()))),
                        }
                    }
                };
                let model = format!("model-{seat}-{}", if tier == Tier::Fast { "fast" } else { "strong" });
                match answer {
                    Ok(json) => Ok(Reply {
                        json,
                        usage: Usage { input_tokens: 1000, cached_tokens: 0, cache_write_tokens: 0, output_tokens: 100 },
                        usage_estimated: false,
                        model,
                        served_by_fallback: false,
                    }),
                    Err(mut failure) => {
                        failure.model = model;
                        Err(failure)
                    }
                }
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Scripted;
    use super::*;
    use collab_core::review::Answer;
    use serde_json::json;

    fn ask(kind: Kind) -> Ask {
        Ask {
            kind,
            system: "s".into(),
            blocks: vec![Block::plain("b")],
            schema_name: "x",
            schema: json!({}),
            max_output_tokens: 100,
            effort: Effort::Low,
            timeout: Duration::from_secs(5),
        }
    }

    #[tokio::test]
    async fn a_call_is_recorded_whether_it_works_or_not() {
        let models = Scripted::new().answer(1, Kind::Answer, json!({ "answer": "可以", "caveats": [] })).fail(2, Kind::Answer, "timeout").answer(
            1,
            Kind::Quick,
            json!({ "answer": 3 }),
        );
        let (record, answer) = call::<Answer>(&models, 1, Tier::Strong, ask(Kind::Answer)).await;
        assert_eq!(answer.unwrap().answer, "可以");
        assert!(record.ok && record.error.is_none());
        assert_eq!((record.model.as_str(), record.usage.input_tokens), ("model-1-strong", 1000));

        let (record, answer) = call::<Answer>(&models, 2, Tier::Fast, ask(Kind::Answer)).await;
        let failure = answer.unwrap_err();
        assert_eq!((failure.code.as_str(), failure.reason()), ("timeout", "连接超时"));
        assert_eq!((record.ok, record.error.as_deref(), record.model.as_str()), (false, Some("timeout"), "model-2-fast"));

        // An answer of the wrong shape counts as a failed call that still cost something.
        let (record, answer) = call::<Answer>(&models, 1, Tier::Fast, ask(Kind::Quick)).await;
        assert_eq!(answer.unwrap_err().code, "invalid_output");
        assert_eq!((record.ok, record.error.as_deref()), (false, Some("invalid_output")));
        assert_eq!(record.usage.output_tokens, 100);
        assert_eq!(reason_for("something_new"), "调用失败");
    }

    #[tokio::test]
    async fn join_all_keeps_the_order_and_runs_side_by_side() {
        let started = Instant::now();
        let futures: Vec<BoxFuture<'_, u32>> = vec![
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(60)).await;
                1
            }),
            Box::pin(async { 2 }),
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(60)).await;
                3
            }),
        ];
        assert_eq!(join_all(futures).await, vec![1, 2, 3]);
        assert!(started.elapsed() < Duration::from_millis(110), "the two waits overlapped");
        assert!(join_all(Vec::<BoxFuture<'_, u32>>::new()).await.is_empty());
    }
}
