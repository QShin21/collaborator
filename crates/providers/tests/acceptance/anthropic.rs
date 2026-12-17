use super::*;
use Downgrade as D;

const MODEL: &str = "claude-opus-5-5";

const SAMPLE: &str = r#"event: message_start
data: {"type":"message_start","message":{"id":"msg_01AbC","type":"message","role":"assistant","model":"claude-opus-5-5","content":[],"stop_reason":null,"usage":{"input_tokens":1200,"cache_creation_input_tokens":300,"cache_read_input_tokens":4000,"output_tokens":1}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"EqQB…"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: ping
data: {"type":"ping"}

event: content_block_start
data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"{\"verdict\":"}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"\"on_track\"}"}}

event: content_block_stop
data: {"type":"content_block_stop","index":1}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":350}}

event: message_stop
data: {"type":"message_stop"}

"#;

pub fn good() -> Reply {
    raw(200, SAMPLE)
}

#[tokio::test(start_paused = true)]
async fn full_request_and_fragmented_sample_stream() {
    let chinese = SAMPLE.replace("on_track", "方向正确");
    assert!(chinese.as_bytes().chunks(7).any(|part| std::str::from_utf8(part).is_err()));
    for (reply, verdict, id) in [
        (good().header("request-id", "req-header"), "on_track", "req-header"),
        (chunks(200, &chinese, 7), "方向正确", "msg_01AbC"),
        (raw(200, &SAMPLE.replace('\n', "\r\n")), "on_track", "msg_01AbC"),
    ] {
        let (provider, script) = client(Anthropic, CLAUDE, vec![reply]);
        let response = provider.chat(&structured(MODEL)).await.unwrap();
        let value = json!({"verdict":verdict});
        assert_eq!(
            response,
            ChatResponse {
                text: value.to_string(),
                json: Some(value),
                usage: usage(1200, 4000, 300, 350),
                usage_estimated: false,
                model: MODEL.into(),
                request_id: Some(id.into()),
                attempts: 1,
                downgrades: vec![],
                served_by_fallback: false,
            }
        );
        assert_eq!(script.count(), 1);
        let sent = &script.requests()[0];
        assert_eq!(sent.headers, headers(Anthropic, true));
        assert_eq!(
            sent.body,
            json!({
                "model":MODEL,"max_tokens":28000,"stream":true,"system":[{"type":"text","text":"check"}],
                "messages":[{"role":"user","content":[
                    {"type":"text","text":"first","cache_control":{"type":"ephemeral"}},
                    {"type":"text","text":"second"}
                ]}],
                "output_config":{"effort":"high","format":{"type":"json_schema","schema":schema_value()}},
                "fallbacks":"default"
            })
        );
    }
}

#[tokio::test(start_paused = true)]
async fn model_families_host_and_cache_limit() {
    for (host, model, adaptive, legacy, beta) in [
        (CLAUDE, "claude-opus-4-8", true, false, false),
        (CLAUDE, "claude-sonnet-4-6-001", true, false, false),
        (CLAUDE, "claude-haiku-5-5", false, false, false),
        (CLAUDE, "claude-haiku-4-5-20251001", false, true, false),
        (CLAUDE, "claude-opus-4-2025", false, true, false),
        ("https://api.anthropic.com.other", MODEL, false, false, false),
        (CLAUDE, "claude-fable-5-2", false, false, true),
    ] {
        let (provider, script) = client(Anthropic, host, vec![good()]);
        let mut req = request(model);
        req.system.clear();
        req.blocks = (0..5).map(|_| block("a", true)).collect();
        req.max_output_tokens = 60000;
        let response = provider.chat(&req).await.unwrap();
        assert_eq!(response.attempts, 1);
        let sent = &script.requests()[0];
        assert_eq!(sent.headers, headers(Anthropic, beta));
        let body = &sent.body;
        assert_eq!(body.get("system"), None);
        assert_eq!(body.get("thinking").cloned(), adaptive.then(|| json!({"type":"adaptive"})));
        assert_eq!(body.get("output_config").cloned(), (!legacy).then(|| json!({"effort":"high"})));
        assert_eq!(body.get("fallbacks").cloned(), beta.then(|| json!("default")));
        assert_eq!(body["max_tokens"], if legacy { 60000 } else { 64000 });
        let blocks = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 5);
        for (i, b) in blocks.iter().enumerate() {
            assert_eq!(b.get("cache_control").cloned(), (i > 0).then(|| json!({"type":"ephemeral"})));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn instructions_long_enough_to_be_stored_are_marked() {
    for (chars, marked_blocks, expected) in [(500, 0, false), (501, 0, true), (501, 3, true), (501, 4, false)] {
        let (provider, script) = client(Anthropic, CLAUDE, vec![good()]);
        let mut req = request(MODEL);
        req.system = "查".repeat(chars);
        req.blocks = (0..5).map(|i| block("a", i < marked_blocks)).collect();
        provider.chat(&req).await.unwrap();
        let body = &script.requests()[0].body;
        assert_eq!(body["system"][0].get("cache_control").cloned(), expected.then(|| json!({"type":"ephemeral"})), "{chars} {marked_blocks}");
    }
    let (provider, script) = client(Anthropic, CLAUDE, vec![bad("cache_control is not supported"), good()]);
    let mut req = request(MODEL);
    req.system = "查".repeat(501);
    let answer = provider.chat(&req).await.unwrap();
    assert_eq!(answer.downgrades, [D::CacheHints]);
    assert!(!script.requests()[1].body.to_string().contains("cache_control"));
}

fn stop(reason: &str) -> Reply {
    sse(&[json!({"type":"message_delta","delta":{"stop_reason":reason},"usage":{"input_tokens":20,"output_tokens":30}})])
}

#[tokio::test(start_paused = true)]
async fn refusal_details_at_either_location_and_missing_details() {
    for location in ["delta", "top", "absent"] {
        let mut event = json!({"type":"message_delta","delta":{"stop_reason":"refusal"},"usage":{"output_tokens":5}});
        let details = json!({"category":"cyber","explanation":"declined"});
        match location {
            "delta" => event["delta"]["stop_details"] = details,
            "top" => event["stop_details"] = details,
            _ => {}
        }
        let err = failure(Anthropic, CLAUDE, &structured(MODEL), sse(&[event]), 1).await;
        assert_eq!(err.usage, usage(0, 0, 0, 5));
        assert_eq!(
            err.error,
            if location == "absent" {
                Refused { category: None, message: String::new() }
            } else {
                Refused { category: Some("cyber".into()), message: "declined".into() }
            }
        );
    }
}

#[tokio::test(start_paused = true)]
async fn truncation_is_billed_and_only_retried_once() {
    let (provider, script) = client(Anthropic, CLAUDE, vec![stop("max_tokens"), good()]);
    let answer = provider.chat(&structured(MODEL)).await.unwrap();
    assert_eq!(answer.attempts, 2);
    assert_eq!(answer.usage, usage(1220, 4000, 300, 380));
    let sent = script.requests();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].body["max_tokens"], 28000);
    assert_eq!(sent[1].body["max_tokens"], 56000);
    let err = failure(Anthropic, CLAUDE, &structured(MODEL), stop("max_tokens"), 2).await;
    assert_eq!(err.error, Truncated);
    assert_eq!(err.usage, usage(40, 0, 0, 60));
    assert_eq!(failure(Anthropic, CLAUDE, &request(MODEL), stop("model_context_window_exceeded"), 1).await.error, Truncated);
    let capped = ChatRequest { max_output_tokens: u32::MAX, ..request(MODEL) };
    assert_eq!(failure(Anthropic, CLAUDE, &capped, stop("max_tokens"), 1).await.error, Truncated);
}

#[tokio::test(start_paused = true)]
async fn fallback_keeps_text_and_uses_top_level_counts_only() {
    let iterations = json!([{"type":"message","output_tokens":600},{"type":"fallback_message","input_tokens":999}]);
    let start = json!({"type":"message_start","message":{"model":"initial","usage":{"input_tokens":11,"output_tokens":1}}});
    let text = |s: &str| json!({"type":"content_block_delta","delta":{"type":"text_delta","text":s}});
    let fallback = json!({"type":"content_block_start","content_block":{"type":"fallback","to":{"model":"claude-opus-4-8"}}});
    let delta = json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":25,"cache_creation_input_tokens":3,"cache_read_input_tokens":2,"iterations":iterations}});
    let (provider, _) = client(Anthropic, CLAUDE, vec![sse(&[start.clone(), text("before"), fallback, text("after"), delta])]);
    let answer = provider.chat(&request(MODEL)).await.unwrap();
    assert!(answer.served_by_fallback);
    assert_eq!(answer.model, "claude-opus-4-8");
    assert_eq!(answer.text, "beforeafter");
    assert_eq!(answer.usage, usage(11, 2, 3, 25));
    for (items, expected) in [(iterations, true), (json!({"bad":"shape"}), false), (json!([null, 5]), false)] {
        let mut first = start.clone();
        first["message"]["usage"]["iterations"] = items;
        let (provider, _) = client(Anthropic, CLAUDE, vec![sse(&[first, text("one"), json!({"type":"message_stop"})])]);
        let answer = provider.chat(&request(MODEL)).await.unwrap();
        assert_eq!(answer.served_by_fallback, expected);
        assert_eq!(answer.model, "initial");
        assert_eq!(answer.usage, usage(11, 0, 0, 1));
    }
}

#[tokio::test(start_paused = true)]
async fn interruptions_and_stream_errors_retry_from_scratch() {
    let partial = sse(&[json!({"type":"message_start","message":{"usage":{"output_tokens":3}}})]);
    let busy = sse(&[json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}})]);
    for (reply, out) in [(busy, 350), (partial.clone(), 353), (partial.tail(Tail::Fail(TransportError::Io("reset".into()))), 353)] {
        let (provider, script) = client(Anthropic, CLAUDE, vec![reply, good()]);
        let start = Instant::now();
        let answer = provider.chat(&request(MODEL)).await.unwrap();
        assert_eq!(answer.attempts, 2);
        assert_eq!(script.count(), 2);
        assert_eq!(answer.usage, usage(1200, 4000, 300, out));
        assert_eq!(start.elapsed(), seconds(1));
    }
    let err = failure(Anthropic, CLAUDE, &request(MODEL), sse(&[json!({"type":"error","error":{"type":"invalid_request_error","message":"bad"}})]), 1).await;
    assert_eq!(err.error, BadRequest("bad".into()));
}

#[tokio::test(start_paused = true)]
async fn beta_downgrade_persists_per_model() {
    let (provider, script) = client(Anthropic, CLAUDE, vec![bad("unsupported anthropic-beta"), good(), good(), good()]);
    for attempts in [2, 1] {
        let answer = provider.chat(&structured(MODEL)).await.unwrap();
        assert_eq!(answer.attempts, attempts);
        assert_eq!(answer.downgrades, [D::Fallbacks]);
    }
    let other = provider.chat(&request("claude-fable-5-1")).await.unwrap();
    assert!(other.downgrades.is_empty());
    let sent = script.requests();
    assert_eq!(sent.len(), 4);
    for (req, beta) in sent.iter().zip([true, false, false, true]) {
        assert_eq!(req.headers, headers(Anthropic, beta));
        assert_eq!(req.body.get("fallbacks").is_some(), beta);
    }
}

#[tokio::test(start_paused = true)]
async fn only_active_options_can_be_disabled() {
    let mut steps = vec![bad("unsupported"); 4];
    steps.push(good());
    let (provider, script) = client(Anthropic, CLAUDE, steps);
    let answer = provider.chat(&structured("claude-opus-4-8")).await.unwrap();
    assert_eq!(answer.downgrades, [D::Thinking, D::Effort, D::PromptOnly, D::CacheHints]);
    assert_eq!(answer.attempts, 5);
    let sent = script.requests();
    assert!(sent[1].body.get("thinking").is_none());
    assert!(sent[2].body["output_config"].get("effort").is_none());
    assert!(sent[3].body.get("output_config").is_none());
    assert_eq!(sent[3].body["system"][0]["text"], prompt());
    assert!(sent[4].body["messages"][0]["content"][0].get("cache_control").is_none());
}
