//! Message shapes and errors of the local protocol.

use collab_core::IPC_PROTOCOL_VERSION;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Upper bound for one message. A panel snapshot is tens of kilobytes; anything near this size
/// is a bug or an attack, and the connection is dropped.
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// Protocol version of the sender.
    pub v: u32,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
    /// Who is asking: `mcp`, `hook`, `settings`, `cli`.
    #[serde(default)]
    pub client: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    /// Protocol version of the worker.
    pub v: u32,
    pub id: u64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub result: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

/// An error the worker reports for one request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    /// Stable machine-readable code: `version_mismatch`, `unknown_method`, `bad_params`,
    /// `not_found`, `not_allowed`, `busy`, `internal`.
    pub code: String,
    /// Text that may be shown to the user.
    pub message: String,
}

impl RpcError {
    pub fn new(code: &str, message: impl Into<String>) -> RpcError {
        RpcError { code: code.to_string(), message: message.into() }
    }

    pub fn bad_params(message: impl Into<String>) -> RpcError {
        RpcError::new("bad_params", message)
    }

    pub fn not_found(message: impl Into<String>) -> RpcError {
        RpcError::new("not_found", message)
    }

    pub fn internal(message: impl Into<String>) -> RpcError {
        RpcError::new("internal", message)
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl Response {
    pub fn ok(id: u64, result: Value) -> Response {
        Response { v: IPC_PROTOCOL_VERSION, id, ok: true, result, error: None }
    }

    pub fn err(id: u64, error: RpcError) -> Response {
        Response { v: IPC_PROTOCOL_VERSION, id, ok: false, result: Value::Null, error: Some(error) }
    }
}

/// What can go wrong for a caller of the worker.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    /// Nothing is listening: the worker is not running.
    #[error("后台进程没有运行")]
    Unavailable,
    /// The endpoint exists but belongs to someone else, so nothing was sent to it.
    #[error("本机端点不属于当前用户，已拒绝连接")]
    Untrusted,
    #[error("后台进程的版本（协议 {theirs}）与当前程序（协议 {ours}）不一致，请重新安装或重启 Collaborator")]
    VersionMismatch { ours: u32, theirs: u32 },
    #[error("后台进程没有在规定时间内应答")]
    Timeout,
    #[error("{0}")]
    Remote(RpcError),
    #[error("本机协议错误：{0}")]
    Protocol(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl IpcError {
    /// The worker could not be reached at all (as opposed to answering with an error).
    pub fn is_unavailable(&self) -> bool {
        matches!(self, IpcError::Unavailable)
    }

    pub fn code(&self) -> &str {
        match self {
            IpcError::Unavailable => "worker_unavailable",
            IpcError::Untrusted => "untrusted_endpoint",
            IpcError::VersionMismatch { .. } => "version_mismatch",
            IpcError::Timeout => "timeout",
            IpcError::Remote(e) => &e.code,
            IpcError::Protocol(_) => "protocol",
            IpcError::Io(_) => "io",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn responses_omit_empty_parts() {
        let ok = serde_json::to_value(Response::ok(3, json!({ "a": 1 }))).unwrap();
        assert_eq!(ok, json!({ "v": IPC_PROTOCOL_VERSION, "id": 3, "ok": true, "result": { "a": 1 } }));
        let err = serde_json::to_value(Response::err(4, RpcError::not_found("没有这条对话"))).unwrap();
        assert_eq!(err, json!({ "v": IPC_PROTOCOL_VERSION, "id": 4, "ok": false, "error": { "code": "not_found", "message": "没有这条对话" } }));
    }

    #[test]
    fn requests_tolerate_missing_optional_fields() {
        let r: Request = serde_json::from_value(json!({ "v": 1, "id": 9, "method": "health" })).unwrap();
        assert_eq!((r.params, r.client.as_str()), (Value::Null, ""));
    }
}
