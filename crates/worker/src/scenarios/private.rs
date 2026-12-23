//! What is said during a pause or in an excluded directory is never sent, whatever happens
//! afterwards, and the first message after it is supervised again.
use super::*;

/// The kinds of request that showed a model something with `words` in it.
fn leaks(bench: &Bench, words: &str) -> Vec<&'static str> {
    lock(&bench.models.asked).iter().filter(|(_, _, ask)| ask.text().contains(words)).map(|(_, _, ask)| ask.kind.as_str()).collect()
}

fn pausing(bench: &Bench, thread: &str, paused: bool) -> Value {
    json!({"host_thread_id":thread,"args":{"token":bench.app.tokens.issue(thread),"paused":paused}})
}

async fn pause(bench: &Bench, paused: bool) {
    bench.panel("pause", "task", json!({"paused": paused})).await.unwrap();
}

fn started(cwd: &str) -> HookEvent {
    HookEvent::SessionStart { source: "startup".into(), cwd: Some(cwd.into()), model: None, transcript_path: None }
}

/// The history as it is now. `put` makes the host show it again.
fn shown(bench: &Bench, thread: &str) -> Result<ThreadSnapshot, crate::history::HistoryFailure> {
    lock(&bench.history.threads).get(thread).cloned().unwrap()
}

fn put(bench: &Bench, thread: &str, history: Result<ThreadSnapshot, crate::history::HistoryFailure>) {
    lock(&bench.history.threads).insert(thread.into(), history);
}

/// An ordinary turn, and one from a pause that goes on.
async fn paused_talk(bench: &Bench) -> Talk<'_> {
    let mut talk = Talk::new(bench, "task");
    talk.turn("加断点续传", vec![said("先看代码。")]).await;
    pause(bench, true).await;
    talk.turn("暂停时说的话", vec![said("暂停时的回复")]).await;
    talk
}

/// The next message is looked at, and nothing from the pause goes with it.
async fn goes_on(bench: &Bench, talk: &mut Talk<'_>, why: &str) {
    talk.turn("后来的话", vec![said("普通的回复")]).await;
    assert_eq!(bench.checks(&talk.id).last().map(|check| check.1.clone()), Some(s::CHECK_DONE.into()), "{why}: not supervised");
    assert_eq!(leaks(bench, "暂停时"), [""; 0], "{why}");
}

#[tokio::test]
async fn clearing_and_the_end_of_the_retention_period_keep_a_pause_private() {
    for resumed in [false, true] {
        for how in ["thread", "all", "age"] {
            let why = format!("{how}, resumed first: {resumed}");
            let bench = Bench::new(settings(1), steady());
            let mut talk = paused_talk(&bench).await;
            if resumed {
                pause(&bench, false).await;
            }
            match how {
                "age" => crate::apply_retention(&bench.app, now_ms() + 31 * 86_400_000),
                scope => drop(bench.panel("clear_data", "task", json!({"scope": scope})).await.unwrap()),
            }
            if how != "thread" {
                assert_eq!((bench.app.store.thread("task").unwrap(), bench.app.store.event_count("task").unwrap()), (None, 0), "{why}");
            }
            if !resumed {
                let sent = bench.sent();
                talk.turn("暂停时又说的话", vec![said("暂停时的回复")]).await;
                assert_eq!((bench.snapshot("task")["paused"].clone(), bench.sent()), (json!(true), sent), "{why}: it stays paused");
                pause(&bench, false).await;
            }
            goes_on(&bench, &mut talk, &why).await;
        }
    }
}

/// Neither an answer that comes in after the clearing nor another look at the conversation leaves
/// anything behind that a second clearing does not reach.
#[tokio::test]
async fn clearing_everything_leaves_nothing_the_second_time_either() {
    let (bench, delay) = Bench::on_disk(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("先看代码。")]).await;
    pause(&bench, true).await;
    pause(&bench, false).await;
    talk.says("继续").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("好。")])).await;
    delay.wait().await;
    let clear = || async {
        let args = json!({"token":bench.app.tokens.issue("task"),"scope":"all"});
        bench.call("panel.clear_data", json!({"host_thread_id":"task","args":args})).await.unwrap();
    };
    clear().await;
    // The answer comes in only now.
    delay.release.notify_one();
    bench.app.settle().await;
    bench.app.kick("task");
    bench.app.settle().await;
    clear().await;
    let store = &bench.app.store;
    assert_eq!((store.thread_count().unwrap(), store.thread("task").unwrap()), (0, None));
    assert!(store.usage_by_seat("task").unwrap().is_empty(), "an answer from after the first clearing is still there");
    goes_on(&bench, &mut talk, "cleared twice").await;
}

/// The user resumes and clears the records of the conversation while a check is being written.
#[tokio::test]
async fn clearing_right_after_a_pause_keeps_it_private() {
    let (bench, delay) = Bench::on_disk(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("先看代码。")])).await;
    delay.wait().await;
    bench.call("panel.pause", pausing(&bench, "task", true)).await.unwrap();
    bench.hook_only("task", talk.begin("暂停时说的话")).await;
    bench.hook_only("task", talk.end(vec![said("暂停时的回复")])).await;
    bench.call("panel.pause", pausing(&bench, "task", false)).await.unwrap();
    let args = json!({"token":bench.app.tokens.issue("task"),"scope":"thread"});
    bench.call("panel.clear_data", json!({"host_thread_id":"task","args":args})).await.unwrap();
    delay.release.notify_one();
    bench.app.settle().await;
    goes_on(&bench, &mut talk, "cleared during a check").await;
}

/// The host shows what was said in the pause only after the user has resumed; its event can be late
/// too, or the records can have been cleared since.
#[tokio::test(start_paused = true)]
async fn a_history_that_is_behind_keeps_a_pause_private() {
    for how in ["history", "event", "cleared"] {
        let bench = Bench::new(settings(1), steady());
        let mut talk = Talk::new(&bench, "task");
        let first = talk.begin("加断点续传");
        let first_at = now_ms();
        bench.hook("task", first.clone()).await;
        talk.answers(vec![said("先看代码。")]).await;
        let old = shown(&bench, "task");
        pause(&bench, true).await;
        let begin = talk.begin("暂停时说的话");
        let begun_at = now_ms();
        if how != "event" {
            bench.hook("task", begin.clone()).await;
            talk.answers(vec![said("暂停时的回复")]).await;
        }
        let whole = shown(&bench, "task");
        put(&bench, "task", old);
        std::thread::sleep(std::time::Duration::from_millis(2));
        pause(&bench, false).await;
        let queued = |event: HookEvent, at: i64| {
            let envelope = HookEnvelope { thread_id: "task".into(), session_id: None, received_at_ms: at, delivery: Delivery::Queue, agent_id: None, event };
            intake::replay(&bench.app, &envelope, &json!({})).unwrap();
        };
        match how {
            "event" => queued(begin, begun_at),
            "cleared" => {
                bench.panel("clear_data", "task", json!({"scope":"all"})).await.unwrap();
                queued(first, first_at);
            }
            _ => {}
        }
        bench.app.settle().await;
        put(&bench, "task", whole);
        goes_on(&bench, &mut talk, how).await;
    }
}

/// The host's history is being read while the user pauses, says something and resumes.
#[tokio::test]
async fn a_reading_that_spans_a_pause_keeps_it_private() {
    for said_before_reading in [false, true] {
        let bench = Bench::new(settings(1), steady());
        let mut talk = Talk::new(&bench, "task");
        talk.turn("加断点续传", vec![said("先看代码。")]).await;
        let old = shown(&bench, "task");
        if said_before_reading {
            pause(&bench, true).await;
            bench.hook_only("task", talk.begin("暂停时说的话")).await;
            bench.app.settle().await;
        }
        let go = Arc::new(Notify::new());
        *lock(&bench.history.hold_next) = Some(go.clone());
        bench.app.kick("task");
        while lock(&bench.history.hold_next).is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        if !said_before_reading {
            bench.call("panel.pause", pausing(&bench, "task", true)).await.unwrap();
            bench.hook_only("task", talk.begin("暂停时说的话")).await;
        }
        bench.call("panel.pause", pausing(&bench, "task", false)).await.unwrap();
        // What the reading brings is what there was when it began.
        let whole = shown(&bench, "task");
        put(&bench, "task", old);
        go.notify_one();
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        put(&bench, "task", whole);
        bench.app.settle().await;
        talk.answers(vec![said("暂停时的回复")]).await;
        goes_on(&bench, &mut talk, "a reading under way").await;
    }
}

#[tokio::test]
async fn a_pause_in_a_conversation_that_could_not_be_read_stays_private() {
    let bench = Bench::new(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    bench.hook("task", started("/work/orders")).await;
    bench.history.fail("task", "no_codex");
    pause(&bench, true).await;
    for event in [talk.begin("暂停时说的话"), talk.end(vec![said("暂停时的回复")])] {
        bench.history.fail("task", "no_codex");
        bench.hook("task", event).await;
    }
    pause(&bench, false).await;
    goes_on(&bench, &mut talk, "never read before").await;
}

/// After the pause the user goes back to a message from before it. All that follows is new.
#[tokio::test]
async fn a_message_edited_after_a_pause_is_supervised_at_once() {
    for cleared in [false, true] {
        let bench = Bench::new(settings(1), steady());
        let mut talk = Talk::new(&bench, "task");
        for words in ["加断点续传", "继续", "再继续"] {
            talk.turn(words, vec![said("好。")]).await;
        }
        pause(&bench, true).await;
        talk.turn("暂停时说的话", vec![said("暂停时的回复")]).await;
        pause(&bench, false).await;
        if cleared {
            bench.panel("clear_data", "task", json!({"scope":"thread"})).await.unwrap();
        }
        talk.turns.truncate(1);
        for (at, id, words) in [(1, "edited", "换个做法"), (2, "after", "后来的话")] {
            talk.begin(words);
            talk.turns[at].id = id.into();
            talk.publish();
            bench.hook("task", HookEvent::UserPromptSubmit { turn_id: id.into(), prompt: words.into() }).await;
            talk.answers(vec![said("改好了。")]).await;
            assert_eq!(bench.checks("task")[at].1, s::CHECK_DONE, "{id}, cleared: {cleared}");
            assert_eq!(bench.snapshot("task")["send_from_turn"], 2);
        }
        assert_eq!(leaks(&bench, "暂停时"), [""; 0]);
    }
}

/// The ids the hooks tell are not the ones in the history: its own times have to do.
#[tokio::test(start_paused = true)]
async fn turns_the_hooks_do_not_know_are_told_apart_by_the_history() {
    let bench = Bench::new(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    for (n, words) in ["加断点续传", "暂停时说的话", "继续", "再继续"].into_iter().enumerate() {
        if n == 1 {
            pause(&bench, true).await;
        } else if n == 2 {
            pause(&bench, false).await;
        }
        talk.begin(words);
        talk.turns[n].started_at_ms = Some(now_ms());
        talk.publish();
        bench.hook("task", HookEvent::UserPromptSubmit { turn_id: format!("hook-{n}"), prompt: words.into() }).await;
        talk.end(vec![said("好。")]);
        bench.hook("task", HookEvent::Stop { turn_id: format!("hook-{n}"), last_assistant_message: None, stop_hook_active: false }).await;
    }
    let status: Vec<_> = bench.checks("task").into_iter().map(|check| check.1).collect();
    assert_eq!(status, [s::CHECK_DONE, s::CHECK_SKIPPED, s::CHECK_DONE, s::CHECK_DONE]);
    assert_eq!(leaks(&bench, "暂停时"), [""; 0]);
}

/// A fork has the turns of the conversation it came from, under an id of its own. The host can show
/// it before it shows its turns, and it can be a fork of a fork nothing is known about.
#[tokio::test]
async fn a_fork_keeps_a_pause_private() {
    for how in ["paused", "resumed", "cleared", "no turns at first", "through another fork"] {
        let bench = Bench::new(settings(1), steady());
        let talk = paused_talk(&bench).await;
        match how {
            "resumed" => pause(&bench, false).await,
            "cleared" => drop(bench.panel("clear_data", "task", json!({"scope":"all"})).await.unwrap()),
            _ => {}
        }
        let mut source = "task";
        if how == "through another fork" {
            let mut between = Talk::new(&bench, "between");
            between.forked_from = Some("task".into());
            between.turns = talk.turns.clone();
            between.publish();
            source = "between";
        }
        let mut fork = Talk::new(&bench, "fork");
        fork.forked_from = Some(source.into());
        if how == "no turns at first" {
            fork.publish();
            bench.hook("fork", started("/work/orders")).await;
        }
        fork.turns = talk.turns.clone();
        goes_on(&bench, &mut fork, how).await;
    }
}

/// Where nothing was private, a fork is looked at whole, on record or not.
#[tokio::test]
async fn a_fork_of_an_ordinary_conversation_is_supervised_whole() {
    for how in ["on record", "cleared", "age", "never seen"] {
        let bench = Bench::new(settings(1), steady());
        let mut talk = Talk::new(&bench, "task");
        if how == "never seen" {
            talk.begin("原来的话");
            talk.end(vec![said("好。")]);
        } else {
            talk.turn("原来的话", vec![said("好。")]).await;
        }
        match how {
            "cleared" => drop(bench.panel("clear_data", "task", json!({"scope":"all"})).await.unwrap()),
            "age" => crate::apply_retention(&bench.app, now_ms() + 31 * 86_400_000),
            _ => {}
        }
        let mut fork = Talk::new(&bench, "fork");
        fork.forked_from = Some("task".into());
        fork.turns = talk.turns.clone();
        goes_on(&bench, &mut fork, how).await;
        assert_eq!(bench.snapshot("fork")["send_from_turn"], 1, "{how}");
    }
}

/// The user has not said yet whether an older conversation is supervised, and then includes all of
/// them.
#[tokio::test]
async fn a_pause_in_an_undecided_conversation_stays_private() {
    let bench = Bench::new(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.created_at_ms = now_ms() - 3_600_000;
    talk.begin("很早以前的话");
    talk.turns[0].started_at_ms = Some(talk.created_at_ms);
    let end = talk.end(vec![said("好。")]);
    bench.hook("task", end).await;
    assert_eq!(bench.snapshot("task")["scope"], "undecided");
    pause(&bench, true).await;
    talk.turn("暂停时说的话", vec![said("暂停时的回复")]).await;
    pause(&bench, false).await;
    assert_eq!(bench.snapshot("task")["scope"], "undecided", "resuming does not answer the question");
    bench.panel("clear_data", "task", json!({"scope":"thread"})).await.unwrap();
    assert_eq!(bench.snapshot("task")["scope"], "undecided", "and neither does clearing");
    bench.update(json!({"consent":{"include_existing_threads":true}})).await;
    goes_on(&bench, &mut talk, "included").await;
}

/// What was said in an excluded directory stays unsent when the conversation leaves it, when its
/// records are cleared, and when nobody knew that it was in there.
#[tokio::test(start_paused = true)]
async fn an_excluded_directory_stays_private() {
    for how in ["left", "age", "freed", "freed, directory unknown"] {
        let bench = Bench::new(Settings { excluded_dirs: vec!["/work/private".into()], ..settings(1) }, steady());
        let mut talk = Talk::new(&bench, "task");
        talk.cwd = Some("/work/private".into());
        let unknown = how == "freed, directory unknown";
        if !unknown {
            bench.hook("task", started("/work/private")).await;
        }
        for event in [talk.begin("暂停时说的话"), talk.end(vec![said("暂停时的回复")])] {
            if unknown {
                bench.history.fail("task", "no_codex");
            }
            bench.hook("task", event).await;
        }
        assert_eq!(bench.sent(), 0);
        match how {
            "left" => {
                talk.cwd = Some("/work/orders".into());
                talk.publish();
                bench.hook("task", started("/work/orders")).await;
            }
            "age" => {
                crate::apply_retention(&bench.app, now_ms() + 31 * 86_400_000);
                bench.app.store.save_settings(&settings(1)).unwrap();
            }
            _ => drop(bench.update(json!({"excluded_dirs":[]})).await),
        }
        goes_on(&bench, &mut talk, how).await;
    }
}

/// Reviewers are not told either that something from the pause happened again.
#[tokio::test]
async fn hints_do_not_mention_turns_from_the_pause() {
    let bench = Bench::new(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("先看代码。")]).await;
    let words = "请把订单导入的断点续传测试全部跑一遍并修好";
    let failed = || vec![ran("cargo test import", 101, "resume_twice FAILED"), said("还是失败，我再看看。")];
    pause(&bench, true).await;
    talk.turn(words, failed()).await;
    pause(&bench, false).await;
    talk.turn(words, failed()).await;
    let shown = bench.shown(Kind::Quick).pop().unwrap();
    assert!(!shown.contains("第 2 轮") && !shown.contains("第 2、3 轮"), "{shown}");
}

/// The clicks and the background run side by side: there is no moment at which the pause, or the
/// exclusion, has ended and what was said in it counts as ordinary talk.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn ending_a_pause_or_an_exclusion_leaves_no_gap() {
    let (bench, _delay) = Bench::on_disk(settings(1), steady());
    for i in 0..80 {
        let id = format!("t{i}");
        let mut talk = Talk::new(&bench, &id);
        talk.turn("加断点续传", vec![said("先看代码。")]).await;
        let by_pause = i % 2 == 0;
        if by_pause {
            bench.panel("pause", &id, json!({"paused": true})).await.unwrap();
        } else {
            bench.update(json!({"excluded_dirs":["/work"]})).await;
        }
        talk.says("暂停时说的话").await;
        let end = talk.end(vec![said("暂停时的回复")]);
        let app = bench.app.clone();
        let (method, params) =
            if by_pause { ("panel.pause", pausing(&bench, &id, false)) } else { ("home.settings_update", json!({"args":{"patch":{"excluded_dirs":[]}}})) };
        let request = Request { v: collab_core::IPC_PROTOCOL_VERSION, id: 1, method: method.into(), params, client: "test".into() };
        let ended = tokio::spawn(async move { app.handle(request).await.unwrap() });
        for _ in 0..(i % 40) * 400 {
            std::hint::spin_loop();
        }
        bench.hook_only(&id, end).await;
        ended.await.unwrap();
        bench.app.settle().await;
        assert_eq!(leaks(&bench, "暂停时"), [""; 0], "round {i}");
    }
}

/// A conversation from an hour ago, before the user agreed.
fn older<'a>(bench: &'a Bench, id: &str) -> Talk<'a> {
    let mut talk = Talk::new(bench, id);
    talk.created_at_ms = now_ms() - 3_600_000;
    talk.begin("暂停时，很早以前的话");
    talk.turns[0].started_at_ms = Some(talk.created_at_ms / 1000 * 1000);
    talk.publish();
    talk
}

/// The host fires the same hook, with the same turn id, for a message that is added to a turn that
/// is still running. That is not when the turn began.
#[tokio::test(start_paused = true)]
async fn a_message_added_to_a_running_turn_does_not_make_it_new() {
    for how in ["resumed", "cleared", "all cleared", "hook too late", "supervised from here on", "never asked"] {
        let bench = Bench::new(settings(1), steady());
        let mut talk = Talk::new(&bench, "task");
        if how == "supervised from here on" || how == "never asked" {
            // Nobody heard how the turn began: the program was set up while it was running.
            talk = older(&bench, "task");
            if how == "supervised from here on" {
                bench.hook("task", started("/work/orders")).await;
                assert_eq!(bench.snapshot("task")["scope"], "undecided");
                bench.panel("supervise", "task", json!({})).await.unwrap();
            }
        } else {
            talk.turn("加断点续传", vec![said("先看代码。")]).await;
            pause(&bench, true).await;
            let begin = talk.begin("暂停时说的话");
            // It was sent a while before the click.
            talk.turns[1].started_at_ms = Some(now_ms() / 1000 * 1000 - 5_000);
            talk.publish();
            if how != "hook too late" {
                bench.hook("task", begin).await;
            }
            pause(&bench, false).await;
            match how {
                "cleared" => drop(bench.panel("clear_data", "task", json!({"scope":"thread"})).await.unwrap()),
                "all cleared" => drop(bench.panel("clear_data", "task", json!({"scope":"all"})).await.unwrap()),
                _ => {}
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(3));
        bench.hook("task", HookEvent::UserPromptSubmit { turn_id: talk.turn_id(), prompt: "再补一句".into() }).await;
        talk.answers(vec![said("暂停时的回复")]).await;
        assert_eq!(leaks(&bench, "暂停时"), [""; 0], "{how}");
        if how == "never asked" {
            assert_eq!(bench.snapshot("task")["scope"], "undecided");
        } else {
            goes_on(&bench, &mut talk, how).await;
        }
    }
}

/// The host tells the second a turn began in. The hook is what tells it from the click before it.
#[tokio::test]
async fn a_message_in_the_same_second_as_the_click_is_checked() {
    let bench = Bench::new(settings(1), steady());
    while now_ms() % 1000 > 300 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let mut talk = paused_talk(&bench).await;
    pause(&bench, false).await;
    goes_on(&bench, &mut talk, "same second").await;
}

/// Several turns are due and the first is being checked when the user says that nothing of what is
/// there now is to be sent. The others are not begun.
#[tokio::test]
async fn a_look_begins_no_further_turn_after_the_user_said_no() {
    for how in ["catching up taken back", "cleared"] {
        let (bench, delay) = Bench::on_disk(settings(1), steady());
        let mut talk = Talk::new(&bench, "task");
        talk.turn("加断点续传", vec![said("先看代码。")]).await;
        pause(&bench, true).await;
        for _ in 0..3 {
            talk.turn("暂停时说的话", vec![said("暂停时的回复")]).await;
        }
        *lock(&delay.hold) = Some(Kind::Quick);
        let args = json!({"token":bench.app.tokens.issue("task"),"paused":false,"backfill":true});
        bench.call("panel.pause", json!({"host_thread_id":"task","args":args})).await.unwrap();
        delay.wait().await;
        let sent = bench.sent();
        if how == "cleared" {
            let args = json!({"token":bench.app.tokens.issue("task"),"scope":"thread"});
            bench.call("panel.clear_data", json!({"host_thread_id":"task","args":args})).await.unwrap();
        } else {
            bench.call("panel.pause", pausing(&bench, "task", true)).await.unwrap();
            bench.call("panel.pause", pausing(&bench, "task", false)).await.unwrap();
        }
        delay.release.notify_one();
        bench.app.settle().await;
        assert_eq!(bench.sent(), sent, "{how}");
        talk.turn("后来的话", vec![said("普通的回复")]).await;
        assert_eq!(bench.checks("task").last().unwrap().1, s::CHECK_DONE, "{how}");
        assert!(lock(&bench.models.asked)[sent..].iter().all(|(_, _, ask)| !ask.text().contains("暂停时")), "{how}");
    }
}

/// The same with a request on top: the look that is under way does not answer it from turns it has
/// not begun, and not at all when it came after the click.
#[tokio::test]
async fn a_request_sends_nothing_the_user_has_just_kept_back() {
    for (method, args) in [("convene", json!({})), ("ask", json!({"question":"方案对吗？"})), ("convene", json!({"what":"recheck"}))] {
        for (turns, asked_first) in [(3, false), (3, true), (1, false)] {
            let (bench, delay) = Bench::on_disk(settings(1), steady());
            bench.models.replace(1, Kind::Answer, Ok(json!({"answer":"可以"})));
            let mut talk = Talk::new(&bench, "task");
            talk.turn("加断点续传", vec![said("先看代码。")]).await;
            pause(&bench, true).await;
            for _ in 0..turns {
                talk.turn("暂停时说的话", vec![said("暂停时的回复")]).await;
            }
            let click = async |method: &str, args: Value| {
                let args = and(args, json!({"token": bench.app.tokens.issue("task")}));
                bench.call(&format!("panel.{method}"), json!({"host_thread_id":"task","args":args})).await.unwrap();
            };
            *lock(&delay.hold) = Some(Kind::Quick);
            click("pause", json!({"paused":false,"backfill":true})).await;
            delay.wait().await;
            let sent = bench.sent();
            if asked_first {
                click(method, args.clone()).await;
            }
            click("pause", json!({"paused":true})).await;
            click("pause", json!({"paused":false})).await;
            std::thread::sleep(std::time::Duration::from_millis(2));
            if !asked_first {
                click(method, args.clone()).await;
            }
            delay.release.notify_one();
            bench.app.settle().await;
            let why = format!("{method} {args}, {turns} turns, asked first: {asked_first}");
            assert_eq!((bench.sent(), bench.app.store.next_job("task").unwrap()), (sent, None), "{why}");
            talk.turn("后来的话", vec![said("普通的回复")]).await;
            assert_eq!(bench.checks("task").last().unwrap().1, s::CHECK_DONE, "{why}");
            assert!(lock(&bench.models.asked)[sent..].iter().all(|(_, _, ask)| !ask.text().contains("暂停时")), "{why}");
        }
    }
}

/// The host begins the turn, and its hooks come a little later. What was kept back by the time of
/// the first of them is not this message.
#[tokio::test]
async fn the_first_message_of_a_fork_is_checked_when_its_hook_is_slow() {
    for told_first in [false, true] {
        let bench = Bench::new(settings(1), steady());
        let talk = paused_talk(&bench).await;
        pause(&bench, false).await;
        let mut fork = Talk::new(&bench, "fork");
        fork.forked_from = Some("task".into());
        fork.turns = talk.turns.clone();
        fork.publish();
        let second = later_second();
        let begin = fork.begin_at("分叉里的第一句", second);
        if told_first {
            bench.hook_at("fork", started("/work/orders"), second + 970).await;
        }
        bench.hook_at("fork", begin, second + 1050).await;
        let end = fork.end(vec![said("好。")]);
        bench.hook_at("fork", end, second + 1500).await;
        assert_eq!((bench.checks("fork").last().unwrap().1.as_str(), leaks(&bench, "暂停时")), (s::CHECK_DONE, vec![]), "{told_first}");
    }
}

/// All that was heard of the fork is that it was opened. That is enough to keep it apart from a new
/// conversation when everything is cleared, also when nothing else is known about its source later.
#[tokio::test]
async fn a_fork_that_was_only_opened_keeps_a_pause_private() {
    let bench = Bench::new(settings(1), steady());
    let talk = paused_talk(&bench).await;
    let mut fork = Talk::new(&bench, "fork");
    fork.forked_from = Some("task".into());
    fork.turns = talk.turns.clone();
    fork.publish();
    bench.hook("fork", started("/work/orders")).await;
    let limited = |id: &str| bench.app.store.private_until(id, &settings(1)).unwrap().is_some_and(|until| until > 0);
    assert!(limited("fork"));
    bench.panel("clear_data", "task", json!({"scope":"all"})).await.unwrap();
    assert!(limited("fork"));
    fork.forked_from = None;
    goes_on(&bench, &mut fork, "cleared").await;
}

/// The user resumes before the hook of a message from the pause has come in.
#[tokio::test]
async fn a_slow_hook_does_not_move_a_turn_out_of_the_pause() {
    let bench = Bench::new(settings(1), steady());
    let mut talk = paused_talk(&bench).await;
    let begin = talk.begin_at("暂停时又说的话", now_ms() / 1000 * 1000 - 3000);
    pause(&bench, false).await;
    std::thread::sleep(std::time::Duration::from_millis(2));
    bench.hook("task", begin).await;
    talk.answers(vec![said("暂停时的回复")]).await;
    assert_eq!(leaks(&bench, "暂停时"), [""; 0]);
    goes_on(&bench, &mut talk, "a slow hook").await;
}

/// "Supervise from here on" is taken up at once, also when the history cannot be read just then.
#[tokio::test]
async fn the_panel_does_not_ask_twice_about_an_older_conversation() {
    let bench = Bench::new(settings(1), steady());
    let mut talk = older(&bench, "task");
    let end = talk.end(vec![said("好。")]);
    bench.hook("task", end).await;
    assert_eq!(bench.snapshot("task")["scope"], "undecided");
    bench.history.fail("task", "no_codex");
    bench.panel("supervise", "task", json!({})).await.unwrap();
    assert_eq!(bench.snapshot("task")["scope"], "unreadable");
    goes_on(&bench, &mut talk, "once it can be read").await;
}

/// A fork is younger than what is in it. Whether the older part may be sent is for the user to say.
#[tokio::test]
async fn a_fork_of_an_older_conversation_is_asked_about() {
    for times in [true, false] {
        for readable in [true, false] {
            let bench = Bench::new(settings(1), steady());
            let mut source = older(&bench, "source");
            source.end(vec![said("好。")]);
            if !times {
                source.turns[0].started_at_ms = None;
            }
            let mut fork = Talk::new(&bench, "fork");
            fork.forked_from = Some("source".into());
            fork.turns = source.turns.clone();
            if !readable {
                bench.history.fail("source", "thread_not_found");
            }
            fork.turn("后来的话", vec![said("好。")]).await;
            assert_eq!((bench.snapshot("fork")["scope"].clone(), bench.sent()), (json!("undecided"), 0), "times: {times}, readable: {readable}");
        }
    }
}

/// Nothing is on record about where the fork came from, and the host does not tell either. Only
/// when something is private somewhere can it be from there.
#[tokio::test]
async fn a_fork_whose_source_cannot_be_read() {
    for (how, from) in [("nothing is private", 1), ("something is", 2), ("something was cleared", 2), ("on record", 1), ("too many forks", 2)] {
        let bench = Bench::new(settings(1), steady());
        let mut talk = Talk::new(&bench, "source");
        if how == "on record" {
            talk.turn("原来的话", vec![said("好。")]).await;
        } else {
            talk.begin("原来的话");
            talk.end(vec![said("好。")]);
        }
        if how.starts_with("something") {
            let mut other = Talk::new(&bench, "other");
            other.turn("别的话", vec![said("好。")]).await;
            bench.panel("pause", "other", json!({"paused":true})).await.unwrap();
            if how == "something was cleared" {
                bench.panel("clear_data", "other", json!({"scope":"all"})).await.unwrap();
            }
        }
        let mut source = "source".to_string();
        if how == "too many forks" {
            for n in 0..9 {
                let mut between = Talk::new(&bench, &format!("between-{n}"));
                between.forked_from = Some(std::mem::replace(&mut source, between.id.clone()));
                between.publish();
            }
        } else {
            bench.history.fail("source", "timeout");
        }
        let mut fork = Talk::new(&bench, "fork");
        fork.forked_from = Some(source);
        fork.turns = talk.turns.clone();
        fork.turn("后来的话", vec![said("好。")]).await;
        assert_eq!(bench.snapshot("fork")["send_from_turn"], from, "{how}");
        assert_eq!(bench.checks("fork")[1].1, s::CHECK_DONE, "{how}");
    }
}

/// The clock was eight hours ahead during the pause, and is right again when the conversation is
/// forked.
#[tokio::test]
async fn a_fork_keeps_a_pause_private_after_the_clock_was_set_back() {
    let bench = Bench::new(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    let ahead = now_ms() + 8 * 3_600_000;
    let hook = async |event: HookEvent, at: i64| {
        let envelope = HookEnvelope { thread_id: "task".into(), session_id: None, received_at_ms: at, delivery: Delivery::McpTool, agent_id: None, event };
        intake::hook(&bench.app, &json!({"envelope":envelope,"host":{}})).await.unwrap();
        bench.app.settle().await;
    };
    hook(started("/work/orders"), ahead - 10_000).await;
    pause(&bench, true).await;
    let begin = talk.begin("暂停时说的话");
    talk.turns[0].started_at_ms = Some(ahead / 1000 * 1000);
    talk.publish();
    hook(begin, ahead).await;
    let end = talk.end(vec![said("暂停时的回复")]);
    hook(end, ahead + 1000).await;
    pause(&bench, false).await;
    let mut fork = Talk::new(&bench, "fork");
    fork.forked_from = Some("task".into());
    fork.turns = talk.turns.clone();
    fork.turn("后来的话", vec![said("普通的回复")]).await;
    assert_eq!(leaks(&bench, "暂停时"), [""; 0]);
}

/// Clearing the records is no answer to whether an older conversation is to be supervised. Once
/// the user has said so, it is not asked again either.
#[tokio::test]
async fn clearing_does_not_change_whether_an_older_conversation_is_supervised() {
    for how in ["all", "age"] {
        for before in ["", "paused once", "cleared", "supervised", "all included for a while"] {
            let why = format!("{how}, {before}");
            let bench = Bench::new(settings(1), steady());
            let mut talk = older(&bench, "task");
            let end = talk.end(vec![said("好。")]);
            bench.hook("task", end).await;
            assert_eq!(bench.snapshot("task")["scope"], "undecided");
            match before {
                "paused once" => {
                    pause(&bench, true).await;
                    pause(&bench, false).await;
                }
                "cleared" => drop(bench.panel("clear_data", "task", json!({"scope":"thread"})).await.unwrap()),
                "supervised" => drop(bench.panel("supervise", "task", json!({})).await.unwrap()),
                "all included for a while" => {
                    pause(&bench, true).await;
                    pause(&bench, false).await;
                    bench.update(json!({"consent":{"include_existing_threads":true}})).await;
                    bench.app.kick("task");
                    bench.app.settle().await;
                    bench.update(json!({"consent":{"include_existing_threads":false}})).await;
                }
                _ => {}
            }
            match how {
                "age" => crate::apply_retention(&bench.app, now_ms() + 31 * 86_400_000),
                _ => drop(bench.panel("clear_data", "task", json!({"scope":"all"})).await.unwrap()),
            }
            if before == "supervised" || before.starts_with("all") {
                goes_on(&bench, &mut talk, &why).await;
            } else {
                talk.turn("后来的话", vec![said("好。")]).await;
                assert_eq!((bench.snapshot("task")["scope"].clone(), bench.sent()), (json!("undecided"), 0), "{why}");
            }
        }
    }
}

/// "Supervise from here on" is clicked while the conversation is being looked at.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn supervising_from_here_on_is_not_lost_to_a_look() {
    let (bench, _delay) = Bench::on_disk(settings(1), steady());
    for i in 0..60 {
        let id = format!("t{i}");
        let mut talk = older(&bench, &id);
        for n in 1..60 {
            talk.turns.push(Turn { id: format!("turn-{}", n + 1), status: TurnStatus::Completed, ..talk.turns[0].clone() });
        }
        talk.publish();
        bench.hook(&id, started("/work/orders")).await;
        assert_eq!(bench.snapshot(&id)["scope"], "undecided");
        bench.app.kick(&id);
        for _ in 0..(i % 20) * 4000 {
            std::hint::spin_loop();
        }
        let args = json!({"token":bench.app.tokens.issue(&id)});
        bench.call("panel.supervise", json!({"host_thread_id":id,"args":args})).await.unwrap();
        bench.app.settle().await;
        assert_eq!(bench.snapshot(&id)["scope"], "ready", "round {i}");
    }
}

/// The records go, the pause stays, and the panel says so and can end it.
#[tokio::test]
async fn the_panel_shows_a_pause_after_everything_was_cleared() {
    let bench = Bench::new(settings(1), steady());
    let mut talk = paused_talk(&bench).await;
    bench.panel("clear_data", "task", json!({"scope":"all"})).await.unwrap();
    let snap = bench.snapshot("task");
    assert_eq!((snap["known"].clone(), snap["paused"].clone(), snap["scope"].clone()), (json!(false), json!(true), json!("paused")));
    assert_eq!(snap["scope_note"], "监督已暂停。暂停期间的消息不会发送给监督方，恢复后也不会自动补发。");
    pause(&bench, false).await;
    let snap = bench.snapshot("task");
    assert_eq!((snap["paused"].clone(), snap["scope"].clone()), (json!(false), json!("ready")));
    goes_on(&bench, &mut talk, "cleared and resumed").await;
    assert_eq!(bench.panel("pause", "unheard-of", json!({"paused":true})).await.unwrap_err().code, "no_content");
}

/// An answer to a question of the user gets the same hints as a check.
#[tokio::test]
async fn hints_for_an_answer_do_not_mention_turns_from_the_pause() {
    let bench = Bench::new(settings(1), steady());
    bench.models.replace(1, Kind::Answer, Ok(json!({"answer":"可以"})));
    let mut talk = Talk::new(&bench, "task");
    let words = "请把订单导入的断点续传测试全部跑一遍并修好";
    let failed = || vec![ran("cargo test import", 101, "resume_twice FAILED"), said("还是失败，我再看看。")];
    talk.turn("加断点续传", vec![said("好。")]).await;
    pause(&bench, true).await;
    talk.turn(words, failed()).await;
    pause(&bench, false).await;
    talk.turn(words, failed()).await;
    bench.panel("ask", "task", json!({"question":"对吗？"})).await.unwrap();
    let shown = bench.shown(Kind::Answer).pop().unwrap();
    assert!(!shown.contains("第 2 轮") && !shown.contains("第 2、3 轮"), "{shown}");
}
