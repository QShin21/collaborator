use super::*;
use collab_codex::read_rollout;
use collab_core::transcript::{ExecStatus, Item, MessagePhase, ThreadOrigin, TurnStatus};
use std::fs;
use std::path::Path;

#[tokio::test(start_paused = true)]
async fn rollout_and_server_agree_for_main_parent_and_subagent() {
    for (name, page) in [("main", "turns-after-compaction.json"), ("parent", "parent-turns-full.json"), ("subagent", "subagent-turns-full.json")] {
        let path = fixture_path(&format!("rollout-{name}.jsonl"));
        let disk = read_rollout(&path).unwrap();
        assert_eq!(disk.thread_id, thread_id(name));
        assert_eq!(disk.rollout_path.as_deref(), path.to_str());
        assert_eq!(disk.cwd.as_deref(), Some("/tmp/gate/work"));
        let server = full_thread(page).await;
        assert_eq!(disk.turns, server.turns);
        match name {
            "main" => {
                assert_eq!(disk.turns.len(), 5);
                assert_eq!(disk.origin, ThreadOrigin::Interactive);
                assert_eq!(disk.title.as_deref(), Some("第一轮：把导入改成支持断点续传"));
                assert_eq!(disk.session_id, Some(thread_id("main")));
                assert!(matches!(disk.turns[4].items.last(), Some(Item::Compaction { .. })));
            }
            "subagent" => {
                assert_eq!(disk.origin, ThreadOrigin::SubAgent);
                assert_eq!(disk.parent_thread_id, Some(thread_id("parent")));
            }
            _ => assert_eq!(disk.origin, ThreadOrigin::Interactive),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn fork_uses_exactly_the_inherited_prefix_or_fails() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sessions/2026/12/16");
    fs::create_dir_all(&dir).unwrap();
    let main = dir.join(format!("rollout-2026-12-16T13-50-19-{}.jsonl", thread_id("main")));
    let fork = dir.join(format!("rollout-2026-12-16T13-50-24-{}.jsonl", thread_id("fork")));
    fs::copy(fixture_path("rollout-main.jsonl"), &main).unwrap();
    fs::copy(fixture_path("rollout-fork.jsonl"), &fork).unwrap();
    let disk = read_rollout(&fork).unwrap();
    let server = read_pages("fork-thread-read.json", vec![fixture("fork-turns-full.json")]).await.unwrap();
    assert_eq!(disk.thread_id, thread_id("fork"));
    assert_eq!(disk.forked_from, Some(thread_id("main")));
    assert_eq!(disk.title.as_deref(), Some("第一轮：把导入改成支持断点续传"));
    assert_eq!(disk.turns.len(), 6);
    assert_eq!(disk.turns, server.turns);
    fs::remove_file(main).unwrap();
    assert!(matches!(read_rollout(&fork), Err(HistoryError::Incomplete(_))));
}

#[test]
fn unsupported_files_io_errors_and_damaged_lines() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("record.jsonl");
    assert!(matches!(read_rollout(&path), Err(HistoryError::Io(_))));
    for invalid in ["", "broken", r#"{"type":"event_msg"}"#, "{\"type\":\"session_meta\",\"payload\":{\"id\":\"x\"}}\n{\"type\":\"response_item\"}"] {
        fs::write(&path, invalid).unwrap();
        assert!(matches!(read_rollout(&path), Err(HistoryError::Unsupported(_))));
    }
    let main = fixture_path("rollout-main.jsonl");
    let damaged = fs::read_to_string(&main).unwrap().replacen('\n', "\nbroken\n", 1);
    fs::write(&path, damaged).unwrap();
    assert_eq!(read_rollout(&path).unwrap().turns, read_rollout(&main).unwrap().turns);
}

fn write_lines(path: &Path, records: &[Value]) {
    fs::write(path, records.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")).unwrap();
}

fn header(id: &str, ordinal: u64) -> Value {
    json!({"type":"session_meta","ordinal":ordinal,"payload":{"id":id}})
}

fn fork_header(id: &str, parent: &str, end: u64) -> Value {
    json!({"type":"session_meta","ordinal":end,"payload":{"id":id,"forked_from_id":parent,"forked_from_ordinal_exclusive":end}})
}

fn start(id: &str, ordinal: u64) -> Value {
    json!({"type":"event_msg","ordinal":ordinal,"payload":{"type":"task_started","turn_id":id,"started_at":123}})
}

fn segment(id: &str, base: &str, end: u64) -> Value {
    let mut meta = header(id, end);
    meta["payload"]["history_base"] = json!({"thread_id":base,"end_ordinal_exclusive":end,"end_byte_offset":32680});
    meta
}

fn turn_ids(path: &Path) -> Vec<String> {
    read_rollout(path).unwrap().turns.into_iter().map(|t| t.id).collect()
}

#[test]
fn successive_edits_keep_exactly_the_prefix_inherited_from_each_segment() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sessions");
    fs::create_dir_all(dir.join("later")).unwrap();
    let main = dir.join("rollout-time-A.jsonl");
    let first = dir.join("rollout-time-A_S1.jsonl");
    let second = dir.join("later/rollout-time-A_S2.jsonl");
    write_lines(&main, &[header("A", 0), start("one", 1), start("discarded", 2)]);
    write_lines(&first, &[segment("A", "A", 2), start("two", 3), start("discarded-again", 4)]);
    assert_eq!(turn_ids(&first), ["one", "two", "discarded-again"]);
    write_lines(&second, &[segment("A", "S1", 4), start("three", 5)]);
    assert_eq!(turn_ids(&second), ["one", "two", "three"]);
    // A further rollback can reach back past the entire middle segment.
    write_lines(&second, &[segment("A", "S1", 2), start("new-two", 3)]);
    assert_eq!(turn_ids(&second), ["one", "new-two"]);
}

#[test]
fn a_fork_and_its_edits_follow_the_segment_that_actually_supplied_the_history() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sessions");
    fs::create_dir_all(&dir).unwrap();
    write_lines(&dir.join("rollout-time-A.jsonl"), &[header("A", 0), start("one", 1), start("old", 2)]);
    write_lines(&dir.join("rollout-time-A_S1.jsonl"), &[segment("A", "A", 2), start("two", 3)]);
    let fork = dir.join("rollout-time-B.jsonl");
    let mut meta = fork_header("B", "A", 4);
    meta["payload"]["history_base"] = segment("B", "S1", 4)["payload"]["history_base"].clone();
    write_lines(&fork, &[meta.clone(), start("three", 5), start("discarded", 6)]);
    assert_eq!(turn_ids(&fork), ["one", "two", "three", "discarded"]);
    let edited = dir.join("rollout-time-B_S2.jsonl");
    meta["ordinal"] = json!(6);
    meta["payload"]["history_base"] = segment("B", "B", 6)["payload"]["history_base"].clone();
    write_lines(&edited, &[meta, start("four", 7)]);
    assert_eq!(turn_ids(&edited), ["one", "two", "three", "four"]);
    assert_eq!(read_rollout(&edited).unwrap().forked_from.as_deref(), Some("A"));
}

#[test]
fn a_missing_unrelated_or_truncated_segment_never_yields_a_partial_history() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sessions");
    fs::create_dir_all(&dir).unwrap();
    let edited = dir.join("rollout-time-A_S2.jsonl");
    let base = dir.join("rollout-time-X_S1.jsonl");
    write_lines(&edited, &[segment("A", "S1", 3), start("last", 4)]);
    assert!(matches!(read_rollout(&edited), Err(HistoryError::Incomplete(_))));
    write_lines(&base, &[header("X", 0), start("wrong", 1), start("other", 2)]);
    assert!(matches!(read_rollout(&edited), Err(HistoryError::Incomplete(_))));
    write_lines(&base, &[header("A", 0), start("only", 1)]);
    assert!(matches!(read_rollout(&edited), Err(HistoryError::Incomplete(_))));
    write_lines(&base, &[header("", 0), start("one", 1), start("two", 2)]);
    assert!(matches!(read_rollout(&edited), Err(HistoryError::Incomplete(_))));
}

#[test]
fn nested_forks_follow_ordinals_and_refuse_missing_positions_and_cycles() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("sessions");
    fs::create_dir_all(dir.join("a/b/c/d")).unwrap();
    let main = dir.join("a/b/c/d/rollout-time-main.jsonl");
    let fork = dir.join("rollout-time-fork.jsonl");
    let child = dir.join("rollout-time-child.jsonl");
    write_lines(&main, &[header("main", 0), start("first", 1), start("later", 2)]);
    write_lines(&fork, &[fork_header("fork", "main", 2), start("middle", 3), start("excluded", 4)]);
    write_lines(&child, &[fork_header("child", "fork", 4), start("last", 5)]);
    let snapshot = read_rollout(&child).unwrap();
    assert_eq!(snapshot.turns.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["first", "middle", "last"]);
    write_lines(&main, &[header("main", 0), json!({"type":"world_state"})]);
    assert!(matches!(read_rollout(&child), Err(HistoryError::Incomplete(_))));
    write_lines(&main, &[fork_header("main", "child", 1)]);
    assert!(matches!(read_rollout(&child), Err(HistoryError::Incomplete(_))));
}

#[test]
fn routes_late_events_quotes_arguments_and_keeps_unfinished_turns() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("record.jsonl");
    let completed = |item: Value| json!({"type":"event_msg","payload":{"turn_id":"first","type":"item_completed","item":item}});
    let mut meta = header("main", 0);
    meta["payload"]["source"] = json!({"subagent":{}});
    write_lines(
        &path,
        &[
            meta,
            start("first", 1),
            start("second", 2),
            completed(json!({"type":"UserMessage","content":[{"type":"text","text":"one"},{"type":"text","text":"two"},{"type":"file"}]})),
            completed(json!({"type":"AgentMessage","content":[{"type":"Text","text":"hello "},{"type":"Text","text":"world"}],"phase":"final_answer"})),
            completed(json!({"type":"CommandExecution","cwd":"file:///work","command":["tool","","a b","it's","a\"b"],"exit_code":1,
            "status":"failed","aggregated_output":"x".repeat(5000),"duration":{"secs":2,"nanos":125_000_000}})),
            completed(json!({"type":"Unknown","id":"x"})),
            completed(json!({"type":"Reasoning","text":"ignored"})),
            json!({"type":"event_msg","payload":{"turn_id":"first","type":"task_complete","completed_at":124}}),
        ],
    );
    let snapshot = read_rollout(&path).unwrap();
    assert_eq!(snapshot.title.as_deref(), Some("one two"));
    assert_eq!(snapshot.origin, ThreadOrigin::SubAgent);
    assert_eq!(snapshot.turns.len(), 2);
    assert_eq!(snapshot.turns[1].status, TurnStatus::InProgress);
    assert!(snapshot.turns[1].items.is_empty());
    let turn = &snapshot.turns[0];
    assert_eq!(turn.status, TurnStatus::Completed);
    assert_eq!(turn.started_at_ms, Some(123000));
    assert_eq!(turn.completed_at_ms, Some(124000));
    assert_eq!(turn.items.len(), 4);
    assert_eq!(turn.items[0], Item::UserMessage { id: String::new(), text: "one\ntwo".into(), attachments: 1 });
    assert_eq!(turn.items[1], Item::AgentMessage { id: String::new(), text: "hello world".into(), phase: MessagePhase::Final, questions: vec![] });
    assert_eq!(
        turn.items[2],
        Item::Command {
            id: String::new(),
            command: r#"tool '' 'a b' 'it'\''s' 'a"b'"#.into(),
            cwd: Some("/work".into()),
            exit_code: Some(1),
            status: ExecStatus::Failed,
            output: collab_core::text::head_tail(&"x".repeat(5000), 1200, 2800),
            duration_ms: Some(2125)
        }
    );
    assert_eq!(turn.items[3], Item::Other { id: "x".into(), type_name: "Unknown".into() });
}
