//! `engine`: domain logic.
//!
//! Mirrors `AutoIngest/Engine/`. Most files are pure-Rust ports (traits, importer,
//! coordinator, branding renderer, image converter, retention policy). Two are
//! platform-coupled and live behind Linux-native implementations:
//!
//!  - `sd_card_monitor`: reads `/proc/mounts` and sysfs instead of `kernel32`;
//!    only removable media (SD cards, USB disks) is offered
//!  - `mtp_device_source`: uses libmtp via runtime `dlopen` (falls back to GVfs)

pub mod access_time;
pub mod branding_renderer;
pub mod device_identity;
pub mod device_importer;
pub mod device_source;
pub mod exif;
pub mod folder_retention;
pub mod image_converter;
pub mod import_coordinator;
pub mod magick_ffi;
pub mod mtp_device_source;
pub mod photo_provider;
pub mod sd_card_monitor;
