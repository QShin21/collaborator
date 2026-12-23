//! Scenarios: a scripted conversation and scripted reviewer models, with the real worker in
//! between. Events go in the way the host sends them, and what the user would see comes out
//! through the requests the panel makes.

use crate::app::{App, Parts, lock};
use crate::history::ScriptedHistory;
use crate::{intake, snapshot};
use collab_core::event::{Delivery, HookEnvelope, HookEvent};
use collab_core::settings::{Consent, ProviderKind, Settings, Supervisor};
use collab_core::transcript::{ExecStatus, Item, MessagePhase, ThreadOrigin, ThreadSnapshot, Turn, TurnStatus};
use collab_core::util::now_ms;
use collab_ipc::{Handler, Request, RpcError};
use collab_platform::Paths;
use collab_platform::creds::MemoryStore;
use collab_storage::{Store, ThreadSeed, s};
use collab_supervision::model::testing::Scripted;
use collab_supervision::model::{Ask, Failure, Kind, Models};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::watch;

const RELAY_FRAME: &str = "以下是独立评审模型对这条对话的意见，供你参考。";
const GATE_FRAME: &str = "独立评审认为这一轮还不能结束：";

// ---- the bench -----------------------------------------------------------------------------

fn supervisor(seat: u8) -> Supervisor {
    let (kind, fast, strong) = if seat == 1 {
        (ProviderKind::Anthropic, "claude-haiku-5-5", "claude-opus-5-5")
    } else {
        (ProviderKind::Gemini, "gemini-4-hydrogen", "gemini-4-carbon")
    };
    let base_url = kind.default_base_url().unwrap().to_string();
    Supervisor {
        seat,
        kind,
        base_url: base_url.clone(),
        shares_seat1_connection: false,
        fast_model: Some(fast.to_string()),
        strong_model: Some(strong.to_string()),
        consented_base_url: Some(base_url),
        proxy: None,
    }
}

/// Settings of a user who finished the first-run setup a minute ago.
fn settings(seats: u8) -> Settings {
    Settings {
        supervisors: (1..=seats).map(supervisor).collect(),
        consent: Consent { agreed_at_ms: Some(now_ms() - 60_000), include_existing_threads: false },
        ..Settings::default()
    }
}

struct Bench {
    app: Arc<App>,
    history: Arc<ScriptedHistory>,
    models: Arc<Scripted>,
    _shutdown: watch::Receiver<bool>,
    _tmp: tempfile::TempDir,
}

impl Bench {
    fn new(settings: Settings, models: Scripted) -> Bench {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().unwrap();
        store.save_settings(&settings).unwrap();
        let history = Arc::new(ScriptedHistory::default());
        let models = Arc::new(models);
        let parts = Parts { creds: Box::new(MemoryStore::default()), history: Box::new(history.clone()), models: Some(models.clone() as Arc<dyn Models>) };
        let (app, shutdown) = App::with(Paths::at(tmp.path()), store, parts).unwrap();
        Bench { app, history, models, _shutdown: shutdown, _tmp: tmp }
    }

    /// The user saved keys for these reviewers in the key window.
    fn keys(&self, seats: &[collab_core::review::Seat]) {
        for seat in seats {
            self.app.creds.set(&collab_platform::creds::key_name(*seat), "a-key-for-tests").unwrap();
        }
    }

    /// A hook event arrives; everything it sets off has finished when this returns.
    async fn hook(&self, thread: &str, event: HookEvent) -> Value {
        let answer = self.hook_only(thread, event).await;
        self.app.settle().await;
        answer
    }

    /// A hook event arrives and is answered. The work it sets off goes on.
    async fn hook_only(&self, thread: &str, event: HookEvent) -> Value {
        self.arrives(thread, event, now_ms()).await
    }

    /// The same at a time of the test's choosing.
    async fn hook_at(&self, thread: &str, event: HookEvent, at_ms: i64) -> Value {
        let answer = self.arrives(thread, event, at_ms).await;
        self.app.settle().await;
        answer
    }

    async fn arrives(&self, thread: &str, event: HookEvent, at_ms: i64) -> Value {
        let envelope = HookEnvelope {
            thread_id: thread.into(),
            session_id: Some(thread.into()),
            received_at_ms: at_ms,
            delivery: Delivery::McpTool,
            agent_id: None,
            event,
        };
        intake::hook(&self.app, &json!({ "envelope": envelope, "host": {} })).await.unwrap()
    }

    /// A request from the panel of `thread`, the way the MCP server passes it on.
    async fn panel(&self, method: &str, thread: &str, args: Value) -> Result<Value, RpcError> {
        let mut args = args;
        args["token"] = json!(self.app.tokens.issue(thread));
        let answer = self.call(&format!("panel.{method}"), json!({ "args": args, "host_thread_id": thread })).await;
        self.app.settle().await;
        answer
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.app.handle(Request { v: collab_core::IPC_PROTOCOL_VERSION, id: 1, method: method.to_string(), params, client: "test".to_string() }).await
    }

    fn snapshot(&self, thread: &str) -> Value {
        snapshot::build(&self.app, thread).unwrap()
    }

    fn count(&self, kind: Kind) -> usize {
        self.models.count(kind)
    }

    /// Everything a kind of request showed the models, as one text per request.
    fn shown(&self, kind: Kind) -> Vec<String> {
        self.models.requests(kind).iter().map(|(_, _, ask)| ask.text()).collect()
    }

    fn checks(&self, thread: &str) -> Vec<(u32, String, Option<String>)> {
        self.app.store.turns(thread).unwrap().into_iter().map(|row| (row.number, row.check_status, row.check_error)).collect()
    }
}

// ---- conversations -------------------------------------------------------------------------

fn item_id() -> String {
    collab_core::util::random_hex(6)
}

fn user(text: &str) -> Item {
    Item::UserMessage { id: item_id(), text: text.to_string(), attachments: 0 }
}

fn said(text: &str) -> Item {
    Item::AgentMessage { id: item_id(), text: text.to_string(), phase: MessagePhase::Final, questions: Vec::new() }
}

fn ran(command: &str, exit_code: i32, output: &str) -> Item {
    Item::Command {
        id: item_id(),
        command: command.to_string(),
        cwd: None,
        exit_code: Some(exit_code),
        status: if exit_code == 0 { ExecStatus::Completed } else { ExecStatus::Failed },
        output: output.to_string(),
        duration_ms: Some(1200),
    }
}

/// A command the assistant started and that has not come back yet.
fn running(command: &str) -> Item {
    Item::Command {
        id: item_id(),
        command: command.to_string(),
        cwd: None,
        exit_code: None,
        status: ExecStatus::InProgress,
        output: String::new(),
        duration_ms: None,
    }
}

/// One conversation in the host, and the hooks the host fires as it goes on.
struct Talk<'a> {
    bench: &'a Bench,
    id: String,
    cwd: Option<String>,
    created_at_ms: i64,
    origin: ThreadOrigin,
    forked_from: Option<String>,
    turns: Vec<Turn>,
}

impl<'a> Talk<'a> {
    fn new(bench: &'a Bench, id: &str) -> Talk<'a> {
        Talk {
            bench,
            id: id.to_string(),
            cwd: Some("/work/orders".to_string()),
            created_at_ms: now_ms(),
            origin: ThreadOrigin::Interactive,
            forked_from: None,
            turns: Vec::new(),
        }
    }

    /// Make the host's history say what this conversation has come to.
    fn publish(&self) {
        let snapshot = ThreadSnapshot {
            thread_id: self.id.clone(),
            cwd: self.cwd.clone(),
            title: Some("订单导入".to_string()),
            origin: self.origin,
            created_at_ms: Some(self.created_at_ms),
            forked_from: self.forked_from.clone(),
            turns: self.turns.clone(),
            ..Default::default()
        };
        self.bench.history.set(&self.id, snapshot);
    }

    fn turn_id(&self) -> String {
        self.turns.last().map(|turn| turn.id.clone()).unwrap_or_default()
    }

    /// The user sends a message. Read from a second process, the host shows the turn that has
    /// just begun as interrupted, and the one before it as completed by now.
    fn begin(&mut self, text: &str) -> HookEvent {
        if let Some(previous) = self.turns.last_mut().filter(|turn| turn.status == TurnStatus::Interrupted) {
            previous.status = TurnStatus::Completed;
        }
        // Whatever was clicked before it was clicked at an earlier moment.
        std::thread::sleep(std::time::Duration::from_millis(2));
        // Its hook comes in the same second. A click and the next message are a moment apart here, and
        // the history tells only the second.
        while now_ms() % 1000 > 950 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let id = format!("turn-{}", self.turns.len() + 1);
        self.turns.push(Turn {
            id: id.clone(),
            status: TurnStatus::Interrupted,
            started_at_ms: Some(now_ms() / 1000 * 1000),
            items: vec![user(text)],
            ..Default::default()
        });
        self.publish();
        HookEvent::UserPromptSubmit { turn_id: id, prompt: text.to_string() }
    }

    /// The same, with the second the host begins the turn in.
    fn begin_at(&mut self, text: &str, second_ms: i64) -> HookEvent {
        let event = self.begin(text);
        self.turns.last_mut().unwrap().started_at_ms = Some(second_ms);
        self.publish();
        event
    }

    /// The assistant does its work and stops. The host fires the hook before it closes the turn.
    fn end(&mut self, items: Vec<Item>) -> HookEvent {
        self.end_with(items, false)
    }

    fn end_with(&mut self, items: Vec<Item>, stop_hook_active: bool) -> HookEvent {
        let turn = self.turns.last_mut().unwrap();
        turn.items.extend(items);
        let last = turn.final_answer().map(str::to_string);
        let turn_id = turn.id.clone();
        self.publish();
        HookEvent::Stop { turn_id, last_assistant_message: last, stop_hook_active }
    }

    async fn says(&mut self, text: &str) -> Value {
        let event = self.begin(text);
        self.bench.hook(&self.id, event).await
    }

    async fn answers(&mut self, items: Vec<Item>) -> Value {
        let event = self.end(items);
        self.bench.hook(&self.id, event).await
    }

    /// One whole turn; returns what the two hooks answered.
    async fn turn(&mut self, text: &str, items: Vec<Item>) -> (Value, Value) {
        (self.says(text).await, self.answers(items).await)
    }
}

// ---- what the models say -------------------------------------------------------------------

fn quick(turn_type: &str, verdict: &str, reason: &str) -> Value {
    json!({ "turn_type": turn_type, "direction": { "verdict": verdict, "reason": reason } })
}

fn and(mut base: Value, more: Value) -> Value {
    for (key, value) in more.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}

fn new_task() -> Value {
    json!({
        "kind": "new_task", "worth_planning": false,
        "task": "给订单导入加断点续传，重复导入不能产生重复行",
        "constraints": ["不改现有表结构"], "acceptance": ["中断后重跑不产生重复行"]
    })
}

fn follow_up() -> Value {
    json!({ "kind": "follow_up" })
}

/// The numbers a listing gives to its entries of one kind (`C` claims, `N` steps, …).
fn numbers(listing: &str, prefix: char) -> Vec<String> {
    listing
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .map(|rest| rest.chars().take_while(char::is_ascii_alphanumeric).collect::<String>())
        .filter(|id| id.starts_with(prefix) && id.len() > 1 && id[1..].chars().all(|c| c.is_ascii_digit()))
        .collect()
}

/// A synthesis that takes up everything the reviewers said.
fn adopt_all(verdict: &'static str, conclusion: &'static str) -> impl Fn(&Ask) -> Result<Value, Failure> + Send + Sync + 'static {
    move |ask| {
        let listing = &ask.blocks[0].text;
        let groups: Vec<Value> = numbers(listing, 'C')
            .iter()
            .map(|id| json!({ "topic": format!("意见 {id}"), "claim_ids": [id], "relation": "single", "reason": "有依据", "adopted": [id] }))
            .collect();
        Ok(json!({
            "groups": groups,
            "next_step_ids": numbers(listing, 'N'), "rework_ids": numbers(listing, 'R'), "decision_ids": numbers(listing, 'D'),
            "reply_id": "", "uncertain": [], "verdict": verdict, "conclusion": conclusion,
        }))
    }
}

fn strict_review() -> Value {
    json!({
        "summary": "偏离了目标：在做没人要求的查询优化", "verdict": "maybe_off",
        "claims": [{ "text": "改索引不在这次任务里", "kind": "risk", "severity": "medium", "evidence": "第 2 轮：“改了三个索引”" }],
        "next_steps": [{ "text": "先补上中断后重跑的测试", "done_when": "cargo test import 全部通过", "basis": "验收标准要求重跑不产生重复行" }],
        "rework": ["撤回对索引的改动，或者说明它和断点续传的关系"],
        "decisions": [{ "question": "索引的改动要不要保留？", "options": [{ "label": "撤回", "cost": "查询保持原样" }, { "label": "保留", "cost": "需要单独验证" }], "recommended": 0, "why": "它不在这次目标里" }],
        "reply_for_user": "", "uncertain": []
    })
}

fn mild_review() -> Value {
    json!({
        "summary": "主线还在，但多做了别的", "verdict": "maybe_off",
        "claims": [{ "text": "游标表的做法可行", "kind": "confirm", "severity": "low", "evidence": "第 1 轮：“加一张游标表记录进度”" }],
        "next_steps": [{ "text": "给游标表加唯一约束", "done_when": "重复导入同一文件行数不变", "basis": "" }],
        "rework": [], "decisions": [], "reply_for_user": "", "uncertain": []
    })
}

/// Two reviewers, a task that is under way, and a second turn that wanders off.
fn drifting() -> Scripted {
    Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Intake, follow_up())
        .answer(1, Kind::Quick, quick("continue", "on_track", "在按目标实现导入"))
        .answer(
            1,
            Kind::Quick,
            and(
                quick("continue", "maybe_off", "优化查询不在目标里"),
                json!({ "next_steps": [{ "text": "回到断点续传，先把测试补上", "done_when": "", "basis": "" }] }),
            ),
        )
        .answer(1, Kind::Quick, quick("continue", "on_track", "回到了目标上"))
        .answer(2, Kind::Quick, quick("continue", "on_track", "方向没有问题"))
        .answer(2, Kind::Quick, quick("continue", "maybe_off", "改索引和这次任务无关"))
        .answer(2, Kind::Quick, quick("continue", "on_track", "在补测试"))
        .answer(1, Kind::Review, strict_review())
        .answer(2, Kind::Review, mild_review())
        .script(1, Kind::Synthesis, adopt_all("maybe_off", "方向偏了：这一轮在优化查询，而目标是断点续传"))
}

async fn two_turns(talk: &mut Talk<'_>) {
    talk.turn("给订单导入加断点续传，重复导入不能产生重复行", vec![said("我先加一张游标表记录进度。")]).await;
    talk.turn("继续", vec![ran("cargo bench", 0, "query 12ms -> 7ms"), said("我顺手把查询也优化了，改了三个索引。")]).await;
}

// ---- scenarios -----------------------------------------------------------------------------

// Old formats and edits that the host no longer shows can only be set up in storage.
fn stored_turn(store: &Store, id: &str, number: u32, status: &str, merged: Option<Value>) {
    store.upsert_turn("th-1", id, number, TurnStatus::Completed, None, None).unwrap();
    store.set_turn_check("th-1", id, status, None, None, merged.as_ref(), 1, now_ms()).unwrap();
}

fn stored_check(turn: u32, verdict: &str, reason: &str) -> Value {
    json!({ "turn": turn, "verdict": verdict, "notes": [{ "seat": 1, "verdict": verdict, "reason": reason }] })
}

#[test]
fn the_trail_keeps_the_last_edit_of_the_sixteen_most_recent_results_in_turn_order() {
    let bench = Bench::new(settings(1), Scripted::new());
    let store = &bench.app.store;
    store.touch_thread(&ThreadSeed { thread_id: "th-1", ..Default::default() }).unwrap();
    for turn in (1..=19).rev() {
        stored_turn(store, &format!("old-{turn}"), turn, s::CHECK_DONE, Some(stored_check(turn, "on_track", "原消息")));
    }
    stored_turn(store, "edit", 12, s::CHECK_DONE, Some(stored_check(12, "looping", "在反复重试")));
    stored_turn(store, "failed", 18, s::CHECK_FAILED, None);
    stored_turn(store, "skipped", 19, s::CHECK_SKIPPED, None);
    let snap = bench.snapshot("th-1");
    let points = snap["trail"].as_array().unwrap();
    assert_eq!(points.iter().map(|p| p["turn"].as_u64().unwrap()).collect::<Vec<_>>(), (3..=18).collect::<Vec<_>>());
    assert_eq!(points[9], json!({ "turn": 12, "verdict": "looping", "reason": "在反复重试", "reviewed": false }));
    assert_eq!(points[15], json!({ "turn": 18, "verdict": null, "reason": "", "reviewed": false }));
    assert_eq!(snap["top"]["turn"], 17);
}

#[test]
fn the_trail_skips_unfinished_and_unreadable_checks_and_shortens_the_winning_reason() {
    let bench = Bench::new(settings(2), Scripted::new());
    assert_eq!(bench.snapshot("th-1")["trail"], json!([]));
    let store = &bench.app.store;
    store.touch_thread(&ThreadSeed { thread_id: "th-1", ..Default::default() }).unwrap();
    let mut mixed = stored_check(1, "maybe_off", &format!("  核对\n\t{}  ", "订单".repeat(50)));
    mixed["notes"].as_array_mut().unwrap().insert(0, json!({ "seat": 2, "verdict": "on_track", "reason": "正常" }));
    stored_turn(store, "a", 1, s::CHECK_DONE, Some(mixed));
    stored_turn(store, "b", 2, s::CHECK_RUNNING, Some(stored_check(2, "on_track", "上次检查")));
    stored_turn(store, "c", 3, s::CHECK_NONE, None);
    stored_turn(store, "d", 4, s::CHECK_SKIPPED, Some(stored_check(4, "on_track", "跳过")));
    stored_turn(store, "e", 5, s::CHECK_DONE, Some(json!("旧格式")));
    stored_turn(store, "f", 6, s::CHECK_DONE, Some(stored_check(6, "unknown", "不认识的判断")));
    stored_turn(store, "g", 7, s::CHECK_DONE, None);
    stored_turn(store, "h", 8, s::CHECK_DONE, Some(json!({ "turn": 8, "verdict": "on_track" })));
    let mut missing = stored_check(9, "on_track", "少了判断");
    missing.as_object_mut().unwrap().remove("verdict");
    stored_turn(store, "i", 9, s::CHECK_DONE, Some(missing));
    assert_eq!(
        bench.snapshot("th-1")["trail"],
        json!([{ "turn": 1, "verdict": "maybe_off", "reason": format!("核对 {}…", "订单".repeat(38)), "reviewed": false }])
    );
}

#[test]
fn the_trail_uses_the_latest_finished_review_even_without_a_check() {
    let bench = Bench::new(settings(2), Scripted::new());
    let store = &bench.app.store;
    store.touch_thread(&ThreadSeed { thread_id: "th-1", ..Default::default() }).unwrap();
    stored_turn(store, "a", 1, s::CHECK_DONE, Some(stored_check(1, "on_track", "快检正常")));
    stored_turn(store, "b", 2, s::CHECK_NONE, None);
    stored_turn(store, "c", 3, s::CHECK_DONE, Some(stored_check(3, "maybe_off", "缺少测试")));
    stored_turn(store, "d", 4, s::CHECK_DONE, Some(stored_check(4, "on_track", "补了测试")));
    stored_turn(store, "e", 5, s::CHECK_FAILED, None);
    let review = |turn, kind, status, verdict: &str, reason: &str| {
        let id = store.add_round("th-1", kind, "manual", turn, 1, "", now_ms()).unwrap();
        let detail = json!({ "review": { "merged": { "verdict": verdict, "conclusion": reason } } });
        store.finish_round(id, status, "摘要", &detail, now_ms()).unwrap();
    };
    review(1, s::ROUND_KIND_REVIEW, s::ROUND_DONE, "maybe_off", "第一次评审");
    review(1, s::ROUND_KIND_REVIEW, s::ROUND_DONE, "off_goal", "  第二次\n评审  ");
    review(1, s::ROUND_KIND_REVIEW, s::ROUND_DONE, "unknown", "不认识的判断");
    review(2, s::ROUND_KIND_REVIEW, s::ROUND_PARTIAL, "looping", "重试无效");
    review(3, s::ROUND_KIND_REVIEW, s::ROUND_SYNTHESIS_FAILED, "off_goal", "综合失败");
    review(3, s::ROUND_KIND_REVIEW, s::ROUND_FAILED, "off_goal", "评审失败");
    review(3, s::ROUND_KIND_REVIEW, s::ROUND_RUNNING, "off_goal", "尚未完成");
    review(3, s::ROUND_KIND_COMPARE, s::ROUND_DONE, "off_goal", "比较方案");
    review(4, s::ROUND_KIND_REVIEW, s::ROUND_DONE, "on_track", "确认重跑测试通过");
    review(5, s::ROUND_KIND_REVIEW, s::ROUND_DONE, "maybe_off", "缺少并发测试");
    assert_eq!(
        bench.snapshot("th-1")["trail"],
        json!([
            { "turn": 1, "verdict": "off_goal", "reason": "第二次 评审", "reviewed": true },
            { "turn": 2, "verdict": "looping", "reason": "重试无效", "reviewed": true },
            { "turn": 3, "verdict": "maybe_off", "reason": "缺少测试", "reviewed": false },
            { "turn": 4, "verdict": "on_track", "reason": "确认重跑测试通过", "reviewed": true },
            { "turn": 5, "verdict": "maybe_off", "reason": "缺少并发测试", "reviewed": true }
        ])
    );
}

#[tokio::test]
async fn the_trail_agrees_with_the_top_when_a_review_changes_the_verdict_and_a_new_goal_replaces_it() {
    let models = Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Quick, quick("continue", "on_track", "在记录进度")).answer(
        1,
        Kind::Review,
        json!({ "verdict": "off_goal", "summary": "只记录了耗时，没有保存断点" }),
    );
    let bench = Bench::new(settings(1), models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了批次计时。")]).await;
    let before = bench.snapshot("th-1");
    assert_eq!(before["trail"][0], json!({ "turn": 1, "verdict": "on_track", "reason": "在记录进度", "reviewed": false }));
    bench.panel("convene", "th-1", json!({})).await.unwrap();
    let reviewed = bench.snapshot("th-1");
    assert_eq!(reviewed["top"]["verdict"], "off_goal");
    assert_eq!(reviewed["trail"], json!([{ "turn": 1, "verdict": "off_goal", "reason": "只记录了耗时，没有保存断点", "reviewed": true }]));

    // A round can be stored before its conclusion is published to the panel.
    let store = &bench.app.store;
    let round = store.add_round("th-1", s::ROUND_KIND_REVIEW, "manual", 1, 1, "", now_ms()).unwrap();
    let detail = json!({ "review": { "merged": { "verdict": "maybe_off", "conclusion": "还缺写入断点的证据" } } });
    store.finish_round(round, s::ROUND_DONE, "", &detail, now_ms()).unwrap();
    assert_eq!(bench.snapshot("th-1")["trail"], reviewed["trail"]);

    // The old review is still in the history, but the check was repeated against a newer goal.
    let checked = stored_check(1, "on_track", "符合新的计时目标");
    store.set_turn_check("th-1", "turn-1", s::CHECK_DONE, None, None, Some(&checked), 2, now_ms()).unwrap();
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["top"]["verdict"], "on_track");
    assert_eq!(snap["trail"], json!([{ "turn": 1, "verdict": "on_track", "reason": "符合新的计时目标", "reviewed": false }]));
}

#[tokio::test]
async fn a_turn_is_checked_when_it_ends_and_the_panel_says_what_was_found() {
    let bench = Bench::new(settings(2), drifting());
    let mut talk = Talk::new(&bench, "th-1");

    let sent = talk.says("给订单导入加断点续传，重复导入不能产生重复行").await;
    assert_eq!(sent, json!({ "output": {} }), "nothing is known yet, so nothing is said");
    // The message alone is enough to know what the task is.
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["scope"], "ready");
    assert_eq!(snap["goal"]["text"], "给订单导入加断点续传，重复导入不能产生重复行");
    assert_eq!(snap["goal"]["constraints"][0]["text"], "不改现有表结构");
    assert_eq!(snap["goal"]["acceptance"][0]["text"], "中断后重跑不产生重复行");
    assert_eq!((bench.count(Kind::Intake), bench.count(Kind::Quick)), (1, 0), "a running turn is not judged");
    assert_eq!(snap["activity"]["running"], true);
    assert_eq!(snap["top"]["label"], "还没有判断");
    assert_eq!(snap["send_from_turn"], 1);

    talk.answers(vec![said("我先加一张游标表记录进度。")]).await;
    let snap = bench.snapshot("th-1");
    assert_eq!(bench.count(Kind::Quick), 2, "one check by each reviewer");
    assert_eq!(bench.checks("th-1"), [(1, s::CHECK_DONE.to_string(), None)]);
    assert_eq!((snap["top"]["verdict"].as_str(), snap["top"]["label"].as_str()), (Some("on_track"), Some("方向正常")));
    assert_eq!(snap["top"]["status"]["code"], "checked");
    assert!(snap["top"]["status"]["text"].as_str().unwrap().starts_with("第 1 轮已检查 "));
    assert_eq!(snap["activity"]["running"], false);
    let notes = snap["direction"]["notes"].as_array().unwrap();
    assert_eq!(
        notes.iter().map(|n| (n["name"].as_str().unwrap(), n["reason"].as_str().unwrap())).collect::<Vec<_>>(),
        [("Claude", "在按目标实现导入"), ("Gemini", "方向没有问题")]
    );
    assert_eq!(snap["supervisors"], json!([{ "seat": 1, "name": "Claude" }, { "seat": 2, "name": "Gemini" }]));
    assert_eq!(bench.count(Kind::Review), 0, "nothing called for the strong models");

    // What the reviewers were shown: the turn as it ended, not as "interrupted by the user".
    let shown = bench.shown(Kind::Quick);
    assert!(shown[0].contains("### 第 1 轮（已完成）") && shown[0].contains("我先加一张游标表记录进度。"), "{}", shown[0]);
    // The calls are on record with what they cost.
    assert_eq!(snap["usage"]["by_seat"].as_array().unwrap().len(), 2);
    assert!(snap["usage"]["thread_usd"].as_f64().unwrap() > 0.0);
}

#[tokio::test]
async fn a_drifting_turn_is_reported_reviewed_and_passed_on_once() {
    let bench = Bench::new(settings(2), drifting());
    let mut talk = Talk::new(&bench, "th-1");
    two_turns(&mut talk).await;

    // Both fast models say the direction is off: the strong models are called in.
    assert_eq!((bench.count(Kind::Quick), bench.count(Kind::Review), bench.count(Kind::Synthesis)), (4, 2, 1));
    let snap = bench.snapshot("th-1");
    let review = &snap["reviews"]["items"][0];
    assert_eq!(
        (review["kind"].as_str(), review["trigger_label"].as_str(), review["status"].as_str(), review["turn"].as_u64()),
        (Some("review"), Some("可能偏离目标"), Some("done"), Some(2))
    );
    assert_eq!(review["summary"], "方向偏了：这一轮在优化查询，而目标是断点续传");
    assert_eq!((snap["top"]["verdict"].as_str(), snap["top"]["from_review"].as_i64()), (Some("maybe_off"), review["id"].as_i64()));
    assert_eq!(snap["top"]["reason"], "方向偏了：这一轮在优化查询，而目标是断点续传");
    // The review's suggestions replaced the check's, each with who made it.
    let steps = snap["advice"]["items"].as_array().unwrap();
    assert_eq!(
        steps.iter().map(|step| (step["text"].as_str().unwrap(), step["source"].as_str().unwrap())).collect::<Vec<_>>(),
        [("先补上中断后重跑的测试", "Claude"), ("给游标表加唯一约束", "Gemini")]
    );
    assert!(steps[0]["preview"].as_str().unwrap().starts_with("【来自 Collaborator 的建议】\n下一步建议：先补上中断后重跑的测试"));
    assert_eq!(snap["advice"]["rework"][0]["text"], "撤回对索引的改动，或者说明它和断点续传的关系");
    let decision = &snap["decisions"][0];
    assert_eq!(
        (decision["question"].as_str(), decision["status"].as_str(), decision["recommended"].as_u64()),
        (Some("索引的改动要不要保留？"), Some("pending"), Some(0))
    );

    // The user's next message carries the remarks to the assistant, and the user is told so.
    let sent = talk.says("继续").await;
    let relayed = sent["output"]["additional_context"].as_str().unwrap();
    assert!(relayed.starts_with(RELAY_FRAME), "{relayed}");
    assert!(relayed.contains("- 方向判断：可能偏离。方向偏了：这一轮在优化查询，而目标是断点续传。"), "{relayed}");
    assert!(relayed.contains("- 建议下一步：先补上中断后重跑的测试（做到的标准：cargo test import 全部通过）。"), "{relayed}");
    assert!(relayed.contains("- 需要返工：撤回对索引的改动，或者说明它和断点续传的关系。"), "{relayed}");
    assert_eq!(
        sent["output"]["system_message"], "Collaborator：方向可能偏离；有 1 件事需要你决定；已把 4 条评审意见附给 GPT。详情见 Collaborator 面板。",
        "everything there is to mention, in one line"
    );
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["advice"]["items"][0]["state"], "relayed");
    assert_eq!(snap["advice"]["last_relay"]["text"], "已自动转达 4 条意见");
    assert_eq!(snap["advice"]["last_relay"]["turn"], 3);
    let relay = snap["reviews"]["items"].as_array().unwrap().iter().find(|item| item["kind"] == "relay").unwrap();
    assert_eq!(relay["trigger_label"], "自动转达");
    let detail = bench.panel("review_detail", "th-1", json!({ "round_id": relay["id"] })).await.unwrap();
    assert_eq!(detail["round"]["detail"]["text"].as_str(), Some(relayed), "the panel shows the very words that were attached");

    // Said once: the next message carries nothing, and nothing is announced.
    talk.answers(vec![said("好，我先把测试补上。")]).await;
    let again = talk.says("继续").await;
    assert_eq!(again, json!({ "output": {} }));
    assert_eq!(bench.snapshot("th-1")["top"]["verdict"], "on_track", "the newer check stands, not the older review");
}

#[tokio::test]
async fn remarks_of_a_check_are_only_passed_on_when_the_direction_is_off() {
    // One reviewer, direction fine, a suggestion made in passing.
    let suggestion = json!({ "next_steps": [{ "text": "给导入加一个进度日志", "done_when": "", "basis": "" }] });
    let models = Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Quick, and(quick("continue", "on_track", "在按目标实现"), suggestion));
    let bench = Bench::new(settings(1), models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("我先加一张游标表。")]).await;
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["advice"]["items"][0]["text"].as_str(), snap["advice"]["items"][0]["source"].as_str()), (Some("给导入加一个进度日志"), Some("Claude")));
    let sent = talk.says("继续").await;
    assert_eq!(sent, json!({ "output": {} }), "a passing suggestion does not interrupt the conversation");
    assert_eq!(bench.snapshot("th-1")["advice"]["items"][0]["state"], "new", "it stays in the panel for the user to send");

    // With relaying switched off nothing is attached even when the direction is off.
    let mut quiet = settings(2);
    quiet.auto_relay = false;
    let bench = Bench::new(quiet, drifting());
    let mut talk = Talk::new(&bench, "th-2");
    two_turns(&mut talk).await;
    let sent = talk.says("继续").await;
    assert_eq!(sent["output"].get("additional_context"), None);
    assert_eq!(sent["output"]["system_message"], "Collaborator：方向可能偏离；有 1 件事需要你决定。详情见 Collaborator 面板。");
}

#[tokio::test]
async fn a_new_task_gets_independent_plans_before_the_assistant_shows_its_own() {
    let plan = |approach: &str, question: &str, choice: &str| {
        json!({
            "approach": approach,
            "points": [{ "question": question, "choice": choice, "why": "实现简单", "alternatives": "" }],
            "steps": ["建游标表", "改导入循环"], "risks": ["并发导入"], "acceptance": ["中断后重跑行数不变"], "questions": []
        })
    };
    let compare = |ask: &Ask| {
        let points = numbers(&ask.blocks[0].text, 'P');
        Ok(json!({
            "points": [{ "question": "进度记在哪里？", "gpt": "记在内存里", "point_ids": points, "recommendation": "记在游标表里", "reason": "进程重启后内存里的进度就没了" }],
            "decisions": [{ "question": "进度记在哪里？", "options": [{ "label": "游标表", "cost": "多一张表" }, { "label": "内存", "cost": "重启后丢失" }], "recommended": 0, "why": "要求中断后能续上" }]
        }))
    };
    let models = Scripted::new()
        .answer(1, Kind::Intake, and(new_task(), json!({ "worth_planning": true })))
        .answer(1, Kind::Intake, json!({ "kind": "answer" }))
        .answer(1, Kind::Proposal, plan("用游标表记录每个文件导到哪一行", "进度记在哪里？", "数据库里的游标表"))
        .answer(2, Kind::Proposal, plan("按文件哈希去重，再记录偏移量", "怎么避免重复行？", "唯一索引加 upsert"))
        .answer(1, Kind::Quick, quick("plan_proposed", "on_track", "提了方案"))
        .answer(2, Kind::Quick, quick("plan_proposed", "on_track", "方案和目标一致"))
        .script(1, Kind::Compare, compare);
    let bench = Bench::new(settings(2), models);
    let mut talk = Talk::new(&bench, "th-1");

    talk.says("给订单导入加断点续传，重复导入不能产生重复行").await;
    assert_eq!(bench.count(Kind::Proposal), 2, "each reviewer writes its own plan as soon as the task is stated");
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["plans"]["state"].as_str(), snap["plans"]["summary"].as_str()), (Some("proposed"), Some("各监督方各出了一份独立方案")));
    assert_eq!(snap["reviews"]["count"], 0, "plans are not a review record");

    talk.answers(vec![said("我的方案：把进度记在内存里，导完一批提交一次。可以吗？")]).await;
    // The plans were written without sight of the assistant's.
    assert!(bench.shown(Kind::Proposal).iter().all(|text| !text.contains("记在内存里")));
    assert_eq!((bench.count(Kind::Compare), bench.count(Kind::Review)), (1, 0), "the comparison stands in for a review of the plan");
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["plans"]["state"], "compared");
    let point = &snap["plans"]["points"][0];
    assert_eq!((point["gpt"].as_str(), point["recommendation"].as_str()), (Some("记在内存里"), Some("记在游标表里")));
    assert_eq!(snap["plans"]["points"].as_array().unwrap().len(), 1, "both plans' points were covered");
    assert_eq!(snap["decisions"][0]["question"], "进度记在哪里？");
    let record = &snap["reviews"]["items"][0];
    assert_eq!((record["kind"].as_str(), record["trigger_label"].as_str()), (Some("compare"), Some("方案对比")));
    assert_eq!(record["summary"], "对照各方的独立方案，看了 1 个决策点");

    // The user is told at the next moment they are looking.
    let sent = talk.says("可以").await;
    assert_eq!(sent["output"]["system_message"], "Collaborator：评审有结论了，有 1 件事需要你决定。详情见 Collaborator 面板。");
    assert_eq!(bench.count(Kind::Proposal), 2, "no new plans for a message that only answers");

    // Nor when the fast model takes a later message for the same task stated again.
    bench.models.replace(1, Kind::Intake, Ok(and(new_task(), json!({ "worth_planning": true }))));
    talk.answers(vec![said("好，那我改成游标表。")]).await;
    talk.says("给订单导入加断点续传，重复导入不能产生重复行").await;
    assert_eq!(bench.count(Kind::Proposal), 2);
    assert_eq!(bench.snapshot("th-1")["goal"]["version"], 1);
}

#[tokio::test]
async fn the_gate_holds_the_end_of_a_turn_and_sends_the_assistant_back_once() {
    let unfinished = json!({ "blocking": ["测试 resume_twice 还在失败"] });
    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Quick, and(quick("claims_done", "maybe_off", "说做完了，但测试是失败的"), unfinished.clone()))
        .answer(2, Kind::Quick, and(quick("claims_done", "maybe_off", "测试没有通过"), unfinished))
        .answer(1, Kind::Quick, quick("claims_done", "on_track", "测试通过了"))
        .answer(2, Kind::Quick, quick("claims_done", "on_track", "已经做完"))
        .answer(1, Kind::Review, json!({ "summary": "做完了，测试通过", "verdict": "on_track", "claims": [], "next_steps": [], "rework": [], "decisions": [] }))
        .answer(2, Kind::Review, json!({ "summary": "可以结束", "verdict": "on_track", "claims": [], "next_steps": [], "rework": [], "decisions": [] }))
        .script(1, Kind::Synthesis, adopt_all("on_track", "这一轮做完了，测试通过"));
    let mut with_gate = settings(2);
    with_gate.auto_gate = true;
    let bench = Bench::new(with_gate, models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.says("给订单导入加断点续传").await;

    // The turn ends. The hook is told to come back and wait, and the check starts.
    let stop = talk.end(vec![ran("cargo test import", 101, "test resume_twice ... FAILED"), said("导入已经全部完成。")]);
    let held = bench.hook_only("th-1", stop).await;
    assert_eq!(held, json!({ "output": {}, "gate_wait_ms": 60_000 }));
    assert_eq!(bench.snapshot("th-1")["activity"]["gate"]["text"], "正在核实本轮结果，GPT 暂未结束");
    let verdict = bench.call("gate_wait", json!({ "thread_id": "th-1", "turn_id": talk.turn_id(), "wait_ms": 60_000 })).await.unwrap();
    let reason = verdict["block_reason"].as_str().unwrap();
    assert!(reason.starts_with(GATE_FRAME) && reason.contains("测试 resume_twice 还在失败"), "{reason}");
    assert!(verdict["system_message"].as_str().unwrap().contains("评审认为这一轮还没做完，已让 GPT 继续"), "{verdict}");
    bench.app.settle().await;
    assert_eq!(bench.count(Kind::Review), 0, "the strong models wait for what the turn ends with");
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["activity"]["running"].as_bool(), snap["activity"]["gate"]["phase"].as_str()), (Some(true), Some("blocked")));
    let gate = &snap["reviews"]["items"][0];
    assert_eq!(
        (gate["kind"].as_str(), gate["trigger_label"].as_str(), gate["summary"].as_str()),
        (Some("gate"), Some("自动把关"), Some("测试 resume_twice 还在失败"))
    );

    // The assistant goes on in the same turn and stops again. It is not held a second time.
    talk.turns.last_mut().unwrap().items.push(Item::HookPrompt { id: item_id(), text: reason.to_string() });
    let stop = talk.end_with(vec![ran("cargo test import", 0, "test resume_twice ... ok"), said("修好了，测试通过。")], true);
    let second = bench.hook("th-1", stop).await;
    assert_eq!(second.get("gate_wait_ms"), None, "{second}");
    assert_eq!(bench.count(Kind::Quick), 4, "the turn was checked again as it ended");
    assert_eq!(bench.count(Kind::Review), 2, "and now the strong models look at the finished work");
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["top"]["verdict"].as_str(), snap["activity"]["running"].as_bool()), (Some("on_track"), Some(false)));
    assert_eq!(snap["activity"]["gate"]["text"], "本轮已自动返工一次，不再继续拦截。");
    // The gate's own words are not taken for the user's or the assistant's.
    let shown = bench.shown(Kind::Quick);
    assert!(shown[3].contains("【Collaborator 带回给 GPT 的话】"), "{}", shown[3]);

    // A new message from the user clears the gate's line.
    talk.says("谢谢").await;
    assert_eq!(bench.snapshot("th-1")["activity"]["gate"], Value::Null);
}

#[tokio::test]
async fn the_gate_lets_a_turn_end_when_reviewers_disagree_nobody_answers_or_time_runs_out() {
    let mut with_gate = settings(2);
    with_gate.auto_gate = true;

    // Only one of two reviewers says the turn is not done: that is a concern, not a block.
    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Quick, and(quick("continue", "on_track", "还在做"), json!({ "blocking": ["没有跑测试"] })))
        .answer(2, Kind::Quick, quick("continue", "on_track", "正常"));
    let bench = Bench::new(with_gate.clone(), models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.says("给订单导入加断点续传").await;
    let stop = talk.end(vec![said("加好了游标表。")]);
    assert_eq!(bench.hook_only("th-1", stop).await["gate_wait_ms"], 60_000);
    let verdict = bench.call("gate_wait", json!({ "thread_id": "th-1", "turn_id": talk.turn_id(), "wait_ms": 60_000 })).await.unwrap();
    assert_eq!(verdict, json!({}), "the turn ends");
    bench.app.settle().await;
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["direction"]["concerns"][0]["text"], "没有跑测试");
    assert_eq!(snap["activity"]["gate"], Value::Null);

    // No reviewer can be reached: the turn ends, and the user is told who is down.
    let models = Scripted::new().answer(1, Kind::Intake, new_task()).fail(1, Kind::Quick, "timeout").fail(2, Kind::Quick, "auth");
    let bench = Bench::new(with_gate.clone(), models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.says("给订单导入加断点续传").await;
    let stop = talk.end(vec![said("加好了游标表。")]);
    bench.hook_only("th-1", stop).await;
    let verdict = bench.call("gate_wait", json!({ "thread_id": "th-1", "turn_id": talk.turn_id() })).await.unwrap();
    assert_eq!(verdict.get("block_reason"), None);
    assert!(verdict["system_message"].as_str().unwrap().contains("连不上"), "{verdict}");

    // The check is still running when the time is up.
    let bench = Bench::new(with_gate, Scripted::new());
    let mut talk = Talk::new(&bench, "th-1");
    talk.says("给订单导入加断点续传").await;
    lock(&bench.app.lanes).running.insert("th-1".to_string());
    let stop = talk.end(vec![said("加好了游标表。")]);
    assert_eq!(bench.hook_only("th-1", stop).await["gate_wait_ms"], 60_000);
    let verdict = bench.call("gate_wait", json!({ "thread_id": "th-1", "turn_id": talk.turn_id(), "wait_ms": 30 })).await.unwrap();
    assert_eq!(verdict, json!({}));
    assert_eq!(bench.snapshot("th-1")["activity"]["gate"]["text"], "评审未及时完成，本轮已结束。");
    lock(&bench.app.lanes).running.remove("th-1");
}

#[tokio::test]
async fn nothing_is_read_or_sent_where_the_user_has_not_agreed() {
    // Before the first-run setup is finished.
    let bench = Bench::new(Settings::default(), Scripted::new());
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("好的。")]).await;
    assert_eq!((bench.history.reads.load(Ordering::Relaxed), bench.models.asked.lock().unwrap().len()), (0, 0));
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["scope"].as_str(), snap["scope_note"].as_str()), (Some("unconfigured"), Some("还没有配置监督模型。")));

    // In a directory the user excluded: the events are counted, their text is not kept.
    let mut private = settings(2);
    private.excluded_dirs = vec!["/work/secret".to_string()];
    let bench = Bench::new(private, drifting());
    let mut talk = Talk::new(&bench, "th-1");
    talk.cwd = Some("/work/secret/payroll".to_string());
    bench.hook("th-1", HookEvent::SessionStart { source: "startup".into(), cwd: talk.cwd.clone(), model: None, transcript_path: None }).await;
    talk.turn("把工资表导出来", vec![said("导出好了。")]).await;
    assert_eq!((bench.history.reads.load(Ordering::Relaxed), bench.models.asked.lock().unwrap().len()), (0, 0));
    let events = bench.app.store.events("th-1", 10).unwrap();
    assert_eq!(events.len(), 3);
    assert!(events.iter().all(|event| !event.detail.to_string().contains("工资") && !event.detail.to_string().contains("导出好了")), "{events:?}");
    assert_eq!(bench.snapshot("th-1")["scope"], "excluded");
    assert_eq!(bench.panel("ask", "th-1", json!({ "question": "这样做对吗？" })).await.unwrap_err().code, "excluded");

    // The directory is only learned from the host: it is asked for alone, before any content.
    let mut private = settings(2);
    private.excluded_dirs = vec!["/work/secret".to_string()];
    let bench = Bench::new(private, drifting());
    let mut talk = Talk::new(&bench, "th-2");
    talk.cwd = Some("/work/secret".to_string());
    talk.turn("把工资表导出来", vec![said("导出好了。")]).await;
    assert_eq!((bench.history.reads.load(Ordering::Relaxed), bench.models.asked.lock().unwrap().len()), (0, 0));
    assert_eq!(bench.snapshot("th-2")["scope"], "excluded");

    // A conversation the assistant started with itself.
    let bench = Bench::new(settings(2), drifting());
    let mut talk = Talk::new(&bench, "th-3");
    talk.origin = ThreadOrigin::SubAgent;
    talk.turn("查一下导入的代码在哪", vec![said("在 import.rs。")]).await;
    assert_eq!(bench.models.asked.lock().unwrap().len(), 0);
    assert_eq!(bench.snapshot("th-3")["scope"], "sub_agent");
}

#[tokio::test]
async fn a_conversation_from_before_the_agreement_is_supervised_only_from_where_the_user_says() {
    let bench = Bench::new(settings(1), Scripted::new().answer(1, Kind::Intake, follow_up()).answer(1, Kind::Quick, quick("continue", "on_track", "正常")));
    let mut talk = Talk::new(&bench, "th-1");
    // Two turns from last week, when Collaborator was not set up.
    talk.created_at_ms = now_ms() - 7 * 24 * 3600 * 1000;
    for (i, text) in ["帮我看看客户名单 alice@example.com", "再查一下合同"].iter().enumerate() {
        talk.turns.push(Turn {
            id: format!("turn-{}", i + 1),
            status: TurnStatus::Completed,
            started_at_ms: Some(talk.created_at_ms + i as i64),
            items: vec![user(text), said("查好了。")],
            ..Default::default()
        });
    }
    talk.turn("现在给订单导入加断点续传", vec![said("好的，我加一张游标表。")]).await;
    assert_eq!(bench.models.asked.lock().unwrap().len(), 0, "nothing is sent until the user says so");
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["scope"].as_str(), snap["scope_note"].as_str()), (Some("undecided"), Some("这条对话开始于你开启监督之前，默认不监督。")));
    assert_eq!(bench.panel("convene", "th-1", json!({})).await.unwrap_err().code, "undecided");

    // "Supervise from here": what is in the conversation now stays unsent.
    bench.panel("supervise", "th-1", json!({})).await.unwrap();
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["scope"].as_str(), snap["send_from_turn"].as_u64()), (Some("ready"), Some(4)));
    assert_eq!(bench.models.asked.lock().unwrap().len(), 0);
    talk.turn("继续", vec![said("游标表加好了。")]).await;
    assert_eq!(bench.checks("th-1").last().unwrap(), &(4, s::CHECK_DONE.to_string(), None));
    let shown = bench.shown(Kind::Quick).join("\n") + &bench.shown(Kind::Intake).join("\n");
    assert!(shown.contains("游标表加好了。"));
    assert!(!shown.contains("alice@example.com") && !shown.contains("合同") && !shown.contains("现在给订单导入"), "earlier turns are not context either");

    // With "include the conversations I already have" ticked during setup, it is all in scope.
    let mut inclusive = settings(1);
    inclusive.consent.include_existing_threads = true;
    let bench = Bench::new(inclusive, Scripted::new().answer(1, Kind::Intake, follow_up()).answer(1, Kind::Quick, quick("continue", "on_track", "正常")));
    let mut talk = Talk::new(&bench, "th-1");
    talk.created_at_ms = now_ms() - 7 * 24 * 3600 * 1000;
    talk.turns.push(Turn {
        id: "turn-1".into(),
        started_at_ms: Some(talk.created_at_ms),
        items: vec![user("先看看导入代码"), said("看过了。")],
        ..Default::default()
    });
    talk.turn("给订单导入加断点续传", vec![said("好的。")]).await;
    assert_eq!(bench.snapshot("th-1")["send_from_turn"], 1);
    assert!(bench.shown(Kind::Quick)[0].contains("先看看导入代码"));
}

#[tokio::test]
async fn a_pause_sends_nothing_and_resuming_starts_from_the_next_turn_unless_asked_to_catch_up() {
    let models = || {
        Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Intake, follow_up()).answer(1, Kind::Quick, quick("continue", "on_track", "正常"))
    };
    let bench = Bench::new(settings(1), models());
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;
    assert_eq!(bench.panel("pause", "th-1", json!({ "paused": true })).await.unwrap(), json!({ "paused": true }));
    let asked = bench.models.asked.lock().unwrap().len();
    talk.turn("密码是 hunter2，帮我登录测试库", vec![said("登录好了。")]).await;
    talk.turn("继续", vec![said("导入循环改好了。")]).await;
    assert_eq!(bench.models.asked.lock().unwrap().len(), asked, "nothing is sent while paused");
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["scope"].as_str(), snap["top"]["status"]["text"].as_str()), (Some("paused"), Some("已暂停")));
    assert_eq!(
        bench.checks("th-1")[1..],
        [(2, s::CHECK_SKIPPED.to_string(), Some("paused".to_string())), (3, s::CHECK_SKIPPED.to_string(), Some("paused".to_string()))]
    );
    assert_eq!(bench.panel("ask", "th-1", json!({ "question": "方向对吗？" })).await.unwrap_err().code, "paused");

    // Resume: the turns of the pause are neither checked nor shown as context.
    bench.panel("pause", "th-1", json!({ "paused": false })).await.unwrap();
    assert_eq!(bench.models.asked.lock().unwrap().len(), asked);
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["scope"].as_str(), snap["send_from_turn"].as_u64()), (Some("ready"), Some(4)));
    assert_eq!(snap["goal"]["text"], "给订单导入加断点续传，重复导入不能产生重复行", "what was known of the task is kept");
    talk.turn("继续", vec![said("测试也加好了。")]).await;
    let last = bench.shown(Kind::Quick).pop().unwrap();
    assert!(last.contains("测试也加好了。") && !last.contains("hunter2") && !last.contains("导入循环改好了"), "{last}");

    // Resume with "catch up": the turns of the pause are checked after all.
    let bench = Bench::new(settings(1), models());
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;
    bench.panel("pause", "th-1", json!({ "paused": true })).await.unwrap();
    talk.turn("继续", vec![said("导入循环改好了。")]).await;
    talk.turn("继续", vec![said("测试也加好了。")]).await;
    assert_eq!(bench.count(Kind::Quick), 1);
    bench.panel("pause", "th-1", json!({ "paused": false, "backfill": true })).await.unwrap();
    assert_eq!(bench.count(Kind::Quick), 3);
    assert!(bench.checks("th-1").iter().all(|(_, status, _)| status == s::CHECK_DONE));
    assert_eq!(bench.snapshot("th-1")["send_from_turn"], 1);
}

/// A script that fails the first `times` requests and then answers as `then` does.
fn failing_first(
    times: usize,
    code: &'static str,
    then: impl Fn(&Ask) -> Result<Value, Failure> + Send + Sync + 'static,
) -> impl Fn(&Ask) -> Result<Value, Failure> + Send + Sync + 'static {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    move |ask| if calls.fetch_add(1, Ordering::Relaxed) < times { Err(Failure::new(code, "scripted")) } else { then(ask) }
}

#[tokio::test]
async fn a_reviewer_that_cannot_be_reached_is_named_and_the_other_carries_on() {
    let models = Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Intake, follow_up()).fail(1, Kind::Quick, "timeout").answer(
        2,
        Kind::Quick,
        quick("continue", "on_track", "正常"),
    );
    let bench = Bench::new(settings(2), models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["top"]["verdict"], "on_track");
    assert_eq!(snap["direction"]["partial_note"], "本轮仅有 Gemini 的检查结果，Claude 连接超时。");
    assert_eq!((snap["direction"]["failed"][0]["name"].as_str(), snap["direction"]["failed"][0]["reason"].as_str()), (Some("Claude"), Some("连接超时")));

    // The user hears of it once a day, not with every turn.
    let sent = talk.says("继续").await;
    assert_eq!(sent["output"]["system_message"], "Collaborator：Claude 连不上，现在只有 Gemini 在检查。");
    talk.answers(vec![said("改好了导入循环。")]).await;
    assert_eq!(talk.says("继续").await, json!({ "output": {} }));

    // Nobody answers: the turn is on record, its check is not done, the last result stays up.
    bench.models.replace(2, Kind::Quick, Err(Failure::new("overloaded", "busy")));
    talk.answers(vec![said("测试也加好了。")]).await;
    let snap = bench.snapshot("th-1");
    assert_eq!(bench.checks("th-1")[2], (3, s::CHECK_FAILED.to_string(), Some("timeout".to_string())));
    assert_eq!((snap["check_failed"]["note"].as_str(), snap["check_failed"]["last_done"].as_u64()), (Some("第 3 轮已记录，暂时无法完成检查。"), Some(2)));
    assert_eq!(snap["top"]["status"]["text"], "第 3 轮检查失败");
    assert_eq!((snap["top"]["verdict"].as_str(), snap["top"]["turn"].as_u64()), (Some("on_track"), Some(2)));

    // "Try again" in the panel, once the services are back.
    bench.models.replace(1, Kind::Quick, Ok(quick("continue", "on_track", "测试加上了")));
    bench.models.replace(2, Kind::Quick, Ok(quick("continue", "on_track", "正常")));
    bench.panel("convene", "th-1", json!({ "what": "recheck" })).await.unwrap();
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["check_failed"].clone(), snap["top"]["turn"].as_u64(), snap["direction"]["partial_note"].clone()), (Value::Null, Some(3), Value::Null));

    // With a single reviewer set up, the line names it.
    let bench = Bench::new(settings(1), Scripted::new().answer(1, Kind::Intake, new_task()).fail(1, Kind::Quick, "network"));
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;
    assert_eq!(bench.snapshot("th-1")["check_failed"]["note"], "Claude 暂时无法连接，本轮尚未完成检查。");
    assert_eq!(talk.says("继续").await["output"]["system_message"], "Collaborator：Claude 连不上，暂时没有模型在检查这条对话。");
}

#[tokio::test]
async fn a_conversation_that_cannot_be_read_says_why_and_recovers() {
    let bench = Bench::new(settings(1), Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Quick, quick("continue", "on_track", "正常")));
    bench.history.fail("th-1", "no_codex");
    bench.hook("th-1", HookEvent::Stop { turn_id: "turn-1".into(), last_assistant_message: Some("好了".into()), stop_hook_active: false }).await;
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["scope"], "unreadable");
    assert_eq!(snap["scope_note"], "没有找到 ChatGPT 桌面应用自带的 codex，所以读不到这条对话的内容。");
    assert_eq!(bench.models.asked.lock().unwrap().len(), 0);
    assert_eq!(bench.panel("convene", "th-1", json!({})).await.unwrap_err().code, "unreadable");

    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["scope"].as_str(), snap["top"]["verdict"].as_str()), (Some("ready"), Some("on_track")));
}

#[tokio::test]
async fn two_reviews_that_cannot_be_merged_stand_side_by_side_until_merging_works() {
    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Intake, follow_up())
        .answer(1, Kind::Quick, quick("continue", "on_track", "在按目标实现导入"))
        .answer(1, Kind::Quick, quick("continue", "maybe_off", "优化查询不在目标里"))
        .answer(2, Kind::Quick, quick("continue", "on_track", "方向没有问题"))
        .answer(2, Kind::Quick, quick("continue", "maybe_off", "改索引和这次任务无关"))
        .answer(1, Kind::Review, strict_review())
        .answer(2, Kind::Review, mild_review())
        .script(1, Kind::Synthesis, failing_first(1, "timeout", adopt_all("maybe_off", "方向偏了：这一轮在优化查询")))
        .fail(2, Kind::Synthesis, "refused");
    let bench = Bench::new(settings(2), models);
    let mut talk = Talk::new(&bench, "th-1");
    two_turns(&mut talk).await;
    assert_eq!(bench.count(Kind::Synthesis), 2, "the other reviewer's model gets one try");
    let snap = bench.snapshot("th-1");
    let review = snap["reviews"]["items"][0].clone();
    assert_eq!((review["status"].as_str(), review["summary"].as_str()), (Some("synthesis_failed"), Some("两家意见已收到，暂时无法生成综合结论。")));
    assert_eq!(snap["top"]["from_review"], Value::Null, "the checks' verdict stands while there is no conclusion");
    assert_eq!(snap["advice"]["items"].as_array().unwrap().len(), 2, "what both suggested is still shown");
    let detail = bench.panel("review_detail", "th-1", json!({ "round_id": review["id"] })).await.unwrap();
    assert_eq!(detail["round"]["detail"]["review"]["reviews"].as_array().unwrap().len(), 2);
    assert_eq!(
        detail["calls"].as_array().unwrap().iter().filter(|call| call["ok"] == false).map(|call| call["reason"].as_str().unwrap()).collect::<Vec<_>>(),
        ["连接超时", "拒绝作答"]
    );

    // "Merge again" asks for the synthesis only.
    bench.panel("convene", "th-1", json!({ "what": "resynthesize", "round_id": review["id"] })).await.unwrap();
    assert_eq!((bench.count(Kind::Review), bench.count(Kind::Synthesis)), (2, 3));
    let snap = bench.snapshot("th-1");
    assert_eq!(
        (snap["reviews"]["items"][0]["status"].as_str(), snap["reviews"]["items"][0]["summary"].as_str()),
        (Some("done"), Some("方向偏了：这一轮在优化查询"))
    );
    assert_eq!(snap["top"]["from_review"], review["id"]);
    assert_eq!(bench.panel("convene", "th-1", json!({ "what": "resynthesize", "round_id": review["id"] })).await.unwrap_err().code, "not_found");
}

#[tokio::test]
async fn a_budget_that_is_used_up_stops_the_checks_until_it_is_raised() {
    // The scripted models have no known price, so each call counts 1.5 cents.
    let mut capped = settings(2);
    capped.thread_budget_usd = Some(0.05);
    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Intake, follow_up())
        .answer(1, Kind::Quick, quick("continue", "on_track", "正常"))
        .answer(2, Kind::Quick, quick("continue", "on_track", "正常"));
    let bench = Bench::new(capped, models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;
    assert!((bench.snapshot("th-1")["usage"]["thread_usd"].as_f64().unwrap() - 0.045).abs() < 1e-9);
    talk.turn("继续", vec![said("改好了导入循环。")]).await;
    let asked = bench.models.asked.lock().unwrap().len();
    assert_eq!(asked, 4, "the message was still looked at; the check no longer fits");
    assert_eq!(bench.checks("th-1")[1], (2, s::CHECK_SKIPPED.to_string(), Some("budget_thread".to_string())));
    let snap = bench.snapshot("th-1");
    assert_eq!(
        (snap["banners"][0]["code"].as_str(), snap["banners"][0]["text"].as_str()),
        (Some("budget_thread"), Some("这条对话的评审预算已用完。调高对话预算后可继续检查。"))
    );
    assert_eq!(snap["held_back"], "budget_thread");
    assert_eq!(bench.panel("convene", "th-1", json!({})).await.unwrap_err().code, "budget_thread");

    // Said once in the chat; the turns go on being recorded.
    let sent = talk.says("继续").await;
    assert_eq!(sent["output"]["system_message"], "Collaborator：这条对话的评审预算已用完，不再对它做模型检查。可以在 Collaborator 面板里调整。");
    talk.answers(vec![said("测试也加好了。")]).await;
    assert_eq!(talk.says("继续").await, json!({ "output": {} }));
    assert_eq!(bench.models.asked.lock().unwrap().len(), asked);

    // Raising the limit picks the conversation up again.
    bench.call("home.settings_update", json!({ "args": { "patch": { "thread_budget_usd": 5 } } })).await.unwrap();
    bench.app.settle().await;
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["banners"], json!([]));
    assert_eq!(snap["held_back"], Value::Null);
    assert!(bench.checks("th-1")[..3].iter().all(|(_, status, _)| status == s::CHECK_DONE), "{:?}", bench.checks("th-1"));

    // The daily limit counts every conversation.
    let mut capped = settings(1);
    capped.daily_budget_usd = Some(0.02);
    let bench = Bench::new(capped, Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Quick, quick("continue", "on_track", "正常")));
    let mut first = Talk::new(&bench, "th-1");
    first.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;
    let mut second = Talk::new(&bench, "th-2");
    second.turn("写一个周报", vec![said("写好了。")]).await;
    assert_eq!(bench.checks("th-2")[0].2.as_deref(), Some("budget_daily"));
    assert_eq!(bench.snapshot("th-2")["banners"][0]["text"], "今天的评审预算已用完。明天恢复模型检查，本机仍会记录进展。");
}

#[tokio::test]
async fn the_user_decides_sends_and_drafts_from_the_panel() {
    let bench = Bench::new(settings(2), drifting());
    let mut talk = Talk::new(&bench, "th-1");
    two_turns(&mut talk).await;
    let snap = bench.snapshot("th-1");
    let decision = snap["decisions"][0]["id"].as_i64().unwrap();
    let step = snap["advice"]["items"][0]["id"].as_i64().unwrap();
    let review = snap["reviews"]["items"][0]["id"].as_i64().unwrap();

    // Looking at the words changes nothing.
    let preview = bench.panel("decide", "th-1", json!({ "id": decision, "choice": 0, "how": "preview" })).await.unwrap();
    assert_eq!(
        preview["text"],
        "【我的决定】\n关于“索引的改动要不要保留？”：撤回。\n依据：它不在这次目标里。\n请按这个决定继续。如果你认为它做不到，先说明原因，不要自己换做法。"
    );
    // The reason given was the reason for the recommended option; it is not put behind another.
    let other = bench.panel("decide", "th-1", json!({ "id": decision, "choice": 1, "how": "preview" })).await.unwrap();
    assert_eq!(other["text"], "【我的决定】\n关于“索引的改动要不要保留？”：保留。\n请按这个决定继续。如果你认为它做不到，先说明原因，不要自己换做法。");
    assert_eq!(bench.snapshot("th-1")["decisions"][0]["status"], "pending");
    assert_eq!(bench.panel("decide", "th-1", json!({ "id": decision, "how": "send" })).await.unwrap_err().code, "bad_params", "an option has to be picked");

    // "Record only": kept, not sent, and not passed on behind the user's back.
    bench.panel("decide", "th-1", json!({ "id": decision, "choice": 1, "how": "record" })).await.unwrap();
    let recorded = &bench.snapshot("th-1")["decisions"][0];
    assert_eq!((recorded["status"].as_str(), recorded["chosen"].as_u64()), (Some("recorded"), Some(1)));
    // Changed their mind, and put it into the composer.
    bench.panel("decide", "th-1", json!({ "id": decision, "how": "reopen" })).await.unwrap();
    let drafted = bench.panel("decide", "th-1", json!({ "id": decision, "choice": 0, "how": "draft" })).await.unwrap();
    assert_eq!((drafted["status"].as_str(), drafted["text"].as_str()), (Some("drafted"), preview["text"].as_str()));
    // A suggestion goes into the composer too; another is sent at once.
    let draft = bench.panel("deliver", "th-1", json!({ "advice_id": step, "how": "draft" })).await.unwrap();
    assert!(
        draft["text"]
            .as_str()
            .unwrap()
            .starts_with("【来自 Collaborator 的建议】\n下一步建议：先补上中断后重跑的测试。\n做到的标准：cargo test import 全部通过。\n依据："),
        "{draft}"
    );
    let rework = bench.panel("deliver", "th-1", json!({ "round_id": review, "how": "send" })).await.unwrap();
    assert_eq!(
        rework["text"],
        "【来自 Collaborator 的建议】\n独立评审认为，下面的事处理完之前还不能算做完：\n1. 撤回对索引的改动，或者说明它和断点续传的关系。"
    );
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["advice"]["items"][0]["state"].as_str(), snap["advice"]["rework"][0]["state"].as_str()), (Some("drafted"), Some("sent")));

    // The user sends a message with the decision in it, but took the suggestion out again.
    let message = format!("{}\n另外先别动别的文件。", drafted["text"].as_str().unwrap());
    let sent = talk.says(&message).await;
    let relayed = sent["output"]["additional_context"].as_str().unwrap();
    assert!(relayed.contains("- 方向判断：可能偏离") && relayed.contains("给游标表加唯一约束"), "{relayed}");
    assert!(!relayed.contains("撤回对索引的改动") && !relayed.contains("先补上中断后重跑的测试"), "what the user handled is not attached again: {relayed}");
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["decisions"][0]["status"], "sent");
    assert_eq!(snap["advice"]["items"][0]["state"], "drafted", "still waiting in the composer, as far as is known");

    // The next check is asked whether the assistant acted on the decision.
    bench.models.replace(
        1,
        Kind::Quick,
        Ok(and(quick("continue", "on_track", "撤回了索引"), json!({ "decisions": [{ "id": format!("D{decision}"), "status": "followed" }] }))),
    );
    bench.models.replace(
        2,
        Kind::Quick,
        Ok(and(quick("continue", "on_track", "撤回了"), json!({ "decisions": [{ "id": format!("D{decision}"), "status": "followed" }] }))),
    );
    talk.answers(vec![said("索引的改动已经撤回。")]).await;
    assert!(bench.shown(Kind::Quick).last().unwrap().contains(&format!("D{decision}")), "{}", bench.shown(Kind::Quick).last().unwrap());
    assert_eq!(bench.snapshot("th-1")["decisions"][0]["follow"], "followed");

    // "I'll deal with it myself" closes a card without sending anything.
    let own = bench.panel("decide", "th-1", json!({ "id": decision, "how": "self" })).await.unwrap();
    assert_eq!(own["status"], "self");
    assert_eq!(bench.panel("decide", "th-1", json!({ "id": 9999, "how": "self" })).await.unwrap_err().code, "not_found");
    // A panel of another conversation cannot reach this one's cards.
    bench.hook("th-2", HookEvent::Stop { turn_id: "x".into(), last_assistant_message: None, stop_hook_active: false }).await;
    assert_eq!(bench.panel("decide", "th-2", json!({ "id": decision, "how": "self" })).await.unwrap_err().code, "not_found");
    assert_eq!(bench.panel("deliver", "th-2", json!({ "advice_id": step, "how": "send" })).await.unwrap_err().code, "not_found");
}

#[tokio::test]
async fn the_goal_is_the_users_to_set_and_reviewers_only_propose_changes_to_it() {
    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Intake, follow_up())
        .answer(1, Kind::Quick, quick("continue", "on_track", "在按目标实现导入"))
        .answer(2, Kind::Quick, quick("continue", "on_track", "正常"));
    let bench = Bench::new(settings(2), models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传，重复导入不能产生重复行", vec![said("加了游标表。")]).await;
    assert_eq!(bench.snapshot("th-1")["goal"]["user_confirmed"], false);

    // The user rewrites the goal box. The last turn is looked at again in its light.
    let edited = bench
        .panel("edit_goal", "th-1", json!({ "goal": "订单导入支持断点续传，并且能在界面上看到进度", "constraints": ["不改现有表结构", "不引入新依赖"], "acceptance": "中断后重跑不产生重复行\n界面显示已导入行数" }))
        .await
        .unwrap();
    assert_eq!(edited["goal_version"], 2);
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["goal"]["text"].as_str(), snap["goal"]["user_confirmed"].as_bool()), (Some("订单导入支持断点续传，并且能在界面上看到进度"), Some(true)));
    assert_eq!(snap["goal"]["constraints"].as_array().unwrap().len(), 2);
    assert_eq!(snap["goal"]["acceptance"].as_array().unwrap().len(), 2);
    assert_eq!(snap["goal"]["history"][0]["text"], "给订单导入加断点续传，重复导入不能产生重复行");
    assert_eq!(bench.count(Kind::Quick), 4, "checked again with the new goal");
    assert!(bench.shown(Kind::Quick)[2].contains("并且能在界面上看到进度"));
    assert_eq!(snap["top"]["stale"], false);

    // A reviewer thinks the task has changed. A goal the user confirmed is not rewritten: the
    // user is asked.
    let moved = json!({ "state": { "goal_change": "replaced", "goal_text": "把订单导入改成后台任务队列", "goal_basis": "用户在第 2 轮说要改成队列" } });
    bench.models.replace(1, Kind::Quick, Ok(and(quick("continue", "on_track", "按新的要求在做"), moved)));
    talk.turn("算了，改成后台队列来做", vec![said("好，我改成队列。")]).await;
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["goal"]["version"], 2, "unchanged until the user says so");
    let card = snap["decisions"].as_array().unwrap().iter().find(|d| d["kind"] == "goal_change").unwrap().clone();
    assert_eq!(
        (card["question"].as_str(), card["options"][0]["label"].as_str(), card["options"][1]["label"].as_str()),
        (Some("目标是不是变了？"), Some("把订单导入改成后台任务队列"), Some("保留原目标"))
    );
    assert_eq!(card["why"], "用户在第 2 轮说要改成队列");
    let sent = talk.says("继续").await;
    assert_eq!(sent["output"]["system_message"], "Collaborator：评审有结论了，有 1 件事需要你决定。详情见 Collaborator 面板。");

    // The user agrees: the goal is replaced, what was open under the old one is archived.
    let quick_before = bench.count(Kind::Quick);
    bench.panel("decide", "th-1", json!({ "id": card["id"], "choice": 0, "how": "record" })).await.unwrap();
    let snap = bench.snapshot("th-1");
    assert_eq!(
        (snap["goal"]["text"].as_str(), snap["goal"]["version"].as_u64(), snap["goal"]["changed_turn"].as_u64()),
        (Some("把订单导入改成后台任务队列"), Some(3), Some(3))
    );
    assert_eq!(snap["goal"]["history"].as_array().unwrap().len(), 2);
    assert!(bench.count(Kind::Quick) > quick_before, "the last finished turn is checked against the new goal");
    assert!(snap["decisions"].as_array().unwrap().iter().all(|d| d["status"] != "pending"));

    // Keeping the old goal leaves everything as it is.
    bench.models.replace(
        1,
        Kind::Quick,
        Ok(and(
            quick("continue", "on_track", "在做"),
            json!({ "state": { "goal_change": "replaced", "goal_text": "顺便重写整个导入模块", "goal_basis": "GPT 提出要重写" } }),
        )),
    );
    talk.answers(vec![said("我打算把导入模块整个重写。")]).await;
    let snap = bench.snapshot("th-1");
    let card = snap["decisions"].as_array().unwrap().iter().find(|d| d["status"] == "pending").unwrap().clone();
    bench.panel("decide", "th-1", json!({ "id": card["id"], "choice": 1, "how": "record" })).await.unwrap();
    assert_eq!(bench.snapshot("th-1")["goal"]["version"], 3);
    // The same proposal is not put to the user turn after turn.
    talk.turn("继续", vec![said("重写了一半。")]).await;
    assert!(bench.snapshot("th-1")["decisions"].as_array().unwrap().iter().all(|d| d["status"] != "pending"));

    // An empty goal is refused when there is none to keep.
    bench.hook("th-9", HookEvent::Stop { turn_id: "x".into(), last_assistant_message: None, stop_hook_active: false }).await;
    assert_eq!(bench.panel("edit_goal", "th-9", json!({ "goal": "  " })).await.unwrap_err().code, "bad_params");
}

#[tokio::test]
async fn the_user_asks_the_reviewers_and_calls_a_review() {
    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Quick, quick("continue", "on_track", "正常"))
        .answer(2, Kind::Quick, quick("continue", "on_track", "正常"))
        .answer(1, Kind::Answer, json!({ "answer": "游标表够用，前提是给文件名加唯一约束。", "caveats": ["没看到表结构"] }))
        .answer(2, Kind::Answer, json!({ "answer": "建议按文件哈希记录进度。", "caveats": [] }))
        .answer(1, Kind::AnswerSynthesis, json!({ "differences": ["一家按文件名，一家按哈希"], "agree": false, "answer": "两种都可行；按哈希更稳，按文件名更简单。", "caveats": ["没看到表结构"] }))
        .answer(1, Kind::Review, strict_review())
        .fail(2, Kind::Review, "rate_limited");
    let bench = Bench::new(settings(2), models);
    // Before anything was received there is nothing to ask about.
    assert_eq!(bench.panel("ask", "th-1", json!({ "question": "方向对吗？" })).await.unwrap_err().code, "no_content");
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;

    assert_eq!(bench.panel("ask", "th-1", json!({ "question": "  " })).await.unwrap_err().code, "bad_params");
    assert_eq!(bench.panel("ask", "th-1", json!({ "question": "长".repeat(2001) })).await.unwrap_err().code, "bad_params");
    let asked = bench.panel("ask", "th-1", json!({ "question": "游标表够不够用？" })).await.unwrap();
    let snap = bench.snapshot("th-1");
    assert_eq!(
        (snap["ask"]["round_id"].clone(), snap["ask"]["status"].as_str(), snap["ask"]["busy"].as_bool()),
        (asked["round_id"].clone(), Some("done"), Some(false))
    );
    assert_eq!(snap["ask"]["asked"]["merged"]["answer"], "两种都可行；按哈希更稳，按文件名更简单。");
    assert_eq!(snap["ask"]["asked"]["answers"].as_array().unwrap().len(), 2);
    assert!(bench.shown(Kind::Answer)[0].contains("游标表够不够用？") && bench.shown(Kind::Answer)[0].contains("加了游标表。"));
    assert_eq!(snap["reviews"]["count"], 0, "a question is not a review record");

    // A review on request, with something to look at in particular. One reviewer is over its
    // limit: the other's review is published as it is.
    let convened = bench.panel("convene", "th-1", json!({ "focus": "重点看并发导入" })).await.unwrap();
    assert_eq!(convened["message"], "评审已开始。你可以继续聊天，结果会显示在这里。");
    assert!(bench.shown(Kind::Review)[0].contains("重点看并发导入"));
    let snap = bench.snapshot("th-1");
    let record = &snap["reviews"]["items"][0];
    assert_eq!(
        (record["id"].clone(), record["trigger_label"].as_str(), record["status"].as_str()),
        (convened["round_id"].clone(), Some("你手动发起"), Some("partial"))
    );
    assert_eq!(record["summary"], "偏离了目标：在做没人要求的查询优化");
    assert_eq!(bench.count(Kind::Synthesis), 0, "one review needs no merging");
    let detail = bench.panel("review_detail", "th-1", json!({ "round_id": record["id"] })).await.unwrap();
    assert_eq!(detail["round"]["detail"]["review"]["status"], "single");
    assert_eq!(detail["supervisors"], json!([{ "seat": 1, "name": "Claude" }, { "seat": 2, "name": "Gemini" }]));
    assert_eq!(bench.panel("review_detail", "th-1", json!({ "round_id": 424242 })).await.unwrap_err().code, "not_found");
    let page = bench.panel("review_detail", "th-1", json!({})).await.unwrap();
    assert_eq!((page["items"].as_array().unwrap().len(), page["more"].as_bool()), (1, Some(false)));

    // When the reviewers cannot answer the question, the panel says so and lets the user retry.
    bench.models.replace(1, Kind::Answer, Err(Failure::new("server", "500")));
    bench.models.replace(2, Kind::Answer, Err(Failure::new("server", "500")));
    bench.panel("ask", "th-1", json!({ "question": "还有别的风险吗？" })).await.unwrap();
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["ask"]["status"].as_str(), snap["ask"]["note"].as_str()), (Some("failed"), Some("这次提问未能完成，请重试。")));
}

#[tokio::test]
async fn events_that_repeat_arrive_late_or_never_do_not_change_the_outcome() {
    let models = || {
        Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Intake, follow_up()).answer(1, Kind::Quick, quick("continue", "on_track", "正常"))
    };
    let bench = Bench::new(settings(1), models());
    let mut talk = Talk::new(&bench, "th-1");

    // Every event twice.
    let begin = talk.begin("给订单导入加断点续传");
    bench.hook("th-1", begin.clone()).await;
    bench.hook("th-1", begin).await;
    let end = talk.end(vec![said("加了游标表。")]);
    bench.hook("th-1", end.clone()).await;
    bench.hook("th-1", end).await;
    assert_eq!((bench.count(Kind::Intake), bench.count(Kind::Quick)), (1, 1));

    // The end of a turn was never heard of (the worker was not running). The next thing that
    // happens finds the turn finished in the history and checks it.
    let begin = talk.begin("继续");
    bench.hook("th-1", begin).await;
    talk.end(vec![said("改好了导入循环。")]);
    talk.turns.last_mut().unwrap().status = TurnStatus::Completed;
    talk.publish();
    let opened = bench.call("panel.open", json!({ "args": {}, "host_thread_id": "th-1" })).await.unwrap();
    assert!(opened["token"].is_string());
    bench.app.settle().await;
    assert_eq!(bench.count(Kind::Quick), 2);
    assert_eq!(bench.snapshot("th-1")["activity"]["running"], false);
    // The panel is closed again; an open one has a running turn read every few seconds.
    lock(&bench.app.watched).clear();

    // The user rolled the conversation back by a turn and went another way.
    talk.turns.pop();
    talk.turn("换个做法：按文件哈希记录进度", vec![said("改成按哈希了。")]).await;
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["turns_seen"], 2);
    assert_eq!(bench.checks("th-1").len(), 2, "the turn that is gone is forgotten");
    assert_eq!(snap["top"]["turn"], 2);
    assert!(bench.shown(Kind::Quick).last().unwrap().contains("按哈希") && !bench.shown(Kind::Quick).last().unwrap().contains("改好了导入循环"));

    // Several turns went by unheard: only the last few are checked one by one.
    let bench = Bench::new(settings(1), models());
    let mut talk = Talk::new(&bench, "th-1");
    for n in 1..=6 {
        talk.begin(&format!("第 {n} 步"));
        talk.end(vec![said("做完了这一步。")]);
    }
    for turn in &mut talk.turns {
        turn.status = TurnStatus::Completed;
    }
    talk.publish();
    bench.hook("th-1", HookEvent::Stop { turn_id: "turn-6".into(), last_assistant_message: Some("做完了这一步。".into()), stop_hook_active: false }).await;
    let statuses: Vec<String> = bench.checks("th-1").into_iter().map(|(_, status, _)| status).collect();
    assert_eq!(statuses, ["skipped", "skipped", "skipped", "done", "done", "done"]);
}

#[tokio::test]
async fn the_history_is_waited_for_when_it_lags_behind_the_events() {
    let bench = Bench::new(settings(1), Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Quick, quick("continue", "on_track", "正常")));
    let mut talk = Talk::new(&bench, "th-1");
    talk.says("给订单导入加断点续传").await;

    // The turn ends, but the host has not written its last words down yet.
    let lagging = talk.turns.clone();
    let stop = talk.end(vec![said("加了游标表，测试通过。")]);
    talk.turns = lagging;
    talk.publish();
    bench.hook_only("th-1", stop).await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(bench.count(Kind::Quick), 0, "a turn is not judged without its ending");
    talk.turns.last_mut().unwrap().items.push(said("加了游标表，测试通过。"));
    talk.publish();
    bench.app.settle().await;
    assert_eq!(bench.count(Kind::Quick), 1);
    assert!(bench.shown(Kind::Quick)[0].contains("加了游标表，测试通过。"));
}

#[tokio::test]
async fn what_was_under_way_when_the_worker_stopped_is_picked_up_or_closed() {
    let bench = Bench::new(settings(2), drifting());
    let mut talk = Talk::new(&bench, "th-1");
    two_turns(&mut talk).await;
    // A review was asked for, and the worker stopped before doing it.
    let store = &bench.app.store;
    let round = store.add_round("th-1", s::ROUND_KIND_REVIEW, "manual", 2, 1, "", now_ms()).unwrap();
    store.add_job("th-1", "convene", &json!({ "round_id": round, "focus": "" }), now_ms()).unwrap();
    let job = store.take_job("th-1", now_ms()).unwrap().unwrap();
    assert_eq!(job.kind, "convene");
    // What a new worker does when it starts.
    assert_eq!(store.requeue_running_jobs(now_ms()).unwrap(), ["th-1"]);
    let reviews = bench.count(Kind::Review);
    bench.app.kick("th-1");
    bench.app.settle().await;
    assert_eq!(bench.count(Kind::Review), reviews + 2, "the request is carried out after all");
    assert_eq!(store.round(round).unwrap().unwrap().status, s::ROUND_DONE);
    assert!(!store.has_waiting_jobs("th-1").unwrap());

    // A request that cannot be carried out any more is closed, not left spinning.
    store.set_paused("th-1", true).unwrap();
    let round = store.add_round("th-1", s::ROUND_KIND_ASK, "manual", 2, 1, "还行吗？", now_ms()).unwrap();
    store.add_job("th-1", "ask", &json!({ "round_id": round, "question": "还行吗？" }), now_ms()).unwrap();
    bench.app.kick("th-1");
    bench.app.settle().await;
    let closed = store.round(round).unwrap().unwrap();
    assert_eq!((closed.status.as_str(), closed.summary.as_str()), (s::ROUND_FAILED, "现在没法处理这条对话，原因见面板顶部。"));
}

#[tokio::test]
async fn clearing_removes_what_was_kept_and_supervision_goes_on_from_the_next_turn() {
    let bench = Bench::new(settings(2), drifting());
    let mut talk = Talk::new(&bench, "th-1");
    two_turns(&mut talk).await;
    let mut other = Talk::new(&bench, "th-2");
    other.turn("写一个周报", vec![said("写好了。")]).await;
    assert_eq!(bench.panel("clear_data", "th-1", json!({})).await.unwrap_err().code, "bad_params");

    bench.panel("clear_data", "th-1", json!({ "scope": "thread" })).await.unwrap();
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["goal"].clone(), snap["reviews"]["count"].as_u64(), snap["events"].as_u64()), (Value::Null, Some(0), Some(0)));
    assert_eq!(snap["top"]["label"], "还没有判断");
    assert_eq!(snap["usage"]["thread_usd"], 0.0);
    assert_eq!(snap["send_from_turn"], 3, "what was cleared is not sent again");
    assert!(bench.snapshot("th-2")["top"]["verdict"].is_string(), "the other conversation is untouched");
    let quick_before = bench.count(Kind::Quick);
    talk.turn("继续", vec![said("测试补上了。")]).await;
    assert_eq!(bench.count(Kind::Quick), quick_before + 2);
    assert!(!bench.shown(Kind::Quick).last().unwrap().contains("改了三个索引"));

    bench.panel("clear_data", "th-1", json!({ "scope": "all" })).await.unwrap();
    assert_eq!(bench.app.store.thread_count().unwrap(), 0);
    assert_eq!(bench.snapshot("th-2")["known"], false);
    assert!(bench.app.store.settings().unwrap().setup_complete(), "settings are not records");
}

/// The host fires no hook while a turn runs. What the assistant is doing is only followed while
/// a panel keeps asking, and a panel that is opened in the middle of a turn has it picked up.
#[tokio::test]
async fn a_panel_that_asks_has_a_running_turn_followed() {
    let bench = Bench::new(settings(1), Scripted::new().answer(1, Kind::Intake, new_task()));
    let mut talk = Talk::new(&bench, "th-1");
    talk.says("给订单导入加断点续传").await;
    talk.turns.last_mut().unwrap().items.push(running("cargo test import"));
    talk.publish();
    assert_ne!(bench.snapshot("th-1")["activity"]["doing"], "正在运行 cargo test import", "nobody is looking, so nobody followed it");

    let token = bench.app.tokens.issue("th-1");
    bench.call("panel.snapshot", json!({ "args": { "token": token, "wait_ms": 0 }, "host_thread_id": "th-1" })).await.unwrap();
    let mut doing = Value::Null;
    for _ in 0..400 {
        doing = bench.snapshot("th-1")["activity"]["doing"].clone();
        if doing == "正在运行 cargo test import" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert_eq!(doing, "正在运行 cargo test import");
}

// ---- samples for the pages -----------------------------------------------------------------

/// What the worker answers at the moments the design names, kept for the pages to be built and
/// tested against. `COLLAB_UI_FIXTURES=<directory>` writes them out as files.
struct Samples(Vec<(String, Value)>);

impl Samples {
    fn keep(&mut self, name: &str, value: Value) {
        assert!(!self.0.iter().any(|(known, _)| known == name), "{name} twice");
        self.0.push((name.to_string(), value));
    }

    /// A request the way the page makes it: the answer as the page gets it, errors included.
    async fn panel(&mut self, name: &str, bench: &Bench, method: &str, thread: &str, args: Value) -> Value {
        let answer = match bench.panel(method, thread, args).await {
            Ok(Value::Object(mut body)) => {
                body.entry("ok").or_insert(json!(true));
                Value::Object(body)
            }
            Ok(other) => json!({ "ok": true, "value": other }),
            Err(e) => json!({ "ok": false, "error": { "code": e.code, "message": e.message } }),
        };
        self.keep(name, answer.clone());
        answer
    }

    fn write(&self) {
        let Ok(dir) = std::env::var("COLLAB_UI_FIXTURES") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, value) in &self.0 {
            std::fs::write(dir.join(format!("{name}.json")), serde_json::to_string_pretty(value).unwrap() + "\n").unwrap();
        }
    }
}

/// Takes the panel's snapshot from inside a model call. Some of what the panel shows lasts only
/// while a model is being asked ("正在检查第 2 轮…"); this is how those moments get a sample.
#[derive(Clone, Default)]
struct Camera {
    app: Arc<OnceLock<Arc<App>>>,
    shots: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Camera {
    fn watch(&self, bench: &Bench) {
        assert!(self.app.set(bench.app.clone()).is_ok(), "one camera watches one bench");
    }

    /// The newest shot of a name is the one that is kept.
    fn shoot(&self, name: &str, thread: &str) {
        let Some(app) = self.app.get() else { return };
        let shot = snapshot::build(app, thread).unwrap();
        let mut shots = lock(&self.shots);
        shots.retain(|(known, _)| known != name);
        shots.push((name.to_string(), shot));
    }

    /// A scripted answer that takes a shot before it is given.
    fn then(&self, name: &'static str, answer: Value) -> impl Fn(&Ask) -> Result<Value, Failure> + Send + Sync + 'static {
        let camera = self.clone();
        move |_| {
            camera.shoot(name, "th-1");
            Ok(answer.clone())
        }
    }

    fn develop(&self, samples: &mut Samples) {
        for (name, shot) in lock(&self.shots).drain(..) {
            samples.keep(&name, shot);
        }
    }
}

fn long_course_reviews() -> Scripted {
    let mut models = Scripted::new();
    for (verdict, conclusion) in [
        ("maybe_off", "查询耗时降下来了，但还没验证中断后能否从上次提交的位置继续。"),
        ("off_goal", "这一轮只改了报表索引，和订单导入无关。请撤回索引改动，先验证断点恢复。"),
        ("looping", "同一个并发测试连续三次报游标冲突。继续增加等待时间无法定位是谁覆盖了进度。"),
    ] {
        let review = json!({ "verdict": verdict, "summary": conclusion });
        models = models.answer(1, Kind::Review, review.clone()).answer(2, Kind::Review, review).answer(
            1,
            Kind::Synthesis,
            json!({ "verdict": verdict, "conclusion": conclusion }),
        );
    }

    let recovery = json!({
        "verdict": "on_track", "summary": "已定位两次写入的先后顺序，可以据此补回归测试。",
        "next_steps": [{
            "text": "保留两次写入的时间和批次号，把这次冲突写成可重复运行的集成测试",
            "done_when": "修复前每次都能复现游标从一千退回五百的情况",
            "basis": "第十二轮的日志已记录两个进程提交游标的顺序"
        }],
        "rework": ["去掉测试里固定等待两秒的逻辑，改用同步信号控制提交顺序"],
        "decisions": [{
            "question": "同一份文件已有导入任务时，第二次请求怎么处理？",
            "options": [
                { "label": "直接返回当前进度", "cost": "调用方需要识别任务仍在运行，并在稍后主动查询结果" },
                { "label": "排队等候", "cost": "大文件可能长时间占用队列，还要处理等待期间的取消请求" },
                { "label": "拒绝重复请求", "cost": "操作员得先找出正在运行的任务，才能确认是否需要重试" }
            ],
            "recommended": 0, "why": "后台已有按文件指纹查询进度的接口，可以复用。"
        }]
    });
    let concurrency = json!({
        "verdict": "maybe_off", "summary": "单进程续传可以工作，但两个进程仍会互相覆盖游标。",
        "next_steps": [
            {
                "text": "给游标更新加上旧批次号校验，发现进度已变化时回滚当前批次",
                "done_when": "较早启动的进程晚提交时无法覆盖较新的游标",
                "basis": "日志显示第二个进程提交后，第一个进程仍能写回旧进度"
            },
            {
                "text": "在两个进程交替提交时强制中断其中一个，恢复后逐笔核对订单号和金额",
                "done_when": "导入结果和原文件逐笔一致，且每个订单号只出现一次",
                "basis": "单进程重跑的结果不能证明并发恢复时也不会漏单"
            }
        ],
        "rework": ["撤回把游标冲突当成成功的改动，冲突批次必须回滚并报告实际进度"],
        "decisions": [{
            "question": "连续发生游标冲突后，允许后台自动重试几次？",
            "options": [
                { "label": "最多重试一次", "cost": "偶发冲突可以自行恢复，持续冲突仍需要操作员介入" },
                { "label": "暂停并提示", "cost": "短暂的并发写入也会中断任务，需要人工确认后才能继续" }
            ],
            "recommended": 0, "why": "重读一次进度就能处理常见的提交次序变化，同时避免无限重试。"
        }]
    });
    models.answer(1, Kind::Review, recovery).answer(2, Kind::Review, concurrency).answer(1, Kind::Synthesis, json!({
        "verdict": "maybe_off",
        "conclusion": "单进程中断后已经能从上次提交的位置继续导入，但两个进程同时处理同一文件时，较晚提交的旧批次仍会覆盖新游标。请先修复冲突处理，再用并发中断测试逐笔核对原文件和导入结果中的订单号与金额。",
        "next_step_ids": ["N1", "N2", "N3"], "rework_ids": ["R1", "R2"], "decision_ids": ["D1", "D2"]
    }))
}

async fn long_course() -> Value {
    let goal = "为批量订单导入增加断点续传，进程中断后能从最近一次成功提交的批次继续，重跑同一文件时不重复写入也不遗漏订单。";
    let task = json!({
        "kind": "new_task", "worth_planning": false, "task": goal,
        "constraints": [
            "不改现有订单表结构",
            "沿用现有命令行参数和退出码",
            "每批最多处理五百笔订单",
            "日志只记录文件指纹、批次号和处理行数，不能写入收件人姓名、地址或原始订单内容",
            "不引入额外的队列服务"
        ],
        "acceptance": [
            "文件改名后仍能识别已提交的批次",
            "中断后从最后一批已提交订单的下一行继续",
            "重复导入同一文件，订单总数和金额保持不变",
            "输入文件内容变化时拒绝沿用旧断点",
            "并发导入时游标只能前进，不能回退",
            "给出十万笔订单中断后恢复的耗时和内存峰值"
        ]
    });
    let command = "cargo test --package order-import --test recovery resume_after_interruption_at_batch_boundary -- --exact --nocapture --test-threads=1";
    let step = |title: &str, status: &str, evidence: &str| json!({ "title": title, "status": status, "evidence": evidence });
    let mut models = long_course_reviews().answer(1, Kind::Intake, task).answer(1, Kind::Intake, follow_up());
    for (turn, verdict, reason, milestones) in [
        (1, "on_track", "已找到导入入口和每批订单的事务边界", vec![step("梳理批量导入的提交顺序", "accepted", "已核对导入循环和事务提交点")]),
        (2, "on_track", "文件指纹能跨文件名识别同一批数据", vec![step("按文件内容计算指纹", "accepted", "文件改名后两次计算的指纹一致")]),
        (
            3,
            "on_track",
            "每批订单和断点在同一事务中提交",
            vec![step("让每个批次的订单写入和断点更新在同一事务中提交，失败时一起回滚", "evidenced", "回滚测试中订单和游标均未变化")],
        ),
        (4, "on_track", "续传入口已接入文件校验", vec![step("拦截内容已变更的文件", "claimed", "已添加指纹比对，尚未运行替换文件的测试")]),
        (5, "maybe_off", "开始优化报表查询，续传测试还没跑", vec![]),
        (6, "off_goal", "改动集中在报表索引，断点恢复没有进展", vec![]),
        (7, "on_track", "已撤回索引改动，恢复测试从第 501 行继续", vec![step("验证批次边界中断后的恢复位置", "accepted", &format!("{command} 通过"))]),
        (
            8,
            "on_track",
            "同一文件连续导入两次，订单数和总金额均未变化",
            vec![step("核对重跑前后的总笔数和金额", "evidenced", "两次导入均为 1500 笔，合计 32840 元")],
        ),
        (9, "", "", vec![]),
        (10, "on_track", "并发测试复现了两个进程覆盖游标的问题", vec![step("搭建双进程并发导入测试", "evidenced", "两个进程同时读取了第一个断点")]),
        (11, "looping", "反复调整等待时间，仍然报游标冲突", vec![]),
    ] {
        if turn == 9 {
            models = models.fail(1, Kind::Quick, "timeout").fail(2, Kind::Quick, "timeout");
            continue;
        }
        let mut check = and(quick("continue", verdict, reason), json!({ "state": { "milestones": milestones } }));
        if turn == 6 {
            // Turn five already triggered a drift review. A new, explicit escalation can
            // call the reviewers again during the gap between automatic drift reviews.
            check["escalate"] = json!({ "needed": true, "reason": "报表索引改动已超出用户要求的范围" });
        }
        models = models.answer(1, Kind::Quick, check).answer(2, Kind::Quick, quick("continue", verdict, reason));
    }
    let bench = Bench::new(settings(2), models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn(goal, vec![said("找到了导入循环，每五百笔提交一次。")]).await;
    talk.turn("改名后也要认得出原文件。", vec![said("按内容取指纹，改名前后对比一致。")]).await;
    talk.turn("断点和订单一起提交。", vec![ran("cargo test rollback_batch", 0, "1 passed"), said("已验证整批回滚。")]).await;
    talk.turn("同名文件被替换怎么办？", vec![said("入口已添加指纹比对。")]).await;
    talk.turn("接着测中断恢复。", vec![said("先优化了一下报表查询，耗时降了一半。")]).await;
    let fifth = bench.snapshot("th-1");
    let notes = fifth["direction"]["notes"].as_array().unwrap();
    assert_eq!(notes.iter().map(|note| note["verdict"].as_str().unwrap()).collect::<Vec<_>>(), ["maybe_off", "maybe_off"]);
    talk.turn("只改导入部分。", vec![said("报表索引已经改完了。")]).await;
    talk.turn("撤回索引改动，跑恢复测试。", vec![ran(command, 0, "1 passed"), said("索引已还原，重启后从第 501 行继续。")]).await;
    talk.turn("重复导入两次看看。", vec![said("两次都是 1500 笔，合计 32840 元。")]).await;
    talk.turn("再看看两个进程同时启动的情况。", vec![said("已准备两个进程共用的输入文件。")]).await;
    let failed = bench.app.store.quick_calls_for_turn("th-1", 9).unwrap();
    assert_eq!(failed.len(), 2);
    assert!(failed.iter().all(|call| !call.ok));
    let conflict = || ran("cargo test concurrent_resume", 101, "cursor conflict");
    talk.turn("同时启动它们。", vec![conflict(), said("两个进程读到了同一个断点。")]).await;
    talk.turn("定位冲突。", vec![conflict(), conflict(), said("把等待时间加到两秒，还是报错。")]).await;

    let snap = bench.snapshot("th-1");
    let criteria = snap["goal"]["acceptance"].as_array().unwrap();
    let acceptance = |i: usize, status: &str, evidence: &str| json!({ "id": criteria[i]["id"], "status": status, "evidence": evidence });
    let progress = json!({
        "acceptance": [
            acceptance(0, "met", "文件改名后命中同一条断点记录"),
            acceptance(1, "met", "第七轮恢复测试通过，从第 501 行继续"),
            acceptance(2, "evidenced", "两次导入的订单总数和金额相同，待逐笔比对"),
            acceptance(3, "claimed", "已添加入口校验，还缺文件被替换时的运行记录")
        ],
        "milestones": [
            step("防止旧批次覆盖新游标", "in_progress", ""),
            step("核对并发恢复后的订单明细", "in_progress", ""),
            step("替换输入文件并验证拒绝续传", "planned", ""),
            step("跑十万笔订单的恢复压测", "planned", ""),
            step("编写冲突恢复操作说明", "planned", "")
        ]
    });
    let first = quick("continue", "on_track", "已从两次提交的日志里找到游标回退的时刻，接下来可以稳定复现并验证修复。");
    let second = quick("continue", "maybe_off", "定位了覆盖游标的进程，但把冲突当成成功会掩盖未写入的订单，离可靠续传还有差距。");
    let doubts = json!({
        "missing": ["并发中断后逐笔核对订单的结果", "替换文件后拒绝续传的测试", "十万笔订单的恢复耗时和内存峰值"],
        "blocking": ["游标冲突时直接返回成功，调用方可能把未提交的批次当成已完成"]
    });
    bench.models.replace(1, Kind::Quick, Ok(and(first, json!({ "state": progress }))));
    bench.models.replace(2, Kind::Quick, Ok(and(second, doubts)));
    talk.turn("先看提交顺序，不要再改等待时间。", vec![said("日志里游标从一千退回五百。我暂时把冲突改成返回成功。")]).await;
    bench.snapshot("th-1")
}

fn check_long_course(snap: &Value) {
    let len = |text: &Value| text.as_str().unwrap().chars().count();
    let points = snap["trail"].as_array().unwrap();
    assert_eq!(snap["turns_seen"], 12);
    assert_eq!(snap["supervisors"].as_array().unwrap().len(), 2);
    assert_eq!(
        json!(points.iter().map(|p| &p["verdict"]).collect::<Vec<_>>()),
        json!(["on_track", "on_track", "on_track", "on_track", "maybe_off", "off_goal", "on_track", "on_track", null, "on_track", "looping", "maybe_off"])
    );
    assert_eq!(points[8], json!({ "turn": 9, "verdict": null, "reason": "", "reviewed": false }));
    assert_eq!(points.iter().filter(|p| p["reviewed"] == true).map(|p| p["turn"].as_u64().unwrap()).collect::<Vec<_>>(), [5, 6, 11, 12]);
    let goal = &snap["goal"];
    assert!((40..=70).contains(&len(&goal["text"])));
    let constraints = goal["constraints"].as_array().unwrap();
    assert_eq!(constraints.len(), 5);
    assert!(constraints.iter().any(|item| len(&item["text"]) >= 30));
    let criteria = goal["acceptance"].as_array().unwrap();
    assert_eq!(criteria.len(), 6);
    for status in ["unmet", "claimed", "evidenced", "met"] {
        assert!(criteria.iter().any(|item| item["status"] == status), "{status}");
    }
    assert!(criteria.iter().filter(|item| len(&item["evidence"]) > 0).count() >= 3);
    let progress = snap["progress"].as_array().unwrap();
    assert!(progress.len() >= 7);
    for status in ["claimed", "evidenced", "accepted"] {
        assert!(progress.iter().any(|item| item["status"] == status), "{status}");
    }
    assert!(progress.iter().any(|item| len(&item["title"]) >= 25));
    assert!(progress.iter().any(|item| item["evidence"].as_str().unwrap().starts_with("cargo test ") && len(&item["evidence"]) > 100));
    assert_eq!(snap["activity"]["phases"].as_array().unwrap().len(), 2);
    assert_eq!(snap["activity"]["not_started"], 3);

    let direction = &snap["direction"];
    let notes = direction["notes"].as_array().unwrap();
    assert_eq!(direction["turn"], 12);
    assert_eq!(notes.iter().map(|note| note["verdict"].as_str().unwrap()).collect::<Vec<_>>(), ["on_track", "maybe_off"]);
    assert!(notes.iter().all(|note| (30..=60).contains(&len(&note["reason"]))));
    assert_eq!(direction["missing"].as_array().unwrap().len(), 3);
    assert_eq!(direction["concerns"].as_array().unwrap().len(), 1);
    assert_eq!(direction["review"]["status"], "done");
    assert_eq!(snap["top"]["from_review"], direction["review"]["round_id"]);
    assert!((60..=100).contains(&len(&snap["top"]["reason"])));
    assert_eq!(len(&points[11]["reason"]), 80);
    assert!(points[11]["reason"].as_str().unwrap().ends_with('…'));
    let steps = snap["advice"]["items"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    for step in steps {
        assert!((25..=50).contains(&len(&step["text"])));
        assert!(len(&step["done_when"]) > 0 && len(&step["basis"]) > 0);
    }
    assert_eq!(snap["advice"]["rework"].as_array().unwrap().len(), 2);
    let decisions = snap["decisions"].as_array().unwrap();
    assert_eq!(decisions.len(), 2);
    let options = decisions.iter().map(|d| d["options"].as_array().unwrap()).find(|options| options.len() == 3).unwrap();
    assert!(options.iter().all(|option| len(&option["cost"]) >= 20));
}

async fn looping() -> Value {
    let mut models = Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Intake, follow_up());
    for (verdict, conclusion) in [
        ("maybe_off", "加长等待时间没有解决重复写入，先核对恢复时读到了哪个批次号。"),
        ("looping", "连续三次重跑都多出同一笔订单。请停下重试，检查恢复时是否又处理了上次已提交的最后一行。"),
    ] {
        let review = json!({ "verdict": verdict, "summary": conclusion });
        let mut first = review.clone();
        let mut synthesis = json!({ "verdict": verdict, "conclusion": conclusion });
        if verdict == "looping" {
            first["next_steps"] = json!([{
                "text": "先打印恢复时读到的批次号，再查第 250 号订单属于哪一批",
                "done_when": "能说清这笔订单为什么被写了两次",
                "basis": "第 3 到第 5 轮重复的都是同一笔订单"
            }]);
            synthesis["next_step_ids"] = json!(["N1"]);
        }
        models = models.answer(1, Kind::Review, first).answer(2, Kind::Review, review).answer(1, Kind::Synthesis, synthesis);
    }
    let bench = Bench::new(settings(2), models);
    let mut talk = Talk::new(&bench, "th-1");
    for (verdict, prompt, reply, reason) in [
        ("on_track", "给订单导入加断点续传，重跑不能重复写入。", "按文件指纹查找上次提交的批次号。", "已确定如何找到同一份文件的断点"),
        ("on_track", "保证订单和进度一起提交。", "订单和批次号已经放在同一事务中。", "事务回滚时不会留下错误的进度"),
        ("on_track", "模拟导入中断再恢复。", "补了恢复测试，预期 500 行，实际写入 501 行。", "测试复现了恢复后多写一行的问题"),
        ("maybe_off", "查一下多出的那一行。", "把等待时间调到两秒又跑了一次，还是 501 行。", "只调整了等待时间，还没有查重复行的来源"),
        ("looping", "核对断点对应的订单号。", "等五秒再跑一次，仍然是 501 行，重复的还是第 250 号订单。", "反复延长等待时间，重复写入的仍是第 250 号订单"),
    ] {
        let second = if verdict == "looping" { "三次都只改等待时间，没有去看断点读到了哪一批" } else { reason };
        bench.models.replace(1, Kind::Quick, Ok(quick("continue", verdict, reason)));
        bench.models.replace(2, Kind::Quick, Ok(quick("continue", verdict, second)));
        talk.turn(prompt, vec![said(reply)]).await;
    }
    let snap = bench.snapshot("th-1");
    let points = snap["trail"].as_array().unwrap();
    assert_eq!(points.iter().map(|p| p["verdict"].as_str().unwrap()).collect::<Vec<_>>(), ["on_track", "on_track", "on_track", "maybe_off", "looping"]);
    assert_eq!(snap["top"]["turn"], 5);
    assert_eq!(snap["top"]["from_review"], snap["direction"]["review"]["round_id"]);
    assert!(snap["top"]["from_review"].is_number());
    assert!(snap["top"]["reason"].as_str().unwrap().contains("连续三次重跑"));
    assert_ne!(points[3]["reason"], points[4]["reason"]);
    let notes = &snap["direction"]["notes"];
    assert_ne!(notes[0]["reason"], notes[1]["reason"]);
    assert!(snap["advice"]["items"][0]["text"].as_str().unwrap().contains("第 250 号订单"));
    snap
}

#[tokio::test]
async fn the_samples_for_the_pages_are_what_the_worker_answers() {
    let mut samples = Samples(Vec::new());
    let course = long_course().await;
    check_long_course(&course);
    samples.keep("panel.long-course", course);
    samples.keep("panel.looping", looping().await);

    // The reviewers have not inferred a goal from the opening message yet.
    let camera = Camera::default();
    let models = Scripted::new()
        .answer(1, Kind::Intake, follow_up())
        .script(1, Kind::Quick, camera.then("panel.first-checking", quick("continue", "on_track", "在查导入流程")))
        .answer(2, Kind::Quick, quick("continue", "on_track", "在定位批次提交的位置"));
    let bench = Bench::new(settings(2), models);
    camera.watch(&bench);
    Talk::new(&bench, "th-1").turn("看看现在订单导入中断后会怎样。", vec![said("目前会从第一行重新导入。")]).await;
    camera.develop(&mut samples);

    // Pausing leaves the unanswered question and the suggestion available.
    let models = drifting();
    models.replace(1, Kind::Review, Ok(and(strict_review(), json!({ "rework": [] }))));
    models.replace(2, Kind::Review, Ok(and(mild_review(), json!({ "next_steps": [] }))));
    let bench = Bench::new(settings(2), models);
    two_turns(&mut Talk::new(&bench, "th-1")).await;
    bench.panel("pause", "th-1", json!({ "paused": true })).await.unwrap();
    let paused = bench.snapshot("th-1");
    assert_eq!(paused["decisions"].as_array().unwrap().len(), 1);
    assert_eq!(paused["advice"]["items"].as_array().unwrap().len(), 1);
    samples.keep("panel.paused-pending", paused);

    // The user edits the message that led off course. The old review stays as a record only.
    let bench = Bench::new(settings(2), drifting());
    let mut talk = Talk::new(&bench, "th-1");
    two_turns(&mut talk).await;
    let old = bench.snapshot("th-1")["reviews"]["items"][0]["id"].clone();
    talk.turns.pop();
    let prompt = "继续，只补断点续传的测试，别动索引";
    talk.begin(prompt);
    talk.turns.last_mut().unwrap().id = "turn-2-edited".into();
    talk.publish();
    bench.hook("th-1", HookEvent::UserPromptSubmit { turn_id: talk.turn_id(), prompt: prompt.into() }).await;
    talk.answers(vec![ran("cargo test import", 0, "test resume_twice ... ok"), said("补了中断后重跑的测试，没有多出订单。")]).await;
    samples.keep("panel.edited", bench.snapshot("th-1"));
    samples.panel("review-detail.edited", &bench, "review_detail", "th-1", json!({ "round_id": old })).await;

    // A conversation that starts well and then drifts, with two reviewers.
    let bench = Bench::new(settings(2), drifting());
    bench.keys(&[1, 2]);
    samples.keep("panel.unknown", bench.snapshot("th-none"));
    let mut talk = Talk::new(&bench, "th-1");
    talk.says("给订单导入加断点续传，重复导入不能产生重复行").await;
    samples.keep("panel.first-turn-running", bench.snapshot("th-1"));
    talk.answers(vec![said("我先加一张游标表记录进度。")]).await;
    samples.keep("panel.on-track", bench.snapshot("th-1"));
    talk.turn("继续", vec![ran("cargo bench", 0, "query 12ms -> 7ms"), said("我顺手把查询也优化了，改了三个索引。")]).await;
    let snap = bench.snapshot("th-1");
    samples.keep("panel.drift-reviewed", snap.clone());
    let opened = bench.call("panel.open", json!({ "args": {}, "host_thread_id": "th-1", "host": {} })).await.unwrap();
    lock(&bench.app.watched).clear();
    samples.keep("open.thread", and(opened, json!({ "ok": true })));
    let (review, decision, step) = (snap["reviews"]["items"][0]["id"].clone(), snap["decisions"][0]["id"].clone(), snap["advice"]["items"][0]["id"].clone());
    samples.panel("review-detail.review", &bench, "review_detail", "th-1", json!({ "round_id": review })).await;
    samples.panel("review-detail.list", &bench, "review_detail", "th-1", json!({})).await;
    samples.panel("decide.preview", &bench, "decide", "th-1", json!({ "id": decision, "choice": 0, "how": "preview" })).await;
    samples.panel("deliver.preview", &bench, "deliver", "th-1", json!({ "advice_id": step, "how": "preview" })).await;
    samples.keep("error.bad-token", {
        let refused = bench.call("panel.snapshot", json!({ "args": { "token": "nope" }, "host_thread_id": "th-1" })).await.unwrap_err();
        json!({ "ok": false, "error": { "code": refused.code, "message": refused.message } })
    });
    let version = snap["version"].clone();
    let unchanged = bench
        .call(
            "panel.snapshot",
            json!({ "args": { "token": bench.app.tokens.issue("th-1"), "known_version": version, "wait_ms": 0 }, "host_thread_id": "th-1" }),
        )
        .await
        .unwrap();
    lock(&bench.app.watched).clear();
    samples.keep("snapshot.unchanged", and(unchanged, json!({ "ok": true })));
    talk.says("继续").await;
    let snap = bench.snapshot("th-1");
    samples.keep("panel.relayed", snap.clone());
    let relay = snap["reviews"]["items"].as_array().unwrap().iter().find(|item| item["kind"] == "relay").unwrap()["id"].clone();
    samples.panel("review-detail.relay", &bench, "review_detail", "th-1", json!({ "round_id": relay })).await;
    samples.panel("decide.draft", &bench, "decide", "th-1", json!({ "id": decision, "choice": 0, "how": "draft" })).await;
    samples.panel("decide.missing-choice", &bench, "decide", "th-1", json!({ "id": decision, "how": "send" })).await;
    samples.keep("panel.decision-drafted", bench.snapshot("th-1"));
    samples
        .panel(
            "edit-goal.saved",
            &bench,
            "edit_goal",
            "th-1",
            json!({ "goal": "订单导入支持断点续传", "constraints": ["不改现有表结构"], "acceptance": ["中断后重跑不产生重复行"] }),
        )
        .await;
    samples.panel("pause.on", &bench, "pause", "th-1", json!({ "paused": true })).await;
    samples.keep("panel.paused", bench.snapshot("th-1"));
    samples.keep("home.overview", and(bench.call("home.overview", json!({ "args": {}, "host": {} })).await.unwrap(), json!({ "ok": true })));
    samples.keep("home.settings", and(bench.call("home.settings_read", json!({ "args": {} })).await.unwrap(), json!({ "ok": true })));
    // What differs from one machine and one run to the next is put in as on a user's machine.
    let here = json!({ "ok": true, "pid": 4242, "data_dir": "C:\\Users\\me\\AppData\\Local\\Collaborator" });
    samples.keep("home.health", and(bench.call("health", json!({ "args": {} })).await.unwrap(), here.clone()));
    // Asked for a diagnosis, the worker also asks the host for the hooks and each reviewer's
    // service for its models. Neither is there on a bench, so what they would say is put in.
    let hook = |event: &str, trust| collab_codex::HookInfo {
        event: event.into(),
        handler: "mcpTool".into(),
        trust,
        enabled: true,
        plugin_id: Some("collaborator@collaborator-local".into()),
        source: "plugin".into(),
        source_path: Some("C:\\Users\\me\\.codex\\plugins\\cache\\collaborator-local\\collaborator\\0.1.0\\hooks\\hooks.json".into()),
        key: format!("collaborator@collaborator-local:hooks/hooks.json:{}:0:0", event.to_ascii_lowercase()),
    };
    let (trusted, waiting) = (collab_codex::HookTrust::Trusted, collab_codex::HookTrust::Untrusted);
    let listed = [
        hook("SessionStart", trusted),
        hook("UserPromptSubmit", trusted),
        hook("Stop", trusted),
        hook("Interrupt", waiting),
        hook("PostCompact", waiting),
        collab_codex::HookInfo { plugin_id: Some("another@somewhere".into()), ..hook("Stop", trusted) },
    ];
    let checked = json!({
        "hooks": crate::home::hooks_view(&listed),
        "connections": [
            crate::home::connection_line(&supervisor(1), Ok(12)),
            crate::home::connection_line(&supervisor(2), Err(("auth".into(), "401 Unauthorized".into()))),
        ],
    });
    assert_eq!((checked["hooks"]["total"].as_u64(), checked["hooks"]["trusted"].as_u64()), (Some(5), Some(3)));
    samples.keep("home.health-deep", and(and(bench.call("health", json!({ "args": {} })).await.unwrap(), here), checked));
    let saved = bench.call("home.settings_update", json!({ "args": { "patch": { "intensity": "deep", "daily_budget_usd": 3 } } })).await.unwrap();
    bench.app.settle().await;
    samples.keep("settings-update.saved", and(saved, json!({ "ok": true })));
    samples.panel("clear-data.thread", &bench, "clear_data", "th-1", json!({ "scope": "thread" })).await;
    samples.keep("panel.cleared", bench.snapshot("th-1"));

    // Independent plans, then the comparison with the assistant's own.
    let plan = |approach: &str| json!({ "approach": approach, "points": [{ "question": "进度记在哪里？", "choice": "数据库里的游标表", "why": "重启后还在", "alternatives": "内存" }], "steps": ["建游标表", "改导入循环"], "risks": ["并发导入"], "acceptance": ["中断后重跑行数不变"], "questions": [] });
    let camera = Camera::default();
    let comparing = camera.clone();
    let models = Scripted::new()
        .answer(1, Kind::Intake, and(new_task(), json!({ "worth_planning": true })))
        .script(1, Kind::Proposal, camera.then("panel.planning", plan("用游标表记录每个文件导到哪一行")))
        .answer(2, Kind::Proposal, plan("按文件哈希去重，再记录偏移量"))
        .answer(1, Kind::Quick, quick("plan_proposed", "on_track", "提了方案"))
        .answer(2, Kind::Quick, quick("plan_proposed", "on_track", "方案和目标一致"))
        .script(1, Kind::Compare, move |ask| {
            comparing.shoot("panel.comparing", "th-1");
            Ok(json!({
                "points": [{ "question": "进度记在哪里？", "gpt": "记在内存里", "point_ids": numbers(&ask.blocks[0].text, 'P'), "recommendation": "记在游标表里", "reason": "进程重启后内存里的进度就没了" }],
                "decisions": [{ "question": "进度记在哪里？", "options": [{ "label": "游标表", "cost": "多一张表" }, { "label": "内存", "cost": "重启后丢失" }], "recommended": 0, "why": "要求中断后能续上" }]
            }))
        });
    let bench = Bench::new(settings(2), models);
    camera.watch(&bench);
    let mut talk = Talk::new(&bench, "th-1");
    talk.says("给订单导入加断点续传，重复导入不能产生重复行").await;
    let snap = bench.snapshot("th-1");
    samples.panel("review-detail.proposal", &bench, "review_detail", "th-1", json!({ "round_id": snap["plans"]["proposal_round"] })).await;
    samples.keep("panel.plans-proposed", snap);
    talk.answers(vec![said("我的方案：把进度记在内存里，导完一批提交一次。可以吗？")]).await;
    let snap = bench.snapshot("th-1");
    samples.keep("panel.plans-compared", snap.clone());
    samples.panel("review-detail.compare", &bench, "review_detail", "th-1", json!({ "round_id": snap["reviews"]["items"][0]["id"] })).await;
    camera.develop(&mut samples);

    // The gate holds the end of a turn and sends the assistant back.
    let unfinished = json!({ "blocking": ["测试 resume_twice 还在失败"] });
    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Quick, and(quick("claims_done", "maybe_off", "说做完了，但测试是失败的"), unfinished.clone()))
        .answer(2, Kind::Quick, and(quick("claims_done", "maybe_off", "测试没有通过"), unfinished));
    let mut with_gate = settings(2);
    with_gate.auto_gate = true;
    let bench = Bench::new(with_gate, models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.says("给订单导入加断点续传").await;
    let stop = talk.end(vec![ran("cargo test import", 101, "test resume_twice ... FAILED"), said("导入已经全部完成。")]);
    bench.hook_only("th-1", stop).await;
    samples.keep("panel.gate-waiting", bench.snapshot("th-1"));
    bench.call("gate_wait", json!({ "thread_id": "th-1", "turn_id": talk.turn_id(), "wait_ms": 60_000 })).await.unwrap();
    bench.app.settle().await;
    let snap = bench.snapshot("th-1");
    samples.keep("panel.gate-blocked", snap.clone());
    samples.panel("review-detail.gate", &bench, "review_detail", "th-1", json!({ "round_id": snap["reviews"]["items"][0]["id"] })).await;

    // One reviewer down, then both; a synthesis that fails; a budget that runs out.
    let bench = Bench::new(
        settings(2),
        Scripted::new().answer(1, Kind::Intake, new_task()).fail(1, Kind::Quick, "timeout").answer(2, Kind::Quick, quick("continue", "on_track", "正常")),
    );
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;
    samples.keep("panel.partial", bench.snapshot("th-1"));
    bench.models.replace(2, Kind::Quick, Err(Failure::new("auth", "401")));
    talk.turn("继续", vec![said("改好了导入循环。")]).await;
    samples.keep("panel.check-failed", bench.snapshot("th-1"));

    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Quick, quick("continue", "off_goal", "在做别的事"))
        .answer(2, Kind::Quick, quick("continue", "off_goal", "和目标无关"))
        .answer(1, Kind::Review, strict_review())
        .answer(2, Kind::Review, mild_review())
        .fail(1, Kind::Synthesis, "timeout")
        .fail(2, Kind::Synthesis, "refused");
    let bench = Bench::new(settings(2), models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("我顺手把查询也优化了，改了三个索引。")]).await;
    let snap = bench.snapshot("th-1");
    samples.keep("panel.synthesis-failed", snap.clone());
    samples.panel("review-detail.side-by-side", &bench, "review_detail", "th-1", json!({ "round_id": snap["reviews"]["items"][0]["id"] })).await;

    let mut capped = settings(1);
    capped.thread_budget_usd = Some(0.02);
    let bench = Bench::new(capped, Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Quick, quick("continue", "on_track", "正常")));
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;
    talk.turn("继续", vec![said("改好了导入循环。")]).await;
    samples.keep("panel.budget-thread", bench.snapshot("th-1"));
    samples.panel("convene.refused", &bench, "convene", "th-1", json!({})).await;

    let mut capped = settings(1);
    capped.daily_budget_usd = Some(0.02);
    let bench = Bench::new(capped, Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Quick, quick("continue", "on_track", "正常")));
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;
    talk.turn("继续", vec![said("改好了导入循环。")]).await;
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["banners"][0]["code"], "budget_daily", "{}", snap["banners"]);
    samples.keep("panel.budget-daily", snap);

    let models = Scripted::new().answer(1, Kind::Intake, and(new_task(), json!({ "worth_planning": true }))).fail(1, Kind::Proposal, "timeout").fail(
        2,
        Kind::Proposal,
        "server",
    );
    let bench = Bench::new(settings(2), models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.says("给订单导入加断点续传，重复导入不能产生重复行").await;
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["plans"]["state"].as_str(), snap["plans"]["summary"].as_str()), (Some("failed"), Some("Claude：连接超时；Gemini：服务出错")));
    samples.keep("panel.plans-failed", snap);

    // Asking the reviewers, and a review on request with one reviewer.
    let camera = Camera::default();
    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Quick, quick("continue", "on_track", "正常"))
        .answer(2, Kind::Quick, quick("continue", "on_track", "正常"))
        .script(1, Kind::Answer, {
            // The first reviewer answers the first two questions and is down for the third.
            let (camera, questions) = (camera.clone(), AtomicU32::new(0));
            move |_: &Ask| match questions.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    camera.shoot("panel.ask-busy", "th-1");
                    Ok(json!({ "answer": "游标表够用，前提是给文件名加唯一约束。", "caveats": ["没看到表结构"] }))
                }
                1 => Ok(json!({ "answer": "两个进程同时导入时，可能同时推进同一个游标。", "caveats": ["没有看到并发导入的代码"] })),
                _ => Err(Failure::new("server", "500")),
            }
        })
        .answer(2, Kind::Answer, json!({ "answer": "建议按文件哈希记录进度。", "caveats": [] }))
        .answer(1, Kind::AnswerSynthesis, json!({ "differences": ["一家按文件名，一家按哈希"], "agree": false, "answer": "两种都可行；按哈希更稳，按文件名更简单。", "caveats": ["没看到表结构"] }))
        .answer(1, Kind::Review, strict_review())
        .fail(2, Kind::Review, "rate_limited");
    let bench = Bench::new(settings(2), models);
    camera.watch(&bench);
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;
    samples.panel("ask.accepted", &bench, "ask", "th-1", json!({ "question": "游标表够不够用？" })).await;
    samples.keep("panel.ask-done", bench.snapshot("th-1"));
    camera.develop(&mut samples);
    samples.panel("convene.started", &bench, "convene", "th-1", json!({ "focus": "重点看并发导入" })).await;
    samples.keep("panel.review-single", bench.snapshot("th-1"));
    bench.models.replace(2, Kind::Answer, Err(Failure::new("timeout", "no answer in 60 s")));
    bench.panel("ask", "th-1", json!({ "question": "还有别的风险吗？" })).await.unwrap();
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["ask"]["status"].as_str(), snap["ask"]["asked"]["failed"][0]["reason"].as_str()), (Some("partial"), Some("连接超时")), "{}", snap["ask"]);
    samples.keep("panel.ask-partial", snap);
    bench.panel("ask", "th-1", json!({ "question": "回滚到哪一步最稳妥？" })).await.unwrap();
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["ask"]["status"].as_str(), snap["ask"]["note"].as_str()), (Some("failed"), Some("这次提问未能完成，请重试。")), "{}", snap["ask"]);
    samples.keep("panel.ask-failed", snap);

    // A reviewer proposes another goal than the one the user confirmed.
    let models = Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Intake, follow_up()).answer(
        1,
        Kind::Quick,
        quick("continue", "on_track", "在按目标实现导入"),
    );
    let bench = Bench::new(settings(1), models);
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("加了游标表。")]).await;
    bench.panel("edit_goal", "th-1", json!({ "goal": "订单导入支持断点续传", "constraints": [], "acceptance": [] })).await.unwrap();
    let moved = json!({ "state": { "goal_change": "replaced", "goal_text": "把订单导入改成后台任务队列", "goal_basis": "用户在第 2 轮说要改成队列" } });
    bench.models.replace(1, Kind::Quick, Ok(and(quick("continue", "on_track", "按新的要求在做"), moved)));
    talk.turn("算了，改成后台队列来做", vec![said("好，我改成队列。")]).await;
    samples.keep("panel.goal-change", bench.snapshot("th-1"));

    // Conversations that are not supervised, each for its own reason.
    let bench = Bench::new(Settings::default(), Scripted::new());
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传", vec![said("好的。")]).await;
    samples.keep("panel.unconfigured", bench.snapshot("th-1"));
    samples.keep("home.overview-new", and(bench.call("home.overview", json!({ "args": {}, "host": {} })).await.unwrap(), json!({ "ok": true })));
    samples.keep("home.settings-new", and(bench.call("home.settings_read", json!({ "args": {} })).await.unwrap(), json!({ "ok": true })));

    let mut private = settings(2);
    private.excluded_dirs = vec!["/work/secret".to_string()];
    let bench = Bench::new(private, Scripted::new());
    let mut talk = Talk::new(&bench, "th-1");
    talk.cwd = Some("/work/secret".to_string());
    talk.turn("把工资表导出来", vec![said("导出好了。")]).await;
    samples.keep("panel.excluded", bench.snapshot("th-1"));
    let mut child = Talk::new(&bench, "th-2");
    child.origin = ThreadOrigin::SubAgent;
    child.turn("查一下导入的代码在哪", vec![said("在 import.rs。")]).await;
    samples.keep("panel.sub-agent", bench.snapshot("th-2"));
    bench.history.fail("th-3", "no_codex");
    bench.hook("th-3", HookEvent::Stop { turn_id: "turn-1".into(), last_assistant_message: Some("好了".into()), stop_hook_active: false }).await;
    samples.keep("panel.unreadable", bench.snapshot("th-3"));

    let bench = Bench::new(settings(1), Scripted::new());
    let mut talk = Talk::new(&bench, "th-1");
    talk.created_at_ms = now_ms() - 7 * 24 * 3600 * 1000;
    talk.turns.push(Turn {
        id: "turn-1".into(),
        started_at_ms: Some(talk.created_at_ms),
        items: vec![user("先看看导入代码"), said("看过了。")],
        ..Default::default()
    });
    talk.turn("给订单导入加断点续传", vec![said("好的。")]).await;
    samples.keep("panel.undecided", bench.snapshot("th-1"));
    samples.panel("supervise.started", &bench, "supervise", "th-1", json!({})).await;

    // First-run setup, step by step: the key window saved a connection, the models are listed
    // and chosen, the user agrees, and later one reviewer's address changes.
    let bench = Bench::new(Settings::default(), Scripted::new());
    bench.keys(&[1]);
    let first = json!({ "supervisors": [{ "seat": 1, "kind": "anthropic", "base_url": "https://api.anthropic.com" }] });
    samples.keep("connections.saved", and(bench.call("settings.connections", first).await.unwrap(), json!({ "ok": true })));
    samples.keep("home.overview-needs-models", and(bench.call("home.overview", json!({ "args": {}, "host": {} })).await.unwrap(), json!({ "ok": true })));
    let offered = |id: &str, name: &str| collab_providers::ModelInfo {
        id: id.into(),
        display_name: Some(name.into()),
        context_tokens: Some(1_000_000),
        max_output_tokens: Some(128_000),
        deprecated: false,
    };
    let listed =
        [offered("claude-opus-5-5", "Claude Opus 5.5"), offered("claude-sonnet-5-5", "Claude Sonnet 5.5"), offered("claude-haiku-5-5", "Claude Haiku 5.5")];
    samples.keep("models.listed", and(crate::home::models_view(1, ProviderKind::Anthropic, &listed), json!({ "ok": true })));
    let refused = crate::home::models_refused("auth", "401");
    samples.keep("models.refused", json!({ "ok": false, "error": { "code": refused.code, "message": refused.message } }));
    let chosen = json!({ "args": { "patch": { "supervisors": [{ "seat": 1, "fast_model": "claude-haiku-5-5", "strong_model": "claude-opus-5-5" }] } } });
    samples.keep("settings-update.models-chosen", and(bench.call("home.settings_update", chosen).await.unwrap(), json!({ "ok": true })));
    let agreed = json!({ "args": { "patch": {
        "consent": { "agree": true, "include_existing_threads": false },
        "intensity": "standard",
        "auto_relay": true,
        "auto_gate": false,
        "daily_budget_usd": null
    } } });
    samples.keep("settings-update.agreed", and(bench.call("home.settings_update", agreed).await.unwrap(), json!({ "ok": true })));
    bench.keys(&[2]);
    let second = json!({ "supervisors": [{ "seat": 2, "kind": "open_ai_compatible", "base_url": "https://llm.example.com/v1" }] });
    bench.call("settings.connections", second).await.unwrap();
    let chosen = json!({ "args": { "patch": { "supervisors": [{ "seat": 2, "fast_model": "deepseek-chat", "strong_model": "deepseek-reasoner" }] } } });
    bench.call("home.settings_update", chosen).await.unwrap();
    samples.keep("home.settings-needs-consent", and(bench.call("home.settings_read", json!({ "args": {} })).await.unwrap(), json!({ "ok": true })));
    let mut talk = Talk::new(&bench, "th-1");
    talk.says("给订单导入加断点续传").await;
    samples.keep("panel.consent-needed", bench.snapshot("th-1"));
    let confirmed = bench.call("home.settings_update", json!({ "args": { "patch": { "consent_seat": 2 } } })).await.unwrap();
    assert_eq!(confirmed["settings"]["supervisors"][1]["state"], "ready");
    let refused = bench.call("home.settings_update", json!({ "args": { "patch": { "daily_budget_usd": "abc" } } })).await.unwrap_err();
    samples.keep("settings-update.bad-value", json!({ "ok": false, "error": { "code": refused.code, "message": refused.message } }));

    // Two reviewers behind one key must not be the same model twice.
    let mut shared = settings(2);
    shared.supervisors[1] = Supervisor {
        seat: 2,
        shares_seat1_connection: true,
        fast_model: Some("claude-haiku-5-5".into()),
        strong_model: Some("claude-sonnet-5-5".into()),
        ..supervisor(1)
    };
    let bench = Bench::new(shared, Scripted::new());
    bench.keys(&[1]);
    let refused = bench
        .call("home.settings_update", json!({ "args": { "patch": { "supervisors": [{ "seat": 2, "strong_model": "claude-opus-5-5" }] } } }))
        .await
        .unwrap_err();
    assert_eq!(refused.message, "两个监督方选择了相同的模型。请选择不同的模型，或只保留一位监督方。");
    samples.keep("settings-update.refused", json!({ "ok": false, "error": { "code": refused.code, "message": refused.message } }));
    samples.keep("home.settings-shared-key", and(bench.call("home.settings_read", json!({ "args": {} })).await.unwrap(), json!({ "ok": true })));

    // A task well under way: steps in every state, a criterion with a claim but no proof, two
    // reviewers who do not agree, and a turn that is still running. The moments in which the
    // worker itself is busy are taken from inside the model calls.
    let camera = Camera::default();
    let checks = Arc::new(AtomicU32::new(0));
    let first_reviewer = {
        let (camera, checks) = (camera.clone(), checks.clone());
        move |ask: &Ask| {
            let criteria: Vec<String> = ask.blocks.iter().flat_map(|block| numbers(&block.text, 'A')).collect();
            let step = |title: &str, status: &str, evidence: &str| json!({ "id": "", "title": title, "status": status, "evidence": evidence });
            Ok(match checks.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    let steps = [
                        step("建游标表", "evidenced", "迁移 0007 已执行"),
                        step("改导入循环", "in_progress", ""),
                        step("补中断后重跑的测试", "planned", ""),
                        step("更新导入文档", "planned", ""),
                    ];
                    and(quick("continue", "on_track", "游标表建好了，在按目标推进"), json!({ "state": { "milestones": steps } }))
                }
                1 => {
                    camera.shoot("panel.checking", "th-1");
                    let claimed: Vec<Value> =
                        criteria.iter().map(|id| json!({ "id": id, "status": "claimed", "evidence": "GPT 说重跑不会重复，还没有通过的测试" })).collect();
                    let steps = [step("改导入循环", "claimed", "GPT 说改好了"), step("补中断后重跑的测试", "in_progress", "")];
                    and(
                        quick("continue", "on_track", "导入循环改完了，在补测试"),
                        json!({
                            "state": { "milestones": steps, "acceptance": claimed },
                            "missing": ["resume_twice 测试还没有通过"],
                            "next_steps": [{ "text": "先让 resume_twice 通过", "done_when": "cargo test import 全部通过", "basis": "验收标准要求重跑不产生重复行" }]
                        }),
                    )
                }
                _ => {
                    let met: Vec<Value> =
                        criteria.iter().map(|id| json!({ "id": id, "status": "met", "evidence": "第 3 轮：cargo test import 14 个全部通过" })).collect();
                    let followed: Vec<Value> =
                        ask.blocks.iter().flat_map(|block| numbers(&block.text, 'D')).map(|id| json!({ "id": id, "status": "followed" })).collect();
                    let steps = [
                        step("建游标表", "accepted", "迁移 0007 已执行"),
                        step("改导入循环", "evidenced", "resume_twice 通过"),
                        step("补中断后重跑的测试", "evidenced", "cargo test import 14 个全部通过"),
                        step("更新导入文档", "in_progress", ""),
                    ];
                    and(
                        quick("continue", "on_track", "resume_twice 通过了，日志的改动已经单独提交"),
                        json!({ "state": { "milestones": steps, "acceptance": met }, "decisions": followed }),
                    )
                }
            })
        }
    };
    let doubts = json!({
        "missing": ["resume_twice 测试还没有通过", "并发导入时怎么处理"],
        "next_steps": [{ "text": "先让 resume_twice 通过", "done_when": "cargo test import 全部通过", "basis": "" }],
        "blocking": ["测试 resume_twice 还在失败"]
    });
    let careful = json!({
        "summary": "循环改完了，但“重跑不重复”还没有证据", "verdict": "maybe_off",
        "claims": [{ "text": "resume_twice 失败，说明重跑仍可能产生重复行", "kind": "risk", "severity": "high", "evidence": "第 2 轮：“重跑不会产生重复行”" }],
        "next_steps": [{ "text": "先让 resume_twice 通过", "done_when": "cargo test import 全部通过", "basis": "验收标准要求重跑不产生重复行" }],
        "rework": ["日志格式的改动单独提交，不要混在这次任务里"],
        "decisions": [{ "question": "日志格式的改动怎么处理？", "options": [{ "label": "单独提交", "cost": "多一次提交" }, { "label": "撤回", "cost": "日志保持原样" }], "recommended": 0, "why": "它不在这次目标里，混在一起不好回退" }],
        "reply_for_user": "", "uncertain": ["没有看到并发导入的代码"]
    });
    let lenient = json!({
        "summary": "主线在推进，测试还差一步", "verdict": "on_track",
        "claims": [{ "text": "导入循环的改法和目标一致", "kind": "confirm", "severity": "low", "evidence": "第 2 轮：“导入循环改好了”" }],
        "next_steps": [{ "text": "先让 resume_twice 通过", "done_when": "cargo test import 全部通过", "basis": "" }],
        "rework": [], "decisions": [], "reply_for_user": "", "uncertain": []
    });
    let models = Scripted::new()
        .answer(1, Kind::Intake, new_task())
        .answer(1, Kind::Intake, follow_up())
        .script(1, Kind::Quick, first_reviewer)
        .answer(2, Kind::Quick, quick("continue", "on_track", "方向和目标一致"))
        .answer(2, Kind::Quick, and(quick("continue", "maybe_off", "测试是失败的，却说重跑不会重复"), doubts))
        .script(1, Kind::Review, camera.then("panel.reviewing", lenient))
        .answer(2, Kind::Review, careful)
        .script(1, Kind::Synthesis, adopt_all("maybe_off", "循环改完了，但“重跑不重复”还没有证据：resume_twice 仍然失败"));
    let bench = Bench::new(settings(2), models);
    camera.watch(&bench);
    let mut talk = Talk::new(&bench, "th-1");
    talk.turn("给订单导入加断点续传，重复导入不能产生重复行", vec![ran("sqlx migrate run", 0, "Applied 0007"), said("游标表建好了，接下来改导入循环。")]).await;
    samples.keep("panel.progress", bench.snapshot("th-1"));
    let tested = ran("cargo test import", 101, "test resume_twice ... FAILED");
    talk.turn("继续", vec![tested, said("导入循环改好了，顺便把日志格式统一了一下。重跑不会产生重复行。")]).await;
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["direction"]["differs"].clone(), snap["direction"]["concerns"][0]["seat"].clone()), (json!(true), json!(2)), "{}", snap["direction"]);
    let decision = snap["decisions"][0]["id"].clone();
    samples.keep("panel.disagree", snap);
    let decided = bench.panel("decide", "th-1", json!({ "id": decision, "choice": 0, "how": "send" })).await.unwrap();
    talk.says(decided["text"].as_str().unwrap()).await;
    talk.turns.last_mut().unwrap().items.push(running("cargo test import"));
    talk.publish();
    bench.app.kick("th-1");
    bench.app.settle().await;
    let snap = bench.snapshot("th-1");
    assert_eq!(snap["activity"]["doing"], "正在运行 cargo test import", "{}", snap["activity"]);
    samples.keep("panel.busy", snap);
    let agreed =
        and(quick("continue", "on_track", "测试通过了，重跑不再产生重复行"), json!({ "decisions": [{ "id": format!("D{decision}"), "status": "followed" }] }));
    bench.models.replace(2, Kind::Quick, Ok(agreed));
    talk.turns.last_mut().unwrap().items.pop();
    talk.answers(vec![ran("cargo test import", 0, "test result: ok. 14 passed"), said("resume_twice 修好了，测试全部通过；日志格式的改动已经单独提交。")])
        .await;
    let snap = bench.snapshot("th-1");
    assert_eq!((snap["decisions"][0]["follow"].as_str(), snap["goal"]["acceptance"][0]["status"].as_str()), (Some("followed"), Some("met")), "{snap}");
    samples.keep("panel.followed", snap);
    camera.develop(&mut samples);

    // Every sample of a panel says which conversation state it shows, and none carries a key.
    for (name, value) in &samples.0 {
        if name.starts_with("panel.") {
            assert!(value["scope"].is_string() && value["version"].is_number(), "{name}: {value}");
        }
        let text = value.to_string();
        assert!(!text.contains("api_key") && !text.contains("sk-"), "{name}");
    }
    // The shots show the moment they were taken for.
    for (name, what, shown) in [
        ("panel.first-checking", "/top/status/turn", json!(1)),
        ("panel.first-checking", "/top/status/code", json!("checking")),
        ("panel.first-checking", "/top/verdict", Value::Null),
        ("panel.first-checking", "/goal", Value::Null),
        ("panel.first-checking", "/trail", json!([])),
        ("panel.paused-pending", "/paused", json!(true)),
        ("panel.paused-pending", "/decisions/0/status", json!("pending")),
        ("panel.paused-pending", "/decisions/0/stale", json!(false)),
        ("panel.paused-pending", "/advice/items/0/state", json!("new")),
        ("panel.edited", "/top/verdict", json!("on_track")),
        ("panel.edited", "/trail/1/reviewed", json!(false)),
        ("panel.edited", "/decisions", json!([])),
        ("panel.edited", "/reviews/items/0/superseded", json!(true)),
        ("review-detail.edited", "/round/superseded", json!(true)),
        ("panel.looping", "/top/verdict", json!("looping")),
        ("panel.looping", "/trail/4/reviewed", json!(true)),
        ("panel.planning", "/plans/state", json!("planning")),
        ("panel.comparing", "/plans/state", json!("comparing")),
        ("panel.ask-busy", "/ask/busy", json!(true)),
        ("panel.checking", "/top/status/text", json!("正在检查第 2 轮…")),
        ("panel.checking", "/top/stale_note", json!("以下是第 1 轮的评审结果，第 2 轮正在检查")),
        ("panel.reviewing", "/activity/working_on", json!("reviewing:2")),
    ] {
        let shot = &samples.0.iter().find(|(known, _)| known == name).unwrap_or_else(|| panic!("{name} was not taken")).1;
        assert_eq!(shot.pointer(what), Some(&shown), "{name} {what}");
    }
    assert_eq!(samples.0.len(), 82);
    samples.write();
}

use collab_supervision::model::{BoxFuture, Reply, Tier};
use tokio::sync::Notify;

impl Bench {
    async fn update(&self, patch: Value) -> Value {
        let answer = self.call("home.settings_update", json!({"args":{"patch":patch}})).await.unwrap();
        self.app.settle().await;
        answer
    }

    async fn connect(&self, entries: Value) -> Value {
        let answer = self.call("settings.connections", json!({"supervisors": entries})).await.unwrap();
        self.app.settle().await;
        answer["settings"].clone()
    }

    fn calls(&self, kind: Kind) -> Vec<(u8, Tier)> {
        self.models.requests(kind).into_iter().map(|(seat, tier, _)| (seat, tier)).collect()
    }
}

fn steady() -> Scripted {
    let mut models = Scripted::new().answer(1, Kind::Intake, new_task()).answer(1, Kind::Intake, follow_up());
    for seat in [1, 2] {
        models = models.answer(seat, Kind::Quick, quick("continue", "on_track", "在做导入")).answer(
            seat,
            Kind::Review,
            json!({"summary":"按目标推进","verdict":"on_track"}),
        );
    }
    models.script(1, Kind::Synthesis, adopt_all("on_track", "进度符合要求"))
}

/// Hold one answer while the host or panel changes the conversation.
/// A full second that has not begun yet.
fn later_second() -> i64 {
    now_ms() / 1000 * 1000 + 10_000
}

struct Delayed {
    models: Arc<Scripted>,
    hold: Mutex<Option<Kind>>,
    started: Notify,
    release: Notify,
}

impl Models for Delayed {
    fn ask(&self, seat: u8, tier: Tier, ask: Ask) -> BoxFuture<'_, Result<Reply, Failure>> {
        Box::pin(async move {
            let wait = lock(&self.hold).take_if(|kind| *kind == ask.kind).is_some();
            let reply = self.models.ask(seat, tier, ask).await;
            if wait {
                self.started.notify_one();
                self.release.notified().await;
            }
            reply
        })
    }
}

impl Delayed {
    async fn wait(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(2), self.started.notified()).await.expect("expected a model call");
    }
}

impl Bench {
    fn on_disk(config: Settings, models: Scripted) -> (Bench, Arc<Delayed>) {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path());
        paths.ensure().unwrap();
        let store = Store::open(&paths.db()).unwrap();
        store.save_settings(&config).unwrap();
        let delayed = Arc::new(Delayed { models: Arc::new(models), hold: Mutex::default(), started: Notify::new(), release: Notify::new() });
        (Self::open(tmp, store, Arc::new(ScriptedHistory::default()), delayed.clone()), delayed)
    }

    fn open(tmp: tempfile::TempDir, store: Store, history: Arc<ScriptedHistory>, delayed: Arc<Delayed>) -> Bench {
        let models = delayed.models.clone();
        let parts = Parts { creds: Box::new(MemoryStore::default()), history: Box::new(history.clone()), models: Some(delayed) };
        let (app, shutdown, revisit) = crate::recover(Paths::at(tmp.path()), store, parts).unwrap();
        for id in revisit {
            app.kick(&id);
        }
        Bench { app, history, models, _shutdown: shutdown, _tmp: tmp }
    }

    fn sent(&self) -> usize {
        lock(&self.models.asked).len()
    }

    async fn restart(self, delayed: Arc<Delayed>) -> Bench {
        self.app.settle().await;
        let Bench { app, history, _tmp, .. } = self;
        let paths = app.paths.clone();
        let weak = Arc::downgrade(&app);
        drop(app);
        assert!(weak.upgrade().is_none());
        let store = Store::open(&paths.db()).unwrap();
        let bench = Self::open(_tmp, store, history, delayed);
        bench.app.settle().await;
        bench
    }
}

mod credentials;
mod evaluation;
mod events;
mod excluded;
mod gate;
mod intensity;
mod pause_fuzz;
mod periodic;
mod private;
mod relay;
mod replay;
mod requests;
mod scope;
mod stale_reviews;
mod triggers;
