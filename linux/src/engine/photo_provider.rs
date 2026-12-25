//! Trait abstraction over "how do I list and remove photos on this device". Port of
//! `IPhotoProvider.cs`.
//!
//! Lets the import pipeline stay identical for mass-storage devices (SD/USB, where
//! photos are plain files and removal is `fs::remove_file`) and MTP phones (where
//! photos live behind a library API and removal is `LIBMTP_Delete_Object`). The
//! pipeline never touches the device directly; it enumerates via
//! [`enumerate_photos`] and reclaims source space via [`remove_source`].

use std::path::{Path, PathBuf};

pub trait IPhotoProvider: Send + Sync {
    /// Returns absolute local filesystem paths of every photo to import. For MTP
    /// devices the implementer is responsible for any staging copy to a temp path;
    /// the pipeline only ever sees local paths it can open.
    fn enumerate_photos(&self) -> Vec<PathBuf>;

    /// Reclaims the source copy of a file after it has been verified at the
    /// destination. For mass storage this is `fs::remove_file` (or `fs::rename`,
    /// when the importer chooses to move rather than convert). For MTP it deletes
    /// the object via libmtp, or — for phones with delete-from-phone off — only
    /// the staged temp copy.
    ///
    /// Returns `true` if the device-side original was actually removed; `false`
    /// if it was kept (delete-from-phone off) or the removal failed. Callers use
    /// the return value to log accurately rather than claiming "removed" on failure.
    fn remove_source(&self, path: &Path) -> bool;
}
