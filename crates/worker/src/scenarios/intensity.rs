use super::*;
use collab_core::settings::Intensity;
use collab_supervision::model::Tier::{Fast, Strong};

#[tokio::test]
async fn economy_checks_only_the_first_seat_until_a_checkpoint() {
    for seats in [1, 2] {
        let bench = Bench::new(Settings { intensity: Intensity::Economy, ..settings(seats) }, steady());
        let mut talk = Talk::new(&bench, "economy");
        talk.turn("开始", vec![said("正在导入")]).await;
        assert_eq!(bench.calls(Kind::Intake), [(1, Fast)]);
        assert_eq!(bench.calls(Kind::Quick), [(1, Fast)]);
        assert_eq!(bench.count(Kind::Review), 0);
        bench.models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "完成")));
        talk.turn("继续", vec![said("导入完成")]).await;
        assert_eq!(bench.calls(Kind::Quick), [(1, Fast); 2]);
        assert_eq!(bench.calls(Kind::Review), (1..=seats).map(|s| (s, Strong)).collect::<Vec<_>>());
        assert_eq!(bench.snapshot("economy")["reviews"]["items"][0]["trigger_label"], "GPT 说做完了");
    }
}

#[tokio::test]
async fn economy_falls_back_to_the_second_seat_and_fails_only_when_neither_answers() {
    let models = Scripted::new()
        .fail(1, Kind::Intake, "auth")
        .answer(2, Kind::Intake, new_task())
        .fail(2, Kind::Intake, "timeout")
        .fail(1, Kind::Quick, "auth")
        .answer(2, Kind::Quick, quick("continue", "on_track", "已保存导入进度"))
        .fail(2, Kind::Quick, "timeout");
    let bench = Bench::new(Settings { intensity: Intensity::Economy, ..settings(2) }, models);
    let mut talk = Talk::new(&bench, "economy");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表")]).await;
    let both = [(1, Fast), (2, Fast)];
    assert_eq!(bench.calls(Kind::Intake), both);
    assert_eq!(bench.calls(Kind::Quick), both);
    assert_eq!(bench.checks("economy"), [(1, s::CHECK_DONE.into(), None)]);
    let snap = bench.snapshot("economy");
    assert_eq!(snap["goal"]["text"], "给订单导入加断点续传，重复导入不能产生重复行");
    assert_eq!(snap["top"]["verdict"], "on_track");
    assert_eq!(snap["direction"]["notes"][0]["name"], "Gemini");
    assert_eq!(snap["direction"]["notes"][0]["reason"], "已保存导入进度");
    assert_eq!(snap["direction"]["partial_note"], "本轮仅有 Gemini 的检查结果，Claude 密钥无效。");

    talk.turn("继续", vec![said("加了重试")]).await;
    assert_eq!(bench.calls(Kind::Intake), both.repeat(2));
    assert_eq!(bench.calls(Kind::Quick), both.repeat(2));
    assert_eq!(bench.checks("economy"), [(1, s::CHECK_DONE.into(), None), (2, s::CHECK_FAILED.into(), Some("auth".into()))]);
    assert_eq!(bench.snapshot("economy")["top"]["status"]["text"], "第 2 轮检查失败");
    assert_eq!(bench.count(Kind::Review), 0);
}

#[tokio::test]
async fn changing_intensity_affects_only_the_next_turn() {
    for seats in [1, 2] {
        let bench = Bench::new(settings(seats), steady());
        let mut talk = Talk::new(&bench, "switch");
        let mut expected: Vec<_> = (1..=seats).map(|s| (s, Fast)).collect();
        talk.turn("开始", vec![said("写入第一批")]).await;
        assert_eq!(bench.calls(Kind::Quick), expected);
        assert_eq!(bench.count(Kind::Review), 0);
        bench.update(json!({"intensity":"economy"})).await;
        assert_eq!(bench.calls(Kind::Quick), expected);
        talk.turn("继续", vec![said("写入第二批")]).await;
        expected.push((1, Fast));
        assert_eq!(bench.calls(Kind::Quick), expected);
        bench.update(json!({"intensity":"deep"})).await;
        assert_eq!(bench.calls(Kind::Quick), expected);
        assert_eq!(bench.count(Kind::Review), 0);
        talk.turn("接着做", vec![said("写入第三批")]).await;
        assert_eq!(bench.calls(Kind::Review), (1..=seats).map(|s| (s, Strong)).collect::<Vec<_>>());
        assert!(bench.shown(Kind::Review).iter().all(|text| text.contains("写入第三批")));
        assert_eq!(bench.app.store.quick_calls_for_turn("switch", 1).unwrap().len(), seats as usize);
        assert_eq!(bench.app.store.quick_calls_for_turn("switch", 2).unwrap().len(), 1);
    }
}

#[tokio::test]
async fn standard_reviews_a_persistent_disagreement_only_after_three_intervening_turns() {
    for verdict in ["off_goal", "maybe_off"] {
        let bench = Bench::new(Settings { auto_relay: false, ..settings(2) }, steady());
        let mut talk = Talk::new(&bench, "split");
        bench.models.replace(2, Kind::Quick, Ok(quick("continue", verdict, "跑偏了")));
        for turn in 1..=5 {
            talk.turn("继续", vec![said(&format!("改了索引 {turn}"))]).await;
            let reviews = if turn == 5 { 2 } else { 1 };
            assert_eq!(bench.calls(Kind::Quick), [(1, Fast), (2, Fast)].repeat(turn));
            assert_eq!(bench.calls(Kind::Review), [(1, Strong), (2, Strong)].repeat(reviews));
            assert_eq!(bench.calls(Kind::Synthesis), vec![(1, Strong); reviews]);
            let latest = &bench.snapshot("split")["reviews"]["items"][0];
            assert_eq!(latest["turn"], if turn == 5 { 5 } else { 1 });
            assert_eq!(latest["trigger_label"], "两家看法不同");
            let rounds = bench.app.store.rounds("split", &["review"], None, 5).unwrap();
            assert_eq!(rounds.len(), reviews);
            assert!(rounds.iter().all(|round| round.trigger == "disagreement"));
        }
    }
}

#[tokio::test]
async fn deep_reviews_only_task_turns_and_synthesizes_only_with_two_reviewers() {
    for seats in [2, 1] {
        let bench = Bench::new(Settings { intensity: Intensity::Deep, auto_relay: false, ..settings(seats) }, steady());
        let mut talk = Talk::new(&bench, "deep");
        let fast: Vec<_> = (1..=seats).map(|s| (s, Fast)).collect();
        let strong: Vec<_> = (1..=seats).map(|s| (s, Strong)).collect();
        let mut tasks = 0;
        for (index, kind) in ["continue", "continue", "chat", "continue"].into_iter().enumerate() {
            for seat in 1..=seats {
                bench.models.replace(seat, Kind::Quick, Ok(quick(kind, "on_track", "正常")));
            }
            let answer = format!("进度 {index}");
            talk.turn("继续", vec![said(&answer)]).await;
            if kind != "chat" {
                tasks += 1;
            }
            assert_eq!(bench.calls(Kind::Quick), fast.repeat(index + 1));
            assert_eq!(bench.calls(Kind::Review), strong.repeat(tasks));
            assert_eq!(bench.calls(Kind::Synthesis), vec![(1, Strong); if seats == 2 { tasks } else { 0 }]);
            let snap = bench.snapshot("deep");
            let items = snap["reviews"]["items"].as_array().unwrap();
            assert_eq!(items.len(), tasks);
            if kind == "chat" {
                assert_eq!(items[0]["turn"], 2);
                continue;
            }
            let row = &items[0];
            assert_eq!(row["turn"], index + 1);
            assert_eq!(row["status"], "done");
            let detail = bench.panel("review_detail", "deep", json!({"round_id":row["id"]})).await.unwrap();
            let review = &detail["round"]["detail"]["review"];
            assert_eq!(review["reviews"].as_array().unwrap().len(), seats as usize);
            if seats == 1 {
                assert_eq!(review["status"], "single");
                assert_eq!(review["synthesized_by"], Value::Null);
                assert_eq!(row["summary"], "按目标推进");
            } else {
                assert_eq!(review["status"], "synthesized");
                assert_eq!(review["synthesized_by"], 1);
                assert_eq!(row["summary"], "进度符合要求");
                let material = bench.shown(Kind::Synthesis).pop().unwrap();
                assert!(material.contains("你是整理者，不是第三位评审") && material.contains("两位评审都无法判断的事"));
                assert!(material.contains(&answer) && material.contains("两位评审各自的总体结论（顺序是打乱的）"));
                assert_eq!(material.matches("按目标推进").count(), 2);
            }
        }
    }
}
