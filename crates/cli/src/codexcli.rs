//! Finding the host's `codex` program and running its plugin commands.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Codex {
    pub path: PathBuf,
    /// As printed by `codex --version`, without the program name.
    pub version: String,
    /// The host's configuration directory when it is not the default one.
    pub home: Option<PathBuf>,
}

/// Places a `codex` that belongs to the ChatGPT desktop app may be found, most telling first:
/// one that is running right now, then the usual install locations, then `PATH`.
pub fn candidates() -> Vec<PathBuf> {
    let mut list = collab_platform::process::running_exes_named("codex");
    #[cfg(windows)]
    {
        let name = "codex.exe";
        for var in ["LOCALAPPDATA", "ProgramFiles"] {
            if let Some(base) = std::env::var_os(var).map(PathBuf::from) {
                list.push(base.join("Programs").join("ChatGPT").join("resources").join(name));
                list.push(base.join("ChatGPT").join("resources").join(name));
                list.push(base.join("OpenAI").join("Codex").join("bin").join(name));
            }
        }
    }
    #[cfg(not(windows))]
    {
        list.push(PathBuf::from("/usr/lib/chatgpt/resources/codex"));
        list.push(PathBuf::from("/opt/ChatGPT/resources/codex"));
        list.push(PathBuf::from("/Applications/ChatGPT.app/Contents/Resources/codex"));
    }
    if let Some(on_path) = collab_platform::process::find_on_path("codex") {
        list.push(on_path);
    }
    let mut unique: Vec<PathBuf> = Vec::new();
    for path in list {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    unique
}

/// The first candidate that exists and answers `--version`. `explicit` is tried alone.
pub fn find(explicit: Option<&Path>, home: Option<&Path>) -> Option<Codex> {
    let list = match explicit {
        Some(path) => vec![path.to_path_buf()],
        None => candidates(),
    };
    list.into_iter().filter(|p| p.is_file()).find_map(|path| {
        let version = version_of(&path)?;
        Some(Codex { path, version, home: home.map(Path::to_path_buf) })
    })
}

fn version_of(path: &Path) -> Option<String> {
    let output = quiet(Command::new(path).arg("--version")).output().ok()?;
    if !output.status.success() {
        return None;
    }
    // "codex-cli 0.178.0-alpha.5"
    let text = String::from_utf8_lossy(&output.stdout);
    let version = text.lines().rev().find(|l| !l.trim().is_empty())?.split_whitespace().last()?.to_string();
    version.chars().next().is_some_and(|c| c.is_ascii_digit()).then_some(version)
}

fn quiet(command: &mut Command) -> &mut Command {
    command.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// The outcome of one `codex` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    /// The last line the program wrote that is not one of its own warnings: what to show the
    /// user when the command failed.
    pub fn reason(&self) -> String {
        let text = if self.stderr.trim().is_empty() { &self.stdout } else { &self.stderr };
        text.lines().rev().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("WARNING:")).unwrap_or("没有输出").to_string()
    }
}

impl Codex {
    pub fn run(&self, args: &[&str]) -> std::io::Result<Run> {
        let mut command = Command::new(&self.path);
        command.args(args);
        if let Some(home) = &self.home {
            command.env("CODEX_HOME", home);
        }
        let output = quiet(&mut command).output()?;
        Ok(Run {
            ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    /// The JSON a command printed with `--json`.
    pub fn run_json(&self, args: &[&str]) -> Result<serde_json::Value, String> {
        let run = self.run(args).map_err(|e| e.to_string())?;
        if !run.ok {
            return Err(run.reason());
        }
        let start = run.stdout.find('{').ok_or_else(|| "输出里没有 JSON".to_string())?;
        serde_json::from_str(&run.stdout[start..]).map_err(|e| format!("无法解析输出：{e}"))
    }

    /// Whether Collaborator's plugin is installed and enabled, as the host sees it.
    pub fn plugin_status(&self) -> Result<PluginStatus, String> {
        let listing = self.run_json(&["plugin", "list", "--json", "--marketplace", crate::plugin::MARKET_NAME])?;
        let id = format!("{}@{}", crate::plugin::PLUGIN_NAME, crate::plugin::MARKET_NAME);
        let installed = listing["installed"].as_array().ok_or_else(|| "插件列表的格式不对".to_string())?;
        let entry = installed.iter().find(|p| p["pluginId"] == id.as_str());
        Ok(match entry {
            Some(p) => PluginStatus {
                installed: p["installed"].as_bool().unwrap_or(true),
                enabled: p["enabled"].as_bool().unwrap_or(false),
                version: p["version"].as_str().map(str::to_string),
            },
            None => PluginStatus::default(),
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginStatus {
    pub installed: bool,
    pub enabled: bool,
    pub version: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_skips_the_programs_own_warnings() {
        let run = Run { ok: false, stdout: String::new(), stderr: "WARNING: proceeding, even though...\nerror: marketplace `x` is not configured\n\n".into() };
        assert_eq!(run.reason(), "error: marketplace `x` is not configured");
        assert_eq!(Run { ok: false, stdout: String::new(), stderr: String::new() }.reason(), "没有输出");
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_prints_a_version_is_accepted_and_others_are_not() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let make = |name: &str, body: &str| {
            let path = tmp.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let good = make("codex", "echo 'WARNING: something'; echo 'codex-cli 0.178.0-alpha.5'");
        let found = find(Some(&good), Some(Path::new("/h"))).unwrap();
        assert_eq!(found.version, "0.178.0-alpha.5");
        assert_eq!(found.home.as_deref(), Some(Path::new("/h")));
        assert_eq!(find(Some(&make("other", "echo hello")), None), None);
        assert_eq!(find(Some(&make("failing", "exit 3")), None), None);
        assert_eq!(find(Some(&tmp.path().join("missing")), None), None);
    }
}
