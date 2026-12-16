//! Passing hook events and panel requests on to the background worker.

use collab_core::event::{HookEnvelope, HookOutput};
use collab_ipc::{Client, IpcError, pending};
use collab_platform::Paths;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A hook must never hold a conversation up: the worker answers within this or is not waited for.
const HOOK_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a panel request waits for a worker that is just being started.
const START_WAIT: Duration = Duration::from_secs(4);
const START_POLL: Duration = Duration::from_millis(150);
/// Do not start the worker again while a start from moments ago may still be coming up.
const RESTART_GAP: Duration = Duration::from_secs(5);

/// What this process knows about the host that started it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostInfo {
    /// The `codex` executable this server was started by; the worker uses it to read history.
    pub codex_path: Option<String>,
    pub codex_home: Option<String>,
}

impl HostInfo {
    /// Look at the process tree and the environment.
    pub fn detect() -> HostInfo {
        HostInfo {
            codex_path: collab_platform::process::ancestor_exe_named("codex", 8).map(|p| p.to_string_lossy().into_owned()),
            codex_home: std::env::var("CODEX_HOME").ok().filter(|v| !v.is_empty()),
        }
    }
}

/// How to start the worker when it is not running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerLaunch {
    pub exe: PathBuf,
    pub args: Vec<String>,
}

/// An error a panel request ends in. `code` is stable; `message` is for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayError {
    pub code: String,
    pub message: String,
}

impl From<IpcError> for RelayError {
    fn from(e: IpcError) -> RelayError {
        RelayError { code: e.code().to_string(), message: e.to_string() }
    }
}

pub struct Relay {
    client: Client,
    pending_dir: PathBuf,
    launch: Option<WorkerLaunch>,
    host: HostInfo,
    client_version: OnceLock<String>,
    last_start: Mutex<Option<Instant>>,
    mismatch_told: AtomicBool,
}

impl Relay {
    /// `caller` names this process to the worker (`mcp` or `hook`).
    pub fn new(paths: &Paths, caller: &str, launch: Option<WorkerLaunch>, host: HostInfo) -> Relay {
        Relay {
            client: Client::new(collab_platform::endpoint::ipc_endpoint(paths), caller),
            pending_dir: paths.pending_dir(),
            launch,
            host,
            client_version: OnceLock::new(),
            last_start: Mutex::new(None),
            mismatch_told: AtomicBool::new(false),
        }
    }

    /// Remember the host's version the first time a request mentions it.
    pub fn note_client_version(&self, version: &str) {
        if !version.is_empty() {
            let _ = self.client_version.set(version.to_string());
        }
    }

    pub fn host_json(&self) -> Value {
        json!({ "codex_path": self.host.codex_path, "codex_home": self.host.codex_home, "client_version": self.client_version.get() })
    }

    /// Hand a hook event to the worker and return what the host should be told.
    ///
    /// When the worker is not running the event goes to the pending queue, the worker is started,
    /// and the hook answers with nothing: the conversation is never held up.
    pub async fn hook(&self, envelope: &HookEnvelope) -> HookOutput {
        let host = self.host_json();
        let first = self.client.call("hook", json!({ "envelope": envelope, "host": host }), HOOK_TIMEOUT).await;
        let answer = match first {
            Ok(answer) => answer,
            Err(IpcError::Unavailable) => {
                if let Err(e) = pending::write(&self.pending_dir, envelope, &host) {
                    collab_platform::warn!("could not queue a {} event: {e}", envelope.event.name());
                }
                self.start_worker();
                return HookOutput::default();
            }
            Err(e @ IpcError::VersionMismatch { .. }) => {
                // Say it once per host session; the panel's diagnostics keep saying it.
                return if self.mismatch_told.swap(true, Ordering::Relaxed) {
                    HookOutput::default()
                } else {
                    HookOutput { system_message: Some(format!("Collaborator：{e}。")), ..Default::default() }
                };
            }
            Err(e) => {
                collab_platform::warn!("hook {} was not delivered: {}", envelope.event.name(), e.code());
                return HookOutput::default();
            }
        };
        // With the automatic gate on, the worker asks to be waited for while the turn is checked.
        if let Some(wait_ms) = answer.get("gate_wait_ms").and_then(Value::as_u64) {
            let params = json!({ "thread_id": envelope.thread_id, "turn_id": envelope.event.turn_id(), "wait_ms": wait_ms });
            let timeout = Duration::from_millis(wait_ms) + Duration::from_secs(2);
            return match self.client.call("gate_wait", params, timeout).await {
                Ok(v) => serde_json::from_value(v).unwrap_or_default(),
                Err(e) => {
                    collab_platform::warn!("gate wait ended without a verdict: {}", e.code());
                    HookOutput::default()
                }
            };
        }
        serde_json::from_value(answer.get("output").cloned().unwrap_or(Value::Null)).unwrap_or_default()
    }

    /// Pass a panel request on. A worker that is not running is started and waited for briefly.
    pub async fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, RelayError> {
        let deadline = Instant::now() + START_WAIT;
        loop {
            match self.client.call(method, params.clone(), timeout).await {
                Err(IpcError::Unavailable) => {
                    if !self.start_worker() || Instant::now() >= deadline {
                        return Err(IpcError::Unavailable.into());
                    }
                    tokio::time::sleep(START_POLL).await;
                }
                other => return other.map_err(RelayError::from),
            }
        }
    }

    /// Start the worker unless a start was attempted moments ago. Returns false when this
    /// process has no way to start it.
    fn start_worker(&self) -> bool {
        let Some(launch) = &self.launch else { return false };
        let mut last = self.last_start.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < RESTART_GAP) {
            return true;
        }
        *last = Some(Instant::now());
        match collab_platform::process::spawn_detached(&launch.exe, launch.args.clone(), &[]) {
            Ok(pid) => {
                collab_platform::info!("started the worker (pid {pid})");
                true
            }
            Err(e) => {
                collab_platform::warn!("could not start the worker at {}: {e}", launch.exe.display());
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use collab_core::event::{Delivery, HookEvent};
    use collab_ipc::{Handler, Listener, Request, RpcError, serve};
    use std::sync::Arc;
    use tokio::sync::watch;

    fn stop_envelope() -> HookEnvelope {
        HookEnvelope {
            thread_id: "th-1".into(),
            session_id: Some("th-1".into()),
            received_at_ms: 1_700_000_000_000,
            delivery: Delivery::McpTool,
            agent_id: None,
            event: HookEvent::Stop { turn_id: "turn-1".into(), last_assistant_message: Some("done".into()), stop_hook_active: false },
        }
    }

    struct FakeWorker {
        seen: Mutex<Vec<(String, Value)>>,
        gate: bool,
    }

    impl Handler for FakeWorker {
        async fn handle(&self, request: Request) -> Result<Value, RpcError> {
            self.seen.lock().unwrap().push((request.method.clone(), request.params.clone()));
            match request.method.as_str() {
                "hook" if self.gate => Ok(json!({ "gate_wait_ms": 50 })),
                "hook" => Ok(json!({ "output": { "system_message": "Collaborator：评审有结论了。" } })),
                "gate_wait" => Ok(json!({ "block_reason": "独立评审认为这一轮还不能结束：" })),
                "panel.snapshot" => Ok(json!({ "version": 3 })),
                _ => Err(RpcError::not_found("没有这个方法")),
            }
        }
    }

    fn start(paths: &Paths, gate: bool) -> (Arc<FakeWorker>, watch::Sender<bool>) {
        let worker = Arc::new(FakeWorker { seen: Mutex::new(Vec::new()), gate });
        let listener = Listener::bind(&collab_platform::endpoint::ipc_endpoint(paths)).unwrap();
        let (tx, rx) = watch::channel(false);
        tokio::spawn(serve(listener, worker.clone(), rx));
        (worker, tx)
    }

    #[tokio::test]
    async fn a_hook_reaches_the_worker_with_host_facts_and_brings_back_its_output() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path());
        let (worker, _stop) = start(&paths, false);
        let relay = Relay::new(&paths, "mcp", None, HostInfo { codex_path: Some("/opt/codex".into()), codex_home: None });
        relay.note_client_version("0.178.0");
        let out = relay.hook(&stop_envelope()).await;
        assert_eq!(out.system_message.as_deref(), Some("Collaborator：评审有结论了。"));
        let seen = worker.seen.lock().unwrap();
        assert_eq!(seen[0].0, "hook");
        assert_eq!(seen[0].1["envelope"]["thread_id"], "th-1");
        assert_eq!(seen[0].1["envelope"]["event"], "Stop");
        assert_eq!(seen[0].1["host"]["codex_path"], "/opt/codex");
        assert_eq!(seen[0].1["host"]["client_version"], "0.178.0");
    }

    #[tokio::test]
    async fn with_the_gate_on_the_relay_waits_for_the_verdict() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path());
        let (worker, _stop) = start(&paths, true);
        let relay = Relay::new(&paths, "mcp", None, HostInfo::default());
        let out = relay.hook(&stop_envelope()).await;
        assert!(out.block_reason.unwrap().starts_with("独立评审认为"));
        let seen = worker.seen.lock().unwrap();
        assert_eq!(seen.iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(), ["hook", "gate_wait"]);
        assert_eq!(seen[1].1["turn_id"], "turn-1");
    }

    #[tokio::test]
    async fn without_a_worker_the_event_is_queued_and_the_hook_answers_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path());
        let relay = Relay::new(&paths, "mcp", None, HostInfo::default());
        let started = Instant::now();
        assert!(relay.hook(&stop_envelope()).await.is_empty());
        assert!(started.elapsed() < Duration::from_secs(1));
        let queued = pending::drain(&paths.pending_dir(), 1_700_000_000_500);
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].envelope.thread_id, "th-1");
    }

    #[tokio::test]
    async fn panel_calls_pass_results_and_errors_through() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path());
        let (_worker, _stop) = start(&paths, false);
        let relay = Relay::new(&paths, "mcp", None, HostInfo::default());
        assert_eq!(relay.call("panel.snapshot", json!({}), Duration::from_secs(2)).await.unwrap()["version"], 3);
        let err = relay.call("panel.nope", json!({}), Duration::from_secs(2)).await.unwrap_err();
        assert_eq!(err.code, "not_found");
    }

    #[tokio::test]
    async fn a_panel_call_without_a_worker_fails_fast_when_it_cannot_be_started() {
        let tmp = tempfile::tempdir().unwrap();
        let relay = Relay::new(&Paths::at(tmp.path()), "mcp", None, HostInfo::default());
        let err = relay.call("panel.snapshot", json!({}), Duration::from_secs(2)).await.unwrap_err();
        assert_eq!(err.code, "worker_unavailable");
        assert!(err.message.contains("后台进程没有运行"));
    }

    #[tokio::test]
    async fn a_panel_call_waits_for_a_worker_that_is_coming_up() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path());
        // The "launch" is a program that exists and exits at once; the worker itself appears a
        // moment later, as it does when a real start takes a little while.
        let exe = std::env::current_exe().unwrap();
        let launch = WorkerLaunch { exe, args: vec!["--list".into(), "--ignored".into(), "no-such-test-name".into()] };
        let relay = Relay::new(&paths, "mcp", Some(launch), HostInfo::default());
        let paths2 = paths.clone();
        let late = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            start(&paths2, false)
        });
        assert_eq!(relay.call("panel.snapshot", json!({}), Duration::from_secs(2)).await.unwrap()["version"], 3);
        let _keep = late.await.unwrap();
    }
}
