//! Open a folder in the user's file manager. Linux analog of the C#
//! `Process.Start("explorer.exe", target)` call.
//!
//! Uses `xdg-open`, which on every modern Linux desktop dispatches to the
//! configured file manager (Nautilus on GNOME, Dolphin on KDE, Thunar on XFCE, etc).

use std::path::Path;
use std::process::Command;

/// Open `path` in the user's default file manager. Best-effort — failures are
/// swallowed (matches the C# behavior; the UI surfaces them via a separate
/// "no Pictures folder found" MessageBox path).
pub fn open_folder(path: &Path) -> Result<(), String> {
    Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map_err(|e| format!("xdg-open failed: {}", e))?;
    Ok(())
}
