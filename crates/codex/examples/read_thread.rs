//! Manual inspection of a single thread or a working directory's registered hooks.

use collab_codex::{HistoryError, HistoryReader, ReaderConfig, list_hooks, read_rollout};
use serde::Serialize;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}: {}", e.code(), e.to_string().replace(['\n', '\r'], " "));
            ExitCode::FAILURE
        }
    }
}

async fn run(args: &[OsString]) -> Result<(), HistoryError> {
    let [flag, path, rest @ ..] = args else { return Err(usage()) };
    if flag == "--rollout" && rest.is_empty() {
        return print_json(&read_rollout(Path::new(path))?);
    }
    if flag != "--codex" {
        return Err(usage());
    }
    let (home, rest) = match rest {
        [flag, home, rest @ ..] if flag == "--codex-home" => (Some(home.into()), rest),
        _ => (None, rest),
    };
    let config = ReaderConfig::new(path, home);
    let (id, meta) = match rest {
        [flag, cwd] if flag == "--hooks" => {
            let hooks = list_hooks(&config.codex_path, config.codex_home.as_deref(), Path::new(cwd), config.request_timeout).await?;
            return print_json(&hooks);
        }
        [flag, id] if flag == "--meta" => (id, true),
        [id] if !id.to_string_lossy().starts_with("--") => (id, false),
        _ => return Err(usage()),
    };
    let id = id.to_str().ok_or_else(usage)?;
    let reader = HistoryReader::new(config);
    let result = if meta { reader.read_meta(id).await } else { reader.read_thread(id).await };
    reader.shutdown().await;
    print_json(&result?)
}

fn usage() -> HistoryError {
    HistoryError::Protocol("usage: read_thread --codex PATH [--codex-home DIR] ([--meta] ID | --hooks DIR) | --rollout FILE".into())
}

fn print_json(result: &impl Serialize) -> Result<(), HistoryError> {
    let json = serde_json::to_string_pretty(result).map_err(|e| HistoryError::Protocol(e.to_string()))?;
    writeln!(io::stdout().lock(), "{json}").map_err(|e| HistoryError::Io(e.to_string()))
}
