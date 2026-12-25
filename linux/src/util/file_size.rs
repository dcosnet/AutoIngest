//! Human-readable byte formatting — one source of truth used by the import pipeline,
//! the retention sweep, and the settings UI. Direct port of `Engine/FileSize.cs`.
//!
//! Mirrors the C# switch expression: < 1 KiB → bytes, < 1 MiB → KB, < 1 GiB → MB,
//! else GB. Same threshold constants so log lines and dialog strings match the
//! .NET build character-for-character.

const KB: u64 = 1024;
const MB: u64 = 1024 * 1024;
const GB: u64 = 1024 * 1024 * 1024;

/// Format a byte count with one decimal place for KiB/MiB and two for GiB.
///
/// # Examples
///
/// ```
/// # use autoingest_core::util::file_size::format;
/// assert_eq!(format(0),         "0 B");
/// assert_eq!(format(512),       "512 B");
/// assert_eq!(format(2048),      "2.0 KB");
/// assert_eq!(format(1_572_864), "1.5 MB");
/// assert_eq!(format(2_684_354_560), "2.50 GB");
/// ```
pub fn format(bytes: u64) -> String {
    if bytes < KB {
        format!("{} B", bytes)
    } else if bytes < MB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else if bytes < GB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_below_kib() {
        assert_eq!(format(0), "0 B");
        assert_eq!(format(1), "1 B");
        assert_eq!(format(1023), "1023 B");
    }

    #[test]
    fn kib_to_mib() {
        assert_eq!(format(1024), "1.0 KB");
        assert_eq!(format(1536), "1.5 KB");
    }

    #[test]
    fn mib_to_gib() {
        assert_eq!(format(1048576), "1.0 MB");
        assert_eq!(format(1572864), "1.5 MB");
    }

    #[test]
    fn gib_and_up() {
        assert_eq!(format(1073741824), "1.00 GB");
        assert_eq!(format(2684354560), "2.50 GB");
    }
}
