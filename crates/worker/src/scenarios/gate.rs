use super::*;

fn blocking() -> Scripted {
    let models = steady();
    models.replace(1, Kind::Quick, Ok(and(quick("continue", "on_track", "还要验证"), json!({"blocking":["测试仍然失败"]}))));
    models
}

async fn blocked(talk: &mut Talk<'_>) {
    let (_, stop) = talk.turn("继续测试", vec![said("可以结束了")]).await;
    assert_eq!(stop, json!({"output":{},"gate_wait_ms":60000}));
    let decision = talk.bench.call("gate_wait", json!({"thread_id":talk.id,"turn_id":talk.turn_id(),"wait_ms":5})).await.unwrap();
    assert_eq!(decision["block_reason"], "独立评审认为这一轮还不能结束：\n1. 测试仍然失败。\n请先处理上面的问题再结束。如果你认为评审有误，说明理由后继续。");
    let again = talk.answers(vec![said("再试一次")]).await;
    assert_eq!(again, json!({"output":{}}), "the host did not set stop_hook_active");
    assert_eq!(talk.bench.snapshot(&talk.id)["activity"]["gate"]["text"], "本轮已自动返工一次，不再继续拦截。");
}

#[tokio::test]
async fn six_blocks_per_hour_are_per_thread_and_the_same_turn_never_blocks_twice() {
    let bench = Bench::new(Settings { auto_gate: true, ..settings(1) }, blocking());
    let mut talk = Talk::new(&bench, "gated");
    for count in 1..=6 {
        blocked(&mut talk).await;
        assert_eq!(bench.app.store.round_count("gated", &["gate"]).unwrap(), count);
    }
    let (_, free) = talk.turn("再测", vec![said("结束")]).await;
    assert_eq!(free, json!({"output":{}}));
    assert_eq!(bench.snapshot("gated")["activity"]["gate"], Value::Null);
    assert_eq!(bench.app.store.round_count("gated", &["gate"]).unwrap(), 6);
    blocked(&mut Talk::new(&bench, "another")).await;
    bench.app.store.update_extra("gated", |extra| extra.gate_blocks_ms[0] = now_ms() - 3_600_001).unwrap();
    blocked(&mut talk).await;
    let rows = bench.app.store.rounds("gated", &["gate"], None, 10).unwrap();
    assert_eq!(rows.iter().map(|r| r.turn_number).collect::<Vec<_>>(), [8, 6, 5, 4, 3, 2, 1]);
}

#[tokio::test]
async fn disabled_paused_excluded_unapproved_and_capped_turns_never_wait() {
    for condition in ["disabled", "paused", "excluded", "unapproved", "capped", "daily"] {
        let bench = Bench::new(Settings { auto_gate: condition != "disabled", ..settings(1) }, blocking());
        let mut talk = Talk::new(&bench, "free");
        talk.says("开始测试").await;
        match condition {
            "paused" => {
                bench.panel("pause", "free", json!({"paused":true})).await.unwrap();
            }
            "excluded" => {
                bench.update(json!({"excluded_dirs":["/work"]})).await;
            }
            "unapproved" => {
                bench.update(json!({"consent":{"agree":false}})).await;
            }
            "capped" | "daily" => {
                let spent = bench.app.store.spend_thread("free").unwrap();
                assert!(spent > 0.0);
                let key = if condition == "daily" { "daily_budget_usd" } else { "thread_budget_usd" };
                bench.update(json!({(key):spent})).await;
            }
            _ => {}
        }
        let stop = talk.answers(vec![said("完成")]).await;
        assert!(stop.get("gate_wait_ms").is_none(), "{condition} {stop}");
        assert!(stop["output"].get("block_reason").is_none());
        assert_eq!(bench.count(Kind::Quick), usize::from(condition == "disabled"));
        assert_eq!(bench.app.store.round_count("free", &["gate"]).unwrap(), 0);
        if matches!(condition, "capped" | "daily") {
            let why = if condition == "daily" { "budget_daily" } else { "budget_thread" };
            assert_eq!(bench.checks("free"), [(1, s::CHECK_SKIPPED.into(), Some(why.into()))]);
        }
    }
}

#[tokio::test]
async fn pausing_while_the_gate_waits_releases_the_turn() {
    let (bench, delay) = Bench::on_disk(Settings { auto_gate: true, ..settings(1) }, blocking());
    let mut talk = Talk::new(&bench, "gate");
    talk.says("继续").await;
    *lock(&delay.hold) = Some(Kind::Quick);
    let answer = bench.hook_only("gate", talk.end(vec![said("结束")])).await;
    assert_eq!(answer["gate_wait_ms"], 60000);
    delay.wait().await;
    let args = json!({"token":bench.app.tokens.issue("gate"),"paused":true});
    bench.call("panel.pause", json!({"host_thread_id":"gate","args":args})).await.unwrap();
    delay.release.notify_one();
    bench.app.settle().await;
    let result = bench.call("gate_wait", json!({"thread_id":"gate","turn_id":talk.turn_id(),"wait_ms":5})).await.unwrap();
    assert!(result.get("block_reason").is_none(), "{result}");
    assert_eq!(bench.app.store.round_count("gate", &["gate"]).unwrap(), 0);
    assert_eq!(bench.snapshot("gate")["activity"]["gate"], Value::Null);
}
