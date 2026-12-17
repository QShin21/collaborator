//! The ChatGPT desktop app as a Microsoft Store package.
//!
//! The app is installed under a directory named after its version, so the path of the `codex` it
//! carries changes with every update. Programs that run inside the app's package environment also
//! see a private overlay: new files under `%LOCALAPPDATA%` and new registry values go to the
//! package's own storage, where programs outside the package do not see them. Whether what the
//! host starts runs inside differs between versions of the app, so it is asked, not assumed.

use std::path::{Path, PathBuf};

const FAMILY: &str = "OpenAI.Codex_2p2nqsd0c76g0";

/// Whether this process runs inside an app's package environment.
pub fn inside() -> bool {
    #[cfg(windows)]
    {
        crate::win::package::current_full_name().is_some()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// The `codex` programs in the installed versions of the ChatGPT desktop app.
pub fn codex_programs() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        crate::win::package::install_dirs(FAMILY).into_iter().map(|dir| dir.join("app").join("resources").join("codex.exe")).filter(|p| p.is_file()).collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Where a program inside the package really writes when it writes to `path`, given the user's
/// local application data directory. `None` when `path` is somewhere else.
pub fn private_copy(path: &Path, local_app_data: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(local_app_data).ok()?;
    Some(local_app_data.join("Packages").join(FAMILY).join("LocalCache").join("Local").join(rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_application_data_has_a_private_copy() {
        let local = Path::new("/u/Local");
        assert_eq!(
            private_copy(Path::new("/u/Local/Collaborator/pending"), local).unwrap(),
            Path::new("/u/Local/Packages/OpenAI.Codex_2p2nqsd0c76g0/LocalCache/Local/Collaborator/pending")
        );
        assert_eq!(private_copy(Path::new("/elsewhere/pending"), local), None);
    }
}
