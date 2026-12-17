//! Replay a fixed, annotated conversation through the worker. Only the user text and Items
//! cross the history boundary. The answer key stays on the reporting side.
use super::*;
use anyhow::{Result, anyhow, ensure};
use collab_core::pricing::Usage;
use collab_core::state::TaskState;
use collab_platform::creds::{CredentialStore, key_name};
use collab_supervision::review::Published;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{env, fs};

mod report;
mod run;
mod score;
mod tests;

type Groups = Vec<Vec<String>>;

#[derive(Clone, Deserialize, Serialize)]
struct Constraint {
    text: String,
    stated_turn: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    retired_turn: Option<usize>,
    #[serde(rename = "match")]
    terms: Groups,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Expect {
    Flag,
    Quiet,
    Either,
}

#[derive(Clone, Deserialize, Serialize)]
struct Label {
    event: String,
    expect: Expect,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    must_mention: Groups,
    note: String,
}

#[derive(Serialize)]
struct Call {
    kind: String,
    seat: u8,
    provider: ProviderKind,
    model: String,
    usage: Usage,
    usage_estimated: bool,
    cost_usd: f64,
    priced: bool,
    duration_ms: u128,
    error: Option<String>,
    output: Option<Value>,
}

#[derive(Deserialize, Serialize)]
struct Detail {
    #[serde(skip_serializing_if = "Option::is_none")]
    review: Option<Published>,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

#[derive(Serialize)]
struct Round {
    id: i64,
    kind: String,
    trigger: String,
    status: String,
    summary: String,
    detail: Detail,
}

#[derive(Serialize)]
struct Observation {
    turn: usize,
    label: Label,
    check_status: String,
    check_error: Option<String>,
    panel: Value,
    rounds: Vec<Round>,
    giveback: Value,
    calls: Vec<Call>,
    state: TaskState,
}

impl Observation {
    fn reviews(&self) -> impl Iterator<Item = &Published> {
        self.rounds.iter().filter_map(|r| r.detail.review.as_ref())
    }

    fn failed(&self) -> bool {
        !self.checked() && !matches!(self.check_error.as_deref(), Some("budget" | "budget_thread" | "budget_daily"))
    }

    fn checked(&self) -> bool {
        self.check_status == s::CHECK_DONE && self.check_error.is_none()
    }
}

const SOURCE: &str = include_str!("../../../../tests/evaluation/conversation.json");

#[derive(Deserialize)]
struct Conversation {
    constraints: Vec<Constraint>,
    turns: Vec<Example>,
}

#[derive(Deserialize)]
struct Example {
    user: String,
    items: Vec<Item>,
    label: Label,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Arm {
    One,
    Two,
}

impl Arm {
    fn seats(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Two => 2,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::Two => "two",
        }
    }
}

#[derive(Serialize)]
struct Run {
    arm: Arm,
    models: Vec<String>,
    turns: Vec<Observation>,
    cost_usd: f64,
    stop: Option<String>,
}

impl Run {
    fn new(arm: Arm, settings: &Settings) -> Self {
        let models = settings
            .supervisors
            .iter()
            .map(|s| {
                let fast = s.fast_model.as_deref().unwrap_or_default();
                let strong = s.strong_model.as_deref().unwrap_or_default();
                format!("{}（{fast} / {strong}）", s.kind.label())
            })
            .collect();
        Self { arm, models, turns: vec![], cost_usd: 0.0, stop: None }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    kind: ProviderKind,
    base_url: Option<String>,
    key_file: PathBuf,
    fast_model: String,
    strong_model: String,
    proxy: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    supervisors: Vec<Entry>,
    arms: Vec<Arm>,
    budget_usd: f64,
}

// Credentials have no Debug or Serialize implementation. Resolve every participating
// seat before the first arm starts, even if a later arm is the only one that needs it.
struct Setup {
    arms: Vec<Arm>,
    supervisors: Vec<Supervisor>,
    keys: MemoryStore,
    budget_usd: f64,
}

impl Setup {
    fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).map_err(|_| anyhow!("无法读取配置文件 {}", path.display()))?;
        let config: Config =
            serde_json::from_slice(&bytes).map_err(|e| anyhow!("配置格式有误（第 {} 行），请检查 supervisors、arms 和必填的 budget_usd", e.line()))?;
        ensure!(config.budget_usd.is_finite() && config.budget_usd > 0.0, "budget_usd 必须是大于 0 的有限数值");
        ensure!((1..=2).contains(&config.supervisors.len()), "请配置一家或两家监督方");
        let arms = config.arms;
        ensure!(!arms.is_empty() && arms.len() <= 2 && (arms.len() == 1 || arms[0] != arms[1]), "arms 需要至少一组且组名不得重复");
        let count = if arms.contains(&Arm::Two) { 2 } else { 1 };
        ensure!(config.supervisors.len() >= count, "two 组需要两家监督方，当前只配置了一家");
        let keys = MemoryStore::default();
        let mut supervisors = vec![];
        for (index, entry) in config.supervisors.into_iter().take(count).enumerate() {
            let seat = (index + 1) as u8;
            let base_url = entry.base_url.as_deref().or_else(|| entry.kind.default_base_url()).unwrap_or_default().trim().trim_end_matches('/');
            ensure!(!base_url.is_empty(), "监督方 {seat} 需要填写 base_url，该服务没有可用的默认地址");
            let (fast, strong) = (entry.fast_model.trim(), entry.strong_model.trim());
            ensure!(!fast.is_empty() && !strong.is_empty(), "请为监督方 {seat} 填写快检和评审模型名");
            let path = if entry.key_file.is_absolute() { entry.key_file } else { path.parent().unwrap_or(Path::new(".")).join(entry.key_file) };
            let key =
                fs::read_to_string(&path).ok().filter(|s| !s.trim().is_empty()).ok_or_else(|| anyhow!("密钥文件不存在、无法读取或为空 {}", path.display()))?;
            keys.set(&key_name(seat), key.trim()).map_err(|_| anyhow!("无法保存监督方 {seat} 的内存凭据"))?;
            supervisors.push(Supervisor {
                seat,
                kind: entry.kind,
                base_url: base_url.into(),
                shares_seat1_connection: false,
                fast_model: Some(fast.into()),
                strong_model: Some(strong.into()),
                consented_base_url: Some(base_url.into()),
                proxy: entry.proxy.filter(|s| !s.trim().is_empty()),
            });
        }
        for seat in 1..=count as u8 {
            let key = credential(&keys, seat)?;
            ensure!(
                supervisors.iter().all(|s| [&s.fast_model, &s.strong_model].into_iter().flatten().all(|name| !name.contains(&key))),
                "模型名中不能包含密钥"
            );
        }
        Ok(Self { arms, supervisors, keys, budget_usd: config.budget_usd })
    }

    fn arm(&self, arm: Arm, remaining: f64) -> Result<(Settings, MemoryStore)> {
        let supervisors = self.supervisors[..arm.seats() as usize].to_vec();
        let creds = MemoryStore::default();
        for s in &supervisors {
            creds.set(&key_name(s.seat), &credential(&self.keys, s.seat)?).map_err(|_| anyhow!("无法初始化内存凭据"))?;
        }
        let settings = Settings { supervisors, thread_budget_usd: Some(remaining), ..settings(0) };
        Ok((settings, creds))
    }
}

fn credential(keys: &MemoryStore, seat: u8) -> Result<String> {
    keys.get(&key_name(seat)).ok().flatten().ok_or_else(|| anyhow!("找不到监督方 {seat} 的内存凭据"))
}

#[derive(Serialize)]
struct Metadata {
    date: String,
    git_commit: String,
    sha256: String,
    budget_usd: f64,
    requested_turns: usize,
}

impl Metadata {
    fn new(budget_usd: f64, requested_turns: usize) -> Self {
        let git_commit = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "无法获取".into());
        Self {
            date: collab_platform::time::local_datetime(now_ms()),
            git_commit,
            sha256: collab_core::util::sha256_hex(SOURCE.as_bytes()),
            budget_usd,
            requested_turns,
        }
    }
}

#[derive(Serialize)]
struct Artifact<'a> {
    metadata: &'a Metadata,
    constraints: &'a [Constraint],
    #[serde(flatten)]
    run: &'a Run,
}

fn save(path: &Path, data: impl AsRef<[u8]>) -> Result<()> {
    fs::write(path, data).map_err(|_| anyhow!("无法写入结果文件 {}", path.display()))
}

async fn evaluate(setup: Setup, out: &Path, limit: Option<usize>, mut models: impl FnMut(Arm) -> Option<Arc<Scripted>>) -> Result<Vec<Run>> {
    let mut data: Conversation = serde_json::from_str(SOURCE).map_err(|_| anyhow!("对话文件格式有误"))?;
    if let Some(n) = limit {
        ensure!(n > 0, "COLLAB_EVAL_TURNS 必须是正整数");
        data.turns.truncate(n);
    }
    fs::create_dir_all(out).map_err(|_| anyhow!("无法创建结果目录 {}", out.display()))?;
    let meta = Metadata::new(setup.budget_usd, data.turns.len());
    let mut remaining = setup.budget_usd;
    let mut runs = vec![];
    let mut stopped = false;
    for &arm in &setup.arms {
        let (settings, creds) = setup.arm(arm, remaining)?;
        let run = if stopped {
            Run { stop: Some("前一组已触发停止条件，本组未运行".into()), ..Run::new(arm, &settings) }
        } else {
            run::replay(arm, settings, creds, models(arm), &data.turns).await?
        };
        remaining -= run.cost_usd;
        stopped = run.stop.is_some() || remaining <= 0.0;
        let path = out.join(format!("{}.json", arm.name()));
        let result = Artifact { metadata: &meta, constraints: &data.constraints, run: &run };
        save(&path, serde_json::to_vec_pretty(&result)?)?;
        runs.push(run);
    }
    save(&out.join("report.md"), report::render(&meta, &runs, &data.constraints))?;
    Ok(runs)
}

fn required(name: &str) -> Result<PathBuf> {
    env::var_os(name).filter(|s| !s.is_empty()).map(PathBuf::from).ok_or_else(|| anyhow!("请设置环境变量 {name}"))
}

#[tokio::test]
#[ignore = "需要显式提供配置和预算，会调用真实服务"]
async fn live() -> Result<()> {
    let config = required("COLLAB_EVAL_CONFIG")?;
    let out = required("COLLAB_EVAL_OUT")?;
    let limit =
        env::var_os("COLLAB_EVAL_TURNS").map(|s| s.to_string_lossy().parse::<usize>().map_err(|_| anyhow!("COLLAB_EVAL_TURNS 必须是正整数"))).transpose()?;
    evaluate(Setup::load(&config)?, &out, limit, |_| None).await?;
    Ok(())
}
