//! AutoIngest — Linux port (Rust + iced + tray-icon + libMagickWand)
//!
//! This crate is the sibling of the original .NET/WinForms AutoIngest (`../AutoIngest`).
//! Both builds read/write the same `~/.autoingest_config.json` schema so a config moved
//! from one platform to the other just works; only the platform-coupled bits differ
//! (WinForms ↔ iced, kernel32 ↔ /proc/mounts + sysfs, Shell.COM ↔ libmtp, Recycle Bin ↔ trash).
//!
//! Architecture (mirrors the C# project):
//!
//! ```text
//!   app/         UI: iced windows (toast, welcome, settings, branding) + tray-icon
//!   core/        portable: config schema, device registry, rolling file log
//!   engine/      domain: device traits, importer, coordinator, image converter,
//!                        branding renderer, retention policy, access-time probe
//!                        platform-coupled: sd_card_monitor (/proc/mounts + sysfs),
//!                                          mtp_device_source (libmtp dlopen + GVfs)
//!   platform/    autostart (.desktop), trash, xdg-open, single-instance
//!   util/        byte formatter
//! ```

pub mod app;
pub mod core;
pub mod engine;
pub mod platform;
pub mod util;

/// Crate-wide constants.
pub mod consts {
    /// App display name (used in tray, dialogs, window titles).
    pub const APP_NAME: &str = "AutoIngest";

    /// Crate version (matches Cargo.toml; mirrors the Win .NET Assembly version).
    pub const VERSION: &str = env!("CARGO_PKG_VERSION");

    /// Polling interval for the import coordinator (matches ImportCoordinator.cs).
    pub const CHECK_INTERVAL_MS: u64 = 4000;

    /// Toast auto-hide delay (matches MainForm.cs HIDE_DELAY_MS).
    pub const HIDE_DELAY_MS: u64 = 4000;

    /// Toast margin from the working-area corner (matches MainForm.cs TOAST_MARGIN).
    pub const TOAST_MARGIN: i32 = 12;

    /// Retention sweep cadence (matches ImportCoordinator.cs).
    pub const RETENTION_INTERVAL_HOURS: u64 = 24;

    /// Delay before the very first retention sweep (matches ImportCoordinator.cs).
    pub const RETENTION_STARTUP_DELAY_SECS: u64 = 30;

    /// Freshness guard — never recycle a folder touched in this window.
    pub const RETENTION_FRESHNESS_MINUTES: i64 = 10;

    /// Max `_<n>` collision suffix before GUID fallback (matches DeviceImporter.cs).
    pub const MAX_COLLISION_SUFFIX: u32 = 9999;

    /// Copy-collision re-resolve retries (matches DeviceImporter.cs).
    pub const MAX_COPY_COLLISION_RETRIES: u32 = 12;

    /// MTP tree-walk depth (matches MtpDeviceSource.cs).
    pub const MAX_MTP_DEPTH: u32 = 3;

    /// Log rotation threshold (matches FileLogger.cs).
    pub const LOG_MAX_BYTES: u64 = 1_048_576;

    /// Tray-icon super-sample → final size (matches TrayIconFactory.cs).
    pub const TRAY_HIRES: u32 = 64;
    pub const TRAY_FINAL: u32 = 16;

    /// Branding margin (matches BrandingRenderer.cs).
    pub const BRANDING_MARGIN_PCT: f64 = 0.02;
}
