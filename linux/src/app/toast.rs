//! Toast popup state and layout. Port of `MainForm.cs` toast + `MainForm.Designer.cs`.
//!
//! The toast is a borderless 340×170 topmost window anchored at the bottom-right
//! of the working area with a 12px margin. It contains:
//!
//!   - **Title bar** (24px): "AutoIngest" on `#2A2A2A`.
//!   - **Status line** (24px): one-line status, accent color by default.
//!   - **Log** (fills remaining): scrolling colored log, `#141414` background,
//!     Consolas-equivalent monospace, `[HH:mm:ss] message\n` lines with per-line
//!     colors (green/blue/red/gray/dim).
//!
//! Auto-hides 4 seconds after the last activity unless an import is running.
//! Without a tray icon the toast stays up and its title bar carries the tray
//! menu's main actions as buttons.

use iced::widget::{button, column, container, row, scrollable, text};
use iced::{Color, Element, Font, Length};

use crate::app::theme;

/// Toast dimensions and constants. Match `MainForm.Designer.cs` exactly.
pub const WIDTH: f32 = 340.0;
pub const HEIGHT: f32 = 170.0;
pub const TITLE_HEIGHT: f32 = 24.0;
pub const STATUS_HEIGHT: f32 = 24.0;
pub const MARGIN: f32 = 12.0;

/// Title-bar buttons, shown when no tray icon is available.
#[derive(Copy, Clone, Debug)]
pub enum ToastMessage {
    Settings,
    Branding,
    OpenFolder,
    Exit,
}

/// One colored log line. Time-prefixed like the C# `[HH:mm:ss] msg`.
#[derive(Clone, Debug)]
pub struct LogLine {
    pub text: String,
    pub color: Color,
}

impl LogLine {
    pub fn new<S: Into<String>>(msg: S, color: Color) -> Self {
        let time = chrono::Local::now().format("%H:%M:%S").to_string();
        Self {
            text: format!("[{}] {}", time, msg.into()),
            color,
        }
    }
}

/// Toast state. The iced app holds one of these and updates it on coordinator events.
/// Whether the window is open is the app's business; this is only its content.
pub struct Toast {
    pub status_text: String,
    pub status_color: Color,
    pub log_lines: Vec<LogLine>,
    pub importing: bool,
}

impl Default for Toast {
    fn default() -> Self {
        Self {
            status_text: "●  Idle — insert an SD card or USB drive".to_string(),
            status_color: theme::ACCENT,
            log_lines: Vec::new(),
            importing: false,
        }
    }
}

impl Toast {
    pub fn log(&mut self, line: LogLine) {
        // Mirror to disk (matches the C# behavior of double-logging).
        crate::core::logger::log(&line.text);
        self.log_lines.push(line);
        // Cap log at ~500 lines so memory doesn't grow unbounded in a long session.
        if self.log_lines.len() > 500 {
            let drop_n = self.log_lines.len() - 500;
            self.log_lines.drain(0..drop_n);
        }
    }

    pub fn set_status(&mut self, text: String, color: Color) {
        self.status_text = text;
        self.status_color = color;
    }
}

fn title_button(label: &str, msg: ToastMessage) -> Element<'_, ToastMessage> {
    button(text(label).size(11.0).color(theme::TEXT_DIM))
        .padding(iced::Padding::new(1.0).left(6.0).right(6.0))
        .style(|_t, _s| button::Style {
            background: None,
            text_color: theme::TEXT_DIM,
            ..Default::default()
        })
        .on_press(msg)
        .into()
}

/// Render the toast. `with_buttons` adds the title-bar actions.
pub fn view(toast: &Toast, with_buttons: bool) -> Element<'_, ToastMessage> {
    let mut title_row = row![text("AutoIngest").size(13.0)]
        .spacing(2)
        .align_y(iced::alignment::Vertical::Center);
    if with_buttons {
        title_row = title_row
            .push(iced::widget::horizontal_space())
            .push(title_button("Settings", ToastMessage::Settings))
            .push(title_button("Branding", ToastMessage::Branding))
            .push(title_button("Folder", ToastMessage::OpenFolder))
            .push(title_button("Exit", ToastMessage::Exit));
    }
    let title = container(title_row)
        .style(|_t| container::Style {
            background: Some(iced::Background::Color(theme::BG2)),
            text_color: Some(theme::TEXT),
            ..Default::default()
        })
        .width(Length::Fill)
        .height(Length::Fixed(TITLE_HEIGHT))
        .padding(iced::Padding::new(2.0).left(10.0).right(4.0))
        .align_y(iced::alignment::Vertical::Center);

    let status = container(text(toast.status_text.as_str()).size(13.0).color(toast.status_color))
        .width(Length::Fill)
        .height(Length::Fixed(STATUS_HEIGHT))
        .padding(iced::Padding::new(2.0).left(10.0))
        .align_y(iced::alignment::Vertical::Center);

    let lines = toast.log_lines.iter().map(|l| {
        text(l.text.as_str())
            .font(Font::MONOSPACE)
            .size(11.0)
            .color(l.color)
            .into()
    });
    let log = container(
        scrollable(column(lines).padding(iced::Padding::new(4.0).left(8.0)))
            .anchor_bottom()
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .style(|_t| container::Style {
        background: Some(iced::Background::Color(theme::BG_DARK)),
        ..Default::default()
    })
    .width(Length::Fill)
    .height(Length::Fill);

    container(column![title, status, log])
        .style(|_t| container::Style {
            background: Some(iced::Background::Color(theme::BG)),
            border: iced::Border {
                color: theme::BORDER,
                width: 1.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}
