//! `core` — portable layer: config schema, device registry, rolling file log.
//!
//! All modules here are pure Rust (no platform I/O beyond `std::fs`) and mirror the
//! corresponding C# classes in `AutoIngest/Core/`. The JSON config schema is identical
//! to `ConfigManager.cs` so a config moved between Win and Linux just works.

pub mod config;
pub mod device_registry;
pub mod logger;
