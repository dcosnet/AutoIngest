//! Trait definition for a source of connected devices. Port of `IDeviceSource.cs`.
//!
//! The mass-storage source (`sd_card_monitor`) enumerates mounted SD/USB block
//! devices; the MTP source (`mtp_device_source`) enumerates portable devices
//! (phones, PTP cameras). The import coordinator polls every registered source
//! each tick and imports from any device that passes the registry filter.

use crate::engine::device_identity::DeviceIdentity;

pub trait IDeviceSource: Send + Sync {
    /// Snapshot of devices currently visible to this source. Returning an empty
    /// Vec means "no devices this tick" — never panics, never blocks indefinitely.
    fn get_connected_devices(&self) -> Vec<DeviceIdentity>;

    /// Human label for log lines (`"SD/USB"`, `"Phone (MTP)"`).
    fn source_name(&self) -> &'static str;
}
