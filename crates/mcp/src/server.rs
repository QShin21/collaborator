//! The stdio loop: read requests from the host, answer them, never block one on another.

use crate::protocol::{self, Cache};
use crate::relay::{HostInfo, Relay, WorkerLaunch};
use crate::{tools, ui};
use collab_core::event::{Delivery, HookEnvelope, HookEvent};
use collab_core::util::now_ms;
use collab_platform::Paths;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

/// Panel requests are answered from the worker's database; this is generous.
const PANEL_TIMEOUT: Duration = Duration::from_secs(15);
/// Listing a provider's models or testing a connection goes out to the network.
const NETWORK_TIMEOUT: Duration = Duration::from_secs(40);
/// The longest a snapshot request may wait for a change before answering "nothing new".
const MAX_SNAPSHOT_WAIT_MS: u64 = 25_000;

pub struct Config {
    pub paths: Paths,
    pub launch: Option<WorkerLaunch>,
    pub host: HostInfo,
}

/// Serve on the process's standard streams until the host closes them.
pub async fn run_stdio(config: Config) -> std::io::Result<()> {
    let relay = Arc::new(Relay::new(&config.paths, "mcp", config.launch, config.host));
    serve(BufReader::new(tokio::io::stdin()), tokio::io::stdout(), relay).await
}

pub async fn serve<R, W>(reader: R, writer: W, relay: Arc<Relay>) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    // One writer task owns the output so concurrent answers never interleave.
    let (tx, mut rx) = mpsc::channel::<String>(64);
    let writing = tokio::spawn(async move {
        let mut writer = writer;
        while let Some(mut line) = rx.recv().await {
            line.push('\n');
            writer.write_all(line.as_bytes()).await?;
            writer.flush().await?;
        }
        Ok::<(), std::io::Error>(())
    });

    let mut lines = reader.lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(m) => m,
            Err(_) => {
                let _ = tx.send(protocol::error(&Value::Null, -32700, "Parse error").to_string()).await;
                continue;
            }
        };
        // Notifications (no id) and stray responses (no method) need no answer.
        let (Some(id), Some(method)) = (message.get("id").cloned(), message.get("method").and_then(Value::as_str).map(str::to_string)) else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
        let relay = relay.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            let answer = handle(&relay, &id, &method, &params).await;
            let _ = tx.send(answer.to_string()).await;
        });
    }
    drop(tx);
    writing.await.unwrap_or(Ok(()))
}

async fn handle(relay: &Relay, id: &Value, method: &str, params: &Value) -> Value {
    let modern = protocol::is_modern(params);
    note_client(relay, method, params);
    match method {
        "server/discover" => protocol::discover(id),
        "initialize" => protocol::initialize(id, params),
        "ping" => protocol::result(id, modern, Cache::None, json!({})),
        "tools/list" => protocol::result(id, modern, Cache::Never, json!({ "tools": tools::list() })),
        "resources/list" => protocol::result(id, modern, Cache::Never, json!({ "resources": ui::list() })),
        "resources/templates/list" => protocol::result(id, modern, Cache::Never, json!({ "resourceTemplates": [] })),
        "prompts/list" => protocol::result(id, modern, Cache::Never, json!({ "prompts": [] })),
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or_default();
            match ui::read(uri) {
                Some(item) => protocol::result(id, modern, Cache::Never, json!({ "contents": [item] })),
                None => protocol::error(id, -32002, &format!("Resource not found: {uri}")),
            }
        }
        "tools/call" => call_tool(relay, id, modern, params).await,
        _ => protocol::error(id, protocol::METHOD_NOT_FOUND, &format!("Method not found: {method}")),
    }
}

fn note_client(relay: &Relay, method: &str, params: &Value) {
    let info = if method == "initialize" { params.get("clientInfo") } else { params.get("_meta").and_then(|m| m.get("io.modelcontextprotocol/clientInfo")) };
    if let Some(version) = info.and_then(|i| i.get("version")).and_then(Value::as_str) {
        relay.note_client_version(version);
    }
}

async fn call_tool(relay: &Relay, id: &Value, modern: bool, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
    let empty = json!({});
    let args = params.get("arguments").filter(|a| a.is_object()).unwrap_or(&empty);
    let host_thread = protocol::host_thread_id(params);

    if name == tools::OBSERVE {
        let output = observe(relay, args, host_thread).await;
        return protocol::tool_result(id, modern, output, None, false);
    }

    let (method, threaded, timeout) = match name {
        tools::OPEN_THREAD => ("panel.open", true, PANEL_TIMEOUT),
        tools::OPEN_HOME => ("home.open", false, PANEL_TIMEOUT),
        other => match tools::panel_tool(other) {
            Some((method, threaded)) => (method, threaded, timeout_for(method, args)),
            None => return protocol::error(id, protocol::INVALID_PARAMS, &format!("Unknown tool: {name}")),
        },
    };
    // The page never chooses a conversation. The host says which one a call belongs to; calls
    // after the first also carry the token the worker issued for it, and the worker checks both.
    let forwarded = json!({ "args": args, "host_thread_id": host_thread, "threaded": threaded, "host": relay.host_json() });
    let structured = match relay.call(method, forwarded, timeout).await {
        Ok(Value::Object(mut body)) => {
            body.entry("ok").or_insert(json!(true));
            Value::Object(body)
        }
        Ok(other) => json!({ "ok": true, "value": other }),
        Err(e) => json!({ "ok": false, "error": { "code": e.code, "message": e.message } }),
    };
    // What the assistant would see if it ever saw this result: a neutral line, no data.
    let text = match name {
        tools::OPEN_THREAD | tools::OPEN_HOME => "Collaborator 面板已打开。".to_string(),
        _ => "ok".to_string(),
    };
    protocol::tool_result(id, modern, structured, Some(text), false)
}

fn timeout_for(method: &str, args: &Value) -> Duration {
    match method {
        "panel.snapshot" => {
            let wait = args.get("wait_ms").and_then(Value::as_u64).unwrap_or(0).min(MAX_SNAPSHOT_WAIT_MS);
            Duration::from_millis(wait) + Duration::from_secs(5)
        }
        "home.models" | "health" => NETWORK_TIMEOUT,
        _ => PANEL_TIMEOUT,
    }
}

/// A hook event. The thread is the one the host stamped on the call; the session id inside the
/// arguments is only a fallback for hosts that stamp nothing (on this host the two are equal).
async fn observe(relay: &Relay, args: &Value, host_thread: Option<String>) -> Value {
    let Some((event, session_id)) = HookEvent::from_hook_args(args) else {
        return json!({});
    };
    let Some(thread_id) = host_thread.or_else(|| session_id.clone()) else {
        collab_platform::warn!("a {} event arrived without a thread id and was dropped", event.name());
        return json!({});
    };
    let name = event.name();
    let agent_id = HookEvent::agent_id_of(args);
    let envelope = HookEnvelope { thread_id, session_id, received_at_ms: now_ms(), delivery: Delivery::McpTool, agent_id, event };
    if envelope.is_subagent() {
        // A sub-agent the model started is not a conversation the user is having.
        return json!({});
    }
    relay.hook(&envelope).await.to_host_json(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use collab_ipc::{Handler, Listener, Request, RpcError, pending};
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, duplex};
    use tokio::sync::watch;

    const MODERN_META: &str = r#""io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"codex-mcp-client","version":"0.178.0-alpha.5"}"#;

    struct FakeWorker {
        seen: Mutex<Vec<(String, Value)>>,
    }

    impl Handler for FakeWorker {
        async fn handle(&self, request: Request) -> Result<Value, RpcError> {
            self.seen.lock().unwrap().push((request.method.clone(), request.params.clone()));
            match request.method.as_str() {
                "hook" => {
                    let event = request.params["envelope"]["event"].as_str().unwrap_or_default().to_string();
                    Ok(match event.as_str() {
                        "UserPromptSubmit" => json!({ "output": { "additional_context": "以下是独立评审模型对这条对话的意见" } }),
                        "Stop" => json!({ "output": { "system_message": "Collaborator：方向可能偏离。" } }),
                        _ => json!({ "output": {} }),
                    })
                }
                "panel.open" => Ok(json!({ "token": "tok-1", "thread_id": request.params["host_thread_id"] })),
                "panel.snapshot" => {
                    if request.params["args"]["slow"] == true {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                    Ok(json!({ "version": 9 }))
                }
                "panel.decide" => Err(RpcError::new("bad_token", "面板令牌无效")),
                _ => Err(RpcError::not_found("没有这个方法")),
            }
        }
    }

    /// Run the server against scripted input and return its output lines keyed by request id.
    async fn run(paths: &Paths, input: &str, with_worker: bool) -> (std::collections::HashMap<String, Value>, Option<Arc<FakeWorker>>) {
        let worker = if with_worker {
            let worker = Arc::new(FakeWorker { seen: Mutex::new(Vec::new()) });
            let listener = Listener::bind(&collab_platform::endpoint::ipc_endpoint(paths)).unwrap();
            let (tx, rx) = watch::channel(false);
            tokio::spawn(collab_ipc::serve(listener, worker.clone(), rx));
            std::mem::forget(tx);
            Some(worker)
        } else {
            None
        };
        let relay = Arc::new(Relay::new(paths, "mcp", None, HostInfo { codex_path: Some("/opt/codex".into()), codex_home: None }));
        let (out_write, mut out_read) = duplex(1 << 20);
        serve(BufReader::new(input.as_bytes()), out_write, relay).await.unwrap();
        // Answers are written by tasks that may still be running when the input ends.
        let expected = input.lines().filter(|l| l.contains("\"id\"") && l.contains("\"method\"")).count();
        let mut text = String::new();
        let mut buf = [0u8; 65536];
        while text.lines().count() < expected {
            let n = tokio::time::timeout(Duration::from_secs(5), out_read.read(&mut buf)).await.expect("server answered in time").unwrap();
            if n == 0 {
                break;
            }
            text.push_str(std::str::from_utf8(&buf[..n]).unwrap());
        }
        let answers = text.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).map(|v| (v["id"].to_string(), v)).collect();
        (answers, worker)
    }

    #[tokio::test]
    async fn new_style_handshake_lists_tools_and_serves_the_panel() {
        let tmp = tempfile::tempdir().unwrap();
        let input = format!(
            concat!(
                r#"{{"jsonrpc":"2.0","id":0,"method":"server/discover","params":{{"_meta":{{{m}}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{{"_meta":{{{m},"progressToken":0}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{{"uri":"{uri}","_meta":{{{m}}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{{"uri":"ui://x/none","_meta":{{{m}}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":4,"method":"sampling/createMessage","params":{{}}}}"#,
                "\n",
                "this is not json\n",
            ),
            m = MODERN_META,
            uri = ui::panel_uri()
        );
        let (answers, _) = run(&Paths::at(tmp.path()), &input, false).await;
        assert_eq!(answers["0"]["result"]["supportedVersions"][0], "2026-07-28");
        assert_eq!(answers["0"]["result"]["resultType"], "complete");
        let tool_names: Vec<&str> = answers["1"]["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(tool_names.contains(&"observe") && tool_names.contains(&"collaborator_thread") && tool_names.contains(&"snapshot"));
        assert_eq!(answers["1"]["result"]["ttlMs"], 0);
        assert_eq!(answers["2"]["result"]["contents"][0]["mimeType"], ui::MIME);
        assert_eq!(answers["3"]["error"]["code"], -32002);
        assert_eq!(answers["4"]["error"]["code"], -32601);
        assert_eq!(answers["null"]["error"]["code"], -32700);
    }

    #[tokio::test]
    async fn old_style_handshake_gets_plain_results() {
        let tmp = tempfile::tempdir().unwrap();
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":"a","method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"x","version":"1"}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":"b","method":"tools/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":"c","method":"ping"}"#,
            "\n"
        );
        let (answers, _) = run(&Paths::at(tmp.path()), input, false).await;
        assert_eq!(answers["\"a\""]["result"]["protocolVersion"], "2025-06-18");
        assert!(answers["\"b\""]["result"].get("resultType").is_none());
        assert!(answers["\"b\""]["result"]["tools"].as_array().unwrap().len() > 10);
        assert_eq!(answers["\"c\""]["result"], json!({}));
    }

    #[tokio::test]
    async fn hooks_are_stamped_with_the_host_thread_and_answered_in_the_host_format() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path());
        let input = format!(
            concat!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"observe","arguments":{{"event":"UserPromptSubmit","session_id":"th-A","turn_id":"turn-1","prompt":"导入订单"}},"_meta":{{{m},"threadId":"th-A"}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"observe","arguments":{{"event":"Stop","session_id":"th-A","turn_id":"turn-1","last_assistant_message":"好了","stop_hook_active":false}},"_meta":{{{m},"threadId":"th-A"}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"observe","arguments":{{"event":"PostToolUse","session_id":"th-A"}},"_meta":{{{m},"threadId":"th-A"}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{{"name":"observe","arguments":{{"event":"SessionStart","session_id":"sess-only","agent_id":"${{agent_id}}","source":"startup","cwd":"${{cwd}}"}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{{"name":"observe","arguments":{{"event":"UserPromptSubmit","session_id":"th-A","turn_id":"c-1","prompt":"子任务"}},"_meta":{{{m},"threadId":"th-child"}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{{"name":"observe","arguments":{{"event":"UserPromptSubmit","session_id":"th-A","agent_id":"th-child","turn_id":"c-2","prompt":"子任务"}},"_meta":{{{m},"threadId":"th-A"}}}}}}"#,
                "\n",
            ),
            m = MODERN_META
        );
        let (answers, worker) = run(&paths, &input, true).await;
        let ups = &answers["1"]["result"]["structuredContent"];
        assert_eq!(ups["hookSpecificOutput"]["hookEventName"], "UserPromptSubmit");
        assert!(ups["hookSpecificOutput"]["additionalContext"].as_str().unwrap().starts_with("以下是独立评审模型"));
        assert_eq!(answers["1"]["result"]["content"][0]["text"], ups.to_string());
        assert_eq!(answers["2"]["result"]["structuredContent"]["systemMessage"], "Collaborator：方向可能偏离。");
        assert_eq!(answers["3"]["result"]["structuredContent"], json!({}), "events Collaborator does not subscribe to are ignored");
        assert_eq!(answers["4"]["result"]["structuredContent"], json!({}));
        let seen = worker.unwrap().seen.lock().unwrap().clone();
        let hooks: Vec<&Value> = seen.iter().filter(|(m, _)| m == "hook").map(|(_, p)| p).collect();
        assert_eq!(hooks.len(), 3);
        let by_event = |e: &str| hooks.iter().find(|p| p["envelope"]["event"] == e).unwrap();
        assert_eq!(by_event("UserPromptSubmit")["envelope"]["thread_id"], "th-A");
        assert_eq!(by_event("UserPromptSubmit")["envelope"]["session_id"], "th-A");
        assert_eq!(answers["5"]["result"]["structuredContent"], json!({}), "a sub-agent's event (its session is its parent's) is answered and dropped");
        assert_eq!(answers["6"]["result"]["structuredContent"], json!({}), "so is one the host marked with the agent's id");
        assert!(hooks.iter().all(|p| p["envelope"]["turn_id"] != "c-1" && p["envelope"]["turn_id"] != "c-2"));
        assert_eq!(by_event("UserPromptSubmit")["host"]["client_version"], "0.178.0-alpha.5");
        assert_eq!(by_event("SessionStart")["envelope"]["thread_id"], "sess-only", "without a host stamp the session id stands in");
        assert_eq!(by_event("SessionStart")["envelope"]["cwd"], Value::Null, "an unfilled template is treated as missing");
    }

    #[tokio::test]
    async fn panel_tools_forward_the_host_thread_and_wrap_results_and_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path());
        let input = format!(
            concat!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"collaborator_thread","arguments":{{}},"_meta":{{{m},"threadId":"th-A"}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"snapshot","arguments":{{"token":"tok-1","thread_id":"th-OTHER"}},"_meta":{{{m}}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"decide","arguments":{{"token":"bad"}},"_meta":{{{m},"threadId":"th-A"}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{{"name":"no_such_tool","arguments":{{}}}}}}"#,
                "\n",
            ),
            m = MODERN_META
        );
        let (answers, worker) = run(&paths, &input, true).await;
        let opened = &answers["1"]["result"];
        assert_eq!(opened["structuredContent"], json!({ "ok": true, "token": "tok-1", "thread_id": "th-A" }));
        assert_eq!(opened["content"][0]["text"], "Collaborator 面板已打开。", "the text block carries no data");
        assert_eq!(answers["2"]["result"]["structuredContent"]["version"], 9);
        assert_eq!(answers["3"]["result"]["structuredContent"], json!({ "ok": false, "error": { "code": "bad_token", "message": "面板令牌无效" } }));
        assert!(answers["3"]["result"].get("isError").is_none());
        assert_eq!(answers["4"]["error"]["code"], -32602);
        let seen = worker.unwrap().seen.lock().unwrap().clone();
        let snapshot = &seen.iter().find(|(m, _)| m == "panel.snapshot").unwrap().1;
        assert_eq!(snapshot["host_thread_id"], Value::Null, "a thread id inside the arguments is not promoted to a host stamp");
        assert_eq!(snapshot["threaded"], true);
        assert_eq!(snapshot["args"]["token"], "tok-1");
    }

    #[tokio::test]
    async fn a_slow_panel_request_does_not_hold_up_a_hook() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path());
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"snapshot","arguments":{"slow":true}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"observe","arguments":{"event":"Stop","session_id":"s","turn_id":"t"},"_meta":{"threadId":"th"}}}"#,
            "\n",
        );
        let worker = Arc::new(FakeWorker { seen: Mutex::new(Vec::new()) });
        let listener = Listener::bind(&collab_platform::endpoint::ipc_endpoint(&paths)).unwrap();
        let (_tx, rx) = watch::channel(false);
        tokio::spawn(collab_ipc::serve(listener, worker, rx));
        let relay = Arc::new(Relay::new(&paths, "mcp", None, HostInfo::default()));
        let (out_write, out_read) = duplex(1 << 20);
        let serving = tokio::spawn(serve(BufReader::new(input.as_bytes()), out_write, relay));
        let mut lines = BufReader::new(out_read).lines();
        let first: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(first["id"], 2, "the hook's answer comes first");
        let second: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(second["id"], 1);
        serving.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn with_no_worker_hooks_answer_empty_and_queue_and_the_panel_is_told() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path());
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"observe","arguments":{"event":"Stop","session_id":"th-Q","turn_id":"t"},"_meta":{"threadId":"th-Q"}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"collaborator_thread","arguments":{},"_meta":{"threadId":"th-Q"}}}"#,
            "\n",
        );
        let (answers, _) = run(&paths, input, false).await;
        assert_eq!(answers["1"]["result"]["structuredContent"], json!({}));
        assert_eq!(answers["2"]["result"]["structuredContent"]["error"]["code"], "worker_unavailable");
        let queued = pending::drain(&paths.pending_dir(), now_ms());
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].envelope.thread_id, "th-Q");
    }
}
