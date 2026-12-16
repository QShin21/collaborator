use crate::record;
use collab_ipc::{Client, IpcError};
use collab_platform::{Paths, process};
use serde_json::json;
use std::time::Duration;
use tokio::time::{sleep, timeout};

pub enum StartError {
    Missing,
    Failed,
    Connection(IpcError),
}

/// Only an unavailable endpoint justifies launching a worker. A different protocol or an
/// untrusted endpoint must reach the caller instead of starting a competing worker.
pub async fn start(paths: &Paths, client: &Client) -> Result<(), StartError> {
    let launch = record::worker_launch(paths).ok_or(StartError::Missing)?;
    process::spawn_detached(&launch.exe, launch.args, &[]).map_err(|_| StartError::Failed)?;
    timeout(Duration::from_secs(10), async {
        loop {
            sleep(Duration::from_millis(200)).await;
            match client.call("health", json!({}), Duration::from_secs(5)).await {
                Ok(_) => return Ok(()),
                Err(IpcError::Unavailable) => continue,
                Err(e) => return Err(StartError::Connection(e)),
            }
        }
    })
    .await
    .unwrap_or(Err(StartError::Failed))
}

/// On Unix the endpoint is a filesystem entry. A sandbox can deny connect even for a
/// nonexistent socket. Never treat an inaccessible or untrusted existing endpoint as absent.
pub fn endpoint_missing(client: &Client) -> bool {
    cfg!(unix) && matches!(std::path::Path::new(client.endpoint()).try_exists(), Ok(false))
}
