//! `collaborator install` and `collaborator uninstall`.

use crate::codexcli::{self, Codex};
use crate::plugin::{self, HookKind, MARKET_NAME, PLUGIN_NAME, PluginSpec};
use crate::record::{self, InstallRecord};
use collab_core::util::now_ms;
use collab_ipc::Client;
use collab_platform::Paths;
use collab_platform::paths::exe_name;
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct InstallOptions {
    pub paths: Paths,
    /// Where the two programs are installed.
    pub program_dir: PathBuf,
    /// Where the two programs are now (next to the running installer).
    pub source_dir: PathBuf,
    pub codex: Option<PathBuf>,
    pub codex_home: Option<PathBuf>,
    /// Use command hooks instead of MCP hooks.
    pub command_hooks: bool,
}

const PROGRAMS: [&str; 2] = ["collaborator", "collaboratorw"];

/// Returns the process exit code. Everything the user sees goes to `out`.
pub fn install(options: &InstallOptions, out: &mut dyn Write) -> i32 {
    let _ = writeln!(out, "Collaborator 安装");
    let program_dir = &options.program_dir;

    step(out, 1, &format!("复制程序到 {}", program_dir.display()));
    if let Err(reason) = copy_programs(options) {
        return fail(out, &reason, "");
    }
    done(out, "完成");

    step(out, 2, "查找 ChatGPT 桌面应用自带的 codex");
    let Some(codex) = codexcli::find(options.codex.as_deref(), options.codex_home.as_deref()) else {
        return fail(
            out,
            "没有找到 codex。请先安装并至少打开过一次 ChatGPT 桌面应用，然后重新运行安装。",
            "已经复制的程序文件没有删除，重新运行安装会接着做。",
        );
    };
    done(out, &format!("找到 {}", codex.version));

    step(out, 3, "注册插件来源并安装插件");
    if let Err(reason) = register(options, &codex) {
        return fail(out, &reason, "已经复制的程序文件没有删除，重新运行安装会接着做。");
    }
    done(out, "完成");

    step(out, 4, "检查安装结果");
    if let Err(reason) = verify(options, &codex) {
        return fail(out, &reason, "");
    }
    let record = InstallRecord {
        version: collab_core::APP_VERSION.to_string(),
        program_dir: program_dir.clone(),
        codex_path: Some(codex.path.clone()),
        codex_home: codex.home.clone(),
        hooks: if options.command_hooks { "command" } else { "mcp_tool" }.to_string(),
        installed_ms: now_ms(),
    };
    if let Err(e) = record::write(&options.paths, &record) {
        return fail(out, &format!("无法写入安装记录：{e}"), "");
    }
    done(out, "通过");

    let cli = program_dir.join(exe_name("collaborator"));
    let _ = write!(
        out,
        "\n程序已安装，监督尚未开启。\n\n\
         请在 ChatGPT 桌面应用中完成以下步骤：\n\n  \
         1. 完全退出并重新打开应用，确认 Collaborator 插件已启用。\n  \
         2. 【必做】审阅并信任 Collaborator 的 {} 个钩子。\n     \
         点击输入框附近的\"Review hooks\"，或打开\"设置 > Hooks\"。\n     \
         未完成审阅时，Collaborator 无法接收对话内容。\n  \
         3. 从左侧导航打开 Collaborator，完成首次设置。\n\n\
         插件更新后，如果钩子显示\"已修改\"，请重新审阅。\n\n\
         排查问题： \"{cli}\" doctor\n\
         卸载：     \"{cli}\" uninstall\n",
        plugin::HOOK_EVENTS.len(),
        cli = cli.display()
    );
    0
}

fn step(out: &mut dyn Write, n: u32, what: &str) {
    let _ = write!(out, "[{n}/4] {what} ... ");
    let _ = out.flush();
}

fn done(out: &mut dyn Write, word: &str) {
    let _ = writeln!(out, "{word}");
}

fn fail(out: &mut dyn Write, reason: &str, next: &str) -> i32 {
    let _ = writeln!(out, "失败\n{reason}");
    if !next.is_empty() {
        let _ = writeln!(out, "{next}");
    }
    1
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn copy_programs(options: &InstallOptions) -> Result<(), String> {
    let (source, target) = (&options.source_dir, &options.program_dir);
    for program in PROGRAMS {
        let file = source.join(exe_name(program));
        if !file.is_file() {
            return Err(format!("安装包不完整：没有找到 {}。请重新下载后再运行安装。", file.display()));
        }
    }
    if same_dir(source, target) {
        return Ok(());
    }
    // A running worker keeps its program file in use; it starts again by itself when needed.
    stop_worker(&options.paths);
    std::fs::create_dir_all(target).map_err(|e| format!("无法创建 {}：{e}", target.display()))?;
    for program in PROGRAMS {
        let name = exe_name(program);
        let destination = target.join(&name);
        if destination.exists() {
            // Keep the version being replaced; a file in use can be renamed but not overwritten.
            let previous = target.join(format!("{name}.previous"));
            let _ = std::fs::remove_file(&previous);
            std::fs::rename(&destination, &previous).map_err(|e| format!("无法替换 {}：{e}。请先退出 ChatGPT 桌面应用再重试。", destination.display()))?;
        }
        std::fs::copy(source.join(&name), &destination).map_err(|e| format!("无法复制到 {}：{e}", destination.display()))?;
    }
    Ok(())
}

/// Ask a running worker to stop and wait until it has. True when none is running afterwards.
pub fn stop_worker(paths: &Paths) -> bool {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return false };
    let client = Client::new(collab_platform::endpoint::ipc_endpoint(paths), "cli");
    if crate::startup::endpoint_missing(&client) {
        return true;
    }
    runtime.block_on(async {
        let short = Duration::from_secs(2);
        match client.call("shutdown", json!({}), short).await {
            Err(e) if e.is_unavailable() => return true,
            _ => {}
        }
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if client.call("health", json!({}), short).await.is_err_and(|e| e.is_unavailable()) {
                return true;
            }
        }
        false
    })
}

fn plugin_spec(options: &InstallOptions) -> PluginSpec {
    let cli = options.program_dir.join(exe_name("collaborator"));
    PluginSpec {
        exe_name: exe_name("collaborator"),
        data_dir: options.paths.is_overridden().then(|| options.paths.data_dir().to_path_buf()),
        hooks: if options.command_hooks { HookKind::Command { program: cli } } else { HookKind::McpTool },
    }
}

fn register(options: &InstallOptions, codex: &Codex) -> Result<(), String> {
    let market = options.paths.market_dir();
    let cli = options.program_dir.join(exe_name("collaborator"));
    plugin::write(&market, &cli, &plugin_spec(options)).map_err(|e| format!("无法生成插件目录 {}：{e}", market.display()))?;
    let selector = format!("{PLUGIN_NAME}@{MARKET_NAME}");
    // Registering again after an upgrade: take the old registration out first. Both commands
    // fail harmlessly on a first install.
    let _ = codex.run(&["plugin", "remove", &selector]);
    let _ = codex.run(&["plugin", "marketplace", "remove", MARKET_NAME]);
    let market_text = market.to_string_lossy();
    let added = codex.run(&["plugin", "marketplace", "add", &market_text]).map_err(|e| format!("无法运行 codex：{e}"))?;
    if !added.ok {
        return Err(format!("注册插件来源失败：{}", added.reason()));
    }
    let installed = codex.run(&["plugin", "add", &selector]).map_err(|e| format!("无法运行 codex：{e}"))?;
    if !installed.ok {
        return Err(format!("安装插件失败：{}", installed.reason()));
    }
    Ok(())
}

fn verify(options: &InstallOptions, codex: &Codex) -> Result<(), String> {
    let status = codex.plugin_status().map_err(|e| format!("无法确认插件状态：{e}"))?;
    if !status.installed {
        return Err("codex 没有列出 Collaborator 插件。".to_string());
    }
    if status.version.as_deref() != Some(collab_core::APP_VERSION) {
        return Err(format!("codex 里的插件版本是 {}，不是刚安装的 {}。", status.version.unwrap_or_else(|| "未知".into()), collab_core::APP_VERSION));
    }
    for program in PROGRAMS {
        let file = options.program_dir.join(exe_name(program));
        if !file.is_file() {
            return Err(format!("没有找到 {}。", file.display()));
        }
    }
    Ok(())
}

pub struct UninstallOptions {
    pub paths: Paths,
    pub program_dir: PathBuf,
    pub codex: Option<PathBuf>,
    pub codex_home: Option<PathBuf>,
    /// Also delete the review records and settings.
    pub purge: bool,
    /// Do not ask for confirmation.
    pub assume_yes: bool,
}

/// Explain, confirm, then act. `answer` supplies the user's reply to the confirmation.
pub fn uninstall(options: &UninstallOptions, out: &mut dyn Write, answer: &mut dyn FnMut() -> String) -> i32 {
    let data_dir = options.paths.data_dir().display().to_string();
    let _ = writeln!(out, "Collaborator 卸载\n");
    if options.purge {
        let _ = writeln!(out, "将要删除：程序文件、插件、随 Windows 登录启动的设置、已保存的 API 密钥、本机的评审记录和设置。删除后无法恢复。\n");
    } else {
        let _ = writeln!(
            out,
            "将要删除：程序文件、插件、随 Windows 登录启动的设置、已保存的 API 密钥。\n\
             将会保留：本机的评审记录和设置（{data_dir}）。\n\
             如果要连本机数据一起删除，请取消，改用：collaborator.exe uninstall --purge\n"
        );
    }
    if !options.assume_yes {
        let prompt = if options.purge { "继续卸载并删除全部本机数据？[y/N] " } else { "继续卸载并保留本机数据？[Y/n] " };
        let _ = write!(out, "{prompt}");
        let _ = out.flush();
        let reply = answer().trim().to_ascii_lowercase();
        // Keeping data defaults to yes; deleting everything defaults to no.
        let confirmed = if options.purge { reply == "y" || reply == "yes" } else { reply.is_empty() || reply == "y" || reply == "yes" };
        if !confirmed {
            let _ = writeln!(out, "已取消，没有做任何改动。");
            return 1;
        }
    }

    let mut problems: Vec<String> = Vec::new();
    let _ = write!(out, "[1/3] 停止后台进程并取消随登录启动 ... ");
    let _ = out.flush();
    if !stop_worker(&options.paths) {
        problems.push("后台进程没有在规定时间内停止。".into());
    }
    if let Err(e) = collab_platform::autostart::apply(&options.paths, false, &options.program_dir) {
        problems.push(format!("取消随登录启动失败：{e}"));
    }
    let _ = writeln!(out, "完成");

    let _ = write!(out, "[2/3] 移除插件 ... ");
    let _ = out.flush();
    let recorded = record::read(&options.paths);
    let codex_path = options.codex.clone().or_else(|| recorded.as_ref().and_then(|r| r.codex_path.clone()));
    let codex_home = options.codex_home.clone().or_else(|| recorded.as_ref().and_then(|r| r.codex_home.clone()));
    match codexcli::find_recorded(codex_path.as_deref(), codex_home.as_deref()) {
        Some(codex) => {
            let _ = codex.run(&["plugin", "remove", &format!("{PLUGIN_NAME}@{MARKET_NAME}")]);
            let _ = codex.run(&["plugin", "marketplace", "remove", MARKET_NAME]);
            if codex.plugin_status().is_ok_and(|s| s.installed) {
                problems.push("codex 里仍然列着 Collaborator 插件，请在 ChatGPT 桌面应用的插件页里手动移除。".into());
            }
        }
        None => problems.push("没有找到 codex，插件登记没有移除。请在 ChatGPT 桌面应用的插件页里手动移除 Collaborator。".into()),
    }
    let _ = std::fs::remove_dir_all(options.paths.market_dir());
    let _ = writeln!(out, "完成");

    let _ = write!(out, "[3/3] 删除程序文件和已保存的密钥 ... ");
    let _ = out.flush();
    let store = collab_platform::creds::default_store(&options.paths);
    for seat in 1..=2u8 {
        if let Err(e) = store.delete(&collab_platform::creds::key_name(seat)) {
            problems.push(format!("删除监督方 {seat} 的密钥失败：{e}"));
        }
    }
    record::remove(&options.paths);
    if options.purge
        && let Err(e) = std::fs::remove_dir_all(options.paths.data_dir())
        && options.paths.data_dir().exists()
    {
        problems.push(format!("删除本机数据失败：{e}"));
    }
    if let Err(e) = collab_platform::process::remove_dir_now_or_after_exit(&options.program_dir) {
        problems.push(format!("删除程序文件失败：{e}"));
    }
    // The app, still running, may have started the worker again in the meantime.
    let _ = collab_platform::autostart::apply(&options.paths, false, &options.program_dir);
    let _ = writeln!(out, "完成\n");

    if options.purge {
        let _ = writeln!(out, "已卸载，本机数据已全部删除。");
    } else {
        let _ = writeln!(out, "已卸载。本机数据保留在 {data_dir}，\n以后不需要了，直接删除这个文件夹即可。");
    }
    if !problems.is_empty() {
        let _ = writeln!(out, "\n有 {} 件事没有做成：", problems.len());
        for (i, problem) in problems.iter().enumerate() {
            let _ = writeln!(out, "  {}. {problem}", i + 1);
        }
        return 1;
    }
    0
}
