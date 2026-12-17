use crate::transport::HttpResponse;
use crate::{ChatRequest, Provider, ProviderKind};
use collab_core::text::truncate_chars;
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ProviderError {
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Auth(String),
    #[error("{0}")]
    Forbidden(String),
    /// Turned away for where the request comes from, before the key is looked at.
    #[error("{0}")]
    Location(String),
    #[error("{0}")]
    Billing(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{message}")]
    RateLimited { retry_after: Option<Duration>, message: String },
    #[error("{0}")]
    Overloaded(String),
    #[error("HTTP {status}: {message}")]
    Server { status: u16, message: String },
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Network(String),
    #[error("Request timed out")]
    Timeout,
    #[error("{0}")]
    WrongService(String),
    #[error("Request refused: {message}")]
    Refused { category: Option<String>, message: String },
    #[error("Output truncated")]
    Truncated,
    #[error("{0}")]
    InvalidOutput(String),
}

impl ProviderError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Config(_) => "config",
            Self::Auth(_) => "auth",
            Self::Forbidden(_) => "forbidden",
            Self::Location(_) => "location",
            Self::Billing(_) => "billing",
            Self::NotFound(_) => "not_found",
            Self::RateLimited { .. } => "rate_limited",
            Self::Overloaded(_) => "overloaded",
            Self::Server { .. } => "server",
            Self::BadRequest(_) => "bad_request",
            Self::Network(_) => "network",
            Self::Timeout => "timeout",
            Self::WrongService(_) => "wrong_service",
            Self::Refused { .. } => "refused",
            Self::Truncated => "truncated",
            Self::InvalidOutput(_) => "invalid_output",
        }
    }

    pub fn is_transient(&self) -> bool {
        matches!(self, Self::RateLimited { .. } | Self::Overloaded(_) | Self::Server { .. } | Self::Network(_) | Self::Timeout)
    }

    // A proxy can quote the rejected input or a partial completion in its diagnostic.
    pub(crate) fn redact_echoes(&mut self, request: &ChatRequest, answer: &str) {
        let message = match self {
            Self::Auth(s)
            | Self::Forbidden(s)
            | Self::Location(s)
            | Self::Billing(s)
            | Self::NotFound(s)
            | Self::Overloaded(s)
            | Self::BadRequest(s)
            | Self::Network(s)
            | Self::WrongService(s) => s,
            Self::RateLimited { message, .. } | Self::Server { message, .. } | Self::Refused { message, .. } => message,
            Self::Timeout | Self::Truncated | Self::Config(_) | Self::InvalidOutput(_) => return,
        };
        let blocks = request.blocks.iter().map(|b| b.text.as_str());
        for text in [request.system.as_str(), answer].into_iter().chain(blocks) {
            if !text.is_empty() && message.contains(text) {
                *message = message.replace(text, "***");
            }
        }
        *message = truncate_chars(message, 300);
    }
}

const BILLING: &[&str] = &[
    "insufficient_quota",
    "credit_balance_exhausted",
    "organization_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "api_key_spend_limit_exceeded",
    "organization_usage_limit_exceeded",
    "enforced_spend_limit_reached",
    "billing_error",
    "exceeded_current_quota_error",
    "1113",
];
const BLOCKED: &[&str] = &["content_filter", "content_policy_violation", "data_inspection_failed", "datainspectionfailed", "1301"];

pub(crate) struct Rejection {
    pub error: ProviderError,
    // Only a generic HTTP 400/422 may negotiate down the next request.
    pub hint: Option<String>,
}

fn code(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn filtered(message: String) -> ProviderError {
    ProviderError::Refused { category: Some("content_filter".into()), message }
}

fn retry_delay(header: &str) -> Option<Duration> {
    Duration::try_from_secs_f64(header.trim().parse().ok()?).ok()
}

fn explanation(body: &Value) -> &str {
    let error = &body["error"];
    let detail = &body["detail"];
    [&error["message"], error, &body["message"], detail, &detail[0]["msg"], &body["msg"], &body["error_msg"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !s.trim().is_empty())
        .unwrap_or_default()
}

fn masked(word: &str, key: &str) -> bool {
    let matching_start = word.chars().zip(key.chars()).take_while(|(a, b)| a == b).nth(2).is_some();
    let matching_end = word.chars().rev().zip(key.chars().rev()).take_while(|(a, b)| a == b).nth(2).is_some();
    (matching_start || matching_end) && ["***", "•••", "xxx", "XXX", "...", "…"].iter().any(|marker| word.contains(marker))
}

impl Provider {
    pub(crate) fn clean(&self, message: &str) -> String {
        let key = self.key.0.as_str();
        if key.is_empty() {
            return truncate_chars(message, 300);
        }
        let separator = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`');
        let mut cleaned = String::new();
        for part in message.replace(key, "***").split_inclusive(separator) {
            let word = part.trim_end_matches(separator).trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}']);
            if masked(word, key) {
                cleaned.push_str("***");
                cleaned.push_str(&part[word.len()..]);
            } else {
                cleaned.push_str(part);
            }
        }
        truncate_chars(&cleaned, 300)
    }

    pub(crate) async fn rejection(&self, response: &mut HttpResponse, end: Instant) -> Rejection {
        let bytes = match self.read_body(response.body.as_mut(), end, 64 * 1024).await {
            Ok(bytes) => bytes,
            Err(error) => return Rejection { error, hint: None },
        };
        let json = serde_json::from_slice::<Value>(&bytes).ok();
        let error = json.as_ref().and_then(|v| v.get("error"));
        let message = match json.as_ref() {
            Some(body) => self.clean(explanation(body)),
            None => self.clean(&String::from_utf8_lossy(&bytes)),
        };
        let retry_after = response.header("retry-after").and_then(retry_delay);
        classify(response.status, error, message, retry_after)
    }

    pub(crate) fn stream_error(&self, error: &Value) -> ProviderError {
        use ProviderError::*;
        let message = self.clean(error["message"].as_str().unwrap_or_default());
        let kind = error["type"].as_str().unwrap_or_default();
        let code = code(&error["code"]);
        let matches = |list: &[&str]| list.contains(&kind) || list.contains(&code.as_str());
        match self.kind {
            ProviderKind::Anthropic => match kind {
                "overloaded_error" => Overloaded(message),
                "rate_limit_error" => RateLimited { retry_after: None, message },
                "authentication_error" => Auth(message),
                "permission_error" => Forbidden(message),
                "billing_error" => Billing(message),
                "not_found_error" => NotFound(message),
                "invalid_request_error" => BadRequest(message),
                _ => Server { status: 500, message },
            },
            ProviderKind::OpenAiCompatible if matches(BILLING) => Billing(message),
            ProviderKind::OpenAiCompatible if blocked(kind, &code) => filtered(message),
            ProviderKind::OpenAiCompatible if matches(&["rate_limit_exceeded", "rate_limit_error", "slow_down"]) => RateLimited { retry_after: None, message },
            ProviderKind::OpenAiCompatible
                if matches(&["server_is_overloaded", "service_unavailable_error", "overloaded_error", "engine_overloaded_error"]) =>
            {
                Overloaded(message)
            }
            _ => match code.parse::<u16>() {
                Ok(status @ 400..=599) => classify(status, Some(error), message, None).error,
                _ => Server { status: 500, message },
            },
        }
    }
}

fn blocked(kind: &str, code: &str) -> bool {
    BLOCKED.iter().any(|entry| entry.eq_ignore_ascii_case(kind) || entry.eq_ignore_ascii_case(code))
}

fn classify(status: u16, error: Option<&Value>, message: String, retry_after: Option<Duration>) -> Rejection {
    use ProviderError::*;
    let data = error.unwrap_or(&Value::Null);
    let kind = data["type"].as_str().unwrap_or_default();
    let details = &data["details"];
    let detail_code = code(&details["error_code"]);
    let code = code(&data["code"]);
    let invalid_key = details.as_array().is_some_and(|items| items.iter().any(|d| d["reason"] == "API_KEY_INVALID"));
    let raw = data["message"].as_str().unwrap_or_default();
    let matches = |list: &[&str]| list.contains(&kind) || list.contains(&code.as_str());
    let mut hint = None;
    let error = match status {
        300..=399 => WrongService(message),
        // Anthropic's edge says "forbidden" (its API says "permission_error"), whatever the key.
        403 if kind == "forbidden" && raw == "Request not allowed" => Location(message),
        403 if code == "unsupported_country_region_territory" => Location(message),
        400 if raw.starts_with("User location is not supported") => Location(message),
        401 => Auth(message),
        400 if invalid_key || matches!(code.as_str(), "invalid_api_key" | "incorrect_api_key") || raw.to_ascii_lowercase().contains("api key") => Auth(message),
        400 if blocked(kind, &code) => filtered(message),
        403 => Forbidden(message),
        402 => Billing(message),
        429 if matches(BILLING) || BILLING.contains(&detail_code.as_str()) => Billing(message),
        429 if matches(&["engine_overloaded_error", "1305"]) => Overloaded(message),
        429 => RateLimited { retry_after, message },
        404 if error.is_some() => NotFound(message),
        404 => WrongService(message),
        503 | 529 => Overloaded(message),
        408 | 500..=599 => Server { status, message },
        400 if matches!(code.as_str(), "context_length_exceeded" | "1261") => BadRequest(message),
        400 | 422 => {
            let param = data["param"].as_str().unwrap_or_default();
            hint = Some(format!("{param} {raw}").to_ascii_lowercase());
            BadRequest(message)
        }
        400..=499 => BadRequest(message),
        _ => WrongService(message),
    };
    Rejection { error, hint }
}
