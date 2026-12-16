use super::*;
use collab_core::settings::Intensity;
use collab_supervision::model::Tier::{Fast, Strong};

#[tokio::test]
async fn economy_checks_only_the_first_seat_until_a_checkpoint() {
    for seats in [1, 2] {
        let bench = Bench::new(Settings { intensity: Intensity::Economy, ..settings(seats) }, steady());
        let mut talk = Talk::new(&bench, "economy");
        talk.turn("开始", vec![said("正在导入")]).await;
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
async fn economy_does_not_spend_on_the_second_fast_model_when_the_first_fails() {
    let bench =
        Bench::new(Settings { intensity: Intensity::Economy, ..settings(2) }, Scripted::new().fail(1, Kind::Intake, "auth").fail(1, Kind::Quick, "auth"));
    Talk::new(&bench, "economy").turn("开始", vec![said("第一步")]).await;
    assert_eq!(bench.calls(Kind::Quick), [(1, Fast)]);
    assert_eq!(bench.calls(Kind::Intake), [(1, Fast)]);
    assert_eq!(bench.checks("economy"), [(1, s::CHECK_FAILED.into(), Some("auth".into()))]);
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
async fn standard_reviews_each_split_verdict_as_a_disagreement() {
    let bench = Bench::new(settings(2), steady());
    let mut talk = Talk::new(&bench, "split");
    for (i, verdict) in ["maybe_off", "maybe_off", "off_goal"].into_iter().enumerate() {
        bench.models.replace(2, Kind::Quick, Ok(quick("continue", verdict, "跑偏了")));
        talk.turn("继续", vec![said("改了索引")]).await;
        assert_eq!(bench.calls(Kind::Quick), [(1, Fast), (2, Fast)].repeat(i + 1));
        assert_eq!(bench.calls(Kind::Review), [(1, Strong), (2, Strong)].repeat(i + 1));
        assert_eq!(bench.calls(Kind::Synthesis), vec![(1, Strong); i + 1]);
        assert_eq!(bench.snapshot("split")["reviews"]["items"][0]["trigger_label"], "两家看法不同");
        assert_eq!(bench.app.store.rounds("split", &["review"], None, 1).unwrap()[0].trigger, "disagreement");
    }
}

#[tokio::test]
async fn deep_reviews_and_synthesizes_every_turn_even_with_one_reviewer() {
    for seats in [2, 1] {
        let bench = Bench::new(Settings { intensity: Intensity::Deep, auto_relay: false, ..settings(seats) }, steady());
        let mut talk = Talk::new(&bench, "deep");
        for (index, kind) in ["continue", "continue", "chat"].into_iter().enumerate() {
            for seat in 1..=seats {
                bench.models.replace(seat, Kind::Quick, Ok(quick(kind, "on_track", "正常")));
            }
            let answer = format!("进度 {index}");
            talk.turn("继续", vec![said(&answer)]).await;
            let expected: Vec<_> = (1..=seats).map(|s| (s, Strong)).collect();
            assert_eq!(bench.calls(Kind::Review), expected.repeat(index + 1));
            assert_eq!(bench.calls(Kind::Synthesis), vec![(1, Strong); index + 1]);
            let material = bench.shown(Kind::Synthesis).pop().unwrap();
            assert!(material.contains(&answer) && material.contains("按目标推进"));
            if seats == 1 {
                assert!(!material.contains("两位评审各自") && !material.contains("两位评审都无法判断"));
            }
            assert_eq!(bench.snapshot("deep")["reviews"]["items"][0]["summary"], "进度符合要求");
        }
    }
}

#[tokio::test]
async fn a_failed_single_seat_synthesis_keeps_the_original_review() {
    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Quick, quick("continue", "on_track", "正常"))
        .answer(1, Kind::Review, mild_review())
        .fail(1, Kind::Synthesis, "timeout");
    let bench = Bench::new(Settings { intensity: Intensity::Deep, ..settings(1) }, models);
    Talk::new(&bench, "single").turn("继续", vec![said("第一步")]).await;
    assert_eq!(bench.calls(Kind::Synthesis), [(1, Strong)]);
    let row = &bench.snapshot("single")["reviews"]["items"][0];
    assert_eq!(row["status"], "done");
    assert_eq!(row["summary"], "主线还在，但多做了别的");
    let detail = bench.panel("review_detail", "single", json!({"round_id":row["id"]})).await.unwrap();
    assert_eq!(detail["round"]["detail"]["review"]["status"], "single");
    assert_eq!(detail["calls"][1]["reason"], "连接超时");
}
