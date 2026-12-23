//! SQLite storage for Collaborator.
//!
//! One database file per Windows user. It holds what Collaborator derived (task state, check and
//! review results, the user's decisions, usage) plus small bookkeeping about threads and events.
//! It does not hold a copy of the conversation: text is read from the host when needed.

mod private;
mod schema;
mod store;

pub use store::*;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("数据库错误：{0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("数据库里的内容无法解析：{0}")]
    Json(#[from] serde_json::Error),
    #[error("数据库来自更新的版本（{found}），当前程序只认识到版本 {supported}")]
    TooNew { found: i64, supported: i64 },
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, StoreError>;
