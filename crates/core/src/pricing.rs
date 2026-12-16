//! Token usage of a model call, and what it costs.
//!
//! The built-in prices are the vendors' list prices in US dollars per million tokens, standard
//! tier, as published on 2026-12-16; prices published in yuan are converted at a fixed rate.
//! They go stale; the settings let the user enter their own, and everything computed here is
//! shown as an estimate.

use crate::settings::{PriceOverride, ProviderKind};
use serde::{Deserialize, Serialize};

/// Token counts of one model call, in the same terms for every service.
///
/// The three prompt fields do not overlap: their sum is the size of the prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Usage {
    /// Prompt tokens billed at the normal input price.
    #[serde(default)]
    pub input_tokens: u64,
    /// Prompt tokens the service read from its cache.
    #[serde(default)]
    pub cached_tokens: u64,
    /// Prompt tokens the service wrote to its cache, where it reports them.
    #[serde(default)]
    pub cache_write_tokens: u64,
    /// Everything generated: the visible answer plus reasoning, which is billed as output.
    #[serde(default)]
    pub output_tokens: u64,
}

impl Usage {
    /// Size of the prompt, however it was billed.
    pub fn prompt_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.cached_tokens).saturating_add(self.cache_write_tokens)
    }

    /// The counts come from a service's answer; absurd ones must not bring the program down.
    pub fn add(&mut self, other: &Usage) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(other.cached_tokens);
        self.cache_write_tokens = self.cache_write_tokens.saturating_add(other.cache_write_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
    }
}

/// US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    pub cached_input: f64,
    pub cache_write: f64,
}

impl Rates {
    /// `cached` is the price of a cache read; a cache write costs 1.25 times the input price.
    const fn new(input: f64, output: f64, cached: f64) -> Rates {
        Rates { input, output, cached_input: cached, cache_write: input * 1.25 }
    }

    /// For services that do not charge extra for writing to their cache.
    const fn free_writes(input: f64, output: f64, cached: f64) -> Rates {
        Rates { input, output, cached_input: cached, cache_write: input }
    }

    fn cost_usd(&self, usage: &Usage) -> f64 {
        (usage.input_tokens as f64 * self.input
            + usage.cached_tokens as f64 * self.cached_input
            + usage.cache_write_tokens as f64 * self.cache_write
            + usage.output_tokens as f64 * self.output)
            / 1_000_000.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub rates: Rates,
    /// Some models bill the whole request at higher rates once the prompt is longer than this
    /// many tokens.
    pub long: Option<(u64, Rates)>,
}

impl Price {
    const fn flat(rates: Rates) -> Price {
        Price { rates, long: None }
    }

    const fn tiered(rates: Rates, above: u64, long: Rates) -> Price {
        Price { rates, long: Some((above, long)) }
    }

    pub fn cost_usd(&self, usage: &Usage) -> f64 {
        match self.long {
            Some((above, long)) if usage.prompt_tokens() > above => long.cost_usd(usage),
            _ => self.rates.cost_usd(usage),
        }
    }
}

/// The price of `model`: the user's own figure when there is one, otherwise the built-in table.
/// `None` when the model is in neither; such calls are recorded without a cost.
pub fn price_of(overrides: &[PriceOverride], model: &str) -> Option<Price> {
    let id = canonical(model);
    if let Some(own) = overrides.iter().find(|p| canonical(&p.model) == id) {
        // The user gives two figures. Counting cached tokens at the full input price errs on the
        // expensive side, which is the safe direction for a budget.
        return Some(Price::flat(Rates::free_writes(own.input_per_mtok, own.output_per_mtok, own.input_per_mtok)));
    }
    builtin(&id)
}

/// What a model is assumed to cost when its price is not known: more than most models do, so
/// that a budget is reached early rather than late. The settings page says so and lets the user
/// enter the real price.
pub const FALLBACK: Price = Price::flat(Rates::new(10.0, 50.0, 10.0));

/// Estimated cost of a call in US dollars, and whether the model's price was known. A model
/// without a known price is counted at [`FALLBACK`].
pub fn estimate_usd(overrides: &[PriceOverride], model: &str, usage: &Usage) -> (f64, bool) {
    match price_of(overrides, model) {
        Some(price) => (price.cost_usd(usage), true),
        None => (FALLBACK.cost_usd(usage), false),
    }
}

/// Estimated cost of a call in US dollars, or `None` when the model's price is not known.
pub fn cost_usd(overrides: &[PriceOverride], model: &str, usage: &Usage) -> Option<f64> {
    price_of(overrides, model).map(|price| price.cost_usd(usage))
}

/// The models offered by default for a service: the one for the per-turn check, then the one for
/// reviews. `None` for services where the choice depends on the vendor behind the address.
pub fn recommended_models(kind: ProviderKind) -> Option<(&'static str, &'static str)> {
    match kind {
        ProviderKind::Anthropic => Some(("claude-haiku-5-5", "claude-opus-5-5")),
        ProviderKind::Gemini => Some(("gemini-4-hydrogen", "gemini-4-carbon")),
        ProviderKind::OpenAiCompatible => None,
    }
}

/// Lowercase, without the vendor prefix an aggregator adds (`anthropic/claude-…`) and without
/// Gemini's `models/` resource prefix.
fn canonical(model: &str) -> String {
    let m = model.trim().to_ascii_lowercase();
    m.rsplit('/').next().unwrap_or(&m).to_string()
}

fn builtin(id: &str) -> Option<Price> {
    // The longest matching entry wins, so `claude-opus-5-5` is not priced as `claude-opus-5`.
    TABLE.iter().filter(|(name, _)| matches(id, name)).max_by_key(|(name, _)| name.len()).map(|(_, price)| *price)
}

/// `id` is `name` itself or a dated or numbered release of it (`…-20251001`, `…-2026-04-23`,
/// `…-001`, `…-latest`). A different suffix is a different model whose price we do not know.
fn matches(id: &str, name: &str) -> bool {
    match id.strip_prefix(name) {
        Some("") => true,
        Some(rest) => match rest.strip_prefix('-') {
            Some(suffix) => suffix == "latest" || suffix.bytes().take_while(u8::is_ascii_digit).count() >= 3,
            None => false,
        },
        None => false,
    }
}

const fn claude(input: f64, output: f64, cached: f64) -> Price {
    Price::flat(Rates::new(input, output, cached))
}

/// OpenAI models from GPT-5.6 on: cache writes cost extra, and prompts over 272K tokens double
/// the input and cache prices and raise the output price by half.
const fn gpt(input: f64, output: f64, cached: f64) -> Price {
    Price::tiered(Rates::new(input, output, cached), 272_000, Rates::new(input * 2.0, output * 1.5, cached * 2.0))
}

const fn gemini(input: f64, output: f64, cached: f64) -> Price {
    // Gemini does not report cache writes, so there is nothing to price them with.
    Price::flat(Rates::free_writes(input, output, cached))
}

/// xAI: a prompt of 200K tokens or more doubles every rate for the whole request.
const fn grok(input: f64, output: f64, cached: f64) -> Price {
    Price::tiered(Rates::free_writes(input, output, cached), 199_999, Rates::free_writes(input * 2.0, output * 2.0, cached * 2.0))
}

/// Yuan to the US dollar, for list prices published in yuan. A round figure on the low side: the
/// result is an estimate either way, and a low rate errs towards the expensive.
const CNY_PER_USD: f64 = 7.0;

/// Rates published in yuan per million tokens. These services charge nothing extra for writing
/// to their automatic cache.
const fn yuan(input: f64, output: f64, cached: f64) -> Rates {
    Rates::free_writes(input / CNY_PER_USD, output / CNY_PER_USD, cached / CNY_PER_USD)
}

#[rustfmt::skip]
const TABLE: &[(&str, Price)] = &[
    // Anthropic. Cache reads are a tenth of the input price except where the vendor set them lower.
    ("claude-fable-5-2",   claude(8.0, 40.0, 0.20)),
    ("claude-mythos-5-2",  claude(8.0, 40.0, 0.20)),
    ("claude-fable-5-1",   claude(10.0, 50.0, 0.25)),
    ("claude-mythos-5-1",  claude(10.0, 50.0, 0.25)),
    ("claude-fable-5",     claude(10.0, 50.0, 1.0)),
    ("claude-mythos-5",    claude(10.0, 50.0, 1.0)),
    ("claude-opus-5-5",    claude(4.0, 20.0, 0.20)),
    ("claude-opus-5",      claude(5.0, 25.0, 0.50)),
    ("claude-opus-4-8",    claude(5.0, 25.0, 0.50)),
    ("claude-opus-4-7",    claude(5.0, 25.0, 0.50)),
    ("claude-opus-4-6",    claude(5.0, 25.0, 0.50)),
    ("claude-sonnet-5-5",  claude(2.0, 10.0, 0.10)),
    ("claude-sonnet-5",    claude(2.0, 10.0, 0.20)),
    ("claude-sonnet-4-6",  claude(3.0, 15.0, 0.30)),
    ("claude-haiku-5-5",   Price::tiered(Rates::new(0.10, 0.50, 0.01), 100_000, Rates::new(0.50, 2.50, 0.05))),
    ("claude-haiku-4-5",   claude(1.0, 5.0, 0.10)),

    // OpenAI.
    ("gpt-6.3-astra",  gpt(8.0, 40.0, 0.40)),
    ("gpt-6.2-astra",  gpt(8.0, 40.0, 0.40)),
    ("gpt-6.2-sol",    gpt(2.0, 10.0, 0.10)),
    ("gpt-6.1-sol",    gpt(2.0, 10.0, 0.10)),
    ("gpt-6.1-terra",  gpt(1.0, 5.0, 0.05)),
    ("gpt-6-astra",    gpt(10.0, 50.0, 1.0)),
    ("gpt-6-sol",      gpt(2.0, 10.0, 0.20)),
    ("gpt-6-luna",     gpt(0.10, 0.50, 0.01)),
    ("gpt-5.6-sol",    gpt(5.0, 30.0, 0.50)),
    ("gpt-5.6-terra",  gpt(2.0, 12.0, 0.20)),
    ("gpt-5.6-luna",   gpt(0.20, 1.20, 0.02)),
    ("gpt-5.5",        Price::tiered(Rates::free_writes(5.0, 30.0, 0.50), 272_000, Rates::free_writes(10.0, 45.0, 1.0))),
    ("gpt-5.4",        Price::tiered(Rates::free_writes(2.5, 15.0, 0.25), 272_000, Rates::free_writes(5.0, 22.5, 0.50))),
    ("gpt-5.4-mini",   Price::flat(Rates::free_writes(0.75, 4.5, 0.075))),

    // Google. Output prices include thinking. The two Flash models are listed at the prices that
    // apply from 2027-01-01, twice what they cost until then.
    ("gemini-4-carbon",        gemini(4.0, 20.0, 0.20)),
    ("gemini-4-neon",          gemini(3.0, 15.0, 0.15)),
    ("gemini-4-hydrogen",      gemini(1.5, 7.5, 0.075)),
    ("gemini-3.8-flash",       gemini(1.5, 7.5, 0.15)),
    ("gemini-3.6-flash",       gemini(1.5, 7.5, 0.15)),
    ("gemini-3.5-flash-lite",  gemini(0.30, 2.5, 0.03)),
    ("gemini-3.1-flash-lite",  gemini(0.25, 1.5, 0.025)),
    ("gemini-3.1-pro-preview", Price::tiered(Rates::free_writes(2.0, 12.0, 0.20), 200_000, Rates::free_writes(4.0, 18.0, 0.40))),
    ("gemini-3-flash-preview", gemini(0.50, 3.0, 0.05)),
    ("gemini-2.5-flash-lite",  gemini(0.10, 0.40, 0.01)),

    // DeepSeek, at peak-hour prices; off-peak is half.
    ("deepseek-flash",   Price::flat(Rates::free_writes(0.30, 1.20, 0.006))),
    ("deepseek-v4-pro",  Price::flat(Rates::free_writes(1.32, 3.96, 0.044))),

    // xAI.
    ("grok-4.7",  grok(2.0, 6.0, 0.50)),
    ("grok-4.6",  grok(2.0, 6.0, 0.50)),
    ("grok-4.5",  grok(2.0, 6.0, 0.30)),
    ("grok-4.3",  grok(1.25, 2.5, 0.20)),

    // Mistral. Where no cache price is published, cached tokens count at the input price.
    ("mistral-large-4",       Price::flat(Rates::free_writes(0.70, 2.10, 0.07))),
    ("mistral-large-4-0",     Price::flat(Rates::free_writes(0.70, 2.10, 0.07))),
    ("mistral-large-latest",  Price::flat(Rates::free_writes(0.70, 2.10, 0.07))),
    ("mistral-small-2603",    Price::flat(Rates::free_writes(0.15, 0.60, 0.15))),
    ("mistral-small-latest",  Price::flat(Rates::free_writes(0.15, 0.60, 0.15))),
    ("ministral-14b-latest",  Price::flat(Rates::free_writes(0.20, 0.20, 0.20))),
    ("ministral-8b-latest",   Price::flat(Rates::free_writes(0.15, 0.15, 0.15))),
    ("ministral-3b-latest",   Price::flat(Rates::free_writes(0.10, 0.10, 0.10))),

    // Moonshot (Kimi), in yuan.
    ("kimi-k3.1-pro",            Price::flat(yuan(13.0, 68.0, 1.30))),
    ("kimi-k3.1-pro-highspeed",  Price::flat(yuan(26.0, 136.0, 1.30))),
    ("kimi-k3",                  Price::flat(yuan(20.0, 100.0, 2.0))),

    // Alibaba (Qwen), in yuan, Beijing region. A hit in the automatic cache costs a fifth of the
    // input price, except on the Flash model, where the page gives no such figure.
    ("qwen4-max",      Price::flat(yuan(10.0, 30.0, 2.0))),
    ("qwen3.8-max",    Price::flat(yuan(12.0, 36.0, 2.4))),
    ("qwen3.7-plus",   Price::tiered(yuan(2.0, 8.0, 0.4), 256_000, yuan(6.0, 24.0, 1.2))),
    ("qwen3.8-flash",  Price::flat(yuan(0.8, 2.7, 0.8))),

    // Zhipu (GLM), in yuan. GLM-5.1 costs more from 32K prompt tokens on.
    ("glm-5.4",         Price::flat(yuan(8.0, 28.0, 2.0))),
    ("glm-5.3",         Price::flat(yuan(8.0, 28.0, 2.0))),
    ("glm-5.3-flash",   Price::flat(yuan(0.8, 2.8, 0.23))),
    ("glm-5.3-flashx",  Price::flat(yuan(2.0, 7.0, 0.57))),
    ("glm-5.2",         Price::flat(yuan(8.0, 28.0, 2.0))),
    ("glm-5.1",         Price::tiered(yuan(6.0, 24.0, 1.3), 31_999, yuan(8.0, 28.0, 2.0))),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(input: u64, cached: u64, written: u64, output: u64) -> Usage {
        Usage { input_tokens: input, cached_tokens: cached, cache_write_tokens: written, output_tokens: output }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn a_call_is_priced_from_its_four_token_counts() {
        // 10k fresh input, 40k read from cache, 5k written, 2k out on Claude Opus 5.5.
        let cost = cost_usd(&[], "claude-opus-5-5", &usage(10_000, 40_000, 5_000, 2_000)).unwrap();
        assert!(close(cost, 0.04 + 0.008 + 0.025 + 0.04), "{cost}");
        assert_eq!(usage(10_000, 40_000, 5_000, 2_000).prompt_tokens(), 55_000);
    }

    #[test]
    fn model_ids_match_exactly_or_as_a_dated_release() {
        assert_eq!(price_of(&[], "claude-opus-5-5").unwrap().rates.input, 4.0);
        assert_eq!(price_of(&[], "claude-opus-5").unwrap().rates.input, 5.0, "the shorter id is its own model");
        assert_eq!(price_of(&[], "claude-haiku-4-5-20251001").unwrap().rates.output, 5.0);
        assert_eq!(price_of(&[], "gpt-5.5-2026-04-23").unwrap().rates.input, 5.0);
        assert_eq!(price_of(&[], "Anthropic/Claude-Sonnet-5-5").unwrap().rates.input, 2.0, "aggregator prefix and case are ignored");
        assert_eq!(price_of(&[], "models/gemini-4-carbon").unwrap().rates.output, 20.0);
        assert_eq!(price_of(&[], "gpt-5.4-mini").unwrap().rates.input, 0.75, "not priced as gpt-5.4");
        assert!(price_of(&[], "claude-opus-5-6").is_none(), "a model we have never heard of has no price");
        assert!(price_of(&[], "claude-opus-5-5-fast").is_none());
        assert!(price_of(&[], "some-local-model").is_none());
        assert!(cost_usd(&[], "some-local-model", &usage(1, 0, 0, 1)).is_none());
    }

    #[test]
    fn long_prompts_move_the_whole_request_to_the_higher_rates() {
        let short = cost_usd(&[], "gpt-6.3-astra", &usage(272_000, 0, 0, 1_000)).unwrap();
        assert!(close(short, 272_000.0 * 8.0 / 1e6 + 1_000.0 * 40.0 / 1e6), "{short}");
        let long = cost_usd(&[], "gpt-6.3-astra", &usage(200_000, 72_001, 0, 1_000)).unwrap();
        assert!(close(long, 200_000.0 * 16.0 / 1e6 + 72_001.0 * 0.80 / 1e6 + 1_000.0 * 60.0 / 1e6), "{long}");
        let haiku = cost_usd(&[], "claude-haiku-5-5", &usage(150_000, 0, 0, 0)).unwrap();
        assert!(close(haiku, 150_000.0 * 0.50 / 1e6), "{haiku}");
    }

    #[test]
    fn prices_in_yuan_are_converted_and_other_vendors_tier_at_their_own_thresholds() {
        let kimi = cost_usd(&[], "kimi-k3.1-pro", &usage(1_000_000, 0, 0, 1_000_000)).unwrap();
        assert!(close(kimi, (13.0 + 68.0) / 7.0), "{kimi}");
        assert_eq!(price_of(&[], "kimi-k3.1-pro-highspeed").unwrap().rates.input, 26.0 / 7.0, "not priced as kimi-k3.1-pro");
        assert_eq!(price_of(&[], "kimi/kimi-k3").unwrap().rates.output, 100.0 / 7.0);
        assert_eq!(price_of(&[], "qwen3.8-max-0902").unwrap().rates.input, 12.0 / 7.0);
        assert_eq!(price_of(&[], "GLM-5.3-FlashX").unwrap().rates.input, 2.0 / 7.0);
        assert_eq!(price_of(&[], "glm-5.3-flash").unwrap().rates.input, 0.8 / 7.0);
        // GLM-5.1 moves to the higher rates at 32K prompt tokens, Grok at 200K.
        assert!(close(cost_usd(&[], "glm-5.1", &usage(31_999, 0, 0, 0)).unwrap(), 31_999.0 * 6.0 / 7.0 / 1e6));
        assert!(close(cost_usd(&[], "glm-5.1", &usage(32_000, 0, 0, 0)).unwrap(), 32_000.0 * 8.0 / 7.0 / 1e6));
        assert!(close(cost_usd(&[], "grok-4.7", &usage(199_999, 0, 0, 0)).unwrap(), 199_999.0 * 2.0 / 1e6));
        assert!(close(cost_usd(&[], "grok-4.7", &usage(150_000, 50_000, 0, 1_000)).unwrap(), (150_000.0 * 4.0 + 50_000.0 * 1.0 + 1_000.0 * 12.0) / 1e6));
        assert_eq!(price_of(&[], "mistral-large-latest").unwrap().rates.output, 2.10);
        assert!(price_of(&[], "mistral-large-2411").is_none(), "an older Mistral Large is a different model");
    }

    #[test]
    fn the_users_own_price_wins_and_counts_cached_tokens_in_full() {
        let own = [PriceOverride { model: "Claude-Opus-5-5".into(), input_per_mtok: 1.0, output_per_mtok: 2.0 }];
        let cost = cost_usd(&own, "claude-opus-5-5", &usage(1_000_000, 1_000_000, 0, 1_000_000)).unwrap();
        assert!(close(cost, 1.0 + 1.0 + 2.0), "{cost}");
        let unknown = [PriceOverride { model: "my-model".into(), input_per_mtok: 0.5, output_per_mtok: 1.5 }];
        assert!(close(cost_usd(&unknown, "my-model", &usage(2_000_000, 0, 0, 0)).unwrap(), 1.0));
    }

    #[test]
    fn every_recommended_model_has_a_price() {
        for kind in [ProviderKind::Anthropic, ProviderKind::Gemini] {
            let (fast, strong) = recommended_models(kind).unwrap();
            assert!(price_of(&[], fast).is_some(), "{fast}");
            assert!(price_of(&[], strong).is_some(), "{strong}");
        }
        assert!(recommended_models(ProviderKind::OpenAiCompatible).is_none());
    }

    #[test]
    fn usage_adds_up_field_by_field() {
        let mut total = usage(1, 2, 3, 4);
        total.add(&usage(10, 20, 30, 40));
        assert_eq!(total, usage(11, 22, 33, 44));
        assert_eq!(serde_json::from_str::<Usage>("{}").unwrap(), Usage::default());
    }

    #[test]
    fn absurd_counts_do_not_overflow_and_unknown_models_are_counted_high() {
        let mut total = Usage { input_tokens: u64::MAX - 1, cached_tokens: 5, cache_write_tokens: 0, output_tokens: u64::MAX };
        total.add(&Usage { input_tokens: 10, cached_tokens: 1, cache_write_tokens: 2, output_tokens: 3 });
        assert_eq!(total, Usage { input_tokens: u64::MAX, cached_tokens: 6, cache_write_tokens: 2, output_tokens: u64::MAX });
        assert_eq!(total.prompt_tokens(), u64::MAX);

        let usage = Usage { input_tokens: 1_000_000, cached_tokens: 0, cache_write_tokens: 0, output_tokens: 100_000 };
        assert_eq!(estimate_usd(&[], "some-unheard-of-model", &usage), (15.0, false));
        let (known, priced) = estimate_usd(&[], "claude-haiku-5-5", &usage);
        assert!(priced && known < 1.0);
    }
}
