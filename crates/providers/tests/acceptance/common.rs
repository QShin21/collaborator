use super::*;

#[tokio::test(start_paused = true)]
async fn roots_and_model_paths() {
    for (kind, base, model, expected, reply) in [
        (Anthropic, CLAUDE, "claude-opus-5-5", "https://api.anthropic.com/v1/messages", anthropic::good()),
        (
            Gemini,
            GOOGLE,
            "gemini-4-hydrogen",
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-4-hydrogen:streamGenerateContent?alt=sse",
            gemini::good(),
        ),
        (
            Gemini,
            " https://x.example/prefix/v1/ ",
            "models/gemini-4-carbon",
            "https://x.example/prefix/v1beta/models/gemini-4-carbon:streamGenerateContent?alt=sse",
            gemini::good(),
        ),
        (OpenAiCompatible, DEEPSEEK, "deepseek-flash", "https://api.deepseek.com/chat/completions", openai::good()),
        (OpenAiCompatible, "https://x.example/api/v1/chat/completions", "m", "https://x.example/api/v1/chat/completions", openai::good()),
    ] {
        let (provider, script) = client(kind, base, vec![reply]);
        let result = provider.chat(&request(model)).await.unwrap();
        assert_eq!(result.attempts, 1);
        let sent = script.requests();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].method, "POST");
        assert_eq!(sent[0].url, expected);
        assert!(!sent[0].url.contains(KEY));
    }
}

#[test]
fn connection_validation_and_debug() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Provider>();
    let script = Script::new(vec![]);
    for base in
        ["http://example.com/v1", "http://192.168.1.5:8000/v1", "ftp://x", "", "not a url", "http://localhost.other.net", "https://x/?a=1", "https://x/#f"]
    {
        assert!(matches!(Provider::with_transport(connection(Gemini, base), script.clone()), Err(Config(_))));
    }
    for base in ["http://localhost:11434/v1", "http://127.0.0.1:8080", "http://127.43.2.3", "http://[::1]:8080/v1"] {
        assert_eq!(Provider::with_transport(connection(Gemini, base), script.clone()).unwrap().kind(), Gemini);
    }
    for proxy in ["not a url", "ftp://proxy", "http://", "socks4://localhost"] {
        let mut conn = connection(Anthropic, CLAUDE);
        conn.proxy = Some(proxy.into());
        assert!(matches!(Provider::with_transport(conn, script.clone()), Err(Config(_))));
    }
    for scheme in ["http", "https", "socks5", "socks5h"] {
        let mut conn = connection(Anthropic, CLAUDE);
        conn.proxy = Some(format!("{scheme}://user:{KEY}@proxy.example:1234"));
        assert!(!format!("{conn:?}").contains(KEY));
        assert!(format!("{conn:?}").contains("api_key: \"***\""));
        assert_eq!(Provider::with_transport(conn, script.clone()).unwrap().kind(), Anthropic);
    }
    assert_eq!(script.count(), 0);
}

#[tokio::test(start_paused = true)]
async fn invalid_requests_are_free() {
    let (provider, script) = client(Gemini, GOOGLE, vec![]);
    let base = structured("gemini-4-carbon");
    let mut invalid = vec![
        ChatRequest { blocks: vec![], ..base.clone() },
        ChatRequest { blocks: vec![block("", false)], ..base.clone() },
        ChatRequest { timeout: Duration::ZERO, ..base.clone() },
        ChatRequest { max_output_tokens: 0, ..base.clone() },
    ];
    for model in ["", "../x", "a/b", "a?b", "models/", "models/models/x"] {
        invalid.push(request(model));
    }
    for name in ["bad name", "", &"a".repeat(65), "bad#name"] {
        let mut r = base.clone();
        r.schema.as_mut().unwrap().name = name.into();
        invalid.push(r);
    }
    let mut r = base.clone();
    r.schema.as_mut().unwrap().schema["minimum"] = json!(1);
    invalid.push(r);
    for req in invalid {
        let err = provider.chat(&req).await.unwrap_err();
        assert!(matches!(err.error, Config(_)));
        assert_eq!(err.attempts, 0);
        assert_eq!(err.usage, Usage::default());
    }
    assert_eq!(script.count(), 0);
}

#[tokio::test(start_paused = true)]
async fn backoff_and_remaining_time() {
    for (reply, expected) in
        [(http(503, json!({"message":"busy"})), Overloaded("busy".into())), (Reply::Fail(TransportError::Connect("offline".into())), Network("offline".into()))]
    {
        let (provider, script) = client(OpenAiCompatible, DEEPSEEK, vec![reply; 3]);
        let start = Instant::now();
        let err = provider.chat(&request("x")).await.unwrap_err();
        assert_eq!(err, ChatFailure { error: expected, attempts: 3, usage: Usage::default() });
        assert_eq!(start.elapsed(), seconds(4));
        let requests = script.requests();
        assert_eq!(requests.len(), 3);
        for (sent, elapsed) in requests.iter().zip([0, 1, 4]) {
            assert_eq!(sent.at - start, seconds(elapsed));
            assert_eq!(sent.timeout, seconds(30 - elapsed));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn deadline_covers_headers_and_body_and_preserves_partial_counts() {
    let partial = sse(&[json!({"usage":{"prompt_tokens":7}})]).tail(Tail::Pending);
    for (reply, tokens) in [(Reply::Pending, 0), (partial, 7)] {
        let start = Instant::now();
        let err = failure(OpenAiCompatible, DEEPSEEK, &request("x"), reply, 1).await;
        assert_eq!(start.elapsed(), seconds(30));
        assert_eq!(err.error, Timeout);
        assert_eq!(err.usage, usage(tokens, 0, 0, 0));
    }
    assert_eq!(failure(OpenAiCompatible, DEEPSEEK, &request("x"), Reply::Fail(TransportError::Timeout), 1).await.error, Timeout);
}

#[tokio::test(start_paused = true)]
async fn no_wait_when_less_than_five_seconds_would_remain() {
    for timeout in [5, 6, 8] {
        let (provider, script) = client(OpenAiCompatible, DEEPSEEK, vec![raw(503, "busy"), openai::good()]);
        let start = Instant::now();
        let result = provider.chat(&ChatRequest { timeout: seconds(timeout), ..request("x") }).await;
        if timeout == 5 {
            assert_eq!(result.unwrap_err(), ChatFailure { error: Overloaded("busy".into()), attempts: 1, usage: Usage::default() });
            assert_eq!(start.elapsed(), Duration::ZERO);
            assert_eq!(script.count(), 1);
        } else {
            assert_eq!(result.unwrap().attempts, 2);
            assert_eq!(start.elapsed(), seconds(1));
            assert_eq!(script.count(), 2);
            assert_eq!(script.requests()[1].timeout, seconds(timeout - 1));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn wrong_service_and_http_statuses() {
    for (reply, expected, count) in [
        (raw(302, "redirect"), WrongService("redirect".into()), 1),
        (raw(200, "<html>oops"), WrongService("Expected an event stream".into()), 1),
        (http(200, json!({"message":"no credit","code":"insufficient_quota"})), Billing("no credit".into()), 1),
        (chunks(200, &"a".repeat(1024 * 1024 + 1), 4096), WrongService("SSE line exceeds 1 MiB".into()), 1),
        (http(404, json!({"message":"missing"})), NotFound("missing".into()), 1),
        (raw(404, "<html>"), WrongService("<html>".into()), 1),
        (raw(401, "key"), Auth("key".into()), 1),
        (raw(403, "area"), Forbidden("area".into()), 1),
        (raw(502, "<html>"), Server { status: 502, message: "<html>".into() }, 3),
        (raw(408, "wait"), Server { status: 408, message: "wait".into() }, 3),
        (raw(413, "large"), BadRequest("large".into()), 1),
    ] {
        assert_eq!(failure(OpenAiCompatible, DEEPSEEK, &request("x"), reply, count).await.error, expected);
    }
}

#[tokio::test(start_paused = true)]
async fn diagnostics_redact_before_truncating() {
    let message = format!("echo {KEY} {}", "界".repeat(2000));
    let err = failure(OpenAiCompatible, DEEPSEEK, &request("x"), http(401, json!({"message":message})), 1).await;
    assert_eq!(err.error, Auth(format!("echo *** {}…", "界".repeat(290))));
    assert!(!format!("{err:?}").contains(KEY));
    let err = failure(Anthropic, CLAUDE, &request("x"), sse(&[json!({"type":"error","error":{"type":"billing_error","message":KEY}})]), 1).await;
    assert_eq!(err.error, Billing("***".into()));
}

#[tokio::test(start_paused = true)]
async fn multiline_events_malformed_data_and_size_limits() {
    let stream =
        ": keepalive\r\ndata: malformed\r\n\r\nevent: update\ndata: {\"choices\":[\ndata: {\"delta\":{\"content\":\"world\"},\"finish_reason\":\"stop\"}]}\n\n";
    let (provider, _) = client(OpenAiCompatible, DEEPSEEK, vec![chunks(200, stream, 1)]);
    assert_eq!(provider.chat(&request("x")).await.unwrap().text, "world");
    let part = json!({"choices":[{"delta":{"content":"x".repeat(800_000)}}]});
    let err = failure(OpenAiCompatible, DEEPSEEK, &request("x"), sse(&[part.clone(), part.clone(), part]), 1).await;
    assert_eq!(err.error, WrongService("Response text exceeds 2 MiB".into()));
}

#[test]
fn stable_codes_and_display() {
    use Downgrade as D;
    for (option, name) in [
        (D::Fallbacks, "fallbacks"),
        (D::Thinking, "thinking"),
        (D::Effort, "effort"),
        (D::SchemaAlternate, "schema_alternate"),
        (D::JsonObject, "json_object"),
        (D::PromptOnly, "prompt_only"),
        (D::TokenParam, "token_param"),
        (D::TokenLimit, "token_limit"),
        (D::StreamUsage, "stream_usage"),
        (D::DeveloperRole, "developer_role"),
        (D::CacheHints, "cache_hints"),
        (D::Store, "store"),
    ] {
        assert_eq!(option.as_str(), name);
    }
    for (error, code, transient) in [
        (Config("x".into()), "config", false),
        (Auth("x".into()), "auth", false),
        (Forbidden("x".into()), "forbidden", false),
        (Billing("x".into()), "billing", false),
        (NotFound("x".into()), "not_found", false),
        (RateLimited { retry_after: None, message: "x".into() }, "rate_limited", true),
        (Overloaded("x".into()), "overloaded", true),
        (Server { status: 500, message: "x".into() }, "server", true),
        (BadRequest("x".into()), "bad_request", false),
        (Network("x".into()), "network", true),
        (Timeout, "timeout", true),
        (WrongService("x".into()), "wrong_service", false),
        (Refused { category: None, message: "x".into() }, "refused", false),
        (Truncated, "truncated", false),
        (InvalidOutput("x".into()), "invalid_output", false),
    ] {
        assert_eq!(error.code(), code);
        assert_eq!(error.is_transient(), transient);
        let failure = ChatFailure { error, attempts: 1, usage: Usage::default() };
        assert_eq!(failure.to_string(), failure.error.to_string());
        let _: &dyn std::error::Error = &failure;
    }
}

#[tokio::test(start_paused = true)]
async fn error_body_io_uses_the_same_retry_budget_and_diagnostics_hide_echoes() {
    let steps = vec![
        raw(502, "incomplete").tail(Tail::Fail(TransportError::Io("reset".into()))),
        http(401, json!({"message":format!("echo {KEY} check first second")})),
    ];
    let (provider, script) = client(OpenAiCompatible, DEEPSEEK, steps);
    let err = provider.chat(&request("m")).await.unwrap_err();
    assert_eq!(err.attempts, 2);
    assert_eq!(script.count(), 2);
    assert_eq!(script.requests()[1].timeout, seconds(29));
    assert_eq!(err.error, Auth("echo *** *** *** ***".into()));

    let partial = sse(&[
        json!({"choices":[{"delta":{"content":"private fragment"}}],"usage":{"completion_tokens":7}}),
        json!({"error":{"code":"insufficient_quota","message":"failed after private fragment"}}),
    ]);
    let err = failure(OpenAiCompatible, DEEPSEEK, &request("m"), partial, 1).await;
    assert_eq!(err.error, Billing("failed after ***".into()));
    assert_eq!(err.usage, usage(0, 0, 0, 7));
}

#[tokio::test(start_paused = true)]
async fn simultaneous_successes_merge_their_learned_options() {
    let steps = vec![raw(503, "busy"), bad("effort"), openai::good(), bad("stream_options"), openai::good(), openai::good()];
    let (provider, script) = client(OpenAiCompatible, DEEPSEEK, steps);
    let req = request("m");
    let first = provider.chat(&req);
    fn assert_send<T: Send>(_: &T) {}
    assert_send(&first);
    let (slow, fast) = tokio::join!(biased; first, provider.chat(&req));
    let (slow, fast) = (slow.unwrap(), fast.unwrap());
    assert_eq!(slow.attempts, 3);
    assert_eq!(slow.downgrades, [Downgrade::StreamUsage]);
    assert_eq!(fast.attempts, 2);
    assert_eq!(fast.downgrades, [Downgrade::Effort]);
    let next = provider.chat(&req).await.unwrap();
    assert_eq!(next.attempts, 1);
    assert_eq!(next.downgrades, [Downgrade::Effort, Downgrade::StreamUsage]);
    assert_eq!(script.count(), 6);
    let body = &script.requests()[5].body;
    assert!(body.get("reasoning_effort").is_none());
    assert!(body.get("stream_options").is_none());
}

#[tokio::test(start_paused = true)]
async fn dropping_a_call_cancels_retries_and_does_not_teach_the_client() {
    let (provider, script) = client(OpenAiCompatible, DEEPSEEK, vec![bad("effort"), raw(503, "busy"), openai::good()]);
    let req = request("m");
    assert!(tokio::time::timeout(Duration::from_millis(500), provider.chat(&req)).await.is_err());
    tokio::time::advance(seconds(60)).await;
    assert_eq!(script.count(), 2);
    let reply = provider.chat(&req).await.unwrap();
    assert_eq!(reply.attempts, 1);
    assert!(reply.downgrades.is_empty());
    assert_eq!(script.requests()[2].body["reasoning_effort"], "high");
}

#[tokio::test(start_paused = true)]
async fn malformed_fields_and_extreme_counts_do_not_overflow() {
    let partial = sse(&[json!({"choices":[{"finish_reason":"length"}],"usage":{"prompt_tokens":u64::MAX,"completion_tokens":u64::MAX}})]);
    let last = sse(&[
        json!({"choices":[false],"usage":12,"id":{},"model":null}),
        json!({"choices":[{"delta":{"content":"ok","refusal":false},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":2,"prompt_tokens_details":{"cached_tokens":10,"cache_write_tokens":9},"completion_tokens":1}}),
    ]);
    let (provider, _) = client(OpenAiCompatible, DEEPSEEK, vec![partial, last]);
    let result = provider.chat(&request("m")).await.unwrap();
    assert_eq!(result.attempts, 2);
    assert_eq!(result.text, "ok");
    assert_eq!(result.model, "m");
    assert_eq!(result.request_id, None);
    assert_eq!(result.usage, usage(u64::MAX, 10, 9, u64::MAX));
}
