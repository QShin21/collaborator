//! User settings. API keys are not here: they live in the operating system's credential store.

use crate::review::Seat;
use serde::{Deserialize, Serialize};

/// The kind of model service a reviewer seat talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Anthropic,
    Gemini,
    /// Any service that implements the OpenAI chat-completions interface.
    OpenAiCompatible,
}

impl ProviderKind {
    /// The official address, or `None` when the user has to supply one.
    pub fn default_base_url(self) -> Option<&'static str> {
        match self {
            ProviderKind::Anthropic => Some("https://api.anthropic.com"),
            ProviderKind::Gemini => Some("https://generativelanguage.googleapis.com"),
            ProviderKind::OpenAiCompatible => None,
        }
    }

    /// The name in the service drop-down of the key window.
    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::Anthropic => "Anthropic（Claude）",
            ProviderKind::Gemini => "Google（Gemini）",
            ProviderKind::OpenAiCompatible => "OpenAI 兼容接口",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::Gemini => "gemini",
            ProviderKind::OpenAiCompatible => "open_ai_compatible",
        }
    }
}

/// How much checking is done, and with which class of model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Intensity {
    /// One fast model per turn (the first seat); strong models only at checkpoints.
    Economy,
    /// Every seat's fast model per turn; strong models at checkpoints and on disagreement.
    #[default]
    Standard,
    /// Every seat's strong model on every turn, with a synthesis each time.
    Deep,
}

/// One reviewer seat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Supervisor {
    /// 1 or 2.
    pub seat: Seat,
    pub kind: ProviderKind,
    pub base_url: String,
    /// Seat 2 only: use seat 1's service, address and key (one key that reaches several vendors).
    #[serde(default)]
    pub shares_seat1_connection: bool,
    /// Model for the per-turn check.
    #[serde(default)]
    pub fast_model: Option<String>,
    /// Model for reviews at checkpoints.
    #[serde(default)]
    pub strong_model: Option<String>,
    /// The address the user agreed to send conversation content to. Nothing is sent while this
    /// differs from `base_url`.
    #[serde(default)]
    pub consented_base_url: Option<String>,
    /// Explicit proxy URL; `None` follows the system proxy.
    #[serde(default)]
    pub proxy: Option<String>,
}

impl Supervisor {
    pub fn models_chosen(&self) -> bool {
        self.fast_model.as_deref().is_some_and(|m| !m.is_empty()) && self.strong_model.as_deref().is_some_and(|m| !m.is_empty())
    }

    /// The user has agreed to send content to the address currently configured.
    pub fn consented(&self) -> bool {
        self.consented_base_url.as_deref().is_some_and(|c| same_address(c, &self.base_url))
    }

    /// Ready to review: models chosen and the destination agreed to.
    pub fn ready(&self) -> bool {
        self.models_chosen() && self.consented()
    }

    /// Host part of the address, as listed under "发往" on the consent page.
    pub fn host(&self) -> String {
        host_of(&self.base_url)
    }

    /// The name shown in the panel, taken from the strong model.
    pub fn display_name(&self) -> String {
        let model = self.strong_model.as_deref().or(self.fast_model.as_deref()).unwrap_or("");
        display_name_for_model(model).unwrap_or_else(|| if model.is_empty() { format!("监督方 {}", self.seat) } else { model.to_string() })
    }
}

fn same_address(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/').eq_ignore_ascii_case(b.trim().trim_end_matches('/'))
}

/// `https://api.example.com:8443/v1/` -> `api.example.com:8443`.
pub fn host_of(url: &str) -> String {
    let rest = url.trim().split_once("://").map(|(_, r)| r).unwrap_or(url.trim());
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority).to_ascii_lowercase()
}

/// Family name for well-known model ids; `None` when the id is not recognized.
pub fn display_name_for_model(model: &str) -> Option<String> {
    let m = model.to_ascii_lowercase();
    // Aggregators prefix the vendor: "anthropic/claude-...", "google/gemini-...".
    let m = m.rsplit('/').next().unwrap_or(&m);
    let families: [(&str, &str); 12] = [
        ("claude", "Claude"),
        ("gemini", "Gemini"),
        ("deepseek", "DeepSeek"),
        ("qwen", "Qwen"),
        ("glm", "GLM"),
        ("kimi", "Kimi"),
        ("moonshot", "Kimi"),
        ("doubao", "豆包"),
        ("grok", "Grok"),
        ("mistral", "Mistral"),
        ("llama", "Llama"),
        ("ernie", "文心"),
    ];
    families.iter().find(|(prefix, _)| m.starts_with(prefix)).map(|(_, name)| name.to_string())
}

/// A price the user entered for a model, overriding the built-in table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceOverride {
    pub model: String,
    /// US dollars per million input tokens.
    pub input_per_mtok: f64,
    /// US dollars per million output tokens.
    pub output_per_mtok: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Consent {
    /// When the user ticked "我已了解以上内容，同意发送" (Unix ms). `None` until then.
    #[serde(default)]
    pub agreed_at_ms: Option<i64>,
    /// Also supervise conversations that existed before consent (sends their earlier content).
    #[serde(default)]
    pub include_existing_threads: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub supervisors: Vec<Supervisor>,
    #[serde(default)]
    pub consent: Consent,
    #[serde(default)]
    pub intensity: Intensity,
    /// Attach unread review opinions to the user's next message.
    #[serde(default = "yes")]
    pub auto_relay: bool,
    /// Hold the end of a turn until it has been checked, and send the assistant back to work
    /// when the check finds a blocking problem.
    #[serde(default)]
    pub auto_gate: bool,
    /// Show a line in the chat on every automatic relay, not only the first one per conversation.
    #[serde(default)]
    pub notify_every_relay: bool,
    #[serde(default)]
    pub daily_budget_usd: Option<f64>,
    #[serde(default)]
    pub thread_budget_usd: Option<f64>,
    /// Conversations whose working directory is under one of these are neither read nor sent.
    #[serde(default)]
    pub excluded_dirs: Vec<String>,
    #[serde(default = "default_retention_days")]
    pub retention_days: u32,
    /// Start the background process when the user signs in to Windows.
    #[serde(default = "yes")]
    pub autostart: bool,
    #[serde(default)]
    pub prices: Vec<PriceOverride>,
    /// Run a routine review after this many turns without one. 0 turns it off.
    #[serde(default = "default_periodic_turns")]
    pub periodic_review_turns: u32,
}

fn yes() -> bool {
    true
}

fn default_retention_days() -> u32 {
    30
}

fn default_periodic_turns() -> u32 {
    12
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            supervisors: Vec::new(),
            consent: Consent::default(),
            intensity: Intensity::default(),
            auto_relay: true,
            auto_gate: false,
            notify_every_relay: false,
            daily_budget_usd: None,
            thread_budget_usd: None,
            excluded_dirs: Vec::new(),
            retention_days: default_retention_days(),
            autostart: true,
            prices: Vec::new(),
            periodic_review_turns: default_periodic_turns(),
        }
    }
}

impl Settings {
    pub fn supervisor(&self, seat: Seat) -> Option<&Supervisor> {
        self.supervisors.iter().find(|s| s.seat == seat)
    }

    pub fn supervisor_mut(&mut self, seat: Seat) -> Option<&mut Supervisor> {
        self.supervisors.iter_mut().find(|s| s.seat == seat)
    }

    /// Seats that may be sent conversation content right now, in seat order.
    pub fn active_seats(&self) -> Vec<&Supervisor> {
        if self.consent.agreed_at_ms.is_none() {
            return Vec::new();
        }
        let mut seats: Vec<&Supervisor> = self.supervisors.iter().filter(|s| s.ready()).collect();
        seats.sort_by_key(|s| s.seat);
        seats
    }

    /// First-run setup is finished: consent given and at least one seat ready.
    pub fn setup_complete(&self) -> bool {
        !self.active_seats().is_empty()
    }

    /// The seat whose connection (service, address, key, proxy) `seat` uses.
    pub fn connection_seat(&self, seat: Seat) -> Seat {
        match self.supervisor(seat) {
            Some(s) if s.shares_seat1_connection && seat != 1 => 1,
            _ => seat,
        }
    }

    /// True when the working directory of a conversation falls under an excluded directory.
    pub fn is_excluded(&self, cwd: &str) -> bool {
        let cwd = normalize_dir(cwd);
        self.excluded_dirs.iter().map(|d| normalize_dir(d)).filter(|d| !d.is_empty()).any(|d| cwd == d || cwd.starts_with(&format!("{d}/")))
    }

    /// Names shown for the active seats. When both would read the same, the model id is added.
    pub fn display_names(&self) -> Vec<(Seat, String)> {
        let seats = self.active_seats();
        let mut names: Vec<(Seat, String)> = seats.iter().map(|s| (s.seat, s.display_name())).collect();
        if names.len() == 2 && names[0].1 == names[1].1 {
            for (i, s) in seats.iter().enumerate() {
                if let Some(model) = s.strong_model.as_deref() {
                    names[i].1 = model.to_string();
                }
            }
            if names[0].1 == names[1].1 {
                for (seat, name) in names.iter_mut() {
                    *name = format!("{name}（监督方 {seat}）");
                }
            }
        }
        names
    }

    /// Remove anything that should never be stored here, and repair obviously broken values.
    pub fn sanitize(&mut self) {
        self.supervisors.retain(|s| s.seat == 1 || s.seat == 2);
        self.supervisors.sort_by_key(|s| s.seat);
        self.supervisors.dedup_by_key(|s| s.seat);
        for s in &mut self.supervisors {
            s.base_url = s.base_url.trim().trim_end_matches('/').to_string();
            if s.seat == 1 {
                s.shares_seat1_connection = false;
            }
            if s.proxy.as_deref().is_some_and(|p| p.trim().is_empty()) {
                s.proxy = None;
            }
        }
        for budget in [&mut self.daily_budget_usd, &mut self.thread_budget_usd] {
            if budget.is_some_and(|b| !b.is_finite() || b <= 0.0) {
                *budget = None;
            }
        }
        self.retention_days = self.retention_days.clamp(1, 3650);
        self.excluded_dirs = self.excluded_dirs.iter().map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).collect();
        self.excluded_dirs.dedup();
        self.prices.retain(|p| !p.model.trim().is_empty() && p.input_per_mtok >= 0.0 && p.output_per_mtok >= 0.0);
    }
}

/// Lowercase, forward slashes, no trailing slash, no Windows extended-length prefix: enough to
/// compare a conversation's directory with a directory the user picked.
fn normalize_dir(path: &str) -> String {
    let p = path.trim().replace('\\', "/");
    let p = p.strip_prefix("//?/").unwrap_or(&p);
    p.trim_end_matches('/').to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seat(seat: Seat, kind: ProviderKind, strong: &str) -> Supervisor {
        let base_url = kind.default_base_url().unwrap_or("https://api.example.com/v1").to_string();
        Supervisor {
            seat,
            kind,
            consented_base_url: Some(base_url.clone()),
            base_url,
            shares_seat1_connection: false,
            fast_model: Some(format!("{strong}-fast")),
            strong_model: Some(strong.into()),
            proxy: None,
        }
    }

    fn consented(supervisors: Vec<Supervisor>) -> Settings {
        Settings { supervisors, consent: Consent { agreed_at_ms: Some(1), include_existing_threads: false }, ..Default::default() }
    }

    #[test]
    fn defaults_match_what_the_user_agreed_to() {
        let s = Settings::default();
        assert_eq!(s.intensity, Intensity::Standard);
        assert!(s.auto_relay && !s.auto_gate && !s.notify_every_relay);
        assert_eq!(s.retention_days, 30);
        assert!(s.autostart);
        assert!(!s.setup_complete());
        // An empty object from an older version loads with the same defaults.
        assert_eq!(serde_json::from_str::<Settings>("{}").unwrap(), s);
    }

    #[test]
    fn nothing_is_active_without_consent_or_with_a_changed_address() {
        let mut s = consented(vec![seat(1, ProviderKind::Anthropic, "claude-opus-5-5"), seat(2, ProviderKind::Gemini, "gemini-pro")]);
        assert_eq!(s.active_seats().len(), 2);
        s.supervisor_mut(2).unwrap().base_url = "https://proxy.example.net".into();
        assert_eq!(s.active_seats().iter().map(|x| x.seat).collect::<Vec<_>>(), [1], "changed address needs new consent");
        s.supervisor_mut(2).unwrap().base_url = "https://generativelanguage.googleapis.com/".into();
        assert_eq!(s.active_seats().len(), 2, "a trailing slash is not a different address");
        s.consent.agreed_at_ms = None;
        assert!(s.active_seats().is_empty());
        assert!(!s.setup_complete());
    }

    #[test]
    fn a_seat_without_both_models_is_not_ready() {
        let mut one = seat(1, ProviderKind::Anthropic, "claude-opus-5-5");
        one.fast_model = None;
        assert!(!one.ready());
        assert!(!consented(vec![one]).setup_complete());
    }

    #[test]
    fn display_names_come_from_the_model_family() {
        assert_eq!(display_name_for_model("claude-opus-5-5").as_deref(), Some("Claude"));
        assert_eq!(display_name_for_model("google/gemini-pro").as_deref(), Some("Gemini"));
        assert_eq!(display_name_for_model("DeepSeek-Chat").as_deref(), Some("DeepSeek"));
        assert_eq!(display_name_for_model("some-new-model"), None);
        let s = consented(vec![seat(1, ProviderKind::Anthropic, "claude-opus-5-5"), seat(2, ProviderKind::OpenAiCompatible, "some-new-model")]);
        assert_eq!(s.display_names(), [(1, "Claude".to_string()), (2, "some-new-model".to_string())]);
        let same = consented(vec![seat(1, ProviderKind::Anthropic, "claude-opus-5-5"), seat(2, ProviderKind::OpenAiCompatible, "claude-sonnet-5-5")]);
        assert_eq!(same.display_names(), [(1, "claude-opus-5-5".to_string()), (2, "claude-sonnet-5-5".to_string())]);
    }

    #[test]
    fn excluded_directories_match_subdirectories_on_either_slash_style() {
        let s = Settings { excluded_dirs: vec!["C:\\Work\\Secret".into(), "/home/me/private/".into()], ..Default::default() };
        assert!(s.is_excluded("c:/work/secret"));
        assert!(s.is_excluded("C:\\Work\\Secret\\sub\\dir"));
        assert!(s.is_excluded("\\\\?\\C:\\Work\\Secret"));
        assert!(!s.is_excluded("C:\\Work\\SecretOther"));
        assert!(s.is_excluded("/home/me/private/x"));
        assert!(!s.is_excluded("/home/me"));
        assert!(!Settings::default().is_excluded("/anything"));
    }

    #[test]
    fn hosts_are_extracted_without_path_or_credentials() {
        assert_eq!(host_of("https://api.anthropic.com"), "api.anthropic.com");
        assert_eq!(host_of("https://user:pw@Example.com:8443/v1/"), "example.com:8443");
        assert_eq!(host_of("api.example.com/v1"), "api.example.com");
    }

    #[test]
    fn sanitize_repairs_bad_values() {
        let mut two = seat(2, ProviderKind::Gemini, "gemini-pro");
        two.proxy = Some("  ".into());
        let mut s = Settings {
            supervisors: vec![
                two.clone(),
                Supervisor { seat: 9, ..two.clone() },
                Supervisor { shares_seat1_connection: true, base_url: " https://a.b/ ".into(), ..seat(1, ProviderKind::Anthropic, "x") },
                two,
            ],
            daily_budget_usd: Some(-1.0),
            thread_budget_usd: Some(f64::NAN),
            retention_days: 0,
            excluded_dirs: vec!["  ".into(), "/a".into()],
            ..Default::default()
        };
        s.sanitize();
        assert_eq!(s.supervisors.iter().map(|x| x.seat).collect::<Vec<_>>(), [1, 2]);
        assert!(!s.supervisors[0].shares_seat1_connection);
        assert_eq!(s.supervisors[0].base_url, "https://a.b");
        assert_eq!(s.supervisors[1].proxy, None);
        assert_eq!((s.daily_budget_usd, s.thread_budget_usd), (None, None));
        assert_eq!(s.retention_days, 1);
        assert_eq!(s.excluded_dirs, ["/a"]);
    }

    #[test]
    fn shared_connection_points_seat_two_at_seat_one() {
        let mut two = seat(2, ProviderKind::OpenAiCompatible, "gemini-pro");
        two.shares_seat1_connection = true;
        let s = consented(vec![seat(1, ProviderKind::OpenAiCompatible, "claude-opus-5-5"), two]);
        assert_eq!(s.connection_seat(2), 1);
        assert_eq!(s.connection_seat(1), 1);
    }
}
