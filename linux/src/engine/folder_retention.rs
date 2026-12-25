//! Photo-folder retention: sends dated import folders (`~/Pictures/YYYY-MM-DD/`)
//! that are older than the configured threshold to the **FreeDesktop Trash** (the
//! Linux analog of the Windows Recycle Bin), EXCEPT when they've been accessed
//! recently. Port of `Engine/FolderRetentionPolicy.cs`.
//!
//! "Age" of a folder is the most recent activity across all of its files:
//!   - If access-time tracking is on  → max(LastAccessTime) over files
//!   - Otherwise                       → max(LastWriteTime) over files
//!
//! Using the max means "any file in the folder was touched → the whole folder
//! counts as recently used."
//!
//! Safety rails (never deleted):
//!   - Today's folder.
//!   - Any folder whose name isn't a parseable YYYY-MM-DD date.
//!   - Any folder newer than the threshold (by definition).
//!
//! Everything goes to Trash, so a mistaken setting is recoverable.

use chrono::{DateTime, Local, NaiveDate};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::util::file_size;

/// Summary of one dated folder for retention decisions and UI display.
pub struct DatedFolder {
    pub path: PathBuf,
    pub folder_date: NaiveDate,
    /// Latest activity time across the folder's files (access or write).
    pub access_time: DateTime<Local>,
    pub file_count: usize,
    pub size_bytes: u64,
}

/// Enumerate AutoIngest's own dated folders under `pictures_base`, computing
/// per-folder access time and size. Folders whose names don't parse as YYYY-MM-DD
/// are skipped.
pub fn enumerate_dated_folders(pictures_base: &Path, prefer_access_time: bool) -> Vec<DatedFolder> {
    let mut out = Vec::new();
    let entries = match fs::read_dir(pictures_base) {
        Ok(e) => e,
        Err(_) => return out,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(s) => s,
            None => continue,
        };
        let folder_date = match NaiveDate::parse_from_str(name, "%Y-%m-%d") {
            Ok(d) => d,
            Err(_) => continue,
        };

        let (access_time, file_count, size_bytes) = summarize_folder(&path, prefer_access_time);
        if file_count == 0 {
            continue; // empty folder — leave it alone
        }
        out.push(DatedFolder {
            path,
            folder_date,
            access_time,
            file_count,
            size_bytes,
        });
    }
    out
}

/// Run one retention pass. Returns the count of folders recycled and total bytes
/// reclaimed. Every decision (recycle or skip) is reported via `log` as
/// `(message, hex_color)` pairs so the UI log shows the decision trail. Never throws.
pub fn sweep<F: FnMut(&str, &str)>(
    pictures_base: &Path,
    retention_days: i32,
    prefer_access_time: bool,
    mut log: F,
) -> (usize, u64) {
    if retention_days <= 0 {
        log(
            "Retention sweep skipped: threshold is zero/negative.",
            "#8b949e",
        );
        return (0, 0);
    }

    let today_name = Local::now().format("%Y-%m-%d").to_string();
    let now = Local::now();
    let freshness_window = chrono::Duration::minutes(crate::consts::RETENTION_FRESHNESS_MINUTES);
    let mut recycled = 0usize;
    let mut reclaimed = 0u64;

    for folder in enumerate_dated_folders(pictures_base, prefer_access_time) {
        let folder_name = folder
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();

        // Never touch today's folder by name.
        if folder_name == today_name {
            log(
                &format!("Skip (today):       {}", folder_name),
                "#8b949e",
            );
            continue;
        }

        let age = now.signed_duration_since(folder.access_time);
        // Freshness safety net: a folder written within the last few minutes is active.
        if age < freshness_window {
            log(
                &format!(
                    "Skip (active):      {} — written {} ago (freshness guard)",
                    folder_name,
                    format_age(age)
                ),
                "#8b949e",
            );
            continue;
        }

        if age.num_days() < retention_days as i64 {
            log(
                &format!(
                    "Skip (in use):      {} — last activity {} ago",
                    folder_name,
                    format_age(age)
                ),
                "#8b949e",
            );
            continue;
        }

        // Eligible. Log intent first.
        log(
            &format!(
                "Recycling:          {} — {} files, {} (last activity {} ago)",
                folder_name,
                folder.file_count,
                file_size::format(folder.size_bytes),
                format_age(age)
            ),
            "#d29922",
        );

        match trash::delete(&folder.path) {
            Ok(_) => {
                recycled += 1;
                reclaimed += folder.size_bytes;
            }
            Err(e) => {
                log(&format!("  failed: {}", e), "#f85149");
            }
        }
    }

    if recycled > 0 {
        log(
            &format!(
                "Retention sweep complete: recycled {} folder(s), reclaimed {}.",
                recycled,
                file_size::format(reclaimed)
            ),
            "#3fb950",
        );
    } else {
        log(
            "Retention sweep complete: nothing eligible.",
            "#58a6ff",
        );
    }

    (recycled, reclaimed)
}

/// Compute (latest activity time, file count, total bytes) for a folder. Takes the
/// max of `atime`/`mtime` defensively so a folder is never treated as older than
/// its most recent write just because access tracking is off.
fn summarize_folder(folder: &Path, prefer_access_time: bool) -> (DateTime<Local>, usize, u64) {
    let mut latest: Option<DateTime<Local>> = None;
    let mut count = 0usize;
    let mut bytes = 0u64;

    let walker = walkdir_recursively(folder);
    for f in walker {
        let Ok(meta) = fs::metadata(&f) else {
            continue;
        };
        count += 1;
        bytes += meta.len();

        let mtime = systemtime_to_local(meta.modified());
        let candidate = if prefer_access_time {
            let atime = systemtime_to_local(meta.accessed());
            match (atime, mtime) {
                (Some(a), Some(m)) if a > m => Some(a),
                (_, Some(m)) => Some(m),
                (Some(a), None) => Some(a),
                _ => None,
            }
        } else {
            mtime
        };

        if let Some(c) = candidate {
            latest = Some(match latest {
                Some(l) if l > c => l,
                _ => c,
            });
        }
    }

    (latest.unwrap_or_else(|| DateTime::from_timestamp(0, 0).unwrap().with_timezone(&Local)), count, bytes)
}

fn walkdir_recursively(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(root, &mut out);
    out
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn systemtime_to_local(t: std::io::Result<SystemTime>) -> Option<DateTime<Local>> {
    let t = t.ok()?;
    let dt: DateTime<Local> = t.into();
    Some(dt)
}

fn format_age(age: chrono::Duration) -> String {
    let days = age.num_days();
    if days < 1 {
        format!("{}h", age.num_hours())
    } else if days < 60 {
        format!("{}d", days)
    } else {
        format!("{:.0}mo", days as f64 / 30.44)
    }
}
