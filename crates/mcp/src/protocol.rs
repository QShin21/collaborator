//! The part of MCP this server speaks, in both handshake styles the host may use.
//!
//! The host first sends `server/discover` (protocol 2026-07-28). In that style there is no
//! session: every request carries the protocol version in `params._meta`, and every result
//! declares `resultType` and names the server. An older host sends `initialize` instead.
//! Whether a request is new-style is decided per request, so nothing depends on call order.

use serde_json::{Map, Value, json};

pub const MODERN_VERSION: &str = "2026-07-28";
pub const LEGACY_VERSION: &str = "2025-06-18";
const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;

pub fn server_info() -> Value {
    json!({ "name": crate::SERVER_NAME, "title": collab_core::APP_NAME, "version": collab_core::APP_VERSION })
}

pub fn capabilities() -> Value {
    json!({ "tools": {}, "resources": {} })
}

/// True when the request was sent in the 2026-07-28 style.
pub fn is_modern(params: &Value) -> bool {
    params.get("_meta").and_then(|m| m.get(META_PROTOCOL_VERSION)).is_some()
}

/// The host's thread id for the call, stamped by the host (not by the caller).
pub fn host_thread_id(params: &Value) -> Option<String> {
    params.get("_meta").and_then(|m| m.get("threadId")).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// How long a result may be cached, in the new style. Lists are stable for a build; tool results
/// and resources are never cached.
#[derive(Clone, Copy)]
pub enum Cache {
    None,
    /// Not cacheable.
    Never,
}

/// Wrap a result object for the style the request used.
pub fn result(id: &Value, modern: bool, cache: Cache, body: Value) -> Value {
    let mut body = match body {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    if modern {
        body.insert("resultType".into(), json!("complete"));
        if matches!(cache, Cache::Never) {
            body.insert("ttlMs".into(), json!(0));
            body.insert("cacheScope".into(), json!("private"));
        }
        let meta = body.entry("_meta").or_insert_with(|| json!({}));
        if let Some(meta) = meta.as_object_mut() {
            meta.insert(META_SERVER_INFO.into(), server_info());
        }
    }
    json!({ "jsonrpc": "2.0", "id": id, "result": Value::Object(body) })
}

pub fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Answer to `server/discover`.
pub fn discover(id: &Value) -> Value {
    result(id, true, Cache::Never, json!({ "supportedVersions": [MODERN_VERSION], "capabilities": capabilities() }))
}

/// Answer to the legacy `initialize`.
pub fn initialize(id: &Value, params: &Value) -> Value {
    let version = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(LEGACY_VERSION);
    json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": version, "capabilities": capabilities(), "serverInfo": server_info() } })
}

/// A tool result. `structured` is what the caller (a hook or the panel) reads; the text block is
/// the same content for callers that only look at text.
pub fn tool_result(id: &Value, modern: bool, structured: Value, text: Option<String>, is_error: bool) -> Value {
    let text = text.unwrap_or_else(|| structured.to_string());
    let mut body = json!({ "content": [{ "type": "text", "text": text }], "structuredContent": structured });
    if is_error {
        body["isError"] = json!(true);
    }
    result(id, modern, Cache::None, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_style_results_carry_type_server_and_cache_fields() {
        let params = json!({ "_meta": { META_PROTOCOL_VERSION: MODERN_VERSION, "threadId": "th-1" } });
        assert!(is_modern(&params));
        assert_eq!(host_thread_id(&params).as_deref(), Some("th-1"));
        let r = result(&json!(7), true, Cache::Never, json!({ "tools": [] }));
        assert_eq!(r["result"]["resultType"], "complete");
        assert_eq!(r["result"]["ttlMs"], 0);
        assert_eq!(r["result"]["cacheScope"], "private");
        assert_eq!(r["result"]["_meta"][META_SERVER_INFO]["name"], crate::SERVER_NAME);
        assert_eq!(r["id"], 7);
        let d = discover(&json!(1));
        assert_eq!(d["result"]["supportedVersions"][0], MODERN_VERSION);
    }

    #[test]
    fn old_style_results_are_plain() {
        let params = json!({ "protocolVersion": "2025-06-18", "capabilities": {} });
        assert!(!is_modern(&params));
        assert_eq!(host_thread_id(&params), None);
        let r = result(&json!("a"), false, Cache::Never, json!({ "tools": [] }));
        assert_eq!(r["result"], json!({ "tools": [] }));
        let i = initialize(&json!(0), &params);
        assert_eq!(i["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(i["result"]["serverInfo"]["version"], collab_core::APP_VERSION);
    }

    #[test]
    fn tool_results_mirror_structured_content_as_text() {
        let r = tool_result(&json!(3), false, json!({ "systemMessage": "x" }), None, false);
        assert_eq!(r["result"]["content"][0]["text"], "{\"systemMessage\":\"x\"}");
        assert_eq!(r["result"]["structuredContent"]["systemMessage"], "x");
        assert!(r["result"].get("isError").is_none());
        let e = tool_result(&json!(3), true, json!({ "error": "no" }), Some("failed".into()), true);
        assert_eq!(e["result"]["isError"], true);
        assert_eq!(e["result"]["content"][0]["text"], "failed");
        assert_eq!(e["result"]["resultType"], "complete");
    }
}
