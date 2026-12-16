//! The fallback consumes completed items, not the duplicate response stream or its private reasoning.

use crate::HistoryError;
use crate::convert::{append_turn, array, exit_code, millis, optional, origin, output, phase, preview, status, string, user_message};
use collab_core::transcript::{Item, ThreadSnapshot, Turn, TurnStatus};
use serde_json::Value;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};

pub fn read_rollout(path: &Path) -> Result<ThreadSnapshot, HistoryError> {
    let mut history = History::default();
    let mut snapshot = history.read_file(path, None, 0)?;
    // Folding earlier would lose the IDs needed to route late events to their own turns.
    for (turn, recorded_items) in history.turns {
        append_turn(&mut snapshot.turns, turn, recorded_items);
    }
    snapshot.title = snapshot
        .turns
        .iter()
        .flat_map(|t| &t.items)
        .find_map(|item| match item {
            Item::UserMessage { text, .. } => Some(text),
            _ => None,
        })
        .and_then(|text| preview(text));
    Ok(snapshot)
}

#[derive(Default)]
struct History {
    turns: Vec<(Turn, usize)>,
    indices: HashMap<String, usize>,
}

impl History {
    fn read_file(&mut self, path: &Path, limit: Option<u64>, depth: usize) -> Result<ThreadSnapshot, HistoryError> {
        if depth > 16 {
            return Err(HistoryError::Incomplete("fork ancestry exceeds 16 levels".into()));
        }
        let file = File::open(path).map_err(io_error)?;
        let mut lines = BufReader::new(file).split(b'\n');
        let first = lines.next().transpose().map_err(io_error)?.unwrap_or_default();
        let header: Value = serde_json::from_slice(&first).unwrap_or_default();
        if header["type"] != "session_meta" {
            return Err(HistoryError::Unsupported("expected session_meta on the first line".into()));
        }
        let meta = &header["payload"];
        let snapshot = ThreadSnapshot {
            thread_id: optional(&meta["id"]).filter(|id| !id.is_empty()).ok_or_else(|| HistoryError::Protocol("missing rollout thread id".into()))?,
            session_id: optional(&meta["session_id"]),
            cwd: optional(&meta["cwd"]),
            forked_from: optional(&meta["forked_from_id"]),
            parent_thread_id: optional(&meta["parent_thread_id"]),
            origin: origin(&meta["parent_thread_id"], &meta["source"], &meta["thread_source"]),
            rollout_path: Some(path.to_string_lossy().into_owned()),
            ..Default::default()
        };

        if limit.is_some() {
            ordinal(&header)?;
        }
        if let (Some(parent), Some(end)) = (&snapshot.forked_from, meta["forked_from_ordinal_exclusive"].as_u64()) {
            let path = find_parent(path, parent)?;
            // Ordinals continue across files. An earlier cut can fall in an ancestor's prefix.
            let upstream = self.read_file(&path, Some(limit.map_or(end, |n| n.min(end))), depth + 1)?;
            if upstream.thread_id != *parent {
                return Err(HistoryError::Incomplete("upstream thread id mismatch".into()));
            }
        }

        let initial_turns = self.turns.len();
        let mut has_responses = false;
        for line in lines {
            let bytes = line.map_err(io_error)?;
            let Ok(record) = serde_json::from_slice::<Value>(&bytes) else { continue };
            if let Some(end) = limit
                && ordinal(&record)? >= end
            {
                break;
            }
            match record["type"].as_str() {
                Some("event_msg") => self.event(&record["payload"])?,
                Some("response_item") => has_responses = true,
                _ => {}
            }
        }
        if has_responses && self.turns.len() == initial_turns {
            return Err(HistoryError::Unsupported("response stream without task_started events".into()));
        }
        Ok(snapshot)
    }

    fn event(&mut self, payload: &Value) -> Result<(), HistoryError> {
        let id = payload["turn_id"].as_str().unwrap_or_default();
        if payload["type"] == "task_started" {
            if id.is_empty() {
                return Err(HistoryError::Protocol("missing task turn id".into()));
            }
            self.indices.insert(id.into(), self.turns.len());
            let turn = Turn { id: id.into(), status: TurnStatus::InProgress, started_at_ms: millis(&payload["started_at"]), ..Default::default() };
            self.turns.push((turn, 0));
            return Ok(());
        }
        let Some(&index) = self.indices.get(id) else { return Ok(()) };
        let (turn, recorded_items) = &mut self.turns[index];
        match payload["type"].as_str() {
            Some("item_completed") => {
                *recorded_items += 1;
                if let Some(item) = item(&payload["item"]) {
                    turn.items.push(item);
                }
            }
            Some("task_complete") => {
                turn.status = TurnStatus::Completed;
                turn.completed_at_ms = millis(&payload["completed_at"]);
            }
            Some("turn_aborted") => {
                turn.status = TurnStatus::Interrupted;
                turn.completed_at_ms = millis(&payload["completed_at"]);
            }
            _ => {}
        }
        Ok(())
    }
}

fn io_error(error: io::Error) -> HistoryError {
    HistoryError::Io(error.to_string())
}

fn ordinal(record: &Value) -> Result<u64, HistoryError> {
    record["ordinal"].as_u64().ok_or_else(|| HistoryError::Incomplete("missing upstream ordinal".into()))
}

fn find_parent(path: &Path, id: &str) -> Result<PathBuf, HistoryError> {
    let absolute = std::path::absolute(path).map_err(io_error)?;
    let sessions = absolute.ancestors().skip(1).take(5).find(|dir| dir.file_name().is_some_and(|name| name == "sessions"));
    sessions.and_then(|dir| find_file(dir, &format!("-{id}.jsonl"), 4)).ok_or_else(|| HistoryError::Incomplete(format!("missing upstream thread {id}")))
}

fn find_file(dir: &Path, suffix: &str, depth: usize) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).ok()?.flatten() {
        // Ignore symlinks so a search cannot escape the sessions tree.
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_file() && entry.file_name().to_string_lossy().ends_with(suffix) {
            return Some(entry.path());
        }
        if kind.is_dir()
            && depth > 0
            && let Some(path) = find_file(&entry.path(), suffix, depth - 1)
        {
            return Some(path);
        }
    }
    None
}

fn item(raw: &Value) -> Option<Item> {
    let id = string(&raw["id"]);
    let kind = raw["type"].as_str().unwrap_or_default();
    Some(match kind {
        "Reasoning" | "reasoning" => return None,
        "UserMessage" => user_message(id, &raw["content"]),
        "AgentMessage" => Item::AgentMessage {
            id,
            text: array(&raw["content"]).iter().filter_map(|part| part["text"].as_str()).collect(),
            phase: phase(&raw["phase"]),
            questions: Vec::new(),
        },
        "CommandExecution" => Item::Command {
            id,
            command: array(&raw["command"]).iter().filter_map(Value::as_str).map(quote).collect::<Vec<_>>().join(" "),
            cwd: raw["cwd"].as_str().map(|s| s.strip_prefix("file://").unwrap_or(s).to_owned()),
            exit_code: exit_code(&raw["exit_code"]),
            status: status(&raw["status"]),
            output: output(&raw["aggregated_output"]),
            duration_ms: duration_ms(&raw["duration"]),
        },
        "ContextCompaction" => Item::Compaction { id },
        // The parent rollout records the same call as the full app-server view in snake case.
        "CollabAgentToolCall" => Item::SubAgent {
            id,
            action: camel_case(raw["tool"].as_str().unwrap_or_default()),
            prompt: optional(&raw["prompt"]),
            agents: array(&raw["receiver_thread_ids"]).len() as u32,
            status: status(&raw["status"]),
        },
        _ => Item::Other { id, type_name: kind.into() },
    })
}

/// `spawn_agent` as the rollout spells it becomes `spawnAgent` as the app-server does.
fn camel_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = false;
    for c in name.chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn duration_ms(duration: &Value) -> Option<i64> {
    millis(&duration["secs"])?.checked_add(duration["nanos"].as_i64()? / 1_000_000)
}

fn quote(arg: &str) -> String {
    if arg.is_empty() || arg.contains(char::is_whitespace) || arg.contains(['\'', '"']) { format!("'{}'", arg.replace('\'', "'\\''")) } else { arg.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_match_the_app_server_spelling() {
        for (rollout, server) in [("spawn_agent", "spawnAgent"), ("followup_task", "followupTask"), ("list_agents", "listAgents"), ("wait", "wait"), ("", "")] {
            assert_eq!(camel_case(rollout), server);
        }
    }
}
