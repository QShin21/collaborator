//! Shared data types for Collaborator.
//!
//! Nothing in this crate touches the network, the database or the operating system. It defines
//! what the other crates pass to each other: the normalized transcript of a ChatGPT desktop
//! thread, hook events, the task state shown in the panel, the structured results the reviewer
//! models return, what a model call costs, and user settings.

pub mod event;
pub mod pricing;
pub mod redact;
pub mod review;
pub mod settings;
pub mod state;
pub mod text;
pub mod transcript;
pub mod util;

/// Version of the local protocol spoken between the MCP server, the hook entry point, the
/// settings window and the background worker. Both ends must agree on it.
pub const IPC_PROTOCOL_VERSION: u32 = 1;

/// Version of this build, taken from the workspace manifest.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Name shown to the user and used for directories, credential entries and the plugin id.
pub const APP_NAME: &str = "Collaborator";

/// Plugin and MCP server identifier (lowercase, stable).
pub const PLUGIN_ID: &str = "collaborator";
