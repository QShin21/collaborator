//! One client per connection. Only successful calls teach it which options a model accepts.

mod anthropic;
mod chat;
mod error;
mod gemini;
mod models;
mod openai;
pub mod schema;
mod stream;
pub mod transport;

pub use collab_core::pricing::Usage;
pub use collab_core::settings::ProviderKind;
pub use error::ProviderError;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use transport::Transport;

pub fn init_tls() {
    // Another client in this process may have installed a provider already.
    #[expect(deprecated, reason = "ring is the only crypto provider enabled by the workspace")]
    let _ = rustls::crypto::ring::default_provider().install_default();
}

#[derive(Clone)]
pub struct Connection {
    pub kind: ProviderKind,
    pub base_url: String,
    pub api_key: String,
    pub proxy: Option<String>,
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The proxy URL may itself contain credentials.
        f.debug_struct("Connection")
            .field("kind", &self.kind)
            .field("base_url", &"***")
            .field("api_key", &"***")
            .field("proxy", &self.proxy.as_ref().map(|_| "***"))
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
}

impl Effort {
    fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub text: String,
    /// The prefix ending here can be reused on the next call.
    pub cache: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutputSchema {
    pub name: String,
    pub schema: Value,
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub model: String,
    pub system: String,
    pub blocks: Vec<Block>,
    pub schema: Option<OutputSchema>,
    /// Visible output only. The adapter adds the reasoning allowance.
    pub max_output_tokens: u32,
    pub effort: Effort,
    /// Includes all retries and changes of request format.
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatResponse {
    pub text: String,
    pub json: Option<Value>,
    /// Includes billed attempts preceding the successful one.
    pub usage: Usage,
    /// Only the final attempt is estimated if its counts are missing.
    pub usage_estimated: bool,
    pub model: String,
    pub request_id: Option<String>,
    pub attempts: u32,
    pub downgrades: Vec<Downgrade>,
    pub served_by_fallback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Downgrade {
    Fallbacks,
    Thinking,
    Effort,
    SchemaAlternate,
    JsonObject,
    PromptOnly,
    TokenParam,
    TokenLimit,
    StreamUsage,
    DeveloperRole,
    CacheHints,
    Store,
}

impl Downgrade {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fallbacks => "fallbacks",
            Self::Thinking => "thinking",
            Self::Effort => "effort",
            Self::SchemaAlternate => "schema_alternate",
            Self::JsonObject => "json_object",
            Self::PromptOnly => "prompt_only",
            Self::TokenParam => "token_param",
            Self::TokenLimit => "token_limit",
            Self::StreamUsage => "stream_usage",
            Self::DeveloperRole => "developer_role",
            Self::CacheHints => "cache_hints",
            Self::Store => "store",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub display_name: Option<String>,
    pub context_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub deprecated: bool,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{error}")]
pub struct ChatFailure {
    #[source]
    pub error: ProviderError,
    pub usage: Usage,
    pub attempts: u32,
}

// Also wipe the credential if validation fails before there is a Provider to drop.
struct ApiKey(String);

impl Drop for ApiKey {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

pub struct Provider {
    kind: ProviderKind,
    root: String,
    host: String,
    key: ApiKey,
    transport: Arc<dyn Transport>,
    models: Mutex<HashMap<String, chat::History>>,
}

impl Provider {
    pub fn new(connection: Connection) -> Result<Provider, ProviderError> {
        init_tls();
        Self::build(connection, None)
    }

    pub fn with_transport(connection: Connection, transport: Arc<dyn Transport>) -> Result<Provider, ProviderError> {
        Self::build(connection, Some(transport))
    }

    fn build(connection: Connection, transport: Option<Arc<dyn Transport>>) -> Result<Provider, ProviderError> {
        let Connection { kind, base_url, api_key, proxy } = connection;
        let key = ApiKey(api_key);
        let url = transport::base_url(&base_url)?;
        let host = url.host_str().ok_or_else(|| ProviderError::Config("Missing host".into()))?.to_owned();
        let local = transport::is_local(&host);
        if url.scheme() != "https" && !(local && url.scheme() == "http") {
            return Err(ProviderError::Config("HTTPS required except on loopback".into()));
        }
        let proxy = proxy.as_deref().map(transport::proxy).transpose()?;
        if reqwest::header::HeaderValue::from_str(&key.0).is_err() {
            return Err(ProviderError::Config("Invalid API key header".into()));
        }
        let root = url.as_str().trim_end_matches('/');
        // Only strip path segments. A host such as https://v1 must survive normalization.
        let suffixes: &[&str] = match kind {
            ProviderKind::Anthropic => &["/v1"],
            ProviderKind::Gemini => &["/v1beta", "/v1"],
            ProviderKind::OpenAiCompatible => &["/chat/completions"],
        };
        let path = url.path().trim_end_matches('/');
        let root = suffixes.iter().find(|suffix| path.ends_with(**suffix)).and_then(|suffix| root.strip_suffix(suffix)).unwrap_or(root);
        let transport = match transport {
            Some(custom) => custom,
            None => Arc::new(transport::client(local, proxy)?),
        };
        Ok(Self { kind, root: root.trim_end_matches('/').to_owned(), host, key, transport, models: Mutex::default() })
    }

    pub fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn headers(&self) -> Vec<(String, String)> {
        let mut headers = vec![("user-agent".into(), transport::user_agent()), ("content-type".into(), "application/json".into())];
        match self.kind {
            ProviderKind::Anthropic => {
                headers.push(("x-api-key".into(), self.key.0.clone()));
                headers.push(("anthropic-version".into(), "2026-10-21".into()));
            }
            ProviderKind::Gemini => headers.push(("x-goog-api-key".into(), self.key.0.clone())),
            ProviderKind::OpenAiCompatible => headers.push(("authorization".into(), format!("Bearer {}", self.key.0))),
        }
        headers
    }
}
