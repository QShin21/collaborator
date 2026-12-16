use super::*;
use Downgrade as D;

const MODEL: &str = "gemini-4-hydrogen";

fn finish(reason: &str) -> Reply {
    sse(&[json!({"candidates":[{"finishReason":reason,"content":{"parts":[{"text":VALID}]}}]})])
}

pub fn good() -> Reply {
    finish("STOP")
}

#[tokio::test(start_paused = true)]
async fn requests_match_the_rest_dialect() {
    let (provider, script) = client(Gemini, GOOGLE, vec![good(), good()]);
    let mut req = structured(MODEL);
    req.effort = Effort::Medium;
    let reply = provider.chat(&req).await.unwrap();
    assert_eq!(reply.attempts, 1);
    assert!(reply.usage_estimated);
    assert_eq!(reply.json, Some(json!({"verdict":"on_track"})));
    req.model = "models/gemini-2.5-flash-lite".into();
    req.system.clear();
    let reply = provider.chat(&req).await.unwrap();
    assert_eq!(reply.attempts, 1);
    let sent = script.requests();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].headers, headers(Gemini, false));
    assert_eq!(sent[0].url, format!("{GOOGLE}/models/{MODEL}:streamGenerateContent?alt=sse"));
    assert!(!sent[0].url.contains(KEY));
    let mut expected = json!({
        "systemInstruction":{"parts":[{"text":"check"}]},
        "contents":[{"role":"user","parts":[{"text":"first"},{"text":"second"}]}],
        "generationConfig":{
            "maxOutputTokens":16000,"thinkingConfig":{"thinkingLevel":"medium"},
            "responseFormat":{"text":{"mimeType":"APPLICATION_JSON","schema":schema_value()}}
        },
        "store":false
    });
    assert_eq!(sent[0].body, expected);
    expected.as_object_mut().unwrap().remove("systemInstruction");
    expected["generationConfig"].as_object_mut().unwrap().remove("thinkingConfig");
    assert_eq!(sent[1].body, expected);
}

#[tokio::test(start_paused = true)]
async fn thoughts_are_billed_but_never_shown() {
    let a = json!({"candidates":[{"content":{"parts":[{"text":"one"}]}}],"usageMetadata":{"promptTokenCount":3}});
    let b = json!({"candidates":[{"content":{"parts":[{"text":"private","thought":true},{"text":"two"}]}}]});
    let c = json!({"candidates":[{"content":{"parts":[{"text":"three"}]},"finishReason":"STOP"}],
        "modelVersion":MODEL,"responseId":"7xH5aO2bKoGqz7IPv9fx-AQ",
        "usageMetadata":{"promptTokenCount":1000,"cachedContentTokenCount":400,"candidatesTokenCount":50,"thoughtsTokenCount":150,"totalTokenCount":1200}
    });
    let (provider, _) = client(Gemini, GOOGLE, vec![sse(&[a, b, c])]);
    assert_eq!(
        provider.chat(&request("alias")).await.unwrap(),
        ChatResponse {
            text: "onetwothree".into(),
            json: None,
            usage: usage(600, 400, 0, 200),
            usage_estimated: false,
            model: MODEL.into(),
            request_id: Some("7xH5aO2bKoGqz7IPv9fx-AQ".into()),
            attempts: 1,
            downgrades: vec![],
            served_by_fallback: false,
        }
    );
}

#[tokio::test(start_paused = true)]
async fn finish_reasons_and_missing_candidates() {
    for reason in ["MAX_TOKENS", "CONTINUATION"] {
        let (provider, script) = client(Gemini, GOOGLE, vec![finish(reason), good()]);
        let reply = provider.chat(&request(MODEL)).await.unwrap();
        assert_eq!(reply.attempts, 2);
        assert_eq!(script.count(), 2);
        assert_eq!(script.requests()[1].body["generationConfig"]["maxOutputTokens"], 56000);
    }
    for reason in ["SAFETY", "RECITATION", "LANGUAGE", "BLOCKLIST", "PROHIBITED_CONTENT", "SPII"] {
        let err = failure(Gemini, GOOGLE, &structured(MODEL), finish(reason), 1).await;
        assert_eq!(err.error, Refused { category: Some(reason.to_ascii_lowercase()), message: String::new() });
    }
    let blocked = sse(&[json!({"promptFeedback":{"blockReason":"PROHIBITED_CONTENT"}})]);
    let err = failure(Gemini, GOOGLE, &structured(MODEL), blocked, 1).await;
    assert_eq!(err.error, Refused { category: Some("prohibited_content".into()), message: String::new() });
    let partial = sse(&[json!({"candidates":[{"content":{"parts":[{"text":"partial"}]}}]})]);
    assert!(matches!(failure(Gemini, GOOGLE, &request(MODEL), partial, 3).await.error, Network(_)));
    assert_eq!(failure(Gemini, GOOGLE, &request(MODEL), finish("OTHER"), 3).await.error, Server { status: 500, message: "OTHER".into() });
}

#[tokio::test(start_paused = true)]
async fn status_and_error_details_take_precedence_over_downgrades() {
    for (reply, expected, count) in [
        (
            http(400, json!({"code":400,"message":"invalid","status":"INVALID_ARGUMENT","details":[null,{"reason":"API_KEY_INVALID"}]})),
            Auth("invalid".into()),
            1,
        ),
        (http(402, json!({"status":"RESOURCE_EXHAUSTED","message":"balance"})), Billing("balance".into()), 1),
        (http(403, json!({"message":"project"})), Forbidden("project".into()), 1),
        (http(404, json!({"message":"model"})), NotFound("model".into()), 1),
        (http(429, json!({"status":"RESOURCE_EXHAUSTED","message":"rate"})), RateLimited { retry_after: None, message: "rate".into() }, 3),
        (http(503, json!({"message":"busy"})), Overloaded("busy".into()), 3),
        (sse(&[json!({"error":{"code":400,"message":"bad"}})]), BadRequest("bad".into()), 1),
        (sse(&[json!({"error":{"code":503,"message":"retry"}})]), Overloaded("retry".into()), 3),
    ] {
        assert_eq!(failure(Gemini, GOOGLE, &structured(MODEL), reply, count).await.error, expected);
    }
}

#[tokio::test(start_paused = true)]
async fn schema_alternate_then_prompt_is_learned() {
    let (provider, script) = client(Gemini, GOOGLE, vec![bad("responseFormat"), bad("responseJsonSchema"), good(), good()]);
    for attempts in [3, 1] {
        let reply = provider.chat(&structured(MODEL)).await.unwrap();
        assert_eq!(reply.attempts, attempts);
        assert_eq!(reply.downgrades, [D::SchemaAlternate, D::PromptOnly]);
        assert_eq!(reply.json, Some(json!({"verdict":"on_track"})));
    }
    let sent = script.requests();
    assert_eq!(sent.len(), 4);
    assert_eq!(
        sent[1].body["generationConfig"],
        json!({
            "maxOutputTokens":28000,"thinkingConfig":{"thinkingLevel":"high"},
            "responseMimeType":"application/json","responseJsonSchema":schema_value()
        })
    );
    assert_eq!(sent[2].body["generationConfig"], json!({"maxOutputTokens":28000,"thinkingConfig":{"thinkingLevel":"high"}}));
    assert_eq!(sent[2].body["systemInstruction"]["parts"][0]["text"], prompt());
    assert_eq!(sent[3].body, sent[2].body);
}

#[tokio::test(start_paused = true)]
async fn named_store_then_thinking_can_be_disabled() {
    let (provider, script) = client(Gemini, GOOGLE, vec![bad("STORE"), bad("thinking"), good()]);
    let reply = provider.chat(&request(MODEL)).await.unwrap();
    assert_eq!(reply.downgrades, [D::Store, D::Thinking]);
    assert_eq!(reply.attempts, 3);
    let sent = script.requests();
    assert!(sent[1].body.get("store").is_none());
    assert_eq!(sent[1].body["generationConfig"]["thinkingConfig"]["thinkingLevel"], "high");
    assert_eq!(sent[2].body["generationConfig"], json!({"maxOutputTokens":28000}));
}
