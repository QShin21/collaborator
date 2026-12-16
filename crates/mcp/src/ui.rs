//! The panel and the global page, embedded in the executable and served as MCP App resources.
//!
//! The HTML files are built from `ui/` (TypeScript) into `ui/dist/` and committed, so building
//! the Rust workspace does not need Node.

use serde_json::{Value, json};

pub const MIME: &str = "text/html;profile=mcp-app";

const PANEL_HTML: &str = include_str!("../../../ui/dist/panel.html");
const HOME_HTML: &str = include_str!("../../../ui/dist/home.html");

/// Resource URIs carry the version so the host never shows a cached page from another build.
pub fn panel_uri() -> String {
    format!("ui://collaborator/panel-{}.html", collab_core::APP_VERSION)
}

pub fn home_uri() -> String {
    format!("ui://collaborator/home-{}.html", collab_core::APP_VERSION)
}

pub fn list() -> Value {
    json!([
        { "uri": panel_uri(), "name": "collaborator-panel", "title": "Collaborator", "mimeType": MIME },
        { "uri": home_uri(), "name": "collaborator-home", "title": "Collaborator", "mimeType": MIME },
    ])
}

/// The content item for `resources/read`, or `None` for an unknown URI.
pub fn read(uri: &str) -> Option<Value> {
    let html = if uri == panel_uri() {
        PANEL_HTML
    } else if uri == home_uri() {
        HOME_HTML
    } else {
        return None;
    };
    // No network access is requested: the pages talk to the host bridge only.
    Some(json!({
        "uri": uri,
        "mimeType": MIME,
        "text": html,
        "_meta": { "ui": { "prefersBorder": false }, "openai/ui": { "availableDisplayModes": ["fullscreen", "inline"] } }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_pages_are_served_and_unknown_uris_are_not() {
        for uri in [panel_uri(), home_uri()] {
            let item = read(&uri).unwrap();
            assert_eq!(item["mimeType"], MIME);
            assert!(item["text"].as_str().unwrap().to_ascii_lowercase().contains("<!doctype html>"));
            assert!(uri.contains(collab_core::APP_VERSION));
        }
        assert!(read("ui://collaborator/other.html").is_none());
        assert_eq!(list().as_array().unwrap().len(), 2);
    }
}
