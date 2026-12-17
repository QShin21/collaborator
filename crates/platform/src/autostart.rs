//! Starting the worker when the user signs in.
//!
//! Windows: a value under the current user's `Run` registry key. Nothing is written machine-wide
//! and no administrator rights are needed. Other platforms: not supported (development only).

use crate::Result;
use std::path::Path;

/// The command line stored in the registry: `"<collaboratorw.exe>" worker`.
pub fn command_line(worker_exe: &Path) -> String {
    format!("\"{}\" worker", worker_exe.display())
}

/// Make the registration match the user's choice. A worker that uses another data directory
/// (development and tests) leaves the registration of the real one alone.
pub fn apply(paths: &crate::Paths, on: bool, worker_exe: &Path) -> Result<()> {
    if paths.is_overridden() {
        return Ok(());
    }
    if on { enable(worker_exe) } else { disable() }
}

/// Register `worker_exe` to start at sign-in, replacing an earlier registration.
pub fn enable(worker_exe: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        crate::win::registry::set_run_value("Collaborator", &command_line(worker_exe))
    }
    #[cfg(not(windows))]
    {
        let _ = worker_exe;
        Ok(())
    }
}

/// Remove the registration. Not being registered is not an error.
pub fn disable() -> Result<()> {
    #[cfg(windows)]
    {
        crate::win::registry::delete_run_value("Collaborator")
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// The registered command line, if any.
pub fn current() -> Result<Option<String>> {
    #[cfg(windows)]
    {
        crate::win::registry::get_run_value("Collaborator")
    }
    #[cfg(not(windows))]
    {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_quotes_the_path() {
        let line = command_line(Path::new("C:\\Users\\张 三\\AppData\\Local\\Programs\\Collaborator\\collaboratorw.exe"));
        assert_eq!(line, "\"C:\\Users\\张 三\\AppData\\Local\\Programs\\Collaborator\\collaboratorw.exe\" worker");
    }
}
