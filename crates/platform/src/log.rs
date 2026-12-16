//! A small file logger.
//!
//! Log lines describe what the program did: event names, ids, counts, durations, error kinds.
//! They never contain conversation text, prompts, model output or API keys; callers must not pass
//! such content in.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_BYTES: u64 = 2 * 1024 * 1024;

struct Sink {
    path: PathBuf,
    file: Option<File>,
    written: u64,
    also_stderr: bool,
}

static SINK: OnceLock<Mutex<Sink>> = OnceLock::new();

/// Start logging to `<dir>/<name>.log`. A file that reached 2 MB is renamed to `<name>.old.log`
/// (replacing the previous one), so logs take at most about 4 MB per process kind.
pub fn init(dir: &Path, name: &str, also_stderr: bool) {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join(format!("{name}.log"));
    let written = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let file = OpenOptions::new().create(true).append(true).open(&path).ok();
    let _ = SINK.set(Mutex::new(Sink { path, file, written, also_stderr }));
}

pub fn write(level: &str, message: &str) {
    let line = format!("{} {level:5} {message}\n", crate::time::local_datetime(collab_core::util::now_ms()));
    let Some(sink) = SINK.get() else {
        // Logging was not set up (a short-lived command): errors still go to stderr.
        if level == "ERROR" {
            eprint!("{line}");
        }
        return;
    };
    let Ok(mut sink) = sink.lock() else { return };
    if sink.also_stderr {
        eprint!("{line}");
    }
    if sink.written > MAX_BYTES {
        sink.file = None;
        let old = sink.path.with_extension("old.log");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&sink.path, &old);
        sink.file = OpenOptions::new().create(true).append(true).open(&sink.path).ok();
        sink.written = 0;
    }
    if let Some(file) = sink.file.as_mut()
        && file.write_all(line.as_bytes()).is_ok()
    {
        sink.written += line.len() as u64;
    }
}

#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => { $crate::log::write("INFO", &format!($($arg)*)) };
}

#[macro_export]
macro_rules! warn {
    ($($arg:tt)*) => { $crate::log::write("WARN", &format!($($arg)*)) };
}

#[macro_export]
macro_rules! error {
    ($($arg:tt)*) => { $crate::log::write("ERROR", &format!($($arg)*)) };
}
