//! Settings dialog state. Port of `App/SettingsForm.cs`.
//!
//! 560×660 fixed dialog with four sections:
//!   - Registered devices list (Name/Kind/Added/Serial-last-6) + Remove button.
//!   - Connected-but-unregistered list (Name/Kind/Id) + Register button.
//!   - Retention section: enable checkbox + age dropdown (1w..7y presets) +
//!     access-tracking status + run-sweep-now button.
//!   - Bottom row: "Ask before importing from unknown devices" checkbox + Close.
//!
//! Same dark theme as the toast.

use iced::widget::{button, checkbox, column, container, pick_list, row, scrollable, text};
use iced::{Element, Length};

use crate::app::dialogs::{accent_button, plain_button};
use crate::app::theme;
use crate::core::config::AppConfig;
use crate::engine::device_identity::DeviceIdentity;

pub const WIDTH: f32 = 560.0;
pub const HEIGHT: f32 = 660.0;

/// Age presets offered in the dropdown, in that order. Matches `SettingsForm.RETENTION_PRESETS`.
pub const RETENTION_PRESETS: &[(&str, i32)] = &[
    ("1 week", 7),
    ("1 month", 30),
    ("3 months", 90),
    ("6 months", 180),
    ("12 months", 365),
    ("2 years", 730),
    ("7 years", 2555),
];

#[derive(Clone, Debug)]
pub enum SettingsMessage {
    Close,
    /// First click on Remove: ask for confirmation in the row.
    RemoveSelected(String),
    ConfirmRemove(String),
    CancelRemove,
    RegisterSelected(String, String, String), // id, name, kind
    RefreshConnected,
    PromptToggle(bool),
    RetentionEnableToggle(bool),
    RetentionAgeSelected(i32),
    RunSweepNow,
}

pub struct SettingsState {
    pub registered: Vec<RegisteredRow>,
    pub connected: Vec<ConnectedRow>,
    /// The connected list is being scanned.
    pub loading_connected: bool,
    /// Device whose Remove is waiting for confirmation.
    pub confirm_remove: Option<String>,
    pub prompt_on_unknown: bool,
    pub retention_enabled: bool,
    pub retention_days: i32,
    pub access_time_enabled: bool,
    pub sweeping: bool,
    pub sweep_status: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RegisteredRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub added: String,
    pub serial_tail: String,
}

#[derive(Clone, Debug)]
pub struct ConnectedRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub weak: bool,
}

impl SettingsState {
    pub fn from_config(config: &AppConfig, access_time_enabled: bool) -> Self {
        Self {
            registered: registered_rows(config),
            connected: Vec::new(),
            loading_connected: true,
            confirm_remove: None,
            prompt_on_unknown: config.prompt_on_unknown,
            retention_enabled: config.retention_enabled,
            retention_days: config.retention_days,
            access_time_enabled,
            sweeping: false,
            sweep_status: None,
        }
    }
}

pub fn registered_rows(config: &AppConfig) -> Vec<RegisteredRow> {
    config
        .devices
        .iter()
        .map(|d| RegisteredRow {
            id: d.id.clone(),
            name: d.name.clone(),
            kind: d.kind.clone(),
            added: d.added_utc.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string(),
            serial_tail: truncate_tail(&d.id, 6),
        })
        .collect()
}

/// Connected devices that are not registered yet, for the "connected" list.
pub fn connected_rows(config: &AppConfig, connected: &[DeviceIdentity]) -> Vec<ConnectedRow> {
    connected
        .iter()
        .filter(|d| !config.devices.iter().any(|r| r.id.eq_ignore_ascii_case(&d.id)))
        .map(|d| ConnectedRow {
            id: d.id.clone(),
            name: d.display_name.clone(),
            kind: d.kind.clone(),
            weak: d.kind.to_ascii_lowercase().contains("weak"),
        })
        .collect()
}

/// The last `n` characters of `s`, counted in characters so a multi-byte id never
/// splits inside a character.
fn truncate_tail(s: &str, n: usize) -> String {
    let count = s.chars().count();
    s.chars().skip(count.saturating_sub(n)).collect()
}

fn heading(label: &str) -> iced::widget::Text<'_> {
    text(label).color(theme::ACCENT).size(13.0)
}

fn registered_list(state: &SettingsState) -> Element<'_, SettingsMessage> {
    if state.registered.is_empty() {
        return text("No devices registered yet. Connect one and register it below, \
                     or answer the prompt when it is plugged in.")
            .color(theme::TEXT_DIM)
            .size(12.0)
            .into();
    }
    let rows = state.registered.iter().map(|r| {
        let line = text(format!("{}  |  {}  |  {}  |  …{}", r.name, r.kind, r.added, r.serial_tail))
            .color(theme::TEXT)
            .size(12.0)
            .width(Length::Fill);
        let actions: Element<'_, SettingsMessage> = if state.confirm_remove.as_deref() == Some(r.id.as_str()) {
            row![
                accent_button("Remove now", SettingsMessage::ConfirmRemove(r.id.clone())),
                plain_button("Keep", SettingsMessage::CancelRemove),
            ]
            .spacing(6)
            .into()
        } else {
            plain_button("Remove", SettingsMessage::RemoveSelected(r.id.clone()))
        };
        row![line, actions].spacing(8).align_y(iced::alignment::Vertical::Center).into()
    });
    scrollable(column(rows).spacing(4)).height(Length::Fixed(150.0)).into()
}

fn connected_list(state: &SettingsState) -> Element<'_, SettingsMessage> {
    let body: Element<'_, SettingsMessage> = if state.loading_connected {
        text("Scanning…").color(theme::TEXT_DIM).size(12.0).into()
    } else if state.connected.is_empty() {
        text("No unregistered devices connected.").color(theme::TEXT_DIM).size(12.0).into()
    } else {
        let rows = state.connected.iter().map(|c| {
            let color = if c.weak { theme::TEXT_DIM } else { theme::TEXT };
            row![
                text(format!("{}  |  {}  |  {}", c.name, c.kind, c.id))
                    .color(color)
                    .size(12.0)
                    .width(Length::Fill),
                plain_button(
                    "Register",
                    SettingsMessage::RegisterSelected(c.id.clone(), c.name.clone(), c.kind.clone()),
                ),
            ]
            .spacing(8)
            .align_y(iced::alignment::Vertical::Center)
            .into()
        });
        scrollable(column(rows).spacing(4)).height(Length::Fixed(110.0)).into()
    };
    column![body, plain_button("Rescan", SettingsMessage::RefreshConnected)]
        .spacing(6)
        .into()
}

fn retention_section(state: &SettingsState) -> Element<'_, SettingsMessage> {
    let labels: Vec<&'static str> = RETENTION_PRESETS.iter().map(|(label, _)| *label).collect();
    let current = RETENTION_PRESETS
        .iter()
        .find(|(_, d)| *d == state.retention_days)
        .map(|(label, _)| *label);
    let age = pick_list(labels, current, |label: &str| {
        let days = RETENTION_PRESETS
            .iter()
            .find(|(l, _)| *l == label)
            .map(|(_, d)| *d)
            .unwrap_or(180);
        SettingsMessage::RetentionAgeSelected(days)
    })
    .placeholder("Choose an age");

    let tracking = if state.access_time_enabled {
        text("Access tracking: ON. Folders age out by last open.").color(theme::TEXT_DIM)
    } else {
        text(
            "Access tracking: OFF. Folders age out by import date.\n\
             (The Pictures mount uses noatime; relatime or strictatime enables it.)",
        )
        .color(theme::RED)
    };
    let sweep = if state.sweeping {
        button(text("Sweeping…").color(theme::TEXT_DIM))
    } else {
        button(text("Run sweep now")).on_press(SettingsMessage::RunSweepNow)
    };
    let mut col = column![
        heading("Photo retention (reclaim disk space)"),
        checkbox("Recycle dated folders older than the selected age", state.retention_enabled)
            .on_toggle(SettingsMessage::RetentionEnableToggle),
        age,
        tracking.size(11.0),
        sweep,
    ]
    .spacing(6);
    if let Some(status) = &state.sweep_status {
        col = col.push(text(status.as_str()).color(theme::TEXT_DIM).size(11.0));
    }
    col.into()
}

pub fn view(state: &SettingsState) -> Element<'_, SettingsMessage> {
    let prompt_check = checkbox("Ask before importing from unknown devices", state.prompt_on_unknown)
        .on_toggle(SettingsMessage::PromptToggle);

    let col = column![
        heading("Registered devices (import automatically)"),
        registered_list(state),
        heading("Connected but not registered"),
        connected_list(state),
        retention_section(state),
        row![prompt_check, iced::widget::horizontal_space(), accent_button("Close", SettingsMessage::Close)]
            .spacing(8)
            .align_y(iced::alignment::Vertical::Center),
    ]
    .spacing(10)
    .padding(14);

    container(col)
        .style(|_t| container::Style {
            background: Some(iced::Background::Color(theme::BG)),
            text_color: Some(theme::TEXT),
            ..Default::default()
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_counts_characters() {
        assert_eq!(truncate_tail("MS:1234-ABCD:CARD", 6), "D:CARD");
        assert_eq!(truncate_tail("abc", 6), "abc");
        assert_eq!(truncate_tail("MTP:é:ÉÉÉÉÉÉ", 3), "ÉÉÉ");
    }
}
