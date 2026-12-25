//! DTO: a connected device as seen by an `IDeviceSource`. Port of `DeviceIdentity.cs`.
//!
//! `id` is the stable fingerprint persisted in the device registry; `photos` is the
//! live accessor for this connection.

use std::sync::Arc;

use crate::engine::photo_provider::IPhotoProvider;

pub struct DeviceIdentity {
    /// Stable, source-specific fingerprint used as the registry key. Format:
    ///  - SD/USB mass storage: `"MS:{uuid}:{label_upper}"` (filesystem UUID, the
    ///    direct analog of the Win volume serial; survives reboots and drive-letter
    ///    reassignment).
    ///  - MTP phone: `"MTP:{serial}:{name_upper}"` (libmtp serial via
    ///    `LIBMTP_Get_Serialnumber`).
    ///  - Weak fallback (no serial available): `"WEAK:{label}:{total_bytes}"` —
    ///    flagged so the UI can warn that this id may collide across physically
    ///    different devices.
    pub id: String,

    /// Human-friendly name for prompts, logs, and the registry UI.
    pub display_name: String,

    /// `"SD"`, `"USB"`, `"USB-weak"`, `"Phone"`, or `"Phone-weak"`. Drives icon/label.
    pub kind: String,

    /// Live photo accessor. Behind `Arc<dyn>` because the same identity may be
    /// surfaced to multiple consumers (registry UI, coordinator, importer).
    pub photos: Arc<dyn IPhotoProvider>,
}

impl std::fmt::Display for DeviceIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.kind, self.display_name)
    }
}
