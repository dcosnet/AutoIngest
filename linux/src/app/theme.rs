//! Shared dark-theme palette. 1:1 port of `App/Theme.cs`.
//!
//! Hex values match the .NET build exactly so the toast, dialogs, tray, and menu
//! look identical across platforms. Used by all `app::*` modules.

use iced::Color;

pub const BG: Color = Color {
    r: 30.0 / 255.0,
    g: 30.0 / 255.0,
    b: 30.0 / 255.0,
    a: 1.0,
}; // #1E1E1E

pub const BG2: Color = Color {
    r: 42.0 / 255.0,
    g: 42.0 / 255.0,
    b: 42.0 / 255.0,
    a: 1.0,
}; // #2A2A2A

pub const BG_DARK: Color = Color {
    r: 20.0 / 255.0,
    g: 20.0 / 255.0,
    b: 20.0 / 255.0,
    a: 1.0,
}; // #141414

pub const TEXT: Color = Color {
    r: 224.0 / 255.0,
    g: 224.0 / 255.0,
    b: 224.0 / 255.0,
    a: 1.0,
}; // #E0E0E0

pub const TEXT_DIM: Color = Color {
    r: 153.0 / 255.0,
    g: 153.0 / 255.0,
    b: 153.0 / 255.0,
    a: 1.0,
}; // #999999

pub const ACCENT: Color = Color {
    r: 88.0 / 255.0,
    g: 166.0 / 255.0,
    b: 1.0,
    a: 1.0,
}; // #58A6FF

pub const GREEN: Color = Color {
    r: 63.0 / 255.0,
    g: 185.0 / 255.0,
    b: 80.0 / 255.0,
    a: 1.0,
}; // #3FB950

pub const RED: Color = Color {
    r: 248.0 / 255.0,
    g: 81.0 / 255.0,
    b: 73.0 / 255.0,
    a: 1.0,
}; // #F85149

pub const BORDER: Color = Color {
    r: 68.0 / 255.0,
    g: 68.0 / 255.0,
    b: 68.0 / 255.0,
    a: 1.0,
}; // #444444

/// Parse a `#RRGGBB` hex string to an iced `Color` (alpha = 1). Used by the
/// coordinator's log-message channel, which carries hex colors as strings so the
/// engine layer doesn't need to know about iced's `Color` type.
pub fn parse_hex(hex: &str) -> Option<Color> {
    if hex.len() < 7 || !hex.starts_with('#') {
        return None;
    }
    let r = u8::from_str_radix(&hex[1..3], 16).ok()?;
    let g = u8::from_str_radix(&hex[3..5], 16).ok()?;
    let b = u8::from_str_radix(&hex[5..7], 16).ok()?;
    Some(Color::from_rgb8(r, g, b))
}

/// Convenience: convert a `Color` to `Option<Color>` (used for `text_color` fields
/// that take an `Option<Color>` in iced 0.13).
pub fn some(c: Color) -> Option<Color> {
    Some(c)
}
