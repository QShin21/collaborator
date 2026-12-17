//! Shared entry-point code of the two Collaborator executables.
//!
//! `collaborator` is the console program: the MCP server the host starts, the command-hook
//! entry point, and the install, uninstall and doctor commands. `collaboratorw` has no console
//! window: it is the background worker and the key window.

pub mod args;
pub mod codexcli;
mod doctor;
pub mod hookcmd;
pub mod install;
mod keywindow;
pub mod plugin;
pub mod record;
mod startup;

use args::Args;
use collab_platform::Paths;
use std::path::PathBuf;

const USAGE: &str = "用法：collaborator <命令> [选项]

命令：
  install      安装程序和 ChatGPT 桌面应用里的插件
  uninstall    卸载（加 --purge 连本机数据一起删除）
  doctor       检查安装和运行状态
  version      显示版本

  mcp、hook 由 ChatGPT 桌面应用调用，不需要手动运行。

选项：
  --data-dir <目录>     使用另一个数据目录（开发和测试用）
  --codex <路径>        指定 codex 程序的位置
  --codex-home <目录>   指定 codex 的配置目录
  --no-start            诊断时不启动后台进程
";

fn paths_of(args: &Args) -> Paths {
    match args.value("--data-dir") {
        Some(dir) => Paths::at(dir),
        None => Paths::resolve(),
    }
}

fn program_dir_of(args: &Args) -> PathBuf {
    args.value("--program-dir").map(PathBuf::from).unwrap_or_else(collab_platform::paths::program_dir)
}

fn current_exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from)).unwrap_or_else(|| PathBuf::from("."))
}

/// Entry point of the console program. Returns the exit code.
pub fn collaborator_main() -> i32 {
    collab_platform::console::use_utf8();
    let args = match Args::parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            return 2;
        }
    };
    let paths = paths_of(&args);
    let mut stdout = std::io::stdout();
    if matches!(args.command.as_deref(), Some("install" | "uninstall")) && collab_platform::package::inside() {
        // What they write would only exist for the app itself.
        eprintln!("这个终端运行在 ChatGPT 的应用环境里，在这里安装或卸载不会真正生效。\n请从开始菜单打开 PowerShell，再运行一次。");
        return 1;
    }
    match args.command.as_deref() {
        Some("mcp") => serve_mcp(&paths),
        Some("hook") => hookcmd::run(&paths),
        Some("doctor") => doctor::run(&paths, &args),
        Some("install") => {
            let options = install::InstallOptions {
                paths,
                program_dir: program_dir_of(&args),
                source_dir: current_exe_dir(),
                codex: args.value("--codex").map(PathBuf::from),
                codex_home: args.value("--codex-home").map(PathBuf::from),
                command_hooks: args.value("--hooks") == Some("command"),
            };
            install::install(&options, &mut stdout)
        }
        Some("uninstall") => {
            let options = install::UninstallOptions {
                paths,
                program_dir: program_dir_of(&args),
                codex: args.value("--codex").map(PathBuf::from),
                codex_home: args.value("--codex-home").map(PathBuf::from),
                purge: args.has("--purge"),
                assume_yes: args.has("--yes"),
            };
            let mut read_answer = || {
                let mut line = String::new();
                let _ = std::io::stdin().read_line(&mut line);
                line
            };
            install::uninstall(&options, &mut stdout, &mut read_answer)
        }
        Some("version") => {
            println!("Collaborator {}", collab_core::APP_VERSION);
            0
        }
        None if args.has("--version") => {
            println!("Collaborator {}", collab_core::APP_VERSION);
            0
        }
        None | Some("help") => {
            print!("{USAGE}");
            0
        }
        Some(other) => {
            eprintln!("不认识的命令：{other}\n\n{USAGE}");
            2
        }
    }
}

/// The MCP server: serve the host on standard input and output until it closes them.
fn serve_mcp(paths: &Paths) -> i32 {
    let _ = paths.ensure();
    collab_platform::log::init(&paths.log_dir(), "mcp", false);
    let config = collab_mcp::Config { paths: paths.clone(), launch: record::worker_launch(paths), host: collab_mcp::HostInfo::detect() };
    collab_platform::info!(
        "mcp server {} started (pid {}), codex {}",
        collab_core::APP_VERSION,
        std::process::id(),
        if config.host.codex_path.is_some() { "found" } else { "not found among the parent processes" }
    );
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            collab_platform::error!("no runtime: {e}");
            return 1;
        }
    };
    let result = runtime.block_on(collab_mcp::run_stdio(config));
    collab_platform::info!("mcp server stopped");
    // A read on standard input may still be parked on a helper thread; do not wait for it.
    std::process::exit(if result.is_ok() { 0 } else { 1 });
}

/// Entry point of the program without a console window. Returns the exit code.
pub fn collaboratorw_main() -> i32 {
    let Ok(args) = Args::parse(std::env::args().skip(1)) else { return 2 };
    let paths = paths_of(&args);
    match args.command.as_deref() {
        Some("worker") if leave_package(&args) => 0,
        Some("worker") => run_worker(paths, args.has("--stderr")),
        Some("settings") => keywindow::run(paths),
        _ => 2,
    }
}

/// The worker shares its files and the sign-in registration with programs outside the ChatGPT
/// app, so it must not run in the app's package environment. Leaving takes two steps: the first
/// process started is still inside, and what that one starts is outside. Returns whether another
/// process has taken over; when leaving fails the worker runs where it is, and `doctor` says so.
fn leave_package(args: &Args) -> bool {
    if !collab_platform::package::inside() || args.has("--left") {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut rest: Vec<String> = std::env::args().skip(1).filter(|arg| arg != "--leaving").collect();
    rest.push(if args.has("--leaving") { "--left" } else { "--leaving" }.into());
    collab_platform::process::spawn_detached(&exe, &rest).is_ok()
}

fn run_worker(paths: Paths, log_to_stderr: bool) -> i32 {
    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(runtime) => runtime,
        Err(_) => return 1,
    };
    match runtime.block_on(collab_worker::run(collab_worker::Options { paths, log_to_stderr })) {
        Ok(_) => 0,
        Err(e) => {
            collab_platform::error!("worker failed: {e:#}");
            1
        }
    }
}
