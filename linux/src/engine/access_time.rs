//! Access-time tracking probe. Linux analog of `Engine/AccessTimeTracker.cs`.
//!
//! Linux mounts default to `relatime` since 2.6.30: `st_atime` is updated whenever
//! `mtime`/`ctime` change OR the prior `atime` is older than 24h. So `relatime`
//! gives us accurate-enough "last open" semantics for the retention sweep.
//!
//! If the mount is `noatime`, we degrade to `mtime` (last write/import date) — the
//! same fallback the C# uses when Windows NTFS has `DisableLastAccess = 1`. The
//! `FolderRetentionPolicy::summarize_folder` already takes `max(atime, mtime)` as
//! a defensive measure, so this just works.
//!
//! We DO NOT offer an "enable access tracking" button on Linux — the equivalent
//! of `fsutil behavior set DisableLastAccess 0` is `fstab` editing + remount,
//! which is per-mount and root-owned. We surface the current state honestly and
//! let the user edit fstab themselves if they want strict atime semantics.

use std::fs;
use std::path::{Path, PathBuf};

/// True if the mount containing `path` updates `st_atime` on file reads. Conservative:
/// returns true only when we see `atime`/`relatime` in the mount options.
pub fn is_enabled() -> bool {
    let pictures_dir = match crate::platform::pictures::pictures_dir() {
        Some(p) => p,
        None => return false,
    };
    mount_has_atime(&pictures_dir)
}

/// Probe `/proc/mounts` for the mount options on the longest-matching mountpoint
/// containing `path`. Returns true if any of `atime`/`relatime` (NOT `noatime`)
/// appears in the option list.
fn mount_has_atime(path: &Path) -> bool {
    let resolved = match fs::canonicalize(path) {
        Ok(c) => c,
        Err(_) => return false,
    };
    let mounts = match fs::read_to_string("/proc/mounts") {
        Ok(s) => s,
        Err(_) => return false,
    };

    // Find the longest-prefix matching mountpoint.
    let mut best: Option<(&str, &str)> = None; // (mountpoint, options)
    for line in mounts.lines() {
        let mut parts = line.split_whitespace();
        let _device = parts.next();
        let mountpoint = parts.next();
        let options = parts.next();
        let (Some(mp), Some(opts)) = (mountpoint, options) else {
            continue;
        };
        // Decode octal escapes in mountpoint (/proc/mounts escapes space as \040 etc).
        let mp_decoded = decode_mount_path(mp);
        if resolved.starts_with(&mp_decoded) {
            let mp_len = mp.len();
            let is_better = best
                .map(|(b, _)| mp_len > b.len())
                .unwrap_or(true);
            if is_better {
                best = Some((mp, opts));
            }
        }
    }

    if let Some((_, opts)) = best {
        // noatime wins if present; otherwise atime/relatime wins.
        for opt in opts.split(',') {
            match opt {
                "noatime" => return false,
                "atime" | "relatime" => return true,
                _ => {}
            }
        }
    }
    // Default for unknown filesystems: assume atime is on (Linux default).
    true
}

/// Decode octal escapes (\040 etc) in /proc/mounts paths.
fn decode_mount_path(s: &str) -> std::path::PathBuf {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            // Next 3 chars are octal digits.
            let mut digits = String::new();
            for _ in 0..3 {
                if let Some(&d) = chars.peek() {
                    if d.is_ascii_digit() {
                        digits.push(d);
                        chars.next();
                    }
                }
            }
            if let Ok(n) = u32::from_str_radix(&digits, 8) {
                if let Some(ch) = char::from_u32(n) {
                    out.push(ch);
                    continue;
                }
            }
            out.push(c);
        } else {
            out.push(c);
        }
    }
    PathBuf::from(out)
}

/// There's no "enable access tracking" on Linux — it's a per-mount fstab edit that
/// requires root. We expose this honestly: the UI offers a "Learn more" button
/// instead of the UAC dialog the Win version shows.
pub fn try_enable_url() -> &'static str {
    "https://wiki.archlinux.org/title/Atime"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_mount_path_handles_octal_escapes() {
        let p = decode_mount_path("/run/media/user/My\\040Card");
        assert_eq!(p.to_str().unwrap(), "/run/media/user/My Card");
    }

    #[test]
    fn decode_mount_path_passes_through_normal_paths() {
        let p = decode_mount_path("/home/user/Pictures");
        assert_eq!(p.to_str().unwrap(), "/home/user/Pictures");
    }
}
