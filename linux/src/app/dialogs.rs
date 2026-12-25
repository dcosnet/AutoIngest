//! Small question windows: the new-device prompt, the delete-from-phone
//! confirmation and About. Ports of the `MessageBox.Show` calls in `MainForm.cs`.

use iced::widget::{button, column, container, row, text, Space};
use iced::{Element, Length, Size};

use crate::app::theme;
use crate::engine::import_coordinator::UnknownDeviceResolution;

pub const PROMPT_SIZE: Size = Size::new(460.0, 250.0);
pub const CONFIRM_SIZE: Size = Size::new(460.0, 240.0);
pub const ABOUT_SIZE: Size = Size::new(420.0, 290.0);

/// The device the new-device prompt asks about.
#[derive(Clone, Debug)]
pub struct Prompt {
    pub name: String,
    pub kind: String,
}

/// New-device prompt: register and import, import once, or ignore this session.
pub fn prompt(p: &Prompt) -> Element<'_, UnknownDeviceResolution> {
    let kind = if p.kind.to_ascii_lowercase().contains("weak") {
        format!("{} (id may be unreliable)", p.kind)
    } else {
        p.kind.clone()
    };
    let body = column![
        text("A new device was connected:").color(theme::TEXT),
        text(format!("    {}", p.name)).color(theme::ACCENT),
        text(format!("    Type: {}", kind)).color(theme::TEXT_DIM),
        text("Register it so it imports automatically from now on?").color(theme::TEXT),
    ]
    .spacing(6);
    let actions = row![
        accent_button("Register & import", UnknownDeviceResolution::RegisterAndImport),
        plain_button("Import once", UnknownDeviceResolution::ImportOnce),
        plain_button("Ignore this session", UnknownDeviceResolution::Ignore),
    ]
    .spacing(8);
    frame(column![body, Space::with_height(Length::Fill), actions].spacing(12))
}

/// Confirmation before phone originals are deleted after import.
pub fn confirm_phone_delete<'a>() -> Element<'a, bool> {
    let body = column![
        text("Delete from phone after import?").color(theme::ACCENT).size(16),
        text(
            "When this is on, a phone's photo originals are PERMANENTLY removed after \
             the local copy is verified. Phones have no trash over MTP: this cannot be undone.",
        )
        .color(theme::TEXT),
        text("SD/USB cards are unaffected (they are always moved).").color(theme::TEXT_DIM),
    ]
    .spacing(8);
    let actions = row![accent_button("Enable", true), plain_button("Keep off", false)].spacing(8);
    frame(column![body, Space::with_height(Length::Fill), actions].spacing(12))
}

/// About box.
pub fn about<'a>() -> Element<'a, ()> {
    let body = column![
        text(format!("{} {}", crate::consts::APP_NAME, crate::consts::VERSION))
            .color(theme::ACCENT)
            .size(18),
        text("Camera photo importer for ecommerce workflows").color(theme::TEXT),
        text("Author: Jeremy Anderson\nEmail:  info@dcos.net\nWeb:    https://dcos.net").color(theme::TEXT_DIM),
        text("Rust / iced / ImageMagick 7 / libmtp").color(theme::TEXT_DIM),
        text("Licensed under the MIT License.").color(theme::TEXT_DIM),
    ]
    .spacing(8);
    frame(column![body, Space::with_height(Length::Fill), plain_button("Close", ())].spacing(12))
}

fn frame<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    container(content)
        .padding(18)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_t| container::Style {
            background: Some(iced::Background::Color(theme::BG)),
            text_color: Some(theme::TEXT),
            ..Default::default()
        })
        .into()
}

/// Filled accent button for the default choice.
pub fn accent_button<'a, M: Clone + 'a>(label: &'a str, msg: M) -> Element<'a, M> {
    button(text(label).color(theme::BG))
        .style(|_t, _s| button::Style {
            background: Some(iced::Background::Color(theme::ACCENT)),
            text_color: theme::BG,
            border: iced::Border::default().rounded(3.0),
            ..Default::default()
        })
        .on_press(msg)
        .into()
}

/// Dark button for the other choices.
pub fn plain_button<'a, M: Clone + 'a>(label: &'a str, msg: M) -> Element<'a, M> {
    button(text(label).color(theme::TEXT))
        .style(|_t, _s| button::Style {
            background: Some(iced::Background::Color(theme::BG2)),
            text_color: theme::TEXT,
            border: iced::Border::default().rounded(3.0),
            ..Default::default()
        })
        .on_press(msg)
        .into()
}
