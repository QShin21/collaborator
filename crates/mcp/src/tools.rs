//! The tools this server offers.
//!
//! Two of them open the pages. The rest exist for the pages and for the hooks only: they are
//! marked app-visible, which keeps them out of the assistant's tool list.

use crate::ui;
use serde_json::{Value, json};

pub const OBSERVE: &str = "observe";
pub const OPEN_THREAD: &str = "collaborator_thread";
pub const OPEN_HOME: &str = "collaborator_home";

/// Tools the pages call, with the worker method each one is passed on to and whether the call is
/// about one conversation (and therefore must be tied to a thread).
pub const PANEL_TOOLS: &[(&str, &str, bool)] = &[
    ("snapshot", "panel.snapshot", true),
    ("review_detail", "panel.review_detail", true),
    ("decide", "panel.decide", true),
    ("deliver", "panel.deliver", true),
    ("edit_goal", "panel.edit_goal", true),
    ("ask", "panel.ask", true),
    ("convene", "panel.convene", true),
    ("pause", "panel.pause", true),
    ("supervise", "panel.supervise", true),
    ("clear_data", "panel.clear_data", false),
    ("settings_read", "home.settings_read", false),
    ("settings_update", "home.settings_update", false),
    ("models", "home.models", false),
    ("home", "home.overview", false),
    ("open_settings", "home.open_settings", false),
    ("health", "health", false),
];

pub fn panel_tool(name: &str) -> Option<(&'static str, bool)> {
    PANEL_TOOLS.iter().find(|(n, _, _)| *n == name).map(|(_, method, threaded)| (*method, *threaded))
}

fn app_only(name: &str, description: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "additionalProperties": true },
        "_meta": { "ui": { "visibility": ["app"] } }
    })
}

pub fn list() -> Value {
    let mut tools = vec![
        json!({
            "name": OPEN_THREAD,
            "title": "Collaborator",
            "description": "Opens the Collaborator panel for this conversation. For the user interface; takes no arguments.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true },
            "_meta": {
                "ui": { "resourceUri": ui::panel_uri(), "visibility": ["app"] },
                "openai/ui": { "entrypoints": [{ "type": "thread" }] }
            }
        }),
        json!({
            "name": OPEN_HOME,
            "title": "Collaborator",
            "description": "Opens Collaborator's setup, settings and diagnostics page. For the user interface; takes no arguments.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true },
            "_meta": {
                "ui": { "resourceUri": ui::home_uri(), "visibility": ["app"] },
                "openai/ui": { "entrypoints": [{ "type": "global" }] }
            }
        }),
        app_only(OBSERVE, "Receives conversation lifecycle events from Collaborator's hooks. Not for the assistant."),
    ];
    for (name, _, _) in PANEL_TOOLS {
        tools.push(app_only(name, "Used by the Collaborator panel. Not for the assistant."));
    }
    Value::Array(tools)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_hidden_from_the_assistant_and_names_are_unique() {
        let tools = list();
        let tools = tools.as_array().unwrap();
        let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(tools.iter().all(|t| t["_meta"]["ui"]["visibility"] == json!(["app"])));
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), total);
        assert_eq!(total, PANEL_TOOLS.len() + 3);
    }

    #[test]
    fn entry_tools_point_at_their_pages() {
        let tools = list();
        let find = |name: &str| tools.as_array().unwrap().iter().find(|t| t["name"] == name).unwrap().clone();
        assert_eq!(find(OPEN_THREAD)["_meta"]["openai/ui"]["entrypoints"][0]["type"], "thread");
        assert_eq!(find(OPEN_THREAD)["_meta"]["ui"]["resourceUri"], ui::panel_uri());
        assert_eq!(find(OPEN_HOME)["_meta"]["openai/ui"]["entrypoints"][0]["type"], "global");
        assert_eq!(panel_tool("snapshot"), Some(("panel.snapshot", true)));
        assert_eq!(panel_tool("health"), Some(("health", false)));
        assert_eq!(panel_tool("observe"), None);
    }
}
