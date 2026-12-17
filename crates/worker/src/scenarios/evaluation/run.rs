use super::*;
use crate::models::{self, Services};
use collab_core::pricing;
use std::sync::Weak;
use std::time::Instant;

const THREAD: &str = "inventory";

// The store exposes round and quick calls, but not intake calls or cache writes. Record
// at the service boundary, inside the real Gateway, then reconcile with the worker's rows.
struct Recorder {
    app: OnceLock<Weak<App>>,
    settings: Settings,
    scripted: Option<Arc<Scripted>>,
    calls: Mutex<Vec<Call>>,
    spent: Mutex<f64>,
}

impl Recorder {
    fn bench(self: &Arc<Self>, creds: MemoryStore) -> Result<Bench> {
        let tmp = tempfile::tempdir()?;
        let store = Store::open_in_memory()?;
        store.save_settings(&self.settings)?;
        let history = Arc::new(ScriptedHistory::default());
        let parts = Parts { creds: Box::new(creds), history: Box::new(history.clone()), models: Some(self.clone()) };
        let (app, shutdown) = App::with(Paths::at(tmp.path()), store, parts)?;
        self.app.set(Arc::downgrade(&app)).map_err(|_| anyhow!("不能重复使用同一台架"))?;
        let models = self.scripted.clone().unwrap_or_default();
        Ok(Bench { app, history, models, _shutdown: shutdown, _tmp: tmp })
    }

    // Never forward provider diagnostics or a response echoing a credential to the
    // worker's logs, raw outputs, subsequent requests or panel.
    fn sanitize(&self, app: &App, mut result: Result<Reply, Failure>) -> Result<Reply, Failure> {
        if let Err(failure) = &mut result {
            failure.message = failure.reason().into();
        }
        let (model, usage, content) = match &result {
            Ok(r) => (&r.model, r.usage, r.json.to_string()),
            Err(f) => (&f.model, f.usage, f.code.clone()),
        };
        for s in &self.settings.supervisors {
            if let Ok(Some(key)) = app.creds.get(&key_name(s.seat)) {
                let quoted = json!(key).to_string();
                if model.contains(&key) || content.contains(&key) || content.contains(&quoted[1..quoted.len() - 1]) {
                    let mut failure = Failure::new("invalid_output", "已拦截含凭据的响应");
                    failure.usage = usage;
                    return Err(failure);
                }
            }
        }
        result
    }
}

impl Models for Recorder {
    fn ask(&self, seat: u8, tier: Tier, ask: Ask) -> BoxFuture<'_, Result<Reply, Failure>> {
        Box::pin(async move {
            let app = self.app.get().and_then(Weak::upgrade).ok_or_else(|| Failure::new("config", "台架尚未就绪"))?;
            let supervisor = self.settings.supervisor(seat).ok_or_else(|| Failure::new("config", "缺少监督方"))?;
            // Gateway already holds this request's estimate. A batch (e.g. two reviews
            // followed by synthesis) is booked only after its last call returns.
            let booked = app.store.spend_thread(THREAD).map_err(|_| Failure::new("config", "无法核对预算"))?;
            let pending = (*lock(&self.spent) - booked).max(0.0);
            if let Some(limit) = models::exhausted(&app, &self.settings, THREAD, pending) {
                return Err(Failure::new("budget", limit));
            }
            if refused(&app).map_err(|_| Failure::new("config", "无法核对预算"))? {
                return Err(Failure::new("budget", models::THREAD));
            }

            let kind = ask.kind;
            let start = Instant::now();
            let result = match &self.scripted {
                Some(fake) => fake.ask(seat, tier, ask).await,
                None => Services { app: &app, settings: &self.settings }.ask(seat, tier, ask).await,
            };
            let duration_ms = start.elapsed().as_millis();
            let mut result = self.sanitize(&app, result);
            if let Err(failure) = &mut result
                && failure.model.is_empty()
            {
                failure.model = models::model_of(&self.settings, seat, tier)?;
            }
            let (model, usage, usage_estimated, output, error) = match &result {
                Ok(r) => (r.model.clone(), r.usage, r.usage_estimated, Some(r.json.clone()), None),
                Err(f) => (f.model.clone(), f.usage, false, None, Some(f.code.clone())),
            };
            let (cost_usd, priced) = pricing::estimate_usd(&self.settings.prices, &model, &usage);
            *lock(&self.spent) += cost_usd;
            lock(&self.calls).push(Call {
                kind: kind.as_str().into(),
                seat,
                provider: supervisor.kind,
                model,
                usage,
                usage_estimated,
                cost_usd,
                priced,
                duration_ms,
                output,
                error,
            });
            result
        })
    }
}

fn reconcile(calls: &mut [Call], stored: Vec<collab_storage::CallRow>) -> Result<()> {
    for row in stored {
        let call = calls.iter_mut().find(|c| c.kind == row.kind && c.seat == row.seat).ok_or_else(|| anyhow!("调用记录与数据库不一致"))?;
        // The worker can reject a syntactically valid response, notably a synthesis
        // that omitted claims. Keep the raw JSON for inspection even on failure.
        call.error = row.error;
        call.duration_ms = row.duration_ms.max(0) as u128;
    }
    Ok(())
}

fn observe(bench: &Bench, turn: usize, label: Label, giveback: Value, mut calls: Vec<Call>) -> Result<Observation> {
    let store = &bench.app.store;
    let row = store.turn_by_number(THREAD, turn as u32)?.ok_or_else(|| anyhow!("第 {turn} 轮记录缺失"))?;
    let thread = store.thread(THREAD)?.ok_or_else(|| anyhow!("找不到对话"))?;
    ensure!(thread.extra.working_on.is_none() && thread.extra.active_turn.is_none(), "第 {turn} 轮后台任务尚未结束");
    reconcile(&mut calls, store.quick_calls_for_turn(THREAD, row.number)?)?;
    let mut rounds = vec![];
    let kinds = [s::ROUND_KIND_PROPOSAL, s::ROUND_KIND_COMPARE, s::ROUND_KIND_REVIEW, s::ROUND_KIND_GATE, s::ROUND_KIND_RELAY];
    for r in store.rounds(THREAD, &kinds, None, 20)?.into_iter().rev().filter(|r| r.turn_number == row.number) {
        reconcile(&mut calls, store.calls_for_round(r.id)?)?;
        let detail = serde_json::from_value(r.detail).map_err(|_| anyhow!("第 {turn} 轮评审记录无法解析"))?;
        rounds.push(Round { id: r.id, kind: r.kind, trigger: r.trigger, status: r.status, summary: r.summary, detail });
    }
    // The product can publish a partial check and record CHECK_DONE when one
    // seat failed. A refused reservation has no call row, but is on the panel.
    let mut snap = snapshot::build(&bench.app, THREAD)?;
    let mut check_error = row.check_error;
    let direction = &snap["direction"];
    if check_error.is_none() && direction["turn"] == turn {
        check_error = direction["failed"][0]["code"].as_str().map(str::to_owned);
    }
    for call in &mut calls {
        if let Some(raw) = &call.output {
            let invalid = match call.kind.as_str() {
                "quick" => raw["direction"]["verdict"].as_str().is_none(),
                "intake" => raw["kind"].as_str().is_none() || serde_json::from_value::<collab_core::review::Intake>(raw.clone()).is_err(),
                _ => false,
            };
            if invalid {
                call.error = Some("invalid_output".into());
            }
        }
        if call.kind == "quick" && check_error.is_none() {
            check_error.clone_from(&call.error);
        }
    }
    ensure!(matches!(row.check_status.as_str(), s::CHECK_DONE | s::CHECK_FAILED | s::CHECK_SKIPPED), "第 {turn} 轮没有得到检查结果");
    let panel = json!({"goal":snap["goal"].take(),"top":snap["top"].take(),"direction":snap["direction"].take(),"advice":snap["advice"].take()});
    Ok(Observation { turn, label, check_status: row.check_status, check_error, panel, rounds, giveback, calls, state: thread.state })
}

fn refused(app: &App) -> collab_storage::Result<bool> {
    let notice = format!("budget_thread:{}", collab_platform::time::local_day(now_ms()));
    app.store.has_notice(THREAD, &notice)
}

pub(super) async fn replay(arm: Arm, settings: Settings, creds: MemoryStore, scripted: Option<Arc<Scripted>>, examples: &[Example]) -> Result<Run> {
    let recorder = Arc::new(Recorder { app: OnceLock::new(), settings, scripted, calls: Mutex::default(), spent: Mutex::default() });
    let bench = recorder.bench(creds)?;
    let mut talk = Talk::new(&bench, THREAD);
    talk.cwd = Some("/work/inventory".into());
    let mut run = Run::new(arm, &recorder.settings);
    let mut consecutive = 0;
    for (index, example) in examples.iter().enumerate() {
        let n = index + 1;
        let (submit, stop) = talk.turn(&example.user, example.items.clone()).await;
        let calls = std::mem::take(&mut *lock(&recorder.calls));
        let row = observe(&bench, n, example.label.clone(), json!({"submit":submit["output"],"stop":stop["output"]}), calls)?;
        run.cost_usd = bench.app.store.spend_thread(THREAD)?;
        ensure!((run.cost_usd - *lock(&recorder.spent)).abs() < 1e-8, "第 {n} 轮调用费用与后台账目不一致");
        consecutive = if row.checked() { 0 } else { consecutive + 1 };
        let capped = refused(&bench.app)? || models::exhausted(&bench.app, &recorder.settings, THREAD, 0.0).is_some();
        if capped {
            run.stop = Some(format!("第 {n} 轮停止，预算已用完或不足以预留下一次调用的费用"));
            // A refused first reservation did not run any part of this turn.
            if !row.calls.is_empty() {
                run.turns.push(row);
            }
            break;
        }
        run.turns.push(row);
        if consecutive == 5 {
            run.stop = Some(format!("第 {n} 轮停止，连续 5 轮检查失败"));
            break;
        }
    }
    Ok(run)
}
