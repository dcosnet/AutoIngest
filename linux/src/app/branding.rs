//! Branding editor. Port of `App/BrandingEditorPanel.cs` + `BrandingForm.cs`.
//!
//! 760×620 dialog, two columns:
//!   - Left (absolute 360px, scrollable): store identity, text watermark, logo
//!     watermark, EXIF copyright fields.
//!   - Right (fills): live preview rendered via ImageMagick on a synthetic
//!     640×400 #3a3f4b sample image with the current branding applied.
//!
//! The preview renders off the UI thread; each render carries a generation number
//! so a slow render never replaces the result of a newer one.

use iced::widget::{button, checkbox, column, container, pick_list, row, scrollable, slider, text, text_input};
use iced::{Element, Length};

use crate::app::theme;
use crate::core::config::{BrandingConfig, WatermarkPosition};

pub const WIDTH: f32 = 760.0;
pub const HEIGHT: f32 = 620.0;

const POSITIONS: [WatermarkPosition; 5] = [
    WatermarkPosition::BottomRight,
    WatermarkPosition::BottomLeft,
    WatermarkPosition::TopRight,
    WatermarkPosition::TopLeft,
    WatermarkPosition::Center,
];

#[derive(Clone, Debug)]
pub enum BrandingMessage {
    StoreName(String),
    StoreUrl(String),
    SellerHandle(String),
    TextEnable(bool),
    TextPosition(WatermarkPosition),
    TextOpacity(i32),
    LogoEnable(bool),
    LogoBrowse(String),
    LogoPosition(WatermarkPosition),
    LogoScale(i32),
    LogoOpacity(i32),
    ExifEnable(bool),
    ExifArtist(String),
    ExifCopyright(String),
    ExifDescription(String),
    RefreshPreview,
    BrowseLogoFile,
    Save,
    Cancel,
    PreviewRendered(Vec<u8>), // PNG bytes
}

pub struct BrandingState {
    pub branding: BrandingConfig,
    pub preview_bytes: Vec<u8>,
    /// Why the last preview failed to render, shown in place of the image.
    pub preview_error: Option<String>,
    /// Overlays the last preview had to leave out, shown under the image.
    pub preview_warnings: Vec<String>,
    /// Generation of the newest preview request.
    pub preview_gen: u64,
}

impl BrandingState {
    pub fn new(branding: BrandingConfig) -> Self {
        Self {
            branding,
            preview_bytes: Vec::new(),
            preview_error: None,
            preview_warnings: Vec::new(),
            preview_gen: 0,
        }
    }

    /// Apply the message to the bound `BrandingConfig`. Returns `true` if the preview
    /// should be re-rendered.
    pub fn update(&mut self, msg: BrandingMessage) -> bool {
        let b = &mut self.branding;
        match msg {
            BrandingMessage::StoreName(v) => b.store_name = v,
            BrandingMessage::StoreUrl(v) => b.store_url = v,
            BrandingMessage::SellerHandle(v) => b.seller_handle = v,
            BrandingMessage::TextEnable(v) => b.text_watermark_enabled = v,
            BrandingMessage::TextPosition(v) => b.text_position = v,
            BrandingMessage::TextOpacity(v) => b.text_opacity = v,
            BrandingMessage::LogoEnable(v) => b.logo_watermark_enabled = v,
            BrandingMessage::LogoBrowse(v) => b.logo_path = v,
            BrandingMessage::LogoPosition(v) => b.logo_position = v,
            BrandingMessage::LogoScale(v) => b.logo_scale_percent = v,
            BrandingMessage::LogoOpacity(v) => b.logo_opacity = v,
            BrandingMessage::ExifEnable(v) => b.exif_copyright_enabled = v,
            BrandingMessage::ExifArtist(v) => b.exif_artist = v,
            BrandingMessage::ExifCopyright(v) => b.exif_copyright = v,
            BrandingMessage::ExifDescription(v) => b.exif_description = v,
            BrandingMessage::RefreshPreview => return true,
            BrandingMessage::BrowseLogoFile => return false, // the app opens the file chooser
            BrandingMessage::PreviewRendered(bytes) => {
                self.preview_bytes = bytes;
                self.preview_error = None;
                return false;
            }
            BrandingMessage::Save => {
                b.enabled = b.any_enabled();
                return false;
            }
            BrandingMessage::Cancel => return false,
        }
        // Any change that affects the rendered preview.
        true
    }
}

/// Label + widget row with the label in a fixed-width column.
fn field<'a>(label: impl Into<String>, widget: impl Into<Element<'a, BrandingMessage>>) -> Element<'a, BrandingMessage> {
    row![
        text(label.into()).color(theme::TEXT_DIM).size(12.0).width(Length::Fixed(120.0)),
        widget.into(),
    ]
    .spacing(8)
    .align_y(iced::alignment::Vertical::Center)
    .into()
}

fn section(label: &str) -> Element<'_, BrandingMessage> {
    text(label).color(theme::ACCENT).size(12.0).into()
}

/// The editor. `with_actions` adds the Save / Cancel row; the setup wizard embeds
/// the editor without it and supplies its own buttons.
pub fn view(state: &BrandingState, with_actions: bool) -> Element<'_, BrandingMessage> {
    let b = &state.branding;
    let positions: Vec<WatermarkPosition> = POSITIONS.to_vec();

    let left = column![
        section("Store identity (drives the text watermark)"),
        field("Store name", text_input("e.g. ReelDeals", &b.store_name).on_input(BrandingMessage::StoreName)),
        field("Store URL", text_input("e.g. ebay.com/usr/reeldeals", &b.store_url).on_input(BrandingMessage::StoreUrl)),
        field("Seller handle", text_input("e.g. reeldeals", &b.seller_handle).on_input(BrandingMessage::SellerHandle)),
        section("Text watermark"),
        checkbox("Add text watermark", b.text_watermark_enabled).on_toggle(BrandingMessage::TextEnable),
        field("Position", pick_list(positions.clone(), Some(b.text_position), BrandingMessage::TextPosition)),
        field(format!("Opacity ({}%)", b.text_opacity), slider(5..=100, b.text_opacity, BrandingMessage::TextOpacity)),
        section("Logo watermark"),
        checkbox("Add logo watermark", b.logo_watermark_enabled).on_toggle(BrandingMessage::LogoEnable),
        field(
            "Logo file",
            row![
                text_input("path to a PNG…", &b.logo_path).on_input(BrandingMessage::LogoBrowse),
                button("Browse…").on_press(BrandingMessage::BrowseLogoFile),
            ]
            .spacing(6),
        ),
        field("Position", pick_list(positions, Some(b.logo_position), BrandingMessage::LogoPosition)),
        field(
            format!("Scale ({}% of width)", b.logo_scale_percent),
            slider(0..=60, b.logo_scale_percent, BrandingMessage::LogoScale),
        ),
        field(format!("Opacity ({}%)", b.logo_opacity), slider(5..=100, b.logo_opacity, BrandingMessage::LogoOpacity)),
        section("EXIF copyright (written after strip)"),
        checkbox("Embed my copyright fields", b.exif_copyright_enabled).on_toggle(BrandingMessage::ExifEnable),
        field("Artist", text_input("your name / business", &b.exif_artist).on_input(BrandingMessage::ExifArtist)),
        field("Copyright", text_input("© 2026 Your Name", &b.exif_copyright).on_input(BrandingMessage::ExifCopyright)),
        field(
            "Description",
            text_input("optional short description", &b.exif_description).on_input(BrandingMessage::ExifDescription),
        ),
        text("Watermarks and EXIF apply only to converted files (RAW/HEIC/etc).\nJPGs moved directly pass through untouched.")
            .color(theme::TEXT_DIM)
            .size(11.0),
    ]
    .spacing(6)
    .padding(iced::Padding::new(0.0).right(12.0));

    let preview: Element<'_, BrandingMessage> = match (&state.preview_error, state.preview_bytes.is_empty()) {
        (Some(err), _) => text(format!("Preview failed: {}", err)).color(theme::RED).into(),
        (None, true) => text("Rendering preview…").color(theme::TEXT_DIM).into(),
        (None, false) => iced::widget::image(iced::widget::image::Handle::from_bytes(state.preview_bytes.clone()))
            .width(Length::Fill)
            .into(),
    };
    let mut right = column![section("Preview"), preview].spacing(8).width(Length::FillPortion(1));
    for w in &state.preview_warnings {
        right = right.push(text(format!("Not drawn: {}", w)).color(theme::RED).size(12.0));
    }
    let right = right.push(button("Refresh preview").on_press(BrandingMessage::RefreshPreview));

    let main_row = row![
        scrollable(left).width(Length::Fixed(380.0)).height(Length::Fill),
        right,
    ]
    .spacing(12)
    .height(Length::Fill);

    let mut col = column![main_row].spacing(10).padding(12);
    if with_actions {
        col = col.push(
            row![
                iced::widget::horizontal_space(),
                crate::app::dialogs::accent_button("Save", BrandingMessage::Save),
                crate::app::dialogs::plain_button("Cancel", BrandingMessage::Cancel),
            ]
            .spacing(8),
        );
    }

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
