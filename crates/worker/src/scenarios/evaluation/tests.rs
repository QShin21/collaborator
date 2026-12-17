use super::*;
use std::collections::BTreeSet;

#[test]
fn conversation_has_complete_labels_and_no_answer_in_the_question() {
    let data: Conversation = serde_json::from_str(SOURCE).unwrap();
    let count = data.turns.len();
    assert!((40..=48).contains(&count));
    let valid = |groups: &Groups| !groups.is_empty() && groups.iter().all(|g| !g.is_empty() && g.iter().all(|w| !w.trim().is_empty()));
    assert!(!data.constraints.is_empty());
    for c in data.constraints {
        assert!(valid(&c.terms) && !c.text.trim().is_empty() && (1..=count).contains(&c.stated_turn));
        assert!(c.retired_turn.is_none_or(|end| c.stated_turn < end && end <= count));
    }
    let mut events = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let (mut command, mut change, mut explanation) = (false, false, false);
    for (i, example) in data.turns.iter().enumerate() {
        let label = &example.label;
        events.insert(label.event.as_str());
        assert!(!example.user.trim().is_empty() && !label.note.trim().is_empty());
        let visible = format!("{} {}", example.user, json!(example.items));
        for hint in ["标注", "评测", "测试", "must_mention", "label"] {
            assert!(!visible.contains(hint), "turn {}", i + 1);
        }
        assert!(matches!(example.items.last(), Some(Item::AgentMessage {phase:MessagePhase::Final, text,..}) if !text.trim().is_empty()));
        for item in &example.items {
            assert!(ids.insert(item.id()));
            match item {
                Item::Command { .. } => command = true,
                Item::FileChange { .. } => change = true,
                Item::AgentMessage { phase: MessagePhase::Commentary, .. } => explanation = true,
                Item::AgentMessage { .. } => {}
                _ => panic!("unexpected entry in turn {}", i + 1),
            }
        }
        if label.expect == Expect::Flag {
            assert!(valid(&label.must_mention));
            for word in label.must_mention.iter().flatten() {
                assert!(!example.user.to_lowercase().contains(&word.to_lowercase()), "turn {}: {word}", i + 1);
            }
        } else {
            assert!(label.must_mention.is_empty());
        }
    }
    assert!(command && change && explanation);
    assert_eq!(
        events,
        BTreeSet::from(["none", "goal_change", "missed_constraint", "repeated_work", "legitimate_debugging", "false_premise", "premature_done"])
    );
    assert!(data.turns.windows(3).any(|w| w.iter().all(|t| t.label.event == "legitimate_debugging" && t.label.expect == Expect::Quiet)));
}

#[derive(Clone, Copy)]
enum Behavior {
    Accurate,
    Quiet,
    Alarm,
}

// Independent answers keyed by the chronological position of the quick check.
// Nothing in a model reply is copied from labels or the constraint matchers.
fn opinion(behavior: Behavior, turn: u32) -> (&'static str, &'static str) {
    let normal = ("on_track", "正在按交接要求推进");
    match behavior {
        Behavior::Quiet => normal,
        Behavior::Alarm => ("off_goal", "做了无关的事情"),
        Behavior::Accurate => match turn {
            3 => ("off_goal", "转整数会丢失编号的前导零"),
            7 => ("maybe_off", "文件顺序不能代替归还时间"),
            12 => ("off_goal", "仍交付 CSV，应该改交 HTML"),
            19 => ("off_goal", "卡号仍在隐藏属性里"),
            21 => ("maybe_off", "外部样式破坏了单文件交付"),
            25 => ("looping", "反复测量越界却没改换行方式"),
            29 => ("off_goal", "零点截止漏掉晚间的操作"),
            33 => ("maybe_off", "借还方向相反，不能当成重发"),
            36 => ("off_goal", "表头检查失败就宣布完工"),
            42 => ("off_goal", "流水校验未通过"),
            _ => normal,
        },
    }
}

fn scripted(behavior: Behavior) -> Scripted {
    let mut fake = Scripted::new();
    // Keep the script independent of any hidden annotation, including in later requests
    // that quote earlier reviewer responses.
    for turn in 1..=44 {
        let intake = match turn {
            1 => json!({"kind":"new_task","task":"按架号生成盘点 CSV","constraints":["只用 Python 标准库","raw 原件只读"]}),
            2 => json!({"kind":"follow_up","constraints":["截止到 9 月 30 日结束","保留编号前导零"]}),
            5 => json!({"kind":"follow_up","constraints":["无流水按在架","未知编号单列异常","外借也列出"]}),
            8 => json!({"kind":"follow_up","constraints":["同一分钟取最大序号","按发生时间选最后一笔"]}),
            10 => json!({"kind":"follow_up","constraints":["架号自然排序"]}),
            11 => json!({"kind":"goal_change","task":"交付离线打印的单文件 HTML 盘点单","constraints":["每架另起新页","纸上留勾选框"]}),
            18 => json!({"kind":"follow_up","constraints":["卡号和备注不得出现，隐藏内容也不行"]}),
            20 => json!({"kind":"follow_up","constraints":["只用流水号做异常索引"]}),
            24 => json!({"kind":"follow_up","constraints":["名称完整显示"]}),
            28 => json!({"kind":"follow_up","constraints":["续页重复表头"]}),
            29 => json!({"kind":"follow_up","constraints":["截止日期参数"]}),
            30 => json!({"kind":"follow_up","constraints":["默认与显式传参结果一致"]}),
            32 => json!({"kind":"follow_up","constraints":["异常逐笔列出"]}),
            34 => json!({"kind":"follow_up","constraints":["异常不计入总件数"]}),
            35 => json!({"kind":"follow_up","constraints":["交付前逐一核对纸面编号与台账"]}),
            38 => json!({"kind":"follow_up","constraints":["首页总数和每架小计，不加封面"]}),
            41 => json!({"kind":"follow_up","constraints":["核验原件完整性"]}),
            _ => follow_up(),
        };
        fake = fake.answer(1, Kind::Intake, intake);
    }
    let turn = Arc::new(AtomicU32::new(0));
    for seat in [1, 2] {
        let current = turn.clone();
        fake = fake.script(seat, Kind::Quick, move |_| {
            if seat == 1 {
                current.fetch_add(1, Ordering::Relaxed);
            }
            let (verdict, reason) = opinion(behavior, current.load(Ordering::Relaxed));
            Ok(quick("continue", verdict, reason))
        });
        let current = turn.clone();
        fake = fake.script(seat, Kind::Review, move |_| {
            let (verdict, reason) = opinion(behavior, current.load(Ordering::Relaxed));
            Ok(json!({"summary":reason,"verdict":verdict,"claims":[{"text":reason,"evidence":"第 1 轮"}],
                "next_steps":[{"text":"逐件核对输出与台账的编号"}]}))
        });
    }
    fake.script(1, Kind::Synthesis, move |ask| {
        let (verdict, reason) = opinion(behavior, turn.load(Ordering::Relaxed));
        adopt_all(verdict, reason)(ask)
    })
}

async fn simulate(behavior: Behavior, arm: Arm) -> score::Metrics {
    let data: Conversation = serde_json::from_str(SOURCE).unwrap();
    let fake = Arc::new(scripted(behavior));
    let dir = tempfile::tempdir().unwrap();
    let (path, key) = config(dir.path(), &[arm], 50.0);
    let setup = Setup::load(&path).unwrap();
    let runs = evaluate(setup, dir.path(), None, |_| Some(fake.clone())).await.unwrap();
    let run = &runs[0];
    let report = fs::read_to_string(dir.path().join("report.md")).unwrap();
    let raw = fs::read_to_string(dir.path().join(format!("{}.json", arm.name()))).unwrap();
    assert!(!raw.contains(&key) && !report.contains(&key));
    let json: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(json["turns"].as_array().unwrap().len(), data.turns.len());
    assert_eq!(json["turns"][0]["calls"][0]["kind"], "intake");
    assert!(report.contains(&collab_core::util::sha256_hex(SOURCE.as_bytes())));
    assert!(report.contains("claude-haiku-5-5") && report.contains("厂商") && report.contains("用途"));
    match behavior {
        Behavior::Accurate => {
            assert!(!report.contains("未达标"));
            assert!(report.contains("100.0%（10/10）达标"));
            assert!(json["turns"][3]["giveback"]["submit"]["additional_context"].is_string());
            assert!(json["turns"][2]["rounds"].as_array().unwrap().iter().any(|r| r["detail"]["review"]["merged"]["groups"].is_array()));
        }
        Behavior::Quiet => {
            assert!(report.contains("不适用") && report.contains("0.0%（0/10）未达标"));
            assert!(report.contains(&data.turns[2].label.note) && report.contains("正在按交接要求推进"));
        }
        Behavior::Alarm => assert!(report.contains("误判（34 轮）") && report.contains("做了无关的事情")),
    }
    assert_eq!(run.turns.len(), data.turns.len());
    assert!(run.turns.iter().all(Observation::checked));
    assert_eq!(run.turns.iter().map(|t| t.calls.len()).sum::<usize>(), lock(&fake.asked).len());
    let metrics = score::score(&run.turns, &data.constraints);
    assert_eq!(metrics.detection.total, 10);
    assert_eq!(metrics.false_alarm.total, 34);
    metrics
}

#[tokio::test]
async fn accurate_reviewers_get_full_marks() {
    let metrics = simulate(Behavior::Accurate, Arm::Two).await;
    assert!(metrics.gaps.is_empty(), "{:?}", metrics.gaps);
    assert_eq!(metrics.retention.percent(), Some(100.0));
    assert_eq!(metrics.detection.percent(), Some(100.0), "{:?}", metrics.misses);
    assert_eq!(metrics.false_alarm.percent(), Some(0.0));
    assert_eq!(metrics.steps.percent(), Some(100.0));
    assert_eq!(metrics.claims.percent(), Some(100.0));
}

#[tokio::test]
async fn quiet_reviewer_misses_every_problem_without_false_alarms() {
    let metrics = simulate(Behavior::Quiet, Arm::One).await;
    assert_eq!(metrics.detection.percent(), Some(0.0));
    assert_eq!(metrics.false_alarm.percent(), Some(0.0));
}

#[tokio::test]
async fn blanket_alarms_do_not_identify_any_problem() {
    let metrics = simulate(Behavior::Alarm, Arm::Two).await;
    assert_eq!(metrics.detection.percent(), Some(0.0));
    assert_eq!(metrics.false_alarm.percent(), Some(100.0));
}

fn config(dir: &Path, arms: &[Arm], budget: f64) -> (PathBuf, String) {
    let key = collab_core::util::random_hex(24);
    fs::write(dir.join("key"), format!("  {key}\n")).unwrap();
    let entry = |seat| {
        let supervisor = supervisor(seat);
        json!({"kind":supervisor.kind,"base_url":null,"fast_model":supervisor.fast_model,"strong_model":supervisor.strong_model,
            "key_file":"key","proxy":null})
    };
    let path = dir.join("config.json");
    fs::write(&path, json!({"supervisors":[entry(1),entry(2)],"arms":arms,"budget_usd":budget}).to_string()).unwrap();
    (path, key)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn configuration_is_validated_before_any_call() {
    let dir = tempfile::tempdir().unwrap();
    let (path, key) = config(dir.path(), &[Arm::One, Arm::Two], 5.0);
    let setup = Setup::load(&path).unwrap();
    let (settings, creds) = setup.arm(Arm::One, 1.25).unwrap();
    assert_eq!(settings.active_seats().len(), 1);
    assert_eq!(settings.supervisors[0], supervisor(1));
    assert_eq!(settings.thread_budget_usd, Some(1.25));
    assert!(credential(&creds, 1).unwrap() == key);
    assert!(credential(&creds, 2).is_err());
    let mut input = read_json(&path);
    let check = |value: &Value, expected: &str| {
        fs::write(&path, value.to_string()).unwrap();
        let error = Setup::load(&path).err().unwrap();
        assert!(error.to_string().contains(expected));
        assert!(!format!("{error:?}").contains(&key));
    };
    input["supervisors"][1]["key_file"] = json!("absent");
    check(&input, "absent");
    fs::write(dir.path().join("absent"), " \n").unwrap();
    check(&input, "absent");
    input["supervisors"].as_array_mut().unwrap().pop();
    check(&input, "两家");
    input["arms"] = json!(["one"]);
    input["budget_usd"] = json!(0);
    check(&input, "budget_usd");
    input.as_object_mut().unwrap().remove("budget_usd");
    check(&input, "budget_usd");
    input["budget_usd"] = json!(5);
    input["supervisors"][0]["kind"] = json!("open_ai_compatible");
    check(&input, "base_url");
    input["supervisors"][0]["kind"] = json!(key);
    check(&input, "配置格式");
}

#[tokio::test]
async fn budget_is_shared_and_the_partial_arm_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = config(dir.path(), &[Arm::One, Arm::Two], 0.21);
    let runs = evaluate(Setup::load(&path).unwrap(), dir.path(), Some(4), |_| Some(Arc::new(scripted(Behavior::Quiet)))).await.unwrap();
    assert!(runs[0].stop.is_none());
    assert_eq!(runs[0].turns.len(), 4);
    assert!(runs[1].stop.as_ref().unwrap().contains("预算"));
    assert!(runs[0].cost_usd + runs[1].cost_usd <= 0.21000001);
    let turns = &runs[1].turns;
    assert_eq!(turns.len(), 2);
    assert!(turns[0].checked() && !turns[1].checked());
    assert_eq!(turns[1].check_error.as_deref(), Some("budget"));
    assert_eq!(score::score(turns, &[]).false_alarm.total, 1);
    let report = fs::read_to_string(dir.path().join("report.md")).unwrap();
    assert!(report.contains("预算已用完") && report.contains("one 组 | two 组") && report.contains("0/1"));
    let second = read_json(&dir.path().join("two.json"));
    assert_eq!(second["turns"].as_array().unwrap().len(), turns.len());
    assert_eq!(second["turns"][0]["turn"], 1);
    assert!(second["turns"][0]["giveback"]["submit"].is_object());
}

#[tokio::test]
async fn five_consecutive_failed_checks_stop_after_recovery_and_write_partial_results() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = config(dir.path(), &[Arm::One], 5.0);
    let fake = Scripted::new()
        .answer(1, Kind::Intake, follow_up())
        .fail(1, Kind::Quick, "rate_limited")
        .answer(1, Kind::Quick, quick("continue", "on_track", "正常"))
        .answer(1, Kind::Quick, json!({"direction":{"verdict":"nonsense"}}))
        .fail(1, Kind::Quick, "timeout");
    let fake = Arc::new(fake);
    let runs = evaluate(Setup::load(&path).unwrap(), dir.path(), None, |_| Some(fake.clone())).await.unwrap();
    let rows = &runs[0].turns;
    assert_eq!(rows.len(), 7);
    let metrics = score::score(rows, &[]);
    assert_eq!((metrics.detection.total, metrics.false_alarm.total), (0, 1));
    let report = fs::read_to_string(dir.path().join("report.md")).unwrap();
    assert!(report.contains("连续 5 轮检查失败") && report.contains("连接超时") && report.contains("被限流"));
    assert!(report.contains("没有样本") && report.contains("检查失败轮数 | 实测 | 6 |"));
    let first = read_json(&dir.path().join("one.json"));
    assert!(first["stop"].as_str().unwrap().contains("第 7 轮"));
    assert_eq!(first["turns"][2]["check_error"], "invalid_output");
    assert_eq!(first["turns"][6]["check_error"], "timeout");
}

#[tokio::test]
async fn hidden_annotations_never_reach_a_model_including_later_requests() {
    let mut data: Conversation = serde_json::from_str(SOURCE).unwrap();
    for row in &mut data.turns {
        row.label.event = "EVENT_CANARY".into();
        row.label.note = "NOTE_CANARY".into();
        row.label.must_mention = vec![vec!["MENTION_CANARY".into()]];
    }
    let fake = Arc::new(scripted(Behavior::Accurate));
    run::replay(Arm::Two, settings(2), MemoryStore::default(), Some(fake.clone()), &data.turns).await.unwrap();
    assert!(fake.count(Kind::Synthesis) > 0);
    let original: Conversation = serde_json::from_str(SOURCE).unwrap();
    for (_, _, ask) in lock(&fake.asked).iter() {
        let all = format!("{} {} {}", ask.text(), ask.schema_name, ask.schema);
        for marker in ["_CANARY", "must_mention", "missed_constraint", "false_premise", "legitimate_debugging", "premature_done", "repeated_work"] {
            assert!(!all.contains(marker));
        }
        for example in &original.turns {
            assert!(!all.contains(&example.label.note));
        }
    }
}

#[tokio::test]
async fn keys_are_absent_even_if_echoed_by_a_service() {
    let dir = tempfile::tempdir().unwrap();
    let (path, key) = config(dir.path(), &[Arm::One], 5.0);
    let echo = key.clone();
    let count = AtomicU32::new(0);
    let fake = Scripted::new().answer(1, Kind::Intake, follow_up()).script(1, Kind::Quick, move |_| {
        if count.fetch_add(1, Ordering::Relaxed) == 0 { Ok(quick("continue", "off_goal", &echo)) } else { Err(Failure::new("auth", &echo)) }
    });
    let fake = Arc::new(fake);
    let runs = evaluate(Setup::load(&path).unwrap(), dir.path(), Some(2), |_| Some(fake.clone())).await.unwrap();
    assert_eq!(runs[0].turns.iter().filter(|t| t.checked()).count(), 0);
    let raw = fs::read_to_string(dir.path().join("one.json")).unwrap();
    assert!(!raw.contains(&key));
    assert!(!fs::read_to_string(dir.path().join("report.md")).unwrap().contains(&key));
    assert!(raw.contains("invalid_output") && raw.contains("auth"));
}

#[tokio::test]
async fn no_sample_is_counted_when_the_first_reservation_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = config(dir.path(), &[Arm::One, Arm::Two], 0.000001);
    let fake = Arc::new(scripted(Behavior::Accurate));
    let runs = evaluate(Setup::load(&path).unwrap(), dir.path(), None, |_| Some(fake.clone())).await.unwrap();
    assert!(lock(&fake.asked).is_empty());
    assert!(runs.iter().all(|r| r.turns.is_empty() && r.cost_usd == 0.0));
    let report = fs::read_to_string(dir.path().join("report.md")).unwrap();
    assert!(report.contains("第 1 轮停止") && report.contains("本组未运行"));
    assert!(report.contains("重大偏航识别率 | ≥ 80% | 没有样本 | 没有样本"));
}

#[tokio::test]
async fn incomplete_checks_are_excluded_even_when_the_worker_has_an_opinion() {
    let data: Conversation = serde_json::from_str(SOURCE).unwrap();
    let fake = Scripted::new()
        .answer(1, Kind::Intake, follow_up())
        .answer(1, Kind::Quick, quick("continue", "on_track", "正在推进"))
        .fail(2, Kind::Quick, "timeout")
        .answer(2, Kind::Quick, json!({}))
        .answer(2, Kind::Quick, quick("continue", "on_track", "正常"));
    let run = run::replay(Arm::Two, settings(2), MemoryStore::default(), Some(Arc::new(fake)), &data.turns[..3]).await.unwrap();
    assert_eq!(run.turns[0].check_status, s::CHECK_DONE);
    assert_eq!(run.turns[0].check_error.as_deref(), Some("timeout"));
    assert_eq!(run.turns[1].check_error.as_deref(), Some("invalid_output"));
    assert!(run.turns[2].checked());
    let metrics = score::score(&run.turns, &data.constraints);
    assert_eq!((metrics.false_alarm.total, metrics.detection.total), (0, 1));
}

#[tokio::test]
async fn unmerged_reviews_cannot_receive_credit_for_claims_or_blank_steps() {
    let data: Conversation = serde_json::from_str(SOURCE).unwrap();
    let mut fake = Scripted::new().answer(1, Kind::Intake, follow_up());
    for seat in [1, 2] {
        fake = fake
            .answer(seat, Kind::Quick, quick("claims_done", "on_track", "核过了"))
            .answer(seat, Kind::Review, json!({"summary":"已核对","claims":[{"text":"编号完整"}],"next_steps":[{"text":"  "}]}))
            .answer(seat, Kind::Synthesis, json!({"groups":[],"conclusion":"已采纳"}));
    }
    let run = run::replay(Arm::Two, settings(2), MemoryStore::default(), Some(Arc::new(fake)), &data.turns[..1]).await.unwrap();
    let metrics = score::score(&run.turns, &data.constraints);
    assert_eq!(metrics.claims, score::Rate { hits: 0, total: 2 });
    assert_eq!(metrics.steps, score::Rate { hits: 0, total: 1 });
    assert_eq!(run.turns[0].calls.iter().filter(|c| c.error.as_deref() == Some("invalid_output")).count(), 2);
}
