//! SSE framing is independent of UTF-8 and HTTP chunk boundaries.

use crate::transport::{HttpResponse, remaining};
use crate::{Provider, ProviderError, ProviderKind, Usage, anthropic, gemini, openai};
use serde_json::Value;
use tokio::time::Instant;

const LINE_LIMIT: usize = 1024 * 1024;
const TEXT_LIMIT: usize = 2 * LINE_LIMIT;

#[derive(Default)]
pub(crate) struct Answer {
    pub text: String,
    pub usage: Option<Usage>,
    pub model: Option<String>,
    pub id: Option<String>,
    pub reason: Option<String>,
    pub fallback: bool,
    pub category: Option<String>,
    pub refusal: String,
    pub candidate: bool,
    pub done: bool,
}

impl Answer {
    pub fn append(&mut self, text: &Value) -> Result<(), ProviderError> {
        if let Some(part) = text.as_str() {
            if part.len() > TEXT_LIMIT - self.text.len() {
                return Err(ProviderError::WrongService("Response text exceeds 2 MiB".into()));
            }
            self.text.push_str(part);
        }
        Ok(())
    }

    pub fn refused(&self, provider: &Provider, category: Option<&str>) -> ProviderError {
        ProviderError::Refused { category: category.map(|s| provider.clean(s)), message: provider.clean(&self.refusal) }
    }

    fn event(&mut self, provider: &Provider, data: &[u8]) -> Result<bool, ProviderError> {
        if provider.kind == ProviderKind::OpenAiCompatible && data.trim_ascii() == b"[DONE]" {
            self.done = true;
            return Ok(true);
        }
        let Ok(event) = serde_json::from_slice::<Value>(data) else {
            return Ok(false);
        };
        if !event.is_object() {
            return Ok(false);
        }
        match provider.kind {
            ProviderKind::Anthropic => anthropic::event(self, &event)?,
            ProviderKind::Gemini => gemini::event(self, &event)?,
            ProviderKind::OpenAiCompatible => openai::event(self, &event)?,
        }
        if let Some(error) = event.get("error").filter(|v| !v.is_null()) {
            return Err(provider.stream_error(error));
        }
        Ok(true)
    }
}

pub(crate) fn update(field: &mut Option<String>, value: &Value) {
    if let Some(s) = value.as_str() {
        *field = Some(s.to_owned());
    }
}

pub(crate) fn interrupted() -> ProviderError {
    ProviderError::Network("Stream ended before completion".into())
}

#[derive(Default)]
struct Sse {
    line: Vec<u8>,
    data: Vec<u8>,
    seen: bool,
    // Some gateways return a single JSON error with status 200.
    prefix: Vec<u8>,
}

impl Sse {
    fn feed(&mut self, provider: &Provider, answer: &mut Answer, bytes: &[u8], end: Instant) -> Result<(), ProviderError> {
        if !self.seen {
            self.prefix.extend(bytes.iter().take(64 * 1024 - self.prefix.len()));
        }
        for piece in bytes.split_inclusive(|b| *b == b'\n') {
            remaining(end)?;
            let fragment = piece.strip_suffix(b"\n").unwrap_or(piece);
            if self.line.len().saturating_add(fragment.len()) > LINE_LIMIT + 1 {
                return Err(line_too_long());
            }
            self.line.extend_from_slice(fragment);
            if self.line.len() > LINE_LIMIT && !self.line.ends_with(b"\r") {
                return Err(line_too_long());
            }
            if fragment.len() < piece.len() {
                self.end_line(provider, answer)?;
                if answer.done {
                    break;
                }
            }
        }
        Ok(())
    }

    fn end_line(&mut self, provider: &Provider, answer: &mut Answer) -> Result<(), ProviderError> {
        let line = self.line.strip_suffix(b"\r").unwrap_or(&self.line);
        if line.len() > LINE_LIMIT {
            return Err(line_too_long());
        }
        if line.is_empty() {
            self.dispatch(provider, answer)?;
        } else if let Some(part) = line.strip_prefix(b"data:") {
            if !self.data.is_empty() {
                self.data.push(b'\n');
            }
            self.data.extend_from_slice(part.strip_prefix(b" ").unwrap_or(part));
        }
        self.line.clear();
        Ok(())
    }

    fn dispatch(&mut self, provider: &Provider, answer: &mut Answer) -> Result<(), ProviderError> {
        if !self.data.is_empty() {
            if answer.event(provider, &self.data)? {
                self.seen = true;
            } else if self.data.contains(&b'\n') {
                // Recover intact records from relays that omit the blank separator.
                for part in self.data.split(|b| *b == b'\n') {
                    self.seen |= answer.event(provider, part)?;
                    if answer.done {
                        break;
                    }
                }
            }
            self.data.clear();
        }
        Ok(())
    }
}

fn line_too_long() -> ProviderError {
    ProviderError::WrongService("SSE line exceeds 1 MiB".into())
}

impl Provider {
    pub(crate) async fn read_stream(&self, mut response: HttpResponse, end: Instant, answer: &mut Answer) -> Result<(), ProviderError> {
        let mut sse = Sse::default();
        while !answer.done {
            match self.chunk(response.body.as_mut(), end).await? {
                Some(bytes) => sse.feed(self, answer, &bytes, end)?,
                None => {
                    sse.end_line(self, answer)?;
                    sse.dispatch(self, answer)?;
                    break;
                }
            }
        }
        if !sse.seen {
            if let Ok(json) = serde_json::from_slice::<Value>(&sse.prefix)
                && let Some(error) = json.get("error")
            {
                return Err(self.stream_error(error));
            }
            return Err(ProviderError::WrongService("Expected an event stream".into()));
        }
        let header = match self.kind {
            ProviderKind::Anthropic => response.header("request-id"),
            ProviderKind::Gemini => None,
            ProviderKind::OpenAiCompatible => response.header("x-request-id"),
        };
        if let Some(id) = header {
            answer.id = Some(id.to_owned());
        }
        match self.kind {
            ProviderKind::Anthropic => anthropic::finish(self, answer),
            ProviderKind::Gemini => gemini::finish(self, answer),
            ProviderKind::OpenAiCompatible => openai::finish(self, answer),
        }
    }
}
