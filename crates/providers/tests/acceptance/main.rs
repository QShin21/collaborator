mod anthropic;
mod common;
mod gemini;
mod models;
mod openai;
mod portable;

use collab_providers::ProviderError::*;
use collab_providers::ProviderKind::*;
use collab_providers::transport::*;
use collab_providers::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::future::{Future, pending};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

const KEY: &str = "test-secret-xyz";
const CLAUDE: &str = "https://api.anthropic.com/v1/";
const GOOGLE: &str = "https://generativelanguage.googleapis.com/v1beta";
const OPENAI: &str = "https://api.openai.com/v1";
const DEEPSEEK: &str = "https://api.deepseek.com/";
const INSTRUCTION: &str = "Reply with one JSON object and nothing else: no explanation, no Markdown fences. It must match this JSON Schema:\n";
const VALID: &str = r#"{"verdict":"on_track"}"#;

#[derive(Clone)]
enum Reply {
    Http { status: u16, headers: Vec<(String, String)>, chunks: VecDeque<Vec<u8>>, tail: Tail },
    Fail(TransportError),
    Pending,
}

#[derive(Clone, Default)]
enum Tail {
    #[default]
    End,
    Fail(TransportError),
    Pending,
}

impl Reply {
    fn header(mut self, name: &str, value: &str) -> Self {
        if let Self::Http { headers, .. } = &mut self {
            headers.push((name.into(), value.into()));
        }
        self
    }

    fn tail(mut self, last: Tail) -> Self {
        if let Self::Http { tail, .. } = &mut self {
            *tail = last;
        }
        self
    }
}

fn chunks(status: u16, data: &str, size: usize) -> Reply {
    Reply::Http { status, headers: vec![], chunks: data.as_bytes().chunks(size).map(|part| part.to_vec()).collect(), tail: Tail::End }
}

fn raw(status: u16, data: &str) -> Reply {
    chunks(status, data, usize::MAX)
}

fn http(status: u16, error: Value) -> Reply {
    raw(status, &json!({"error":error}).to_string())
}

fn bad(message: &str) -> Reply {
    http(400, json!({"message":message}))
}

fn sse(events: &[Value]) -> Reply {
    raw(200, &events.iter().map(|v| format!("data: {v}\n\n")).collect::<String>())
}

struct ScriptBody {
    chunks: VecDeque<Vec<u8>>,
    tail: Tail,
}

type NextChunk<'a> = Pin<Box<dyn Future<Output = Result<Option<Vec<u8>>, TransportError>> + Send + 'a>>;

impl Body for ScriptBody {
    fn chunk(&mut self) -> NextChunk<'_> {
        Box::pin(async move {
            if let Some(bytes) = self.chunks.pop_front() {
                return Ok(Some(bytes));
            }
            match &self.tail {
                Tail::End => Ok(None),
                Tail::Fail(e) => Err(e.clone()),
                Tail::Pending => pending().await,
            }
        })
    }
}

#[derive(Clone)]
struct Sent {
    method: &'static str,
    url: String,
    headers: BTreeMap<String, String>,
    body: Value,
    timeout: Duration,
    at: Instant,
}

struct Script {
    steps: Mutex<VecDeque<Reply>>,
    sent: Mutex<Vec<Sent>>,
}

impl Script {
    fn new(steps: Vec<Reply>) -> Arc<Self> {
        Arc::new(Self { steps: Mutex::new(steps.into()), sent: Mutex::default() })
    }

    fn requests(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    fn count(&self) -> usize {
        self.sent.lock().unwrap().len()
    }
}

impl Transport for Script {
    fn send(&self, request: HttpRequest) -> Pin<Box<dyn Future<Output = Result<HttpResponse, TransportError>> + Send + '_>> {
        let headers: BTreeMap<_, _> = request.headers.iter().cloned().collect();
        assert_eq!(headers.len(), request.headers.len());
        assert!(headers.keys().all(|name| name.to_ascii_lowercase() == *name));
        let body = request.body.map(|s| serde_json::from_str(&s).unwrap()).unwrap_or(Value::Null);
        self.sent.lock().unwrap().push(Sent { method: request.method, url: request.url, headers, body, timeout: request.timeout, at: Instant::now() });
        let step = self.steps.lock().unwrap().pop_front().expect("unexpected request");
        Box::pin(async move {
            match step {
                Reply::Pending => pending().await,
                Reply::Fail(e) => Err(e),
                Reply::Http { status, headers, chunks, tail } => Ok(HttpResponse { status, headers, body: Box::new(ScriptBody { chunks, tail }) }),
            }
        })
    }
}

fn connection(kind: ProviderKind, url: &str) -> Connection {
    Connection { kind, base_url: url.into(), api_key: KEY.into(), proxy: None }
}

fn client(kind: ProviderKind, url: &str, replies: Vec<Reply>) -> (Provider, Arc<Script>) {
    let script = Script::new(replies);
    let provider = Provider::with_transport(connection(kind, url), script.clone()).unwrap();
    assert_eq!(provider.kind(), kind);
    (provider, script)
}

fn usage(input_tokens: u64, cached_tokens: u64, cache_write_tokens: u64, output_tokens: u64) -> Usage {
    Usage { input_tokens, cached_tokens, cache_write_tokens, output_tokens }
}

fn schema_value() -> Value {
    json!({"type":"object","properties":{"verdict":{"type":"string"}},"required":["verdict"],"additionalProperties":false})
}

fn block(text: &str, cache: bool) -> Block {
    Block { text: text.into(), cache }
}

fn request(model: &str) -> ChatRequest {
    ChatRequest {
        model: model.into(),
        system: "check".into(),
        blocks: vec![block("first", true), block("", true), block("second", false)],
        schema: None,
        max_output_tokens: 4000,
        effort: Effort::High,
        timeout: Duration::from_secs(30),
    }
}

fn structured(model: &str) -> ChatRequest {
    ChatRequest { schema: Some(OutputSchema { name: "output_1-x".into(), schema: schema_value() }), ..request(model) }
}

fn prompt() -> String {
    format!("check\n\n{INSTRUCTION}{}", schema_value())
}

fn headers(kind: ProviderKind, beta: bool) -> BTreeMap<String, String> {
    let mut headers =
        BTreeMap::from([("user-agent".into(), format!("Collaborator/{}", collab_core::APP_VERSION)), ("content-type".into(), "application/json".into())]);
    match kind {
        Anthropic => {
            headers.insert("x-api-key".into(), KEY.into());
            headers.insert("anthropic-version".into(), "2026-10-21".into());
            if beta {
                headers.insert("anthropic-beta".into(), "server-side-fallback-2026-07-01".into());
            }
        }
        Gemini => {
            headers.insert("x-goog-api-key".into(), KEY.into());
        }
        OpenAiCompatible => {
            headers.insert("authorization".into(), format!("Bearer {KEY}"));
        }
    }
    headers
}

fn seconds(value: u64) -> Duration {
    Duration::from_secs(value)
}

async fn failure(kind: ProviderKind, url: &str, req: &ChatRequest, reply: Reply, attempts: u32) -> ChatFailure {
    let (provider, script) = client(kind, url, vec![reply; attempts as usize]);
    let result = provider.chat(req).await.unwrap_err();
    assert_eq!(result.attempts, attempts);
    assert_eq!(script.count(), attempts as usize);
    result
}
