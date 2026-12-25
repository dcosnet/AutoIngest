//! Tray icon and menu. Port of the `BuildTrayIcon` part of `MainForm.cs`.
//!
//! GTK runs on its own thread: `tray-icon` on Linux needs a GTK main loop, and iced
//! runs its own event loop on the main thread. The UI talks to that thread through
//! `TrayCmd`s; menu clicks arrive through `MenuEvent::receiver()`, which any thread
//! can read.
//!
//! The tray needs libayatana-appindicator3 (or libappindicator3) at runtime. When
//! neither is installed, or no display is reachable, `Tray::available` is false and
//! the status window carries the same actions as buttons instead.
//!
//! The same GTK thread also serves the logo file chooser for the branding editor.

use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use gtk::glib;
use gtk::prelude::*;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::consts::{APP_NAME, TRAY_FINAL};

/// How long startup waits for the GTK thread to report.
const READY_TIMEOUT: Duration = Duration::from_secs(5);
/// How often the GTK thread checks for commands.
const CMD_POLL: Duration = Duration::from_millis(100);
/// Runtime libraries `tray-icon` can drive, in the order it tries them.
const INDICATOR_LIBS: &[&str] = &[
    "libayatana-appindicator3.so.1",
    "libappindicator3.so.1",
    "libayatana-appindicator3.so",
];
/// Logo formats offered in the file chooser.
const LOGO_PATTERNS: &[&str] = &["*.png", "*.PNG", "*.jpg", "*.jpeg", "*.JPG", "*.webp", "*.bmp", "*.gif"];

/// What a menu item does. The id string is what muda reports on click.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TrayAction {
    ShowStatus,
    OpenImportFolder,
    Settings,
    ResetMemory,
    ToggleAutoOrient,
    ToggleStripExif,
    ToggleDeleteFromPhone,
    ToggleBranding,
    EditBranding,
    ToggleAutostart,
    About,
    Exit,
}

/// Menu id ↔ action, one row per clickable item.
const ACTIONS: &[(&str, TrayAction)] = &[
    ("show", TrayAction::ShowStatus),
    ("folder", TrayAction::OpenImportFolder),
    ("settings", TrayAction::Settings),
    ("reset", TrayAction::ResetMemory),
    ("auto-orient", TrayAction::ToggleAutoOrient),
    ("strip-exif", TrayAction::ToggleStripExif),
    ("phone-delete", TrayAction::ToggleDeleteFromPhone),
    ("branding-enabled", TrayAction::ToggleBranding),
    ("branding-edit", TrayAction::EditBranding),
    ("autostart", TrayAction::ToggleAutostart),
    ("about", TrayAction::About),
    ("exit", TrayAction::Exit),
];

impl TrayAction {
    fn id(self) -> &'static str {
        ACTIONS
            .iter()
            .find(|(_, a)| *a == self)
            .map(|(id, _)| *id)
            .unwrap_or("")
    }

    /// The action a menu click stands for.
    pub fn from_event(event: &MenuEvent) -> Option<Self> {
        ACTIONS
            .iter()
            .find(|(id, _)| event.id == MenuId::new(id))
            .map(|(_, a)| *a)
    }
}

/// Check-mark state of the toggle items, read from config at startup.
#[derive(Copy, Clone, Debug, Default)]
pub struct Checks {
    pub auto_orient: bool,
    pub strip_exif: bool,
    pub delete_from_phone: bool,
    pub branding: bool,
    pub autostart: bool,
}

enum TrayCmd {
    SetChecked(TrayAction, bool),
    SetIcon(Vec<u8>),
    PickLogo(Sender<Option<PathBuf>>),
    Quit,
}

/// What the GTK thread managed to start.
#[derive(Copy, Clone, Default)]
struct Ready {
    gtk: bool,
    tray: bool,
}

/// Handle to the GTK thread.
#[derive(Clone)]
pub struct Tray {
    /// A tray icon is showing.
    pub available: bool,
    /// GTK is running (the file chooser works).
    pub gtk: bool,
    cmd_tx: Sender<TrayCmd>,
}

impl Tray {
    /// Starts the GTK thread and builds the tray. Never fails: what could not be
    /// started is reported through `available` and `gtk`.
    pub fn start(icon_rgba: Vec<u8>, checks: Checks) -> Self {
        let (cmd_tx, cmd_rx) = unbounded();
        let (ready_tx, ready_rx) = bounded(1);
        let spawned = thread::Builder::new()
            .name("autoingest-gtk".into())
            .spawn(move || gtk_thread(icon_rgba, checks, cmd_rx, ready_tx));
        let ready = match spawned {
            Ok(_) => ready_rx.recv_timeout(READY_TIMEOUT).unwrap_or_default(),
            Err(_) => Ready::default(),
        };
        Self {
            available: ready.tray,
            gtk: ready.gtk,
            cmd_tx,
        }
    }

    pub fn set_checked(&self, action: TrayAction, checked: bool) {
        let _ = self.cmd_tx.send(TrayCmd::SetChecked(action, checked));
    }

    /// Replaces the icon; `rgba` is `TRAY_FINAL`² RGBA pixels.
    pub fn set_icon(&self, rgba: Vec<u8>) {
        let _ = self.cmd_tx.send(TrayCmd::SetIcon(rgba));
    }

    /// Shows a file chooser for a logo image and waits for the choice. Blocks, so
    /// call it off the UI thread. `None` when cancelled or GTK is not running.
    pub fn pick_logo(&self) -> Option<PathBuf> {
        if !self.gtk {
            return None;
        }
        let (tx, rx) = bounded(1);
        self.cmd_tx.send(TrayCmd::PickLogo(tx)).ok()?;
        rx.recv().ok().flatten()
    }

    pub fn quit(&self) {
        let _ = self.cmd_tx.send(TrayCmd::Quit);
    }
}

fn indicator_library_present() -> bool {
    INDICATOR_LIBS.iter().any(|name| {
        // SAFETY: loading the indicator library runs only its own initializers;
        // the handle is dropped at once and tray-icon loads it again itself.
        unsafe { libloading::Library::new(name) }.is_ok()
    })
}

/// Items whose check mark the UI sets.
struct CheckItems {
    items: Vec<(TrayAction, CheckMenuItem)>,
}

impl CheckItems {
    fn set(&self, action: TrayAction, checked: bool) {
        if let Some((_, item)) = self.items.iter().find(|(a, _)| *a == action) {
            item.set_checked(checked);
        }
    }
}

fn gtk_thread(icon_rgba: Vec<u8>, checks: Checks, cmd_rx: Receiver<TrayCmd>, ready_tx: Sender<Ready>) {
    if gtk::init().is_err() {
        let _ = ready_tx.send(Ready::default());
        return;
    }
    let built = if indicator_library_present() {
        build(icon_rgba, checks)
    } else {
        None
    };
    let _ = ready_tx.send(Ready {
        gtk: true,
        tray: built.is_some(),
    });
    let (tray, check_items) = match built {
        Some((tray, items)) => (Some(tray), Some(items)),
        None => (None, None),
    };

    glib::timeout_add_local(CMD_POLL, move || {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                TrayCmd::SetChecked(action, checked) => {
                    if let Some(items) = &check_items {
                        items.set(action, checked);
                    }
                }
                TrayCmd::SetIcon(rgba) => {
                    if let (Some(tray), Some(icon)) = (&tray, make_icon(rgba)) {
                        let _ = tray.set_icon(Some(icon));
                    }
                }
                TrayCmd::PickLogo(reply) => {
                    let _ = reply.send(choose_logo());
                }
                TrayCmd::Quit => {
                    gtk::main_quit();
                    return glib::ControlFlow::Break;
                }
            }
        }
        glib::ControlFlow::Continue
    });
    gtk::main();
}

fn make_icon(rgba: Vec<u8>) -> Option<Icon> {
    Icon::from_rgba(rgba, TRAY_FINAL, TRAY_FINAL).ok()
}

/// Builds the menu (same layout as the Windows tray) and the icon.
fn build(icon_rgba: Vec<u8>, checks: Checks) -> Option<(TrayIcon, CheckItems)> {
    let item = |a: TrayAction, text: &str| MenuItem::with_id(a.id(), text, true, None);
    let check = |a: TrayAction, text: &str, on: bool| CheckMenuItem::with_id(a.id(), text, true, on, None);

    let auto_orient = check(TrayAction::ToggleAutoOrient, "Auto-orient (EXIF)", checks.auto_orient);
    let strip_exif = check(TrayAction::ToggleStripExif, "Strip metadata (EXIF/GPS)", checks.strip_exif);
    let phone_delete = check(
        TrayAction::ToggleDeleteFromPhone,
        "Delete from phone after import",
        checks.delete_from_phone,
    );
    let branding_on = check(TrayAction::ToggleBranding, "Enabled", checks.branding);
    let autostart = check(TrayAction::ToggleAutostart, "Start at login", checks.autostart);

    let branding = Submenu::with_items(
        "Branding",
        true,
        &[
            &branding_on,
            &PredefinedMenuItem::separator(),
            &item(TrayAction::EditBranding, "Edit branding…"),
        ],
    )
    .ok()?;
    let options = Submenu::with_items(
        "Options",
        true,
        &[&auto_orient, &strip_exif, &phone_delete, &branding, &autostart],
    )
    .ok()?;
    let menu = Menu::with_items(&[
        &item(TrayAction::ShowStatus, "Show status"),
        &item(TrayAction::OpenImportFolder, "Open import folder"),
        &item(TrayAction::Settings, "Settings…"),
        &item(TrayAction::ResetMemory, "Reset drive memory"),
        &options,
        &PredefinedMenuItem::separator(),
        &item(TrayAction::About, "About"),
        &PredefinedMenuItem::separator(),
        &item(TrayAction::Exit, "Exit"),
    ])
    .ok()?;

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(APP_NAME)
        .with_icon(make_icon(icon_rgba)?)
        .build()
        .ok()?;
    let items = CheckItems {
        items: vec![
            (TrayAction::ToggleAutoOrient, auto_orient),
            (TrayAction::ToggleStripExif, strip_exif),
            (TrayAction::ToggleDeleteFromPhone, phone_delete),
            (TrayAction::ToggleBranding, branding_on),
            (TrayAction::ToggleAutostart, autostart),
        ],
    };
    Some((tray, items))
}

/// Modal GTK file chooser for the logo. Runs on the GTK thread.
fn choose_logo() -> Option<PathBuf> {
    let dialog = gtk::FileChooserDialog::with_buttons(
        Some("Choose a logo — AutoIngest"),
        None::<&gtk::Window>,
        gtk::FileChooserAction::Open,
        &[("Cancel", gtk::ResponseType::Cancel), ("Open", gtk::ResponseType::Accept)],
    );
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Images"));
    for pattern in LOGO_PATTERNS {
        filter.add_pattern(pattern);
    }
    dialog.add_filter(filter);
    if let Some(pictures) = crate::platform::pictures::pictures_dir().filter(|p| p.is_dir()) {
        let _ = dialog.set_current_folder(pictures);
    }
    let chosen = (dialog.run() == gtk::ResponseType::Accept)
        .then(|| dialog.filename())
        .flatten();
    // SAFETY: the dialog is owned here and not used after destroy.
    unsafe { dialog.destroy() };
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_has_a_unique_menu_id() {
        let mut ids: Vec<&str> = ACTIONS.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), ACTIONS.len());
        for (id, action) in ACTIONS {
            assert_eq!(action.id(), *id);
            let event = MenuEvent { id: MenuId::new(id) };
            assert_eq!(TrayAction::from_event(&event), Some(*action));
        }
    }
}
