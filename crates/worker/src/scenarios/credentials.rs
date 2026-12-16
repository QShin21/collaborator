use super::*;

#[tokio::test]
async fn saving_only_a_new_key_retries_just_the_latest_auth_failure_once() {
    let config = settings(1);
    let models = Scripted::new().answer(1, Kind::Intake, follow_up()).fail(1, Kind::Quick, "auth").fail(1, Kind::Quick, "auth").answer(
        1,
        Kind::Quick,
        quick("continue", "on_track", "密钥恢复后已检查"),
    );
    let bench = Bench::new(config.clone(), models);
    bench.keys(&[1]);
    let mut talk = Talk::new(&bench, "auth");
    talk.turn("第一条", vec![said("较早的回复")]).await;
    talk.turn("第二条", vec![said("最近的回复")]).await;
    assert_eq!(bench.checks("auth"), [(1, s::CHECK_FAILED.into(), Some("auth".into())), (2, s::CHECK_FAILED.into(), Some("auth".into()))]);
    assert_eq!(bench.snapshot("auth")["check_failed"]["note"], "Claude 暂时无法连接，本轮尚未完成检查。");
    let entries = json!([{"seat":1,"kind":"anthropic","base_url":"https://api.anthropic.com"}]);
    bench.app.creds.set(&collab_platform::creds::key_name(1), "replacement-key").unwrap();
    let view = bench.connect(entries.clone()).await;
    assert!(!view.to_string().contains("replacement-key"));
    assert_eq!(bench.app.store.settings().unwrap(), config);
    assert_eq!(bench.calls(Kind::Quick), [(1, Tier::Fast); 3]);
    assert_eq!(bench.shown(Kind::Quick)[2], bench.shown(Kind::Quick)[1]);
    assert_eq!(bench.count(Kind::Intake), 2);
    assert_eq!(bench.checks("auth"), [(1, s::CHECK_FAILED.into(), Some("auth".into())), (2, s::CHECK_DONE.into(), None)]);
    let snap = bench.snapshot("auth");
    assert_eq!(snap["top"]["reason"], "密钥恢复后已检查");
    assert_eq!(snap["check_failed"], Value::Null);
    bench.connect(entries).await;
    assert_eq!(bench.sent(), 5);
}

#[tokio::test]
async fn saving_a_key_skips_unrelated_failures_and_paused_threads() {
    let bench = Bench::new(settings(1), steady());
    bench.keys(&[1]);
    for (id, code) in [("stalled", "timeout"), ("private", "auth")] {
        bench.models.replace(1, Kind::Quick, Err(Failure::new(code, "")));
        Talk::new(&bench, id).turn("继续", vec![said("写入")]).await;
        assert_eq!(bench.checks(id)[0].2.as_deref(), Some(code));
    }
    bench.panel("pause", "private", json!({"paused":true})).await.unwrap();
    let before = bench.sent();
    bench.app.creds.set(&collab_platform::creds::key_name(1), "replacement-key").unwrap();
    bench.connect(json!([{"seat":1,"kind":"anthropic","base_url":"https://api.anthropic.com"}])).await;
    assert_eq!(bench.sent(), before);
    assert_eq!(bench.checks("private")[0].2.as_deref(), Some("auth"));
}
