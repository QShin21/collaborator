use crate::chat::{Options, Payload};
use crate::stream::{Answer, interrupted, update};
use crate::{Downgrade::*, Provider, ProviderError, Usage};
use serde_json::{Value, json};

pub(crate) fn model(model: &str) -> Result<&str, ProviderError> {
    let id = model.strip_prefix("models/").unwrap_or(model);
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b)) {
        return Err(ProviderError::Config("Invalid Gemini model ID".into()));
    }
    Ok(id)
}

pub(crate) fn payload(options: &Options<'_>) -> Payload {
    let request = options.request;
    let mut candidates = Vec::new();
    let parts: Vec<_> = request.blocks().map(|(text, _)| json!({"text":text})).collect();
    let mut body = json!({"contents":[{"role":"user", "parts":parts}]});
    if !options.system.is_empty() {
        body["systemInstruction"] = json!({"parts":[{"text":options.system}]});
    }
    let mut config = json!({"maxOutputTokens":options.limit});
    if let Some(output) = &request.schema
        && options.enabled(PromptOnly)
    {
        if options.enabled(SchemaAlternate) {
            config["responseFormat"] = json!({"text":{"mimeType":"APPLICATION_JSON", "schema":output.schema}});
            candidates.push(SchemaAlternate);
        } else {
            config["responseMimeType"] = json!("application/json");
            config["responseJsonSchema"] = output.schema.clone();
            candidates.push(PromptOnly);
        }
    }
    if options.enabled(Thinking) && !options.model.starts_with("gemini-2") {
        config["thinkingConfig"] = json!({"thinkingLevel":request.effort.name()});
        candidates.push(Thinking);
    }
    if options.enabled(Store) {
        body["store"] = json!(false);
        candidates.push(Store);
    }
    body["generationConfig"] = config;
    Payload { path: format!("/v1beta/models/{}:streamGenerateContent?alt=sse", options.model), body, candidates }
}

pub(crate) fn event(answer: &mut Answer, event: &Value) -> Result<(), ProviderError> {
    update(&mut answer.model, &event["modelVersion"]);
    update(&mut answer.id, &event["responseId"]);
    update(&mut answer.category, &event["promptFeedback"]["blockReason"]);
    let usage = &event["usageMetadata"];
    if usage.is_object() {
        let count = |key: &str| usage[key].as_u64().unwrap_or_default();
        let cached_tokens = count("cachedContentTokenCount");
        answer.usage = Some(Usage {
            input_tokens: count("promptTokenCount").saturating_sub(cached_tokens),
            cached_tokens,
            cache_write_tokens: 0,
            output_tokens: count("candidatesTokenCount").saturating_add(count("thoughtsTokenCount")),
        });
    }
    if let Some(candidate) = event["candidates"].get(0).filter(|v| v.is_object()) {
        answer.candidate = true;
        update(&mut answer.reason, &candidate["finishReason"]);
        if let Some(parts) = candidate["content"]["parts"].as_array() {
            for part in parts {
                if part["thought"] != true {
                    answer.append(&part["text"])?;
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn finish(provider: &Provider, answer: &Answer) -> Result<(), ProviderError> {
    if let Some(reason) = &answer.category
        && !answer.candidate
    {
        return Err(answer.refused(provider, Some(&reason.to_ascii_lowercase())));
    }
    match answer.reason.as_deref() {
        None => Err(interrupted()),
        Some("MAX_TOKENS" | "CONTINUATION") => Err(ProviderError::Truncated),
        Some(reason @ ("SAFETY" | "RECITATION" | "LANGUAGE" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII")) => {
            Err(answer.refused(provider, Some(&reason.to_ascii_lowercase())))
        }
        Some("STOP") => Ok(()),
        Some(reason) => Err(ProviderError::Server { status: 500, message: provider.clean(reason) }),
    }
}
