use crate::{Connection, Connector, HistoryError};
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

pub(crate) struct AppServer {
    pub path: PathBuf,
    pub home: Option<PathBuf>,
    pub plugins: bool,
}

impl AppServer {
    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.path);
        cmd.arg("app-server");
        // Loading plugins can trigger network access and start unrelated servers.
        if !self.plugins {
            cmd.args(["--disable", "plugins"]);
        }
        if let Some(home) = &self.home {
            cmd.env("CODEX_HOME", home);
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW for the console-less worker.
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        cmd
    }
}

impl Connector for AppServer {
    fn connect(&self) -> Pin<Box<dyn Future<Output = Result<Connection, HistoryError>> + Send + '_>> {
        Box::pin(async {
            let mut child = self.command().spawn().map_err(|e| HistoryError::Spawn(e.to_string()))?;
            let reader = child.stdout.take().ok_or(HistoryError::Disconnected)?;
            let writer = child.stdin.take().ok_or(HistoryError::Disconnected)?;
            Ok(Connection { reader: Box::new(reader), writer: Box::new(writer), guard: Some(Box::new(child)) })
        })
    }
}

/// How long an app-server gets to exit by itself once its stdin is closed.
const EXIT_GRACE: Duration = Duration::from_secs(1);

pub(crate) async fn close(guard: Option<Box<dyn std::any::Any + Send>>) {
    // By now the pipes are closed, which is how the app-server is told to exit; given a moment it
    // also stops whatever it started itself. Killing is for one that does not react, and it
    // would leave those children behind. kill_on_drop stays as the fallback for cancellation.
    if let Some(mut child) = guard.and_then(|guard| guard.downcast::<tokio::process::Child>().ok())
        && tokio::time::timeout(EXIT_GRACE, child.wait()).await.is_err()
    {
        let _ = child.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn only_hook_discovery_loads_plugins() {
        let mut server = AppServer { path: "test-codex".into(), home: Some("test-home".into()), plugins: false };
        let history = server.command();
        assert_eq!(history.as_std().get_program(), "test-codex");
        assert_eq!(history.as_std().get_args().collect::<Vec<_>>(), ["app-server", "--disable", "plugins"]);
        assert_eq!(history.as_std().get_envs().collect::<Vec<_>>(), [(OsStr::new("CODEX_HOME"), Some(OsStr::new("test-home")))]);
        server.plugins = true;
        server.home = None;
        let hooks = server.command();
        assert_eq!(hooks.as_std().get_args().collect::<Vec<_>>(), ["app-server"]);
        assert_eq!(hooks.as_std().get_envs().count(), 0);
    }
}
