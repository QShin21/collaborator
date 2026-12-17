use super::form::{Backend, Secret, Test};
use crate::startup::{self, StartError};
use collab_ipc::{Client, IpcError};
use collab_platform::{
    Paths,
    creds::{self, CredentialStore, key_name},
};
use collab_providers::{Connection, Provider};
use collab_worker::connection_reason;
use serde_json::{Value, json};
use std::time::Duration;

pub struct Live {
    paths: Paths,
    client: Client,
    store: Box<dyn CredentialStore>,
}

impl Live {
    pub fn new(paths: Paths) -> Option<Self> {
        // A development environment override must never silently change the window's
        // promise to store user input only in Credential Manager.
        if std::env::var(creds::STORE_ENV).is_ok_and(|v| v == "file") {
            return None;
        }
        let client = Client::new(collab_platform::endpoint::ipc_endpoint(&paths), "settings");
        let store = creds::default_store(&paths);
        Some(Self { paths, client, store })
    }
}

impl Backend for Live {
    async fn read(&self) -> Result<Value, IpcError> {
        let read = || self.client.call("home.settings_read", json!({"args":{}}), Duration::from_secs(5));
        tokio::time::timeout(Duration::from_secs(10), async {
            match read().await {
                Err(IpcError::Unavailable) => {
                    startup::start(&self.paths, &self.client).await.map_err(|error| match error {
                        StartError::Connection(e) => e,
                        StartError::Failed | StartError::Missing => IpcError::Unavailable,
                    })?;
                    read().await
                }
                result => result,
            }
        })
        .await
        .unwrap_or(Err(IpcError::Timeout))
    }

    async fn test(&self, request: Test) -> Result<usize, String> {
        let Test { seat, kind, base_url, proxy, key } = request;
        let mut key = match key {
            Some(key) => key,
            None => Secret(self.store.get(&key_name(seat)).map_err(|e| e.to_string())?.ok_or_else(|| connection_reason("no_key", ""))?),
        };
        let reason = |error: collab_providers::ProviderError| connection_reason(error.code(), &error.to_string());
        let provider = Provider::new(Connection { kind, base_url, proxy, api_key: std::mem::take(&mut key.0) }).map_err(reason)?;
        provider.list_models(Duration::from_secs(30)).await.map(|models| models.len()).map_err(reason)
    }

    fn get_key(&self, seat: u8) -> Result<Option<Secret>, String> {
        self.store.get(&key_name(seat)).map(|key| key.map(Secret)).map_err(|e| e.to_string())
    }

    fn set_key(&self, seat: u8, key: &str) -> Result<(), String> {
        self.store.set(&key_name(seat), key).map_err(|e| e.to_string())
    }

    async fn connections(&self, params: Value) -> Result<(), String> {
        match self.client.call("settings.connections", params, Duration::from_secs(10)).await {
            Ok(value) if value["settings"]["supervisors"].is_array() => Ok(()),
            Ok(_) => Err("后台进程的应答格式不对".into()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn delete_key(&self, seat: u8) -> Result<(), String> {
        self.store.delete(&key_name(seat)).map_err(|e| e.to_string())
    }
}
