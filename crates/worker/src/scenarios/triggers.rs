use super::*;
use Tier::Strong;

fn checkpoint(bench: &Bench, trigger: &str, label: &str, turn: u32) -> Value {
    let snap = bench.snapshot("task");
    assert_eq!(snap["reviews"]["count"], 1);
    let row = &snap["reviews"]["items"][0];
    assert_eq!(row["trigger"], trigger);
    assert_eq!(row["trigger_label"], label);
    assert_eq!(row["turn"], turn);
    assert_eq!(row["goal_version"], 1);
    let round = bench.app.store.round(row["id"].as_i64().unwrap()).unwrap().unwrap();
    assert_eq!(round.thread_id, "task");
    assert_eq!(round.status, s::ROUND_DONE);
    round.detail
}

#[tokio::test]
async fn independent_plans_are_blind_even_when_the_assistants_plan_is_already_in_history() {
    let mut models = Scripted::new().answer(1, Kind::Intake, and(new_task(), json!({"worth_planning":true})));
    for (seat, choice) in [(1, "游标文件"), (2, "持久队列")] {
        models = models.answer(seat, Kind::Quick, quick("plan_proposed", "on_track", "换方案")).answer(
            seat,
            Kind::Proposal,
            json!({"approach":choice,"points":[{"question":"如何记录进度","choice":choice,"why":"重启后可恢复"}]}),
        );
    }
    let models = models.script(1, Kind::Compare, |ask| {
        Ok(json!({"points":[{
            "question":"如何记录进度","point_ids":numbers(&ask.blocks[0].text,'P'),"gpt":"保存在内存","recommendation":"用游标文件","reason":"重启后可恢复"
        }]}))
    });
    let bench = Bench::new(settings(2), models);
    let mut talk = Talk::new(&bench, "task");
    let begin = talk.begin("给订单导入加断点续传");
    let end = talk.end(vec![said("我换个方案，保存在内存")]);
    bench.hook_only("task", begin).await;
    bench.hook("task", end).await;
    assert_eq!(bench.calls(Kind::Proposal), [(1, Strong), (2, Strong)]);
    for request in bench.shown(Kind::Proposal) {
        assert!(request.contains("给订单导入加断点续传") && request.contains("不改现有表结构"));
        for private in ["保存在内存", "游标文件", "持久队列"] {
            assert!(!request.contains(private), "{request}");
        }
    }
    assert_eq!(bench.count(Kind::Review), 0);
    assert_eq!(bench.calls(Kind::Compare), [(1, Strong)]);
    let request = &bench.shown(Kind::Compare)[0];
    for item in ["保存在内存", "游标文件", "持久队列", "如何记录进度"] {
        assert!(request.contains(item), "{request}");
    }
    let detail = checkpoint(&bench, "plan", "方案对比", 1);
    let point = &detail["compared"]["points"][0];
    assert_eq!(point["point_ids"].as_array().unwrap().len(), 2);
    assert_eq!(point["recommendation"], "用游标文件");
    assert_eq!(point["gpt"], "保存在内存");
}

#[tokio::test]
async fn a_question_takes_priority_over_drift_escalation_and_the_periodic_review() {
    let mut models = Scripted::new().answer(1, Kind::Intake, new_task());
    for (seat, reply) in [(1, "请选择回滚"), (2, "失败的订单单独重跑")] {
        models = models
            .answer(seat, Kind::Quick, and(quick("question_to_user", "maybe_off", "问题不明确"), json!({"escalate":{"needed":true,"reason":"风险高"}})))
            .answer(seat, Kind::Review, json!({"summary":reply,"reply_for_user":reply}));
    }
    let models = models.script(1, Kind::Synthesis, |ask| {
        let listing = &ask.blocks[0].text;
        let id = listing.lines().find(|l| l.starts_with("- U") && l.contains("请选择回滚")).unwrap();
        Ok(json!({"reply_id":numbers(id,'U')[0],"verdict":"on_track","conclusion":"回滚更稳妥"}))
    });
    let bench = Bench::new(Settings { periodic_review_turns: 1, ..settings(2) }, models);
    Talk::new(&bench, "task").turn("继续导入", vec![said("回滚还是重试？")]).await;
    assert_eq!(bench.calls(Kind::Review), [(1, Strong), (2, Strong)]);
    for text in bench.shown(Kind::Review) {
        assert!(text.contains("回滚还是重试？") && text.contains("GPT 在问用户，等用户回答（第 1 轮之后）") && text.contains("换作你会怎么答"));
    }
    assert_eq!(bench.calls(Kind::Synthesis), [(1, Strong)]);
    let detail = checkpoint(&bench, "question", "GPT 在问你", 1);
    let review = &detail["review"];
    assert_eq!(review["reviews"][0]["review"]["reply_for_user"], "请选择回滚");
    assert_eq!(review["reviews"][1]["review"]["reply_for_user"], "失败的订单单独重跑");
    assert_eq!(review["merged"]["reply_for_user"], "请选择回滚");
}

#[tokio::test]
async fn a_completion_claim_is_checked_against_acceptance_and_failed_evidence() {
    let bench = Bench::new(settings(1), steady());
    bench.models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "宣称已完成")));
    bench.models.replace(1, Kind::Review, Ok(json!({"summary":"验收失败","rework":["修复重跑产生的重复行"]})));
    Talk::new(&bench, "task").turn("完成订单导入", vec![ran("cargo test import", 101, "duplicate rows found"), said("功能已全部完成")]).await;
    checkpoint(&bench, "completion", "GPT 说做完了", 1);
    assert_eq!(bench.calls(Kind::Review), [(1, Strong)]);
    for text in ["给订单导入加断点续传", "中断后重跑不产生重复行", "duplicate rows found", "GPT 说做完了（第 1 轮之后）", "对照验收标准逐条找证据"]
    {
        assert!(bench.shown(Kind::Review)[0].contains(text), "{text}");
    }
    assert_eq!(bench.snapshot("task")["advice"]["rework"][0]["text"], "修复重跑产生的重复行");
}

#[tokio::test]
async fn repeated_failures_and_repeated_exchanges_reach_both_checks_and_reviews() {
    for failed in [true, false] {
        let bench = Bench::new(settings(1), steady());
        let mut talk = Talk::new(&bench, "task");
        let (turn, hints) = if failed {
            for _ in 0..3 {
                talk.turn("继续", vec![ran("cargo test import", 101, "broken cursor"), said("失败")]).await;
            }
            (3, vec!["同一条命令带着同样的报错失败了 3 次（第 1、2、3 轮）：cargo test import"])
        } else {
            for suffix in ["。", "！"] {
                talk.turn(
                    &format!("请重新检查订单导入的游标是否正确保存{suffix}"),
                    vec![said(&format!("我将重新检查订单导入进度并核对游标保存的时机{suffix}"))],
                )
                .await;
            }
            (2, vec!["GPT 这一轮的回答和第 1 轮的几乎一样", "用户这一轮说的话和第 1 轮的几乎一样，可能是在重复提同一个要求"])
        };
        checkpoint(&bench, "looping", "可能在打转", turn);
        assert_eq!(bench.calls(Kind::Review), [(1, Strong)]);
        for hint in hints {
            for kind in [Kind::Quick, Kind::Review] {
                assert!(bench.shown(kind).last().unwrap().contains(hint), "{hint}");
            }
        }
    }
}

#[tokio::test]
async fn plan_drift_compaction_and_a_second_seat_escalation_each_start_one_review() {
    for (trigger, label, cause) in [
        ("plan", "GPT 提了方案", "GPT 提了方案或换了做法"),
        ("drift", "可能偏离目标", "对话可能偏离了目标"),
        ("post_compact", "上下文压缩之后", "GPT 的上下文刚被压缩过"),
        ("escalated", "监督方要求细看", "快速检查认为这一轮需要仔细看"),
    ] {
        let bench = Bench::new(settings(2), steady());
        let mut talk = Talk::new(&bench, "task");
        let mut items = vec![said("改用新的索引")];
        talk.says("继续导入").await;
        match trigger {
            "plan" => bench.models.replace(1, Kind::Quick, Ok(quick("plan_proposed", "on_track", "改用索引"))),
            "drift" => {
                for seat in [1, 2] {
                    bench.models.replace(seat, Kind::Quick, Ok(quick("continue", "off_goal", "偏离导入任务")));
                }
            }
            "post_compact" => {
                items.push(Item::Compaction { id: item_id() });
                bench.hook("task", HookEvent::PostCompact { turn_id: Some(talk.turn_id()), trigger: Some("auto".into()) }).await;
                assert_eq!(bench.count(Kind::Review), 0);
            }
            _ => {
                bench.models.replace(2, Kind::Quick, Ok(and(quick("continue", "on_track", "正常"), json!({"escalate":{"needed":true,"reason":"迁移不可逆"}}))))
            }
        }
        talk.answers(items).await;
        checkpoint(&bench, trigger, label, 1);
        assert_eq!(bench.calls(Kind::Review), [(1, Strong), (2, Strong)]);
        for (seat, _, ask) in bench.models.requests(Kind::Review) {
            let text = ask.text();
            assert!(text.contains(&format!("{cause}（第 1 轮之后）")) && text.contains("改用新的索引"));
            assert_eq!(text.contains("迁移不可逆"), trigger == "escalated" && seat == 2);
            if trigger == "post_compact" {
                let hint = "GPT 的上下文在这一轮被压缩过，较早的对话它可能已经看不到原文";
                assert!(text.contains(hint) && bench.shown(Kind::Quick).iter().all(|q| q.contains(hint)));
            }
        }
    }
}

#[tokio::test]
async fn synthesis_sees_numbered_claims_in_both_orders_without_seat_or_model_names() {
    let bench = Bench::new(Settings { auto_relay: false, periodic_review_turns: 1, ..settings(2) }, steady());
    for (seat, claim) in [(1, "游标回退"), (2, "重复订单")] {
        bench.models.replace(seat, Kind::Review, Ok(json!({"summary":claim,"claims":[{"text":claim}]})));
    }
    let mut talk = Talk::new(&bench, "blind");
    for _ in 0..10 {
        talk.turn("继续", vec![said("正在测试")]).await;
    }
    assert_eq!(bench.calls(Kind::Synthesis), [(1, Strong); 10]);
    let mut first = std::collections::HashSet::new();
    for request in bench.shown(Kind::Synthesis) {
        let text = request.to_lowercase();
        for private in ["claude", "anthropic", "gemini", "google", "model-1", "model-2", "监督方 1", "监督方 2"] {
            assert!(!text.contains(private), "{private}");
        }
        assert_eq!(numbers(&request, 'C'), ["C1", "C2"]);
        let one = request.lines().find(|line| line.starts_with("- C1")).unwrap();
        let two = request.lines().find(|line| line.starts_with("- C2")).unwrap();
        for claim in ["游标回退", "重复订单"] {
            assert_ne!(one.contains(claim), two.contains(claim));
        }
        first.insert(one.contains("游标回退"));
    }
    assert_eq!(first.len(), 2);
}

#[tokio::test]
async fn a_partial_review_identifies_the_missing_seat_and_a_failed_review_explains_both() {
    for both in [false, true] {
        let bench = Bench::new(settings(2), steady());
        bench.models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "完成")));
        bench.models.replace(2, Kind::Review, Err(Failure::new("timeout", "")));
        if both {
            bench.models.replace(1, Kind::Review, Err(Failure::new("auth", "")));
        }
        Talk::new(&bench, "task").turn("继续", vec![said("完成")]).await;
        assert_eq!(bench.calls(Kind::Review), [(1, Strong), (2, Strong)]);
        assert_eq!(bench.count(Kind::Synthesis), 0);
        let snap = bench.snapshot("task");
        let row = &snap["reviews"]["items"][0];
        let detail = bench.panel("review_detail", "task", json!({"round_id":row["id"]})).await.unwrap();
        assert_eq!(detail["calls"][1]["name"], "Gemini");
        assert_eq!(detail["calls"][1]["reason"], "连接超时");
        if both {
            assert_eq!(row["status"], "failed");
            assert_eq!(row["summary"], "Claude：密钥无效；Gemini：连接超时");
            assert_eq!(
                detail["round"]["detail"]["failed"],
                json!([{"seat":1,"code":"auth","reason":"密钥无效"},{"seat":2,"code":"timeout","reason":"连接超时"}])
            );
        } else {
            assert_eq!(row["status"], "partial");
            assert_eq!(row["summary"], "按目标推进");
            let review = &detail["round"]["detail"]["review"];
            assert_eq!(review["reviews"].as_array().unwrap().len(), 1);
            assert_eq!(review["reviews"][0]["seat"], 1);
            assert_eq!(review["failed"], json!([{"seat":2,"code":"timeout"}]));
            assert_eq!(detail["calls"][0]["name"], "Claude");
        }
    }
}

#[tokio::test]
async fn a_late_review_stays_with_its_turn_and_goal() {
    for edit in [false, true] {
        let (bench, delay) = Bench::on_disk(settings(1), steady());
        bench.models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "完成")));
        bench.models.replace(1, Kind::Review, Ok(strict_review()));
        *lock(&delay.hold) = Some(Kind::Review);
        let mut talk = Talk::new(&bench, "task");
        talk.says("完成订单导入").await;
        bench.hook_only("task", talk.end(vec![said("改了三个索引")])).await;
        delay.wait().await;
        let snap = bench.snapshot("task");
        assert_eq!(snap["activity"]["working_on"], "reviewing:1");
        let id = snap["reviews"]["items"][0]["id"].as_i64().unwrap();
        assert_eq!(snap["reviews"]["items"][0]["status"], "running");
        bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "新的进展")));
        if edit {
            let args = json!({"token":bench.app.tokens.issue("task"),"goal":"改为只导出订单"});
            let edited = bench.call("panel.edit_goal", json!({"host_thread_id":"task","args":args})).await.unwrap();
            assert_eq!(edited["goal_version"], 2);
        } else {
            bench.hook_only("task", talk.begin("继续")).await;
            bench.hook_only("task", talk.end(vec![said("已经回到主线")])).await;
        }
        delay.release.notify_one();
        bench.app.settle().await;
        let round = bench.app.store.round(id).unwrap().unwrap();
        assert_eq!((round.thread_id.as_str(), round.turn_number, round.goal_version, round.status.as_str()), ("task", 1, 1, "done"));
        assert_eq!(round.detail["review"]["merged"]["decisions"][0]["question"], "索引的改动要不要保留？");
        let snap = bench.snapshot("task");
        assert_eq!(snap["top"]["turn"], if edit { 1 } else { 2 });
        assert_eq!(snap["top"]["reason"], "新的进展");
        assert_eq!(snap["top"]["from_review"], Value::Null);
        if edit {
            assert_eq!(snap["goal_version"], 2);
            assert_eq!(snap["decisions"], json!([]));
            assert_eq!(snap["advice"]["items"], json!([]));
            assert_eq!(snap["advice"]["rework"], json!([]));
            assert!(bench.app.store.live_advice("task").unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn the_compaction_hook_alone_is_enough_when_history_omits_the_marker() {
    for turn_id in [Some("turn-1".to_string()), None] {
        let bench = Bench::new(settings(1), steady());
        let mut talk = Talk::new(&bench, "task");
        talk.says("继续").await;
        bench.hook("task", HookEvent::PostCompact { turn_id, trigger: Some("auto".into()) }).await;
        talk.answers(vec![said("接着导入")]).await;
        checkpoint(&bench, "post_compact", "上下文压缩之后", 1);
        for kind in [Kind::Quick, Kind::Review] {
            assert!(bench.shown(kind)[0].contains("GPT 的上下文在这一轮被压缩过，较早的对话它可能已经看不到原文"));
        }
        talk.turn("继续", vec![said("下一步")]).await;
        assert!(!bench.shown(Kind::Quick)[1].contains("GPT 的上下文在这一轮被压缩过"));
    }
}

#[tokio::test]
async fn a_goal_edit_marks_previous_advice_and_pending_choices_stale_until_rechecked() {
    let (bench, delay) = Bench::on_disk(settings(1), steady());
    bench.models.replace(1, Kind::Quick, Ok(quick("claims_done", "on_track", "完成")));
    bench.models.replace(1, Kind::Review, Ok(strict_review()));
    Talk::new(&bench, "task").turn("继续", vec![said("完成")]).await;
    let snap = bench.snapshot("task");
    assert_eq!(snap["advice"]["items"][0]["stale"], false);
    assert_eq!(snap["decisions"][0]["stale"], false);
    *lock(&delay.hold) = Some(Kind::Quick);
    let args = json!({"token":bench.app.tokens.issue("task"),"goal":"只导出订单"});
    bench.call("panel.edit_goal", json!({"host_thread_id":"task","args":args})).await.unwrap();
    delay.wait().await;
    let snap = bench.snapshot("task");
    assert_eq!(snap["advice"]["items"][0]["stale"], true);
    assert_eq!(snap["advice"]["rework"][0]["stale"], true);
    assert_eq!(snap["decisions"][0]["stale"], true);
    delay.release.notify_one();
    bench.app.settle().await;
    assert_eq!(bench.snapshot("task")["decisions"], json!([]));
}
