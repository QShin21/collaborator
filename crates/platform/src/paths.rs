//! Where Collaborator keeps its files.

use std::path::{Path, PathBuf};

/// Overrides the data directory. Used by tests and by development runs.
pub const DATA_DIR_ENV: &str = "COLLABORATOR_DATA_DIR";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    data_dir: PathBuf,
    /// The data directory was set through [`DATA_DIR_ENV`] rather than taken from the default.
    overridden: bool,
}

impl Paths {
    /// The data directory from the environment override, or the per-user default:
    /// `%LOCALAPPDATA%\Collaborator` on Windows, `~/.local/share/collaborator` elsewhere.
    pub fn resolve() -> Paths {
        match std::env::var_os(DATA_DIR_ENV).filter(|v| !v.is_empty()) {
            Some(dir) => Paths { data_dir: PathBuf::from(dir), overridden: true },
            None => Paths { data_dir: default_data_dir(), overridden: false },
        }
    }

    pub fn at(data_dir: impl Into<PathBuf>) -> Paths {
        Paths { data_dir: data_dir.into(), overridden: true }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn is_overridden(&self) -> bool {
        self.overridden
    }

    pub fn db(&self) -> PathBuf {
        self.data_dir.join("collaborator.db")
    }

    pub fn log_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    /// Hook events written by the MCP server while the worker was not reachable.
    pub fn pending_dir(&self) -> PathBuf {
        self.data_dir.join("pending")
    }

    /// Every place queued events may be: the queue itself, and what a program inside the ChatGPT
    /// app's package environment sees as the queue.
    pub fn pending_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.pending_dir()];
        if cfg!(windows)
            && let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
        {
            dirs.extend(crate::package::private_copy(&dirs[0], &local));
        }
        dirs
    }

    /// The local plugin marketplace `install` generates for the host.
    pub fn market_dir(&self) -> PathBuf {
        self.data_dir.join("marketplace")
    }

    /// Create the data directory and its subdirectories.
    pub fn ensure(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.data_dir)?;
        std::fs::create_dir_all(self.log_dir())?;
        std::fs::create_dir_all(self.pending_dir())?;
        restrict_to_owner(&self.data_dir);
        Ok(())
    }
}

fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(local).join("Collaborator");
        }
        home_dir().join("AppData").join("Local").join("Collaborator")
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("collaborator");
        }
        home_dir().join(".local").join("share").join("collaborator")
    }
}

/// Where the two executables are installed: `%LOCALAPPDATA%\Programs\Collaborator`.
pub fn program_dir() -> PathBuf {
    #[cfg(windows)]
    {
        match std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            Some(local) => PathBuf::from(local).join("Programs").join("Collaborator"),
            None => home_dir().join("AppData").join("Local").join("Programs").join("Collaborator"),
        }
    }
    #[cfg(not(windows))]
    {
        home_dir().join(".local").join("lib").join("collaborator")
    }
}

pub fn home_dir() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// File name of an executable on this platform (`collaborator` -> `collaborator.exe` on Windows).
pub fn exe_name(stem: &str) -> String {
    if cfg!(windows) { format!("{stem}.exe") } else { stem.to_string() }
}

/// On Unix, make a directory readable by its owner only. On Windows the per-user profile
/// directory already has that protection and nothing is changed.
fn restrict_to_owner(_dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(_dir, std::fs::Permissions::from_mode(0o700));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_hangs_off_the_data_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::at(tmp.path());
        paths.ensure().unwrap();
        assert!(paths.is_overridden());
        assert_eq!(paths.db(), tmp.path().join("collaborator.db"));
        assert!(paths.log_dir().is_dir() && paths.pending_dir().is_dir());
        assert!(paths.market_dir().starts_with(tmp.path()));
    }

    #[test]
    fn executable_names_follow_the_platform() {
        let name = exe_name("collaborator");
        assert_eq!(name.ends_with(".exe"), cfg!(windows));
    }
}
