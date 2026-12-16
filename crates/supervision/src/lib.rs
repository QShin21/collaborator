//! What the reviewers are asked and what is done with their answers.
//!
//! Nothing here touches the network, the database or the clock. The worker hands in a
//! conversation snapshot, the task state and something that can ask a model ([`model::Models`]),
//! and gets back plain results to store and show. That keeps every rule in this crate testable
//! with scripted answers.

pub mod ask;
pub mod check;
pub mod context;
pub mod deliver;
pub mod model;
pub mod plan;
pub mod prompt;
pub mod render;
pub mod review;
pub mod schema;
pub mod signals;
mod words;
