//! Minimal append-only, rolling text-file logger. Port of `Core/FileLogger.cs`.
//!
//! Lives at `~/.local/share/autoingest/autoingest.log` (the XDG `XDG_DATA_HOME`
//! analog of `%LocalAppData%\AutoIngest\autoingest.log`). Rolls to a single
//! `.bak` at ~1 MB so it never grows unbounded.
//!
//! Thread-safe: the import coordinator raises log events on its background thread;
//! the file is written under a mutex so concurrent appends serialize cleanly.

use chrono::Local;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Mutex;
use std::path::PathBuf;

use crate::consts;

static LOCK: Mutex<()> = Mutex::new(());

/// Where the log lives. Honors `XDG_DATA_HOME` if set; defaults to
/// `~/.local/share/autoingest/`.
pub fn log_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("autoingest")
}

/// Full path of the active log file.
pub fn log_path() -> PathBuf {
    log_dir().join("autoingest.log")
}

fn bak_path() -> PathBuf {
    log_dir().join("autoingest.log.bak")
}

/// Appends one timestamped line. Best-effort: a log-write failure (full disk, locked
/// file) is swallowed — the logger must never throw into its caller, especially not
/// into the import pipeline. Format matches the C# `[yyyy-MM-dd HH:mm:ss] message`.
pub fn log(msg: &str) {
    let _guard = match LOCK.lock() {
        Ok(g) => g,
        Err(_) => return, // poisoned — drop the message
    };

    let dir = log_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }

    roll_if_needed();
    let line = format!("[{}] {}\n", Local::now().format("%Y-%m-%d %H:%M:%S"), msg);
    if let Ok(mut f) = OpenOptions::new().append(true).create(true).open(log_path()) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Renames the current log to `.bak` (overwriting any prior `.bak`) once it crosses
/// the size threshold. The directory therefore holds at most two log files: the
/// active one and one backup — bounded disk use, predictable rotation.
fn roll_if_needed() {
    let path = log_path();
    let meta = match fs::metadata(&path) {
        Ok(m) => m,
        Err(_) => return,
    };
    if meta.len() < consts::LOG_MAX_BYTES {
        return;
    }
    let bak = bak_path();
    let _ = fs::remove_file(&bak);
    let _ = fs::rename(&path, &bak);
}
