//! Device-agnostic import pipeline. Port of `Engine/DeviceImporter.cs`.
//!
//! Given any connected device (mass storage or MTP phone) it:
//!   1. Enumerates photos via the device's `IPhotoProvider`.
//!   2. Moves JPGs straight to `~/Pictures/<today>/`, converts everything else via
//!      ImageMagick, then removes the source via the provider.
//!   3. Applies the same-day dupe rules (size then SHA-256) scoped to today's folder.
//!
//! The pipeline never touches the device directly — all enumeration and source
//! removal go through `IPhotoProvider`, so mass storage (`fs::rename`/`fs::remove_file`)
//! and MTP (libmtp copy-to-temp / `LIBMTP_Delete_Object`) share this exact code path.

use chrono::Local;
use crossbeam_channel::{SendError, Sender};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

use crate::core::config::AppConfig;
use crate::engine::device_identity::DeviceIdentity;
use crate::engine::image_converter;
use crate::engine::import_coordinator::CoordinatorEvent;
use crate::engine::photo_provider::IPhotoProvider;
use crate::util::file_size;

/// Events the importer raises as it goes, the counterpart of the C# .NET events:
/// `(message, hex_color)`, `(current, total, filename)` and so on.
pub struct ImportEvents {
    pub drive_found: Relay<(String, String)>,         // (device_id, label)
    pub import_progress: Relay<(usize, usize, String)>, // (current, total, filename)
    pub import_error: Relay<String>,
    pub log_message: Relay<(String, String)>,         // (message, hex_color)
}

impl ImportEvents {
    /// All four streams feed one channel, so the UI sees events in the order the
    /// importer raised them.
    pub fn new(tx: Sender<CoordinatorEvent>) -> Self {
        Self {
            drive_found: Relay::new(tx.clone(), |(id, label)| CoordinatorEvent::DriveFound(id, label)),
            import_progress: Relay::new(tx.clone(), |(n, total, name)| {
                CoordinatorEvent::ImportProgress(n, total, name)
            }),
            import_error: Relay::new(tx.clone(), CoordinatorEvent::ImportError),
            log_message: Relay::new(tx, |(msg, color)| CoordinatorEvent::LogMessage(msg, color)),
        }
    }
}

/// One importer event stream, wrapped into a `CoordinatorEvent` on send.
pub struct Relay<T> {
    tx: Sender<CoordinatorEvent>,
    wrap: fn(T) -> CoordinatorEvent,
}

impl<T> Relay<T> {
    fn new(tx: Sender<CoordinatorEvent>, wrap: fn(T) -> CoordinatorEvent) -> Self {
        Self { tx, wrap }
    }

    pub fn send(&self, value: T) -> Result<(), SendError<CoordinatorEvent>> {
        self.tx.send((self.wrap)(value))
    }
}

/// Result of a completed import. Matches the C# `(moved, converted, total, sizeStr, destFolder)`.
pub struct ImportResult {
    /// Photos the device offered; 0 means nothing was found and no import ran.
    pub found: usize,
    pub moved: usize,
    pub converted: usize,
    pub total: usize,
    pub size_str: String,
    pub dest_folder: PathBuf,
}

/// Mass-storage photo discovery, shared with the SD/USB source. Probes a mount root
/// for photos: DCIM/Pictures first, then root files, then a bounded recursive scan.
/// Skips system folders and hidden/prefixed names. Port of `FindPhotosOnRoot`.
pub fn find_photos_on_root(root: &Path) -> Vec<PathBuf> {
    let mut seen: HashSet<PathBuf> = HashSet::new();

    // DCIM probes (depth 10): the standard camera-card folder layouts.
    let mut dcim_results = Vec::new();
    for probe in DCIM_PROBES {
        let p = root.join(probe);
        if p.is_dir() {
            for f in scan_folder(&p, 10) {
                if seen.insert(f.clone()) {
                    dcim_results.push(f);
                }
            }
        }
    }
    if !dcim_results.is_empty() {
        return dcim_results;
    }

    // Root files: take image files at the root.
    let mut root_results = Vec::new();
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if seen.insert(p.clone()) && is_image_file(&p) {
                root_results.push(p);
            }
        }
    }
    if !root_results.is_empty() {
        return root_results;
    }

    // Last resort: bounded recursive scan.
    let mut out = Vec::new();
    for f in scan_folder(root, 3) {
        if seen.insert(f.clone()) {
            out.push(f);
        }
    }
    out
}

/// Folders we never descend into when scanning a card.
const SKIP_FOLDERS: &[&str] = &[
    "System Volume Information",
    "$RECYCLE.BIN",
    "Windows",
    "Program Files",
    "Program Files (x86)",
    "ProgramData",
    "AppData",
    "Recovery",
    // Linux analogs:
    ".Trash-1000",
    ".Trash",
    "lost+found",
];

const SKIP_PREFIXES: &[&str] = &[".", "$", "~"];

const DCIM_PROBES: &[&str] = &["DCIM", "Pictures", "photos", "PICTURES"];

/// Image extensions recognized. Matches `DeviceImporter.IMAGE_EXTENSIONS` exactly.
pub const IMAGE_EXTENSIONS: &[&str] = &[
    ".jpg", ".jpeg", ".png", ".gif", ".bmp", ".tiff", ".tif", ".webp", ".raw", ".cr2", ".cr3",
    ".nef", ".arw", ".dng", ".orf", ".rw2", ".gpr", ".pef", ".srw", ".srf", ".sr2", ".raf",
    ".heic", ".heif", ".ico", ".ppm", ".pgm", ".pbm", ".svg",
];

/// True if `path`'s extension is one we recognize as an image.
pub fn is_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(is_image_extension)
}

/// True if `name` (a bare file name, as a phone reports it) ends in an image extension.
pub fn is_image_name(name: &str) -> bool {
    is_image_file(Path::new(name))
}

/// `ext` is an extension without the dot, as `Path::extension` returns it.
fn is_image_extension(ext: &str) -> bool {
    IMAGE_EXTENSIONS
        .iter()
        .any(|e| e[1..].eq_ignore_ascii_case(ext))
}

/// What happened to one source file.
enum FileOutcome {
    /// Written to the destination folder; carries the bytes written.
    Written(u64),
    /// Identical to a file already imported today; nothing written.
    Duplicate,
}

fn scan_folder(folder: &Path, max_depth: i32) -> Vec<PathBuf> {
    let mut results = Vec::new();
    scan_recursive(folder, max_depth, 0, &mut results);
    results
}

fn scan_recursive(dir: &Path, max_depth: i32, depth: i32, results: &mut Vec<PathBuf>) {
    if depth > max_depth {
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = match path.file_name().and_then(|n| n.to_str()) {
            Some(s) => s.to_string(),
            None => continue,
        };

        if path.is_dir() {
            if SKIP_FOLDERS.iter().any(|f| f.eq_ignore_ascii_case(&file_name)) {
                continue;
            }
            if SKIP_PREFIXES.iter().any(|p| file_name.starts_with(p)) {
                continue;
            }
            scan_recursive(&path, max_depth, depth + 1, results);
        } else {
            if SKIP_PREFIXES.iter().any(|p| file_name.starts_with(p)) {
                continue;
            }
            if is_image_file(&path) {
                results.push(path);
            }
        }
    }
}

/// Imports all photos from `device` into `~/Pictures/<today>/`.
///
/// Raises events as it goes (see [`ImportEvents`]). Safe to call on any device
/// whose `IPhotoProvider` can enumerate.
pub fn import(device: &DeviceIdentity, config: &AppConfig, events: &ImportEvents) -> ImportResult {
    match crate::platform::pictures::pictures_dir() {
        Some(base) => import_into(device, config, events, &base),
        None => {
            let _ = events
                .import_error
                .send("No home folder, so there is no Pictures folder to import into.".to_string());
            ImportResult {
                found: 0,
                moved: 0,
                converted: 0,
                total: 0,
                size_str: String::new(),
                dest_folder: PathBuf::new(),
            }
        }
    }
}

/// `import` with an explicit base folder; the dated folder is created inside it.
pub fn import_into(
    device: &DeviceIdentity,
    config: &AppConfig,
    events: &ImportEvents,
    photos_base: &Path,
) -> ImportResult {
    let photos = device.photos.enumerate_photos();
    if photos.is_empty() {
        return ImportResult {
            found: 0,
            moved: 0,
            converted: 0,
            total: 0,
            size_str: String::new(),
            dest_folder: PathBuf::new(),
        };
    }

    let today = Local::now().format("%Y-%m-%d").to_string();
    let dest_folder = photos_base.join(&today);
    if let Err(e) = fs::create_dir_all(&dest_folder) {
        let _ = events
            .import_error
            .send(format!("Cannot create {}: {}", dest_folder.display(), e));
        return ImportResult {
            found: photos.len(),
            moved: 0,
            converted: 0,
            total: 0,
            size_str: String::new(),
            dest_folder,
        };
    }

    let _ = events.drive_found.send((
        device.id.clone(),
        format!("{} photos found on {}", photos.len(), device.display_name),
    ));

    let mut moved = 0usize;
    let mut converted = 0usize;
    let mut skipped = 0usize;
    let mut total_bytes = 0u64;

    for (idx, src) in photos.iter().enumerate() {
        let filename = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("<unknown>")
            .to_string();
        let _ = events
            .import_progress
            .send((idx + 1, photos.len(), filename.clone()));

        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();

        let is_jpeg = ext == "jpg" || ext == "jpeg";
        let outcome = if is_jpeg {
            move_jpeg(src, &dest_folder, &filename, device.photos.as_ref(), events)
        } else {
            convert_non_jpeg(src, &dest_folder, &filename, device.photos.as_ref(), config, events)
        };
        match (outcome, is_jpeg) {
            (Ok(FileOutcome::Written(bytes)), true) => {
                moved += 1;
                total_bytes += bytes;
            }
            (Ok(FileOutcome::Written(bytes)), false) => {
                converted += 1;
                total_bytes += bytes;
            }
            (Ok(FileOutcome::Duplicate), _) => skipped += 1,
            (Err(msg), _) => {
                let _ = events
                    .log_message
                    .send((format!("{}: {}", filename, msg), "#f85149".to_string()));
                let _ = events.import_error.send(format!("{}: {}", filename, msg));
            }
        }
    }

    if skipped > 0 {
        let _ = events.log_message.send((
            format!("Skipped {} duplicate file(s) already imported today.", skipped),
            "#8b949e".to_string(),
        ));
    }

    ImportResult {
        found: photos.len(),
        moved,
        converted,
        total: moved + converted,
        size_str: file_size::format(total_bytes),
        dest_folder,
    }
}

/// Move a JPG, or skip it when today's folder already holds an identical file.
fn move_jpeg(
    src: &Path,
    dest_folder: &Path,
    filename: &str,
    provider: &dyn IPhotoProvider,
    events: &ImportEvents,
) -> Result<FileOutcome, String> {
    let dest_path = resolve_dest_path(dest_folder, filename, src);
    let dest_path = match dest_path {
        Some(p) => p,
        None => {
            // Duplicate of an already-imported file today — skip but still reclaim
            // any staged temp copy (MTP) so it doesn't leak.
            let _ = events.log_message.send((
                format!(
                    "Skipped (duplicate of file already imported today): {}",
                    filename
                ),
                "#8b949e".to_string(),
            ));
            provider.remove_source(src);
            return Ok(FileOutcome::Duplicate);
        }
    };

    let src_len = fs::metadata(src).map_err(|e| e.to_string())?.len();

    // Copy without overwrite. `copy_no_clobber` re-resolves on collision.
    let final_path = copy_no_clobber(src, dest_folder, dest_path)?;

    // Verify size before removing source.
    let dst_len = match fs::metadata(&final_path) {
        Ok(m) => m.len(),
        Err(e) => {
            let _ = fs::remove_file(&final_path);
            return Err(format!("move verification failed: {}", e));
        }
    };
    if dst_len != src_len {
        let _ = fs::remove_file(&final_path);
        return Err("move verification failed (size mismatch)".to_string());
    }

    provider.remove_source(src);

    let log_msg = if final_path.file_name() == src.file_name() {
        format!("Moved: {}", filename)
    } else {
        format!(
            "Moved: {} -> {} (name in use today)",
            filename,
            final_path.file_name().and_then(|n| n.to_str()).unwrap_or("?")
        )
    };
    let _ = events
        .log_message
        .send((log_msg, "#3fb950".to_string()));

    Ok(FileOutcome::Written(src_len))
}

/// Convert a non-JPG image to JPG, then delete the source.
fn convert_non_jpeg(
    src: &Path,
    dest_folder: &Path,
    filename: &str,
    provider: &dyn IPhotoProvider,
    config: &AppConfig,
    events: &ImportEvents,
) -> Result<FileOutcome, String> {
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "no file stem".to_string())?;
    let dest_name = format!("{}.jpg", stem);
    let dest_path = resolve_dest_path(dest_folder, &dest_name, src);
    let dest_path = match dest_path {
        Some(p) => p,
        None => {
            let _ = events.log_message.send((
                format!(
                    "Skipped (duplicate output already imported today): {}",
                    filename
                ),
                "#8b949e".to_string(),
            ));
            provider.remove_source(src);
            return Ok(FileOutcome::Duplicate);
        }
    };

    let src_len = fs::metadata(src).map_err(|e| e.to_string())?.len();

    // Convert. On failure, clean up any partial output and re-throw.
    if let Err(e) = image_converter::convert_to_jpg(
        src,
        &dest_path,
        config.jpg_quality,
        config.auto_orient,
        config.strip_exif,
        &config.branding,
    ) {
        let _ = fs::remove_file(&dest_path);
        return Err(e);
    }

    // Verify size > 0.
    let size = match fs::metadata(&dest_path) {
        Ok(m) => m.len(),
        Err(e) => {
            let _ = fs::remove_file(&dest_path);
            return Err(format!("conversion output stat failed: {}", e));
        }
    };
    if size == 0 {
        let _ = fs::remove_file(&dest_path);
        return Err("conversion produced an empty file".to_string());
    }

    // Stronger verify: re-decode the output.
    if !image_converter::can_read(&dest_path) {
        let _ = fs::remove_file(&dest_path);
        return Err("conversion output failed to decode (corrupt result)".to_string());
    }

    let removed = provider.remove_source(src);
    let log_msg = if removed {
        format!(
            "Converted: {} -> JPG ({:.1} KB) [src {:.0} KB removed]",
            filename,
            size as f64 / 1024.0,
            src_len as f64 / 1024.0
        )
    } else {
        format!(
            "Converted: {} -> JPG ({:.1} KB) [src kept: {:.0} KB]",
            filename,
            size as f64 / 1024.0,
            src_len as f64 / 1024.0
        )
    };
    let color = if removed { "#58a6ff" } else { "#d29922" };
    let _ = events.log_message.send((log_msg, color.to_string()));

    Ok(FileOutcome::Written(size))
}

/// Resolve a destination path inside `dest_folder` for a file that wants to be named
/// `desired_name`. Dupe rules (scoped to TODAY'S folder only):
///   - No existing file with the desired name  → use the desired name.
///   - Existing file, different size           → not a dupe; rename with a suffix.
///   - Existing file, same size, same hash      → genuine duplicate; return `None`.
///   - Existing file, same size, different hash → not a dupe; rename with a suffix.
fn resolve_dest_path(dest_folder: &Path, desired_name: &str, source_file: &Path) -> Option<PathBuf> {
    let desired = dest_folder.join(desired_name);
    if !desired.exists() {
        return Some(desired);
    }
    let src_len = fs::metadata(source_file).map(|m| m.len()).unwrap_or(0);
    let dst_len = fs::metadata(&desired).map(|m| m.len()).unwrap_or(0);
    if src_len != dst_len {
        return Some(make_unique_path(dest_folder, desired_name));
    }
    if files_equal(source_file, &desired) {
        return None;
    }
    Some(make_unique_path(dest_folder, desired_name))
}

fn files_equal(a: &Path, b: &Path) -> bool {
    let (Ok(fa), Ok(fb)) = (fs::File::open(a), fs::File::open(b)) else {
        return false;
    };
    let mut ha = Sha256::new();
    let mut hb = Sha256::new();
    let mut reader_a = std::io::BufReader::new(fa);
    let mut reader_b = std::io::BufReader::new(fb);
    let mut buf = [0u8; 8192];
    loop {
        use std::io::Read;
        let na = match reader_a.read(&mut buf) {
            Ok(n) => n,
            Err(_) => return false,
        };
        ha.update(&buf[..na]);
        let nb = match reader_b.read(&mut buf) {
            Ok(n) => n,
            Err(_) => return false,
        };
        hb.update(&buf[..nb]);
        if na == 0 && nb == 0 {
            break;
        }
    }
    ha.finalize() == hb.finalize()
}

fn make_unique_path(folder: &Path, desired_name: &str) -> PathBuf {
    let path = folder.join(desired_name);
    if !path.exists() {
        return path;
    }
    let stem = Path::new(desired_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = Path::new(desired_name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    for n in 1..=crate::consts::MAX_COLLISION_SUFFIX {
        let p = if ext.is_empty() {
            folder.join(format!("{}_{}", stem, n))
        } else {
            folder.join(format!("{}_{}.{}", stem, n, ext))
        };
        if !p.exists() {
            return p;
        }
    }
    // Fallback: GUID-named file. Matches the C# `_{Guid:N}` pattern.
    let p = if ext.is_empty() {
        folder.join(format!("{}_{}", stem, Uuid::new_v4().simple()))
    } else {
        folder.join(format!("{}_{}.{}", stem, Uuid::new_v4().simple(), ext))
    };
    p
}

/// Copy without overwrite: the destination is opened with `create_new`, so a file
/// another process created after `resolve_dest_path` is never replaced. On that
/// collision the name is resolved again, up to `MAX_COPY_COLLISION_RETRIES` times.
/// Returns the destination path used.
fn copy_no_clobber(src: &Path, dest_folder: &Path, mut dest_path: PathBuf) -> Result<PathBuf, String> {
    for _ in 0..crate::consts::MAX_COPY_COLLISION_RETRIES {
        let mut out = match fs::OpenOptions::new().write(true).create_new(true).open(&dest_path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let name = dest_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file")
                    .to_string();
                dest_path = make_unique_path(dest_folder, &name);
                continue;
            }
            Err(e) => return Err(format!("copy failed: {}", e)),
        };
        let copied = fs::File::open(src).and_then(|mut input| std::io::copy(&mut input, &mut out));
        let synced = copied.and_then(|n| out.sync_all().map(|_| n));
        if let Err(e) = synced {
            drop(out);
            let _ = fs::remove_file(&dest_path);
            return Err(format!("copy failed: {}", e));
        }
        return Ok(dest_path);
    }
    Err("copy exceeded collision retries".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::import_coordinator::CoordinatorEvent;
    use std::sync::{Arc, Mutex};

    /// Scratch folder under the system temp dir, removed on drop.
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("autoingest-test-{}-{}", tag, Uuid::new_v4().simple()));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Test double: offers fixed files and records which ones were removed.
    struct Files {
        paths: Vec<PathBuf>,
        removed: Mutex<Vec<PathBuf>>,
    }
    impl IPhotoProvider for Files {
        fn enumerate_photos(&self) -> Vec<PathBuf> {
            self.paths.clone()
        }
        fn remove_source(&self, path: &Path) -> bool {
            self.removed.lock().unwrap().push(path.to_path_buf());
            true
        }
    }

    #[test]
    fn image_names_match_with_and_without_case() {
        assert!(is_image_file(Path::new("/media/card/DCIM/IMG_0001.JPG")));
        assert!(is_image_file(Path::new("a.cr3")));
        assert!(is_image_name("photo.HEIC"));
        assert!(!is_image_name("notes.txt"));
        assert!(!is_image_name("jpg"));
        assert!(!is_image_name(".jpg.part"));
    }

    #[test]
    fn find_photos_reads_dcim() {
        let card = Scratch::new("card");
        let dcim = card.0.join("DCIM/100CANON");
        fs::create_dir_all(&dcim).unwrap();
        fs::write(dcim.join("IMG_0001.JPG"), b"x").unwrap();
        fs::write(dcim.join("IMG_0002.CR3"), b"y").unwrap();
        fs::write(dcim.join("readme.txt"), b"z").unwrap();
        let mut found = find_photos_on_root(&card.0);
        found.sort();
        assert_eq!(found, vec![dcim.join("IMG_0001.JPG"), dcim.join("IMG_0002.CR3")]);
    }

    #[test]
    fn copy_never_replaces_an_existing_file() {
        let dir = Scratch::new("copy");
        let src = dir.0.join("src.jpg");
        let taken = dir.0.join("IMG.jpg");
        fs::write(&src, b"new").unwrap();
        fs::write(&taken, b"old").unwrap();
        let used = copy_no_clobber(&src, &dir.0, taken.clone()).unwrap();
        assert_ne!(used, taken);
        assert_eq!(fs::read(&taken).unwrap(), b"old");
        assert_eq!(fs::read(&used).unwrap(), b"new");
    }

    #[test]
    fn duplicates_are_skipped_not_counted_as_moved() {
        let card = Scratch::new("dup-card");
        let pictures = Scratch::new("dup-pictures");
        let a = card.0.join("IMG_0001.JPG");
        let b = card.0.join("IMG_0002.JPG");
        fs::write(&a, b"first photo").unwrap();
        fs::write(&b, b"second photo").unwrap();

        // Today's folder already holds an identical IMG_0001.JPG.
        let today = pictures.0.join(Local::now().format("%Y-%m-%d").to_string());
        fs::create_dir_all(&today).unwrap();
        fs::write(today.join("IMG_0001.JPG"), b"first photo").unwrap();

        let provider = Arc::new(Files {
            paths: vec![a.clone(), b.clone()],
            removed: Mutex::new(Vec::new()),
        });
        let device = DeviceIdentity {
            id: "MS:TEST:CARD".to_string(),
            display_name: "Test card".to_string(),
            kind: "SD".to_string(),
            photos: provider.clone(),
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let result = import_into(&device, &AppConfig::default(), &ImportEvents::new(tx), &pictures.0);

        assert_eq!(result.found, 2);
        assert_eq!(result.moved, 1);
        assert_eq!(result.total, 1);
        assert_eq!(fs::read(today.join("IMG_0002.JPG")).unwrap(), b"second photo");
        // Both sources are released: the duplicate is already safe at home.
        assert_eq!(provider.removed.lock().unwrap().len(), 2);
        let logs: Vec<String> = rx
            .try_iter()
            .filter_map(|e| match e {
                CoordinatorEvent::LogMessage(m, _) => Some(m),
                _ => None,
            })
            .collect();
        assert!(logs.iter().any(|m| m.starts_with("Skipped 1 duplicate")), "{:?}", logs);
    }
}
