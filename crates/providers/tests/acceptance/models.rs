use super::*;

fn info(id: &str, name: Option<&str>, context_tokens: Option<u64>, max_output_tokens: Option<u64>, deprecated: bool) -> ModelInfo {
    ModelInfo { id: id.into(), display_name: name.map(str::to_owned), context_tokens, max_output_tokens, deprecated }
}

fn page(json: Value) -> Reply {
    chunks(200, &json.to_string(), 7)
}

fn check_get(sent: &Sent, kind: ProviderKind, url: &str) {
    assert_eq!(sent.method, "GET");
    assert_eq!(sent.url, url);
    assert_eq!(sent.headers, headers(kind, false));
    assert_eq!(sent.timeout, seconds(30));
    assert_eq!(sent.body, Value::Null);
}

#[tokio::test(start_paused = true)]
async fn anthropic_pagination_keeps_service_order() {
    let first = page(json!({"data":[
        {"id":"z","display_name":"Last","lifecycle":"active","max_input_tokens":1000000,"max_tokens":128000},
        {"id":"retired","lifecycle":"retired"}
    ],"has_more":true,"last_id":"after/one"}));
    let second = page(json!({"data":[
        {"id":"a","lifecycle":"deprecated","max_input_tokens":0,"max_tokens":null},
        {"id":"z","display_name":"later"},{"id":"b","max_tokens":0},null
    ],"has_more":false}));
    let (provider, script) = client(Anthropic, CLAUDE, vec![first, second]);
    assert_eq!(
        provider.list_models(seconds(30)).await.unwrap(),
        [info("z", Some("Last"), Some(1000000), Some(128000), false), info("a", None, None, None, true), info("b", None, None, None, false),]
    );
    let sent = script.requests();
    assert_eq!(sent.len(), 2);
    check_get(&sent[0], Anthropic, "https://api.anthropic.com/v1/models?limit=1000");
    check_get(&sent[1], Anthropic, "https://api.anthropic.com/v1/models?limit=1000&after_id=after%2Fone");
}

#[tokio::test(start_paused = true)]
async fn gemini_filters_methods_and_escapes_page_tokens() {
    let first = page(json!({"models":[
        {"name":"models/gemini-z","displayName":"Z","inputTokenLimit":700,"outputTokenLimit":100,"supportedGenerationMethods":["x","generateContent"]},
        {"name":"models/other","supportedGenerationMethods":["countTokens"]},{"name":"models/nope"},
        {"name":"models/Gemini-IMAGE","supportedGenerationMethods":["generateContent"]}
    ],"nextPageToken":"a&b=+"}));
    let second = page(json!({"models":[
        {"name":"models/gemini-a","supportedGenerationMethods":["generateContent"]},
        {"name":"gemini-z","supportedGenerationMethods":["generateContent"]}
    ]}));
    let (provider, script) = client(Gemini, GOOGLE, vec![first, second]);
    assert_eq!(
        provider.list_models(seconds(30)).await.unwrap(),
        [info("gemini-a", None, None, None, false), info("gemini-z", Some("Z"), Some(700), Some(100), false)]
    );
    let sent = script.requests();
    assert_eq!(sent.len(), 2);
    check_get(&sent[0], Gemini, &format!("{GOOGLE}/models?pageSize=1000"));
    check_get(&sent[1], Gemini, &format!("{GOOGLE}/models?pageSize=1000&pageToken=a%26b%3D%2B"));
}

#[tokio::test(start_paused = true)]
async fn compatible_models_are_filtered_deduplicated_and_sorted() {
    let data = page(json!({"data":[
        {"id":"z","name":"Z","context_window":500,"max_output_tokens":120,"shutdown_date":"soon"},
        {"id":"text-embedding-3"},{"id":"TTS-latest"},{"id":"other-audio"},{"id":"z","name":"duplicate"},
        {"id":"a","display_name":"A","context_length":30,"shutdown_date":null},{"id":42},{}
    ]}));
    let (provider, script) = client(OpenAiCompatible, DEEPSEEK, vec![data]);
    assert_eq!(
        provider.list_models(seconds(30)).await.unwrap(),
        [info("a", Some("A"), Some(30), None, false), info("z", Some("Z"), Some(500), Some(120), true)]
    );
    assert_eq!(script.count(), 1);
    check_get(&script.requests()[0], OpenAiCompatible, "https://api.deepseek.com/models");
}

#[tokio::test(start_paused = true)]
async fn page_cap_and_no_retries_for_lists() {
    let repeated = page(json!({"data":[{"id":"m"}],"last_id":"m","has_more":true}));
    let (provider, script) = client(Anthropic, CLAUDE, vec![repeated; 10]);
    assert_eq!(provider.list_models(seconds(30)).await.unwrap(), [info("m", None, None, None, false)]);
    assert_eq!(script.count(), 10);
    for (reply, code) in [
        (page(json!({"models":[]})), "wrong_service"),
        (raw(401, "invalid"), "auth"),
        (raw(503, "busy"), "overloaded"),
        (bad("bad"), "bad_request"),
        (Reply::Pending, "timeout"),
    ] {
        let (provider, script) = client(OpenAiCompatible, OPENAI, vec![reply]);
        assert_eq!(provider.list_models(seconds(3)).await.unwrap_err().code(), code);
        assert_eq!(script.count(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn a_valid_model_list_at_the_limit_is_accepted_but_an_extra_byte_stops_the_read() {
    let limit = 16 * 1024 * 1024;
    let json = r#"{"data":[]}"#;
    let body = json.to_owned() + &" ".repeat(limit - json.len());
    let exact = raw(200, &body);
    let oversized = chunks(200, &(body + " "), limit).tail(Tail::Pending);
    let (provider, _) = client(OpenAiCompatible, OPENAI, vec![exact, oversized]);
    assert_eq!(provider.list_models(seconds(30)).await, Ok(vec![]));
    assert_eq!(provider.list_models(seconds(30)).await, Err(WrongService("Model list exceeds 16 MiB".into())));
}

#[tokio::test(start_paused = true)]
async fn rejections_use_the_first_nonempty_explanation_without_changing_the_error_code() {
    for (body, expected) in [
        (json!({"error":{"message":"nested"},"message":"outer"}), "nested"),
        (json!({"error":"plain","message":"outer"}), "plain"),
        (json!({"error":{"message":" "},"message":"outer","detail":"detail"}), "outer"),
        (json!({"error":42,"detail":"detail","msg":"short"}), "detail"),
        (json!({"detail":[{"msg":"first"},{"msg":"second"}],"msg":"short"}), "first"),
        (json!({"detail":[{},{"msg":"second"}],"msg":"short","error_msg":"last"}), "short"),
        (json!({"msg":"","error_msg":"last"}), "last"),
        (json!(null), ""),
    ] {
        let (provider, _) = client(OpenAiCompatible, OPENAI, vec![raw(403, &body.to_string())]);
        assert_eq!(provider.list_models(seconds(30)).await, Err(Forbidden(expected.into())));
    }
    let (provider, _) = client(OpenAiCompatible, OPENAI, vec![raw(429, r#"{"error":{"code":"insufficient_quota"},"detail":"credit"}"#)]);
    assert_eq!(provider.list_models(seconds(30)).await, Err(Billing("credit".into())));
}

#[tokio::test(start_paused = true)]
async fn partially_masked_keys_lose_both_ends_but_keep_quotes_and_punctuation() {
    let text = "echo 'tes***foo.' \"other•••xyz,\" `tesxxx!` abXXXxyz? tes...end; tes…x:)]} test-secret-xyz te***yz tes** other…";
    let (provider, _) = client(OpenAiCompatible, OPENAI, vec![raw(401, text)]);
    assert_eq!(provider.list_models(seconds(30)).await, Err(Auth("echo '***.' \"***,\" `***!` ***? ***; ***:)]} *** te***yz tes** other…".into())));
    let mut conn = connection(OpenAiCompatible, OPENAI);
    conn.api_key.clear();
    let provider = Provider::with_transport(conn, Script::new(vec![raw(401, text)])).unwrap();
    assert_eq!(provider.list_models(seconds(30)).await, Err(Auth(text.into())));
}

#[tokio::test(start_paused = true)]
async fn being_turned_away_for_the_network_is_not_a_matter_of_the_key() {
    for (kind, base, status, error) in [
        (Anthropic, CLAUDE, 403, json!({"type":"forbidden","message":"Request not allowed"})),
        (OpenAiCompatible, OPENAI, 403, json!({"code":"unsupported_country_region_territory","message":"area"})),
        (Gemini, GOOGLE, 400, json!({"code":400,"status":"FAILED_PRECONDITION","message":"User location is not supported for the API use."})),
    ] {
        let (provider, _) = client(kind, base, vec![raw(status, &json!({"error":error}).to_string())]);
        assert_eq!(provider.list_models(seconds(30)).await.unwrap_err().code(), "location", "{kind:?}");
    }
    let (provider, _) = client(Anthropic, CLAUDE, vec![raw(403, r#"{"error":{"type":"permission_error","message":"workspace"}}"#)]);
    assert_eq!(provider.list_models(seconds(30)).await.unwrap_err().code(), "forbidden");
}
