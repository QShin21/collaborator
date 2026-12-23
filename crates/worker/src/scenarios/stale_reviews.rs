use super::*;
use collab_storage::{NewAdvice, NewDecision};

fn reviewed() -> Scripted {
    let models = steady();
    models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "在记录进度")));
    models.replace(1, Kind::Review, Ok(and(strict_review(), json!({"verdict":"off_goal", "summary":"只记录了耗时，没有保存断点"}))));
    models
}

// The host allocates a new id even though the user sees the same turn number.
fn rewrite(talk: &mut Talk<'_>, number: usize) -> HookEvent {
    talk.turns.truncate(number - 1);
    let prompt = "改成每批提交后保存断点";
    talk.begin(prompt);
    let turn = talk.turns.last_mut().unwrap();
    turn.id = format!("replacement-{number}-{}", item_id());
    turn.started_at_ms = None;
    talk.publish();
    HookEvent::UserPromptSubmit { turn_id: talk.turn_id(), prompt: prompt.into() }
}

#[tokio::test]
async fn a_new_goal_still_overrules_the_review_after_the_next_turn_is_checked() {
    let bench = Bench::new(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("给订单导入加断点续传", vec![said("加了批次计时。")]).await;
    let snap = bench.snapshot("task");
    assert_eq!(snap["top"]["verdict"], "off_goal");
    assert_eq!(snap["trail"][0]["verdict"], snap["top"]["verdict"]);
    assert_eq!(snap["trail"][0]["reviewed"], true);

    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "符合新的计时目标")));
    bench.panel("edit_goal", "task", json!({"goal":"记录每批导入耗时"})).await.unwrap();
    let first = json!({"turn":1,"verdict":"on_track","reason":"符合新的计时目标","reviewed":false});
    let snap = bench.snapshot("task");
    assert_eq!(snap["top"]["verdict"], "on_track");
    assert_eq!(snap["top"]["from_review"], Value::Null);
    assert_eq!(snap["direction"]["review"], Value::Null);
    assert_eq!(snap["trail"][0], first);

    talk.turn("测一下", vec![said("每批耗时 20 毫秒。")]).await;
    let snap = bench.snapshot("task");
    assert_eq!(snap["top"]["turn"], 2);
    assert_eq!(snap["top"]["verdict"], snap["trail"][1]["verdict"]);
    assert_eq!(snap["trail"][0], first);
}

#[tokio::test]
async fn a_rewritten_message_starts_without_a_verdict_and_then_keeps_its_own_check() {
    let bench = Bench::new(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    let begin = rewrite(&mut talk, 1);
    bench.hook("task", begin).await;
    let snap = bench.snapshot("task");
    assert_eq!(snap["top"]["verdict"], Value::Null);
    assert_eq!(snap["trail"], json!([]));
    assert_eq!(snap["advice"]["items"], json!([]));
    assert_eq!(snap["advice"]["rework"], json!([]));
    assert_eq!(snap["decisions"], json!([]));

    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "断点已保存")));
    talk.answers(vec![said("保存了批次号。")]).await;
    let snap = bench.snapshot("task");
    assert_eq!(snap["top"]["verdict"], "on_track");
    assert_eq!(snap["top"]["reason"], "断点已保存");
    assert_eq!(snap["top"]["from_review"], Value::Null);
    assert_eq!(snap["trail"], json!([{"turn":1,"verdict":"on_track","reason":"断点已保存","reviewed":false}]));
    assert_eq!(snap["direction"]["review"], Value::Null);
    assert!(talk.says("继续").await["output"].get("additional_context").is_none());
}

#[tokio::test]
async fn discarded_reviews_cannot_be_merged_again_on_a_rewritten_turn() {
    let models = Scripted::new()
        .answer(1, Kind::Intake, follow_up())
        .answer(1, Kind::Quick, quick("claims_done", "on_track", "在做导入"))
        .answer(2, Kind::Quick, quick("claims_done", "on_track", "在做导入"))
        .answer(1, Kind::Review, strict_review())
        .answer(2, Kind::Review, mild_review())
        .fail(1, Kind::Synthesis, "timeout")
        .fail(2, Kind::Synthesis, "timeout");
    let bench = Bench::new(settings(2), models);
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("改了三个索引。")]).await;
    let old = &bench.snapshot("task")["reviews"]["items"][0];
    assert_eq!(old["status"], "synthesis_failed");
    bench.hook("task", rewrite(&mut talk, 1)).await;
    let refused = bench.panel("convene", "task", json!({"what":"resynthesize","round_id":old["id"]})).await.unwrap_err();
    assert_eq!((refused.code.as_str(), refused.message.as_str()), ("not_found", "原消息已变更，这次评审不再算数。"));
    assert_eq!(bench.snapshot("task")["reviews"]["items"][0]["superseded"], true);
}

#[tokio::test]
async fn the_relay_does_not_attach_old_advice_to_the_message_that_replaces_the_reviewed_turn() {
    let bench = Bench::new(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    assert!(!bench.app.store.live_advice("task").unwrap().is_empty());
    let sent = bench.hook("task", rewrite(&mut talk, 1)).await;
    assert!(sent["output"].get("additional_context").is_none(), "{sent}");
    assert!(sent["output"].get("system_message").is_none(), "{sent}");
    assert_eq!(bench.app.store.round_count("task", &[s::ROUND_KIND_RELAY]).unwrap(), 0);
}

#[tokio::test]
async fn a_rollback_without_a_replacement_retires_the_review_before_the_number_is_reused() {
    let bench = Bench::new(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    talk.turns.clear();
    talk.publish();
    crate::sync::prepare(&bench.app, "task", true).await;
    let snap = bench.snapshot("task");
    assert_eq!(snap["top"]["verdict"], Value::Null);
    assert_eq!(snap["trail"], json!([]));
    assert!(bench.app.store.live_advice("task").unwrap().is_empty());
    assert_eq!(snap["decisions"], json!([]));

    bench.models.replace(1, Kind::Review, Ok(json!({"verdict":"on_track","summary":"断点和订单同时提交"})));
    bench.hook("task", rewrite(&mut talk, 1)).await;
    talk.answers(vec![said("已用事务保存。")]).await;
    let snap = bench.snapshot("task");
    assert_eq!(bench.count(Kind::Review), 2);
    assert_eq!(snap["top"]["reason"], "断点和订单同时提交");
    assert_eq!(snap["trail"][0]["reviewed"], true);
    assert_eq!(snap["trail"][0]["verdict"], snap["top"]["verdict"]);
}

#[tokio::test]
async fn rolling_back_three_turns_retires_only_their_results_and_preserves_the_users_choice() {
    let bench = Bench::new(Settings { auto_relay: false, ..settings(1) }, reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    let store = &bench.app.store;
    let first = bench.snapshot("task")["trail"][0].clone();
    let saved = store.live_decisions("task").unwrap()[0].id;
    for number in 2..=4 {
        let mut review = strict_review();
        review["decisions"][0]["question"] = json!(["游标保存在哪里？", "导入失败时是否重试？", "重复订单怎么处理？"][number - 2]);
        bench.models.replace(1, Kind::Review, Ok(review));
        talk.turn("继续", vec![said("处理了下一批。")]).await;
    }
    let questions = store.live_decisions("task").unwrap();
    assert_eq!(questions.len(), 4);
    let choice = questions[2].id;
    bench.panel("decide", "task", json!({"id":choice,"choice":1,"how":"record"})).await.unwrap();
    let decided = store.decision(choice).unwrap().unwrap();
    let begin = rewrite(&mut talk, 2);
    bench.hook("task", begin).await;
    assert_eq!(store.live_decisions("task").unwrap().iter().map(|d| d.id).collect::<Vec<_>>(), [saved, choice]);
    assert_eq!(store.decision(choice).unwrap().unwrap(), decided);
    assert!(store.live_advice("task").unwrap().iter().all(|a| a.turn_number < 2));
    assert_eq!(bench.snapshot("task")["trail"], json!([first]));

    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "按批保存")));
    for number in 2..=4 {
        if number > 2 {
            talk.says("继续").await;
        }
        talk.answers(vec![said("保存了新断点。")]).await;
        let snap = bench.snapshot("task");
        assert_eq!(snap["top"]["turn"], number);
        assert_eq!(snap["trail"][number - 1]["reviewed"], false);
        assert_eq!(snap["trail"][number - 1]["verdict"], snap["top"]["verdict"]);
    }
}

#[tokio::test]
async fn repeated_history_reads_and_a_restart_preserve_the_latest_review_of_the_same_message() {
    let (bench, delay) = Bench::on_disk(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    bench.models.replace(1, Kind::Review, Ok(json!({"verdict":"looping","summary":"仍在重复计时"})));
    bench.panel("convene", "task", json!({})).await.unwrap();
    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "重新检查")));
    bench.panel("convene", "task", json!({"what":"recheck"})).await.unwrap();
    let snap = bench.snapshot("task");
    assert_eq!(snap["top"]["verdict"], "looping");
    assert_eq!(snap["trail"][0]["reason"], "仍在重复计时");
    let advice = bench.app.store.live_advice("task").unwrap();
    // A truncated read while the host catches up cannot prove a rollback.
    bench.app.store.add_event("task", "SessionStart", None, now_ms(), "mcp_tool", &json!({})).unwrap();
    bench.history.set("task", ThreadSnapshot::default());
    assert!(matches!(crate::sync::prepare(&bench.app, "task", false).await, crate::sync::Prepared::Retry));
    talk.turns[0].started_at_ms = Some(now_ms() + 500);
    talk.publish();
    for _ in 0..3 {
        bench.app.kick("task");
        bench.app.settle().await;
        assert_eq!(bench.snapshot("task")["version"], snap["version"]);
    }
    let bench = bench.restart(delay).await;
    assert_eq!(bench.app.store.live_advice("task").unwrap(), advice);
    assert_eq!(bench.snapshot("task")["trail"], snap["trail"]);
    assert_eq!(bench.snapshot("task")["top"]["verdict"], "looping");
}

#[tokio::test]
async fn rewriting_an_earlier_turn_also_stops_a_later_review_in_flight() {
    let (bench, delay) = Bench::on_disk(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("先看导入代码。")]).await;
    talk.says("继续").await;
    bench.models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "完成")));
    bench.models.replace(1, Kind::Review, Ok(strict_review()));
    *lock(&delay.hold) = Some(Kind::Review);
    bench.hook_only("task", talk.end(vec![said("改了三个索引。")])).await;
    delay.wait().await;
    bench.hook_only("task", rewrite(&mut talk, 1)).await;
    delay.release.notify_one();
    bench.app.settle().await;
    assert!(bench.app.store.advice(1).unwrap().is_none());
    assert_eq!(bench.snapshot("task")["trail"], json!([]));
}

#[tokio::test]
async fn a_review_that_finishes_during_a_rewrite_cannot_publish_on_the_replacement() {
    let (bench, delay) = Bench::on_disk(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Review);
    bench.hook_only("task", talk.end(vec![said("加了计时。")])).await;
    delay.wait().await;
    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "新消息通过检查")));
    bench.hook_only("task", rewrite(&mut talk, 1)).await;
    bench.hook_only("task", talk.end(vec![said("已按批保存。")])).await;
    delay.release.notify_one();
    bench.app.settle().await;
    let snap = bench.snapshot("task");
    assert_eq!(snap["top"]["reason"], "新消息通过检查");
    assert_eq!(snap["trail"], json!([{"turn":1,"verdict":"on_track","reason":"新消息通过检查","reviewed":false}]));
    assert_eq!(snap["decisions"], json!([]));
    assert!(bench.app.store.advice(1).unwrap().is_none(), "even briefly publishing would let a hook relay the result");
}

#[tokio::test]
async fn the_gate_cannot_block_on_the_check_of_an_earlier_edit() {
    let models = steady();
    models.replace(1, Kind::Quick, Ok(and(quick("continue", "on_track", "还要验证"), json!({"blocking":["测试仍然失败"]}))));
    let bench = Bench::new(Settings { auto_gate: true, ..settings(1) }, models);
    let mut talk = Talk::new(&bench, "task");
    talk.turn("验证导入", vec![said("完成。")]).await;
    bench.app.store.upsert_turn("task", "replacement", 1, TurnStatus::InProgress, None, None).unwrap();
    let result = bench.call("gate_wait", json!({"thread_id":"task","turn_id":"turn-1","wait_ms":5})).await.unwrap();
    assert!(result.get("block_reason").is_none(), "{result}");
}

fn drifting_without_reviews() -> Scripted {
    let models = steady();
    models.replace(1, Kind::Quick, Ok(quick("continue", "maybe_off", "在做没人要求的计时")));
    models.replace(1, Kind::Review, Err(Failure::new("timeout", "x")));
    models
}

#[tokio::test]
async fn the_old_warning_is_not_shown_at_the_end_of_the_new_message() {
    let bench = Bench::new(settings(1), drifting_without_reviews());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    bench.hook("task", rewrite(&mut talk, 1)).await;
    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "断点已保存")));
    let stop = talk.answers(vec![said("保存了批次号。")]).await;
    assert!(!stop.to_string().contains("偏离"), "{stop}");
}

#[tokio::test]
async fn a_warning_about_the_new_message_is_relayed_even_if_the_old_one_was() {
    let bench = Bench::new(settings(1), drifting_without_reviews());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    talk.turn("继续", vec![said("又加了计时。")]).await;
    let told = talk.says("再继续").await;
    assert!(told["output"]["additional_context"].is_string(), "{told}");
    bench.hook("task", rewrite(&mut talk, 2)).await;
    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "maybe_off", "断点存错了地方")));
    talk.answers(vec![said("断点写进了日志。")]).await;
    let told = talk.says("接着做").await;
    assert!(told["output"]["additional_context"].as_str().is_some_and(|t| t.contains("断点存错了地方")), "{told}");
}

#[tokio::test]
async fn the_first_failed_check_of_a_new_goal_leaves_the_previous_review_marked_stale() {
    let bench = Bench::new(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    bench.models.replace(1, Kind::Quick, Err(Failure::new("timeout", "x")));
    bench.panel("edit_goal", "task", json!({"goal":"记录每批导入耗时"})).await.unwrap();
    let snap = bench.snapshot("task");
    assert_eq!(snap["top"]["verdict"], "off_goal");
    assert_eq!(snap["trail"][0]["verdict"], "off_goal");
    assert_eq!(snap["top"]["stale"], true);
}

#[tokio::test]
async fn plans_for_the_discarded_message_are_not_shown_or_compared() {
    let models = Scripted::new()
        .answer(1, Kind::Intake, and(new_task(), json!({ "worth_planning": true })))
        .answer(1, Kind::Quick, quick("continue", "on_track", "在做导入"))
        .answer(1, Kind::Proposal, json!({ "approach": "旧消息的方案", "summary": "旧消息的方案", "key_decisions": [], "steps": ["a"], "risks": [] }));
    let bench = Bench::new(settings(1), models);
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("先看代码。")]).await;
    assert_ne!(bench.snapshot("task")["plans"]["state"], "none");
    bench.models.replace(1, Kind::Intake, Ok(follow_up()));
    bench.hook("task", rewrite(&mut talk, 1)).await;
    assert_eq!(bench.snapshot("task")["plans"]["state"], "none");
    bench.models.replace(1, Kind::Quick, Ok(quick("plan_proposed", "on_track", "按批保存")));
    talk.answers(vec![said("计划在写入订单时一并保存批次号。")]).await;
    assert_eq!(bench.count(Kind::Compare), 0);
}

#[tokio::test]
async fn the_old_question_is_not_announced_at_the_end_of_the_new_message() {
    let bench = Bench::new(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    bench.hook("task", rewrite(&mut talk, 1)).await;
    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "断点已保存")));
    let stop = talk.answers(vec![said("保存了批次号。")]).await;
    assert_eq!(bench.snapshot("task")["decisions"], json!([]));
    assert!(!stop.to_string().contains("需要你决定"), "{stop}");
}

#[tokio::test]
async fn periodic_reviews_are_counted_from_the_turns_that_are_left_after_a_rewrite() {
    let bench = Bench::new(Settings { periodic_review_turns: 3, auto_relay: false, ..settings(1) }, steady());
    let mut talk = Talk::new(&bench, "task");
    for _ in 1..=6 {
        talk.turn("继续", vec![said("处理了下一批。")]).await;
    }
    assert_eq!(bench.count(Kind::Review), 2, "after the third and the sixth turn");
    bench.hook("task", rewrite(&mut talk, 2)).await;
    talk.answers(vec![said("保存了断点。")]).await;
    talk.turn("继续", vec![said("处理了下一批。")]).await;
    assert_eq!(bench.count(Kind::Review), 3, "the third turn is due again");
}

#[tokio::test]
async fn a_check_of_the_discarded_message_does_not_change_the_task() {
    let (bench, delay) = Bench::on_disk(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    let done = json!({ "state": { "acceptance": [{ "id": "A2", "status": "met", "evidence": "旧消息说测试通过了" }] } });
    bench.models.replace(1, Kind::Quick, Ok(and(quick("continue", "on_track", "旧消息的检查"), done)));
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("测试通过了。")])).await;
    delay.wait().await;
    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "新消息的检查")));
    bench.hook_only("task", rewrite(&mut talk, 1)).await;
    delay.release.notify_one();
    bench.app.settle().await;
    let snap = bench.snapshot("task");
    assert_eq!(snap["goal"]["acceptance"][0]["status"], "unmet");
}

#[tokio::test]
async fn a_later_recheck_cannot_revive_a_review_that_a_new_goal_has_already_replaced() {
    let (bench, delay) = Bench::on_disk(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("给订单导入加断点续传", vec![said("加了批次计时。")]).await;
    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "符合新的计时目标")));
    bench.panel("edit_goal", "task", json!({"goal":"记录每批导入耗时"})).await.unwrap();
    let version = bench.app.store.thread("task").unwrap().unwrap().state.goal_version();
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.models.replace(1, Kind::Quick, Err(Failure::new("network", "offline")));
    let args = json!({"token":bench.app.tokens.issue("task"), "what":"recheck"});
    bench.call("panel.convene", json!({"host_thread_id":"task","args":args})).await.unwrap();
    delay.wait().await;
    let during = bench.snapshot("task");
    delay.release.notify_one();
    bench.app.settle().await;
    for snap in [during, bench.snapshot("task")] {
        assert_ne!(snap["top"]["verdict"], "off_goal");
        assert_ne!(snap["trail"][0]["verdict"], "off_goal");
    }
    bench.panel("edit_goal", "task", json!({"goal":"记录每批导入耗时，写进日志"})).await.unwrap();
    assert_eq!(bench.app.store.turn_by_number("task", 1).unwrap().unwrap().goal_version, version);
    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "符合新的计时目标")));
    talk.turn("继续", vec![said("写进日志了。")]).await;
    talk.turn("再继续", vec![said("好了。")]).await;
    let snap = bench.snapshot("task");
    assert_eq!(snap["trail"][0]["turn"], 1);
    assert_eq!(snap["trail"][0]["reviewed"], false);
    assert_ne!(snap["trail"][0]["verdict"], "off_goal");
    assert_eq!(bench.count(Kind::Review), 1);
}

fn relayed(answer: &Value) -> &str {
    answer["output"]["additional_context"].as_str().unwrap_or_default()
}

fn last_relay_turn(bench: &Bench) -> u32 {
    let store = &bench.app.store;
    let id = store.thread("task").unwrap().unwrap().extra.last_relay_round.unwrap();
    store.round(id).unwrap().unwrap().turn_number
}

fn calm(bench: &Bench) {
    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "按批保存")));
}

#[tokio::test]
async fn a_submit_after_session_start_uses_the_turn_already_recorded_without_another_history_read() {
    let (bench, delay) = Bench::on_disk(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    calm(&bench);
    *lock(&delay.hold) = Some(Kind::Quick);
    let submit = talk.begin("继续");
    let start = HookEvent::SessionStart { source: "resume".into(), cwd: talk.cwd.clone(), model: None, transcript_path: None };
    bench.hook_only("task", start).await;
    delay.wait().await;
    let reads = bench.history.reads.load(Ordering::Relaxed);
    let sent = bench.hook_only("task", submit).await;
    assert_eq!(bench.history.reads.load(Ordering::Relaxed), reads);
    assert!(relayed(&sent).contains("只记录了耗时"), "{sent}");
    assert_eq!(last_relay_turn(&bench), 2);
    delay.release.notify_one();
    bench.app.settle().await;
}

async fn finish_review_during_second_turn(talk: &mut Talk<'_>, delay: &Delayed) {
    let bench = talk.bench;
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Review);
    bench.hook_only("task", talk.end(vec![said("加了计时。")])).await;
    delay.wait().await;
    bench.hook_only("task", talk.begin("继续")).await;
    delay.release.notify_one();
    bench.app.settle().await;
    assert_eq!(bench.snapshot("task")["top"]["verdict"], "off_goal");
    calm(bench);
}

#[tokio::test]
async fn a_follow_up_in_a_running_turn_gets_the_review_on_that_same_turn_number() {
    let (bench, delay) = Bench::on_disk(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    finish_review_during_second_turn(&mut talk, &delay).await;
    let sent = bench.hook("task", HookEvent::UserPromptSubmit { turn_id: talk.turn_id(), prompt: "补充一句".into() }).await;
    assert!(relayed(&sent).contains("只记录了耗时"), "{sent}");
    assert_eq!(last_relay_turn(&bench), 2);
    talk.answers(vec![said("好的。")]).await;
    assert!(relayed(&talk.says("继续").await).is_empty());
}

#[tokio::test]
async fn a_replacement_still_gets_the_pending_review_of_the_turn_before_it() {
    let (bench, delay) = Bench::on_disk(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    finish_review_during_second_turn(&mut talk, &delay).await;
    let sent = bench.hook("task", rewrite(&mut talk, 2)).await;
    assert!(relayed(&sent).contains("只记录了耗时"), "{sent}");
    assert_eq!(last_relay_turn(&bench), 2);
}

#[tokio::test]
async fn an_unavailable_or_lagging_history_neither_drops_turns_nor_withholds_feedback() {
    use std::time::Duration;
    for failure in ["unreadable", "timeout", "missing"] {
        let bench = Bench::new(settings(1), reviewed());
        let mut talk = Talk::new(&bench, "task");
        talk.turn("加断点续传", vec![said("加了计时。")]).await;
        let before = bench.app.store.turns("task").unwrap();
        let submit = talk.begin("继续");
        match failure {
            "unreadable" => bench.history.fail("task", "disconnected"),
            "timeout" => *lock(&bench.history.hold_next) = Some(Arc::new(Notify::new())),
            _ => bench.history.set("task", ThreadSnapshot::default()),
        }
        let sent = tokio::time::timeout(Duration::from_secs(2), bench.hook_only("task", submit)).await.unwrap();
        assert_eq!(bench.app.store.turns("task").unwrap(), before);
        assert!(relayed(&sent).contains("只记录了耗时"), "{failure}: {sent}");
        assert!(sent["output"]["system_message"].is_string());
        talk.publish();
        bench.app.settle().await;
    }
}

#[tokio::test]
async fn a_submit_uses_the_latest_settings_and_advice_after_waiting_for_history() {
    let bench = Bench::new(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    let release = Arc::new(Notify::new());
    *lock(&bench.history.hold_next) = Some(release.clone());
    let submit = talk.begin("继续");
    let (sent, ()) = tokio::join!(bench.hook_only("task", submit), async {
        let store = &bench.app.store;
        let next = store.live_advice("task").unwrap().into_iter().find(|a| a.kind == s::ADVICE_NEXT_STEP).unwrap();
        store.set_advice_state(next.id, s::ADVICE_SENT, now_ms()).unwrap();
        let mut settings = store.settings().unwrap();
        settings.notify_every_relay = !settings.notify_every_relay;
        store.save_settings(&settings).unwrap();
        release.notify_one();
    });
    assert!(relayed(&sent).contains("只记录了耗时"));
    assert!(!relayed(&sent).contains("先补上中断后重跑的测试"));
    bench.app.settle().await;
}

#[tokio::test]
async fn a_relay_uses_the_turn_the_lane_recorded_while_the_submit_was_waiting() {
    let bench = Bench::new(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    let submit = talk.begin("继续");
    let release = Arc::new(Notify::new());
    *lock(&bench.history.hold_next) = Some(release.clone());
    let (sent, ()) = tokio::join!(biased; bench.hook_only("task", submit), async {
        // The lane's read succeeds but the slower read on the hook fails.
        crate::sync::prepare(&bench.app, "task", false).await;
        bench.history.fail("task", "disconnected");
        release.notify_one();
    });
    talk.publish();
    assert!(relayed(&sent).contains("只记录了耗时"));
    assert_eq!(last_relay_turn(&bench), 2);
    bench.app.settle().await;
}

#[tokio::test]
async fn rewriting_the_message_that_carried_a_relay_resends_it_each_time_and_only_then() {
    let bench = Bench::new(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    calm(&bench);
    let first = talk.says("继续").await;
    assert!(relayed(&first).contains("只记录了耗时"));
    for _ in 0..2 {
        let sent = bench.hook("task", rewrite(&mut talk, 2)).await;
        assert_eq!(relayed(&sent), relayed(&first));
        assert_eq!(last_relay_turn(&bench), 2);
    }
    talk.answers(vec![said("好。")]).await;
    assert!(relayed(&talk.says("接着").await).is_empty());
    talk.answers(vec![said("好。")]).await;
    assert!(relayed(&bench.hook("task", rewrite(&mut talk, 3)).await).is_empty());
    assert_eq!(bench.app.store.round_count("task", &[s::ROUND_KIND_RELAY]).unwrap(), 3);
}

#[tokio::test]
async fn reverting_several_messages_resends_retained_feedback_once_when_its_carrier_is_gone() {
    let bench = Bench::new(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    calm(&bench);
    let sent = talk.says("继续").await;
    assert!(relayed(&sent).contains("只记录了耗时"));
    talk.answers(vec![said("好。")]).await;
    talk.turn("再继续", vec![said("好。")]).await;
    let reads = bench.history.reads.load(Ordering::Relaxed);
    let four = bench.hook_only("task", talk.begin("还继续")).await;
    assert!(relayed(&four).is_empty());
    assert_eq!(bench.history.reads.load(Ordering::Relaxed), reads);
    bench.app.settle().await;
    talk.answers(vec![said("好。")]).await;
    assert!(relayed(&bench.hook("task", rewrite(&mut talk, 4)).await).is_empty());
    talk.answers(vec![said("好。")]).await;
    let again = bench.hook("task", rewrite(&mut talk, 2)).await;
    talk.answers(vec![said("好。")]).await;
    let next = talk.says("接着").await;
    assert_eq!([again, next].iter().filter(|out| !relayed(out).is_empty()).count(), 1);
}

#[tokio::test]
async fn the_warning_of_a_kept_check_is_reattached_when_the_next_message_is_rewritten() {
    let bench = Bench::new(settings(1), drifting_without_reviews());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    let first = talk.says("继续").await;
    assert!(relayed(&first).contains("在做没人要求的计时"));
    let again = bench.hook("task", rewrite(&mut talk, 2)).await;
    assert_eq!(relayed(&again), relayed(&first));
}

fn assert_no_old_feedback(bench: &Bench) {
    let snap = bench.snapshot("task");
    assert_eq!(snap["top"]["verdict"], Value::Null);
    assert_eq!(snap["trail"], json!([]));
    assert_eq!(snap["decisions"], json!([]));
    assert_eq!(snap["advice"]["items"], json!([]));
    assert_eq!(snap["advice"]["rework"], json!([]));
    assert!(bench.app.store.live_advice("task").unwrap().is_empty());
}

#[tokio::test]
async fn an_edit_removes_delivered_conclusions_as_soon_as_the_hook_returns_while_a_review_is_running() {
    for state in [s::ADVICE_SENT, s::ADVICE_DRAFTED, s::ADVICE_RELAYED] {
        let (bench, delay) = Bench::on_disk(settings(1), reviewed());
        let mut talk = Talk::new(&bench, "task");
        talk.turn("加断点续传", vec![said("加了计时。")]).await;
        talk.says("继续").await;
        let store = &bench.app.store;
        let conclusion = store.last_conclusion("task").unwrap().unwrap();
        store.set_advice_state(conclusion.id, state, now_ms()).unwrap();
        *lock(&delay.hold) = Some(Kind::Review);
        bench.hook_only("task", talk.end(vec![said("又加了计时。")])).await;
        delay.wait().await;
        let old = bench.snapshot("task");
        assert!(!old["decisions"].as_array().unwrap().is_empty());
        assert!(!old["advice"]["items"].as_array().unwrap().is_empty());
        let sent = bench.hook_only("task", rewrite(&mut talk, 1)).await;
        assert!(relayed(&sent).is_empty());
        assert_no_old_feedback(&bench);
        assert_eq!(store.advice(conclusion.id).unwrap().unwrap().state, s::ADVICE_SUPERSEDED);
        calm(&bench);
        let stop = bench.hook_only("task", talk.end(vec![said("已按批保存。")])).await;
        assert!(!stop.to_string().contains("偏离"));
        delay.release.notify_one();
        bench.app.settle().await;
        let snap = bench.snapshot("task");
        assert_eq!(snap["top"]["verdict"], "on_track");
        assert_eq!(snap["trail"][0]["reviewed"], false);
        assert_eq!(snap["decisions"], json!([]));
        assert!(store.live_advice("task").unwrap().is_empty());
    }
}

#[tokio::test]
async fn an_edit_with_nothing_to_relay_clears_the_panel_in_the_background_while_the_lane_is_busy() {
    use std::time::Duration;
    let (bench, delay) = Bench::on_disk(Settings { auto_relay: false, ..settings(1) }, reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    talk.says("继续").await;
    *lock(&delay.hold) = Some(Kind::Review);
    bench.hook_only("task", talk.end(vec![said("又加了计时。")])).await;
    delay.wait().await;
    assert!(!bench.app.store.has_pending_notices("task").unwrap());
    let release = Arc::new(Notify::new());
    *lock(&bench.history.hold_next) = Some(release.clone());
    let sent = tokio::time::timeout(Duration::from_millis(200), bench.hook_only("task", rewrite(&mut talk, 1))).await.unwrap();
    assert!(relayed(&sent).is_empty());
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(1), async {
        while !bench.app.store.turns("task").unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_no_old_feedback(&bench);
    delay.release.notify_one();
    bench.app.settle().await;
    assert_no_old_feedback(&bench);
}

#[tokio::test]
async fn replacing_a_message_during_intake_neither_proposes_a_goal_change_nor_pays_for_old_plans() {
    let (bench, delay) = Bench::on_disk(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("先看代码。")]).await;
    bench.panel("edit_goal", "task", json!({"goal":"用户确认的目标：断点续传"})).await.unwrap();
    let change = and(new_task(), json!({"worth_planning":true,"kind":"goal_change","task":"旧消息要的导出功能"}));
    bench.models.replace(1, Kind::Intake, Ok(change));
    *lock(&delay.hold) = Some(Kind::Intake);
    bench.hook_only("task", talk.begin("算了先做导出")).await;
    delay.wait().await;
    bench.app.store.add_notice("task", "test", &collab_storage::Notice::new("Collaborator：测试。", "测试"), 1).unwrap();
    bench.hook_only("task", rewrite(&mut talk, 2)).await;
    bench.models.replace(1, Kind::Intake, Ok(follow_up()));
    delay.release.notify_one();
    bench.app.settle().await;
    let snap = bench.snapshot("task");
    assert_eq!(snap["goal"]["text"], "用户确认的目标：断点续传");
    assert_eq!(snap["decisions"], json!([]));
    assert_eq!(snap["plans"]["state"], "none");
    assert_eq!(bench.count(Kind::Proposal), 0);
    let stop = talk.answers(vec![said("好。")]).await;
    assert!(!stop.to_string().contains("目标是不是变了"));
}

async fn request_while_busy(bench: &Bench, method: &str, mut args: Value) -> i64 {
    args["token"] = json!(bench.app.tokens.issue("task"));
    let reply = bench.call(method, json!({"host_thread_id":"task","args":args})).await.unwrap();
    reply["round_id"].as_i64().unwrap()
}

#[tokio::test]
async fn a_review_requested_after_an_edit_uses_the_new_message_once_the_old_check_finishes() {
    let (bench, delay) = Bench::on_disk(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.says("旧消息：加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("加了计时。")])).await;
    delay.wait().await;
    bench.hook_only("task", rewrite(&mut talk, 1)).await;
    let round = request_while_busy(&bench, "panel.convene", json!({})).await;
    delay.release.notify_one();
    bench.app.settle().await;
    let shown = bench.shown(Kind::Review);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].contains("改成每批提交后保存断点"));
    assert!(!shown[0].contains("加了计时。"));
    let row = bench.app.store.round(round).unwrap().unwrap();
    assert_eq!(row.status, s::ROUND_DONE);
    assert!(!row.superseded());
}

#[tokio::test]
async fn a_review_requested_before_an_edit_asks_the_user_to_start_again() {
    let (bench, delay) = Bench::on_disk(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("加了计时。")])).await;
    delay.wait().await;
    let round = request_while_busy(&bench, "panel.convene", json!({})).await;
    bench.hook_only("task", rewrite(&mut talk, 1)).await;
    delay.release.notify_one();
    bench.app.settle().await;
    assert_eq!(bench.count(Kind::Review), 0);
    assert_eq!(bench.app.store.round(round).unwrap().unwrap().summary, "原消息已变更，请重新发起评审。");
}

#[tokio::test]
async fn an_edit_that_interrupts_a_manual_review_also_explains_why_it_cannot_finish() {
    let (bench, delay) = Bench::on_disk(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    *lock(&delay.hold) = Some(Kind::Review);
    let round = request_while_busy(&bench, "panel.convene", json!({})).await;
    delay.wait().await;
    bench.hook_only("task", rewrite(&mut talk, 1)).await;
    delay.release.notify_one();
    bench.app.settle().await;
    assert_eq!(bench.app.store.round(round).unwrap().unwrap().summary, "原消息已变更，请重新发起评审。");
    assert_no_old_feedback(&bench);
}

#[tokio::test]
async fn a_question_asked_after_an_edit_uses_the_new_reply_even_while_the_old_review_runs() {
    let models = reviewed();
    models.replace(1, Kind::Answer, Ok(json!({"answer":"可以","caveats":[]})));
    let (bench, delay) = Bench::on_disk(settings(1), models);
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Review);
    bench.hook_only("task", talk.end(vec![said("改了三个索引。")])).await;
    delay.wait().await;
    calm(&bench);
    bench.hook_only("task", rewrite(&mut talk, 1)).await;
    bench.hook_only("task", talk.end(vec![said("已按批保存。")])).await;
    request_while_busy(&bench, "panel.ask", json!({"question":"断点保存对吗？"})).await;
    delay.release.notify_one();
    bench.app.settle().await;
    let shown = bench.shown(Kind::Answer);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].contains("已按批保存。"));
    assert!(!shown[0].contains("改了三个索引。"));
}

#[tokio::test]
async fn an_answer_that_arrives_after_its_message_was_replaced_cannot_answer_for_the_new_message() {
    let models = steady();
    models.replace(1, Kind::Answer, Ok(json!({"answer":"旧回复没有保存断点","caveats":[]})));
    let (bench, delay) = Bench::on_disk(settings(1), models);
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    *lock(&delay.hold) = Some(Kind::Answer);
    request_while_busy(&bench, "panel.ask", json!({"question":"断点保存对吗？"})).await;
    delay.wait().await;
    bench.hook_only("task", rewrite(&mut talk, 1)).await;
    delay.release.notify_one();
    bench.app.settle().await;
    let snap = bench.snapshot("task");
    assert_eq!(snap["ask"]["busy"], false);
    assert!(!snap["ask"].to_string().contains("旧回复没有保存断点"));
}

#[tokio::test]
async fn a_failed_plan_for_a_discarded_message_cannot_leave_a_notice_on_the_replacement() {
    let models = Scripted::new().answer(1, Kind::Intake, and(new_task(), json!({"worth_planning":true}))).answer(1, Kind::Intake, follow_up()).fail(
        1,
        Kind::Proposal,
        "network",
    );
    let (bench, delay) = Bench::on_disk(settings(1), models);
    let mut talk = Talk::new(&bench, "task");
    *lock(&delay.hold) = Some(Kind::Proposal);
    bench.hook_only("task", talk.begin("规划导入")).await;
    delay.wait().await;
    bench.hook_only("task", rewrite(&mut talk, 1)).await;
    delay.release.notify_one();
    bench.app.settle().await;
    assert_eq!(bench.snapshot("task")["plans"]["state"], "none");
    assert!(!bench.app.store.has_pending_notices("task").unwrap());
}

#[tokio::test]
async fn a_review_requested_on_a_new_turn_does_not_mistake_the_append_for_an_edit() {
    let (bench, delay) = Bench::on_disk(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("先看代码。")])).await;
    delay.wait().await;
    bench.hook_only("task", talk.begin("还要保证订单不重复")).await;
    let round = request_while_busy(&bench, "panel.convene", json!({})).await;
    delay.release.notify_one();
    bench.app.settle().await;
    let row = bench.app.store.round(round).unwrap().unwrap();
    assert_eq!(row.status, s::ROUND_DONE);
    assert_eq!(row.turn_number, 2);
    assert!(bench.shown(Kind::Review)[0].contains("还要保证订单不重复"));
}

/// One reviewer's answer that can be told apart from another's.
fn reviewed_by(name: &str, verdict: &str) -> Value {
    json!({ "summary": format!("{name} 的结论"), "verdict": verdict, "claims": [],
        "next_steps": [{ "text": format!("{name} 的下一步"), "done_when": "", "basis": "" }],
        "rework": [format!("{name} 的返工")], "decisions": [], "reply_for_user": "", "uncertain": [] })
}

/// The next read of the history takes longer than a hook waits for it.
fn slow_read(bench: &Bench) {
    let release = Arc::new(Notify::new());
    *lock(&bench.history.hold_next) = Some(release.clone());
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        release.notify_one();
    });
}

#[tokio::test]
async fn a_review_asked_for_while_the_check_runs_is_about_the_reply_on_screen() {
    let models = steady();
    models.replace(1, Kind::Review, Ok(reviewed_by("第一轮", "on_track")));
    let (bench, delay) = Bench::on_disk(settings(1), models);
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("加了游标表。")])).await;
    delay.wait().await;
    let round = request_while_busy(&bench, "panel.convene", json!({})).await;
    // The panel says that one may go on chatting meanwhile.
    bench.hook_only("task", talk.begin("接着做导入")).await;
    delay.release.notify_one();
    bench.app.settle().await;
    let row = bench.app.store.round(round).unwrap().unwrap();
    assert_eq!((row.status.as_str(), row.turn_number), (s::ROUND_DONE, 1));

    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "off_goal", "第二轮把导入删了")));
    bench.models.replace(1, Kind::Review, Err(Failure::new("timeout", "x")));
    talk.answers(vec![said("我把导入删了。")]).await;
    let top = &bench.snapshot("task")["top"];
    assert_eq!((&top["verdict"], &top["turn"]), (&json!("off_goal"), &json!(2)));
}

#[tokio::test]
async fn a_review_asked_for_on_an_older_reply_does_not_replace_the_review_of_the_newer_one() {
    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Intake, follow_up())
        .answer(1, Kind::Quick, quick("continue", "on_track", "第一轮正常"))
        .answer(1, Kind::Quick, quick("continue", "off_goal", "第二轮删了导入"));
    models.replace(1, Kind::Review, Ok(reviewed_by("默认", "off_goal")));
    let (bench, delay) = Bench::on_disk(settings(1), models);
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("加了游标表。")])).await;
    delay.wait().await;
    let round = request_while_busy(&bench, "panel.convene", json!({})).await;
    // The whole next turn fits into the check of the one that the user clicked on.
    bench.hook_only("task", talk.begin("接着做")).await;
    bench.hook_only("task", talk.end(vec![said("我把导入删了。")])).await;
    delay.release.notify_one();
    bench.app.settle().await;
    assert_eq!(bench.app.store.round(round).unwrap().unwrap().turn_number, 1);
    let rework: Vec<_> = bench.app.store.live_advice("task").unwrap().into_iter().filter(|a| a.kind == s::ADVICE_REWORK).map(|a| a.turn_number).collect();
    assert_eq!(rework, [2], "what was found about the newer turn stands");
    assert_ne!(bench.snapshot("task")["top"]["from_review"], Value::Null);
}

#[tokio::test]
async fn a_review_can_be_asked_for_after_the_user_compacts_the_conversation() {
    for busy in [false, true] {
        let (bench, delay) = Bench::on_disk(settings(1), steady());
        let mut talk = Talk::new(&bench, "task");
        talk.says("加断点续传").await;
        if busy {
            *lock(&delay.hold) = Some(Kind::Quick);
        }
        bench.hook_only("task", talk.end(vec![said("先看代码。")])).await;
        if busy {
            delay.wait().await;
        } else {
            bench.app.settle().await;
        }
        // The host runs /compact as a turn of its own, which the reader folds into the one before.
        talk.turns.last_mut().unwrap().items.push(Item::Compaction { id: item_id() });
        talk.publish();
        bench.hook_only("task", HookEvent::PostCompact { turn_id: Some("compact-turn".into()), trigger: Some("manual".into()) }).await;
        let round = request_while_busy(&bench, "panel.convene", json!({})).await;
        delay.release.notify_one();
        bench.app.settle().await;
        let row = bench.app.store.round(round).unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.turn_number), (s::ROUND_DONE, 1), "busy {busy}: {}", row.summary);
    }
}

#[tokio::test]
async fn an_automatic_review_of_a_discarded_message_does_not_ask_the_user_to_start_again() {
    let (bench, delay) = Bench::on_disk(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Review);
    bench.hook_only("task", talk.end(vec![said("加了计时。")])).await;
    delay.wait().await;
    bench.hook_only("task", rewrite(&mut talk, 1)).await;
    calm(&bench);
    delay.release.notify_one();
    bench.app.settle().await;
    let snap = bench.snapshot("task");
    let line = &snap["reviews"]["items"][0];
    assert_eq!((&line["status"], &line["summary"], &line["superseded"]), (&json!("failed"), &json!("原消息已变更。"), &json!(true)));
}

#[tokio::test]
async fn an_edit_does_not_bring_back_what_a_later_review_has_replaced() {
    let models = steady();
    let check = and(quick("continue", "off_goal", "在改索引"), json!({"next_steps":[{"text":"快检的下一步","done_when":"","basis":""}]}));
    models.replace(1, Kind::Quick, Ok(check));
    models.replace(1, Kind::Review, Ok(reviewed_by("评审", "off_goal")));
    let (bench, delay) = Bench::on_disk(settings(1), models);
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Review);
    bench.hook_only("task", talk.end(vec![said("改了索引。")])).await;
    delay.wait().await;
    // The check's suggestion goes out while its review still runs.
    assert!(relayed(&bench.hook_only("task", talk.begin("继续")).await).contains("快检的下一步"));
    delay.release.notify_one();
    bench.app.settle().await;
    let again = bench.hook("task", rewrite(&mut talk, 2)).await;
    assert!(relayed(&again).contains("评审 的下一步"), "{again}");
    assert!(!relayed(&again).contains("快检的下一步"), "{again}");
}

#[tokio::test]
async fn an_edit_does_not_bring_back_a_review_that_another_one_of_the_same_turn_has_replaced() {
    let models = steady();
    models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "在记录进度")));
    models.replace(1, Kind::Review, Ok(reviewed_by("甲评审", "maybe_off")));
    let (bench, delay) = Bench::on_disk(settings(1), models);
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    calm(&bench);
    bench.models.replace(1, Kind::Review, Ok(reviewed_by("乙评审", "maybe_off")));
    *lock(&delay.hold) = Some(Kind::Review);
    request_while_busy(&bench, "panel.convene", json!({})).await;
    delay.wait().await;
    assert!(relayed(&bench.hook_only("task", talk.begin("继续")).await).contains("甲评审 的返工"));
    delay.release.notify_one();
    bench.app.settle().await;
    let again = bench.hook("task", rewrite(&mut talk, 2)).await;
    assert!(relayed(&again).contains("乙评审 的返工"), "{again}");
    assert!(!relayed(&again).contains("甲评审 的返工"), "{again}");
}

#[tokio::test]
async fn two_edits_while_the_lane_is_busy_still_resend_what_the_first_replacement_carried() {
    let (bench, delay) = Bench::on_disk(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    calm(&bench);
    let first = talk.says("继续").await;
    assert!(relayed(&first).contains("只记录了耗时"));
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("好。")])).await;
    delay.wait().await;
    for _ in 0..2 {
        let again = bench.hook_only("task", rewrite(&mut talk, 2)).await;
        assert_eq!(relayed(&again), relayed(&first));
    }
    delay.release.notify_one();
    bench.app.settle().await;
}

#[tokio::test]
async fn an_edit_of_a_message_the_lane_never_recorded_resends_what_it_carried() {
    let (bench, delay) = Bench::on_disk(settings(1), drifting_without_reviews());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("加了计时。")]).await;
    // A question from the panel keeps the lane busy.
    *lock(&delay.hold) = Some(Kind::Answer);
    request_while_busy(&bench, "panel.ask", json!({"question":"方案对吗？"})).await;
    delay.wait().await;
    let first = bench.hook_only("task", talk.begin("继续")).await;
    assert!(relayed(&first).contains("在做没人要求的计时"), "{first}");
    let again = bench.hook_only("task", rewrite(&mut talk, 2)).await;
    delay.release.notify_one();
    bench.app.settle().await;
    assert_eq!(relayed(&again), relayed(&first));
}

#[tokio::test]
async fn feedback_sent_before_a_slow_history_confirmed_the_edit_goes_out_once() {
    let (bench, delay) = Bench::on_disk(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    finish_review_during_second_turn(&mut talk, &delay).await;
    slow_read(&bench);
    let sent = bench.hook_only("task", rewrite(&mut talk, 2)).await;
    assert!(relayed(&sent).contains("只记录了耗时"), "{sent}");
    bench.app.settle().await;
    talk.answers(vec![said("好。")]).await;
    assert_eq!(relayed(&talk.says("接着").await), "");
}

/// Turn 1's review comes in only after turn 2 has been answered and checked.
async fn finish_review_after_second_turn(talk: &mut Talk<'_>, delay: &Delayed) {
    let bench = talk.bench;
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Review);
    bench.hook_only("task", talk.end(vec![said("加了计时。")])).await;
    delay.wait().await;
    calm(bench);
    bench.hook_only("task", talk.begin("继续")).await;
    bench.hook_only("task", talk.end(vec![said("好。")])).await;
    delay.release.notify_one();
    bench.app.settle().await;
}

#[tokio::test]
async fn a_late_review_is_relayed_even_if_the_new_message_is_already_on_record() {
    for restarted in [false, true] {
        let (bench, delay) = Bench::on_disk(settings(1), reviewed());
        let mut talk = Talk::new(&bench, "task");
        finish_review_after_second_turn(&mut talk, &delay).await;
        let submit = talk.begin("接着");
        if restarted {
            let start = HookEvent::SessionStart { source: "resume".into(), cwd: talk.cwd.clone(), model: None, transcript_path: None };
            bench.hook("task", start).await;
        }
        let sent = bench.hook_only("task", submit).await;
        assert!(relayed(&sent).contains("撤回对索引的改动"), "restarted {restarted}: {sent}");
        bench.app.settle().await;
    }
}

/// Turn 2 is over before turn 1's check answers, and turn 1's review is still out when message 3
/// is sent. The history is slow, so the relay has to guess the number of message 3.
async fn relay_with_a_guessed_number(talk: &mut Talk<'_>, delay: &Delayed) {
    let bench = talk.bench;
    let off = and(quick("claims_done", "maybe_off", "在做没人要求的计时"), json!({"next_steps":[{"text":"先保存断点","done_when":"","basis":""}]}));
    bench.models.replace(1, Kind::Quick, Ok(off));
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("加了计时。")])).await;
    delay.wait().await;
    bench.hook_only("task", talk.begin("继续")).await;
    bench.hook_only("task", talk.end(vec![said("又加了计时。")])).await;
    *lock(&delay.hold) = Some(Kind::Review);
    delay.release.notify_one();
    delay.wait().await;
    *lock(&bench.history.hold_next) = Some(Arc::new(Notify::new()));
    let sent = bench.hook_only("task", talk.begin("接着")).await;
    assert!(relayed(&sent).contains("在做没人要求的计时"), "{sent}");
}

#[tokio::test]
async fn a_guessed_relay_number_never_retires_the_review_of_a_turn_that_stays() {
    let (bench, delay) = Bench::on_disk(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    relay_with_a_guessed_number(&mut talk, &delay).await;
    delay.release.notify_one();
    bench.app.settle().await;
    calm(&bench);
    talk.answers(vec![said("好。")]).await;
    let before = bench.snapshot("task");
    assert_eq!(before["trail"][1]["reviewed"], true);
    bench.hook("task", rewrite(&mut talk, 3)).await;
    let after = bench.snapshot("task");
    assert_eq!(after["trail"][1], before["trail"][1]);
    assert_eq!(after["decisions"], before["decisions"]);
}

#[tokio::test]
async fn a_history_from_before_the_message_does_not_take_back_what_it_carries() {
    let (bench, delay) = Bench::on_disk(settings(1), reviewed());
    let mut talk = Talk::new(&bench, "task");
    relay_with_a_guessed_number(&mut talk, &delay).await;
    // What the lane asked for before message 3 was sent arrives only now.
    let store = &bench.app.store;
    let keep: Vec<_> = talk.turns[..2].iter().map(|turn| turn.id.as_str()).collect();
    store.drop_turns_except("task", &keep).unwrap();
    let standing = store.rounds("task", &[s::ROUND_KIND_RELAY], None, 9).unwrap().iter().filter(|relay| !relay.superseded()).count();
    assert_eq!(standing, 1);
    delay.release.notify_one();
    bench.app.settle().await;
}

#[tokio::test]
async fn a_background_cleanup_outlasts_a_slow_read_but_not_the_next_message() {
    use std::time::Duration;
    for overtaken in [false, true] {
        let (bench, delay) = Bench::on_disk(Settings { auto_relay: false, ..settings(1) }, reviewed());
        let mut talk = Talk::new(&bench, "task");
        talk.turn("加断点续传", vec![said("加了计时。")]).await;
        talk.says("继续").await;
        *lock(&delay.hold) = Some(Kind::Review);
        bench.hook_only("task", talk.end(vec![said("又加了计时。")])).await;
        delay.wait().await;
        let edit = rewrite(&mut talk, 2);
        slow_read(&bench);
        bench.hook_only("task", edit).await;
        if overtaken {
            talk.end(vec![said("好。")]);
            let next = talk.begin("第三条");
            bench.hook_only("task", next).await;
        }
        tokio::time::sleep(Duration::from_millis(900)).await;
        let trail = bench.snapshot("task")["trail"].clone();
        assert_eq!(trail.as_array().unwrap().len(), 1, "overtaken {overtaken}: only the first turn was kept, {trail}");
        assert_eq!(trail[0]["reviewed"], true);
        delay.release.notify_one();
        bench.app.settle().await;
        let numbers: Vec<_> = bench.app.store.turns("task").unwrap().iter().map(|turn| turn.number).collect();
        assert_eq!(numbers, if overtaken { vec![1, 2, 3] } else { vec![1, 2] });
    }
}

#[tokio::test]
async fn an_edit_while_paused_removes_the_old_conclusions_too() {
    for busy in [false, true] {
        let (bench, delay) = Bench::on_disk(settings(1), reviewed());
        let mut talk = Talk::new(&bench, "task");
        talk.turn("加断点续传", vec![said("加了计时。")]).await;
        talk.says("继续").await;
        if busy {
            *lock(&delay.hold) = Some(Kind::Review);
        }
        bench.hook_only("task", talk.end(vec![said("又加了计时。")])).await;
        if busy {
            delay.wait().await;
        } else {
            bench.app.settle().await;
        }
        let args = json!({"host_thread_id":"task","args":{"token":bench.app.tokens.issue("task"),"paused":true}});
        bench.call("panel.pause", args).await.unwrap();
        bench.hook_only("task", rewrite(&mut talk, 1)).await;
        if busy {
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        } else {
            bench.app.settle().await;
        }
        assert_no_old_feedback(&bench);
        delay.release.notify_one();
        bench.app.settle().await;
        assert_no_old_feedback(&bench);
    }
}

#[tokio::test]
async fn editing_the_first_message_while_the_lane_is_busy_does_not_look_like_an_empty_conversation() {
    let models = steady();
    models.replace(1, Kind::Intake, Ok(and(new_task(), json!({ "worth_planning": true }))));
    models.replace(1, Kind::Proposal, Ok(json!({"summary":"按批次记断点","key_decisions":[],"steps":["加表"],"risks":[]})));
    let (bench, delay) = Bench::on_disk(settings(1), models);
    let mut talk = Talk::new(&bench, "task");
    *lock(&delay.hold) = Some(Kind::Proposal);
    bench.hook_only("task", talk.begin("加断点续传")).await;
    delay.wait().await;
    bench.hook_only("task", rewrite(&mut talk, 1)).await;
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert!(bench.app.store.turns("task").unwrap().is_empty(), "the discarded message is gone");
    assert_ne!(bench.snapshot("task")["top"]["status"]["code"], "no_content");
    delay.release.notify_one();
    bench.app.settle().await;
}

#[tokio::test]
async fn periodic_reviews_go_on_in_a_conversation_that_0_5_0_saw_rolled_back() {
    let bench = Bench::new(Settings { periodic_review_turns: 3, auto_relay: false, ..settings(1) }, steady());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("先看代码。")]).await;
    // Kept from before the rollback: the last review was on a turn that no longer exists.
    bench.app.store.set_last_review_turn("task", 12).unwrap();
    let reviewed = bench.count(Kind::Review);
    bench.panel("convene", "task", json!({})).await.unwrap();
    assert_eq!(bench.app.store.thread("task").unwrap().unwrap().last_review_turn, 1);
    for _ in 0..3 {
        talk.turn("继续", vec![said("处理了下一批。")]).await;
    }
    assert_eq!(bench.count(Kind::Review), reviewed + 2, "the one asked for and the periodic one");
}

/// Everything the strong model says is told apart by the order it was asked in.
fn first_and_second_review() -> Scripted {
    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Intake, follow_up())
        .answer(1, Kind::Quick, quick("continue", "on_track", "第一轮正常"))
        .answer(1, Kind::Quick, quick("continue", "off_goal", "第二轮删了导入"))
        .answer(1, Kind::Review, reviewed_by("第二轮评审", "off_goal"))
        .answer(1, Kind::Review, reviewed_by("第一轮评审", "on_track"));
    models.replace(1, Kind::Answer, Ok(json!({"answer":"可以"})));
    models
}

#[tokio::test]
async fn an_older_review_that_runs_late_does_not_replace_the_newer_one() {
    for before in ["panel.ask", "panel.edit_goal"] {
        let (bench, delay) = Bench::on_disk(settings(1), first_and_second_review());
        let mut talk = Talk::new(&bench, "task");
        talk.says("加断点续传").await;
        *lock(&delay.hold) = Some(Kind::Quick);
        bench.hook_only("task", talk.end(vec![said("加了游标表。")])).await;
        delay.wait().await;
        // What was asked for first needs the newest message, so both requests wait for the next look.
        let args = json!({"token":bench.app.tokens.issue("task"),"question":"方案对吗？","goal":"导入要能断点续传"});
        bench.call(before, json!({"host_thread_id":"task","args":args})).await.unwrap();
        let round = request_while_busy(&bench, "panel.convene", json!({})).await;
        bench.hook_only("task", talk.begin("接着做")).await;
        bench.hook_only("task", talk.end(vec![said("我把导入删了。")])).await;
        delay.release.notify_one();
        bench.app.settle().await;
        let row = bench.app.store.round(round).unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.turn_number), (s::ROUND_DONE, 1));
        let rework: Vec<_> = bench.app.store.live_advice("task").unwrap().into_iter().filter(|a| a.kind == s::ADVICE_REWORK).map(|a| a.text).collect();
        assert_eq!(rework, ["第二轮评审 的返工"], "{before}");
        assert!(relayed(&talk.says("接着").await).contains("第二轮评审 的返工"));
    }
}

#[tokio::test(start_paused = true)]
async fn a_review_can_be_asked_for_after_a_message_was_taken_back() {
    for blocked in [false, true] {
        let bench = Bench::new(settings(1), steady());
        let mut talk = Talk::new(&bench, "task");
        talk.turn("加断点续传", vec![said("先看代码。")]).await;
        if blocked {
            // Another hook stopped this message: it never becomes part of the conversation.
            bench.hook("task", HookEvent::UserPromptSubmit { turn_id: "blocked".into(), prompt: "x".into() }).await;
        } else {
            talk.turn("继续", vec![said("改了三个索引。")]).await;
            talk.turns.pop();
            talk.publish();
            bench.app.kick("task");
            bench.app.settle().await;
        }
        let round = bench.panel("convene", "task", json!({})).await.unwrap()["round_id"].as_i64().unwrap();
        let row = bench.app.store.round(round).unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.turn_number), (s::ROUND_DONE, 1), "blocked {blocked}: {}", row.summary);
    }
}

#[tokio::test]
async fn a_reply_that_comes_in_during_the_intake_is_what_gets_looked_at() {
    for (method, kind) in [("", Kind::Quick), ("panel.convene", Kind::Review), ("panel.ask", Kind::Answer)] {
        let models = steady();
        models.replace(1, Kind::Answer, Ok(json!({"answer":"可以"})));
        let (bench, delay) = Bench::on_disk(settings(1), models);
        let mut talk = Talk::new(&bench, "task");
        *lock(&delay.hold) = Some(Kind::Intake);
        bench.hook_only("task", talk.begin("加断点续传")).await;
        delay.wait().await;
        bench.hook_only("task", talk.end(vec![said("我把整张表删了。")])).await;
        if !method.is_empty() {
            request_while_busy(&bench, method, json!({"question":"方案对吗？"})).await;
        }
        delay.release.notify_one();
        bench.app.settle().await;
        let shown = bench.shown(kind);
        assert!(!shown.is_empty() && shown.iter().all(|text| text.contains("我把整张表删了")), "{method}");
    }
}

#[tokio::test]
async fn the_gate_waits_for_a_check_that_has_seen_the_reply() {
    let models = steady();
    let models = models.script(1, Kind::Quick, |ask| {
        let seen = ask.text().contains("测试全部通过");
        Ok(and(quick("claims_done", "on_track", "核对"), json!({"blocking": if seen { json!([]) } else { json!(["还没有给出结果"]) }})))
    });
    let (bench, delay) = Bench::on_disk(Settings { auto_gate: true, ..settings(1) }, models);
    let mut talk = Talk::new(&bench, "task");
    *lock(&delay.hold) = Some(Kind::Intake);
    bench.hook_only("task", talk.begin("加断点续传")).await;
    delay.wait().await;
    let stop = talk.end(vec![said("做完了，测试全部通过。")]);
    // The host writes a turn down a moment after its hook fires.
    let written = talk.turns.clone();
    talk.turns[0].items.truncate(1);
    talk.publish();
    let asked = bench.hook_only("task", stop).await;
    assert!(asked["gate_wait_ms"].is_number());
    let app = bench.app.clone();
    let gate = tokio::spawn(async move { crate::giveback::gate_wait(&app, &json!({"thread_id":"task","turn_id":"turn-1"})).await.unwrap() });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    delay.release.notify_one();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    talk.turns = written;
    talk.publish();
    let answer = gate.await.unwrap();
    assert!(answer.get("block_reason").is_none_or(Value::is_null), "{answer}");
    bench.app.settle().await;
}

#[tokio::test]
async fn a_second_goal_during_the_recheck_is_checked_as_well() {
    let (bench, delay) = Bench::on_disk(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.turn("加断点续传", vec![said("先看代码。")]).await;
    *lock(&delay.hold) = Some(Kind::Quick);
    let token = bench.app.tokens.issue("task");
    for goal in ["导出报表", "导出每日报表"] {
        bench.call("panel.edit_goal", json!({"host_thread_id":"task","args":{"token":token,"goal":goal}})).await.unwrap();
        if goal == "导出报表" {
            delay.wait().await;
        }
    }
    delay.release.notify_one();
    bench.app.settle().await;
    let snap = bench.snapshot("task");
    assert_eq!((&snap["goal_version"], &snap["top"]["stale"]), (&json!(3), &json!(false)));
}

#[tokio::test]
async fn a_pause_leaves_no_failed_check_behind() {
    for recheck in [false, true] {
        let (bench, delay) = Bench::on_disk(settings(1), steady());
        let mut talk = Talk::new(&bench, "task");
        talk.turn("加断点续传", vec![said("先看代码。")]).await;
        let pause = |paused: bool| json!({"host_thread_id":"task","args":{"token":bench.app.tokens.issue("task"),"paused":paused,"backfill":true}});
        if recheck {
            *lock(&delay.hold) = Some(Kind::Answer);
            bench.models.replace(1, Kind::Answer, Ok(json!({"answer":"可以"})));
            request_while_busy(&bench, "panel.ask", json!({"question":"方案对吗？"})).await;
            delay.wait().await;
            bench.call("panel.convene", json!({"host_thread_id":"task","args":{"token":bench.app.tokens.issue("task"),"what":"recheck"}})).await.unwrap();
        } else {
            // Two turns end while a question is answered, so that one look has both to check.
            *lock(&delay.hold) = Some(Kind::Answer);
            bench.models.replace(1, Kind::Answer, Ok(json!({"answer":"可以"})));
            request_while_busy(&bench, "panel.ask", json!({"question":"方案对吗？"})).await;
            delay.wait().await;
            for _ in 0..2 {
                bench.hook_only("task", talk.begin("继续")).await;
                bench.hook_only("task", talk.end(vec![said("处理了下一批。")])).await;
            }
            *lock(&delay.hold) = Some(Kind::Quick);
            delay.release.notify_one();
            delay.wait().await;
        }
        bench.call("panel.pause", pause(true)).await.unwrap();
        delay.release.notify_one();
        bench.app.settle().await;
        bench.call("panel.pause", pause(false)).await.unwrap();
        bench.app.settle().await;
        assert!(bench.checks("task").iter().all(|(_, status, _)| status == s::CHECK_DONE), "recheck {recheck}: {:?}", bench.checks("task"));
    }
}

#[tokio::test]
async fn a_turn_that_ends_as_the_next_message_goes_out_is_judged_with_its_last_words() {
    let bench = Bench::new(settings(1), steady());
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    // A queued message is sent the moment the turn ends. The host writes the reply down later.
    let stop = talk.end(vec![said("我把整张表删了。")]);
    let submit = talk.begin("接着做");
    let written = talk.turns.clone();
    talk.turns[0].items.truncate(1);
    talk.publish();
    bench.hook_only("task", stop).await;
    bench.hook_only("task", submit).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    talk.turns = written;
    talk.publish();
    bench.app.settle().await;
    let shown = bench.shown(Kind::Quick);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].contains("我把整张表删了"), "{}", shown[0]);
}

#[tokio::test]
async fn a_pause_while_the_reviewers_are_being_asked_is_not_a_failed_check() {
    let app: Arc<std::sync::OnceLock<Arc<App>>> = Arc::default();
    let paused_by = app.clone();
    let models = steady().script(1, Kind::Quick, move |_| match paused_by.get() {
        Some(app) if app.store.set_paused("task", true).is_ok() => Err(Failure::new("timeout", "x")),
        _ => Ok(quick("continue", "on_track", "按批保存")),
    });
    let bench = Bench::new(settings(2), models);
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    assert!(app.set(bench.app.clone()).is_ok());
    talk.answers(vec![said("先看代码。")]).await;
    bench.app.kick("task");
    bench.app.settle().await;
    assert_eq!(bench.checks("task"), [(1, s::CHECK_SKIPPED.to_string(), Some("paused".to_string()))]);
}

#[tokio::test]
async fn a_review_that_was_never_sent_comes_back_when_the_one_after_it_is_discarded() {
    for relay in [true, false] {
        let models = first_and_second_review();
        models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "说做完了")));
        models.replace(1, Kind::Review, Ok(reviewed_by("第一轮评审", "off_goal")));
        let (bench, delay) = Bench::on_disk(Settings { auto_relay: relay, ..settings(1) }, models);
        let mut talk = Talk::new(&bench, "task");
        talk.says("加断点续传").await;
        *lock(&delay.hold) = Some(Kind::Review);
        bench.hook_only("task", talk.end(vec![said("加了计时。")])).await;
        delay.wait().await;
        assert_eq!(relayed(&bench.hook_only("task", talk.begin("继续")).await), "");
        delay.release.notify_one();
        bench.app.settle().await;
        bench.models.replace(1, Kind::Review, Ok(reviewed_by("旧的第二轮", "off_goal")));
        talk.answers(vec![said("好。")]).await;
        let sent = bench.hook("task", rewrite(&mut talk, 2)).await;
        let told = relayed(&sent);
        assert_eq!((told.contains("第一轮评审 的返工"), told.contains("旧的第二轮")), (relay, false), "{told}");
        let snap = bench.snapshot("task");
        assert_eq!(snap["top"]["reason"], "第一轮评审 的结论");
        let rework = snap["advice"]["rework"].to_string();
        assert!(rework.contains("第一轮评审 的返工") && !rework.contains("旧的第二轮"), "{rework}");
    }
}

#[tokio::test]
async fn an_edit_brings_back_the_review_of_a_turn_that_finished_last() {
    let models = first_and_second_review();
    models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "说做完了")));
    models.replace(1, Kind::Review, Ok(reviewed_by("自动评审", "off_goal")));
    let (bench, delay) = Bench::on_disk(Settings { auto_relay: false, ..settings(1) }, models);
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("加了计时。")])).await;
    delay.wait().await;
    // Asked for before the automatic one began, and answered after it.
    request_while_busy(&bench, "panel.convene", json!({})).await;
    *lock(&delay.hold) = Some(Kind::Review);
    delay.release.notify_one();
    delay.wait().await;
    bench.models.replace(1, Kind::Review, Ok(reviewed_by("手动评审", "off_goal")));
    delay.release.notify_one();
    bench.app.settle().await;
    calm(&bench);
    talk.turn("继续", vec![said("好。")]).await;
    bench.models.replace(1, Kind::Review, Ok(reviewed_by("旧的第二轮", "off_goal")));
    bench.panel("convene", "task", json!({})).await.unwrap();
    bench.hook("task", rewrite(&mut talk, 2)).await;
    let rework: Vec<_> = bench.app.store.live_advice("task").unwrap().into_iter().filter(|a| a.kind == s::ADVICE_REWORK).map(|a| a.text).collect();
    assert_eq!(rework, ["手动评审 的返工"]);
}

#[tokio::test]
async fn remarks_that_were_merged_later_do_not_come_back_unmerged() {
    for relay in [true, false] {
        let models = Scripted::new()
            .answer(1, Kind::Intake, follow_up())
            .answer(1, Kind::Quick, quick("claims_done", "on_track", "在做导入"))
            .answer(2, Kind::Quick, quick("claims_done", "on_track", "在做导入"))
            .answer(1, Kind::Review, reviewed_by("甲", "off_goal"))
            .answer(2, Kind::Review, reviewed_by("乙", "off_goal"))
            .fail(1, Kind::Synthesis, "timeout")
            .fail(2, Kind::Synthesis, "timeout");
        let bench = Bench::new(Settings { auto_relay: relay, ..settings(2) }, models);
        let mut talk = Talk::new(&bench, "task");
        talk.turn("加断点续传", vec![said("改了三个索引。")]).await;
        let round = bench.snapshot("task")["reviews"]["items"][0]["id"].clone();
        assert_eq!(relayed(&talk.says("继续").await).contains("乙 的返工"), relay);
        let merged = json!({ "groups": [], "next_step_ids": [], "rework_ids": ["R1"], "decision_ids": [], "reply_id": "", "uncertain": [], "verdict": "maybe_off", "conclusion": "合并后的结论" });
        bench.models.replace(1, Kind::Synthesis, Ok(merged));
        bench.panel("convene", "task", json!({ "what": "resynthesize", "round_id": round })).await.unwrap();
        let sent = bench.hook("task", rewrite(&mut talk, 2)).await;
        let live = bench.app.store.live_advice("task").unwrap();
        let waiting = live.iter().filter(|a| a.kind == s::ADVICE_REWORK && a.state == s::ADVICE_NEW).count();
        assert_eq!((relayed(&sent).matches("的返工").count(), waiting), if relay { (1, 0) } else { (0, 1) }, "{live:?}");
    }
}

#[tokio::test]
async fn an_edit_resends_the_steps_of_the_last_check_of_a_turn_and_not_of_an_earlier_one() {
    let step = |reason: &str, text: &str| and(quick("continue", "maybe_off", reason), json!({"next_steps":[{"text":text,"done_when":"","basis":""}]}));
    let bench = Bench::new(settings(1), steady());
    bench.models.replace(1, Kind::Quick, Ok(step("测试没跑完", "等测试跑完再继续")));
    bench.models.replace(1, Kind::Review, Err(Failure::new("timeout", "x")));
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    talk.answers(vec![running("cargo test"), said("加了断点。")]).await;
    assert!(relayed(&talk.says("继续").await).contains("等测试跑完再继续"));
    // The command that was left running comes back: the turn is checked once more.
    bench.models.replace(1, Kind::Quick, Ok(step("测试失败了", "先修好失败的测试")));
    for item in &mut talk.turns[0].items {
        if let Item::Command { exit_code, status, output, .. } = item {
            (*exit_code, *status, *output) = (Some(1), ExecStatus::Failed, "failed".into());
        }
    }
    talk.publish();
    bench.app.kick("task");
    bench.app.settle().await;
    let sent = bench.hook("task", rewrite(&mut talk, 2)).await;
    let told = relayed(&sent);
    assert!(told.contains("先修好失败的测试") && !told.contains("等测试跑完再继续"), "{told}");
}

#[tokio::test]
async fn a_step_carried_by_an_edited_message_is_resent_with_what_it_was_sent_with() {
    let models = first_and_second_review();
    models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "说做完了")));
    models.replace(1, Kind::Review, Ok(reviewed_by("第一轮评审", "off_goal")));
    let (bench, delay) = Bench::on_disk(settings(1), models);
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Review);
    bench.hook_only("task", talk.end(vec![said("加了计时。")])).await;
    delay.wait().await;
    bench.hook_only("task", talk.begin("继续")).await;
    delay.release.notify_one();
    bench.app.settle().await;
    // The next turn's own check has a newer step; its review does not come through.
    bench.models.replace(1, Kind::Review, Err(Failure::new("timeout", "x")));
    let check = and(quick("continue", "maybe_off", "第二轮检查"), json!({"next_steps":[{"text":"第二轮的步骤","done_when":"","basis":""}]}));
    bench.models.replace(1, Kind::Quick, Ok(check));
    talk.answers(vec![said("好。")]).await;
    let first = talk.says("接着").await;
    assert!(relayed(&first).contains("第二轮的步骤") && relayed(&first).contains("第一轮评审 的返工"), "{first}");
    let again = bench.hook("task", rewrite(&mut talk, 3)).await;
    assert_eq!(relayed(&again).lines().skip(1).collect::<Vec<_>>(), relayed(&first).lines().skip(1).collect::<Vec<_>>());
}

#[tokio::test]
async fn feedback_with_a_guessed_number_is_resent_when_its_message_is_edited_again() {
    let models = first_and_second_review();
    models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "说做完了")));
    models.replace(1, Kind::Review, Ok(reviewed_by("第一轮评审", "off_goal")));
    let (bench, delay) = Bench::on_disk(settings(1), models);
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Review);
    bench.hook_only("task", talk.end(vec![said("加了计时。")])).await;
    delay.wait().await;
    calm(&bench);
    bench.hook_only("task", talk.begin("继续")).await;
    delay.release.notify_one();
    bench.app.settle().await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("好。")])).await;
    delay.wait().await;
    slow_read(&bench);
    let submit = rewrite(&mut talk, 2);
    let first = bench.hook_only("task", submit).await;
    assert!(relayed(&first).contains("第一轮评审 的返工"), "{first}");
    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    let submit = rewrite(&mut talk, 2);
    let again = bench.hook_only("task", submit).await;
    assert!(relayed(&again).contains("第一轮评审 的返工"), "{again}");
    delay.release.notify_one();
    bench.app.settle().await;
    talk.answers(vec![said("好。")]).await;
    assert_eq!(relayed(&talk.says("接着").await), "");
}

#[tokio::test]
async fn going_back_further_after_an_edit_resends_the_review_that_is_the_newest_again() {
    let models = first_and_second_review();
    models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "说做完了")));
    models.replace(1, Kind::Review, Ok(reviewed_by("第一轮评审", "off_goal")));
    let (bench, delay) = Bench::on_disk(settings(1), models);
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    // Both reviews are late. The first is in when message 3 is sent, the second is not.
    *lock(&delay.hold) = Some(Kind::Review);
    bench.hook_only("task", talk.end(vec![said("加了计时。")])).await;
    delay.wait().await;
    bench.models.replace(1, Kind::Review, Ok(reviewed_by("第二轮评审", "off_goal")));
    bench.hook_only("task", talk.begin("继续")).await;
    bench.hook_only("task", talk.end(vec![said("好。")])).await;
    *lock(&delay.hold) = Some(Kind::Review);
    delay.release.notify_one();
    delay.wait().await;
    let sent = bench.hook_only("task", talk.begin("接着")).await;
    assert!(relayed(&sent).contains("第一轮评审 的返工"), "{sent}");
    delay.release.notify_one();
    bench.app.settle().await;
    calm(&bench);
    // Message 3 is rewritten: the review of turn 2 has replaced the one it carried.
    let sent = bench.hook("task", rewrite(&mut talk, 3)).await;
    let told = relayed(&sent);
    assert!(told.contains("第二轮评审 的返工") && !told.contains("第一轮评审"), "{told}");
    // Then message 2 is: the review of turn 1 is the newest that is left, and nothing carries it.
    let sent = bench.hook("task", rewrite(&mut talk, 2)).await;
    let told = relayed(&sent);
    assert!(told.contains("第一轮评审 的返工") && !told.contains("第二轮评审"), "{told}");
}

/// The user asks for a review of turn 1 and goes on. It is answered last, after turn 2 has been
/// checked and `second` has come of its own review.
async fn review_of_the_first_turn_comes_in_last<'a>(bench: &'a Bench, delay: &Delayed, second: Result<Value, Failure>) -> Talk<'a> {
    bench.models.replace(1, Kind::Answer, Ok(json!({"answer":"可以"})));
    bench.models.replace(1, Kind::Review, second);
    let mut talk = Talk::new(bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("加了游标表。")])).await;
    delay.wait().await;
    request_while_busy(bench, "panel.ask", json!({"question":"方案对吗？"})).await;
    let round = request_while_busy(bench, "panel.convene", json!({})).await;
    bench.hook_only("task", talk.begin("接着做")).await;
    bench.hook_only("task", talk.end(vec![said("我把导入删了。")])).await;
    *lock(&delay.hold) = Some(Kind::Review);
    delay.release.notify_one();
    delay.wait().await;
    bench.models.replace(1, Kind::Review, Ok(reviewed_by("第一轮评审", "maybe_off")));
    delay.release.notify_one();
    bench.app.settle().await;
    let row = bench.app.store.round(round).unwrap().unwrap();
    assert_eq!((row.status.as_str(), row.turn_number), (s::ROUND_DONE, 1));
    talk
}

#[tokio::test]
async fn an_edit_resends_the_review_of_the_newest_turn_that_is_left_whichever_came_in_last() {
    let (bench, delay) = Bench::on_disk(settings(1), first_and_second_review());
    let mut talk = review_of_the_first_turn_comes_in_last(&bench, &delay, Ok(reviewed_by("第二轮评审", "off_goal"))).await;
    assert_eq!(bench.snapshot("task")["top"]["reason"], "第二轮评审 的结论");
    let first = talk.says("第三条").await;
    let all = |name: &str| ["的结论", "的下一步", "的返工"].map(|what| format!("{name} {what}"));
    assert!(all("第二轮评审").iter().all(|text| relayed(&first).contains(text)), "{first}");
    // Message 3 is rewritten: the review of turn 2 is still the one that counts.
    let again = bench.hook("task", rewrite(&mut talk, 3)).await;
    assert_eq!(relayed(&again), relayed(&first));
    // Then message 2 is: the review of turn 1 is the only one left.
    let sent = bench.hook("task", rewrite(&mut talk, 2)).await;
    let told = relayed(&sent);
    assert!(all("第一轮评审").iter().all(|text| told.contains(text)) && !told.contains("第二轮评审"), "{told}");
    let snap = bench.snapshot("task");
    assert_eq!((&snap["top"]["verdict"], &snap["top"]["reason"]), (&json!("maybe_off"), &json!("第一轮评审 的结论")));
    calm(&bench);
    talk.answers(vec![said("好。")]).await;
    assert_eq!(relayed(&talk.says("接着").await), "", "each is sent once");
}

#[tokio::test]
async fn the_steps_of_an_earlier_review_wait_for_the_check_of_the_later_turn_to_be_discarded() {
    let (bench, delay) = Bench::on_disk(settings(1), first_and_second_review());
    let mut talk = review_of_the_first_turn_comes_in_last(&bench, &delay, Err(Failure::new("timeout", "x"))).await;
    assert!(!bench.snapshot("task")["advice"]["items"].to_string().contains("第一轮评审"));
    let sent = bench.hook("task", rewrite(&mut talk, 2)).await;
    assert!(relayed(&sent).contains("第一轮评审 的下一步") && relayed(&sent).contains("第一轮评审 的返工"), "{sent}");
}

#[tokio::test]
async fn reviews_merged_after_the_next_turn_was_reviewed_do_not_take_its_place() {
    for edited in [3, 2] {
        let models = Scripted::new()
            .answer(1, Kind::Intake, follow_up())
            .answer(1, Kind::Quick, quick("claims_done", "on_track", "在做导入"))
            .answer(2, Kind::Quick, quick("claims_done", "on_track", "在做导入"))
            .answer(1, Kind::Review, reviewed_by("甲", "off_goal"))
            .answer(2, Kind::Review, reviewed_by("乙", "off_goal"))
            .fail(1, Kind::Synthesis, "timeout")
            .fail(2, Kind::Synthesis, "timeout");
        let bench = Bench::new(settings(2), models);
        let merged = |conclusion: &str| json!({ "groups": [], "next_step_ids": [], "rework_ids": ["R1"], "decision_ids": [], "reply_id": "", "uncertain": [], "verdict": "maybe_off", "conclusion": conclusion });
        let mut talk = Talk::new(&bench, "task");
        talk.turn("加断点续传", vec![said("改了三个索引。")]).await;
        let round = bench.snapshot("task")["reviews"]["items"][0]["id"].clone();
        talk.says("继续").await;
        bench.models.replace(1, Kind::Synthesis, Ok(merged("第二轮合并后的结论")));
        talk.answers(vec![said("好。")]).await;
        bench.models.replace(1, Kind::Synthesis, Ok(merged("第一轮合并后的结论")));
        bench.panel("convene", "task", json!({ "what": "resynthesize", "round_id": round })).await.unwrap();
        assert_eq!(bench.snapshot("task")["top"]["reason"], "第二轮合并后的结论");
        assert!(relayed(&talk.says("接着").await).contains("第二轮合并后的结论"));
        let sent = bench.hook("task", rewrite(&mut talk, edited)).await;
        let expected = if edited == 3 { "第二轮合并后的结论" } else { "第一轮合并后的结论" };
        assert!(relayed(&sent).contains(expected) && relayed(&sent).matches("的返工").count() == 1, "{edited}: {sent}");
    }
}

#[tokio::test]
async fn a_review_for_the_new_goal_is_resent_although_a_later_turn_was_reviewed_for_the_old_one() {
    let (bench, delay) = Bench::on_disk(settings(1), first_and_second_review());
    bench.models.replace(1, Kind::Answer, Ok(json!({"answer":"可以"})));
    let mut talk = Talk::new(&bench, "task");
    talk.says("加断点续传").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("task", talk.end(vec![said("加了游标表。")])).await;
    delay.wait().await;
    request_while_busy(&bench, "panel.ask", json!({"question":"方案对吗？"})).await;
    request_while_busy(&bench, "panel.convene", json!({})).await;
    bench.hook_only("task", talk.begin("接着做")).await;
    bench.hook_only("task", talk.end(vec![said("我把导入删了。")])).await;
    *lock(&delay.hold) = Some(Kind::Review);
    delay.release.notify_one();
    delay.wait().await;
    // Turn 2 is being reviewed for a goal that no longer holds: nothing of that is passed on.
    let args = json!({"token":bench.app.tokens.issue("task"),"goal":"导出每日报表"});
    bench.call("panel.edit_goal", json!({"host_thread_id":"task","args":args})).await.unwrap();
    calm(&bench);
    delay.release.notify_one();
    bench.app.settle().await;
    let first = talk.says("第三条").await;
    assert!(relayed(&first).contains("第一轮评审 的返工"), "{first}");
    let again = bench.hook("task", rewrite(&mut talk, 3)).await;
    assert!(relayed(&again).contains("第一轮评审 的返工"), "{again}");
}

#[tokio::test]
async fn a_pause_during_a_call_does_not_open_up_what_was_said_during_an_earlier_one() {
    for (hold, then) in [(Kind::Quick, Kind::Answer), (Kind::Quick, Kind::Review), (Kind::Intake, Kind::Proposal)] {
        let (bench, delay) = Bench::on_disk(settings(1), steady());
        let pause = |paused: bool| json!({"host_thread_id":"task","args":{"token":bench.app.tokens.issue("task"),"paused":paused}});
        let mut talk = Talk::new(&bench, "task");
        talk.turn("加断点续传", vec![said("先看代码。")]).await;
        bench.call("panel.pause", pause(true)).await.unwrap();
        talk.turn("暂停时说的话", vec![said("好。")]).await;
        bench.call("panel.pause", pause(false)).await.unwrap();
        bench.app.settle().await;
        bench.models.replace(1, Kind::Answer, Ok(json!({"answer":"可以"})));
        bench.models.replace(1, Kind::Quick, Ok(quick("claims_done", "off_goal", "说做完了")));
        bench.models.replace(1, Kind::Intake, Ok(and(new_task(), json!({"worth_planning": then == Kind::Proposal}))));
        bench.models.replace(1, Kind::Proposal, Ok(json!({"approach":"按批提交","summary":"按批提交","key_decisions":[],"steps":["a"],"risks":[]})));
        *lock(&delay.hold) = Some(hold);
        bench.hook_only("task", talk.begin("第三条")).await;
        if hold == Kind::Quick {
            bench.app.settle().await;
            bench.hook_only("task", talk.end(vec![said("第三条的回复")])).await;
        }
        delay.wait().await;
        if then == Kind::Answer {
            request_while_busy(&bench, "panel.ask", json!({"question":"方案对吗？"})).await;
            // The question comes before the pause, not in the same millisecond.
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        bench.call("panel.pause", pause(true)).await.unwrap();
        bench.call("panel.pause", pause(false)).await.unwrap();
        delay.release.notify_one();
        bench.app.settle().await;
        assert_eq!(bench.count(then), 1);
        assert!(lock(&bench.models.asked).iter().all(|(_, _, ask)| !ask.text().contains("暂停时说的话")), "{}", then.as_str());
        assert_eq!(bench.app.store.thread("task").unwrap().unwrap().send_from_turn, Some(4));
    }
}

/// 0.5.0 forgot the rows of discarded turns and left what had been found about them standing.
#[tokio::test]
async fn what_0_5_0_left_of_discarded_turns_does_not_hold_back_new_reviews() {
    let bench = Bench::new(settings(1), first_and_second_review());
    let mut talk = Talk::new(&bench, "task");
    let store = &bench.app.store;
    talk.says("加断点续传").await;
    let version = store.thread("task").unwrap().unwrap().state.goal_version();
    let left = store.add_round("task", s::ROUND_KIND_REVIEW, "completion", 9, version, "", now_ms()).unwrap();
    store.finish_round(left, s::ROUND_DONE, "旧的第九轮", &json!({}), now_ms()).unwrap();
    let old = NewAdvice { thread_id: "task", turn_number: 9, goal_version: version, round_id: Some(left), created_ms: now_ms(), ..Default::default() };
    for kind in [s::ADVICE_REWORK, s::ADVICE_CONCLUSION] {
        store.add_advice(&NewAdvice { kind, text: "旧的第九轮", ..old.clone() }).unwrap();
    }
    let question =
        NewDecision { thread_id: "task", round_id: Some(left), turn_number: 9, goal_version: version, question: "旧的第九轮？", ..Default::default() };
    store.add_decision(&question).unwrap();
    bench.models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "说做完了")));
    bench.models.replace(1, Kind::Review, Ok(reviewed_by("第一轮评审", "off_goal")));
    talk.answers(vec![said("做完了。")]).await;
    let snap = bench.snapshot("task");
    assert_eq!((&snap["top"]["verdict"], &snap["top"]["reason"]), (&json!("off_goal"), &json!("第一轮评审 的结论")));
    assert!(!snap["advice"].to_string().contains("旧的第九轮") && !snap["decisions"].to_string().contains("旧的第九轮"), "{snap}");
    let sent = talk.says("继续").await;
    let told = relayed(&sent);
    assert!(told.contains("第一轮评审 的结论") && told.contains("第一轮评审 的返工") && !told.contains("旧的第九轮"), "{told}");
}

/// The user settled a question, went back to before the message it came from, and changes the
/// answer then: a settled question does not go with its turn, and neither does a reopened one.
#[tokio::test]
async fn a_settled_question_can_still_be_changed_after_going_back() {
    for how in ["record", "draft"] {
        let models = steady();
        models.replace(1, Kind::Review, Ok(strict_review()));
        let bench = Bench::new(settings(1), models);
        let mut talk = Talk::new(&bench, "task");
        for words in ["加断点续传", "继续", "再继续"] {
            talk.turn(words, vec![said("我改了三个索引。")]).await;
        }
        bench.panel("convene", "task", json!({})).await.unwrap();
        let status = |bench: &Bench| bench.snapshot("task")["decisions"][0]["status"].clone();
        let id = bench.snapshot("task")["decisions"][0]["id"].clone();
        bench.panel("decide", "task", json!({"id": id, "how": how, "choice": 0})).await.unwrap();
        bench.hook("task", rewrite(&mut talk, 2)).await;
        assert_eq!(status(&bench), "recorded", "{how}");
        bench.panel("decide", "task", json!({"id": id, "how": "reopen"})).await.unwrap();
        talk.answers(vec![said("好。")]).await;
        assert_eq!(status(&bench), "pending", "{how}");
        bench.panel("decide", "task", json!({"id": id, "how": "record", "choice": 1})).await.unwrap();
    }
}
