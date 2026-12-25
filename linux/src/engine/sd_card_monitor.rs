//! Mass-storage device source: enumerates SD cards and USB sticks that appear as
//! mounted filesystems. Port of `Engine/SDCardMonitor.cs`.
//!
//! Replaces the Win32 `kernel32.GetDriveType` + `GetVolumeInformationW` approach
//! with a `/proc/mounts` poll + `lsblk`/`blkid`/`/sys/class/block/<dev>/` reads for
//! the filesystem UUID (the Linux analog of the Win32 volume serial).
//!
//! Device fingerprint: `MS:{uuid}:{label_upper}`. For media with no UUID (very rare
//! on modern filesystems), a weak fallback `WEAK:{label_upper}:{size_bytes}` is
//! used and the kind is marked `USB-weak` so the UI warns the user.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::engine::device_identity::DeviceIdentity;
use crate::engine::device_importer;
use crate::engine::device_source::IDeviceSource;
use crate::engine::photo_provider::IPhotoProvider;

/// Mass-storage device detector. Polls `/proc/mounts` for mounted filesystems that
/// look like removable media (SD/USB/camera cards), reads the UUID from
/// `/dev/disk/by-uuid/`, and surfaces each as a `DeviceIdentity`.
#[derive(Default)]
pub struct SDCardMonitor;

impl SDCardMonitor {
    pub fn new() -> Self {
        Self
    }
}

impl IDeviceSource for SDCardMonitor {
    fn source_name(&self) -> &'static str {
        "SD/USB"
    }

    fn get_connected_devices(&self) -> Vec<DeviceIdentity> {
        enumerate_removable_mounts()
    }
}

/// Read `/proc/mounts`, filter for likely removable media, and produce a
/// `DeviceIdentity` for each. Never panics — bad parses are skipped.
fn enumerate_removable_mounts() -> Vec<DeviceIdentity> {
    let mounts = match fs::read_to_string("/proc/mounts") {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };

    // System mountpoints we never want to surface as removable media.
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut out: Vec<DeviceIdentity> = Vec::new();

    for line in mounts.lines() {
        let mut parts = line.split_whitespace();
        let device = match parts.next() {
            Some(d) => d.to_string(),
            None => continue,
        };
        let mountpoint_raw = match parts.next() {
            Some(m) => m.to_string(),
            None => continue,
        };
        let fstype = parts.next().unwrap_or("none");

        // Decode mountpoint octal escapes (\040 → space).
        let mountpoint = decode_mount_path(&mountpoint_raw);

        // Skip non-physical filesystems early.
        if !is_relevant_fstype(fstype) {
            continue;
        }

        // Skip system mountpoints.
        if is_system_mountpoint(&mountpoint) {
            continue;
        }

        // Try to identify the device. `/dev/sdX*`, `/dev/mmcblk*p*`, `/dev/nvme*n*p*`,
        // and `/dev/loop*` are all valid; we want removable USB/SD specifically.
        if !looks_like_removable_device(&device) {
            continue;
        }

        // Look up the UUID via `/dev/disk/by-uuid/`.
        let (uuid, label) = read_block_device_identity(&device, &mountpoint);

        let kind = if fstype == "exfat" || fstype == "vfat" || fstype == "msdos" {
            "SD" // FAT-family — typical of camera cards
        } else {
            "USB" // ext4/ntfs/etc on a removable device
        };

        let display_name = if label.is_empty() {
            mountpoint
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("device")
                .to_string()
        } else {
            label.clone()
        };

        // Without a filesystem UUID, fall back to label + device size and mark the
        // kind weak so the UI warns that the id may collide.
        let (id, kind) = if uuid.is_empty() {
            let size = read_block_size(&device).unwrap_or(0);
            (format!("WEAK:{}:{}", label.to_uppercase(), size), "USB-weak")
        } else {
            (format!("MS:{}:{}", uuid.to_uppercase(), label.to_uppercase()), kind)
        };
        if seen_ids.insert(id.clone()) {
            out.push(build_identity(&id, &display_name, kind, &mountpoint));
        }
    }

    out
}

fn build_identity(id: &str, name: &str, kind: &str, mountpoint: &Path) -> DeviceIdentity {
    DeviceIdentity {
        id: id.to_string(),
        display_name: name.to_string(),
        kind: kind.to_string(),
        photos: Arc::new(MassStoragePhotoProvider {
            root: mountpoint.to_path_buf(),
        }),
    }
}

/// Photo provider for a mounted filesystem root. Enumerates via the shared
/// mass-storage discovery logic; removal is `fs::remove_file` (the importer has
/// already copied the file to its destination before calling this).
struct MassStoragePhotoProvider {
    root: PathBuf,
}

impl IPhotoProvider for MassStoragePhotoProvider {
    fn enumerate_photos(&self) -> Vec<PathBuf> {
        device_importer::find_photos_on_root(&self.root)
    }

    fn remove_source(&self, path: &Path) -> bool {
        fs::remove_file(path).is_ok()
    }
}

/// Read the filesystem UUID and label for a block device. Uses `/dev/disk/by-uuid/`
/// symlinks (kernel-maintained) and `lsblk`/`blkid` as a fallback for the label.
fn read_block_device_identity(device: &str, mountpoint: &Path) -> (String, String) {
    let uuid = read_uuid_via_dev_disk(device).unwrap_or_default();
    let label = read_label(mountpoint, device).unwrap_or_default();
    (uuid, label)
}

/// Look up the UUID by scanning `/dev/disk/by-uuid/` for a symlink pointing back at
/// `device`. Returns `Some(uuid)` on hit.
fn read_uuid_via_dev_disk(device: &str) -> Option<String> {
    let dev_name = Path::new(device).file_name()?.to_str()?;
    let entries = fs::read_dir("/dev/disk/by-uuid/").ok()?;
    for entry in entries.flatten() {
        if let Ok(target) = fs::read_link(entry.path()) {
            let target_name = target
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            if target_name == dev_name {
                return entry.file_name().to_str().map(|s| s.to_string());
            }
        }
    }
    None
}

/// Read the filesystem label via `lsblk` (most reliable across filesystems).
fn read_label(mountpoint: &Path, device: &str) -> Option<String> {
    // First try /dev/disk/by-label/ (same trick as by-uuid).
    let dev_name = Path::new(device).file_name()?.to_str()?;
    let entries = fs::read_dir("/dev/disk/by-label/").ok()?;
    for entry in entries.flatten() {
        if let Ok(target) = fs::read_link(entry.path()) {
            let target_name = target.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if target_name == dev_name {
                return entry.file_name().to_str().map(|s| s.to_string());
            }
        }
    }
    // Fall back to the mountpoint's basename — a poor label, but better than empty.
    mountpoint.file_name()?.to_str().map(|s| s.to_string())
}

/// Read total device size in bytes from `/sys/class/block/<dev>/size`.
fn read_block_size(device: &str) -> Option<u64> {
    let dev_name = Path::new(device).file_name()?.to_str()?;
    // Strip partition suffix to get the parent block device.
    let parent = strip_partition_suffix(dev_name);
    let sys_path = format!("/sys/class/block/{}/size", parent);
    let s = fs::read_to_string(&sys_path).ok()?;
    let sectors: u64 = s.trim().parse().ok()?;
    Some(sectors * 512) // standard sector size
}

/// Strip a partition suffix (`sda1` → `sda`, `mmcblk0p1` → `mmcblk0`, `nvme0n1p3` → `nvme0n1`).
fn strip_partition_suffix(dev: &str) -> String {
    // nvme and mmcblk use `p<digit>` to separate; sd uses just `<digit>`.
    if let Some(idx) = dev.rfind('p') {
        let after = &dev[idx + 1..];
        if !after.is_empty() && after.chars().all(|c| c.is_ascii_digit()) {
            // Check the prefix is mmcblk or nvme
            if dev.starts_with("nvme") || dev.starts_with("mmcblk") {
                return dev[..idx].to_string();
            }
        }
    }
    // Strip trailing digits for sd-style names.
    let mut end = dev.len();
    while end > 0 && dev.as_bytes()[end - 1].is_ascii_digit() {
        end -= 1;
    }
    dev[..end].to_string()
}

/// True if `fstype` is one we care about for media import.
fn is_relevant_fstype(fstype: &str) -> bool {
    matches!(
        fstype,
        "vfat"
            | "exfat"
            | "msdos"
            | "ntfs"
            | "ext4"
            | "ext3"
            | "ext2"
            | "hfsplus"
            | "fuseblk"
    )
}

/// True if the mountpoint is a system path we should never treat as removable media.
fn is_system_mountpoint(path: &Path) -> bool {
    let s = path.to_string_lossy();
    if s == "/" || s == "/boot" || s == "/boot/efi" || s == "/home" || s == "/var" {
        return true;
    }
    // Snap/docker/containerd mounts
    if s.starts_with("/var/lib/docker")
        || s.starts_with("/var/lib/containers")
        || s.starts_with("/snap/")
        || s.starts_with("/var/snap/")
    {
        return true;
    }
    // GVfs MTP mounts — those belong to the MTP source
    if s.contains("/gvfs/mtp:") || s.contains("/gvfs/gphoto") {
        return true;
    }
    false
}

/// True if `device` is removable media: an SD card, or a disk on a USB bus or
/// flagged removable. Internal SATA/NVMe disks and eMMC are never offered, so a
/// mounted data disk cannot be mistaken for a camera card.
fn looks_like_removable_device(device: &str) -> bool {
    let Some(dev_name) = Path::new(device).file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let parent = strip_partition_suffix(dev_name);
    let sys = Path::new("/sys/class/block").join(&parent);
    if parent.starts_with("mmcblk") {
        is_sd_card(&sys)
    } else if parent.starts_with("sd") || parent.starts_with("nvme") {
        sysfs_flag(&sys.join("removable")) || is_on_usb(&sys)
    } else {
        false
    }
}

/// `/sys/class/block/<dev>/removable` reads `1`.
fn sysfs_flag(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|s| s.trim() == "1")
}

/// The block device hangs off a USB controller (card readers, sticks, enclosures).
fn is_on_usb(sys: &Path) -> bool {
    fs::canonicalize(sys)
        .is_ok_and(|resolved| resolved.components().any(|c| c.as_os_str().to_str().is_some_and(|s| s.starts_with("usb"))))
}

/// An MMC block device that is an SD card. Soldered eMMC reports type `MMC`.
fn is_sd_card(sys: &Path) -> bool {
    fs::read_to_string(sys.join("device/type")).is_ok_and(|t| t.trim() == "SD")
}

/// Decode octal escapes (\040 etc) in /proc/mounts paths.
fn decode_mount_path(s: &str) -> PathBuf {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_partition_sd() {
        assert_eq!(strip_partition_suffix("sda1"), "sda");
        assert_eq!(strip_partition_suffix("sdb3"), "sdb");
    }

    #[test]
    fn strip_partition_mmcblk() {
        assert_eq!(strip_partition_suffix("mmcblk0p1"), "mmcblk0");
        assert_eq!(strip_partition_suffix("mmcblk1p2"), "mmcblk1");
    }

    #[test]
    fn strip_partition_nvme() {
        assert_eq!(strip_partition_suffix("nvme0n1p3"), "nvme0n1");
    }

    #[test]
    fn decode_mount_path_space() {
        let p = decode_mount_path("/run/media/user/My\\040Card");
        assert_eq!(p.to_str().unwrap(), "/run/media/user/My Card");
    }
}
