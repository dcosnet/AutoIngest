//! In-memory view of the opt-in device registry persisted in `AppConfig`. Direct port
//! of `Core/DeviceRegistry.cs`. Only devices whose `DeviceIdentity::id` matches an
//! entry here are imported automatically; everything else is prompted or skipped per
//! `AppConfig::prompt_on_unknown`.

use crate::core::config::{AppConfig, RegisteredDevice};
use chrono::Utc;

/// Borrows an `AppConfig` mutably. The C# version reads/writes the live `AppConfig`
/// directly; we mirror that pattern: the caller owns the `AppConfig`, and this struct
/// holds a `&mut` so registry mutations land on the same in-memory object the UI is
/// displaying. `save()` writes the whole config to disk.
pub struct DeviceRegistry<'a> {
    config: &'a mut AppConfig,
}

impl<'a> DeviceRegistry<'a> {
    pub fn new(config: &'a mut AppConfig) -> Self {
        Self { config }
    }

    /// True if a device with this fingerprint has been registered. Case-insensitive
    /// (matches the C# `OrdinalIgnoreCase` comparison) so `MS:AB12CD34:CANON EOS`
    /// and `ms:ab12cd34:CANON EOS` collide as intended.
    pub fn is_registered(&self, device_id: &str) -> bool {
        self.config
            .devices
            .iter()
            .any(|d| d.id.eq_ignore_ascii_case(device_id))
    }

    /// Returns a reference to the registered device with this id, if any.
    pub fn find(&self, device_id: &str) -> Option<&RegisteredDevice> {
        self.config
            .devices
            .iter()
            .find(|d| d.id.eq_ignore_ascii_case(device_id))
    }

    /// Registers a device. No-op if already present (updates name/kind if changed),
    /// matching the C# behavior. Note: we can't mutate through `find()` because it
    /// borrows immutably; we re-scan here instead.
    pub fn register(&mut self, id: &str, name: &str, kind: &str) {
        if let Some(d) = self
            .config
            .devices
            .iter_mut()
            .find(|d| d.id.eq_ignore_ascii_case(id))
        {
            d.name = name.to_string();
            d.kind = kind.to_string();
            return;
        }
        self.config.devices.push(RegisteredDevice {
            id: id.to_string(),
            name: name.to_string(),
            kind: kind.to_string(),
            added_utc: Utc::now(),
        });
    }

    /// Remove a device by id. Returns true if it was registered (and is now gone).
    pub fn remove(&mut self, device_id: &str) -> bool {
        let before = self.config.devices.len();
        self.config
            .devices
            .retain(|d| !d.id.eq_ignore_ascii_case(device_id));
        self.config.devices.len() != before
    }

    /// Read-only view of all registered devices.
    pub fn all(&self) -> &[RegisteredDevice] {
        &self.config.devices
    }

    /// Persist the parent config to disk.
    pub fn save(&self) {
        crate::core::config::save_config(self.config);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_and_find() {
        let mut cfg = AppConfig::default();
        let mut reg = DeviceRegistry::new(&mut cfg);

        assert!(!reg.is_registered("MS:AB12CD34:CANON"));
        reg.register("MS:AB12CD34:CANON", "Canon EOS", "SD");
        assert!(reg.is_registered("MS:AB12CD34:CANON"));

        // Case-insensitive.
        assert!(reg.is_registered("ms:ab12cd34:canon"));

        // Re-registering with a new name updates the existing entry, doesn't add.
        reg.register("MS:AB12CD34:CANON", "Canon EOS R5", "SD");
        assert_eq!(cfg.devices.len(), 1);
        assert_eq!(cfg.devices[0].name, "Canon EOS R5");
    }

    #[test]
    fn remove_round_trip() {
        let mut cfg = AppConfig::default();
        let mut reg = DeviceRegistry::new(&mut cfg);
        reg.register("MS:AB12CD34:CANON", "Canon", "SD");
        assert!(reg.remove("ms:ab12cd34:canon"));
        assert!(!reg.remove("ms:ab12cd34:canon"));
        assert!(cfg.devices.is_empty());
    }
}
