use super::*;
use Tier::{Fast, Strong};

#[tokio::test]
async fn moving_or_adding_a_seat_never_sends_to_it_before_confirmation() {
    for original in [1, 2] {
        let bench = Bench::new(settings(original), steady());
        bench.keys(&[1, 2]);
        let mut talk = Talk::new(&bench, "scope");
        talk.turn("导入订单", vec![said("写入")]).await;
        let baseline = bench.sent();
        assert_eq!(baseline, 1 + original as usize);
        bench.connect(json!([{"seat":2,"kind":"gemini","base_url":"https://moved.example"}])).await;
        if original == 1 {
            bench.update(json!({"supervisors":[{"seat":2,"fast_model":"gemini-4-hydrogen","strong_model":"gemini-4-carbon"}]})).await;
        }
        assert_eq!(bench.sent(), baseline);
        let snap = bench.snapshot("scope");
        assert_eq!(
            snap["banners"],
            json!([{"code":"consent_needed","seat":2,"text":"Gemini 的服务地址改过，确认发送范围之前不会向它发送对话。","action":"confirm_scope","action_label":"去确认"}])
        );
        bench.models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "完成")));
        talk.turn("检查", vec![said("完成")]).await;
        assert_eq!(
            &lock(&bench.models.asked)[baseline..].iter().map(|(s, t, a)| (*s, *t, a.kind)).collect::<Vec<_>>(),
            &[(1, Fast, Kind::Intake), (1, Fast, Kind::Quick), (1, Strong, Kind::Review)]
        );
        bench.update(json!({"consent_seat":2})).await;
        assert_eq!(bench.sent(), baseline + 3);
        assert_eq!(bench.snapshot("scope")["banners"], json!([]));
        talk.turn("复查", vec![said("重新验证")]).await;
        assert_eq!(bench.calls(Kind::Review), [(1, Strong), (1, Strong), (2, Strong)]);
        assert_eq!(bench.calls(Kind::Quick).last(), Some(&(2, Fast)));
        assert!(bench.shown(Kind::Review).last().unwrap().contains("重新验证"));
    }
}

#[tokio::test]
async fn removing_an_exclusion_only_sends_prior_material_on_explicit_backfill() {
    for backfill in [false, true] {
        let bench = Bench::new(settings(1), steady());
        let mut talk = Talk::new(&bench, "private");
        talk.turn("订单导入", vec![said("准备")]).await;
        let before = bench.sent();
        let reads = bench.history.reads.load(Ordering::Relaxed);
        bench.update(json!({"excluded_dirs":["/work"]})).await;
        talk.turn("保密需求", vec![said("保密回复")]).await;
        let snap = bench.snapshot("private");
        assert_eq!(snap["scope"], "excluded");
        assert_eq!(snap["scope_note"], "这个项目在“不监督的项目”里，Collaborator 没有读取这条对话。");
        assert_eq!(bench.history.reads.load(Ordering::Relaxed), reads);
        assert_eq!(bench.sent(), before);
        assert_eq!(bench.panel("convene", "private", json!({})).await.unwrap_err().code, "excluded");
        assert_eq!(bench.sent(), before);
        let patch = if backfill { json!({"excluded_dirs":[],"backfill_excluded":true}) } else { json!({"excluded_dirs":[]}) };
        bench.update(patch).await;
        assert_eq!(bench.sent(), before + if backfill { 2 } else { 0 });
        assert_eq!(bench.snapshot("private")["send_from_turn"], if backfill { 1 } else { 3 });
        if backfill {
            assert_eq!(bench.checks("private")[1], (2, s::CHECK_DONE.into(), None));
            assert!(bench.shown(Kind::Quick)[1].contains("保密回复"));
        }
        talk.turn("普通需求", vec![said("普通回复")]).await;
        assert_eq!(bench.count(Kind::Quick), if backfill { 3 } else { 2 });
        let text = bench.shown(Kind::Quick).pop().unwrap();
        assert!(text.contains("普通回复"));
        assert_eq!(text.contains("保密需求"), backfill);
        assert_eq!(text.contains("保密回复"), backfill);
        if !backfill {
            assert!(lock(&bench.models.asked).iter().all(|(_, _, ask)| !ask.text().contains("保密")));
        }
    }
}

#[tokio::test]
async fn a_subagent_envelope_is_discarded_and_its_history_explains_why() {
    let bench = Bench::new(settings(2), steady());
    let mut talk = Talk::new(&bench, "child");
    talk.origin = ThreadOrigin::SubAgent;
    let event = talk.begin("只供子任务使用");
    for (agent, session) in [(Some("child"), "child"), (None, "parent")] {
        let envelope = HookEnvelope {
            thread_id: "child".into(),
            session_id: Some(session.into()),
            agent_id: agent.map(str::to_owned),
            received_at_ms: now_ms(),
            delivery: Delivery::McpTool,
            event: event.clone(),
        };
        let answer = bench.call("hook", json!({"envelope":envelope})).await.unwrap();
        bench.app.settle().await;
        assert_eq!(answer, json!({"output":{}}));
        assert_eq!(bench.app.store.thread_count().unwrap(), 0);
        assert_eq!(bench.sent(), 0);
    }
    // A host session may also be opened without an agent id. Its history identifies the origin.
    bench.hook("child", HookEvent::SessionStart { source: "resume".into(), cwd: talk.cwd.clone(), model: None, transcript_path: None }).await;
    talk.answers(vec![said("子任务结束")]).await;
    let snap = bench.snapshot("child");
    assert_eq!(snap["scope"], "sub_agent");
    assert_eq!(snap["scope_note"], "这是 GPT 自己开的子任务，不单独监督。");
    assert_eq!(bench.sent(), 0);
}

#[tokio::test]
async fn cloud_coordinated_conversations_are_neither_read_nor_sent() {
    let bench = Bench::new(settings(2), steady());
    let mut talk = Talk::new(&bench, "cloud");
    // Cloud coordination is a stored thread fact, not a field of HookEnvelope.
    bench.app.store.touch_thread(&collab_storage::ThreadSeed { thread_id: "cloud", now_ms: now_ms(), ..Default::default() }).unwrap();
    bench.app.store.update_extra("cloud", |extra| extra.cloud = true).unwrap();
    talk.turn("云端需求", vec![said("云端回复")]).await;
    let snap = bench.snapshot("cloud");
    assert_eq!(snap["scope"], "cloud");
    assert_eq!(snap["scope_note"], "这条对话由云端协调，暂不支持监督。请换一条在本机运行的对话。");
    assert_eq!(bench.panel("convene", "cloud", json!({})).await.unwrap_err().code, "cloud");
    assert_eq!(bench.sent(), 0);
    assert_eq!(bench.history.reads.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn retention_removes_only_conversations_idle_longer_than_the_limit() {
    let bench = Bench::new(Settings { retention_days: 2, periodic_review_turns: 1, ..settings(1) }, steady());
    for id in ["old", "boundary", "recent"] {
        Talk::new(&bench, id).turn("开始", vec![said("写入")]).await;
    }
    let store = &bench.app.store;
    let cutoff = store.thread("boundary").unwrap().unwrap().last_event_ms;
    let cost = store.spend_thread("recent").unwrap();
    assert!(cost > 0.0);
    assert!(store.thread("old").unwrap().unwrap().last_event_ms < cutoff);
    let before = bench.sent();
    crate::apply_retention(&bench.app, cutoff + 2 * 86_400_000);
    assert!(store.thread("old").unwrap().is_none());
    assert_eq!(store.event_count("old").unwrap(), 0);
    assert!(store.turns("old").unwrap().is_empty());
    assert_eq!(store.spend_thread("old").unwrap(), 0.0);
    assert_eq!(store.round_count("old", &["review"]).unwrap(), 0);
    for id in ["boundary", "recent"] {
        assert_eq!(store.event_count(id).unwrap(), 2);
        assert_eq!(store.turns(id).unwrap().len(), 1);
        assert_eq!(store.spend_thread(id).unwrap(), cost);
        assert_eq!(store.round_count(id, &["review"]).unwrap(), 1);
    }
    assert_eq!(bench.sent(), before);
}

#[tokio::test]
async fn excluding_a_project_during_a_check_prevents_follow_up_requests() {
    let (bench, delay) = Bench::on_disk(settings(2), steady());
    let mut talk = Talk::new(&bench, "race");
    bench.models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "完成")));
    talk.says("继续").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    bench.hook_only("race", talk.end(vec![said("完成")])).await;
    delay.wait().await;
    let before = bench.sent();
    bench.call("home.settings_update", json!({"args":{"patch":{"excluded_dirs":["/work"]}}})).await.unwrap();
    assert_eq!(bench.snapshot("race")["scope"], "excluded");
    delay.release.notify_one();
    bench.app.settle().await;
    assert_eq!(bench.sent(), before);
    assert_eq!(bench.count(Kind::Review), 0);
}
