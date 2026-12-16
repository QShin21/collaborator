//! The local protocol between the MCP server, the hook entry point, the key window and the
//! background worker.
//!
//! One JSON object per line in each direction. Every request carries the protocol version; the
//! worker refuses a request whose version differs from its own, so a plugin and a worker from
//! different releases never half-understand each other.

pub mod client;
pub mod pending;
pub mod proto;
pub mod server;
pub mod transport;

pub use client::Client;
pub use proto::{IpcError, Request, Response, RpcError};
pub use server::{Handler, serve};
pub use transport::Listener;
