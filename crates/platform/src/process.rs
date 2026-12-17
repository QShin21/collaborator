//! Starting and inspecting processes.

use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::{Command, Stdio};

/// Start a program that keeps running after this process exits, with no window and no inherited
/// standard streams.
pub fn spawn_detached(exe: &Path, args: &[String]) -> std::io::Result<u32> {
    #[cfg(windows)]
    {
        crate::win::process::spawn_alone(exe, args)
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        let mut command = Command::new(exe);
        command.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
        command.spawn().map(|child| child.id())
    }
}

/// One argument of a Windows command line, quoted so that the started program reads it back
/// unchanged.
#[cfg(any(windows, test))]
pub(crate) fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        // Backslashes are doubled only in front of a quote.
        let count = if c == '"' { backslashes * 2 + 1 } else { backslashes };
        out.extend(std::iter::repeat_n('\\', count));
        backslashes = 0;
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// Places the host's `codex` may be found when nobody said where it is: one that is running, the
/// installed ChatGPT desktop app, then `PATH`.
pub fn codex_candidates() -> Vec<PathBuf> {
    let mut list = running_exes_named("codex");
    list.extend(crate::package::codex_programs());
    list.extend(find_on_path("codex"));
    let mut unique: Vec<PathBuf> = Vec::new();
    for path in list {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    unique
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
    let pids: Vec<u32> =
        std::fs::read_dir("/proc").map(|dir| dir.flatten().filter_map(|e| e.file_name().to_str().and_then(|n| n.parse().ok())).collect()).unwrap_or_default();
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
    fn arguments_survive_the_windows_command_line() {
        assert_eq!(quote_arg("--data-dir"), "--data-dir");
        assert_eq!(quote_arg(r"C:\Users\a\x"), r"C:\Users\a\x");
        assert_eq!(quote_arg(r"C:\Users\张 三\"), r#""C:\Users\张 三\\""#);
        assert_eq!(quote_arg(r#"a\"b"#), r#""a\\\"b""#);
        assert_eq!(quote_arg(""), r#""""#);
    }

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
    fn a_detached_child_outlives_the_call() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out.txt");
        let script = format!("printf hello > '{}'", out.display());
        let pid = spawn_detached(Path::new("/bin/sh"), &["-c".into(), script]).unwrap();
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
