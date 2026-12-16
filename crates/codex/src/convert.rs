//! Project only the fields needed by reviewers. In particular, never retain raw items.

use crate::{HistoryError, MAX_OUTPUT_CHARS};
use collab_core::text::{head_tail, one_line, truncate_chars};
use collab_core::transcript::{ExecStatus, Item, MessagePhase, ThreadOrigin, ThreadSnapshot, Turn, TurnStatus};
use serde_json::Value;

pub(crate) fn optional(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

pub(crate) fn string(value: &Value) -> String {
    optional(value).unwrap_or_default()
}

pub(crate) fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub(crate) fn millis(seconds: &Value) -> Option<i64> {
    seconds.as_i64()?.checked_mul(1000)
}

pub(crate) fn preview(text: &str) -> Option<String> {
    let line = one_line(text);
    (!line.is_empty()).then(|| truncate_chars(&line, 80))
}

pub(crate) fn origin(parent: &Value, source: &Value, thread_source: &Value) -> ThreadOrigin {
    // The on-disk spelling of subAgent differs from the app-server response.
    if parent.as_str().is_some_and(|s| !s.is_empty()) || source.get("subAgent").is_some() || source.get("subagent").is_some() || thread_source == "subagent" {
        return ThreadOrigin::SubAgent;
    }
    match source.as_str() {
        Some("exec") => ThreadOrigin::Exec,
        Some("cli" | "vscode" | "appServer") => ThreadOrigin::Interactive,
        _ if source.get("custom").is_some() => ThreadOrigin::Interactive,
        _ => ThreadOrigin::Unknown,
    }
}

pub(crate) fn thread(raw: &Value) -> Result<ThreadSnapshot, HistoryError> {
    let thread_id = optional(&raw["id"]).filter(|id| !id.is_empty()).ok_or_else(|| HistoryError::Protocol("missing thread id".into()))?;
    Ok(ThreadSnapshot {
        thread_id,
        session_id: optional(&raw["sessionId"]),
        cwd: optional(&raw["cwd"]),
        title: optional(&raw["name"]).filter(|name| !name.trim().is_empty()).or_else(|| preview(raw["preview"].as_str().unwrap_or_default())),
        forked_from: optional(&raw["forkedFromId"]),
        parent_thread_id: optional(&raw["parentThreadId"]),
        origin: origin(&raw["parentThreadId"], &raw["source"], &raw["threadSource"]),
        ephemeral: raw["ephemeral"].as_bool().unwrap_or_default(),
        model: optional(&raw["model"]),
        created_at_ms: millis(&raw["createdAt"]),
        updated_at_ms: millis(&raw["updatedAt"]),
        rollout_path: optional(&raw["path"]),
        turns: Vec::new(),
    })
}

pub(crate) fn turn(raw: &Value) -> Result<Turn, HistoryError> {
    let id = optional(&raw["id"]).filter(|id| !id.is_empty()).ok_or_else(|| HistoryError::Protocol("missing turn id".into()))?;
    Ok(Turn {
        id,
        status: match raw["status"].as_str() {
            Some("inProgress") => TurnStatus::InProgress,
            Some("interrupted") => TurnStatus::Interrupted,
            Some("failed") => TurnStatus::Failed,
            _ => TurnStatus::Completed,
        },
        started_at_ms: millis(&raw["startedAt"]),
        completed_at_ms: millis(&raw["completedAt"]),
        error: optional(&raw["error"]["message"]),
        items: array(&raw["items"]).iter().filter_map(item).collect(),
    })
}

pub(crate) fn append_turn(turns: &mut Vec<Turn>, turn: Turn, recorded_items: usize) {
    // A mixed turn can look like a standalone compaction after private items are removed.
    if recorded_items > 0
        && recorded_items == turn.items.len()
        && turn.items.iter().all(|item| matches!(item, Item::Compaction { .. }))
        && let Some(previous) = turns.last_mut()
    {
        previous.items.extend(turn.items);
    } else {
        turns.push(turn);
    }
}

pub(crate) fn phase(value: &Value) -> MessagePhase {
    match value.as_str() {
        Some("commentary") => MessagePhase::Commentary,
        Some("partial_answer") => MessagePhase::Partial,
        Some("final_answer") => MessagePhase::Final,
        _ => MessagePhase::Unknown,
    }
}

pub(crate) fn status(value: &Value) -> ExecStatus {
    match value.as_str() {
        Some("inProgress" | "in_progress") => ExecStatus::InProgress,
        Some("declined") => ExecStatus::Declined,
        Some("failed" | "interrupted") => ExecStatus::Failed,
        _ => ExecStatus::Completed,
    }
}

pub(crate) fn output(value: &Value) -> String {
    head_tail(value.as_str().unwrap_or_default(), 1200, MAX_OUTPUT_CHARS - 1200)
}

pub(crate) fn exit_code(value: &Value) -> Option<i32> {
    value.as_i64()?.try_into().ok()
}

pub(crate) fn user_message(id: String, content: &Value) -> Item {
    let mut parts = Vec::new();
    let mut attachments = 0;
    for part in array(content) {
        if part["type"] == "text" {
            parts.push(part["text"].as_str().unwrap_or_default());
        } else {
            attachments += 1;
        }
    }
    Item::UserMessage { id, text: parts.join("\n"), attachments }
}

fn item(raw: &Value) -> Option<Item> {
    let id = string(&raw["id"]);
    let kind = raw["type"].as_str().unwrap_or_default();
    Some(match kind {
        "reasoning" => return None,
        "userMessage" => user_message(id, &raw["content"]),
        "agentMessage" => Item::AgentMessage {
            id,
            text: string(&raw["text"]),
            phase: phase(&raw["phase"]),
            questions: array(&raw["questions"]).iter().filter_map(|q| optional(&q["question"])).collect(),
        },
        "plan" => Item::Plan { id, text: string(&raw["text"]) },
        "commandExecution" => Item::Command {
            id,
            command: string(&raw["command"]),
            cwd: optional(&raw["cwd"]),
            exit_code: exit_code(&raw["exitCode"]),
            status: status(&raw["status"]),
            output: output(&raw["aggregatedOutput"]),
            duration_ms: raw["durationMs"].as_i64(),
        },
        "fileChange" => Item::FileChange {
            id,
            paths: array(&raw["changes"]).iter().map(|c| format!("{} {}", string(&c["kind"]["type"]), string(&c["path"]))).collect(),
            status: status(&raw["status"]),
        },
        "mcpToolCall" | "dynamicToolCall" => Item::ToolCall {
            id,
            server: if kind == "mcpToolCall" { optional(&raw["server"]) } else { None },
            tool: string(&raw["tool"]),
            status: status(&raw["status"]),
        },
        "collabAgentToolCall" => Item::SubAgent {
            id,
            action: string(&raw["tool"]),
            prompt: optional(&raw["prompt"]),
            agents: array(&raw["receiverThreadIds"]).len() as u32,
            status: status(&raw["status"]),
        },
        "webSearch" => Item::WebSearch { id, query: string(&raw["query"]) },
        "contextCompaction" => Item::Compaction { id },
        "hookPrompt" => Item::HookPrompt { id, text: array(&raw["fragments"]).iter().filter_map(|f| f["text"].as_str()).collect::<Vec<_>>().join("\n\n") },
        _ => Item::Other { id, type_name: kind.into() },
    })
}
