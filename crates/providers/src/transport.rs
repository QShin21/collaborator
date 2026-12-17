//! The HTTP boundary is deliberately small so tests can script arbitrary chunk boundaries.

use crate::{Provider, ProviderError};
use reqwest::{Client, Proxy, Url};
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

pub struct HttpRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub timeout: Duration,
}

pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Box<dyn Body>,
}

type Chunk<'a> = Pin<Box<dyn Future<Output = Result<Option<Vec<u8>>, TransportError>> + Send + 'a>>;

pub trait Body: Send {
    fn chunk(&mut self) -> Chunk<'_>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    Connect(String),
    Io(String),
    Timeout,
}

pub trait Transport: Send + Sync + 'static {
    fn send(&self, request: HttpRequest) -> Pin<Box<dyn Future<Output = Result<HttpResponse, TransportError>> + Send + '_>>;
}

pub(crate) fn user_agent() -> String {
    format!("Collaborator/{}", collab_core::APP_VERSION)
}

pub(crate) fn is_local(host: &str) -> bool {
    host == "localhost" || host == "[::1]" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub(crate) fn base_url(raw: &str) -> Result<Url, ProviderError> {
    let invalid = || ProviderError::Config("Invalid base URL".into());
    let raw = raw.trim();
    let url = Url::parse(raw).map_err(|_| invalid())?;
    if !raw.contains("://") || !url.has_host() || url.query().is_some() || url.fragment().is_some() || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid());
    }
    Ok(url)
}

pub(crate) fn proxy(raw: &str) -> Result<Proxy, ProviderError> {
    let invalid = || ProviderError::Config("Invalid proxy URL".into());
    let url = Url::parse(raw).map_err(|_| invalid())?;
    if !raw.contains("://") || !matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h") || !url.has_host() {
        return Err(invalid());
    }
    Proxy::all(url).map_err(|_| invalid())
}

struct HttpClient(Client);
struct ResponseBody(reqwest::Response);

pub(crate) fn client(local: bool, proxy: Option<Proxy>) -> Result<impl Transport, ProviderError> {
    // Let the chat loop count every attempt and own the entire retry budget.
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(15))
        .user_agent(user_agent());
    if local {
        builder = builder.no_proxy();
    } else if let Some(proxy) = proxy {
        builder = builder.proxy(proxy);
    }
    builder.build().map(HttpClient).map_err(|_| ProviderError::Config("Cannot build HTTP client".into()))
}

fn transport_error(error: reqwest::Error) -> TransportError {
    // The error chain can include a destination URL, proxy credentials or header values.
    if error.is_timeout() {
        TransportError::Timeout
    } else if error.is_connect() {
        TransportError::Connect("Connection failed".into())
    } else {
        TransportError::Io("HTTP transfer failed".into())
    }
}

impl Transport for HttpClient {
    fn send(&self, request: HttpRequest) -> Pin<Box<dyn Future<Output = Result<HttpResponse, TransportError>> + Send + '_>> {
        Box::pin(async move {
            let mut builder = match request.method {
                "GET" => self.0.get(request.url),
                "POST" => self.0.post(request.url),
                _ => return Err(TransportError::Io("Unsupported method".into())),
            };
            for (name, value) in request.headers {
                if matches!(name.as_str(), "x-api-key" | "x-goog-api-key" | "authorization") {
                    let secret = crate::ApiKey(value);
                    let mut header = reqwest::header::HeaderValue::from_str(&secret.0).map_err(|_| TransportError::Io("Invalid header".into()))?;
                    header.set_sensitive(true);
                    builder = builder.header(name, header);
                } else {
                    builder = builder.header(name, value);
                }
            }
            if let Some(body) = request.body {
                builder = builder.body(body);
            }
            // reqwest's total timeout remains attached to the response until the body ends.
            let response = builder.timeout(request.timeout).send().await.map_err(transport_error)?;
            let headers = response.headers().iter().filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned()))).collect();
            Ok(HttpResponse { status: response.status().as_u16(), headers, body: Box::new(ResponseBody(response)) })
        })
    }
}

impl Body for ResponseBody {
    fn chunk(&mut self) -> Chunk<'_> {
        Box::pin(async move { self.0.chunk().await.map(|chunk| chunk.map(|bytes| bytes.to_vec())).map_err(transport_error) })
    }
}

pub(crate) fn deadline(timeout: Duration) -> Result<Instant, ProviderError> {
    if timeout.is_zero() {
        return Err(ProviderError::Config("Timeout must be positive".into()));
    }
    Instant::now().checked_add(timeout).ok_or_else(|| ProviderError::Config("Timeout too large".into()))
}

pub(crate) fn remaining(end: Instant) -> Result<Duration, ProviderError> {
    end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()).ok_or(ProviderError::Timeout)
}

impl Provider {
    async fn wait_for<T>(&self, end: Instant, operation: impl Future<Output = Result<T, TransportError>>) -> Result<T, ProviderError> {
        // Always check the clock, even for a transport that yields ready chunks indefinitely.
        remaining(end)?;
        let result = timeout_at(end, operation).await.map_err(|_| ProviderError::Timeout)?;
        remaining(end)?;
        result.map_err(|error| match error {
            TransportError::Timeout => ProviderError::Timeout,
            TransportError::Io(message) | TransportError::Connect(message) => ProviderError::Network(self.clean(&message)),
        })
    }

    pub(crate) async fn send(&self, request: HttpRequest, end: Instant) -> Result<HttpResponse, ProviderError> {
        self.wait_for(end, self.transport.send(request)).await
    }

    pub(crate) async fn chunk(&self, body: &mut dyn Body, end: Instant) -> Result<Option<Vec<u8>>, ProviderError> {
        self.wait_for(end, body.chunk()).await
    }

    pub(crate) async fn read_body(&self, body: &mut dyn Body, end: Instant, limit: usize) -> Result<Vec<u8>, ProviderError> {
        let mut data = Vec::new();
        while let Some(chunk) = self.chunk(body, end).await? {
            let space = limit - data.len();
            data.extend(chunk.into_iter().take(space));
            if data.len() == limit {
                break;
            }
        }
        Ok(data)
    }
}

impl HttpResponse {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}
