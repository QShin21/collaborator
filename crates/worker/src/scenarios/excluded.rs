//! Which conversations a change of the excluded directories concerns, and what stays private then.
use super::*;

fn started(cwd: &str) -> HookEvent {
    HookEvent::SessionStart { source: "startup".into(), cwd: Some(cwd.into()), model: None, transcript_path: None }
}

fn seen(bench: &Bench, words: &str) -> bool {
    lock(&bench.models.asked).iter().any(|(_, _, ask)| ask.text().contains(words))
}

fn from(bench: &Bench) -> Value {
    bench.snapshot("task")["send_from_turn"].clone()
}

fn excluding(dirs: &[&str]) -> Settings {
    Settings { excluded_dirs: dirs.iter().map(|dir| dir.to_string()).collect(), ..settings(1) }
}

/// The conversation goes on in another directory.
async fn moves(bench: &Bench, talk: &mut Talk<'_>, cwd: &str) {
    talk.cwd = Some(cwd.into());
    talk.publish();
    std::thread::sleep(std::time::Duration::from_millis(2));
    bench.hook("task", started(cwd)).await;
}

/// A turn whose events reach us while the history cannot be read, so that nobody knows where it is.
async fn said_somewhere(bench: &Bench, talk: &mut Talk<'_>, words: &str) {
    for event in [talk.begin(words), talk.end(vec![said("好。")])] {
        bench.history.fail("task", "no_codex");
        bench.hook("task", event).await;
    }
}

/// The conversation was in one excluded directory and went on in another. "Also check what was said
/// before" for the second does not reach what was said in the first.
#[tokio::test]
async fn freeing_one_directory_does_not_free_another() {
    for (dirs, second) in [(["/work/secret", "/work/other"], "/work/other"), (["/work", "/work/secret"], "/work/orders")] {
        let bench = Bench::new(excluding(&dirs), steady());
        let mut talk = Talk::new(&bench, "task");
        moves(&bench, &mut talk, "/work/secret").await;
        talk.turn("机密目录里说的话", vec![said("好。")]).await;
        moves(&bench, &mut talk, second).await;
        talk.turn("第二个目录里说的话", vec![said("好。")]).await;
        assert_eq!(bench.sent(), 0);
        bench.update(json!({"excluded_dirs":["/work/secret"],"backfill_excluded":true})).await;
        assert_eq!((from(&bench), seen(&bench, "第二个目录"), seen(&bench, "机密目录")), (json!(2), true, false), "{dirs:?}");
    }
}

/// Nobody learned where it was said. It may have been in there, whatever happens before the
/// directory is freed.
#[tokio::test(start_paused = true)]
async fn an_unknown_directory_may_have_been_an_excluded_one() {
    for how in ["cleared", "age", "left"] {
        let bench = Bench::new(excluding(&["/work/private"]), steady());
        let mut talk = Talk::new(&bench, "task");
        talk.cwd = Some("/work/private".into());
        said_somewhere(&bench, &mut talk, "目录里说的话").await;
        match how {
            "cleared" => drop(bench.panel("clear_data", "task", json!({"scope":"all"})).await.unwrap()),
            "age" => crate::apply_retention(&bench.app, now_ms() + 31 * 86_400_000),
            _ => moves(&bench, &mut talk, "/work/orders").await,
        }
        bench.update(json!({"excluded_dirs":[]})).await;
        talk.turn("后来的话", vec![said("好。")]).await;
        assert_eq!((from(&bench), seen(&bench, "后来的话"), seen(&bench, "目录里")), (json!(2), true, false), "{how}");
    }
}

/// The page says that conversations in a freed directory are supervised from then on. That holds for
/// older ones too, whether or not they had been looked at before. "Also check what was said before"
/// does not reach what was said before the user agreed to any of it.
#[tokio::test]
async fn an_older_conversation_in_a_freed_directory_is_supervised() {
    for (looked_at, backfill) in [(false, false), (false, true), (true, false), (true, true)] {
        let bench = Bench::new(if looked_at { settings(1) } else { excluding(&["/work"]) }, steady());
        let mut talk = Talk::new(&bench, "task");
        talk.created_at_ms = now_ms() - 3_600_000;
        talk.begin("很早以前的话");
        talk.turns[0].started_at_ms = Some(talk.created_at_ms);
        let end = talk.end(vec![said("好。")]);
        bench.hook("task", started("/work/orders")).await;
        bench.hook("task", end).await;
        if looked_at {
            assert_eq!(bench.snapshot("task")["scope"], "undecided");
            bench.update(json!({"excluded_dirs":["/work"]})).await;
        }
        assert_eq!(bench.snapshot("task")["scope"], "excluded");
        talk.turn("在目录里又说的话", vec![said("好。")]).await;
        bench.update(json!({"excluded_dirs":[],"backfill_excluded":backfill})).await;
        for _ in 0..2 {
            talk.turn("后来的话", vec![said("好。")]).await;
            let why = format!("looked at: {looked_at}, backfill: {backfill}");
            assert_eq!((from(&bench), seen(&bench, "在目录里又说"), seen(&bench, "很早以前")), (json!(if backfill { 2 } else { 3 }), backfill, false), "{why}");
            assert_eq!(bench.checks("task").last().unwrap().1, s::CHECK_DONE, "{why}");
        }
    }
}

/// A look can begin at any moment. When the directory is off the list, what is in there must be
/// limited already; and until it is, a new message in there still counts as said in there.
#[tokio::test]
async fn a_directory_is_freed_in_the_right_order() {
    for backfill in [false, true] {
        let (bench, _delay) = Bench::on_disk(excluding(&["/work"]), steady());
        bench.hook("task", started("/work/orders")).await;
        let db = rusqlite::Connection::open(bench.app.paths.db()).unwrap();
        db.execute_batch(
            "CREATE TABLE at_saving (private INTEGER, excluded INTEGER);
             CREATE TRIGGER saving AFTER UPDATE ON setting BEGIN
                 INSERT INTO at_saving SELECT extra_json ->> 'private_until_ms' > 0, extra_json ->> 'excluded_until_ms' > 0 FROM thread;
             END",
        )
        .unwrap();
        bench.update(json!({"excluded_dirs":[],"backfill_excluded":backfill})).await;
        let seen: (bool, bool) = db.query_row("SELECT COALESCE(private, 0), COALESCE(excluded, 0) FROM at_saving", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(seen, (!backfill, true), "backfill: {backfill}");
        assert_eq!(bench.app.store.thread("task").unwrap().unwrap().extra.sent_from_ms() > 0, !backfill);
    }
}

/// The first hook outside comes after the host has begun the turn.
#[tokio::test]
async fn the_first_message_outside_is_checked_when_its_hook_is_slow() {
    let bench = Bench::new(excluding(&["/work/private"]), steady());
    let mut talk = Talk::new(&bench, "task");
    moves(&bench, &mut talk, "/work/private").await;
    talk.turn("目录里说的话", vec![said("好。")]).await;
    let second = later_second();
    talk.cwd = Some("/work/orders".into());
    let begin = talk.begin_at("后来的话", second);
    bench.hook_at("task", started("/work/orders"), second + 970).await;
    bench.hook_at("task", begin, second + 1050).await;
    let end = talk.end(vec![said("好。")]);
    bench.hook_at("task", end, second + 1500).await;
    assert_eq!((from(&bench), bench.checks("task").last().unwrap().1.as_str(), seen(&bench, "目录里说")), (json!(2), s::CHECK_DONE, false));
}

/// A fork is opened and goes to another directory. "Also check what was said before" is about the
/// conversations that are in the directory then.
#[tokio::test]
async fn a_fork_that_was_only_opened_is_not_freed_with_its_source() {
    let bench = Bench::new(excluding(&["/work/private"]), steady());
    let mut source = Talk::new(&bench, "source");
    source.cwd = Some("/work/private".into());
    bench.hook("source", started("/work/private")).await;
    source.turn("目录里说的话", vec![said("好。")]).await;
    let mut fork = Talk::new(&bench, "task");
    fork.forked_from = Some("source".into());
    fork.turns = source.turns.clone();
    moves(&bench, &mut fork, "/work/orders").await;
    bench.update(json!({"excluded_dirs":[],"backfill_excluded":true})).await;
    fork.turn("后来的话", vec![said("好。")]).await;
    assert_eq!((bench.snapshot("source")["send_from_turn"].clone(), from(&bench)), (json!(1), json!(2)));
}

/// Which directory it is in is told late, by an event that was waiting in the queue.
#[tokio::test]
async fn a_late_event_does_not_make_the_first_message_an_old_one() {
    let bench = Bench::new(excluding(&["/work/private"]), steady());
    let mut talk = Talk::new(&bench, "task");
    let (event, at) = (started("/work/orders"), now_ms());
    let begin = talk.begin("加断点续传");
    bench.hook_only("task", begin).await;
    let envelope = HookEnvelope { thread_id: "task".into(), session_id: None, received_at_ms: at, delivery: Delivery::Queue, agent_id: None, event };
    intake::replay(&bench.app, &envelope, &json!({})).unwrap();
    bench.app.settle().await;
    talk.answers(vec![said("好。")]).await;
    assert_eq!((from(&bench), bench.checks("task")[0].1.as_str()), (json!(1), s::CHECK_DONE));
}

/// Nothing is on record about where a fork came from, and the host does not tell. It may be from an
/// excluded directory.
#[tokio::test]
async fn a_fork_may_be_from_an_excluded_directory() {
    let bench = Bench::new(excluding(&["/work/private"]), steady());
    let mut source = Talk::new(&bench, "source");
    source.begin("目录里说的话");
    source.end(vec![said("好。")]);
    let mut fork = Talk::new(&bench, "task");
    fork.forked_from = Some("source".into());
    fork.turns = source.turns.clone();
    bench.history.fail("source", "timeout");
    fork.turn("后来的话", vec![said("好。")]).await;
    assert_eq!((from(&bench), seen(&bench, "目录里说")), (json!(2), false));
}

#[tokio::test]
async fn other_conversations_stay_as_they_are_when_the_list_changes() {
    for cwd in [Some("/work/orders".to_string()), None] {
        let bench = Bench::new(excluding(&["/elsewhere"]), steady());
        let mut talk = Talk::new(&bench, "task");
        talk.cwd = cwd.clone();
        talk.turn("加断点续传", vec![said("好。")]).await;
        bench.update(json!({"excluded_dirs":[]})).await;
        assert_eq!(from(&bench), 1, "{cwd:?}");
    }
}

/// Its history cannot be read yet, so nobody knows its directory. Nothing is taken off the list.
#[tokio::test(start_paused = true)]
async fn adding_a_directory_limits_nothing() {
    for (before, patch) in [
        (vec![], json!({"excluded_dirs":["/other"]})),
        (vec!["/elsewhere"], json!({"excluded_dirs":["/elsewhere","/other"]})),
        (vec!["/elsewhere"], json!({"intensity":"deep"})),
    ] {
        let bench = Bench::new(excluding(&before), steady());
        let mut talk = Talk::new(&bench, "task");
        said_somewhere(&bench, &mut talk, "加断点续传").await;
        bench.update(patch.clone()).await;
        talk.publish();
        bench.app.kick("task");
        bench.app.settle().await;
        assert_eq!((from(&bench), bench.checks("task")[0].1.as_str()), (json!(1), s::CHECK_DONE), "{patch}");
    }
}

/// Another directory is taken off the list, or the inner one of two that cover it.
#[tokio::test]
async fn a_directory_that_is_still_covered_is_not_freed() {
    for other in ["/elsewhere", "/work/orders"] {
        let bench = Bench::new(excluding(&["/work", other]), steady());
        let mut talk = Talk::new(&bench, "task");
        bench.hook("task", started("/work/orders")).await;
        talk.turn("加断点续传", vec![said("好。")]).await;
        bench.update(json!({"excluded_dirs":["/work"]})).await;
        bench.update(json!({"excluded_dirs":[],"backfill_excluded":true})).await;
        assert_eq!(from(&bench), 1, "{other}");
    }
}

/// "Also check what was said before" is about the directory, not about a pause.
#[tokio::test]
async fn freeing_a_directory_leaves_a_pause_private() {
    let bench = Bench::new(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("好。")]).await;
    bench.panel("pause", "task", json!({"paused":true})).await.unwrap();
    talk.turn("暂停时说的话", vec![said("暂停时的回复")]).await;
    bench.panel("pause", "task", json!({"paused":false})).await.unwrap();
    bench.update(json!({"excluded_dirs":["/work"]})).await;
    talk.turn("目录里说的话", vec![said("好。")]).await;
    bench.update(json!({"excluded_dirs":[],"backfill_excluded":true})).await;
    assert_eq!((from(&bench), seen(&bench, "目录里"), seen(&bench, "暂停时")), (json!(3), true, false));
}

/// No event told of what was said in the excluded directory; then the conversation leaves it.
#[tokio::test]
async fn leaving_a_directory_covers_what_no_event_told() {
    let bench = Bench::new(excluding(&["/work/private"]), steady());
    let mut talk = Talk::new(&bench, "task");
    moves(&bench, &mut talk, "/work/private").await;
    let second = later_second();
    talk.begin_at("目录里说的话", second - 6000);
    talk.end(vec![said("好。")]);
    talk.cwd = Some("/work/orders".into());
    talk.publish();
    bench.hook_at("task", started("/work/orders"), second + 20).await;
    let begin = talk.begin_at("后来的话", second);
    bench.hook_at("task", begin, second + 50).await;
    let end = talk.end(vec![said("好。")]);
    bench.hook_at("task", end, second + 500).await;
    assert_eq!((from(&bench), seen(&bench, "目录里")), (json!(2), false));
}

#[tokio::test]
async fn being_in_an_excluded_directory_is_noted_at_once() {
    let until = |bench: &Bench| bench.app.store.thread("task").unwrap().unwrap().extra.excluded_until_ms;
    // From the event.
    let bench = Bench::new(excluding(&["/work/private"]), steady());
    let event = started("/work/private");
    let envelope = HookEnvelope { thread_id: "task".into(), session_id: None, received_at_ms: 500, delivery: Delivery::McpTool, agent_id: None, event };
    intake::hook(&bench.app, &json!({"envelope":envelope,"host":{}})).await.unwrap();
    assert_eq!(until(&bench), 501);
    // From the host: before the history is read, and with it.
    for told in [None, Some("/work/orders")] {
        let bench = Bench::new(excluding(&["/work/private"]), steady());
        let mut talk = Talk::new(&bench, "task");
        talk.cwd = Some("/work/private".into());
        if let Some(cwd) = told {
            bench.history.fail("task", "no_codex");
            bench.hook("task", started(cwd)).await;
        }
        talk.says("目录里说的话").await;
        assert_eq!((bench.snapshot("task")["scope"].clone(), until(&bench) > 0), (json!("excluded"), true), "{told:?}");
    }
}

/// The conversation it came from is in an excluded directory and was never heard of.
#[tokio::test]
async fn a_fork_out_of_an_excluded_directory_keeps_it_private() {
    let bench = Bench::new(excluding(&["/work/private"]), steady());
    let mut source = Talk::new(&bench, "source");
    source.cwd = Some("/work/private".into());
    source.begin("目录里说的话");
    source.end(vec![said("好。")]);
    let mut fork = Talk::new(&bench, "task");
    fork.forked_from = Some("source".into());
    fork.turns = source.turns.clone();
    fork.turn("后来的话", vec![said("好。")]).await;
    assert_eq!((from(&bench), seen(&bench, "目录里")), (json!(2), false));
}
