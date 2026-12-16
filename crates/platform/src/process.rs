//! Starting and inspecting processes.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Start a program that keeps running after this process exits, with no window and no inherited
/// standard streams.
pub fn spawn_detached<I, S>(exe: &Path, args: I, envs: &[(String, String)]) -> std::io::Result<u32>
where
    I: IntoIterator<Item = S> + Clone,
    S: AsRef<OsStr>,
{
    let build = |extra_flags: u32| {
        let mut cmd = Command::new(exe);
        cmd.args(args.clone()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | extra_flags);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let _ = extra_flags;
            cmd.process_group(0);
        }
        cmd
    };
    // The host may run its helpers inside a job object that ends them together with the host.
    // Ask to leave that job; when the job does not allow it, start inside it rather than fail.
    #[cfg(windows)]
    {
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        if let Ok(child) = build(CREATE_BREAKAWAY_FROM_JOB).spawn() {
            return Ok(child.id());
        }
    }
    build(0).spawn().map(|child| child.id())
}

/// The executable of the nearest ancestor process whose file name (without extension) is `stem`,
/// compared case-insensitively. Looks at most `max_depth` levels up.
///
/// The MCP server uses this to find the `codex` binary that started it.
pub fn ancestor_exe_named(stem: &str, max_depth: usize) -> Option<PathBuf> {
    let mut pid = std::process::id();
    for _ in 0..max_depth {
        let (parent, _) = parent_of(pid)?;
        if parent == 0 || parent == pid {
            return None;
        }
        if let Some(exe) = exe_of(parent)
            && exe.file_stem().is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(stem))
        {
            return Some(exe);
        }
        pid = parent;
    }
    None
}

/// Parent process id and this process's own name.
fn parent_of(pid: u32) -> Option<(u32, String)> {
    #[cfg(windows)]
    {
        crate::win::process::parent_of(pid)
    }
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // "pid (comm) state ppid ..." where comm may itself contain spaces and parentheses.
        let open = stat.find('(')?;
        let close = stat.rfind(')')?;
        let name = stat.get(open + 1..close)?.to_string();
        let ppid = stat.get(close + 1..)?.split_whitespace().nth(1)?.parse().ok()?;
        Some((ppid, name))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = pid;
        None
    }
}

/// Full path of a running process's executable.
pub fn exe_of(pid: u32) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        crate::win::process::exe_of(pid)
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = pid;
        None
    }
}

/// Executables of the running processes whose file name (without extension) is `stem`,
/// compared case-insensitively, without duplicates. Processes of other users that cannot be
/// inspected are left out.
pub fn running_exes_named(stem: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    let pids = crate::win::process::pids_named(&crate::paths::exe_name(stem));
    #[cfg(target_os = "linux")]
    let pids: Vec<u32> = std::fs::read_dir("/proc")
        .map(|dir| dir.flatten().filter_map(|e| e.file_name().to_str().and_then(|n| n.parse().ok())).collect())
        .unwrap_or_default();
    #[cfg(not(any(windows, target_os = "linux")))]
    let pids: Vec<u32> = Vec::new();
    for pid in pids {
        if let Some(exe) = exe_of(pid)
            && exe.file_stem().is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(stem))
            && !found.contains(&exe)
        {
            found.push(exe);
        }
    }
    found
}

/// Whether a process with this id exists.
pub fn is_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        crate::win::process::is_alive(pid)
    }
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = pid;
        false
    }
}

/// Delete a directory tree. A program cannot delete its own file while it runs on Windows, so
/// when `dir` holds the running program the deletion is handed to a short-lived helper that
/// waits for this process to exit.
pub fn remove_dir_now_or_after_exit(dir: &Path) -> std::io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        let inside = std::env::current_exe().ok().is_some_and(|exe| exe.starts_with(dir));
        if inside {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let system_root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
            let cmd = system_root.join("System32").join("cmd.exe");
            // `ping` is the customary delay that works without a console.
            let script = format!("/d /s /c \"ping -n 4 127.0.0.1 >nul & rmdir /s /q \"{}\"\"", dir.display());
            Command::new(cmd)
                .raw_arg(script)
                .current_dir(&system_root)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?;
            return Ok(());
        }
    }
    std::fs::remove_dir_all(dir)
}

/// Find a program on `PATH`, trying the platform's executable extension.
pub fn find_on_path(stem: &str) -> Option<PathBuf> {
    let name = crate::paths::exe_name(stem);
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(&name)).find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn this_process_has_a_parent_and_an_executable() {
        let me = std::process::id();
        let (parent, name) = parent_of(me).unwrap();
        assert!(parent > 0);
        assert!(!name.is_empty());
        assert!(exe_of(me).unwrap().is_file());
        assert!(is_alive(me));
        assert!(!is_alive(u32::MAX - 7));
        assert_eq!(ancestor_exe_named("no-such-program-name", 8), None);
        let my_exe = exe_of(me).unwrap();
        let stem = my_exe.file_stem().unwrap().to_string_lossy().into_owned();
        assert!(running_exes_named(&stem).contains(&my_exe));
        assert!(running_exes_named("no-such-program-name").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn detached_child_outlives_the_call_and_gets_the_environment() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out.txt");
        let script = format!("printf %s \"$COLLAB_TEST_VALUE\" > '{}'", out.display());
        let pid = spawn_detached(Path::new("/bin/sh"), ["-c", script.as_str()], &[("COLLAB_TEST_VALUE".into(), "hello".into())]).unwrap();
        assert!(pid > 0);
        for _ in 0..100 {
            if std::fs::read_to_string(&out).is_ok_and(|s| s == "hello") {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the detached child did not write its output");
    }

    #[test]
    fn find_on_path_finds_a_shell_or_nothing() {
        assert_eq!(find_on_path("definitely-not-a-real-program-xyz"), None);
        #[cfg(unix)]
        assert!(find_on_path("sh").is_some());
    }
}
