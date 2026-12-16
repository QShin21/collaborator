//! A manual smoke test. The key is only read from a file.

use collab_providers::{Block, ChatFailure, ChatRequest, Connection, Effort, OutputSchema, Provider, ProviderError, ProviderKind};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::process::ExitCode;
use std::time::Duration;

struct Args {
    options: HashMap<String, String>,
    models: bool,
    prompt: Option<String>,
}

fn config(message: &str) -> ProviderError {
    ProviderError::Config(message.into())
}

impl Args {
    fn parse() -> Result<Self, ProviderError> {
        let mut args = Self { options: HashMap::new(), models: false, prompt: None };
        let mut iter = std::env::args_os().skip(1).map(|s| s.into_string().map_err(|_| config("Invalid argument encoding")));
        while let Some(arg) = iter.next() {
            let arg = arg?;
            match arg.as_str() {
                "--models" => args.models = true,
                "--kind" | "--base-url" | "--key-file" | "--proxy" | "--model" | "--effort" | "--system" | "--schema" | "--schema-name" | "--max-output"
                | "--timeout" => {
                    let value = iter.next().ok_or_else(|| config("Missing option value"))??;
                    if value.starts_with("--") || args.options.insert(arg, value).is_some() {
                        return Err(config("Missing or duplicate option value"));
                    }
                }
                _ if arg.starts_with('-') => return Err(config("Unknown option")),
                _ if args.prompt.is_some() || iter.next().is_some() => return Err(config("Expected one final prompt")),
                _ => args.prompt = Some(arg),
            }
        }
        if args.models && (args.prompt.is_some() || args.options.contains_key("--model")) {
            return Err(config("Cannot combine --models with a chat request"));
        }
        Ok(args)
    }

    fn get(&self, option: &str) -> Option<&str> {
        self.options.get(option).map(String::as_str)
    }

    fn required(&self, option: &str) -> Result<&str, ProviderError> {
        self.get(option).ok_or_else(|| config(&format!("Missing {option}")))
    }

    fn connection(&self, key: &str) -> Result<Connection, ProviderError> {
        let kind = match self.required("--kind")? {
            "anthropic" => ProviderKind::Anthropic,
            "gemini" => ProviderKind::Gemini,
            "openai" => ProviderKind::OpenAiCompatible,
            _ => return Err(config("Expected anthropic, gemini or openai")),
        };
        Ok(Connection { kind, base_url: self.required("--base-url")?.into(), api_key: key.into(), proxy: self.get("--proxy").map(str::to_owned) })
    }

    fn chat(&self, timeout: Duration) -> Result<ChatRequest, ProviderError> {
        let schema = if let Some(path) = self.get("--schema") {
            let bytes = fs::read(path).map_err(|_| config("Cannot read schema file"))?;
            Some(OutputSchema {
                name: self.get("--schema-name").unwrap_or("response").into(),
                schema: serde_json::from_slice(&bytes).map_err(|_| config("Invalid JSON in schema file"))?,
            })
        } else {
            None
        };
        let effort = match self.get("--effort").unwrap_or("medium") {
            "low" => Effort::Low,
            "medium" => Effort::Medium,
            "high" => Effort::High,
            _ => return Err(config("Expected low, medium or high")),
        };
        Ok(ChatRequest {
            model: self.required("--model")?.into(),
            system: self.get("--system").unwrap_or_default().into(),
            blocks: vec![Block { text: self.prompt.clone().ok_or_else(|| config("Missing prompt"))?, cache: false }],
            schema,
            max_output_tokens: self.get("--max-output").unwrap_or("4000").parse().map_err(|_| config("Invalid --max-output"))?,
            effort,
            timeout,
        })
    }
}

fn before_send(error: ProviderError) -> ChatFailure {
    ChatFailure { error, attempts: 0, usage: Default::default() }
}

async fn run(args: &Args, key: &str) -> Result<Value, ChatFailure> {
    let connection = args.connection(key).map_err(before_send)?;
    let provider = Provider::new(connection).map_err(before_send)?;
    let timeout = Duration::from_secs(args.get("--timeout").unwrap_or("120").parse().map_err(|_| before_send(config("Invalid --timeout")))?);
    if args.models {
        let models = provider.list_models(timeout).await.map_err(before_send)?;
        return Ok(Value::Array(
            models
                .into_iter()
                .map(|m| {
                    json!({
                        "id":m.id.replace(key, "***"), "display_name":m.display_name.map(|name| name.replace(key, "***")), "context_tokens":m.context_tokens,
                        "max_output_tokens":m.max_output_tokens, "deprecated":m.deprecated,
                    })
                })
                .collect(),
        ));
    }
    let mut answer = provider.chat(&args.chat(timeout).map_err(before_send)?).await?;
    if let Some(json) = &mut answer.json {
        redact_json(json, key);
    }
    Ok(json!({
        "text":answer.text.replace(key, "***"), "json":answer.json, "usage":answer.usage, "usage_estimated":answer.usage_estimated,
        "model":answer.model.replace(key, "***"), "request_id":answer.request_id.map(|id| id.replace(key, "***")), "attempts":answer.attempts,
        "downgrades":answer.downgrades.iter().map(|d| d.as_str()).collect::<Vec<_>>(),
        "served_by_fallback":answer.served_by_fallback,
    }))
}

fn key_file(args: &Args) -> Result<String, ProviderError> {
    let contents = fs::read_to_string(args.required("--key-file")?).map_err(|_| config("Cannot read key file"))?;
    let key = contents.trim();
    if key.is_empty() {
        return Err(config("Empty key file"));
    }
    Ok(key.to_owned())
}

fn redact_json(value: &mut Value, key: &str) {
    // Redact strings before encoding. Replacing bytes in serialized JSON could corrupt
    // numeric fields or escape sequences when a local service uses a short dummy key.
    match value {
        Value::String(s) => *s = s.replace(key, "***"),
        Value::Array(items) => {
            for item in items {
                redact_json(item, key);
            }
        }
        Value::Object(object) => {
            for (name, mut field) in std::mem::take(object) {
                redact_json(&mut field, key);
                object.insert(name.replace(key, "***"), field);
            }
        }
        _ => {}
    }
}

fn report(failure: ChatFailure, models: bool, key: &str) -> ExitCode {
    let line = failure.error.to_string().replace(['\r', '\n'], " ");
    let message = if key.is_empty() { line } else { line.replace(key, "***") };
    eprintln!("{}: {message}", failure.error.code());
    if !models {
        let u = failure.usage;
        eprintln!("attempts={} usage={},{},{},{}", failure.attempts, u.input_tokens, u.cached_tokens, u.cache_write_tokens, u.output_tokens);
    }
    ExitCode::FAILURE
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = match Args::parse() {
        Ok(args) => args,
        Err(error) => return report(before_send(error), std::env::args_os().any(|s| s == "--models"), ""),
    };
    let key = match key_file(&args) {
        Ok(key) => key,
        Err(error) => return report(before_send(error), args.models, ""),
    };
    match run(&args, &key).await {
        Ok(value) => {
            println!("{value:#}");
            ExitCode::SUCCESS
        }
        Err(failure) => report(failure, args.models, &key),
    }
}
