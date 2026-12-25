//! First-run welcome wizard. Port of `App/WelcomeForm.cs`.
//!
//! 760×640 dialog with two pages:
//!   - Welcome: title, short explanation, "Customize branding" / "Skip setup".
//!   - Branding: the branding editor with Back / Finish / Skip.
//!
//! Every way out (Finish, Skip, closing the window) sets `setup_completed` and saves
//! the config, so the wizard appears once.

use iced::widget::{column, container, row, text};
use iced::{Element, Length};

use crate::app::branding::{self, BrandingMessage, BrandingState};
use crate::app::dialogs::{accent_button, plain_button};
use crate::app::theme;
use crate::core::config::BrandingConfig;

pub const WIDTH: f32 = 760.0;
pub const HEIGHT: f32 = 640.0;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WelcomePage {
    Welcome,
    Branding,
}

#[derive(Clone, Debug)]
pub enum WelcomeMessage {
    Customize,
    Skip,
    Back,
    Finish,
    Branding(BrandingMessage),
}

pub struct WelcomeState {
    pub page: WelcomePage,
    pub branding: BrandingState,
}

impl WelcomeState {
    pub fn new(branding: BrandingConfig) -> Self {
        Self {
            page: WelcomePage::Welcome,
            branding: BrandingState::new(branding),
        }
    }
}

pub fn view(state: &WelcomeState) -> Element<'_, WelcomeMessage> {
    let content = match state.page {
        WelcomePage::Welcome => welcome_page(),
        WelcomePage::Branding => branding_page(state),
    };
    container(content)
        .style(|_t| container::Style {
            background: Some(iced::Background::Color(theme::BG)),
            text_color: Some(theme::TEXT),
            ..Default::default()
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn welcome_page<'a>() -> Element<'a, WelcomeMessage> {
    let title = text("Welcome to AutoIngest").size(28.0).color(theme::ACCENT);
    let body = text(
        "AutoIngest moves and converts photos off your camera or phone into a dated\n\
         folder, ready to attach to your listings.\n\n\
         Optionally, every converted photo can carry your store name, a logo\n\
         watermark and a copyright notice, for a consistent storefront.\n\n\
         Set that up now, or skip and turn it on any time from the tray menu\n\
         (Options ▸ Branding).",
    )
    .color(theme::TEXT);
    let actions = row![
        accent_button("Customize branding", WelcomeMessage::Customize),
        plain_button("Skip setup", WelcomeMessage::Skip),
    ]
    .spacing(8);
    column![title, body, actions].spacing(16).padding(24).into()
}

fn branding_page(state: &WelcomeState) -> Element<'_, WelcomeMessage> {
    let header = text("Set up your branding").size(18.0).color(theme::ACCENT);
    let editor = branding::view(&state.branding, false).map(WelcomeMessage::Branding);
    let actions = row![
        plain_button("Back", WelcomeMessage::Back),
        iced::widget::horizontal_space(),
        accent_button("Finish", WelcomeMessage::Finish),
        plain_button("Skip", WelcomeMessage::Skip),
    ]
    .spacing(8);
    column![header, editor, actions]
        .spacing(8)
        .padding(12)
        .height(Length::Fill)
        .into()
}
