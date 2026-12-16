use crate::chat::{Options, Payload};
use crate::stream::{Answer, interrupted, update};
use crate::{Downgrade::*, Provider, ProviderError, Usage};
use serde_json::{Value, json};

fn explicit_cache(model: &str) -> bool {
    let Some(version) = model.strip_prefix("gpt-") else { return false };
    let version = version.split_once('-').map_or(version, |(number, _)| number);
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    let minor = minor.split(|c: char| !c.is_ascii_digit()).next().unwrap_or_default();
    match (major.parse::<u32>(), minor.parse::<u32>()) {
        (Ok(major), Ok(minor)) => (major, minor) >= (5, 6),
        _ => false,
    }
}

pub(crate) fn payload(options: &Options<'_>) -> Payload {
    let request = options.request;
    let official = options.host == "api.openai.com";
    let mut candidates = Vec::new();
    let mut body = json!({"model":options.model, "stream":true});
    if let Some(output) = &request.schema
        && options.enabled(PromptOnly)
    {
        if options.enabled(JsonObject) {
            body["response_format"] = json!({"type":"json_schema","json_schema":{"name":output.name,"strict":true,"schema":output.schema}});
            candidates.push(JsonObject);
        } else {
            body["response_format"] = json!({"type":"json_object"});
            candidates.push(PromptOnly);
        }
    }
    if options.enabled(Effort) {
        body["reasoning_effort"] = json!(request.effort.name());
        candidates.push(Effort);
    }
    if options.enabled(TokenLimit) {
        let original = options.enabled(TokenParam);
        let field = if official == original { "max_completion_tokens" } else { "max_tokens" };
        body[field] = json!(options.limit);
        candidates.push(if original { TokenParam } else { TokenLimit });
    }
    if options.enabled(StreamUsage) {
        body["stream_options"] = json!({"include_usage":true});
        candidates.push(StreamUsage);
    }
    let mut messages = Vec::new();
    if !options.system.is_empty() {
        let role = if official && options.enabled(DeveloperRole) {
            candidates.push(DeveloperRole);
            "developer"
        } else {
            "system"
        };
        messages.push(json!({"role":role,"content":options.system}));
    }
    let content = if official && options.enabled(CacheHints) && explicit_cache(options.model) {
        // Explicit mode with no breakpoints avoids paying for an implicit write of the whole prompt.
        body["prompt_cache_options"] = json!({"mode":"explicit"});
        candidates.push(CacheHints);
        Value::Array(
            request
                .blocks()
                .map(|(text, cache)| {
                    let mut block = json!({"type":"text","text":text});
                    if cache {
                        block["prompt_cache_breakpoint"] = json!({"mode":"explicit"});
                    }
                    block
                })
                .collect(),
        )
    } else {
        Value::String(request.blocks().map(|(text, _)| text).collect::<Vec<_>>().join("\n\n"))
    };
    messages.push(json!({"role":"user","content":content}));
    body["messages"] = Value::Array(messages);
    if official && options.enabled(Store) {
        body["store"] = json!(false);
        candidates.push(Store);
    }
    Payload { path: "/chat/completions".into(), body, candidates }
}

pub(crate) fn event(answer: &mut Answer, event: &Value) -> Result<(), ProviderError> {
    update(&mut answer.model, &event["model"]);
    update(&mut answer.id, &event["id"]);
    let usage = &event["usage"];
    if usage.is_object() {
        let details = &usage["prompt_tokens_details"];
        let cached_tokens = details["cached_tokens"].as_u64().or_else(|| usage["prompt_cache_hit_tokens"].as_u64()).unwrap_or_default();
        let cache_write_tokens = details["cache_write_tokens"].as_u64().unwrap_or_default();
        answer.usage = Some(Usage {
            input_tokens: usage["prompt_tokens"].as_u64().unwrap_or_default().saturating_sub(cached_tokens).saturating_sub(cache_write_tokens),
            cached_tokens,
            cache_write_tokens,
            output_tokens: usage["completion_tokens"].as_u64().unwrap_or_default(),
        });
    }
    if let Some(choice) = event["choices"].get(0) {
        update(&mut answer.reason, &choice["finish_reason"]);
        answer.append(&choice["delta"]["content"])?;
        if let Some(reason) = choice["delta"]["refusal"].as_str() {
            // Refusal text is only used for a short diagnostic.
            if answer.refusal.len() < 2 * 1024 * 1024 {
                answer.refusal.push_str(reason);
            }
        }
    }
    Ok(())
}

pub(crate) fn finish(provider: &Provider, answer: &Answer) -> Result<(), ProviderError> {
    if !answer.refusal.is_empty() {
        return Err(answer.refused(provider, None));
    }
    match answer.reason.as_deref() {
        Some("length" | "model_context_window_exceeded") => Err(ProviderError::Truncated),
        Some(reason @ ("content_filter" | "sensitive")) => Err(answer.refused(provider, Some(reason))),
        Some(reason @ ("insufficient_system_resource" | "network_error" | "aborted" | "error")) => Err(ProviderError::Overloaded(reason.into())),
        None if !answer.done => Err(interrupted()),
        _ => Ok(()),
    }
}
