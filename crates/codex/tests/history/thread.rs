use super::*;
use collab_codex::{MAX_OUTPUT_CHARS, MAX_TURNS};
use collab_core::transcript::{ExecStatus, Item, MessagePhase, ThreadOrigin, TurnStatus};

#[tokio::test(start_paused = true)]
async fn metadata_and_origins_match_the_recorded_threads() {
    let mut harness = Harness::new();
    let call = harness.meta(&thread_id("main"));
    let mut peer = harness.accept().await;
    let request = peer.read().await;
    assert_eq!(request, json!({"id":2,"method":"thread/read","params":{"threadId":thread_id("main")}}));
    peer.reply(&request, fixture("thread-read.json")).await;
    let snapshot = call.await.unwrap().unwrap();
    let main = thread_id("main");
    assert_eq!(snapshot.thread_id, main);
    assert_eq!(snapshot.session_id.as_deref(), Some(main.as_str()));
    assert_eq!(snapshot.cwd.as_deref(), Some("/tmp/gate/work"));
    assert_eq!(snapshot.title.as_deref(), Some("第一轮：把导入改成支持断点续传"));
    assert_eq!(snapshot.origin, ThreadOrigin::Interactive);
    assert_eq!(snapshot.model.as_deref(), Some("fake-gpt"));
    assert_eq!(snapshot.rollout_path, Some(format!("/tmp/gate/codex-home/sessions/2026/12/16/rollout-2026-12-16T13-50-19-{main}.jsonl")));
    assert_eq!(snapshot.created_at_ms, Some(1_797_400_219_000));
    assert_eq!(snapshot.updated_at_ms, Some(1_797_400_221_000));
    assert!(snapshot.turns.is_empty());

    let call = harness.meta(&thread_id("subagent"));
    let request = peer.read().await;
    peer.reply(&request, fixture("subagent-thread-read.json")).await;
    let child = call.await.unwrap().unwrap();
    assert_eq!(child.origin, ThreadOrigin::SubAgent);
    assert_eq!(child.parent_thread_id, Some(thread_id("parent")));

    let call = harness.meta(&thread_id("fork"));
    let request = peer.read().await;
    peer.reply(&request, fixture("fork-thread-read.json")).await;
    let fork = call.await.unwrap().unwrap();
    assert_eq!(fork.origin, ThreadOrigin::Interactive);
    assert_eq!(fork.forked_from, Some(main));
    assert_eq!(harness.connects(), 1);
}

#[tokio::test(start_paused = true)]
async fn source_signals_are_independent_and_subagents_take_priority() {
    use ThreadOrigin::*;
    let mut harness = Harness::new();
    let mut peer = harness.successful_connection().await;
    for (mut raw, origin) in [
        (json!({"source":"cli"}), Interactive),
        (json!({"source":"appServer"}), Interactive),
        (json!({"source":{"custom":"desktop"}}), Interactive),
        (json!({"source":"exec"}), Exec),
        (json!({"source":"cli","threadSource":"subagent"}), SubAgent),
        (json!({"source":"exec","parentThreadId":"p"}), SubAgent),
        (json!({"source":{"subAgent":null,"custom":"desktop"}}), SubAgent),
        (json!({"source":"other"}), Unknown),
    ] {
        let call = harness.meta("id");
        let request = peer.read().await;
        raw["id"] = json!("id");
        raw["preview"] = json!(format!("  a\n\t{}  ", "文".repeat(100)));
        raw["createdAt"] = json!(i64::MAX);
        peer.reply(&request, json!({"result":{"thread":raw}})).await;
        let snapshot = call.await.unwrap().unwrap();
        assert_eq!(snapshot.origin, origin);
        assert_eq!(snapshot.title, Some(format!("a {}…", "文".repeat(77))));
        assert_eq!(snapshot.created_at_ms, None);
    }
    let call = harness.meta("id");
    let request = peer.read().await;
    peer.reply(&request, json!({"result":{"thread":{"id":"id","name":"named","preview":"ignored","turns":[{"id":"t"}]}}})).await;
    let snapshot = call.await.unwrap().unwrap();
    assert_eq!(snapshot.title.as_deref(), Some("named"));
    assert!(snapshot.turns.is_empty());
}

#[tokio::test(start_paused = true)]
async fn full_items_and_interrupted_turn_are_preserved() {
    let snapshot = full_thread("turns-full.json").await;
    assert_eq!(snapshot.turns.len(), 4);
    let second = &snapshot.turns[1];
    assert!(matches!(second.items.as_slice(), [Item::UserMessage { .. }, Item::Command { .. }, Item::AgentMessage { .. }]));
    assert_eq!(
        second.items[1],
        Item::Command {
            id: "call_2".into(),
            command: "/bin/bash -lc 'echo tool-ok'".into(),
            cwd: Some("/tmp/gate/work".into()),
            exit_code: Some(0),
            status: ExecStatus::Completed,
            output: "tool-ok\n".into(),
            duration_ms: Some(0)
        }
    );
    let third = &snapshot.turns[2];
    assert_eq!(third.status, TurnStatus::Interrupted);
    assert_eq!(third.started_at_ms, Some(1_797_400_219_000));
    assert_eq!(third.completed_at_ms, Some(1_797_400_220_000));
    assert!(matches!(third.items.as_slice(), [Item::UserMessage { .. }]));
    assert_eq!(full_thread("turns-in-flight.json").await.turns[4].status, TurnStatus::Interrupted);
}

#[tokio::test(start_paused = true)]
async fn cursor_pages_give_the_same_order_as_the_full_list() {
    let snapshot = read_pages("thread-read.json", vec![fixture("turns-page-1.json"), fixture("turns-page-2.json")]).await.unwrap();
    assert_eq!(snapshot.turns.len(), 4);
    assert_eq!(snapshot.turns, full_thread("turns-full.json").await.turns);
}

#[tokio::test(start_paused = true)]
async fn compaction_folds_into_the_previous_turn_even_across_pages() {
    let snapshot = full_thread("turns-after-compaction.json").await;
    assert_eq!(snapshot.turns.len(), 5);
    assert!(matches!(snapshot.turns[4].items.last(), Some(Item::Compaction { .. })));

    let compaction = json!({"id":"c","items":[{"type":"contextCompaction"}]});
    let first = json!({"result":{"data":[compaction,{"id":"empty"}],"nextCursor":"next"}});
    let second = json!({"result":{"data":[
        compaction,
        {"id":"mixed","items":[{"type":"contextCompaction"},{"type":"userMessage"}]},
        {"id":"filtered","items":[{"type":"reasoning"},{"type":"contextCompaction"}]}
    ]}});
    let snapshot = read_pages("thread-read.json", vec![first, second]).await.unwrap();
    assert_eq!(snapshot.turns.len(), 4);
    assert_eq!(snapshot.turns[0].id, "c");
    assert_eq!(snapshot.turns[1].id, "empty");
    assert!(matches!(snapshot.turns[1].items.as_slice(), [Item::Compaction { .. }]));
    assert_eq!(snapshot.turns[2].id, "mixed");
    assert_eq!(snapshot.turns[3].id, "filtered");
    assert!(matches!(snapshot.turns[3].items.as_slice(), [Item::Compaction { .. }]));
}

#[tokio::test(start_paused = true)]
async fn parent_can_spawn_an_agent_and_finish_a_turn_without_an_answer() {
    let snapshot = full_thread("parent-turns-full.json").await;
    assert_eq!(snapshot.turns.len(), 2);
    assert_eq!(
        snapshot.turns[0].items[1],
        Item::SubAgent {
            id: "call_8".into(),
            action: "spawnAgent".into(),
            prompt: Some("子代理任务：用一句话回答".into()),
            agents: 1,
            status: ExecStatus::Completed
        }
    );
    assert_eq!(snapshot.turns[1].status, TurnStatus::Completed);
    assert!(matches!(snapshot.turns[1].items.as_slice(), [Item::UserMessage { .. }]));
}

#[tokio::test(start_paused = true)]
async fn projects_only_supported_fields_and_bounds_unicode_output() {
    let head = "头".repeat(1200);
    let tail = "尾".repeat(2800);
    let items = json!([
        {"type":"reasoning","text":"omit"},
        {"type":"newItem","id":"new","text":"omit"},
        {"type":"userMessage","content":[{"type":"text","text":"a"},{"type":"image","url":"omit"},{"type":"text","text":"b"},{"type":"audio"}]},
        {"type":"agentMessage","phase":"commentary","questions":[{},{"question":"which?"},{"question":42}]},
        {"type":"agentMessage","phase":"partial_answer"},
        {"type":"agentMessage","phase":"final_answer"},
        {"type":"agentMessage","phase":null},
        {"type":"fileChange","status":"declined","changes":[
            {"kind":{"type":"add"},"path":"src/a.rs","diff":"omit"},
            {"kind":{"type":"update"},"path":"src/b.rs"},{"kind":{"type":"delete"},"path":"src/c.rs"}
        ]},
        {"type":"hookPrompt","fragments":[{"text":"first"},{"text":"last"}]},
        {"type":"commandExecution","aggregatedOutput":format!("{head}omit{tail}"), "status":"failed","exitCode":i64::MAX},
        {"type":"plan","text":"steps"},
        {"type":"mcpToolCall","server":"s","tool":"t","arguments":"omit","result":"omit","status":"inProgress"},
        {"type":"dynamicToolCall","server":"omit","tool":"run","status":"completed"},
        {"type":"webSearch","query":"topic"},
        {"type":"collabAgentToolCall","status":"interrupted"},
        {"type":"commandExecution","aggregatedOutput":null,"command":false}
    ]);
    let page = json!({"result":{"data":[{"id":"t","status":"failed","error":{"message":"oops"},"items":items},{"id":"u","status":"inProgress"}]}});
    let snapshot = read_pages("thread-read.json", vec![page]).await.unwrap();
    assert_eq!(snapshot.turns[0].error.as_deref(), Some("oops"));
    assert_eq!(snapshot.turns[0].status, TurnStatus::Failed);
    assert_eq!(snapshot.turns[1].status, TurnStatus::InProgress);
    let items = &snapshot.turns[0].items;
    assert_eq!(items.len(), 15);
    assert!(!serde_json::to_string(items).unwrap().contains("omit"));
    assert_eq!(items[0], Item::Other { id: "new".into(), type_name: "newItem".into() });
    assert_eq!(items[1], Item::UserMessage { id: String::new(), text: "a\nb".into(), attachments: 2 });
    for (offset, expected) in [MessagePhase::Commentary, MessagePhase::Partial, MessagePhase::Final, MessagePhase::Unknown].into_iter().enumerate() {
        let Item::AgentMessage { phase, questions, .. } = &items[2 + offset] else { panic!() };
        assert_eq!(*phase, expected);
        if offset == 0 { assert_eq!(questions, &["which?"]) } else { assert!(questions.is_empty()) }
    }
    assert_eq!(
        items[6],
        Item::FileChange {
            id: String::new(),
            paths: vec!["add src/a.rs".into(), "update src/b.rs".into(), "delete src/c.rs".into()],
            status: ExecStatus::Declined
        }
    );
    assert_eq!(items[7], Item::HookPrompt { id: String::new(), text: "first\n\nlast".into() });
    let Item::Command { output, exit_code: None, status: ExecStatus::Failed, .. } = &items[8] else { panic!() };
    let marker = "\n…（中间省略 4 个字符）…\n";
    assert_eq!(output, &format!("{head}{marker}{tail}"));
    assert_eq!(output.chars().count(), MAX_OUTPUT_CHARS + marker.chars().count());
    assert!(matches!(&items[9], Item::Plan { text, .. } if text == "steps"));
    assert!(matches!(&items[10], Item::ToolCall { server: Some(s), tool, status: ExecStatus::InProgress, .. } if s == "s" && tool == "t"));
    assert!(matches!(&items[11], Item::ToolCall { server: None, tool, .. } if tool == "run"));
    assert!(matches!(&items[12], Item::WebSearch { query, .. } if query == "topic"));
    assert!(matches!(&items[13], Item::SubAgent { status: ExecStatus::Failed, .. }));
    assert!(matches!(&items[14], Item::Command { output, command, .. } if output.is_empty() && command.is_empty()));
}

#[tokio::test(start_paused = true)]
async fn classifies_errors_at_both_read_stages() {
    let mut harness = Harness::new();
    let call = harness.meta("missing");
    let mut peer = harness.accept().await;
    let request = peer.read().await;
    peer.reply(&request, fixture("thread-read-unknown.json")).await;
    assert_eq!(call.await.unwrap(), Err(HistoryError::ThreadNotFound));
    for error in [fixture("turns-bad-id.json"), fixture("turns-unknown.json"), json!({"error":{"code":1,"message":"record NOT FOUND"}})] {
        assert_eq!(read_pages("thread-read.json", vec![error]).await, Err(HistoryError::ThreadNotFound));
    }
    let error = json!({"error":{"code":-123,"message":"unavailable"}});
    assert_eq!(read_pages("thread-read.json", vec![error]).await, Err(HistoryError::Server { code: -123, message: "unavailable".into() }));
}

#[tokio::test(start_paused = true)]
async fn structural_errors_and_pagination_loops_fail_closed() {
    let looping = json!({"result":{"data":[],"nextCursor":"same"}});
    let many = vec![json!({"id":"x","items":[{"type":"contextCompaction"}]}); MAX_TURNS];
    for pages in [
        vec![json!({"result":{"data":{}}})],
        vec![json!({"result":{"data":[{}]}})],
        vec![json!({"result":{"data":[], "nextCursor":false}})],
        vec![looping.clone(), looping],
        vec![json!({"result":{"data":many,"nextCursor":"more"}})],
    ] {
        assert!(matches!(read_pages("thread-read.json", pages).await, Err(HistoryError::Protocol(_))));
    }
}

#[test]
fn error_codes_and_retry_policy_are_stable() {
    use HistoryError::*;
    for (err, code, retry) in [
        (Spawn(String::new()), "spawn", false),
        (Timeout, "timeout", true),
        (Disconnected, "disconnected", true),
        (ThreadNotFound, "thread_not_found", true),
        (Server { code: 1, message: String::new() }, "server", false),
        (Protocol(String::new()), "protocol", false),
        (Io(String::new()), "io", false),
        (Unsupported(String::new()), "unsupported", false),
        (Incomplete(String::new()), "incomplete", false),
    ] {
        assert_eq!(err.code(), code);
        assert_eq!(err.is_transient(), retry);
    }
}
