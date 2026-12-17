use crate::chat::{Options, Payload};
use crate::stream::{Answer, interrupted, update};
use crate::{Downgrade::*, Provider, ProviderError};
use serde_json::{Value, json};

fn starts_with(model: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|prefix| model.starts_with(prefix))
}

pub(crate) fn legacy(model: &str) -> bool {
    starts_with(
        model,
        &[
            "claude-3",
            "claude-haiku-4-5",
            "claude-sonnet-4-5",
            "claude-sonnet-4-0",
            "claude-sonnet-4-20",
            "claude-opus-4-1",
            "claude-opus-4-0",
            "claude-opus-4-20",
        ],
    )
}

/// Services do not store prompts of fewer than 512 tokens, and no text this short has more.
const CACHEABLE_CHARS: usize = 500;

pub(crate) fn payload(options: &Options<'_>) -> Payload {
    let model = options.model;
    let request = options.request;
    let mut candidates = Vec::new();
    let mut body = json!({"model": model, "max_tokens": options.limit, "stream": true});
    if !options.system.is_empty() {
        body["system"] = json!([{"type":"text","text":options.system}]);
    }
    if options.host == "api.anthropic.com"
        && options.enabled(Fallbacks)
        && starts_with(model, &["claude-fable-5-2", "claude-fable-5-1", "claude-mythos-5-2", "claude-mythos-5-1", "claude-opus-5", "claude-sonnet-5-5"])
    {
        body["fallbacks"] = json!("default");
        candidates.push(Fallbacks);
    }
    if options.enabled(Thinking) && starts_with(model, &["claude-opus-4-8", "claude-opus-4-7", "claude-opus-4-6", "claude-sonnet-4-6"]) {
        body["thinking"] = json!({"type":"adaptive"});
        candidates.push(Thinking);
    }
    if options.enabled(Effort) && !legacy(model) {
        body["output_config"]["effort"] = json!(request.effort.name());
        candidates.push(Effort);
    }
    if let Some(output) = &request.schema
        && options.enabled(PromptOnly)
    {
        body["output_config"]["format"] = json!({"type":"json_schema", "schema":output.schema});
        candidates.push(PromptOnly);
    }
    // The instructions are the same in every check of a kind, in every conversation. A request
    // may carry four marks, and those on the conversation come first.
    let room = request.blocks().filter(|(_, cache)| *cache).count() < 4;
    if room && options.enabled(CacheHints) && options.system.chars().count() > CACHEABLE_CHARS {
        body["system"][0]["cache_control"] = json!({"type":"ephemeral"});
        candidates.push(CacheHints);
    }
    let mut content = Vec::new();
    for (text, cache) in request.blocks() {
        let mut block = json!({"type":"text","text":text});
        if cache && options.enabled(CacheHints) {
            block["cache_control"] = json!({"type":"ephemeral"});
            if !candidates.contains(&CacheHints) {
                candidates.push(CacheHints);
            }
        }
        content.push(block);
    }
    body["messages"] = json!([{"role":"user","content":content}]);
    Payload { path: "/v1/messages".into(), body, candidates }
}

fn usage(answer: &mut Answer, value: &Value) {
    if !value.is_object() {
        return;
    }
    // Iteration counts can include a refused attempt with different billing rules.
    answer.fallback |= value["iterations"].as_array().is_some_and(|items| items.iter().any(|item| item["type"] == "fallback_message"));
    let usage = answer.usage.get_or_insert_default();
    for (key, count) in [
        ("input_tokens", &mut usage.input_tokens),
        ("cache_read_input_tokens", &mut usage.cached_tokens),
        ("cache_creation_input_tokens", &mut usage.cache_write_tokens),
        ("output_tokens", &mut usage.output_tokens),
    ] {
        if let Some(tokens) = value[key].as_u64() {
            *count = tokens;
        }
    }
}

pub(crate) fn event(answer: &mut Answer, event: &Value) -> Result<(), ProviderError> {
    let delta = &event["delta"];
    match event["type"].as_str() {
        Some("message_start") => {
            let message = &event["message"];
            if answer.model.is_none() {
                update(&mut answer.model, &message["model"]);
            }
            update(&mut answer.id, &message["id"]);
            usage(answer, &message["usage"]);
        }
        Some("content_block_start") if event["content_block"]["type"] == "fallback" => {
            answer.fallback = true;
            update(&mut answer.model, &event["content_block"]["to"]["model"]);
        }
        Some("content_block_delta") if delta["type"] == "text_delta" => answer.append(&delta["text"])?,
        Some("message_delta") => {
            update(&mut answer.reason, &delta["stop_reason"]);
            usage(answer, &event["usage"]);
            for details in [&event["stop_details"], &delta["stop_details"]] {
                update(&mut answer.category, &details["category"]);
                if let Some(explanation) = details["explanation"].as_str() {
                    answer.refusal = explanation.to_owned();
                }
            }
        }
        Some("message_stop") => answer.done = true,
        _ => {}
    }
    Ok(())
}

pub(crate) fn finish(provider: &Provider, answer: &Answer) -> Result<(), ProviderError> {
    match answer.reason.as_deref() {
        Some("refusal") => Err(answer.refused(provider, answer.category.as_deref())),
        Some("max_tokens" | "model_context_window_exceeded") => Err(ProviderError::Truncated),
        None if !answer.done => Err(interrupted()),
        _ => Ok(()),
    }
}
