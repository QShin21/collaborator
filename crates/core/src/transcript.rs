//! A normalized, read-only view of one ChatGPT desktop thread.
//!
//! The history reader turns whatever the host returns into these types. Everything downstream
//! (context building, the panel, reviews) works on them and never sees host-specific shapes.
//! Internal reasoning is not represented here at all: it is dropped at the reader.

use serde::{Deserialize, Serialize};

/// Where a thread came from. Only interactive threads are supervised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThreadOrigin {
    /// A thread the user talks to directly (desktop app, CLI, IDE).
    Interactive,
    /// A thread spawned by another thread (sub-agent, review, compaction helper).
    SubAgent,
    /// A non-interactive run (`codex exec`).
    Exec,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ThreadSnapshot {
    pub thread_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// The thread's name if it has one, otherwise the host's preview of the first message.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub forked_from: Option<String>,
    #[serde(default)]
    pub parent_thread_id: Option<String>,
    #[serde(default)]
    pub origin: ThreadOrigin,
    #[serde(default)]
    pub ephemeral: bool,
    #[serde(default)]
    pub model: Option<String>,
    /// Unix time in milliseconds.
    #[serde(default)]
    pub created_at_ms: Option<i64>,
    #[serde(default)]
    pub updated_at_ms: Option<i64>,
    /// Where the host keeps the thread's record on disk, when it says.
    #[serde(default)]
    pub rollout_path: Option<String>,
    /// The turns as the user counts them, oldest first. A turn the host recorded only to compact
    /// the context is folded into the turn before it, so compaction never shifts the numbering.
    #[serde(default)]
    pub turns: Vec<Turn>,
}

impl ThreadSnapshot {
    /// 1-based number of the turn with this id, as shown to the user ("第 7 轮").
    pub fn turn_number(&self, turn_id: &str) -> Option<u32> {
        self.turns.iter().position(|t| t.id == turn_id).map(|i| i as u32 + 1)
    }

    pub fn last_turn(&self) -> Option<&Turn> {
        self.turns.last()
    }

    /// True when the last turn is still running.
    pub fn is_active(&self) -> bool {
        matches!(self.last_turn().map(|t| t.status), Some(TurnStatus::InProgress))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    InProgress,
    #[default]
    Completed,
    Interrupted,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Turn {
    pub id: String,
    #[serde(default)]
    pub status: TurnStatus,
    #[serde(default)]
    pub started_at_ms: Option<i64>,
    #[serde(default)]
    pub completed_at_ms: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub items: Vec<Item>,
}

impl Turn {
    /// The user's text for this turn (all user messages joined).
    pub fn user_text(&self) -> String {
        let parts: Vec<&str> = self
            .items
            .iter()
            .filter_map(|i| match i {
                Item::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        parts.join("\n\n")
    }

    /// The last assistant message of the turn, preferring one marked as the final answer.
    pub fn final_answer(&self) -> Option<&str> {
        let messages: Vec<(&str, MessagePhase)> = self
            .items
            .iter()
            .filter_map(|i| match i {
                Item::AgentMessage { text, phase, .. } => Some((text.as_str(), *phase)),
                _ => None,
            })
            .collect();
        messages
            .iter()
            .rev()
            .find(|(_, phase)| *phase == MessagePhase::Final)
            // Progress notes are only a fallback when nothing better exists.
            .or_else(|| messages.iter().rev().find(|(_, phase)| *phase != MessagePhase::Commentary))
            .or_else(|| messages.last())
            .map(|(text, _)| *text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MessagePhase {
    /// Progress notes written while working.
    Commentary,
    /// A partial answer delivered before the turn ends.
    Partial,
    /// The answer that ends the turn.
    Final,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExecStatus {
    InProgress,
    #[default]
    Completed,
    Failed,
    Declined,
}

/// One entry of a turn, in the order the host recorded it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Item {
    UserMessage {
        id: String,
        text: String,
        /// Number of images, audio clips and other non-text inputs. Their content is never read.
        #[serde(default)]
        attachments: u32,
    },
    AgentMessage {
        id: String,
        text: String,
        #[serde(default)]
        phase: MessagePhase,
        /// Questions the assistant put to the user through the host's question prompt.
        #[serde(default)]
        questions: Vec<String>,
    },
    /// The assistant's published plan (not its private reasoning).
    Plan {
        id: String,
        text: String,
    },
    Command {
        id: String,
        command: String,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        exit_code: Option<i32>,
        #[serde(default)]
        status: ExecStatus,
        /// Combined output, already cut down to a bounded excerpt by the reader.
        #[serde(default)]
        output: String,
        #[serde(default)]
        duration_ms: Option<i64>,
    },
    FileChange {
        id: String,
        /// Paths only, each prefixed with the kind of change ("add", "update", "delete").
        /// File contents and diffs are never carried.
        paths: Vec<String>,
        #[serde(default)]
        status: ExecStatus,
    },
    ToolCall {
        id: String,
        #[serde(default)]
        server: Option<String>,
        tool: String,
        #[serde(default)]
        status: ExecStatus,
    },
    WebSearch {
        id: String,
        query: String,
    },
    /// The assistant started, messaged, waited for or closed sub-agents.
    SubAgent {
        id: String,
        /// What it did, as the host names it: `spawnAgent`, `sendInput`, `wait`, `closeAgent`, …
        action: String,
        /// The task handed over, when the action carries one.
        #[serde(default)]
        prompt: Option<String>,
        /// How many agents the action addressed.
        #[serde(default)]
        agents: u32,
        #[serde(default)]
        status: ExecStatus,
    },
    /// Text a hook put into the conversation, for example what Collaborator itself sent back.
    HookPrompt {
        id: String,
        text: String,
    },
    /// The host compacted earlier context at this point.
    Compaction {
        id: String,
    },
    /// Anything else the host records. Only its type name is kept.
    Other {
        id: String,
        type_name: String,
    },
}

impl Item {
    pub fn id(&self) -> &str {
        match self {
            Item::UserMessage { id, .. }
            | Item::AgentMessage { id, .. }
            | Item::Plan { id, .. }
            | Item::Command { id, .. }
            | Item::FileChange { id, .. }
            | Item::ToolCall { id, .. }
            | Item::WebSearch { id, .. }
            | Item::SubAgent { id, .. }
            | Item::HookPrompt { id, .. }
            | Item::Compaction { id }
            | Item::Other { id, .. } => id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: &str, text: &str, phase: MessagePhase) -> Item {
        Item::AgentMessage { id: id.into(), text: text.into(), phase, questions: vec![] }
    }

    #[test]
    fn final_answer_prefers_final_phase() {
        let turn = Turn {
            id: "t".into(),
            items: vec![msg("1", "working", MessagePhase::Commentary), msg("2", "done", MessagePhase::Final), msg("3", "late note", MessagePhase::Commentary)],
            ..Default::default()
        };
        assert_eq!(turn.final_answer(), Some("done"));
    }

    #[test]
    fn final_answer_falls_back_to_last_message() {
        let turn = Turn { id: "t".into(), items: vec![msg("1", "a", MessagePhase::Unknown), msg("2", "b", MessagePhase::Unknown)], ..Default::default() };
        assert_eq!(turn.final_answer(), Some("b"));
        let only_commentary = Turn { id: "t".into(), items: vec![msg("1", "still working", MessagePhase::Commentary)], ..Default::default() };
        assert_eq!(only_commentary.final_answer(), Some("still working"));
    }

    #[test]
    fn turn_numbers_are_one_based() {
        let snap = ThreadSnapshot {
            thread_id: "x".into(),
            turns: vec![Turn { id: "a".into(), ..Default::default() }, Turn { id: "b".into(), ..Default::default() }],
            ..Default::default()
        };
        assert_eq!(snap.turn_number("b"), Some(2));
        assert_eq!(snap.turn_number("zzz"), None);
    }

    #[test]
    fn item_round_trips_through_json() {
        let item = Item::Command {
            id: "c1".into(),
            command: "cargo test".into(),
            cwd: None,
            exit_code: Some(1),
            status: ExecStatus::Failed,
            output: "boom".into(),
            duration_ms: Some(12),
        };
        let json = serde_json::to_string(&item).unwrap();
        assert!(json.contains("\"kind\":\"command\""));
        assert_eq!(serde_json::from_str::<Item>(&json).unwrap(), item);
    }
}
