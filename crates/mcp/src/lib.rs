//! The stdio MCP server the host starts from the plugin.
//!
//! It is a relay. Hook events and panel requests come in from the host; this process stamps them
//! with the thread they belong to and passes them to the background worker over the local
//! protocol. It makes no network requests and never opens the database.

mod protocol;
mod relay;
mod server;
mod tools;
pub mod ui;

pub use relay::{HostInfo, Relay, RelayError, WorkerLaunch};
pub use server::{Config, run_stdio, serve};

/// The MCP server name. It appears in `.mcp.json` and in every hook definition.
pub const SERVER_NAME: &str = "collaborator";
