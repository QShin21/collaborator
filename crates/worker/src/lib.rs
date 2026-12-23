//! The background worker.
//!
//! One instance per user. It owns the database, takes in hook events from the MCP server,
//! reads conversation history from the host, asks the reviewer models and keeps what the panel
//! shows. It can be stopped at any moment: everything it is in the middle of is written down
//! and picked up again on the next start.

mod app;
mod giveback;
mod history;
mod home;
mod intake;
mod lane;
mod models;
mod panel;
mod publish;
mod rpc;
#[cfg(test)]
mod scenarios;
mod snapshot;
mod steps;
mod sync;
mod token;

pub use app::{App, HostFacts};
pub use home::connection_reason;

use collab_core::util::now_ms;
use collab_ipc::{Listener, pending};
use collab_platform::Paths;
use collab_storage::Store;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

pub struct Options {
    pub paths: Paths,
    /// Also write log lines to standard error (development runs).
    pub log_to_stderr: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The worker ran and was asked to stop.
    Stopped,
    /// Another worker already serves this user; this one did nothing.
    AlreadyRunning,
}

const HOUSEKEEPING_EVERY: Duration = Duration::from_secs(5);
const RETENTION_EVERY_MS: i64 = 60 * 60 * 1000;
/// Conversations with an event this recently are looked at when the worker starts.
const REVISIT_MS: i64 = 6 * 60 * 60 * 1000;

/// Recover work left by the previous worker before accepting new requests.
fn recover(paths: Paths, store: Store, parts: app::Parts) -> collab_storage::Result<(Arc<App>, watch::Receiver<bool>, Vec<String>)> {
    let now = now_ms();
    let abandoned = store.fail_unfinished_rounds(now)?;
    let mut revisit = store.requeue_running_jobs(now)?;
    let (app, shutdown) = App::with(paths, store, parts)?;
    collab_platform::info!(
        "worker {} started (pid {}); {abandoned} unfinished rounds closed, {} threads with queued requests",
        collab_core::APP_VERSION,
        std::process::id(),
        revisit.len()
    );

    replay_pending(&app);
    // Requests that were waiting when the last worker stopped, and conversations that may have
    // moved on while none was running.
    revisit.extend(app.store.threads_active_since(now - REVISIT_MS).unwrap_or_default().into_iter().take(8));
    revisit.sort();
    revisit.dedup();
    Ok((app, shutdown, revisit))
}

/// Run until asked to stop.
pub async fn run(options: Options) -> anyhow::Result<Outcome> {
    let paths = options.paths;
    paths.ensure()?;
    collab_platform::log::init(&paths.log_dir(), "worker", options.log_to_stderr);

    // Owning the endpoint is what makes this the one worker.
    let endpoint = collab_platform::endpoint::ipc_endpoint(&paths);
    let listener = match Listener::bind(&endpoint) {
        Ok(listener) => listener,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => return Ok(Outcome::AlreadyRunning),
        Err(e) => return Err(anyhow::anyhow!("无法监听本机端点 {endpoint}：{e}")),
    };

    let store = Store::open(&paths.db())?;
    let parts = app::Parts::real(&paths);
    let (app, mut shutdown, revisit) = recover(paths, store, parts)?;
    // The program may have moved since it was registered.
    if app.store.settings().is_ok_and(|settings| settings.setup_complete() && settings.autostart)
        && let Some(exe) = home::worker_exe()
        && let Err(e) = collab_platform::autostart::apply(&app.paths, true, &exe)
    {
        collab_platform::warn!("the start-at-sign-in setting could not be changed: {e}");
    }
    for thread_id in &revisit {
        app.kick(thread_id);
    }
    let serving = tokio::spawn(collab_ipc::serve(listener, app.clone(), shutdown.clone()));
    let keeping = tokio::spawn(housekeeping(app.clone(), shutdown.clone()));

    tokio::select! {
        _ = wait_until_true(&mut shutdown) => {}
        _ = stop_signal() => app.request_shutdown(),
    }
    app.touch();
    let _ = tokio::time::timeout(Duration::from_secs(3), serving).await;
    keeping.abort();
    collab_platform::info!("worker stopped");
    Ok(Outcome::Stopped)
}

async fn wait_until_true(flag: &mut watch::Receiver<bool>) {
    while !*flag.borrow() {
        if flag.changed().await.is_err() {
            return;
        }
    }
}

/// Resolves when the operating system asks the process to stop.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).ok();
        let terminated = async {
            match term.as_mut() {
                Some(t) => {
                    t.recv().await;
                }
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _ = terminated => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        // A program without a console never gets that signal; it stops through the `shutdown`
        // request or with the user's session.
        std::future::pending::<()>().await
    }
}

/// Take in the events that were queued while no worker was running.
fn replay_pending(app: &App) {
    let now = now_ms();
    let mut events: Vec<_> = app.paths.pending_dirs().iter().flat_map(|dir| pending::drain(dir, now)).collect();
    events.sort_by_key(|event| event.envelope.received_at_ms);
    if events.is_empty() {
        return;
    }
    let total = events.len();
    let mut failed = 0;
    for event in events {
        if intake::replay(app, &event.envelope, &event.host).is_err() {
            failed += 1;
        }
    }
    collab_platform::info!("replayed {total} queued events ({failed} could not be used)");
}

async fn housekeeping(app: Arc<App>, mut shutdown: watch::Receiver<bool>) {
    let mut last_retention = 0i64;
    loop {
        tokio::select! {
            _ = tokio::time::sleep(HOUSEKEEPING_EVERY) => {}
            _ = wait_until_true(&mut shutdown) => return,
        }
        // An event can be queued in the instant between a caller finding no worker and this
        // worker starting to listen; keep looking.
        if app.paths.pending_dirs().iter().any(|dir| pending::len(dir) > 0) {
            replay_pending(&app);
        }
        let now = now_ms();
        if now - last_retention >= RETENTION_EVERY_MS {
            last_retention = now;
            apply_retention(&app, now);
        }
    }
}

fn apply_retention(app: &App, now: i64) {
    let days = match app.store.settings() {
        Ok(settings) => i64::from(settings.retention_days.max(1)),
        Err(e) => {
            collab_platform::warn!("retention skipped: {e}");
            return;
        }
    };
    match app.store.purge_idle_threads(now - days * 24 * 60 * 60 * 1000, now_ms()) {
        Ok(0) => {}
        Ok(n) => collab_platform::info!("removed the records of {n} conversations idle for more than {days} days"),
        Err(e) => collab_platform::warn!("retention failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use collab_core::event::{Delivery, HookEnvelope, HookEvent};
    use collab_ipc::{Client, IpcError};
    use serde_json::Value;
    use serde_json::json;

    fn envelope(thread: &str, event: HookEvent) -> HookEnvelope {
        HookEnvelope { thread_id: thread.into(), session_id: Some(thread.into()), received_at_ms: now_ms(), delivery: Delivery::McpTool, agent_id: None, event }
    }

    async fn call(client: &Client, method: &str, params: Value) -> Result<Value, IpcError> {
        client.call(method, params, Duration::from_secs(5)).await
    }

    async fn wait_for_worker(client: &Client) {
        for _ in 0..200 {
            if call(client, "health", json!({})).await.is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the worker did not come up");
    }

    #[tokio::test]
    async fn the_worker_replays_queued_events_serves_panels_and_stops_on_request() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path());
        // An event from before the worker existed.
        let queued = envelope("th-old", HookEvent::UserPromptSubmit { turn_id: "t0".into(), prompt: "排队的消息".into() });
        pending::write(&paths.pending_dir(), &queued, &json!({ "codex_path": "/opt/codex" })).unwrap();

        let running = tokio::spawn(run(Options { paths: paths.clone(), log_to_stderr: false }));
        let client = Client::new(collab_platform::endpoint::ipc_endpoint(&paths), "test");
        wait_for_worker(&client).await;

        // A second worker for the same user backs off.
        assert_eq!(run(Options { paths: paths.clone(), log_to_stderr: false }).await.unwrap(), Outcome::AlreadyRunning);

        let health = call(&client, "health", json!({})).await.unwrap();
        assert_eq!(health["database"]["threads"], 1, "the queued event was taken in");
        assert_eq!(health["pending_events"], 0);
        assert_eq!(health["host"]["codex_path"], "/opt/codex");
        assert_eq!(health["setup_complete"], false);

        let stop = envelope("th-1", HookEvent::Stop { turn_id: "t1".into(), last_assistant_message: Some("好了".into()), stop_hook_active: false });
        assert_eq!(call(&client, "hook", json!({ "envelope": stop, "host": {} })).await.unwrap(), json!({ "output": {} }));

        // Opening a panel needs the host's stamp; afterwards the token stands for the thread.
        let refused = call(&client, "panel.open", json!({ "args": {}, "host_thread_id": null })).await.unwrap_err();
        assert_eq!(refused.code(), "no_thread");
        let opened = call(&client, "panel.open", json!({ "args": {}, "host_thread_id": "th-1" })).await.unwrap();
        let token = opened["token"].as_str().unwrap().to_string();
        assert_eq!(opened["snapshot"]["events"], 1);
        let version = opened["snapshot"]["version"].as_i64().unwrap();

        let same = call(&client, "panel.snapshot", json!({ "args": { "token": token, "known_version": version } })).await.unwrap();
        assert_eq!(same, json!({ "unchanged": true, "version": version }));
        let bad = call(&client, "panel.snapshot", json!({ "args": { "token": "c1.00.00" } })).await.unwrap_err();
        assert_eq!(bad.code(), "bad_token");
        let crossed = call(&client, "panel.snapshot", json!({ "args": { "token": token }, "host_thread_id": "th-old" })).await.unwrap_err();
        assert_eq!(crossed.code(), "thread_mismatch");

        // A waiting panel is answered as soon as its thread changes.
        let waiting = {
            let (client, token) = (client.clone(), token.clone());
            tokio::spawn(async move {
                let started = std::time::Instant::now();
                let answer = call(&client, "panel.snapshot", json!({ "args": { "token": token, "known_version": version, "wait_ms": 4000 } })).await.unwrap();
                (answer, started.elapsed())
            })
        };
        tokio::time::sleep(Duration::from_millis(150)).await;
        let prompt = envelope("th-1", HookEvent::UserPromptSubmit { turn_id: "t2".into(), prompt: "继续".into() });
        call(&client, "hook", json!({ "envelope": prompt, "host": {} })).await.unwrap();
        let (answer, took) = waiting.await.unwrap();
        assert_eq!(answer["snapshot"]["events"], 2);
        assert!(took < Duration::from_secs(3), "answered on change, not on timeout ({took:?})");

        call(&client, "shutdown", json!({})).await.unwrap();
        assert_eq!(running.await.unwrap().unwrap(), Outcome::Stopped);
        assert!(call(&client, "health", json!({})).await.unwrap_err().is_unavailable());

        // What was written survives the restart, and so does the token.
        let again = tokio::spawn(run(Options { paths: paths.clone(), log_to_stderr: false }));
        wait_for_worker(&client).await;
        let after = call(&client, "panel.snapshot", json!({ "args": { "token": token } })).await.unwrap();
        assert_eq!(after["snapshot"]["events"], 2);
        call(&client, "shutdown", json!({})).await.unwrap();
        again.await.unwrap().unwrap();
    }
}
