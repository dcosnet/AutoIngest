//! Autostart manager. Linux port of `App/AutostartManager.cs`.
//!
//! Replaces the Win32 `IShellLinkW` + `IPersistFile` COM dance with the XDG autostart
//! spec: drop a `.desktop` file at `~/.config/autostart/autoingest.desktop` pointing
//! at a self-installed copy of the binary at `~/.local/share/autoingest/autoingest`.
//!
//! Same UX properties as the Windows version:
//!   - No admin / sudo required (both paths are user-writable).
//!   - The `.desktop` file's existence is the source of truth — `is_enabled` is just
//!     `Path::exists`, so manually deleting the file is reflected on the next poll.
//!   - Self-install copies the running binary to the stable home, so re-enabling
//!     after an update doesn't re-copy.

use std::fs;
use std::path::{Path, PathBuf};

/// Stable per-user home for the installed binary. Matches the .NET
/// `%LocalAppData%\Programs\AutoIngest\` analog: `~/.local/share/autoingest/`.
pub fn stable_home() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("autoingest")
}

/// Full path of the installed binary in the stable home.
pub fn stable_exe() -> PathBuf {
    stable_home().join("autoingest")
}

/// Path of the XDG autostart `.desktop` file: `~/.config/autostart/autoingest.desktop`.
pub fn autostart_desktop_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("autostart")
        .join("autoingest.desktop")
}

/// True when autostart is active (the desktop file exists). Matches the C#
/// `IsEnabled => File.Exists(StartupLink)` pattern.
pub fn is_enabled() -> bool {
    autostart_desktop_path().exists()
}

/// True if the currently-running process IS the stable-home copy.
pub fn is_running_from_stable_home() -> bool {
    if let Ok(exe) = std::env::current_exe() {
        exe == stable_exe()
    } else {
        false
    }
}

/// Install the binary to `stable_home()` and create the XDG autostart `.desktop` file.
/// Returns `true` if the binary was (re)copied this call, `false` if the stable copy
/// was already current. Mirrors `AutostartManager.Enable`.
pub fn enable() -> std::io::Result<bool> {
    fs::create_dir_all(stable_home())?;

    let mut copied = false;
    if !is_running_from_stable_home() {
        if let Ok(running) = std::env::current_exe() {
            if needs_refresh(&running, &stable_exe()) {
                fs::copy(&running, stable_exe())?;
                // Make sure it's executable.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mut perms = fs::metadata(stable_exe())?.permissions();
                    perms.set_mode(0o755);
                    fs::set_permissions(stable_exe(), perms)?;
                }
                copied = true;
            }
        }
    }

    create_desktop_file(&stable_exe(), &stable_home())?;
    Ok(copied)
}

/// Remove the `.desktop` file. Leaves the stable-home binary in place so the user
/// can re-enable without a re-copy. No-op if already disabled.
pub fn disable() -> std::io::Result<()> {
    let p = autostart_desktop_path();
    if p.exists() {
        fs::remove_file(&p)?;
    }
    Ok(())
}

fn create_desktop_file(target: &Path, working_dir: &Path) -> std::io::Result<()> {
    let desktop_dir = autostart_desktop_path()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("~/.config/autostart"));
    fs::create_dir_all(&desktop_dir)?;

    let target_str = target.to_string_lossy();
    let working_str = working_dir.to_string_lossy();
    let contents = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=AutoIngest\n\
         GenericName=Photo Importer\n\
         Comment=Tray-resident photo importer for ecommerce sellers\n\
         Exec={target_str}\n\
         Path={working_str}\n\
         Icon=camera-photo\n\
         Terminal=false\n\
         Categories=Graphics;Photography;Utility;\n\
         X-GNOME-Autostart-enabled=true\n\
         StartupNotify=false\n",
        target_str = target_str,
        working_str = working_str,
    );

    let path = autostart_desktop_path();
    fs::write(&path, contents)?;
    Ok(())
}

/// True if the destination doesn't exist or differs from the source by size or
/// write time. Matches the C# `NeedsRefresh` heuristic.
fn needs_refresh(source: &Path, dest: &Path) -> bool {
    if !dest.exists() {
        return true;
    }
    let Ok(s) = fs::metadata(source) else {
        return true;
    };
    let Ok(d) = fs::metadata(dest) else {
        return true;
    };
    if s.len() != d.len() {
        return true;
    }
    use std::time::SystemTime;
    let s_mtime = s.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let d_mtime = d.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    s_mtime > d_mtime + std::time::Duration::from_secs(1)
}
