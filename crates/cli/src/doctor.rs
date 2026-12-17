//! The report only uses facts from this invocation, never cached connection results.

use crate::args::Args;
use crate::codexcli::{self, Codex, PluginStatus};
use crate::startup::{self, StartError};
use collab_codex::{HookInfo, HookTrust};
use collab_core::{APP_VERSION, PLUGIN_ID, util::now_ms};
use collab_ipc::{Client, IpcError};
use collab_platform::{Paths, endpoint::ipc_endpoint, time};
use serde_json::{Value, json};
use std::fmt::Write;
use std::path::PathBuf;
use std::time::Duration;

struct Facts {
    exe: PathBuf,
    logs: PathBuf,
    host: Option<Host>,
    worker: Worker,
    inside_package: bool,
}

struct Host {
    codex: Codex,
    plugin: Result<PluginStatus, String>,
    hooks: Result<Hooks, String>,
}

#[derive(Default)]
struct Hooks {
    total: usize,
    trusted: usize,
}

enum Worker {
    Running { started: bool, health: Value },
    Stopped,
    Error(StartError),
}

pub fn run(paths: &Paths, args: &Args) -> i32 {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return 1 };
    let facts = runtime.block_on(collect(paths, args));
    let (text, problems) = report(&facts, now_ms());
    print!("{text}");
    i32::from(problems != 0)
}

async fn collect(paths: &Paths, args: &Args) -> Facts {
    let record = crate::record::read(paths).unwrap_or_default();
    let home = args.value("--codex-home").map(PathBuf::from).or(record.codex_home);
    let codex = match args.value("--codex") {
        Some(path) => codexcli::find(Some(path.as_ref()), home.as_deref()),
        None => codexcli::find_recorded(record.codex_path.as_deref(), home.as_deref()),
    };
    let host = match codex {
        Some(codex) => {
            let plugin = codex.plugin_status();
            let hooks = collab_codex::list_hooks(&codex.path, codex.home.as_deref(), paths.data_dir(), Duration::from_secs(20))
                .await
                .map(count_hooks)
                .map_err(|e| e.to_string());
            Some(Host { codex, plugin, hooks })
        }
        None => None,
    };
    let worker = check_worker(paths, args.has("--no-start")).await;
    let exe = std::env::current_exe().unwrap_or_else(|_| record.program_dir.join(collab_platform::paths::exe_name("collaborator")));
    Facts { exe, logs: paths.log_dir(), host, worker, inside_package: collab_platform::package::inside() }
}

fn count_hooks(hooks: Vec<HookInfo>) -> Hooks {
    let mut counts = Hooks::default();
    for hook in hooks {
        if hook.plugin_id.as_deref().and_then(|id| id.split('@').next()) == Some(PLUGIN_ID) {
            counts.total += 1;
            if hook.enabled && matches!(hook.trust, HookTrust::Trusted | HookTrust::Managed) {
                counts.trusted += 1;
            }
        }
    }
    counts
}

async fn check_worker(paths: &Paths, no_start: bool) -> Worker {
    let client = Client::new(ipc_endpoint(paths), "doctor");
    let health = || client.call("health", json!({"connections": true}), Duration::from_secs(45));
    let initial = if startup::endpoint_missing(&client) { Err(IpcError::Unavailable) } else { health().await };
    match initial {
        Ok(health) => return Worker::Running { started: false, health },
        Err(IpcError::Unavailable) if no_start => return Worker::Stopped,
        Err(IpcError::Unavailable) => {}
        Err(e) => return Worker::Error(StartError::Connection(e)),
    }
    if let Err(e) = startup::start(paths, &client).await {
        return Worker::Error(e);
    }
    match health().await {
        Ok(health) => Worker::Running { started: true, health },
        Err(e) => Worker::Error(StartError::Connection(e)),
    }
}

const NO_CODEX: &str = "无法检查（没有找到 codex）";
const NO_WORKER: &str = "无法检查（后台进程没有运行）";
const UNKNOWN: &str = "未知";
const RESTART: &str = "完全退出并重新打开 ChatGPT 桌面应用后再诊断一次。";
const SETUP: &str = "在 ChatGPT 桌面应用里从左侧导航打开 Collaborator，完成首次设置。";

#[derive(Default)]
struct Problems(Vec<(String, String)>);

impl Problems {
    fn add(&mut self, symptom: impl Into<String>, action: impl Into<String>) {
        self.0.push((symptom.into(), action.into()));
    }
}

fn report(facts: &Facts, now: i64) -> (String, usize) {
    let mut problems = Problems::default();
    let (codex, plugin, hooks) = match &facts.host {
        None => {
            problems.add(
                "没有找到 ChatGPT 桌面应用自带的 codex。",
                "请先安装并至少打开过一次 ChatGPT 桌面应用。如果已经安装，可以加 --codex <路径> 指定它的位置后重新诊断。",
            );
            ("没有找到".into(), NO_CODEX.into(), NO_CODEX.into())
        }
        Some(host) => {
            let found = format!("已找到 {}（{}）", host.codex.version, host.codex.path.display());
            let reinstall = format!("重新运行安装：\"{}\" install", facts.exe.display());
            (found, plugin_line(&host.plugin, &reinstall, &mut problems), hooks_line(&host.hooks, &mut problems))
        }
    };
    let worker = worker_line(facts, now, &mut problems);
    if facts.inside_package {
        problems.add("这次诊断是在 ChatGPT 的应用环境里运行的，结果可能不准。", "从开始菜单打开 PowerShell，再运行一次诊断。");
    } else if matches!(&facts.worker, Worker::Running { health, .. } if health["inside_package"] == true) {
        problems.add("后台进程运行在 ChatGPT 的应用环境里，它保存的记录和其他程序看到的不是同一份。", "完全退出 ChatGPT 桌面应用，等几秒后再运行一次诊断。");
    }
    let (database, supervisors, event) = match &facts.worker {
        Worker::Running { health, .. } => (database_line(&health["database"]), supervisors_line(health, &mut problems), event_line(health, now)),
        _ => (NO_WORKER.into(), NO_WORKER.into(), NO_WORKER.into()),
    };

    let mut text = format!(
        "Collaborator 诊断
程序版本      {APP_VERSION}
codex         {codex}
插件          {plugin}
钩子          {hooks}
后台进程      {worker}
数据库        {database}
监督方        {supervisors}
最近一次事件  {event}

"
    );
    let count = problems.0.len();
    if count == 0 {
        text.push_str("没有发现问题。\n");
    } else {
        let _ = writeln!(text, "发现 {count} 个问题：");
        for (i, (symptom, action)) in problems.0.iter().enumerate() {
            let _ = writeln!(text, "  {}. {symptom}\n     {action}", i + 1);
        }
    }
    (text, count)
}

fn plugin_line(status: &Result<PluginStatus, String>, reinstall: &str, problems: &mut Problems) -> String {
    match status {
        Err(reason) => {
            problems.add(format!("无法确认插件状态：{reason}。"), RESTART);
            format!("无法检查：{reason}")
        }
        Ok(p) if !p.installed => {
            problems.add("codex 里没有安装 Collaborator 插件。", reinstall);
            "未安装".into()
        }
        Ok(p) => {
            if !p.enabled {
                problems.add("Collaborator 插件没有启用。", "在 ChatGPT 桌面应用的插件页里启用 Collaborator，然后完全退出并重新打开应用。");
            }
            let version = p.version.as_deref().unwrap_or(UNKNOWN);
            if version != APP_VERSION {
                problems.add("插件的版本和程序不一致。", reinstall);
                format!("已安装，版本 {version}，和程序的 {APP_VERSION} 不一致")
            } else if p.enabled {
                "已安装，已启用".into()
            } else {
                "已安装，未启用".into()
            }
        }
    }
}

fn hooks_line(hooks: &Result<Hooks, String>, problems: &mut Problems) -> String {
    match hooks {
        Err(reason) => {
            problems.add(format!("无法读取钩子的状态：{reason}。"), RESTART);
            format!("无法检查：{reason}")
        }
        Ok(Hooks { total: 0, .. }) => {
            problems.add("宿主没有列出 Collaborator 的钩子。", "完全退出并重新打开 ChatGPT 桌面应用；如果还是没有，重新运行安装。");
            "没有找到 Collaborator 的钩子".into()
        }
        Ok(Hooks { total, trusted }) => {
            let mut line = format!("{total} 个，其中 {trusted} 个已信任");
            if trusted < total {
                let missing = total - trusted;
                let _ = write!(line, "，{missing} 个等待审阅");
                problems.add(
                    format!("有 {missing} 个钩子还没有信任，Collaborator 收不到完整的对话内容。"),
                    r#"在 ChatGPT 里点击输入框附近的"Review hooks"，或打开"设置 > Hooks"，逐个查看并信任。"#,
                );
            }
            line
        }
    }
}

fn worker_line(facts: &Facts, now: i64, problems: &mut Problems) -> String {
    match &facts.worker {
        Worker::Running { started: true, .. } => "运行中（刚由诊断启动）".into(),
        Worker::Running { health, .. } => {
            let duration = health["started_ms"].as_i64().and_then(|ms| now.checked_sub(ms)).map(time::duration_words).unwrap_or_else(|| UNKNOWN.into());
            format!("运行中（已运行 {duration}）")
        }
        Worker::Stopped => {
            problems.add("后台进程没有运行。", "去掉 --no-start 重新诊断，诊断会尝试启动它。");
            "未运行".into()
        }
        Worker::Error(StartError::Failed) => {
            problems.add("后台进程启动不了。", format!("查看日志目录 {} 里最新的文件；如果程序文件不完整，重新运行安装。", facts.logs.display()));
            "启动失败".into()
        }
        Worker::Error(StartError::Missing) => {
            problems.add("没有找到 collaboratorw 程序。", "重新运行安装。");
            "没有找到程序文件".into()
        }
        Worker::Error(StartError::Connection(e @ IpcError::VersionMismatch { .. })) => {
            problems.add(format!("{e}。"), "完全退出 ChatGPT 桌面应用，然后重新运行安装。");
            "版本不一致".into()
        }
        Worker::Error(StartError::Connection(e)) => {
            problems.add(format!("连不上后台进程：{e}。"), "完全退出 ChatGPT 桌面应用后再诊断一次。");
            format!("无法连接：{e}")
        }
    }
}

fn database_line(db: &Value) -> String {
    const MB: u64 = 1024 * 1024;
    let (Some(threads), Some(bytes)) = (db["threads"].as_u64(), db["bytes"].as_u64()) else { return UNKNOWN.into() };
    let usage = if bytes < MB { "占用不到 1 MB".to_string() } else { format!("占用 {} MB", bytes.saturating_add(MB / 2) / MB) };
    format!("正常（{threads} 条对话，{usage}）")
}

fn supervisors_line(health: &Value, problems: &mut Problems) -> String {
    let Some(connections) = health["connections"].as_array() else { return UNKNOWN.into() };
    if connections.is_empty() {
        problems.add("还没有配置监督模型，监督尚未开启。", SETUP);
        return "还没有配置".into();
    }
    let mut parts = Vec::new();
    for connection in connections {
        let name = connection["name"].as_str().unwrap_or(UNKNOWN);
        parts.push(match connection["ok"].as_bool() {
            Some(true) => format!("{name} 已连接"),
            Some(false) => {
                let status = format!("{name} {}", connection["status"].as_str().unwrap_or(UNKNOWN));
                problems.add(format!("{status}。"), r#"在 Collaborator 的"设置"里点"管理 API 密钥"，检查这个监督方的地址和密钥。"#);
                status
            }
            None => format!("{name} {UNKNOWN}"),
        });
    }
    if health["setup_complete"] == false {
        problems.add("首次设置还没有完成，监督尚未开启。", SETUP);
    }
    parts.join("；")
}

fn event_line(health: &Value, now: i64) -> String {
    let Some(event) = health.get("last_event_ms") else { return UNKNOWN.into() };
    if event.is_null() {
        return "还没有收到过".into();
    }
    let Some(ms) = event.as_i64().filter(|t| now.checked_sub(*t).is_some()) else { return UNKNOWN.into() };
    let stamp = if time::local_day(now) == time::local_day(ms) { time::local_hm(ms) } else { time::local_datetime(ms) };
    if stamp.is_empty() { UNKNOWN.into() } else { format!("{stamp}（{}）", time::ago(now, ms)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy() -> (Facts, i64) {
        let now = time::local_day_start_ms(1_797_422_671_000) + (12 * 60 + 7) * 60_000;
        let host = Host {
            codex: Codex { path: r"C:\Users\me\AppData\Local\Programs\ChatGPT\resources\codex.exe".into(), home: None, version: "0.178.0".into() },
            plugin: Ok(PluginStatus { installed: true, enabled: true, version: Some(env!("CARGO_PKG_VERSION").into()) }),
            hooks: Ok(Hooks { total: 5, trusted: 5 }),
        };
        let health = json!({
            "started_ms": now - 3 * 3_600_000, "database":{"threads":12,"bytes":4194304}, "last_event_ms":now - 180_000,
            "connections":[{"name":"Claude","ok":true},{"name":"Gemini","ok":true}], "setup_complete":true, "extra":true
        });
        (Facts { exe: "cli".into(), logs: "logs".into(), host: Some(host), worker: Worker::Running { started: false, health }, inside_package: false }, now)
    }

    #[test]
    fn a_healthy_install_has_eight_aligned_rows_and_no_findings() {
        let (facts, now) = healthy();
        let expected = r#"Collaborator 诊断
程序版本      VERSION
codex         已找到 0.178.0（C:\Users\me\AppData\Local\Programs\ChatGPT\resources\codex.exe）
插件          已安装，已启用
钩子          5 个，其中 5 个已信任
后台进程      运行中（已运行 3 小时）
数据库        正常（12 条对话，占用 4 MB）
监督方        Claude 已连接；Gemini 已连接
最近一次事件  12:04（3 分钟前）

没有发现问题。
"#;
        assert_eq!(report(&facts, now), (expected.replace("VERSION", env!("CARGO_PKG_VERSION")), 0));
    }

    #[test]
    fn only_enabled_trusted_or_managed_hooks_for_this_plugin_count_as_trusted() {
        let hook = |id: &str, trust, enabled| HookInfo {
            event: String::new(),
            handler: String::new(),
            trust,
            enabled,
            plugin_id: Some(id.into()),
            source: String::new(),
            source_path: None,
            key: String::new(),
        };
        let (mut facts, now) = healthy();
        facts.host.as_mut().unwrap().hooks = Ok(count_hooks(vec![
            hook("collaborator@local", HookTrust::Trusted, true),
            hook("collaborator@other", HookTrust::Managed, true),
            hook("collaborator", HookTrust::Trusted, true),
            hook("collaborator@local", HookTrust::Trusted, false),
            hook("collaborator@local", HookTrust::Modified, true),
            hook("collaborator-extra@local", HookTrust::Trusted, true),
        ]));
        let (text, count) = report(&facts, now);
        assert_eq!(count, 1);
        assert!(text.contains("钩子          5 个，其中 3 个已信任，2 个等待审阅\n"));
        assert!(text.ends_with(
            r#"发现 1 个问题：
  1. 有 2 个钩子还没有信任，Collaborator 收不到完整的对话内容。
     在 ChatGPT 里点击输入框附近的"Review hooks"，或打开"设置 > Hooks"，逐个查看并信任。
"#
        ));
    }

    #[test]
    fn missing_codex_and_a_stopped_worker_are_two_numbered_problems() {
        let (mut facts, now) = healthy();
        facts.host = None;
        facts.worker = Worker::Stopped;
        let (text, count) = report(&facts, now);
        assert_eq!(count, 2);
        assert!(
            text.contains("codex         没有找到\n插件          无法检查（没有找到 codex）\n钩子          无法检查（没有找到 codex）\n后台进程      未运行\n")
        );
        assert!(text.contains("发现 2 个问题：\n  1. 没有找到 ChatGPT 桌面应用自带的 codex。"));
        assert!(text.ends_with("  2. 后台进程没有运行。\n     去掉 --no-start 重新诊断，诊断会尝试启动它。\n"));
    }

    #[test]
    fn a_failed_launch_makes_all_three_worker_checks_unavailable() {
        let (mut facts, now) = healthy();
        facts.worker = Worker::Error(StartError::Failed);
        let (text, count) = report(&facts, now);
        assert_eq!(count, 1);
        assert!(text.contains("后台进程      启动失败\n数据库        无法检查（后台进程没有运行）\n监督方        无法检查（后台进程没有运行）\n最近一次事件  无法检查（后台进程没有运行）"));
        assert!(text.ends_with("  1. 后台进程启动不了。\n     查看日志目录 logs 里最新的文件；如果程序文件不完整，重新运行安装。\n"));
    }

    #[test]
    fn each_failed_connection_has_its_own_remedy_before_incomplete_setup() {
        let (mut facts, now) = healthy();
        let Worker::Running { health, .. } = &mut facts.worker else { unreachable!() };
        health["connections"][1] = json!({"name":"Gemini","ok":false,"status":"连接失败：密钥无效"});
        health["setup_complete"] = json!(false);
        let (text, count) = report(&facts, now);
        assert_eq!(count, 2);
        assert!(text.contains("监督方        Claude 已连接；Gemini 连接失败：密钥无效"));
        assert!(text.contains(
            r#"  1. Gemini 连接失败：密钥无效。
     在 Collaborator 的"设置"里点"管理 API 密钥"，检查这个监督方的地址和密钥。
  2. 首次设置还没有完成，监督尚未开启。"#
        ));
    }

    #[test]
    fn an_empty_configuration_needs_only_one_setup_reminder() {
        let (mut facts, now) = healthy();
        facts.worker = Worker::Running { started: true, health: json!({"connections":[],"setup_complete":false,"last_event_ms":null}) };
        let (text, count) = report(&facts, now);
        assert_eq!(count, 1);
        assert!(text.contains("运行中（刚由诊断启动）"));
        assert!(text.contains("监督方        还没有配置\n最近一次事件  还没有收到过"));
        assert!(text.ends_with("还没有配置监督模型，监督尚未开启。\n     在 ChatGPT 桌面应用里从左侧导航打开 Collaborator，完成首次设置。\n"));
    }

    #[test]
    fn missing_fields_are_unknown_and_sizes_round_only_above_one_mebibyte() {
        let (mut facts, now) = healthy();
        facts.worker = Worker::Running { started: false, health: json!({"last_event_ms":i64::MIN,"database":[]}) };
        assert!(report(&facts, now).0.contains("运行中（已运行 未知）\n数据库        未知\n监督方        未知\n最近一次事件  未知"));
        assert_eq!(database_line(&json!({"threads":0,"bytes":1048575})), "正常（0 条对话，占用不到 1 MB）");
        assert_eq!(database_line(&json!({"threads":1,"bytes":1048576})), "正常（1 条对话，占用 1 MB）");
        assert_eq!(database_line(&json!({"threads":2,"bytes":1572864})), "正常（2 条对话，占用 2 MB）");
        let yesterday = now - 86_400_000;
        assert_eq!(event_line(&json!({"last_event_ms":yesterday}), now), format!("{}（1 天前）", time::local_datetime(yesterday)));
    }
}
