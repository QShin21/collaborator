//! `collaborator hook`: the command-hook entry point.
//!
//! The host runs it once per event with the event as JSON on standard input, and reads what to
//! do from standard output. It is the fallback for hosts where MCP hooks are unreliable; it
//! cannot see the host's thread stamp, so the session id (which this host sets to the thread
//! id) stands in for it.

use crate::record;
use collab_core::event::{Delivery, HookEnvelope, HookEvent};
use collab_core::util::now_ms;
use collab_mcp::{HostInfo, Relay};
use collab_platform::Paths;
use serde_json::Value;
use std::io::Read;

/// Always exits 0: a hook that fails must not disturb the conversation.
pub fn run(paths: &Paths) -> i32 {
    let mut input = String::new();
    if std::io::stdin().take(16 * 1024 * 1024).read_to_string(&mut input).is_err() {
        return 0;
    }
    let Ok(payload) = serde_json::from_str::<Value>(&input) else { return 0 };
    let Some((event, session_id)) = HookEvent::from_hook_args(&payload) else { return 0 };
    // A sub-agent's events carry its parent's session id; `agent_id` is the sub-agent's own
    // thread. Sub-agent threads are not collected.
    let agent_id = HookEvent::agent_id_of(&payload);
    let Some(thread_id) = agent_id.clone().or_else(|| session_id.clone()) else { return 0 };
    let _ = paths.ensure();
    collab_platform::log::init(&paths.log_dir(), "hook", false);
    let name = event.name();
    let envelope = HookEnvelope { thread_id, session_id, received_at_ms: now_ms(), delivery: Delivery::Command, agent_id, event };
    if envelope.is_subagent() {
        return 0;
    }
    let relay = Relay::new(paths, "hook", record::worker_launch(paths), HostInfo::detect());
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return 0 };
    let output = runtime.block_on(relay.hook(&envelope));
    if !output.is_empty() {
        println!("{}", output.to_host_json(name));
    }
    0
}
