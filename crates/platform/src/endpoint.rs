//! The address of the worker's local endpoint.

use crate::Paths;

/// Windows: a named pipe whose name carries the user's SID, so two Windows users on one machine
/// never share a worker. Elsewhere: a Unix socket.
///
/// A redirected data directory (tests, development) gets its own endpoint, so a test worker and
/// the real one can run side by side.
pub fn ipc_endpoint(paths: &Paths) -> String {
    let tag = paths.is_overridden().then(|| collab_core::util::fingerprint(&paths.data_dir().to_string_lossy()));
    #[cfg(windows)]
    {
        let sid = crate::win::current_user_sid_string().unwrap_or_else(|_| "unknown".to_string());
        match tag {
            Some(tag) => format!(r"\\.\pipe\collaborator-{sid}-{tag}"),
            None => format!(r"\\.\pipe\collaborator-{sid}"),
        }
    }
    #[cfg(not(windows))]
    {
        let in_data_dir = paths.data_dir().join("worker.sock");
        // Unix socket paths are limited to about 108 bytes; fall back to the runtime directory.
        if in_data_dir.as_os_str().len() <= 96 {
            return in_data_dir.to_string_lossy().into_owned();
        }
        let tag = tag.unwrap_or_else(|| collab_core::util::fingerprint(&paths.data_dir().to_string_lossy()));
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        runtime.join(format!("collaborator-{tag}.sock")).to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn different_data_directories_get_different_endpoints() {
        let a = ipc_endpoint(&Paths::at("/tmp/collab-a"));
        let b = ipc_endpoint(&Paths::at("/tmp/collab-b"));
        assert_ne!(a, b);
        assert_eq!(a, ipc_endpoint(&Paths::at("/tmp/collab-a")));
    }

    #[cfg(unix)]
    #[test]
    fn long_data_directories_fall_back_to_a_short_socket_path() {
        let long = format!("/tmp/{}", "很长的目录名".repeat(12));
        let endpoint = ipc_endpoint(&Paths::at(&long));
        assert!(endpoint.len() <= 100, "{endpoint}");
        assert!(endpoint.ends_with(".sock"));
    }
}
