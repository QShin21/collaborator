//! What `install` did, written into the data directory so the other entry points can find the
//! installed programs.

use collab_mcp::WorkerLaunch;
use collab_platform::Paths;
use collab_platform::paths::{exe_name, program_dir};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRecord {
    pub version: String,
    pub program_dir: PathBuf,
    #[serde(default)]
    pub codex_path: Option<PathBuf>,
    #[serde(default)]
    pub codex_home: Option<PathBuf>,
    /// `mcp_tool` or `command`.
    #[serde(default)]
    pub hooks: String,
    #[serde(default)]
    pub installed_ms: i64,
}

fn record_path(paths: &Paths) -> PathBuf {
    paths.data_dir().join("install.json")
}

pub fn read(paths: &Paths) -> Option<InstallRecord> {
    serde_json::from_slice(&std::fs::read(record_path(paths)).ok()?).ok()
}

pub fn write(paths: &Paths, record: &InstallRecord) -> std::io::Result<()> {
    std::fs::create_dir_all(paths.data_dir())?;
    std::fs::write(record_path(paths), serde_json::to_vec_pretty(record)?)
}

pub fn remove(paths: &Paths) {
    let _ = std::fs::remove_file(record_path(paths));
}

/// How to start the worker: the program `install` recorded, else the one next to this program,
/// else the one in the default program directory.
pub fn worker_launch(paths: &Paths) -> Option<WorkerLaunch> {
    let name = exe_name("collaboratorw");
    let beside_me = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join(&name)));
    let candidates = [read(paths).map(|r| r.program_dir.join(&name)), beside_me, Some(program_dir().join(&name))];
    let exe = candidates.into_iter().flatten().find(|p| p.is_file())?;
    let mut args = vec!["worker".to_string()];
    if paths.is_overridden() {
        args.push("--data-dir".into());
        args.push(paths.data_dir().to_string_lossy().into_owned());
    }
    Some(WorkerLaunch { exe, args })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recorded_program_directory_decides_which_worker_is_started() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path().join("data"));
        assert_eq!(read(&paths), None);
        let programs = tmp.path().join("programs");
        std::fs::create_dir_all(&programs).unwrap();
        std::fs::write(programs.join(exe_name("collaboratorw")), b"x").unwrap();
        let record = InstallRecord { version: "0.1.0".into(), program_dir: programs.clone(), hooks: "mcp_tool".into(), ..Default::default() };
        write(&paths, &record).unwrap();
        assert_eq!(read(&paths).unwrap(), record);
        let launch = worker_launch(&paths).unwrap();
        assert_eq!(launch.exe, programs.join(exe_name("collaboratorw")));
        assert_eq!(launch.args, ["worker", "--data-dir", &paths.data_dir().to_string_lossy()]);
        remove(&paths);
        assert_eq!(read(&paths), None);
    }
}
