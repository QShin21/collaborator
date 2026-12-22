use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

const MARKERS: [&str; 3] = ["Alder", "Birch", "Cedar"];
const CAP: f64 = 20.0;

struct Rng(u64);

impl Rng {
    fn pick(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Ordinary,
    Duplicate,
    Reordered,
    Empty,
    Lagging,
    Restart,
    NewGoal,
    OneDown,
    AllDown,
    Limited,
    Timeout,
    Capped,
    LateReview,
    Paused,
}
use Event::*;

fn script(rng: &mut Rng) -> Vec<Event> {
    // Shuffle a complete set so a different seed cannot silently drop a failure mode.
    let mut events = vec![Duplicate, Reordered, Empty, Lagging, Restart, NewGoal, OneDown, AllDown, Limited, Timeout, Capped, LateReview, Paused];
    events.resize(52, Ordinary);
    for i in (1..events.len()).rev() {
        events.swap(i, rng.pick(i + 1));
    }
    events
}

struct Expected {
    prompt: String,
    reply: Option<String>,
    event: Event,
}

struct Conversation {
    marker: &'static str,
    turns: Vec<Turn>,
    expected: Vec<Expected>,
}

impl Conversation {
    fn new(marker: &'static str) -> Self {
        Self { marker, turns: Vec::new(), expected: Vec::new() }
    }

    fn publish(&self, bench: &Bench) {
        bench.history.set(
            self.marker,
            ThreadSnapshot {
                thread_id: self.marker.into(),
                origin: ThreadOrigin::Interactive,
                cwd: Some(format!("/work/{}", self.marker)),
                forked_from: (self.marker == MARKERS[2]).then(|| MARKERS[0].to_string()),
                turns: self.turns.clone(),
                ..Default::default()
            },
        );
    }

    fn begin(&mut self, bench: &Bench, event: Event) -> HookEvent {
        let number = self.turns.len() + 1;
        let id = format!("turn-{number}");
        let action = if event == NewGoal { "改为导出" } else { "执行" };
        let prompt = format!("{} {action} {number}.", self.marker);
        let reply = (event != Empty).then(|| format!("{} 结果 {number}.", self.marker));
        self.expected.push(Expected { prompt: prompt.clone(), reply, event });
        self.turns.push(Turn {
            id: id.clone(),
            status: TurnStatus::Interrupted,
            started_at_ms: Some(now_ms()),
            items: vec![user(&prompt)],
            ..Default::default()
        });
        self.publish(bench);
        HookEvent::UserPromptSubmit { turn_id: id, prompt }
    }

    fn end(&mut self) -> HookEvent {
        let turn = self.turns.last_mut().unwrap();
        turn.status = TurnStatus::Completed;
        let reply = self.expected.last().unwrap().reply.clone();
        if let Some(text) = &reply {
            turn.items.push(said(text));
        }
        HookEvent::Stop { turn_id: turn.id.clone(), last_assistant_message: reply, stop_hook_active: false }
    }

    fn configure(&self, bench: &Bench, event: Event, seats: u8) {
        let intake = if event == NewGoal || self.turns.is_empty() {
            let task =
                if event == NewGoal { format!("{} 导出到第 {} 个文件", self.marker, self.turns.len()) } else { format!("{} 导入订单", self.marker) };
            json!({"kind":"new_task","task":task,"worth_planning":false})
        } else {
            follow_up()
        };
        bench.models.replace(1, Kind::Intake, Ok(intake));
        for seat in 1..=seats {
            let outcome = match event {
                OneDown if seat == 1 => Err(Failure::new("network", "offline")),
                AllDown => Err(Failure::new("auth", "invalid key")),
                Limited => Err(Failure::new("rate_limited", "busy")),
                Timeout => Err(Failure::new("timeout", "timeout")),
                LateReview => Ok(quick("claims_done", "on_track", "已经完成")),
                _ => Ok(quick("continue", "on_track", "继续执行")),
            };
            bench.models.replace(seat, Kind::Quick, outcome);
        }
    }

    async fn advance(&mut self, bench: &Bench, delay: &Delayed, seats: u8, event: Event) {
        let id = self.marker;
        let store = &bench.app.store;
        let before = bench.sent();
        let spent = store.spend_thread(id).unwrap();
        self.configure(bench, event, seats);
        if event == Paused {
            bench.panel("pause", id, json!({"paused":true})).await.unwrap();
        } else if event == Capped {
            assert!(spent > 0.0);
            bench.update(json!({"thread_budget_usd":spent})).await;
            assert_eq!(bench.snapshot(id)["banners"][0]["code"], "budget_thread");
        }
        let start = self.begin(bench, event);
        let number = self.turns.len() as u32;
        if event != Reordered {
            bench.hook(id, start.clone()).await;
        }
        if event == Duplicate {
            bench.hook(id, start.clone()).await;
        }
        if id == MARKERS[2] && number == 1 {
            // Edit while this fork has no finished turn, so there is no intentional recheck.
            let edited = bench.panel("edit_goal", id, json!({"goal":"Cedar 检查文件完整性"})).await.unwrap();
            assert_eq!(edited["goal_version"], 2);
        }
        let stop = self.end();
        if event == Lagging {
            let reads = bench.history.reads.load(Ordering::Relaxed);
            let sent = bench.sent();
            bench.hook_only(id, stop).await;
            tokio::time::timeout(Duration::from_secs(1), async {
                while bench.history.reads.load(Ordering::Relaxed) == reads {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(bench.sent(), sent);
            self.publish(bench);
            bench.app.kick(id);
            bench.app.settle().await;
        } else {
            self.publish(bench);
            if event == Restart {
                // Lose the worker between persisting Stop and starting the lane.
                let envelope = HookEnvelope {
                    thread_id: id.into(),
                    session_id: Some(id.into()),
                    received_at_ms: now_ms(),
                    delivery: Delivery::McpTool,
                    agent_id: None,
                    event: stop,
                };
                intake::record(&bench.app, &store.settings().unwrap(), &envelope).unwrap();
                assert!(store.quick_calls_for_turn(id, number).unwrap().is_empty());
            } else if event == LateReview {
                *lock(&delay.hold) = Some(Kind::Review);
                bench.hook_only(id, stop).await;
                delay.wait().await;
                let snap = bench.snapshot(id);
                let review = &snap["reviews"]["items"][0];
                assert_eq!(review["status"], "running");
                assert_eq!(review["turn"], number);
                self.configure(bench, Ordinary, seats);
                bench.hook_only(id, self.begin(bench, Ordinary)).await;
                let later = self.end();
                self.publish(bench);
                bench.hook_only(id, later).await;
                delay.release.notify_one();
                bench.app.settle().await;
                let row = store.round(review["id"].as_i64().unwrap()).unwrap().unwrap();
                assert_eq!((row.turn_number, row.status.as_str()), (number, s::ROUND_DONE));
                assert_eq!(bench.snapshot(id)["top"]["turn"], number + 1);
            } else {
                bench.hook(id, stop.clone()).await;
                if event == Duplicate {
                    bench.hook(id, stop).await;
                }
                if event == Reordered {
                    let late = HookEnvelope {
                        thread_id: id.into(),
                        session_id: Some(id.into()),
                        received_at_ms: now_ms() - 10000,
                        delivery: Delivery::Queue,
                        agent_id: None,
                        event: start,
                    };
                    intake::replay(&bench.app, &late, &json!({})).unwrap();
                    bench.app.settle().await;
                    assert_eq!(bench.snapshot(id)["activity"]["running"], false);
                }
            }
        }
        if matches!(event, Paused | Capped) {
            assert_eq!(bench.sent(), before, "{id} {number} {event:?}");
            assert_eq!(store.spend_thread(id).unwrap(), spent);
            let row = store.turn_by_number(id, number).unwrap().unwrap();
            assert_eq!(row.check_status, s::CHECK_SKIPPED);
            assert_eq!(row.check_error.as_deref(), Some(if event == Paused { "paused" } else { "budget_thread" }));
            if event == Paused {
                bench.panel("pause", id, json!({"paused":false})).await.unwrap();
                assert_eq!(bench.sent(), before);
            } else {
                bench.update(json!({"thread_budget_usd":CAP})).await;
                assert_eq!(bench.snapshot(id)["banners"], json!([]));
                assert_eq!(store.turn_by_number(id, number).unwrap().unwrap().check_status, s::CHECK_DONE);
            }
        }
        if event == NewGoal {
            let goal = &bench.snapshot(id)["goal"];
            assert!(goal["text"].as_str().unwrap().contains("导出到"));
            assert!(goal["version"].as_u64().unwrap() >= 2);
        }
        if number.is_multiple_of(5) {
            let snap = bench.snapshot(id);
            assert_eq!(snap["scope"], "ready");
            assert_eq!(snap["turns_seen"], self.turns.len());
        }
        assert!(store.spend_thread(id).unwrap() <= CAP);
        self.verify_requests(bench, before);
    }

    fn verify_requests(&self, bench: &Bench, before: usize) {
        let id = self.marker;
        let number = self.turns.len();
        // Check against the caller, so a wholly misrouted prompt also fails.
        for (_, _, request) in &lock(&bench.models.asked)[before..] {
            let text = request.text();
            for marker in MARKERS {
                assert_eq!(text.contains(marker), marker == id, "{id} {number} {:?}", request.kind);
            }
        }
    }

    fn verify(&self, bench: &Bench, seats: u8) {
        let store = &bench.app.store;
        let id = self.marker;
        let thread = store.thread(id).unwrap().unwrap();
        assert_eq!(thread.forked_from.as_deref(), (id == MARKERS[2]).then_some(MARKERS[0]));
        assert!(thread.extra.working_on.is_none() && thread.extra.active_turn.is_none());
        assert!(!store.has_waiting_jobs(id).unwrap());
        for job in ["recheck", "convene", "ask", "resynthesize"] {
            assert!(!store.has_queued_jobs(id, job).unwrap());
        }
        let rounds = store.rounds(id, &["proposal", "review", "compare", "ask", "relay", "gate"], None, 1000).unwrap();
        assert!(rounds.iter().all(|r| r.status == s::ROUND_DONE));
        // The database stores the two messages in hook events. Duplicate deliveries stay
        // in the log, so compare both the exact multiplicity and the ordered turn rows.
        let mut logged = BTreeMap::new();
        for event in store.events(id, 1000).unwrap() {
            let value = match event.name.as_str() {
                "UserPromptSubmit" => event.detail["prompt"].clone(),
                "Stop" => event.detail["last_assistant_message"].clone(),
                other => panic!("unexpected event {other}"),
            };
            logged.entry((event.turn_id.unwrap(), event.name)).or_insert_with(Vec::new).push(value);
        }
        let rows = store.turns(id).unwrap();
        assert_eq!(rows.len(), self.expected.len());
        let mut checked = BTreeSet::new();
        for (i, (row, expected)) in rows.iter().zip(&self.expected).enumerate() {
            let n = i as u32 + 1;
            assert_eq!(row.number, n);
            assert_eq!(row.turn_id, format!("turn-{n}"));
            assert_eq!(row.status, TurnStatus::Completed);
            for (name, text) in [("UserPromptSubmit", json!(expected.prompt)), ("Stop", json!(expected.reply))] {
                let copies = if expected.event == Duplicate { 2 } else { 1 };
                assert_eq!(logged.remove(&(row.turn_id.clone(), name.into())).unwrap(), vec![text; copies]);
            }
            assert_eq!(row.fingerprint.as_deref(), Some(collab_supervision::render::fingerprint(&self.turns[i]).as_str()));
            let calls = store.quick_calls_for_turn(id, n).unwrap();
            if expected.event == Paused {
                assert!(calls.is_empty());
                assert_eq!(row.check_status, s::CHECK_SKIPPED);
                assert_eq!(row.check_error.as_deref(), Some("paused"));
                continue;
            }
            let code = match expected.event {
                OneDown => Some("network"),
                AllDown => Some("auth"),
                Limited => Some("rate_limited"),
                Timeout => Some("timeout"),
                _ => None,
            };
            let failed = code.is_some() && !(expected.event == OneDown && seats == 2);
            assert_eq!(row.check_status, if failed { s::CHECK_FAILED } else { s::CHECK_DONE }, "{id} {n}");
            assert_eq!(row.check_error.as_deref(), if failed { code } else { None });
            assert_eq!(calls.len(), seats as usize);
            for call in calls {
                let error = if expected.event == OneDown && call.seat == 2 { None } else { code };
                assert_eq!(call.error.as_deref(), error);
                assert_eq!(call.ok, error.is_none());
                assert!(checked.insert((n, call.seat)));
            }
        }
        assert!(logged.is_empty());
        // The storage lookup returns only the latest call per seat. Count every actual
        // request independently, including failed requests and those before the restart.
        for (seat, tier, ask) in bench.models.requests(Kind::Quick) {
            let text = ask.text();
            if !text.contains(id) {
                continue;
            }
            assert_eq!(tier, Tier::Fast);
            let current = ask.blocks.last().unwrap().text.as_str();
            let number = current.split_once("要你检查的这一轮（第 ").unwrap().1.split(' ').next().unwrap().parse::<u32>().unwrap();
            assert!(checked.remove(&(number, seat)), "duplicate or unexpected check {id} {number} {seat}");
            let expected = &self.expected[number as usize - 1];
            assert!(current.contains(&expected.prompt));
            if let Some(reply) = &expected.reply {
                assert!(current.contains(reply));
            }
        }
        assert!(checked.is_empty());
        let all = lock(&bench.models.asked);
        let requests: Vec<_> = all.iter().filter(|(_, _, ask)| ask.text().contains(id)).collect();
        let usage = store.usage_by_seat(id).unwrap();
        assert_eq!(usage.iter().map(|row| row.calls).sum::<u64>(), requests.len() as u64);
        for paused in self.expected.iter().filter(|item| item.event == Paused) {
            for (_, _, ask) in &requests {
                let text = ask.text();
                assert!(!text.contains(&paused.prompt) && !text.contains(paused.reply.as_ref().unwrap()));
            }
        }
        // Scripted successes cost $0.015, failures report no usage.
        let failures: usize = self
            .expected
            .iter()
            .map(|item| match item.event {
                OneDown => 1,
                AllDown | Limited | Timeout => seats as usize,
                _ => 0,
            })
            .sum();
        let cost = store.spend_thread(id).unwrap();
        assert!((cost - (requests.len() - failures) as f64 * 0.015).abs() < 1e-9);
        assert!(cost <= CAP);
    }
}

#[tokio::test]
async fn restart_closes_abandoned_reviews_and_resumes_jobs_beyond_the_eight_most_recent_threads() {
    let (bench, delay) = Bench::on_disk(settings(1), steady());
    let store = &bench.app.store;
    let now = now_ms();
    for index in 0..10 {
        let id = format!("recent-{index}");
        store.touch_thread(&collab_storage::ThreadSeed { thread_id: &id, now_ms: now - index * 1000, ..Default::default() }).unwrap();
        let mut talk = Talk::new(&bench, &id);
        talk.turns.push(Turn { id: "turn-1".into(), status: TurnStatus::Completed, items: vec![user(&id), said("导入中")], ..Default::default() });
        talk.publish();
    }
    // Only an explicit request should bring a conversation outside the startup limit back into scope.
    let abandoned = store.add_round("recent-8", s::ROUND_KIND_REVIEW, "periodic", 1, 1, "", now).unwrap();
    let requested = store.add_round("recent-9", s::ROUND_KIND_REVIEW, "manual", 1, 1, "", now).unwrap();
    let job = store.add_job("recent-9", "convene", &json!({"round_id":requested}), now).unwrap();
    assert_eq!(store.take_job("recent-9", now).unwrap().unwrap().id, job);

    let bench = bench.restart(delay).await;
    let store = &bench.app.store;
    assert_eq!(store.round(abandoned).unwrap().unwrap().status, s::ROUND_FAILED);
    assert_eq!(store.round(requested).unwrap().unwrap().status, s::ROUND_DONE);
    assert!(!store.has_queued_jobs("recent-9", "convene").unwrap());
    assert_eq!(bench.calls(Kind::Review), [(1, Tier::Strong)]);
    assert!(bench.shown(Kind::Review)[0].contains("recent-9"));
    assert!(bench.checks("recent-8").is_empty());
    for index in (0..8).chain([9]) {
        assert_eq!(bench.checks(&format!("recent-{index}")), [(1, s::CHECK_DONE.into(), None)]);
    }
    assert_eq!(bench.count(Kind::Quick), 9);
}

#[tokio::test]
async fn replay_preserves_order_scope_and_cost_across_restarts_for_one_and_two_reviewers() {
    let started = Instant::now();
    for seats in [1, 2] {
        let mut rng = Rng(0x1248_56ab_cdef_2097);
        let (mut bench, delay) = Bench::on_disk(Settings { thread_budget_usd: Some(CAP), auto_relay: false, ..settings(seats) }, steady());
        let [mut main, mut other, mut fork] = MARKERS.map(Conversation::new);
        main.advance(&bench, &delay, seats, Ordinary).await;
        let events = [script(&mut rng), script(&mut rng)].concat();
        for (index, event) in events.into_iter().enumerate() {
            if index.is_multiple_of(5) {
                other.advance(&bench, &delay, seats, Ordinary).await;
            }
            if index > 25 && rng.pick(6) == 0 {
                fork.advance(&bench, &delay, seats, Ordinary).await;
            }
            main.advance(&bench, &delay, seats, event).await;
            if event == Restart {
                let before = bench.sent();
                bench = bench.restart(delay.clone()).await;
                main.verify_requests(&bench, before);
                assert_eq!(bench.app.store.quick_calls_for_turn(main.marker, main.turns.len() as u32).unwrap().len(), seats as usize);
            }
        }
        assert!(main.expected.len() >= 100 && other.expected.len() > 1 && fork.expected.len() > 1);
        for conversation in [&main, &other, &fork] {
            conversation.verify(&bench, seats);
        }
        assert!(lock(&bench.app.lanes).running.is_empty());
        assert!(lock(&bench.app.reserved).total < 1e-9);
    }
    assert!(started.elapsed() < Duration::from_secs(30));
}
