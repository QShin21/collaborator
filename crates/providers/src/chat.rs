use crate::stream::Answer;
use crate::transport::{HttpRequest, deadline, remaining};
use crate::{ChatFailure, ChatRequest, ChatResponse, Downgrade, Effort, Provider, ProviderError, ProviderKind, Usage};
use crate::{anthropic, gemini, openai, schema};
use collab_core::text::estimate_tokens;
use serde_json::Value;
use std::borrow::Cow;
use std::time::Duration;
use tokio::time::{Instant, sleep};

const MAX_TOKENS: u32 = 64_000;
const COOLDOWN: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(crate) struct History {
    disabled: Vec<Downgrade>,
    exhausted: Option<Instant>,
}

impl History {
    fn next(&mut self, candidates: &[Downgrade], hint: &str) -> Option<Downgrade> {
        if self.exhausted.is_some_and(|when| when.elapsed() < COOLDOWN) {
            return None;
        }
        let next = candidates.iter().find(|d| d.mentioned(hint)).or_else(|| candidates.first());
        if next.is_none() {
            self.exhausted = Some(Instant::now());
        }
        next.copied()
    }
}

impl Downgrade {
    fn mentioned(self, hint: &str) -> bool {
        let words: &[&str] = match self {
            Self::Fallbacks => &["fallback", "anthropic-beta"],
            Self::Thinking => &["thinking"],
            Self::Effort => &["effort"],
            Self::SchemaAlternate | Self::JsonObject | Self::PromptOnly => {
                &["response_format", "responseformat", "responsejsonschema", "output_config", "json_schema", "schema"]
            }
            Self::TokenParam | Self::TokenLimit => &["max_tokens", "max_completion_tokens"],
            Self::StreamUsage => &["stream_options"],
            Self::DeveloperRole => &["developer"],
            Self::CacheHints => &["cache"],
            Self::Store => &["store"],
        };
        words.iter().any(|word| hint.contains(word))
    }
}

impl ChatRequest {
    fn validate(&self, kind: ProviderKind) -> Result<&str, ProviderError> {
        use ProviderError::Config;
        if self.model.trim().is_empty() || self.max_output_tokens == 0 || !self.blocks.iter().any(|b| !b.text.is_empty()) {
            return Err(Config("A model, nonempty user content and positive output limit are required".into()));
        }
        if let Some(output) = &self.schema {
            let name = &output.name;
            if name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
                return Err(Config("Invalid schema name".into()));
            }
            schema::check_portable(&output.schema).map_err(Config)?;
        }
        if kind == ProviderKind::Gemini { gemini::model(&self.model) } else { Ok(&self.model) }
    }

    fn limit(&self, kind: ProviderKind) -> u32 {
        let extra = if kind == ProviderKind::Anthropic && anthropic::legacy(&self.model) {
            0
        } else {
            match self.effort {
                Effort::Low => 4_000,
                Effort::Medium => 12_000,
                Effort::High => 24_000,
            }
        };
        self.max_output_tokens.saturating_add(extra).min(MAX_TOKENS)
    }

    fn system(&self, disabled: &[Downgrade]) -> Cow<'_, str> {
        if let Some(output) = &self.schema
            && (disabled.contains(&Downgrade::PromptOnly) || disabled.contains(&Downgrade::JsonObject))
        {
            let separator = if self.system.is_empty() { "" } else { "\n\n" };
            return Cow::Owned(format!(
                "{}{separator}Reply with one JSON object and nothing else: no explanation, no Markdown fences. It must match this JSON Schema:\n{}",
                self.system, output.schema
            ));
        }
        Cow::Borrowed(&self.system)
    }

    pub(crate) fn blocks(&self) -> impl Iterator<Item = (&str, bool)> {
        let mut skip = self.blocks.iter().filter(|b| b.cache && !b.text.is_empty()).count().saturating_sub(4);
        self.blocks.iter().filter(|b| !b.text.is_empty()).map(move |b| {
            let keep = b.cache && skip == 0;
            if b.cache {
                skip = skip.saturating_sub(1);
            }
            (b.text.as_str(), keep)
        })
    }
}

pub(crate) struct Options<'a> {
    pub request: &'a ChatRequest,
    pub model: &'a str,
    pub system: Cow<'a, str>,
    pub limit: u32,
    pub disabled: &'a [Downgrade],
    pub host: &'a str,
}

impl Options<'_> {
    pub fn enabled(&self, option: Downgrade) -> bool {
        !self.disabled.contains(&option)
    }

    fn estimate(&self, text: &str) -> Usage {
        let blocks: usize = self.request.blocks.iter().map(|b| estimate_tokens(&b.text)).sum();
        Usage { input_tokens: (estimate_tokens(&self.system) + blocks) as u64, output_tokens: estimate_tokens(text) as u64, ..Usage::default() }
    }
}

pub(crate) struct Payload {
    pub path: String,
    pub body: Value,
    // Built alongside the corresponding fields, in negotiation order.
    pub candidates: Vec<Downgrade>,
}

#[derive(Default)]
struct Tally {
    attempts: u32,
    usage: Usage,
}

impl Tally {
    fn add(&mut self, usage: Usage) {
        // Counts are untrusted u64s. Overflow must not crash the worker.
        let total = &mut self.usage;
        total.input_tokens = total.input_tokens.saturating_add(usage.input_tokens);
        total.cached_tokens = total.cached_tokens.saturating_add(usage.cached_tokens);
        total.cache_write_tokens = total.cache_write_tokens.saturating_add(usage.cache_write_tokens);
        total.output_tokens = total.output_tokens.saturating_add(usage.output_tokens);
    }
}

impl Provider {
    pub async fn chat(&self, request: &ChatRequest) -> Result<ChatResponse, ChatFailure> {
        let mut tally = Tally::default();
        self.run(request, &mut tally).await.map_err(|error| ChatFailure { error, attempts: tally.attempts, usage: tally.usage })
    }

    fn history<T>(&self, model: &str, update: impl FnOnce(&mut History) -> T) -> T {
        let mut models = self.models.lock().unwrap_or_else(|poison| poison.into_inner());
        update(models.entry(model.to_owned()).or_default())
    }

    async fn run(&self, request: &ChatRequest, tally: &mut Tally) -> Result<ChatResponse, ProviderError> {
        let end = deadline(request.timeout)?;
        let model = request.validate(self.kind).map_err(|e| ProviderError::Config(self.clean(&e.to_string())))?;
        let mut disabled = self.history(model, |history| history.disabled.clone());
        let mut limit = request.limit(self.kind);
        let mut doubled = false;
        let mut retries = 0;
        let mut first_bad = None;
        loop {
            let options = Options { request, model, system: request.system(&disabled), limit, disabled: &disabled, host: &self.host };
            let payload = match self.kind {
                ProviderKind::Anthropic => anthropic::payload(&options),
                ProviderKind::Gemini => gemini::payload(&options),
                ProviderKind::OpenAiCompatible => openai::payload(&options),
            };
            let mut headers = self.headers();
            if payload.candidates.contains(&Downgrade::Fallbacks) {
                headers.push(("anthropic-beta".into(), "server-side-fallback-2026-07-01".into()));
            }
            let http = HttpRequest {
                method: "POST",
                url: format!("{}{}", self.root, payload.path),
                headers,
                body: Some(payload.body.to_string()),
                timeout: remaining(end)?,
            };
            tally.attempts += 1;
            let mut answer = Answer::default();
            let result = match self.send(http, end).await {
                Err(error) => Err(error),
                Ok(mut response) if !(200..300).contains(&response.status) => {
                    let mut rejection = self.rejection(&mut response, end).await;
                    if let Some(hint) = rejection.hint {
                        rejection.error.redact_echoes(request, "");
                        let Some(next) = self.history(model, |h| h.next(&payload.candidates, &hint)) else {
                            return Err(first_bad.unwrap_or(rejection.error));
                        };
                        first_bad.get_or_insert(rejection.error);
                        disabled.push(next);
                        continue;
                    }
                    Err(rejection.error)
                }
                Ok(response) => self.read_stream(response, end, &mut answer).await,
            };
            if let Some(usage) = answer.usage {
                tally.add(usage);
            }
            remaining(end)?;
            match result {
                Ok(()) => {}
                Err(ProviderError::Truncated)
                    if !doubled
                        && limit < MAX_TOKENS
                        && options.enabled(Downgrade::TokenLimit)
                        && answer.reason.as_deref() != Some("model_context_window_exceeded") =>
                {
                    limit = (limit * 2).min(MAX_TOKENS);
                    doubled = true;
                    continue;
                }
                Err(mut error) => {
                    if let Some(delay) = retry_delay(&error, retries)
                        && remaining(end)? >= delay + Duration::from_secs(5)
                    {
                        retries += 1;
                        sleep(delay).await;
                        continue;
                    }
                    error.redact_echoes(request, &answer.text);
                    return Err(error);
                }
            }
            let json = if let Some(schema) = &request.schema {
                match schema::extract(&schema.schema, &answer.text) {
                    Ok(value) => Some(value),
                    Err(_) if options.enabled(Downgrade::PromptOnly) => {
                        disabled.push(Downgrade::PromptOnly);
                        continue;
                    }
                    Err(reason) => return Err(ProviderError::InvalidOutput(self.clean(&reason))),
                }
            } else {
                None
            };
            let estimate = answer.usage.is_none().then(|| options.estimate(&answer.text));
            remaining(end)?;
            if let Some(usage) = estimate {
                tally.add(usage);
            }
            // Another in-flight call may have learned different options since our snapshot.
            self.history(model, |history| {
                for option in &disabled {
                    if !history.disabled.contains(option) {
                        history.disabled.push(*option);
                    }
                }
            });
            return Ok(ChatResponse {
                text: answer.text,
                json,
                usage: tally.usage,
                usage_estimated: answer.usage.is_none(),
                model: answer.model.unwrap_or_else(|| request.model.clone()),
                request_id: answer.id,
                attempts: tally.attempts,
                downgrades: disabled,
                served_by_fallback: answer.fallback,
            });
        }
    }
}

fn retry_delay(error: &ProviderError, retries: u32) -> Option<Duration> {
    if retries >= 2 || !error.is_transient() || matches!(error, ProviderError::Timeout) {
        return None;
    }
    if let ProviderError::RateLimited { retry_after: Some(wait), .. } = error {
        return (*wait <= Duration::from_secs(20)).then_some(*wait);
    }
    Some(Duration::from_secs(if retries == 0 { 1 } else { 3 }))
}
