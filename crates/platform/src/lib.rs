//! Operating-system specifics for Collaborator.
//!
//! Windows is the supported platform. Everything here also builds and runs on Linux, where the
//! Windows facilities are replaced by simple stand-ins (a Unix socket instead of a named pipe, a
//! file instead of the Credential Manager). That exists for development and automated tests only.

pub mod autostart;
pub mod console;
pub mod creds;
pub mod endpoint;
pub mod log;
pub mod package;
pub mod paths;
pub mod process;
pub mod time;

#[cfg(windows)]
pub mod win;

pub use paths::Paths;

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// A Windows API call failed. `code` is the Win32 error code.
    #[error("{what} 失败（Windows 错误 {code}）")]
    Win32 { what: &'static str, code: u32 },
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, PlatformError>;
