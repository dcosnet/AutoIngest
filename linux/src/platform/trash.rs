//! Trash (FreeDesktop recycle bin) — re-export of the `trash` crate.
//!
//! The Windows build uses `Microsoft.VisualBasic.FileIO.FileSystem.DeleteDirectory`
//! with `RecycleOption.SendToRecycleBin`; this is the Linux analog. Both implement
//! the FreeDesktop Trash spec (`~/.local/share/Trash/files/` + `info/`), so files
//! deleted here are recoverable from the file manager's trash bin.

pub use trash::{delete, Error, TrashItem};
