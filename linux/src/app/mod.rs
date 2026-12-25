//! `app`: the UI layer. Mirrors `AutoIngest/App/`.
//!
//! Each WinForms form is an iced window: the toast (status popup), settings,
//! branding editor, welcome wizard and the small question windows. The tray lives
//! on its own GTK thread (`tray`). The visual theme matches `Theme.cs`.

pub mod branding;
pub mod dialogs;
pub mod settings;
pub mod theme;
pub mod toast;
pub mod tray;
pub mod tray_icon;
pub mod welcome;
