//! `platform` — Linux-only platform glue.
//!
//! - `autostart`: XDG `~/.config/autostart/*.desktop` (replaces the C# `IShellLinkW` COM)
//! - `open_folder`: `xdg-open` (replaces `explorer.exe`)
//! - `trash`: re-export of the `trash` crate (replaces Recycle Bin)
//! - `single_instance`: lockfile-based single-instance guard

pub mod autostart;
pub mod open_folder;
pub mod pictures;
pub mod trash;
pub mod single_instance;
