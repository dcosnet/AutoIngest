//! Import destination root. Port of `Environment.SpecialFolder.MyPictures`.

use std::path::PathBuf;

/// The XDG Pictures folder, or `$HOME/Pictures` when no user-dirs entry names one.
/// `None` only when there is no home folder at all.
pub fn pictures_dir() -> Option<PathBuf> {
    dirs::picture_dir().or_else(|| dirs::home_dir().map(|home| home.join("Pictures")))
}
