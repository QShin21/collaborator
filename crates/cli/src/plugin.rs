//! The plugin `install` generates for the host.
//!
//! The host installs plugins from a marketplace: a directory with a catalog and one directory
//! per plugin. Collaborator's marketplace lives in its own data directory and holds a single
//! plugin, which carries a copy of the console program. The host copies the plugin into its own
//! cache and runs it from there.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const MARKET_NAME: &str = "collaborator-local";
pub const PLUGIN_NAME: &str = collab_core::PLUGIN_ID;
/// The events Collaborator listens to. `doctor` counts trusted hooks against this.
pub const HOOK_EVENTS: &[&str] = &["SessionStart", "UserPromptSubmit", "Stop", "Interrupt", "PostCompact"];

/// With the automatic gate on, the end of a turn waits for the turn's check. The wait is
/// bounded by the worker; the hook and tool timeouts only need to be longer than that.
pub const STOP_HOOK_TIMEOUT_SECS: u32 = 75;
const TOOL_TIMEOUT_SECS: u32 = 120;

/// How hook events reach Collaborator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookKind {
    /// Through the plugin's MCP server. The host stamps these calls with the thread id.
    McpTool,
    /// Through a command the host runs per event: the fallback when MCP hooks are unreliable.
    Command { program: PathBuf },
}

#[derive(Debug, Clone)]
pub struct PluginSpec {
    /// File name of the console program inside the plugin's `bin` directory.
    pub exe_name: String,
    /// Set for development installs that keep their data somewhere else.
    pub data_dir: Option<PathBuf>,
    pub hooks: HookKind,
}

pub fn marketplace_json() -> Value {
    json!({
        "name": MARKET_NAME,
        "interface": { "displayName": "Collaborator" },
        "plugins": [{
            "name": PLUGIN_NAME,
            "source": { "source": "local", "path": format!("./plugins/{PLUGIN_NAME}") },
            "policy": { "installation": "AVAILABLE", "authentication": "ON_INSTALL" },
            "category": "Productivity"
        }]
    })
}

pub fn plugin_json() -> Value {
    json!({
        "name": PLUGIN_NAME,
        "version": collab_core::APP_VERSION,
        "description": "请外部模型持续检查你和 GPT 的对话：目标是什么、做到哪了、方向对不对、下一步做什么。",
        "author": { "name": "QShin21", "url": "https://github.com/QShin21/collaborator" },
        "homepage": "https://github.com/QShin21/collaborator",
        "repository": "https://github.com/QShin21/collaborator",
        "hooks": "./hooks/hooks.json",
        "mcpServers": "./.mcp.json",
        // The plugin runs a local program, so it only works where conversations run locally.
        "requires_local_executor": true,
        "interface": {
            "displayName": "Collaborator",
            "shortDescription": "多模型监督：长对话不跑偏",
            "longDescription": "Collaborator 在后台请一家或两家外部模型（密钥由你提供）检查本机对话的每一轮，在面板里告诉你当前目标、完成情况、方向判断和建议的下一步，并可以把评审意见带回给 GPT。",
            "developerName": "QShin21",
            "category": "Productivity",
            "capabilities": ["Interactive"],
            "websiteURL": "https://github.com/QShin21/collaborator"
        }
    })
}

pub fn mcp_json(spec: &PluginSpec) -> Value {
    let mut args = vec!["mcp".to_string()];
    if let Some(dir) = &spec.data_dir {
        args.push("--data-dir".into());
        args.push(dir.to_string_lossy().into_owned());
    }
    json!({
        "mcpServers": {
            collab_mcp::SERVER_NAME: {
                "command": format!("./bin/{}", spec.exe_name),
                "args": args,
                "cwd": ".",
                // The server needs to find the user's profile and the host's home directory;
                // nothing else from the host's environment is asked for.
                "env_vars": ["CODEX_HOME", "LOCALAPPDATA", "APPDATA", "USERPROFILE", "SystemRoot", "TEMP", "TMP", "HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR"],
                "startup_timeout_sec": 15,
                "tool_timeout_sec": TOOL_TIMEOUT_SECS
            }
        }
    })
}

pub fn hooks_json(spec: &PluginSpec) -> Value {
    // (event, the fields asked from the host, timeout in seconds)
    let events: [(&str, &[&str], u32); 5] = [
        ("SessionStart", &["source", "cwd", "model", "transcript_path"], 5),
        ("UserPromptSubmit", &["turn_id", "prompt"], 5),
        ("Stop", &["turn_id", "last_assistant_message", "stop_hook_active"], STOP_HOOK_TIMEOUT_SECS),
        // The host allows an Interrupt hook three seconds at most.
        ("Interrupt", &["turn_id"], 3),
        ("PostCompact", &["turn_id", "trigger"], 5),
    ];
    let mut hooks = serde_json::Map::new();
    for (event, fields, timeout) in events {
        let hook = match &spec.hooks {
            HookKind::McpTool => {
                let mut input = serde_json::Map::new();
                input.insert("event".into(), json!("${hook_event_name}"));
                // Only fields the host always has for the event may be asked for: a template it
                // cannot fill makes the whole hook fail. (That rules out `agent_id`, which exists
                // only for sub-agents; those are recognised by their session id instead.)
                input.insert("session_id".into(), json!("${session_id}"));
                for field in fields {
                    input.insert((*field).into(), json!(format!("${{{field}}}")));
                }
                json!({ "type": "mcp_tool", "server": collab_mcp::SERVER_NAME, "tool": "observe", "timeout": timeout, "input": input })
            }
            HookKind::Command { program } => {
                let command = hook_command(program, spec.data_dir.as_deref(), cfg!(windows));
                json!({ "type": "command", "command": command, "timeout": timeout })
            }
        };
        hooks.insert(event.into(), json!([{ "hooks": [hook] }]));
    }
    json!({ "hooks": hooks })
}

/// The command line of a command hook. On Windows the host hands it to PowerShell, where a quoted
/// path is only a string until `&` calls it, and only single quotes keep `$` as it is.
fn hook_command(program: &Path, data_dir: Option<&Path>, powershell: bool) -> String {
    let quote = |path: &Path| match powershell {
        true => format!("'{}'", path.display().to_string().replace('\'', "''")),
        false => format!("\"{}\"", path.display()),
    };
    let mut command = format!("{}{} hook", if powershell { "& " } else { "" }, quote(program));
    if let Some(dir) = data_dir {
        command.push_str(&format!(" --data-dir {}", quote(dir)));
    }
    command
}

/// Write the marketplace under `market_dir`, replacing a previous one, and copy `cli_exe` into
/// the plugin. Returns the plugin's directory.
pub fn write(market_dir: &Path, cli_exe: &Path, spec: &PluginSpec) -> std::io::Result<PathBuf> {
    if market_dir.exists() {
        std::fs::remove_dir_all(market_dir)?;
    }
    let plugin_dir = market_dir.join("plugins").join(PLUGIN_NAME);
    let write_json = |path: PathBuf, value: Value| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut text = serde_json::to_string_pretty(&value)?;
        text.push('\n');
        std::fs::write(path, text)
    };
    write_json(market_dir.join(".agents").join("plugins").join("marketplace.json"), marketplace_json())?;
    write_json(plugin_dir.join(".codex-plugin").join("plugin.json"), plugin_json())?;
    write_json(plugin_dir.join(".mcp.json"), mcp_json(spec))?;
    write_json(plugin_dir.join("hooks").join("hooks.json"), hooks_json(spec))?;
    let bin = plugin_dir.join("bin");
    std::fs::create_dir_all(&bin)?;
    std::fs::copy(cli_exe, bin.join(&spec.exe_name))?;
    Ok(plugin_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(hooks: HookKind) -> PluginSpec {
        PluginSpec { exe_name: "collaborator.exe".into(), data_dir: None, hooks }
    }

    #[test]
    fn a_command_hook_is_called_the_way_the_hosts_shell_needs() {
        let (program, data) = (Path::new("/p q/it's $x/c"), Path::new("/d"));
        assert_eq!(hook_command(program, Some(data), true), "& '/p q/it''s $x/c' hook --data-dir '/d'");
        assert_eq!(hook_command(program, None, false), "\"/p q/it's $x/c\" hook");
    }

    #[test]
    fn every_listened_event_calls_observe_with_the_fields_it_needs() {
        let hooks = hooks_json(&spec(HookKind::McpTool));
        let map = hooks["hooks"].as_object().unwrap();
        assert_eq!(map.keys().map(String::as_str).collect::<Vec<_>>().len(), HOOK_EVENTS.len());
        for event in HOOK_EVENTS {
            let hook = &map[*event][0]["hooks"][0];
            assert_eq!(hook["type"], "mcp_tool");
            assert_eq!(hook["server"], collab_mcp::SERVER_NAME);
            assert_eq!(hook["tool"], "observe");
            assert_eq!(hook["input"]["event"], "${hook_event_name}");
            assert_eq!(hook["input"]["session_id"], "${session_id}");
            assert!(hook["input"].get("agent_id").is_none(), "the host fails a hook whose template it cannot fill");
        }
        assert_eq!(map["UserPromptSubmit"][0]["hooks"][0]["input"]["prompt"], "${prompt}");
        assert_eq!(map["Stop"][0]["hooks"][0]["input"]["stop_hook_active"], "${stop_hook_active}");
        assert_eq!(map["Stop"][0]["hooks"][0]["timeout"], STOP_HOOK_TIMEOUT_SECS);
        assert_eq!(map["Interrupt"][0]["hooks"][0]["timeout"], 3);
    }

    #[test]
    fn the_fallback_runs_the_installed_program_per_event() {
        let program = PathBuf::from(r"C:\Users\me\AppData\Local\Programs\Collaborator\collaborator.exe");
        let hooks = hooks_json(&PluginSpec {
            exe_name: "collaborator.exe".into(),
            data_dir: Some("D:/dev data".into()),
            hooks: HookKind::Command { program: program.clone() },
        });
        let stop = &hooks["hooks"]["Stop"][0]["hooks"][0];
        assert_eq!(stop["type"], "command");
        assert_eq!(stop["command"], hook_command(&program, Some(Path::new("D:/dev data")), cfg!(windows)));
    }

    #[test]
    fn the_written_plugin_is_complete_and_replaces_an_older_one() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("src-exe");
        std::fs::write(&exe, b"program bytes").unwrap();
        let market = tmp.path().join("data").join("marketplace");
        std::fs::create_dir_all(market.join("plugins").join("stale")).unwrap();
        let dev = PluginSpec { exe_name: "collaborator".into(), data_dir: Some(tmp.path().join("data")), hooks: HookKind::McpTool };
        let plugin = write(&market, &exe, &dev).unwrap();
        assert!(!market.join("plugins").join("stale").exists());
        let read = |p: PathBuf| serde_json::from_str::<Value>(&std::fs::read_to_string(p).unwrap()).unwrap();
        let catalog = read(market.join(".agents/plugins/marketplace.json"));
        assert_eq!(catalog["name"], MARKET_NAME);
        assert_eq!(catalog["plugins"][0]["source"]["path"], "./plugins/collaborator");
        let manifest = read(plugin.join(".codex-plugin/plugin.json"));
        assert_eq!(manifest["version"], collab_core::APP_VERSION);
        assert_eq!(manifest["requires_local_executor"], true);
        let mcp = read(plugin.join(".mcp.json"));
        let server = &mcp["mcpServers"]["collaborator"];
        assert_eq!(server["command"], "./bin/collaborator");
        assert_eq!(server["args"][0], "mcp");
        assert_eq!(server["args"][1], "--data-dir");
        assert_eq!(std::fs::read(plugin.join("bin/collaborator")).unwrap(), b"program bytes");
        assert!(plugin.join("hooks/hooks.json").is_file());
    }
}
