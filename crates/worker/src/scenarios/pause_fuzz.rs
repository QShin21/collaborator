//! A user who pauses, resumes, edits, forks and clears at random, with slow models and a history
//! that lags or cannot be read. Nothing said or answered during a pause may be in any request,
//! and supervision goes on once things are back to normal.

use super::*;

fn next(x: &mut u64) -> u64 {
    *x ^= *x << 13;
    *x ^= *x >> 7;
    *x ^= *x << 17;
    *x >> 11
}

#[tokio::test(start_paused = true)]
async fn what_was_said_during_a_pause_is_never_sent() {
    let first: u64 = std::env::var("PAUSE_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    let runs: u64 = std::env::var("PAUSE_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
    for seed in first..first + runs {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let (bench, delay) = Bench::on_disk(settings(1), steady());
        bench.models.replace(1, Kind::Answer, Ok(json!({"answer":"可以"})));
        bench.models.replace(1, Kind::Quick, Ok(quick("claims_done", "off_goal", "说做完了")));
        bench.models.replace(1, Kind::Intake, Ok(and(new_task(), json!({"worth_planning": true}))));
        bench.models.replace(1, Kind::Proposal, Ok(json!({"approach":"按批提交","summary":"按批提交","key_decisions":[],"steps":["a"],"risks":[]})));
        let mut talk = Talk::new(&bench, "task");
        let mut forks = 0;
        // A reading of the history that takes a while.
        let mut reading: Option<Arc<Notify>> = None;
        let (mut paused, mut running, mut held, mut sent) = (false, false, false, 0u32);
        let mut log: Vec<String> = Vec::new();
        for _ in 0..60 {
            if !held && next(&mut x) % 100 < 45 {
                *lock(&delay.hold) = Some([Kind::Quick, Kind::Review, Kind::Intake, Kind::Proposal, Kind::Answer][next(&mut x) as usize % 5]);
            }
            let token = json!(bench.app.tokens.issue(&talk.id));
            let call = |method: &'static str, args: Value| {
                let args = and(args, json!({"token": token}));
                let bench = &bench;
                let id = talk.id.clone();
                async move { bench.call(method, json!({"host_thread_id":id,"args":args})).await.is_ok() }
            };
            match next(&mut x) % 100 {
                0..=29 if !running => {
                    sent += 1;
                    let text = if paused { format!("秘密第{sent}条") } else { format!("第{sent}条") };
                    talk.begin(&text);
                    talk.turns.last_mut().unwrap().id = format!("t-{sent}");
                    talk.publish();
                    log.push(format!("{text} is turn {}", talk.turns.len()));
                    bench.hook_only(&talk.id.clone(), HookEvent::UserPromptSubmit { turn_id: format!("t-{sent}"), prompt: text }).await;
                    running = true;
                }
                0..=29 => {
                    let text = if paused { format!("秘密回复{sent}") } else { format!("回复{sent}") };
                    log.push(format!("{text} ends turn {}", talk.turns.len()));
                    let event = talk.end(vec![said(&text)]);
                    bench.hook_only(&talk.id.clone(), event).await;
                    running = false;
                }
                30..=37 if !talk.turns.is_empty() => {
                    let back = 1 + next(&mut x) as usize % talk.turns.len().min(3);
                    talk.turns.truncate(talk.turns.len() - back);
                    sent += 1;
                    let text = if paused { format!("秘密第{sent}条") } else { format!("第{sent}条") };
                    talk.begin(&text);
                    talk.turns.last_mut().unwrap().id = format!("t-{sent}");
                    talk.publish();
                    log.push(format!("{text} replaces turn {}", talk.turns.len()));
                    bench.hook_only(&talk.id.clone(), HookEvent::UserPromptSubmit { turn_id: format!("t-{sent}"), prompt: text }).await;
                    running = true;
                }
                38..=59 if !talk.turns.is_empty() => {
                    if call("panel.pause", json!({"paused": !paused})).await {
                        paused = !paused;
                    }
                    log.push(format!("paused: {paused} (held {held})"));
                }
                60..=69 => log.push(format!("review: {}", call("panel.convene", json!({})).await)),
                70..=77 => log.push(format!("question: {}", call("panel.ask", json!({"question":"对吗？"})).await)),
                78..=83 => log.push(format!("recheck: {}", call("panel.convene", json!({"what":"recheck"})).await)),
                84..=87 => log.push(format!("goal: {}", call("panel.edit_goal", json!({"goal": format!("目标{}", item_id())})).await)),
                88 => {
                    log.push(format!("clear thread: {}", call("panel.clear_data", json!({"scope":"thread"})).await));
                }
                89 => {
                    log.push(format!("clear all: {}", call("panel.clear_data", json!({"scope":"all"})).await));
                }
                90 => {
                    crate::apply_retention(&bench.app, now_ms() + 31 * 86_400_000);
                    log.push("retention".into());
                }
                91 if !running && !talk.turns.is_empty() => {
                    forks += 1;
                    let mut fork = Talk::new(&bench, &format!("fork-{forks}"));
                    fork.forked_from = Some(talk.id.clone());
                    fork.turns = talk.turns.clone();
                    let keep = 1 + next(&mut x) as usize % fork.turns.len();
                    fork.turns.truncate(keep);
                    fork.publish();
                    talk = fork;
                    paused = false;
                    log.push(format!("fork {forks} with {keep} turns"));
                }
                92..=93 if !talk.turns.is_empty() => {
                    let whole = talk.turns.clone();
                    let back = 1 + next(&mut x) as usize % talk.turns.len().min(3);
                    talk.turns.truncate(talk.turns.len() - back);
                    talk.publish();
                    talk.turns = whole;
                    bench.app.kick(&talk.id);
                    log.push(format!("the history is {back} short"));
                }
                94 => {
                    bench.history.fail(&talk.id, "no_codex");
                    bench.app.kick(&talk.id);
                    log.push("the history cannot be read".into());
                }
                95 => {
                    talk.publish();
                    bench.app.kick(&talk.id);
                    log.push("the history is whole".into());
                }
                96..=97 => match reading.take() {
                    Some(go) => {
                        log.push("the reading ends".into());
                        go.notify_one();
                    }
                    None => {
                        log.push("the next reading takes a while".into());
                        let go = Arc::new(Notify::new());
                        *lock(&bench.history.hold_next) = Some(go.clone());
                        reading = Some(go);
                        bench.app.kick(&talk.id);
                    }
                },
                _ if held => {
                    log.push("the answer comes in".into());
                    held = false;
                    delay.release.notify_one();
                }
                _ => {}
            }
            // Until nothing is under way or a call is held; sometimes the user is quicker.
            while !held && next(&mut x) % 100 < 95 {
                if lock(&bench.app.lanes).running.is_empty() {
                    break;
                }
                held = tokio::time::timeout(std::time::Duration::from_millis(1), delay.started.notified()).await.is_ok();
            }
            let leak = lock(&bench.models.asked).iter().find(|(_, _, ask)| ask.text().contains("秘密")).map(|(_, _, ask)| ask.kind.as_str());
            assert_eq!(leak, None, "seed {seed}\n{}\nfrom {:?}", log.join("\n"), bench.app.store.thread(&talk.id).unwrap().map(|row| row.send_from_turn));
        }
        *lock(&delay.hold) = None;
        *lock(&bench.history.hold_next) = None;
        if let Some(go) = reading {
            go.notify_one();
        }
        while !lock(&bench.app.lanes).running.is_empty() {
            delay.release.notify_one();
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        // Things are back to normal.
        talk.publish();
        if bench.app.store.thread(&talk.id).unwrap().is_none() {
            // Its records were cleared. The panel knows it again from its next message on.
            let text = if paused { "秘密的话" } else { "普通的话" };
            talk.turn(text, vec![said("回复")]).await;
        }
        if paused {
            bench.panel("pause", &talk.id, json!({"paused": false})).await.unwrap();
        }
        bench.app.settle().await;
        talk.turn("恢复之后的话", vec![said("普通的回复")]).await;
        assert_eq!(bench.checks(&talk.id).last().unwrap().1, s::CHECK_DONE, "seed {seed}: nothing is supervised any more\n{}", log.join("\n"));
        let leak = lock(&bench.models.asked).iter().any(|(_, _, ask)| ask.text().contains("秘密"));
        assert!(!leak, "seed {seed}, at the end\n{}", log.join("\n"));
    }
}
