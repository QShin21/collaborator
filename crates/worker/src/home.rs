//! The global page: first-run setup, settings, recent conversations, diagnostics.

use crate::app::{App, db};
use crate::giveback;
use crate::models;
use collab_core::pricing;
use collab_core::review::Seat;
use collab_core::settings::{Intensity, PriceOverride, ProviderKind, Settings, Supervisor};
use collab_core::util::now_ms;
use collab_ipc::{RpcError, pending};
use collab_providers::ModelInfo;
use collab_storage::{ThreadExtra, ThreadRow, s};
use collab_supervision::model::reason_for;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::time::Duration;

const RECENT_THREADS: u32 = 30;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// After a change of settings, conversations that were active this recently are looked at again.
const REVISIT_THREADS: usize = 12;
const LIST_TIMEOUT: Duration = Duration::from_secs(30);

fn args(params: &Value) -> &Value {
    params.get("args").unwrap_or(&Value::Null)
}

fn has_key(app: &App, settings: &Settings, seat: Seat) -> bool {
    let owner = settings.connection_seat(seat);
    matches!(app.creds.get(&collab_platform::creds::key_name(owner)), Ok(Some(key)) if !key.trim().is_empty())
}

fn supervisor_view(app: &App, settings: &Settings, supervisor: &Supervisor) -> Value {
    let key = has_key(app, settings, supervisor.seat);
    let agreed = settings.consent.agreed_at_ms.is_some();
    let state = if !key {
        "no_key"
    } else if !supervisor.models_chosen() {
        "needs_models"
    } else if agreed && !supervisor.consented() {
        // The address was added or changed after the user agreed: nothing goes there until
        // they agree to it as well.
        "needs_consent"
    } else if !agreed {
        "models_chosen"
    } else {
        "ready"
    };
    json!({
        "seat": supervisor.seat,
        "kind": supervisor.kind,
        "kind_label": supervisor.kind.label(),
        "base_url": supervisor.base_url,
        "host": supervisor.host(),
        "official": supervisor.kind.default_base_url().is_some_and(|official| official.eq_ignore_ascii_case(supervisor.base_url.trim_end_matches('/'))),
        "shares_seat1_connection": supervisor.shares_seat1_connection,
        "proxy": supervisor.proxy,
        "has_key": key,
        "fast_model": supervisor.fast_model,
        "strong_model": supervisor.strong_model,
        "consented_host": supervisor.consented_base_url.as_deref().map(collab_core::settings::host_of),
        "name": supervisor.display_name(),
        "state": state,
        "recommended": pricing::recommended_models(supervisor.kind).map(|(fast, strong)| json!({ "fast": fast, "strong": strong })),
    })
}

fn same_strong_model(settings: &Settings) -> bool {
    match settings.supervisors.as_slice() {
        [a, b] => {
            let same_service = settings.connection_seat(b.seat) == a.seat || (a.kind == b.kind && a.base_url.eq_ignore_ascii_case(&b.base_url));
            same_service && a.strong_model.is_some() && a.strong_model == b.strong_model
        }
        _ => false,
    }
}

/// The settings as the page shows them. No key is ever part of this.
pub(crate) fn settings_view(app: &App, settings: &Settings) -> Value {
    let mut models: Vec<&str> =
        settings.supervisors.iter().flat_map(|s| [s.fast_model.as_deref(), s.strong_model.as_deref()]).flatten().filter(|m| !m.is_empty()).collect();
    models.sort_unstable();
    models.dedup();
    let price_table: Vec<Value> = models
        .iter()
        .map(|model| match pricing::price_of(&settings.prices, model) {
            Some(price) => json!({ "model": model, "input_per_mtok": price.rates.input, "output_per_mtok": price.rates.output, "known": true }),
            None => json!({
                "model": model,
                "input_per_mtok": pricing::FALLBACK.rates.input,
                "output_per_mtok": pricing::FALLBACK.rates.output,
                "known": false,
                "note": "没有这个模型的公开价格，暂按偏高的默认价估算，可以改成实际价格。",
            }),
        })
        .collect();
    json!({
        "setup_complete": settings.setup_complete(),
        "consent": { "agreed": settings.consent.agreed_at_ms.is_some(), "agreed_at_ms": settings.consent.agreed_at_ms, "include_existing_threads": settings.consent.include_existing_threads },
        "supervisors": settings.supervisors.iter().map(|s| supervisor_view(app, settings, s)).collect::<Vec<_>>(),
        "same_strong_model": same_strong_model(settings),
        "intensity": settings.intensity,
        "auto_relay": settings.auto_relay,
        "auto_gate": settings.auto_gate,
        "notify_every_relay": settings.notify_every_relay,
        "daily_budget_usd": settings.daily_budget_usd,
        "thread_budget_usd": settings.thread_budget_usd,
        "excluded_dirs": settings.excluded_dirs,
        "retention_days": settings.retention_days,
        "autostart": settings.autostart,
        "prices": settings.prices,
        "price_table": price_table,
        "periodic_review_turns": settings.periodic_review_turns,
    })
}

pub(crate) fn settings_read(app: &App) -> Result<Value, RpcError> {
    let settings = app.store.settings().map_err(db)?;
    Ok(json!({ "settings": settings_view(app, &settings) }))
}

fn refuse(message: impl Into<String>) -> RpcError {
    RpcError::bad_params(message)
}

fn flag(value: &Value, name: &str) -> Result<bool, RpcError> {
    value.as_bool().ok_or_else(|| refuse(format!("{name} 要么开要么关")))
}

fn budget(value: &Value) -> Result<Option<f64>, RpcError> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) if text.trim().is_empty() => Ok(None),
        Value::String(text) => text.trim().parse::<f64>().map(Some).map_err(|_| refuse("预算要填数字，单位是美元")),
        other => other.as_f64().map(Some).ok_or_else(|| refuse("预算要填数字，单位是美元")),
    }
    .and_then(|amount| match amount {
        Some(a) if !a.is_finite() || a < 0.0 => Err(refuse("预算要填大于 0 的数字")),
        Some(0.0) => Ok(None),
        other => Ok(other),
    })
}

fn model_choice(value: Option<&Value>) -> Option<Option<String>> {
    match value? {
        Value::Null => Some(None),
        Value::String(model) => Some(Some(model.trim().to_string()).filter(|m| !m.is_empty())),
        _ => None,
    }
}

/// Apply one group of the page's changes. Returns what has to be written to the consent log.
fn apply(settings: &mut Settings, patch: &Map<String, Value>, now: i64) -> Result<Vec<String>, RpcError> {
    let mut consented = Vec::new();
    for (key, value) in patch {
        match key.as_str() {
            "consent" => {
                if let Some(include) = value.get("include_existing_threads").and_then(Value::as_bool) {
                    settings.consent.include_existing_threads = include;
                }
                match value.get("agree").and_then(Value::as_bool) {
                    Some(true) => {
                        if settings.consent.agreed_at_ms.is_none() {
                            settings.consent.agreed_at_ms = Some(now);
                        }
                        // What the user agreed to is what the page listed: these addresses.
                        for supervisor in &mut settings.supervisors {
                            supervisor.consented_base_url = Some(supervisor.base_url.clone());
                            consented.push(format!("agreed to send to seat {} at {}", supervisor.seat, supervisor.host()));
                        }
                    }
                    Some(false) => {
                        settings.consent.agreed_at_ms = None;
                        consented.push("withdrew the agreement to send".to_string());
                    }
                    None => {}
                }
            }
            "consent_seat" => {
                let seat = value.as_u64().unwrap_or(0) as Seat;
                if settings.consent.agreed_at_ms.is_none() {
                    return Err(refuse("请先在“开始”里确认发送范围"));
                }
                let supervisor = settings.supervisor_mut(seat).ok_or_else(|| refuse("没有这个监督方"))?;
                supervisor.consented_base_url = Some(supervisor.base_url.clone());
                consented.push(format!("agreed to send to seat {seat} at {}", supervisor.host()));
            }
            "supervisors" => {
                for entry in value.as_array().ok_or_else(|| refuse("监督方的格式不对"))? {
                    let seat = entry.get("seat").and_then(Value::as_u64).unwrap_or(0) as Seat;
                    let supervisor = settings.supervisor_mut(seat).ok_or_else(|| refuse("这个监督方还没有在密钥设置窗口里配置"))?;
                    if let Some(model) = model_choice(entry.get("fast_model")) {
                        supervisor.fast_model = model;
                    }
                    if let Some(model) = model_choice(entry.get("strong_model")) {
                        supervisor.strong_model = model;
                    }
                }
            }
            "intensity" => settings.intensity = Intensity::deserialize(value).map_err(|_| refuse("监督强度只有省钱、标准、深度三档"))?,
            "auto_relay" => settings.auto_relay = flag(value, "自动转达")?,
            "auto_gate" => settings.auto_gate = flag(value, "自动把关")?,
            "notify_every_relay" => settings.notify_every_relay = flag(value, "转达提醒")?,
            "autostart" => settings.autostart = flag(value, "随 Windows 登录启动")?,
            "daily_budget_usd" => settings.daily_budget_usd = budget(value)?,
            "thread_budget_usd" => settings.thread_budget_usd = budget(value)?,
            "excluded_dirs" => {
                let dirs = value.as_array().ok_or_else(|| refuse("目录列表的格式不对"))?;
                settings.excluded_dirs = dirs.iter().filter_map(Value::as_str).map(str::to_string).collect();
            }
            // Read together with `excluded_dirs`.
            "backfill_excluded" => {}
            "retention_days" => {
                let days = value.as_u64().filter(|d| (1..=3650).contains(d)).ok_or_else(|| refuse("保留天数要填 1 到 3650 之间的整数"))?;
                settings.retention_days = days as u32;
            }
            "periodic_review_turns" => {
                let turns = value.as_u64().filter(|t| *t <= 1000).ok_or_else(|| refuse("例行检查的间隔要填 0 到 1000 之间的整数"))?;
                settings.periodic_review_turns = turns as u32;
            }
            "prices" => settings.prices = Vec::<PriceOverride>::deserialize(value).map_err(|_| refuse("价格表的格式不对"))?,
            other => return Err(refuse(format!("不认识的设置项：{other}"))),
        }
    }
    Ok(consented)
}

pub(crate) fn worker_exe() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// Look again at the conversations that were active lately: a setting that kept them from being
/// checked may have changed.
fn revisit(app: &App, requeue: &[&str]) {
    let threads = app.store.threads_active_since(now_ms() - DAY_MS).unwrap_or_default();
    for thread_id in threads.iter().take(REVISIT_THREADS) {
        for reason in requeue {
            if let Err(e) = app.store.requeue_skipped_turns(thread_id, reason) {
                collab_platform::error!("turns could not be queued again: {e}");
            }
        }
        app.kick(thread_id);
    }
}

/// `settings_update`: the page changed something. Everything but a reviewer's address takes
/// effect at once.
pub(crate) fn settings_update(app: &App, params: &Value) -> Result<Value, RpcError> {
    let patch = args(params).get("patch").and_then(Value::as_object).ok_or_else(|| refuse("缺少要保存的设置"))?;
    let before = app.store.settings().map_err(db)?;
    let mut settings = before.clone();
    let now = now_ms();
    let consented = apply(&mut settings, patch, now)?;
    settings.sanitize();
    if same_strong_model(&settings) && !same_strong_model(&before) {
        return Err(refuse("两个监督方选择了相同的模型。请选择不同的模型，或只保留一位监督方。"));
    }
    if settings == before {
        return Ok(json!({ "settings": settings_view(app, &settings) }));
    }
    // It is on by default, and takes effect once the user has finished setting up.
    if (settings.autostart != before.autostart || settings.setup_complete() != before.setup_complete())
        && let Some(exe) = worker_exe()
    {
        let on = settings.autostart && settings.setup_complete();
        if let Err(e) = collab_platform::autostart::apply(&app.paths, on, &exe) {
            collab_platform::warn!("the start-at-sign-in setting could not be changed: {e}");
            return Err(RpcError::new("autostart", format!("没保存上：{e}")));
        }
    }
    // A directory that is no longer excluded: its conversations are supervised from here on,
    // and what is in them now is only sent when the user asked for that.
    let backfill = patch.get("backfill_excluded").and_then(Value::as_bool).unwrap_or(false);
    let any_freed = before.excluded_dirs.iter().any(|dir| !settings.is_excluded(dir));
    let freed = |thread: &ThreadRow| match thread.cwd.as_deref() {
        Some(cwd) => before.is_excluded(cwd) && !settings.is_excluded(cwd),
        // It may have been in there: its directory was never learned.
        None => thread.may_be_excluded(&before),
    };
    let set_free = || -> Result<(), RpcError> {
        if !any_freed {
            return Ok(());
        }
        for thread in app.store.threads_where(freed).map_err(db)? {
            if backfill {
                let known = thread.cwd.is_some();
                let free = |extra: &mut ThreadExtra| {
                    extra.excluded_until_ms = 0;
                    extra.agreed |= known;
                };
                app.store.update_extra(&thread.thread_id, free).map_err(db)?;
            } else {
                app.store.keep_private(&thread.thread_id, now_ms(), thread.cwd.is_some()).map_err(db)?;
            }
        }
        Ok(())
    };
    // Before the setting is saved, or a look in between would send it all. What is said in the
    // meantime is still said in an excluded directory.
    if !backfill {
        set_free()?;
    }
    app.store.save_settings(&settings).map_err(db)?;
    if backfill {
        set_free()?;
    }
    for line in &consented {
        app.store.log_consent(now, line).map_err(db)?;
    }
    let budget_changed = settings.daily_budget_usd != before.daily_budget_usd || settings.thread_budget_usd != before.thread_budget_usd;
    revisit(app, if budget_changed { &["budget_daily", "budget_thread"] } else { &[] });
    app.touch();
    Ok(json!({ "settings": settings_view(app, &settings), "saved": true }))
}

/// One reviewer's connection as the key window saved it. `None` for a seat removes it.
#[derive(Debug, Deserialize)]
struct ConnectionEntry {
    seat: Seat,
    #[serde(default)]
    kind: Option<ProviderKind>,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    shares_seat1_connection: bool,
    #[serde(default)]
    proxy: Option<String>,
}

/// `settings.connections`: the key window saved where the reviewers are reached. The keys
/// themselves never come this way: the window writes them to the credential store.
pub(crate) fn connections(app: &App, params: &Value) -> Result<Value, RpcError> {
    let entries: Vec<ConnectionEntry> =
        serde_json::from_value(params.get("supervisors").cloned().unwrap_or(Value::Null)).map_err(|e| refuse(format!("连接设置的格式不对：{e}")))?;
    let before = app.store.settings().map_err(db)?;
    let mut settings = before.clone();
    let saved: Vec<Seat> = entries.iter().filter(|entry| entry.kind.is_some()).map(|entry| entry.seat).collect();
    for entry in entries {
        if !(1..=2).contains(&entry.seat) {
            return Err(refuse("监督方只有 1 和 2"));
        }
        let Some(kind) = entry.kind else {
            if entry.seat == 1 {
                return Err(refuse("监督方 1 不能不用"));
            }
            settings.supervisors.retain(|s| s.seat != entry.seat);
            continue;
        };
        let shares = entry.shares_seat1_connection && entry.seat == 2;
        let (kind, base_url, proxy) = match (shares, settings.supervisor(1)) {
            (true, Some(first)) => (first.kind, first.base_url.clone(), first.proxy.clone()),
            _ => (kind, entry.base_url.trim().trim_end_matches('/').to_string(), entry.proxy.filter(|p| !p.trim().is_empty())),
        };
        if base_url.is_empty() {
            return Err(refuse("服务地址不能空着"));
        }
        match settings.supervisor_mut(entry.seat) {
            Some(existing) => {
                // Another kind of service has other models.
                if existing.kind != kind {
                    existing.fast_model = None;
                    existing.strong_model = None;
                }
                existing.kind = kind;
                existing.base_url = base_url;
                existing.shares_seat1_connection = shares;
                existing.proxy = proxy;
            }
            None => settings.supervisors.push(Supervisor {
                seat: entry.seat,
                kind,
                base_url,
                shares_seat1_connection: shares,
                fast_model: None,
                strong_model: None,
                consented_base_url: None,
                proxy,
            }),
        }
    }
    // A second seat that follows the first follows its new address too.
    if let Some(first) = settings.supervisor(1).cloned()
        && let Some(second) = settings.supervisor_mut(2).filter(|s| s.shares_seat1_connection)
    {
        (second.kind, second.base_url, second.proxy) = (first.kind, first.base_url, first.proxy);
    }
    settings.sanitize();
    if settings != before {
        app.store.save_settings(&settings).map_err(db)?;
        // Connections are kept per address and key; old ones are of no use now.
        crate::app::lock(&app.providers).clear();
        revisit(app, &[]);
        app.touch();
    }
    // A key-only save leaves Settings unchanged. The window has already written the keys.
    let eligible: Vec<Seat> = settings
        .active_seats()
        .iter()
        .map(|s| s.seat)
        .filter(|seat| saved.contains(&settings.connection_seat(*seat)) && has_key(app, &settings, *seat))
        .collect();
    if !eligible.is_empty() {
        for row in app.store.latest_failed_checks().map_err(db)? {
            let id = &row.thread_id;
            let Some(thread) = app.store.thread(id).map_err(db)? else { continue };
            if crate::sync::stored_scope(&settings, &thread) != crate::sync::Scope::Ready || thread.send_from_turn.is_none_or(|from| row.number < from) {
                continue;
            }
            let calls = app.store.quick_calls_for_turn(id, row.number).map_err(db)?;
            if calls.iter().any(|call| eligible.contains(&call.seat) && call.error.as_deref() == Some("auth")) {
                app.store.set_turn_check(id, &row.turn_id, s::CHECK_NONE, None, None, None, row.goal_version, now_ms()).map_err(db)?;
                app.kick(id);
            }
        }
    }
    Ok(json!({ "settings": settings_view(app, &settings) }))
}

/// The sentence shown when a reviewer's service cannot be reached. `code` is the short code of
/// the failure (`ProviderError::code`), `detail` what the service or the network layer said.
pub fn connection_reason(code: &str, detail: &str) -> String {
    match code {
        "auth" => "密钥无效".to_string(),
        "config" => "地址格式不对。请填以 https:// 开头的完整地址（本机地址可以用 http://）".to_string(),
        "network" | "timeout" => "地址连不上（检查网络或代理）".to_string(),
        "location" => "服务拒绝了来自当前网络的请求，这时还没有检查密钥。请确认这项服务支持你所在的地区，或换一家服务".to_string(),
        "wrong_service" => "这个地址不是所选的服务类型".to_string(),
        "no_key" => "没有保存密钥".to_string(),
        "not_configured" => "这个监督方还没有设置".to_string(),
        _ => format!("服务返回了错误：{detail}"),
    }
}

/// `models`: what a reviewer's service offers, for the two drop-downs.
pub(crate) async fn models(app: &App, params: &Value) -> Result<Value, RpcError> {
    let seat = args(params).get("seat").and_then(Value::as_u64).unwrap_or(0) as Seat;
    let settings = app.store.settings().map_err(db)?;
    let Some(supervisor) = settings.supervisor(seat) else { return Err(RpcError::not_found("这个监督方还没有设置。")) };
    let provider = app.provider(&settings, seat).map_err(|f| models_refused(&f.code, &f.message))?;
    let listed = provider.list_models(LIST_TIMEOUT).await.map_err(|e| models_refused(e.code(), &e.to_string()))?;
    Ok(models_view(seat, supervisor.kind, &listed))
}

/// What the page gets for the two drop-downs of one reviewer. The recommended pair is only
/// named when the service really offers those models.
pub(crate) fn models_view(seat: Seat, kind: ProviderKind, listed: &[ModelInfo]) -> Value {
    let ids: Vec<&str> = listed.iter().map(|m| m.id.as_str()).collect();
    let pick = |wanted: &str| ids.iter().find(|id| **id == wanted || id.rsplit('/').next() == Some(wanted)).map(|id| id.to_string());
    let recommended = pricing::recommended_models(kind).map(|(fast, strong)| json!({ "fast": pick(fast), "strong": pick(strong) }));
    let models: Vec<Value> = listed
        .iter()
        .map(|m| json!({ "id": m.id, "display_name": m.display_name, "context_tokens": m.context_tokens, "max_output_tokens": m.max_output_tokens, "deprecated": m.deprecated }))
        .collect();
    json!({ "seat": seat, "count": models.len(), "status": format!("已连接，获取到 {} 个模型", models.len()), "models": models, "recommended": recommended })
}

/// The answer of `models` when the service could not be asked.
pub(crate) fn models_refused(code: &str, detail: &str) -> RpcError {
    RpcError::new(code, format!("连接失败：{}", connection_reason(code, detail)))
}

/// `open_settings`: open the key window. It is a window of its own because what is typed into
/// the page passes through the host.
pub(crate) fn open_settings(app: &App) -> Result<Value, RpcError> {
    let exe = worker_exe().ok_or_else(|| RpcError::internal("找不到 Collaborator 的程序文件"))?;
    // The window works on the same data as this worker.
    let mut args = vec!["settings".to_string()];
    if app.paths.is_overridden() {
        args.push("--data-dir".to_string());
        args.push(app.paths.data_dir().to_string_lossy().into_owned());
    }
    collab_platform::process::spawn_detached(&exe, &args).map_err(|e| RpcError::internal(format!("没能打开密钥设置窗口：{e}")))?;
    Ok(json!({ "opened": true }))
}

fn recent(app: &App) -> Result<Vec<Value>, RpcError> {
    let mut threads = Vec::new();
    for thread in app.store.recent_threads(RECENT_THREADS).map_err(db)? {
        let standing = giveback::standing(app, &thread.thread_id);
        threads.push(json!({
            "title": thread.title,
            "cwd": thread.cwd,
            "last_event_ms": thread.last_event_ms,
            "cost_usd": thread.cost_usd,
            "paused": thread.paused,
            "verdict": standing.as_ref().map(|st| st.verdict),
            "verdict_label": standing.as_ref().map(|st| st.verdict.label()).unwrap_or("还没有判断"),
        }));
    }
    Ok(threads)
}

fn spend(app: &App, settings: &Settings) -> Result<Value, RpcError> {
    let today = app.store.spend_since(collab_platform::time::local_day_start_ms(now_ms())).map_err(db)?;
    Ok(json!({ "today_usd": today, "daily_cap_usd": settings.daily_budget_usd, "used_up": settings.daily_budget_usd.is_some_and(|cap| today >= cap) }))
}

/// `home` and the entry tool of the global page.
pub(crate) fn overview(app: &App, params: &Value) -> Result<Value, RpcError> {
    if let Some(host) = params.get("host") {
        app.note_host(host);
    }
    let settings = app.store.settings().map_err(db)?;
    Ok(json!({
        "page": "home",
        "now_ms": now_ms(),
        "setup_complete": settings.setup_complete(),
        "settings": settings_view(app, &settings),
        "threads": recent(app)?,
        "budget": spend(app, &settings)?,
        "last_event_ms": app.store.last_event_ms().map_err(db)?,
    }))
}

async fn hooks(app: &App) -> Value {
    let host = app.host();
    let Some(codex) = crate::history::codex_path(&host) else {
        return json!({ "ok": false, "reason": crate::history::reason_for("no_codex") });
    };
    let home = host.codex_home.as_deref().map(PathBuf::from);
    match collab_codex::list_hooks(&codex, home.as_deref(), app.paths.data_dir(), Duration::from_secs(20)).await {
        Ok(all) => hooks_view(&all),
        Err(e) => json!({ "ok": false, "code": e.code(), "reason": crate::history::reason_for(e.code()) }),
    }
}

/// This plugin's hooks among all the host lists, and how many of them the user has trusted.
pub(crate) fn hooks_view(all: &[collab_codex::HookInfo]) -> Value {
    let ours: Vec<_> = all.iter().filter(|h| h.plugin_id.as_deref().is_some_and(|id| id.split('@').next() == Some(collab_core::PLUGIN_ID))).collect();
    let trusted = ours.iter().filter(|h| matches!(h.trust, collab_codex::HookTrust::Trusted | collab_codex::HookTrust::Managed) && h.enabled).count();
    json!({ "ok": true, "total": ours.len(), "trusted": trusted, "items": ours })
}

/// One reviewer's line in the diagnostics: how many models its service listed, or why it could
/// not be asked (the failure's short code and what the service or the network layer said).
pub(crate) fn connection_line(supervisor: &Supervisor, outcome: Result<usize, (String, String)>) -> Value {
    match outcome {
        Ok(count) => json!({ "seat": supervisor.seat, "name": supervisor.display_name(), "ok": true, "status": format!("已连接，获取到 {count} 个模型") }),
        Err((code, detail)) => {
            json!({ "seat": supervisor.seat, "name": supervisor.display_name(), "ok": false, "code": code, "status": format!("连接失败：{}", connection_reason(&code, &detail)) })
        }
    }
}

async fn connections_checked(app: &App, settings: &Settings) -> Vec<Value> {
    let mut seats = Vec::new();
    for supervisor in &settings.supervisors {
        let outcome = match app.provider(settings, supervisor.seat) {
            Ok(provider) => provider.list_models(LIST_TIMEOUT).await.map(|models| models.len()).map_err(|e| (e.code().to_string(), e.to_string())),
            Err(failure) => Err((failure.code, failure.message)),
        };
        seats.push(connection_line(supervisor, outcome));
    }
    seats
}

/// `health`: facts about the running worker, for `doctor` and the diagnostics tab. With `hooks`
/// it also asks the host for the hooks, with `connections` each reviewer's service for its
/// models, with `deep` both; that takes seconds and goes out to the network, so it is only done
/// when the user asks for a diagnosis.
pub(crate) async fn health(app: &App, params: &Value) -> Result<Value, RpcError> {
    let store = &app.store;
    let settings = store.settings().map_err(db)?;
    let wanted = |name: &str| params.get(name).or_else(|| args(params).get(name)).and_then(Value::as_bool).unwrap_or(false);
    let deep = wanted("deep");
    let recent = store.recent_threads(1).map_err(db)?;
    let last_thread = match recent.first() {
        Some(summary) => store.thread(&summary.thread_id).map_err(db)?,
        None => None,
    };
    // The last calls of each reviewer tell whether it could be reached, without asking it.
    let names = settings.display_names();
    let supervisors: Vec<Value> = settings
        .supervisors
        .iter()
        .map(|supervisor| json!({ "seat": supervisor.seat, "name": supervisor.display_name(), "ready": supervisor.ready() && settings.consent.agreed_at_ms.is_some(), "has_key": has_key(app, &settings, supervisor.seat) }))
        .collect();
    let mut health = json!({
        "app_version": collab_core::APP_VERSION,
        "protocol": collab_core::IPC_PROTOCOL_VERSION,
        "pid": std::process::id(),
        "started_ms": app.started_ms,
        "now_ms": now_ms(),
        "data_dir": app.paths.data_dir().to_string_lossy(),
        "database": {
            "threads": store.thread_count().map_err(db)?,
            "bytes": store.size_bytes().map_err(db)?,
            "schema": store.schema_version().map_err(db)?,
        },
        "pending_events": app.paths.pending_dirs().iter().map(|dir| pending::len(dir)).sum::<usize>(),
        "last_event_ms": store.last_event_ms().map_err(db)?,
        "host": app.host(),
        "setup_complete": settings.setup_complete(),
        "supervisors": supervisors,
        "active_supervisors": names.iter().map(|(seat, name)| json!({ "seat": seat, "name": name })).collect::<Vec<_>>(),
        "history": {
            "ok": last_thread.as_ref().is_none_or(|t| t.extra.history_error.is_none()),
            "code": last_thread.as_ref().and_then(|t| t.extra.history_error.clone()),
            "reason": last_thread.as_ref().and_then(|t| t.extra.history_error.as_deref()).map(crate::history::reason_for),
        },
        "budget": spend(app, &settings)?,
        "budget_note": models::exhausted(app, &settings, "", 0.0).map(|_| reason_for("budget")),
        "autostart": settings.autostart,
        "jobs_waiting": recent.first().is_some_and(|t| store.has_waiting_jobs(&t.thread_id).unwrap_or(false)),
        "unfinished_rounds": recent.first().map(|t| store.rounds(&t.thread_id, &[s::ROUND_KIND_REVIEW, s::ROUND_KIND_ASK, s::ROUND_KIND_COMPARE, s::ROUND_KIND_PROPOSAL], None, 10).unwrap_or_default().iter().filter(|r| r.status == s::ROUND_RUNNING).count()),
    });
    if collab_platform::package::inside() {
        health["inside_package"] = json!(true);
    }
    if deep || wanted("hooks") {
        health["hooks"] = hooks(app).await;
    }
    if deep || wanted("connections") {
        health["connections"] = json!(connections_checked(app, &settings).await);
    }
    Ok(health)
}
