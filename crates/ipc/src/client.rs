//! Calling the worker.

use crate::proto::{IpcError, MAX_LINE_BYTES, Request, Response};
use crate::transport;
use collab_core::IPC_PROTOCOL_VERSION;
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A caller of the worker. Every call uses its own connection, so a slow call never holds up
/// another one.
#[derive(Debug, Clone)]
pub struct Client {
    endpoint: String,
    name: String,
}

impl Client {
    /// `name` says who is calling (`mcp`, `hook`, `settings`, `cli`); the worker logs it.
    pub fn new(endpoint: impl Into<String>, name: impl Into<String>) -> Client {
        Client { endpoint: endpoint.into(), name: name.into() }
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub async fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, IpcError> {
        match tokio::time::timeout(timeout, self.call_inner(method, params)).await {
            Ok(result) => result,
            Err(_) => Err(IpcError::Timeout),
        }
    }

    async fn call_inner(&self, method: &str, params: Value) -> Result<Value, IpcError> {
        let stream = transport::connect(&self.endpoint).await.map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => IpcError::Unavailable,
            std::io::ErrorKind::PermissionDenied => IpcError::Untrusted,
            _ => IpcError::Io(e),
        })?;
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let request = Request { v: IPC_PROTOCOL_VERSION, id, method: method.to_string(), params, client: self.name.clone() };
        let mut line = serde_json::to_vec(&request).map_err(|e| IpcError::Protocol(e.to_string()))?;
        line.push(b'\n');
        let (read, mut write) = tokio::io::split(stream);
        write.write_all(&line).await?;
        write.flush().await?;
        let mut reader = BufReader::new(read.take(MAX_LINE_BYTES as u64));
        let mut answer = String::new();
        let n = reader.read_line(&mut answer).await?;
        if n == 0 {
            // The worker closed the connection without answering: it is shutting down.
            return Err(IpcError::Unavailable);
        }
        let response: Response = serde_json::from_str(&answer).map_err(|e| IpcError::Protocol(e.to_string()))?;
        if response.v != IPC_PROTOCOL_VERSION {
            return Err(IpcError::VersionMismatch { ours: IPC_PROTOCOL_VERSION, theirs: response.v });
        }
        if response.id != id {
            return Err(IpcError::Protocol("应答的编号与请求不符".into()));
        }
        match (response.ok, response.error) {
            (true, _) => Ok(response.result),
            (false, Some(e)) if e.code == "version_mismatch" => Err(IpcError::VersionMismatch { ours: IPC_PROTOCOL_VERSION, theirs: response.v }),
            (false, Some(e)) => Err(IpcError::Remote(e)),
            (false, None) => Err(IpcError::Protocol("失败的应答里没有错误信息".into())),
        }
    }
}
