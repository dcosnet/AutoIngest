//! Configuration: schema, load, atomic save. 1:1 port of `Core/ConfigManager.cs`.
//!
//! The JSON schema is identical to the .NET version so `~/.autoingest_config.json`
//! round-trips across platforms:
//!
//! ```json
//! {
//!   "JpgQuality": 92,
//!   "AutoImport": true,
//!   "Devices": [ { "Id": "...", "Name": "...", "Kind": "SD", "AddedUtc": "2026-08-22T..." } ],
//!   "PromptOnUnknown": true,
//!   "RetentionEnabled": false,
//!   "RetentionDays": 180,
//!   "AutoOrient": true,
//!   "StripExif": true,
//!   "DeleteFromPhoneAfterImport": false,
//!   "SetupCompleted": true,
//!   "Branding": { "Enabled": false, "StoreName": "", ... }
//! }
//! ```
//!
//! Atomic-save is `tempfile → fsync → rename(2)` (POSIX atomic), with a `.bak`
//! fallback on load — same recovery story as the C# `File.Replace` path, just
//! using POSIX primitives that work on every Linux filesystem.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Path of the live config file: `$HOME/.autoingest_config.json` (matches the
/// .NET version, which writes to `%USERPROFILE%\.autoingest_config.json`).
pub fn config_path() -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(".autoingest_config.json")
}

/// Path of the `.bak` sibling, written atomically by every save and used as a
/// recovery source on the next load if the main file is corrupt.
pub fn config_bak_path() -> PathBuf {
    let mut p = config_path();
    p.set_extension("json.bak");
    p
}

/// True if a config file exists. Used to detect a brand-new install (welcome wizard
/// gating) — matches `ConfigManager.ConfigExists` in the C#.
pub fn config_exists() -> bool {
    config_path().is_file()
}

/// Top-level config object. Field names match the C# `AppConfig` exactly (PascalCase)
/// so the JSON is byte-identical to what the .NET build writes. A field missing from
/// the file takes its default, as System.Text.Json does, so a config written by an
/// older version still loads with its registered devices.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct AppConfig {
    pub jpg_quality: u32,
    pub auto_import: bool,
    pub devices: Vec<RegisteredDevice>,
    pub prompt_on_unknown: bool,
    pub retention_enabled: bool,
    pub retention_days: i32,
    pub auto_orient: bool,
    pub strip_exif: bool,
    pub delete_from_phone_after_import: bool,
    pub setup_completed: bool,
    pub branding: BrandingConfig,
}

impl Default for AppConfig {
    /// Defaults match `AppConfig.cs` exactly. `SetupCompleted` defaults to `true`
    /// so existing users (whose config predates this flag) are never prompted; the
    /// actual first-launch check is `!config_exists()` (no file on disk yet).
    fn default() -> Self {
        Self {
            jpg_quality: 92,
            auto_import: true,
            devices: Vec::new(),
            prompt_on_unknown: true,
            retention_enabled: false,
            retention_days: 180,
            auto_orient: true,
            strip_exif: true,
            delete_from_phone_after_import: false,
            setup_completed: true,
            branding: BrandingConfig::default(),
        }
    }
}

/// A device the user has trusted for import. Field names match C# `RegisteredDevice`
/// so JSON round-trips across platforms.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RegisteredDevice {
    pub id: String,
    pub name: String,
    /// `"SD"`, `"USB"`, `"USB-weak"`, `"Phone"`, or `"Phone-weak"`.
    pub kind: String,
    pub added_utc: DateTime<Utc>,
}

impl Default for RegisteredDevice {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: String::new(),
            added_utc: Utc::now(),
        }
    }
}

/// Watermark anchor enum. **WARNING**: serde serializes this as the PascalCase name
/// (e.g. `"BottomRight"`) to match the C# `WatermarkPosition` enum's JSON form.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum WatermarkPosition {
    #[default]
    BottomRight,
    BottomLeft,
    TopRight,
    TopLeft,
    Center,
}

impl WatermarkPosition {
    pub fn all() -> &'static [WatermarkPosition] {
        &[
            WatermarkPosition::BottomRight,
            WatermarkPosition::BottomLeft,
            WatermarkPosition::TopRight,
            WatermarkPosition::TopLeft,
            WatermarkPosition::Center,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            WatermarkPosition::BottomRight => "Bottom right",
            WatermarkPosition::BottomLeft => "Bottom left",
            WatermarkPosition::TopRight => "Top right",
            WatermarkPosition::TopLeft => "Top left",
            WatermarkPosition::Center => "Center",
        }
    }
}

impl std::fmt::Display for WatermarkPosition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// Branding settings. Field names match C# `BrandingConfig` for JSON compatibility;
/// missing fields take the defaults below.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct BrandingConfig {
    /// Master switch. Computed = any feature on, set by the UI on save.
    pub enabled: bool,

    // --- Store identity (drives the text watermark content) ---
    pub store_name: String,
    pub store_url: String,
    pub seller_handle: String,

    // --- Text watermark ---
    pub text_watermark_enabled: bool,
    pub text_position: WatermarkPosition,
    /// 5–100.
    pub text_opacity: i32,

    // --- Logo watermark ---
    pub logo_watermark_enabled: bool,
    pub logo_path: String,
    pub logo_position: WatermarkPosition,
    /// 5–100.
    pub logo_opacity: i32,
    /// 0–60. 0 = use the logo's native size.
    pub logo_scale_percent: i32,

    // --- EXIF copyright (written after strip) ---
    pub exif_copyright_enabled: bool,
    pub exif_artist: String,
    pub exif_copyright: String,
    pub exif_description: String,
}

impl Default for BrandingConfig {
    /// Same defaults as the C# `BrandingConfig`.
    fn default() -> Self {
        Self {
            enabled: false,
            store_name: String::new(),
            store_url: String::new(),
            seller_handle: String::new(),
            text_watermark_enabled: false,
            text_position: WatermarkPosition::BottomRight,
            text_opacity: 60,
            logo_watermark_enabled: false,
            logo_path: String::new(),
            logo_position: WatermarkPosition::BottomRight,
            logo_opacity: 50,
            logo_scale_percent: 20,
            exif_copyright_enabled: false,
            exif_artist: String::new(),
            exif_copyright: String::new(),
            exif_description: String::new(),
        }
    }
}

impl BrandingConfig {
    /// True when any feature is on. Used by the UI's master switch and by the engine
    /// to decide whether `BrandingRenderer::apply` runs at all. Mirrors the C# pattern.
    pub fn any_enabled(&self) -> bool {
        self.text_watermark_enabled
            || self.logo_watermark_enabled
            || self.exif_copyright_enabled
    }
}

/// Load config: try the main file, fall back to `.bak` on parse error, default
/// otherwise. Matches `ConfigManager.LoadConfig` exactly.
pub fn load_config() -> AppConfig {
    if let Some(c) = try_load(&config_path()) {
        return c;
    }
    if let Some(c) = try_load(&config_bak_path()) {
        return c;
    }
    AppConfig::default()
}

fn try_load(path: &Path) -> Option<AppConfig> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice::<AppConfig>(&bytes).ok()
}

/// Atomically write config to disk: serialize → temp file in same dir → fsync →
/// rename(2) over the live file. The previous live file is moved to `.bak` first
/// (matching the C# `File.Replace(tmp, dest, .bak)` semantics), so a crash mid-write
/// leaves the previous config intact and the next load falls back to `.bak` if the
/// live file is somehow truncated.
///
/// Swallows I/O errors (full disk, AV quarantine) — same as the C# version — so a
/// save failure never crashes the UI. The caller can check `config_exists()` to
/// confirm if they care.
pub fn save_config(config: &AppConfig) {
    let path = config_path();
    let bak = config_bak_path();
    let tmp = path.with_extension("json.tmp");

    let json = match serde_json::to_string_pretty(config) {
        Ok(s) => s,
        Err(_) => return, // Should never happen for our types.
    };

    // Best-effort directory creation (will already exist for $HOME).
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    // Write the temp file + fsync it so the rename lands a complete file.
    if write_all_sync(&tmp, json.as_bytes()).is_err() {
        let _ = fs::remove_file(&tmp);
        return;
    }

    // Keep the previous config as .bak (the .NET `File.Replace` makes the same
    // copy). Copying rather than moving it means a live file exists at every
    // moment: rename(2) below replaces it atomically.
    if path.exists() {
        let _ = fs::copy(&path, &bak);
    }

    if fs::rename(&tmp, &path).is_err() {
        // Rename failed (cross-filesystem? permissions?) — fall back to a copy+delete
        // which is *not* atomic but at least lands the new content. Clean up the tmp.
        let _ = fs::copy(&tmp, &path);
        let _ = fs::remove_file(&tmp);
    }
}

fn write_all_sync(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}

/// Keep these constants accessible from the config module so test fixtures and
/// downstream code don't have to import `consts` separately.
pub use crate::consts::*;

#[cfg(test)]
mod tests {
    use super::*;

    /// Round-trip: default config → JSON → back. Field names must match the C# schema.
    #[test]
    fn round_trip_default() {
        let cfg = AppConfig::default();
        let json = serde_json::to_string(&cfg).unwrap();
        let parsed: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.jpg_quality, 92);
        assert_eq!(parsed.retention_days, 180);
        assert_eq!(parsed.branding.text_position, WatermarkPosition::BottomRight);
    }

    /// Field names must be PascalCase (matching C#), so a config copied from
    /// Windows parses on Linux.
    #[test]
    fn pascal_case_field_names() {
        let cfg = AppConfig::default();
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(json.contains("\"JpgQuality\""));
        assert!(json.contains("\"AutoImport\""));
        assert!(json.contains("\"PromptOnUnknown\""));
        assert!(json.contains("\"RetentionEnabled\""));
        assert!(json.contains("\"Branding\""));
        assert!(json.contains("\"TextWatermarkEnabled\""));
        assert!(json.contains("\"BottomRight\""));
    }

    /// A config written by the .NET version must round-trip into our struct.
    #[test]
    fn parses_dotnet_sample() {
        let dotnet_json = r#"{
            "JpgQuality": 92,
            "AutoImport": true,
            "Devices": [
                {
                    "Id": "MS:AB12CD34:CANON EOS",
                    "Name": "CANON EOS (E:)",
                    "Kind": "SD",
                    "AddedUtc": "2026-01-15T12:34:56Z"
                }
            ],
            "PromptOnUnknown": true,
            "RetentionEnabled": false,
            "RetentionDays": 180,
            "AutoOrient": true,
            "StripExif": true,
            "DeleteFromPhoneAfterImport": false,
            "SetupCompleted": true,
            "Branding": {
                "Enabled": false,
                "StoreName": "",
                "StoreUrl": "",
                "SellerHandle": "",
                "TextWatermarkEnabled": false,
                "TextPosition": "BottomRight",
                "TextOpacity": 60,
                "LogoWatermarkEnabled": false,
                "LogoPath": "",
                "LogoPosition": "BottomRight",
                "LogoOpacity": 50,
                "LogoScalePercent": 20,
                "ExifCopyrightEnabled": false,
                "ExifArtist": "",
                "ExifCopyright": "",
                "ExifDescription": ""
            }
        }"#;
        let cfg: AppConfig = serde_json::from_str(dotnet_json).unwrap();
        assert_eq!(cfg.jpg_quality, 92);
        assert_eq!(cfg.devices.len(), 1);
        assert_eq!(cfg.devices[0].id, "MS:AB12CD34:CANON EOS");
        assert_eq!(cfg.devices[0].kind, "SD");
        assert_eq!(cfg.branding.text_opacity, 60);
    }

    #[test]
    fn missing_fields_take_defaults() {
        let json = r#"{"Devices":[{"Id":"MS:AB12:CARD","Name":"CARD","Kind":"SD","AddedUtc":"2026-01-02T03:04:05Z"}]}"#;
        let cfg: AppConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.devices.len(), 1);
        assert_eq!(cfg.jpg_quality, 92);
        assert!(cfg.prompt_on_unknown);
        assert_eq!(cfg.branding.text_opacity, 60);
        assert_eq!(cfg.branding.logo_opacity, 50);
        assert_eq!(cfg.branding.logo_scale_percent, 20);
    }
}