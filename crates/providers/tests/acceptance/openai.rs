use super::*;
use Downgrade as D;

const MODEL: &str = "gpt-6.2-sol";
const SAMPLE: &str = r#"data: {"id":"chatcmpl-123","object":"chat.completion.chunk","created":1694268190,"model":"gpt-6.3-astra","choices":[{"index":0,"delta":{"role":"assistant","content":""},"logprobs":null,"finish_reason":null}],"obfuscation":"r4N7vQ2m"}

data: {"id":"chatcmpl-123","object":"chat.completion.chunk","created":1694268190,"model":"gpt-6.3-astra","choices":[{"index":0,"delta":{"content":"Hello"},"logprobs":null,"finish_reason":null}]}

: this is a comment

data: {"id":"chatcmpl-123","object":"chat.completion.chunk","created":1694268190,"model":"gpt-6.3-astra","choices":[{"index":0,"delta":{},"logprobs":null,"finish_reason":"stop"}]}

data: {"id":"chatcmpl-123","object":"chat.completion.chunk","created":1694268190,"model":"gpt-6.3-astra","choices":[],"usage":{"prompt_tokens":1000,"completion_tokens":200,"total_tokens":1200,"prompt_tokens_details":{"cached_tokens":400,"cache_write_tokens":100},"completion_tokens_details":{"reasoning_tokens":150}}}

data: [DONE]

"#;

fn finish(text: &str, reason: &str) -> Reply {
    sse(&[json!({"choices":[{"delta":{"content":text},"finish_reason":reason}],"usage":{"prompt_tokens":10,"completion_tokens":3}})])
}

pub fn good() -> Reply {
    finish(VALID, "stop")
}

fn native() -> Value {
    json!({"type":"json_schema","json_schema":{"name":"output_1-x","strict":true,"schema":schema_value()}})
}

#[tokio::test(start_paused = true)]
async fn compatible_and_official_requests() {
    let (provider, script) = client(OpenAiCompatible, DEEPSEEK, vec![good()]);
    let reply = provider.chat(&structured("deepseek-flash")).await.unwrap();
    assert_eq!(reply.attempts, 1);
    let sent = &script.requests()[0];
    assert_eq!(sent.headers, headers(OpenAiCompatible, false));
    assert_eq!(
        sent.body,
        json!({
            "model":"deepseek-flash","stream":true,"stream_options":{"include_usage":true},
            "messages":[{"role":"system","content":"check"},{"role":"user","content":"first\n\nsecond"}],
            "max_tokens":28000,"reasoning_effort":"high","response_format":native()
        })
    );
    let (provider, script) = client(OpenAiCompatible, OPENAI, vec![good()]);
    let reply = provider.chat(&structured(MODEL)).await.unwrap();
    assert_eq!(reply.attempts, 1);
    let sent = &script.requests()[0];
    assert_eq!(sent.headers, headers(OpenAiCompatible, false));
    assert_eq!(
        sent.body,
        json!({
            "model":MODEL,"stream":true,"stream_options":{"include_usage":true},
            "messages":[{"role":"developer","content":"check"},{"role":"user","content":[
                {"type":"text","text":"first","prompt_cache_breakpoint":{"mode":"explicit"}},
                {"type":"text","text":"second"}
            ]}],
            "max_completion_tokens":28000,"reasoning_effort":"high","response_format":native(),
            "store":false,"prompt_cache_options":{"mode":"explicit"}
        })
    );
}

#[tokio::test(start_paused = true)]
async fn explicit_cache_version_threshold_and_breakpoints() {
    for (model, explicit) in [
        ("gpt-5.5", false),
        ("gpt-5.6-luna", true),
        ("gpt-6-luna", true),
        ("gpt-6.3-astra", true),
        ("gpt-5.4-mini", false),
        ("gpt-4.1", false),
        ("gpt-5.10", true),
        ("other", false),
    ] {
        let (provider, script) = client(OpenAiCompatible, OPENAI, vec![good()]);
        let req = ChatRequest { blocks: vec![block("x", true); 5], system: String::new(), effort: Effort::Low, ..request(model) };
        assert_eq!(provider.chat(&req).await.unwrap().attempts, 1);
        let body = &script.requests()[0].body;
        assert_eq!(body["max_completion_tokens"], 8000);
        assert_eq!(body["reasoning_effort"], "low");
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
        let content = &body["messages"][0]["content"];
        if explicit {
            assert_eq!(body["prompt_cache_options"], json!({"mode":"explicit"}));
            assert_eq!(content.as_array().unwrap().len(), 5);
            assert!(content[0].get("prompt_cache_breakpoint").is_none());
            for part in &content.as_array().unwrap()[1..] {
                assert_eq!(part["prompt_cache_breakpoint"], json!({"mode":"explicit"}));
            }
        } else {
            assert!(body.get("prompt_cache_options").is_none());
            assert_eq!(content, "x\n\nx\n\nx\n\nx\n\nx");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn usage_in_separate_or_final_chunk_and_compatible_cache_hits() {
    let inline = |counts: Value| {
        sse(&[
            json!({"choices":[{"delta":{"reasoning_content":"hidden"}}],"usage":{"prompt_tokens":3}}),
            json!({"model":"gpt-6.3-astra","id":"chatcmpl-123","choices":[{"delta":{"content":"Hello"},"finish_reason":"stop"}],"usage":counts}),
        ])
    };
    let details = json!({"prompt_tokens":1000,"completion_tokens":200,"prompt_tokens_details":{"cached_tokens":400,"cache_write_tokens":100}});
    for (reply, expected, id) in [
        (raw(200, SAMPLE).tail(Tail::Pending), usage(500, 400, 100, 200), "chatcmpl-123"),
        (inline(details), usage(500, 400, 100, 200), "chatcmpl-123"),
        (
            inline(json!({"prompt_tokens":1000,"completion_tokens":200,"prompt_cache_hit_tokens":300})).header("x-request-id", "req"),
            usage(700, 300, 0, 200),
            "req",
        ),
    ] {
        let (provider, _) = client(OpenAiCompatible, DEEPSEEK, vec![reply]);
        assert_eq!(
            provider.chat(&request(MODEL)).await.unwrap(),
            ChatResponse {
                text: "Hello".into(),
                json: None,
                usage: expected,
                usage_estimated: false,
                model: "gpt-6.3-astra".into(),
                request_id: Some(id.into()),
                attempts: 1,
                downgrades: vec![],
                served_by_fallback: false,
            }
        );
    }
}

#[tokio::test(start_paused = true)]
async fn only_successful_missing_usage_is_estimated() {
    let missing = sse(&[json!({"choices":[{"delta":{"content":"Hello"},"finish_reason":"stop"}]})]);
    let (provider, _) = client(OpenAiCompatible, DEEPSEEK, vec![missing.clone()]);
    let reply = provider.chat(&request("m")).await.unwrap();
    assert!(reply.usage_estimated);
    assert_eq!(reply.usage, usage(6, 0, 0, 2));
    let (provider, _) = client(OpenAiCompatible, DEEPSEEK, vec![missing, good()]);
    let reply = provider.chat(&structured("m")).await.unwrap();
    assert!(!reply.usage_estimated);
    assert_eq!(reply.usage, usage(10, 0, 0, 3));
    assert_eq!(reply.attempts, 2);
}

#[tokio::test(start_paused = true)]
async fn refusal_truncation_and_resource_errors_precede_parsing() {
    let refusal = sse(&[json!({"choices":[{"delta":{"refusal":"can"}}]}), json!({"choices":[{"delta":{"refusal":"not"},"finish_reason":"length"}]})]);
    let err = failure(OpenAiCompatible, OPENAI, &structured(MODEL), refusal, 1).await;
    assert_eq!(err.error, Refused { category: None, message: "cannot".into() });
    for reason in ["content_filter", "sensitive"] {
        let err = failure(OpenAiCompatible, DEEPSEEK, &structured(MODEL), finish("", reason), 1).await;
        assert_eq!(err.error, Refused { category: Some(reason.into()), message: String::new() });
        assert_eq!(err.usage, usage(10, 0, 0, 3));
    }
    for reason in ["insufficient_system_resource", "network_error", "aborted", "error"] {
        let err = failure(OpenAiCompatible, DEEPSEEK, &structured(MODEL), finish("", reason), 3).await;
        assert_eq!(err.error, Overloaded(reason.into()));
        assert_eq!(err.usage, usage(30, 0, 0, 9));
    }
    let err = failure(OpenAiCompatible, DEEPSEEK, &request(MODEL), finish("", "model_context_window_exceeded"), 1).await;
    assert_eq!(err.error, Truncated);
    let proxy = sse(&[json!({"error":{"code":502,"message":"upstream"},"choices":[{"finish_reason":"error"}]})]);
    let err = failure(OpenAiCompatible, DEEPSEEK, &request(MODEL), proxy, 3).await;
    assert_eq!(err.error, Server { status: 502, message: "upstream".into() });
    let (provider, script) = client(OpenAiCompatible, OPENAI, vec![finish("half", "length"), good()]);
    assert_eq!(provider.chat(&structured(MODEL)).await.unwrap().attempts, 2);
    assert_eq!(script.count(), 2);
    assert_eq!(script.requests()[1].body["max_completion_tokens"], 56000);
}

#[tokio::test(start_paused = true)]
async fn response_format_hint_and_fenced_json() {
    let rejected = http(400, json!({"message":"not supported","type":"invalid_request_error","param":"response_format","code":null}));
    let fenced = format!("\n```json\n{VALID}\n```\n");
    let (provider, script) = client(OpenAiCompatible, DEEPSEEK, vec![rejected, finish(&fenced, "stop")]);
    let reply = provider.chat(&structured("m")).await.unwrap();
    assert_eq!(reply.text, fenced);
    assert_eq!(reply.json, Some(json!({"verdict":"on_track"})));
    assert_eq!(reply.downgrades, [D::JsonObject]);
    assert_eq!(reply.attempts, 2);
    let sent = script.requests();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].body["response_format"], json!({"type":"json_object"}));
    assert_eq!(sent[1].body["messages"][0], json!({"role":"system","content":prompt()}));
}

#[tokio::test(start_paused = true)]
async fn exhaustive_bad_request_negotiation_cools_down_without_learning() {
    let round = || {
        let mut steps = vec![bad("bad request")];
        steps.extend(vec![bad("different"); 9]);
        steps
    };
    let mut steps = round();
    steps.push(bad("again"));
    steps.extend(round());
    steps.push(good());
    let (provider, script) = client(OpenAiCompatible, OPENAI, steps);
    let start = Instant::now();
    let req = structured(MODEL);
    for (attempts, message) in [(10, "bad request"), (1, "again"), (10, "bad request")] {
        let before = script.count();
        let err = provider.chat(&req).await.unwrap_err();
        assert_eq!(err.error, BadRequest(message.into()));
        assert_eq!(err.attempts, attempts);
        assert_eq!(script.count() - before, attempts as usize);
        if attempts == 1 {
            tokio::time::advance(seconds(601)).await;
        }
    }
    let answer = provider.chat(&req).await.unwrap();
    assert_eq!(answer.attempts, 1);
    assert_eq!(start.elapsed(), seconds(601));
    assert!(answer.downgrades.is_empty());
    let sent = script.requests();
    assert_eq!(sent.len(), 22);
    let mut expected = sent[0].body.clone();
    assert_eq!(expected["response_format"], native());
    assert_eq!(sent[10].body, expected);
    assert_eq!(sent[21].body, expected);
    for i in 1..=9 {
        match i {
            1 => {
                expected["response_format"] = json!({"type":"json_object"});
                expected["messages"][0]["content"] = json!(prompt());
            }
            2 => {
                expected.as_object_mut().unwrap().remove("response_format");
            }
            3 => {
                expected.as_object_mut().unwrap().remove("reasoning_effort");
            }
            4 => {
                expected.as_object_mut().unwrap().remove("max_completion_tokens");
                expected["max_tokens"] = json!(28000);
            }
            5 => {
                expected.as_object_mut().unwrap().remove("max_tokens");
            }
            6 => {
                expected.as_object_mut().unwrap().remove("stream_options");
            }
            7 => {
                expected["messages"][0]["role"] = json!("system");
            }
            8 => {
                expected.as_object_mut().unwrap().remove("prompt_cache_options");
                expected["messages"][1]["content"] = json!("first\n\nsecond");
            }
            _ => {
                expected.as_object_mut().unwrap().remove("store");
            }
        }
        assert_eq!(sent[i].body, expected);
        assert_eq!(sent[i + 11].body, expected);
    }
}

#[tokio::test(start_paused = true)]
async fn invalid_output_goes_straight_to_prompt_only_without_exposing_answer() {
    for answer in ["private invalid output", "{}"] {
        let (provider, script) = client(OpenAiCompatible, DEEPSEEK, vec![finish(answer, "stop"), finish(&format!("here {VALID} done"), "stop")]);
        let reply = provider.chat(&structured("m")).await.unwrap();
        assert_eq!(reply.attempts, 2);
        assert_eq!(script.count(), 2);
        assert_eq!(reply.usage, usage(20, 0, 0, 6));
        assert_eq!(reply.downgrades, [D::PromptOnly]);
        assert_eq!(reply.json, Some(json!({"verdict":"on_track"})));
        let body = &script.requests()[1].body;
        assert!(body.get("response_format").is_none());
        assert_eq!(body["messages"][0]["content"], prompt());
    }
    for last in ["   ", r#"{"verdict":"ok","private":true}"#, "private prose"] {
        let (provider, script) = client(OpenAiCompatible, DEEPSEEK, vec![finish("secret prose", "stop"), finish(last, "stop")]);
        let err = provider.chat(&structured("m")).await.unwrap_err();
        assert_eq!(err.attempts, 2);
        assert_eq!(script.count(), 2);
        assert_eq!(err.usage, usage(20, 0, 0, 6));
        assert!(matches!(err.error, InvalidOutput(_)));
        assert!(!err.to_string().contains("private"));
        assert!(!err.to_string().contains("secret"));
    }
}

#[tokio::test(start_paused = true)]
async fn token_parameter_hints_beat_other_candidates_and_persist() {
    let second = http(422, json!({"param":"MAX_COMPLETION_TOKENS"}));
    let (provider, script) = client(OpenAiCompatible, DEEPSEEK, vec![bad("max_tokens"), second, good(), finish("", "length")]);
    let req = structured("m");
    let reply = provider.chat(&req).await.unwrap();
    assert_eq!(reply.attempts, 3);
    assert_eq!(reply.downgrades, [D::TokenParam, D::TokenLimit]);
    let err = provider.chat(&req).await.unwrap_err();
    assert_eq!(err.attempts, 1);
    assert_eq!(err.error, Truncated);
    let sent = script.requests();
    assert_eq!(sent.len(), 4);
    for (i, request) in sent.iter().enumerate() {
        assert_eq!(request.body.get("max_tokens").cloned(), (i == 0).then(|| json!(28000)));
        assert_eq!(request.body.get("max_completion_tokens").cloned(), (i == 1).then(|| json!(28000)));
        assert_eq!(request.body["response_format"], native());
    }
}

#[tokio::test(start_paused = true)]
async fn billing_filter_auth_and_overload_codes() {
    for error in [
        json!({"code":"insufficient_quota"}),
        json!({"code":"1113"}),
        json!({"type":"exceeded_current_quota_error"}),
        json!({"details":{"error_code":"enforced_spend_limit_reached"}}),
        json!({"code":"api_key_spend_limit_exceeded"}),
    ] {
        let err = failure(OpenAiCompatible, DEEPSEEK, &request("m"), http(429, error), 1).await;
        assert_eq!(err.error, Billing(String::new()));
    }
    for (reply, expected, count) in [
        (http(429, json!({"type":"engine_overloaded_error"})), Overloaded(String::new()), 3),
        (http(429, json!({"code":1305})), Overloaded(String::new()), 3),
        (http(400, json!({"code":"context_length_exceeded"})), BadRequest(String::new()), 1),
        (http(400, json!({"code":1261})), BadRequest(String::new()), 1),
        (http(400, json!({"type":"content_filter"})), Refused { category: Some("content_filter".into()), message: String::new() }, 1),
        (http(400, json!({"code":"DataInspectionFailed"})), Refused { category: Some("content_filter".into()), message: String::new() }, 1),
        (bad("Incorrect API key provided"), Auth("Incorrect API key provided".into()), 1),
        (http(402, json!({"code":402})), Billing(String::new()), 1),
        (sse(&[json!({"error":{"code":422}})]), BadRequest(String::new()), 1),
        (sse(&[json!({"error":{"type":"slow_down"}})]), RateLimited { retry_after: None, message: String::new() }, 3),
    ] {
        assert_eq!(failure(OpenAiCompatible, DEEPSEEK, &request("m"), reply, count).await.error, expected);
    }
}

#[tokio::test(start_paused = true)]
async fn retry_after_seconds_and_retry_budget() {
    let limited = || http(429, json!({"code":"rate_limit_exceeded","message":"wait"}));
    for (header, delay) in [("2", seconds(2)), ("0.25", Duration::from_millis(250)), ("NaN", seconds(1)), ("invalid", seconds(1))] {
        let (provider, script) = client(OpenAiCompatible, DEEPSEEK, vec![limited().header("retry-after", header), good()]);
        let start = Instant::now();
        assert_eq!(provider.chat(&request("m")).await.unwrap().attempts, 2);
        assert_eq!(script.count(), 2);
        assert_eq!(start.elapsed(), delay);
    }
    let start = Instant::now();
    let err = failure(OpenAiCompatible, DEEPSEEK, &request("m"), limited().header("retry-after", "120"), 1).await;
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert_eq!(err.error, RateLimited { retry_after: Some(seconds(120)), message: "wait".into() });
    let steps = vec![limited(), bad("effort"), raw(503, "busy"), raw(502, "down")];
    let (provider, script) = client(OpenAiCompatible, DEEPSEEK, steps);
    let err = provider.chat(&request("m")).await.unwrap_err();
    assert_eq!(err.error, Server { status: 502, message: "down".into() });
    assert_eq!(start.elapsed(), seconds(4));
    assert_eq!(err.attempts, 4);
    assert_eq!(script.count(), 4);
}
