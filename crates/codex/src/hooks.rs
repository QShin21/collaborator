use crate::process::AppServer;
use crate::protocol::Client;
use crate::{HistoryError, convert};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookInfo {
    pub event: String,
    pub handler: String,
    pub trust: HookTrust,
    pub enabled: bool,
    pub plugin_id: Option<String>,
    pub source: String,
    pub source_path: Option<String>,
    pub key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookTrust {
    Trusted,
    Untrusted,
    Modified,
    Managed,
    Unknown,
}

pub async fn list_hooks(codex_path: &Path, codex_home: Option<&Path>, cwd: &Path, timeout: Duration) -> Result<Vec<HookInfo>, HistoryError> {
    let server = AppServer { path: codex_path.to_owned(), home: codex_home.map(Path::to_owned), plugins: true };
    let client = Client::new(Arc::new(server), timeout, timeout);
    let result = client.session().call("hooks/list", json!({ "cwds": [cwd.to_string_lossy()] })).await;
    client.shutdown().await;
    hooks(&result?)
}

fn hooks(result: &Value) -> Result<Vec<HookInfo>, HistoryError> {
    let hooks = result["data"][0]["hooks"].as_array().ok_or_else(|| HistoryError::Protocol("expected an array of hooks".into()))?;
    Ok(hooks.iter().map(hook).collect())
}

fn hook(raw: &Value) -> HookInfo {
    let mut event = convert::string(&raw["eventName"]);
    if let Some(first) = event.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    HookInfo {
        event,
        handler: convert::string(&raw["handlerType"]),
        trust: match raw["trustStatus"].as_str() {
            Some("trusted") => HookTrust::Trusted,
            Some("untrusted") => HookTrust::Untrusted,
            Some("managed") => HookTrust::Managed,
            Some("modified") => HookTrust::Modified,
            _ => HookTrust::Unknown,
        },
        enabled: raw["enabled"].as_bool().unwrap_or(true),
        plugin_id: convert::optional(&raw["pluginId"]),
        source: convert::string(&raw["source"]),
        source_path: convert::optional(&raw["sourcePath"]),
        key: convert::string(&raw["key"]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_hooks_match_the_host_registration() {
        let fixture: Value = serde_json::from_str(include_str!("../tests/fixtures/hooks-list.json")).unwrap();
        let hooks = hooks(&fixture["result"]).unwrap();
        let events: Vec<_> = hooks.iter().map(|h| h.event.as_str()).collect();
        assert_eq!(events, ["PostCompact", "SessionStart", "UserPromptSubmit", "Stop", "Interrupt"]);
        for h in &hooks {
            assert_eq!(h.handler, "mcpTool");
            assert_eq!(h.trust, HookTrust::Trusted);
            assert_eq!(h.plugin_id.as_deref(), Some("collaborator@collaborator-local"));
            assert!(h.enabled);
            assert_eq!(h.source, "plugin");
            assert_eq!(h.source_path.as_deref(), Some("/tmp/gate/codex-home/plugins/cache/collaborator-local/collaborator/0.1.0/hooks/hooks.json"));
        }
        assert_eq!(hooks[0].key, "collaborator@collaborator-local:hooks/hooks.json:post_compact:0:0");
    }

    #[test]
    fn hook_defaults_and_trust_states() {
        for (raw, trust) in
            [("managed", HookTrust::Managed), ("untrusted", HookTrust::Untrusted), ("modified", HookTrust::Modified), ("new", HookTrust::Unknown)]
        {
            let info = hook(&json!({"trustStatus":raw}));
            assert_eq!(info.trust, trust);
            assert!(info.enabled);
        }
        assert!(!hook(&json!({"enabled":false})).enabled);
        assert!(matches!(hooks(&json!({"data":[]})), Err(HistoryError::Protocol(_))));
    }
}
