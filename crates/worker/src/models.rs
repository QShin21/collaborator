//! Asking the configured reviewer models, within the limits the user set.

use crate::app::{App, lock};
use collab_core::pricing::{self, Usage};
use collab_core::review::Seat;
use collab_core::settings::Settings;
use collab_core::text::estimate_tokens;
use collab_core::util::{fingerprint, now_ms};
use collab_providers::{ChatRequest, Connection, OutputSchema, Provider};
use collab_storage::NewCall;
use collab_supervision::model::{Ask, BoxFuture, CallRecord, Effort, Failure, Models, Reply, Tier};
use std::sync::Arc;

/// The model a seat uses for a tier.
pub fn model_of(settings: &Settings, seat: Seat, tier: Tier) -> Result<String, Failure> {
    let supervisor = settings.supervisor(seat).filter(|s| s.ready()).ok_or_else(|| Failure::new("not_configured", format!("seat {seat} is not ready")))?;
    let model = match tier {
        Tier::Fast => &supervisor.fast_model,
        Tier::Strong => &supervisor.strong_model,
    };
    model.clone().filter(|m| !m.is_empty()).ok_or_else(|| Failure::new("not_configured", format!("seat {seat} has no model for this tier")))
}

impl App {
    /// The connection a seat's requests go over. Kept between calls, so that what a service was
    /// found not to support is remembered.
    pub fn provider(&self, settings: &Settings, seat: Seat) -> Result<Arc<Provider>, Failure> {
        let owner = settings.connection_seat(seat);
        let supervisor = settings.supervisor(owner).ok_or_else(|| Failure::new("not_configured", format!("seat {owner} is not configured")))?;
        let key = match self.creds.get(&collab_platform::creds::key_name(owner)) {
            Ok(Some(key)) if !key.trim().is_empty() => key,
            Ok(_) => return Err(Failure::new("no_key", format!("no key is stored for seat {owner}"))),
            Err(e) => return Err(Failure::new("no_key", format!("the key store could not be read: {e}"))),
        };
        let id = format!("{}|{}|{}|{}", supervisor.kind.as_str(), supervisor.base_url, supervisor.proxy.as_deref().unwrap_or(""), fingerprint(&key));
        if let Some(provider) = lock(&self.providers).get(&id) {
            return Ok(provider.clone());
        }
        let connection = Connection { kind: supervisor.kind, base_url: supervisor.base_url.clone(), api_key: key, proxy: supervisor.proxy.clone() };
        let provider = Arc::new(Provider::new(connection).map_err(|e| Failure::new(e.code(), e.to_string()))?);
        let mut providers = lock(&self.providers);
        // A changed key or address leaves the old entry behind; there are never many.
        if providers.len() >= 8 {
            providers.clear();
        }
        providers.insert(id, provider.clone());
        Ok(provider)
    }
}

/// The model services themselves.
pub struct Services<'a> {
    pub app: &'a App,
    pub settings: &'a Settings,
}

impl Models for Services<'_> {
    fn ask(&self, seat: Seat, tier: Tier, ask: Ask) -> BoxFuture<'_, Result<Reply, Failure>> {
        Box::pin(async move {
            let model = model_of(self.settings, seat, tier)?;
            let fail = |mut failure: Failure| {
                failure.model = model.clone();
                failure
            };
            let provider = self.app.provider(self.settings, seat).map_err(fail)?;
            let request = ChatRequest {
                model: model.clone(),
                system: ask.system,
                blocks: ask.blocks.into_iter().map(|b| collab_providers::Block { text: b.text, cache: b.cache }).collect(),
                schema: Some(OutputSchema { name: ask.schema_name.to_string(), schema: ask.schema }),
                max_output_tokens: ask.max_output_tokens,
                effort: match ask.effort {
                    Effort::Low => collab_providers::Effort::Low,
                    Effort::Medium => collab_providers::Effort::Medium,
                    Effort::High => collab_providers::Effort::High,
                },
                timeout: ask.timeout,
            };
            match provider.chat(&request).await {
                Ok(response) => match response.json {
                    Some(json) => Ok(Reply {
                        json,
                        usage: response.usage,
                        usage_estimated: response.usage_estimated,
                        model: response.model,
                        served_by_fallback: response.served_by_fallback,
                    }),
                    None => Err(Failure {
                        code: "invalid_output".into(),
                        message: "the answer is not a JSON object".into(),
                        usage: response.usage,
                        model: response.model,
                    }),
                },
                Err(failure) => {
                    Err(Failure { code: failure.error.code().to_string(), message: failure.error.to_string(), usage: failure.usage, model: model.clone() })
                }
            }
        })
    }
}

/// What a request may cost at most, by the size of what is sent and of what may come back.
fn estimate_usd(settings: &Settings, model: &str, ask: &Ask) -> f64 {
    let prompt = estimate_tokens(&ask.text()) as u64 + estimate_tokens(&ask.schema.to_string()) as u64;
    // Reasoning is billed as output and is not part of the visible limit.
    let output = u64::from(ask.max_output_tokens) * 2;
    pricing::estimate_usd(&settings.prices, model, &Usage { input_tokens: prompt, cached_tokens: 0, cache_write_tokens: 0, output_tokens: output }).0
}

/// Money set aside for one request; given back when the request is over.
struct Hold<'a> {
    app: &'a App,
    thread_id: &'a str,
    amount: f64,
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        let mut reserved = lock(&self.app.reserved);
        reserved.total = (reserved.total - self.amount).max(0.0);
        if let Some(of_thread) = reserved.by_thread.get_mut(self.thread_id) {
            *of_thread = (*of_thread - self.amount).max(0.0);
            if *of_thread <= f64::EPSILON {
                reserved.by_thread.remove(self.thread_id);
            }
        }
    }
}

/// Which limit a request ran into. The failure's message carries one of these.
pub const DAILY: &str = "daily";
pub const THREAD: &str = "thread";

/// The limit that is used up for a thread right now, if any.
pub fn exhausted(app: &App, settings: &Settings, thread_id: &str, extra_usd: f64) -> Option<&'static str> {
    let reserved = lock(&app.reserved);
    if let Some(cap) = settings.daily_budget_usd {
        let spent = app.store.spend_since(collab_platform::time::local_day_start_ms(now_ms())).unwrap_or(0.0);
        if spent >= cap || spent + reserved.total + extra_usd > cap {
            return Some(DAILY);
        }
    }
    if let Some(cap) = settings.thread_budget_usd {
        let spent = app.store.spend_thread(thread_id).unwrap_or(0.0);
        if spent >= cap || spent + reserved.by_thread.get(thread_id).copied().unwrap_or(0.0) + extra_usd > cap {
            return Some(THREAD);
        }
    }
    None
}

/// The way every request of a thread goes: through the budget, then to the services (or to
/// what stands in for them in a test).
pub struct Gateway<'a> {
    pub app: &'a App,
    pub settings: &'a Settings,
    pub thread_id: &'a str,
}

impl Gateway<'_> {
    fn hold(&self, amount: f64) -> Result<Hold<'_>, Failure> {
        if let Some(limit) = exhausted(self.app, self.settings, self.thread_id, amount) {
            return Err(Failure::new("budget", limit));
        }
        let mut reserved = lock(&self.app.reserved);
        reserved.total += amount;
        *reserved.by_thread.entry(self.thread_id.to_string()).or_default() += amount;
        Ok(Hold { app: self.app, thread_id: self.thread_id, amount })
    }
}

impl Models for Gateway<'_> {
    fn ask(&self, seat: Seat, tier: Tier, ask: Ask) -> BoxFuture<'_, Result<Reply, Failure>> {
        Box::pin(async move {
            // A previous call may have been in flight when the user changed the sending scope.
            let current = self.app.store.settings().map_err(|e| Failure::new("not_configured", e.to_string()))?;
            let thread = self.app.store.thread(self.thread_id).ok().flatten();
            if !thread.is_some_and(|row| crate::sync::stored_scope(&current, &row) == crate::sync::Scope::Ready)
                || current.supervisor(seat) != self.settings.supervisor(seat)
            {
                return Err(Failure::new("not_configured", "sending scope changed"));
            }
            let model = model_of(self.settings, seat, tier)?;
            let _hold = self.hold(estimate_usd(self.settings, &model, &ask)).map_err(|mut failure| {
                failure.model = model.clone();
                failure
            })?;
            match &self.app.models {
                Some(stand_in) => stand_in.ask(seat, tier, ask).await,
                None => Services { app: self.app, settings: self.settings }.ask(seat, tier, ask).await,
            }
        })
    }
}

/// Where a batch of calls belongs.
#[derive(Debug, Clone, Copy)]
pub struct Place<'a> {
    pub thread_id: &'a str,
    pub round_id: Option<i64>,
    pub turn: u32,
    pub goal_version: u32,
}

/// Write calls down with what they cost. Returns the limit they ran into, if any did.
pub fn record(app: &App, settings: &Settings, place: &Place<'_>, calls: &[CallRecord]) -> Option<&'static str> {
    let mut limit = None;
    for call in calls {
        if call.error.as_deref() == Some("budget") {
            // Nothing was sent, so there is nothing to account for.
            limit = Some(if call.error_detail.as_deref() == Some(THREAD) { THREAD } else { DAILY });
            continue;
        }
        let (cost_usd, priced) = pricing::estimate_usd(&settings.prices, &call.model, &call.usage);
        if !call.ok {
            collab_platform::warn!(
                "{} call to seat {} ({}) failed: {} {}",
                call.kind.as_str(),
                call.seat,
                call.model,
                call.error.as_deref().unwrap_or(""),
                call.error_detail.as_deref().unwrap_or("")
            );
        } else if !priced {
            collab_platform::info!("no known price for {}; counted at the default", call.model);
        }
        let row = NewCall {
            thread_id: place.thread_id,
            round_id: place.round_id,
            kind: call.kind.as_str(),
            seat: call.seat,
            model: &call.model,
            turn_number: place.turn,
            goal_version: place.goal_version,
            ok: call.ok,
            error: call.error.as_deref(),
            output: call.output.as_ref(),
            created_ms: now_ms(),
            duration_ms: call.duration_ms,
            input_tokens: call.usage.prompt_tokens(),
            output_tokens: call.usage.output_tokens,
            cached_tokens: call.usage.cached_tokens,
            cost_usd,
        };
        if let Err(e) = app.store.add_call(&row) {
            collab_platform::error!("a call could not be recorded: {e}");
        }
    }
    limit
}
