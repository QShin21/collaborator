//! Hook events as the host delivers them, and what Collaborator may answer.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The lifecycle events Collaborator subscribes to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event")]
pub enum HookEvent {
    SessionStart {
        /// `startup`, `resume`, `fork`, `clear` ... as reported by the host.
        #[serde(default)]
        source: String,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        transcript_path: Option<String>,
    },
    UserPromptSubmit {
        #[serde(default)]
        turn_id: String,
        #[serde(default)]
        prompt: String,
    },
    Stop {
        #[serde(default)]
        turn_id: String,
        #[serde(default)]
        last_assistant_message: Option<String>,
        /// True when this stop follows a continuation that a Stop hook itself requested.
        #[serde(default)]
        stop_hook_active: bool,
    },
    Interrupt {
        #[serde(default)]
        turn_id: String,
    },
    PostCompact {
        #[serde(default)]
        turn_id: Option<String>,
        #[serde(default)]
        trigger: Option<String>,
    },
}

impl HookEvent {
    pub fn name(&self) -> &'static str {
        match self {
            HookEvent::SessionStart { .. } => "SessionStart",
            HookEvent::UserPromptSubmit { .. } => "UserPromptSubmit",
            HookEvent::Stop { .. } => "Stop",
            HookEvent::Interrupt { .. } => "Interrupt",
            HookEvent::PostCompact { .. } => "PostCompact",
        }
    }

    pub fn turn_id(&self) -> Option<&str> {
        match self {
            HookEvent::UserPromptSubmit { turn_id, .. } | HookEvent::Stop { turn_id, .. } | HookEvent::Interrupt { turn_id } => {
                (!turn_id.is_empty()).then_some(turn_id.as_str())
            }
            HookEvent::PostCompact { turn_id, .. } => turn_id.as_deref().filter(|t| !t.is_empty()),
            HookEvent::SessionStart { .. } => None,
        }
    }

    /// Parse the arguments a hook passes to the `observe` tool (or the JSON a command hook
    /// receives on stdin). Unknown events and unusable input give `None`.
    ///
    /// The host fills hook templates such as `"${prompt}"`; a placeholder it could not fill is
    /// treated as missing.
    pub fn from_hook_args(args: &Value) -> Option<(HookEvent, Option<String>)> {
        let name = str_field(args, "event").or_else(|| str_field(args, "hook_event_name"))?;
        let session_id = str_field(args, "session_id");
        let event = match name.as_str() {
            "SessionStart" => HookEvent::SessionStart {
                source: str_field(args, "source").unwrap_or_default(),
                cwd: str_field(args, "cwd"),
                model: str_field(args, "model"),
                transcript_path: str_field(args, "transcript_path"),
            },
            "UserPromptSubmit" => {
                HookEvent::UserPromptSubmit { turn_id: str_field(args, "turn_id").unwrap_or_default(), prompt: str_field(args, "prompt").unwrap_or_default() }
            }
            "Stop" => HookEvent::Stop {
                turn_id: str_field(args, "turn_id").unwrap_or_default(),
                last_assistant_message: str_field(args, "last_assistant_message"),
                stop_hook_active: bool_field(args, "stop_hook_active"),
            },
            "Interrupt" => HookEvent::Interrupt { turn_id: str_field(args, "turn_id").unwrap_or_default() },
            "PostCompact" => HookEvent::PostCompact { turn_id: str_field(args, "turn_id"), trigger: str_field(args, "trigger") },
            _ => return None,
        };
        Some((event, session_id))
    }

    /// The sub-agent a hook event belongs to, when the host says it comes from one. The host
    /// sets `agent_id` (the sub-agent's own thread id) only on events of sub-agent threads.
    pub fn agent_id_of(args: &Value) -> Option<String> {
        str_field(args, "agent_id")
    }
}

fn str_field(args: &Value, key: &str) -> Option<String> {
    match args.get(key)? {
        Value::String(s) if s.is_empty() || is_unfilled_placeholder(s) => None,
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn bool_field(args: &Value, key: &str) -> bool {
    match args.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn is_unfilled_placeholder(s: &str) -> bool {
    s.starts_with("${") && s.ends_with('}') && !s[2..s.len() - 1].contains(char::is_whitespace)
}

/// How an event reached the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// Through the plugin's MCP server (`mcp_tool` hook).
    McpTool,
    /// Through the command-hook entry point.
    Command,
    /// Replayed from the pending queue after the worker had been offline.
    Queue,
}

/// An event together with the thread it belongs to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookEnvelope {
    /// The host's thread id. This is the primary key for everything Collaborator stores.
    pub thread_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    pub received_at_ms: i64,
    pub delivery: Delivery,
    /// Set when the host marked the event as coming from a sub-agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(flatten)]
    pub event: HookEvent,
}

impl HookEnvelope {
    /// Whether the event comes from a sub-agent the conversation's model started, not from the
    /// conversation the user is having. Such threads are never collected.
    ///
    /// Two signs, either is enough: the host named the agent, or the session the event belongs
    /// to is another thread (a sub-agent's session is its parent's; for a conversation of the
    /// user's own, including a resumed or forked one, the two ids are equal).
    pub fn is_subagent(&self) -> bool {
        self.agent_id.is_some() || self.session_id.as_deref().is_some_and(|session| session != self.thread_id)
    }
}

/// What Collaborator answers to a hook.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HookOutput {
    /// A one-line notice shown to the user in the chat. It does not enter the model's context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_message: Option<String>,
    /// Text handed to the assistant as extra context (UserPromptSubmit only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_context: Option<String>,
    /// When set on a Stop event, the assistant is told to keep going with this text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_reason: Option<String>,
}

impl HookOutput {
    pub fn is_empty(&self) -> bool {
        self.system_message.is_none() && self.additional_context.is_none() && self.block_reason.is_none()
    }

    /// The JSON object the host expects back from a hook for `event_name`.
    pub fn to_host_json(&self, event_name: &str) -> Value {
        let mut out = serde_json::Map::new();
        if let Some(msg) = &self.system_message {
            out.insert("systemMessage".into(), json!(msg));
        }
        if let Some(ctx) = &self.additional_context
            && event_name == "UserPromptSubmit"
        {
            out.insert("hookSpecificOutput".into(), json!({ "hookEventName": event_name, "additionalContext": ctx }));
        }
        if let Some(reason) = &self.block_reason
            && event_name == "Stop"
        {
            out.insert("decision".into(), json!("block"));
            out.insert("reason".into(), json!(reason));
        }
        Value::Object(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_agent_events_are_told_apart_from_the_users_own_conversations() {
        let stdin = json!({ "session_id": "parent", "agent_id": "child", "agent_type": "default", "hook_event_name": "UserPromptSubmit", "turn_id": "t", "prompt": "子任务" });
        assert_eq!(HookEvent::agent_id_of(&stdin).as_deref(), Some("child"));
        // A template the host did not fill is the same as no agent.
        assert_eq!(HookEvent::agent_id_of(&json!({ "agent_id": "${agent_id}" })), None);
        assert_eq!(HookEvent::agent_id_of(&json!({ "agent_id": "" })), None);
        let (event, session_id) = HookEvent::from_hook_args(&stdin).unwrap();
        let envelope = |thread: &str, session: Option<&str>, agent: Option<&str>| HookEnvelope {
            thread_id: thread.into(),
            session_id: session.map(str::to_string),
            received_at_ms: 1,
            delivery: Delivery::McpTool,
            agent_id: agent.map(str::to_string),
            event: event.clone(),
        };
        assert_eq!(session_id.as_deref(), Some("parent"));
        assert!(envelope("child", Some("parent"), None).is_subagent(), "its session is another thread");
        assert!(envelope("child", None, Some("child")).is_subagent(), "the host named the agent");
        assert!(!envelope("thread", Some("thread"), None).is_subagent());
        assert!(!envelope("thread", None, None).is_subagent());
        // The marker survives the queue and is absent from ordinary events.
        let text = serde_json::to_string(&envelope("child", None, Some("child"))).unwrap();
        assert_eq!(serde_json::from_str::<HookEnvelope>(&text).unwrap().agent_id.as_deref(), Some("child"));
        assert!(!serde_json::to_string(&envelope("thread", Some("thread"), None)).unwrap().contains("agent_id"));
    }

    #[test]
    fn parses_stop_arguments_as_the_host_sends_them() {
        let args = json!({
            "event": "Stop", "session_id": "s1", "turn_id": "t9",
            "last_assistant_message": "done", "stop_hook_active": false,
            "transcript_path": "/x/y.jsonl"
        });
        let (event, session) = HookEvent::from_hook_args(&args).unwrap();
        assert_eq!(session.as_deref(), Some("s1"));
        assert_eq!(event, HookEvent::Stop { turn_id: "t9".into(), last_assistant_message: Some("done".into()), stop_hook_active: false });
        assert_eq!(event.turn_id(), Some("t9"));
        assert_eq!(event.name(), "Stop");
    }

    #[test]
    fn unfilled_placeholders_count_as_missing() {
        let args = json!({ "event": "SessionStart", "session_id": "${session_id}", "source": "resume", "cwd": "${cwd}", "model": "" });
        let (event, session) = HookEvent::from_hook_args(&args).unwrap();
        assert_eq!(session, None);
        assert_eq!(event, HookEvent::SessionStart { source: "resume".into(), cwd: None, model: None, transcript_path: None });
    }

    #[test]
    fn command_hook_input_uses_hook_event_name() {
        let args = json!({ "hook_event_name": "UserPromptSubmit", "turn_id": "t1", "prompt": "hi ${name}" });
        let (event, _) = HookEvent::from_hook_args(&args).unwrap();
        // A prompt that merely contains a placeholder-looking fragment is real text.
        assert_eq!(event, HookEvent::UserPromptSubmit { turn_id: "t1".into(), prompt: "hi ${name}".into() });
        assert!(HookEvent::from_hook_args(&json!({ "event": "PreToolUse" })).is_none());
        assert!(HookEvent::from_hook_args(&json!({})).is_none());
    }

    #[test]
    fn string_booleans_are_accepted() {
        let args = json!({ "event": "Stop", "turn_id": "t", "stop_hook_active": "true" });
        let (event, _) = HookEvent::from_hook_args(&args).unwrap();
        assert!(matches!(event, HookEvent::Stop { stop_hook_active: true, .. }));
    }

    #[test]
    fn host_json_only_carries_fields_valid_for_the_event() {
        let out = HookOutput { system_message: Some("note".into()), additional_context: Some("ctx".into()), block_reason: Some("keep going".into()) };
        assert_eq!(
            out.to_host_json("UserPromptSubmit"),
            json!({ "systemMessage": "note", "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": "ctx" } })
        );
        assert_eq!(out.to_host_json("Stop"), json!({ "systemMessage": "note", "decision": "block", "reason": "keep going" }));
        assert_eq!(out.to_host_json("Interrupt"), json!({ "systemMessage": "note" }));
        assert_eq!(HookOutput::default().to_host_json("Stop"), json!({}));
        assert!(HookOutput::default().is_empty());
    }

    #[test]
    fn envelope_flattens_the_event() {
        let env = HookEnvelope {
            thread_id: "th".into(),
            session_id: None,
            received_at_ms: 5,
            delivery: Delivery::McpTool,
            agent_id: None,
            event: HookEvent::Interrupt { turn_id: "t".into() },
        };
        let v = serde_json::to_value(&env).unwrap();
        assert_eq!(v["event"], "Interrupt");
        assert_eq!(v["thread_id"], "th");
        assert_eq!(serde_json::from_value::<HookEnvelope>(v).unwrap(), env);
    }
}
