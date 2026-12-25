//! AutoIngest for Linux: entry point and UI wiring.
//!
//! Owns:
//!   - the single-instance lock;
//!   - the iced daemon: every form is a window opened on demand (toast, settings,
//!     branding editor, welcome wizard, question windows), and the program keeps
//!     running with none open;
//!   - the tray (`app::tray`, on its own GTK thread);
//!   - the `ImportCoordinator` thread, whose events arrive as messages.
//!
//! Mirrors the C# `Program.cs` → `MainForm.cs` flow.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError};
use futures_util::SinkExt;
use iced::window::{self, Level, Position};
use iced::{Element, Point, Size, Subscription, Task};

use autoingest_core::app::branding::{self, BrandingMessage, BrandingState};
use autoingest_core::app::dialogs::{self, Prompt};
use autoingest_core::app::settings::{self, ConnectedRow, SettingsMessage, SettingsState};
use autoingest_core::app::toast::{self, LogLine, Toast, ToastMessage};
use autoingest_core::app::tray::{Checks, Tray, TrayAction};
use autoingest_core::app::welcome::{self, WelcomeMessage, WelcomePage, WelcomeState};
use autoingest_core::app::{theme, tray_icon as tray_bitmap};
use autoingest_core::consts;
use autoingest_core::core::config::{config_exists, load_config, save_config, AppConfig};
use autoingest_core::core::device_registry::DeviceRegistry;
use autoingest_core::engine::device_source::IDeviceSource;
use autoingest_core::engine::import_coordinator::{self, CoordinatorEvent, CoordinatorHandle, UnknownDeviceResolution};
use autoingest_core::engine::mtp_device_source::MtpDeviceSource;
use autoingest_core::engine::sd_card_monitor::SDCardMonitor;
use autoingest_core::platform::{autostart, open_folder, single_instance};
use autoingest_core::util::file_size;

/// Room left below the toast for a bottom panel; winit reports the whole monitor,
/// not the work area.
const PANEL_ALLOWANCE: f32 = 40.0;
/// How often the auto-hide timer is checked.
const TICK: Duration = Duration::from_millis(500);
/// Longest a bridge waits for one event before checking whether iced still listens.
const BRIDGE_WAIT: Duration = Duration::from_millis(250);

fn main() -> iced::Result {
    let Some(_instance) = single_instance::acquire() else {
        eprintln!("AutoIngest is already running.");
        return Ok(());
    };
    // Checked before load_config, which reads but never creates the file.
    let first_launch = !config_exists();

    iced::daemon(App::title, App::update, App::view)
        .subscription(App::subscription)
        .theme(|_, _| iced::Theme::Dark)
        .run_with(move || App::new(first_launch))
}

/// What each open window shows.
enum WindowKind {
    Toast,
    Settings(SettingsState),
    Branding(BrandingState),
    Welcome(WelcomeState),
    Prompt(Prompt),
    ConfirmPhoneDelete,
    About,
}

struct App {
    config: Arc<Mutex<AppConfig>>,
    coordinator: CoordinatorHandle,
    tray: Tray,
    toast: Toast,
    windows: HashMap<window::Id, WindowKind>,
    /// When the toast closes itself; `None` while pinned (no tray) or closed.
    hide_at: Option<Instant>,
}

#[derive(Debug, Clone)]
enum Message {
    Coordinator(CoordinatorEvent),
    Tray(TrayAction),
    Toast(ToastMessage),
    Tick,
    Closed(window::Id),
    Settings(window::Id, SettingsMessage),
    ConnectedLoaded(window::Id, Vec<ConnectedRow>),
    SweepFinished(window::Id, Option<(usize, u64)>),
    Branding(window::Id, BrandingMessage),
    LogoPicked(window::Id, Option<PathBuf>),
    PreviewRendered(window::Id, u64, Result<(Vec<u8>, Vec<String>), String>),
    Welcome(window::Id, WelcomeMessage),
    Prompt(window::Id, UnknownDeviceResolution),
    ConfirmPhoneDelete(window::Id, bool),
    CloseWindow(window::Id),
    Ignore,
}

/// Runs blocking work on tokio's blocking pool. `None` if the job panicked.
async fn blocking<T, F>(job: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(job).await.ok()
}

/// Feeds a crossbeam receiver into the iced message stream. Each blocking wait is
/// bounded by `BRIDGE_WAIT`: the tray's menu channel never disconnects, and a
/// wait without a limit would keep the runtime from shutting down on Exit.
fn bridge<T: Send + 'static>(id: &'static str, rx: Receiver<T>, wrap: fn(T) -> Message) -> Subscription<Message> {
    Subscription::run_with_id(
        id,
        iced::stream::channel(64, move |mut output| async move {
            loop {
                let next = rx.clone();
                match tokio::task::spawn_blocking(move || next.recv_timeout(BRIDGE_WAIT)).await {
                    Ok(Ok(value)) => {
                        if output.send(wrap(value)).await.is_err() {
                            break;
                        }
                    }
                    Ok(Err(RecvTimeoutError::Timeout)) if !output.is_closed() => {}
                    _ => break,
                }
            }
        }),
    )
}

fn lock(config: &Mutex<AppConfig>) -> MutexGuard<'_, AppConfig> {
    config.lock().unwrap_or_else(|e| e.into_inner())
}

fn toast_position(window: Size, monitor: Size) -> Point {
    let margin = consts::TOAST_MARGIN as f32;
    Point::new(
        (monitor.width - window.width - margin).max(margin),
        (monitor.height - window.height - margin - PANEL_ALLOWANCE).max(margin),
    )
}

fn dialog_settings(size: Size) -> window::Settings {
    window::Settings {
        size,
        min_size: Some(size),
        position: Position::Centered,
        resizable: true,
        ..Default::default()
    }
}

fn on_off(v: bool) -> &'static str {
    if v {
        "enabled"
    } else {
        "disabled"
    }
}

impl App {
    fn new(first_launch: bool) -> (Self, Task<Message>) {
        let config = Arc::new(Mutex::new(load_config()));

        let delete_flag = config.clone();
        let sources: Vec<Arc<dyn IDeviceSource>> = vec![
            Arc::new(SDCardMonitor::new()),
            Arc::new(MtpDeviceSource::new(move || lock(&delete_flag).delete_from_phone_after_import)),
        ];
        let coordinator = import_coordinator::spawn(config.clone(), sources);

        let (icon, checks, registered) = {
            let cfg = lock(&config);
            let checks = Checks {
                auto_orient: cfg.auto_orient,
                strip_exif: cfg.strip_exif,
                delete_from_phone: cfg.delete_from_phone_after_import,
                branding: cfg.branding.enabled,
                autostart: autostart::is_enabled(),
            };
            (tray_bitmap::build(&cfg.branding), checks, cfg.devices.len())
        };
        let tray = Tray::start(icon, checks);

        let mut app = Self {
            config,
            coordinator,
            tray,
            toast: Toast::default(),
            windows: HashMap::new(),
            hide_at: None,
        };
        if let Err(e) = autoingest_core::engine::image_converter::init() {
            app.log(
                format!("ImageMagick 7 is not usable ({}). JPGs still import; other formats fail.", e),
                theme::RED,
            );
        }
        app.log("AutoIngest ready.", theme::ACCENT);
        if registered > 0 {
            app.log(format!("{} device(s) registered. Insert one to begin.", registered), theme::TEXT_DIM);
        } else {
            app.log("No devices registered yet. Insert a device to approve it.", theme::TEXT_DIM);
        }

        let mut tasks = Vec::new();
        if !app.tray.available {
            app.log(
                "No tray icon: libayatana-appindicator3 is not installed or no tray is running. \
                 Use the buttons above.",
                theme::RED,
            );
            tasks.push(app.show_toast());
        }
        if first_launch {
            let state = WelcomeState::new(lock(&app.config).branding.clone());
            tasks.push(app.open(
                WindowKind::Welcome(state),
                dialog_settings(Size::new(welcome::WIDTH, welcome::HEIGHT)),
            ));
        }
        (app, Task::batch(tasks))
    }

    fn title(&self, id: window::Id) -> String {
        let name = match self.windows.get(&id) {
            Some(WindowKind::Toast) | None => return consts::APP_NAME.to_string(),
            Some(WindowKind::Settings(_)) => "Settings",
            Some(WindowKind::Branding(_)) => "Branding",
            Some(WindowKind::Welcome(_)) => "Welcome",
            Some(WindowKind::Prompt(_)) => "New device",
            Some(WindowKind::ConfirmPhoneDelete) => "Delete from phone after import",
            Some(WindowKind::About) => "About",
        };
        format!("{} — {}", name, consts::APP_NAME)
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            bridge("coordinator-events", self.coordinator.events.clone(), Message::Coordinator),
            bridge("tray-menu", tray_icon_menu_receiver(), |event| {
                TrayAction::from_event(&event).map_or(Message::Ignore, Message::Tray)
            }),
            window::close_events().map(Message::Closed),
            iced::time::every(TICK).map(|_| Message::Tick),
        ])
    }

    fn view(&self, id: window::Id) -> Element<'_, Message> {
        match self.windows.get(&id) {
            Some(WindowKind::Toast) => toast::view(&self.toast, !self.tray.available).map(Message::Toast),
            Some(WindowKind::Settings(s)) => settings::view(s).map(move |m| Message::Settings(id, m)),
            Some(WindowKind::Branding(b)) => branding::view(b, true).map(move |m| Message::Branding(id, m)),
            Some(WindowKind::Welcome(w)) => welcome::view(w).map(move |m| Message::Welcome(id, m)),
            Some(WindowKind::Prompt(p)) => dialogs::prompt(p).map(move |r| Message::Prompt(id, r)),
            Some(WindowKind::ConfirmPhoneDelete) => {
                dialogs::confirm_phone_delete().map(move |yes| Message::ConfirmPhoneDelete(id, yes))
            }
            Some(WindowKind::About) => dialogs::about().map(move |()| Message::CloseWindow(id)),
            None => iced::widget::Space::new(0, 0).into(),
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Coordinator(ev) => self.on_coordinator(ev),
            Message::Tray(action) => self.on_tray(action),
            Message::Toast(m) => self.on_tray(match m {
                ToastMessage::Settings => TrayAction::Settings,
                ToastMessage::Branding => TrayAction::EditBranding,
                ToastMessage::OpenFolder => TrayAction::OpenImportFolder,
                ToastMessage::Exit => TrayAction::Exit,
            }),
            Message::Tick => self.on_tick(),
            Message::Closed(id) => {
                self.on_closed(id);
                Task::none()
            }
            Message::Settings(id, m) => self.on_settings(id, m),
            Message::ConnectedLoaded(id, rows) => {
                if let Some(WindowKind::Settings(s)) = self.windows.get_mut(&id) {
                    s.connected = rows;
                    s.loading_connected = false;
                }
                Task::none()
            }
            Message::SweepFinished(id, result) => {
                if let Some(WindowKind::Settings(s)) = self.windows.get_mut(&id) {
                    s.sweeping = false;
                    s.sweep_status = Some(match result {
                        Some((n, bytes)) => format!("Recycled {} folder(s), {} reclaimed.", n, file_size::format(bytes)),
                        None => "The sweep stopped with an error; see the log.".to_string(),
                    });
                }
                Task::none()
            }
            Message::Branding(id, m) => self.on_branding(id, m),
            Message::LogoPicked(id, path) => match path {
                Some(p) => self.on_branding(id, BrandingMessage::LogoBrowse(p.to_string_lossy().into_owned())),
                None => Task::none(),
            },
            Message::PreviewRendered(id, generation, result) => {
                if let Some(state) = self.branding_state(id) {
                    if state.preview_gen == generation {
                        match result {
                            Ok((bytes, warnings)) => {
                                state.update(BrandingMessage::PreviewRendered(bytes));
                                state.preview_warnings = warnings;
                            }
                            Err(e) => state.preview_error = Some(e),
                        }
                    }
                }
                Task::none()
            }
            Message::Welcome(id, m) => self.on_welcome(id, m),
            Message::Prompt(id, resolution) => {
                self.coordinator.resolve_unknown_device(resolution);
                self.close(id)
            }
            Message::ConfirmPhoneDelete(id, yes) => {
                if yes {
                    self.set_delete_from_phone(true);
                }
                self.close(id)
            }
            Message::CloseWindow(id) => self.close(id),
            Message::Ignore => Task::none(),
        }
    }

    // ---- windows -------------------------------------------------------------

    fn open(&mut self, kind: WindowKind, settings: window::Settings) -> Task<Message> {
        let (id, opened) = window::open(settings);
        self.windows.insert(id, kind);
        opened.discard()
    }

    /// Focuses the first open window that `matches`, if there is one.
    fn focus_existing(&self, matches: impl Fn(&WindowKind) -> bool) -> Option<Task<Message>> {
        self.windows
            .iter()
            .find(|(_, k)| matches(k))
            .map(|(id, _)| window::gain_focus(*id))
    }

    /// Closes a window the app is done with. The kind is removed first, so the
    /// close event that follows is not mistaken for the user dismissing it.
    fn close(&mut self, id: window::Id) -> Task<Message> {
        self.windows.remove(&id);
        window::close(id)
    }

    /// A window was closed. For one the user closed from the window manager, act
    /// as its "no" answer.
    fn on_closed(&mut self, id: window::Id) {
        match self.windows.remove(&id) {
            Some(WindowKind::Prompt(_)) => self.coordinator.resolve_unknown_device(UnknownDeviceResolution::Dismissed),
            Some(WindowKind::Welcome(_)) => self.finish_setup(None),
            Some(WindowKind::Toast) => self.hide_at = None,
            _ => {}
        }
    }

    fn toast_window(&self) -> Option<window::Id> {
        self.windows
            .iter()
            .find(|(_, k)| matches!(k, WindowKind::Toast))
            .map(|(id, _)| *id)
    }

    /// Shows the toast (bottom-right, on top) and restarts its auto-hide timer.
    fn show_toast(&mut self) -> Task<Message> {
        self.hide_at = self
            .tray
            .available
            .then(|| Instant::now() + Duration::from_millis(consts::HIDE_DELAY_MS));
        if self.toast_window().is_some() {
            return Task::none();
        }
        let size = Size::new(toast::WIDTH, toast::HEIGHT);
        self.open(
            WindowKind::Toast,
            window::Settings {
                size,
                min_size: Some(size),
                max_size: Some(size),
                position: Position::SpecificWith(toast_position),
                decorations: false,
                resizable: false,
                level: Level::AlwaysOnTop,
                ..Default::default()
            },
        )
    }

    fn on_tick(&mut self) -> Task<Message> {
        match (self.hide_at, self.toast_window()) {
            (Some(at), Some(id)) if Instant::now() >= at && !self.toast.importing => {
                self.hide_at = None;
                self.close(id)
            }
            _ => Task::none(),
        }
    }

    fn log(&mut self, msg: impl Into<String>, color: iced::Color) {
        self.toast.log(LogLine::new(msg, color));
    }

    // ---- coordinator -----------------------------------------------------------

    fn on_coordinator(&mut self, ev: CoordinatorEvent) -> Task<Message> {
        match ev {
            CoordinatorEvent::DriveFound(_id, label) => {
                self.toast.importing = true;
                self.toast.set_status(format!("●  {}", label), theme::ACCENT);
                self.show_toast()
            }
            CoordinatorEvent::ImportProgress(current, total, filename) => {
                self.toast.set_status(format!("●  {}/{}: {}", current, total, filename), theme::ACCENT);
                self.show_toast()
            }
            CoordinatorEvent::ImportDone(moved, converted, size, _dest) => {
                self.toast.importing = false;
                self.toast.set_status(
                    format!("✓  Done: {} moved, {} converted ({})", moved, converted, size),
                    theme::GREEN,
                );
                self.show_toast()
            }
            CoordinatorEvent::ImportError(msg) => {
                self.log(format!("Error: {}", msg), theme::RED);
                self.show_toast()
            }
            CoordinatorEvent::LogMessage(msg, hex) => {
                self.log(msg, theme::parse_hex(&hex).unwrap_or(theme::TEXT));
                Task::none()
            }
            CoordinatorEvent::RetentionSweepDone(recycled, reclaimed) => {
                self.log(
                    format!(
                        "Retention: recycled {} folder(s), {} reclaimed.",
                        recycled,
                        file_size::format(reclaimed)
                    ),
                    theme::GREEN,
                );
                Task::none()
            }
            CoordinatorEvent::UnknownDevice(_id, name, kind) => {
                self.toast.set_status(format!("●  New device: {}", name), theme::ACCENT);
                let toast = self.show_toast();
                let mut settings = dialog_settings(dialogs::PROMPT_SIZE);
                settings.level = Level::AlwaysOnTop;
                let prompt = self.open(WindowKind::Prompt(Prompt { name, kind }), settings);
                Task::batch([toast, prompt])
            }
        }
    }

    // ---- tray ------------------------------------------------------------------

    fn on_tray(&mut self, action: TrayAction) -> Task<Message> {
        match action {
            TrayAction::ShowStatus => self.show_toast(),
            TrayAction::OpenImportFolder => {
                self.open_import_folder();
                Task::none()
            }
            TrayAction::Settings => self.open_settings(),
            TrayAction::ResetMemory => {
                self.coordinator.reset_memory();
                self.log("Drive memory cleared. All devices will be re-scanned.", theme::ACCENT);
                Task::none()
            }
            TrayAction::ToggleAutoOrient => {
                let v = self.toggle(TrayAction::ToggleAutoOrient, |c| &mut c.auto_orient);
                self.log(format!("Auto-orient {}; applies to next import.", on_off(v)), theme::ACCENT);
                Task::none()
            }
            TrayAction::ToggleStripExif => {
                let v = self.toggle(TrayAction::ToggleStripExif, |c| &mut c.strip_exif);
                self.log(format!("Metadata stripping {}; applies to next import.", on_off(v)), theme::ACCENT);
                Task::none()
            }
            TrayAction::ToggleDeleteFromPhone => self.on_toggle_delete_from_phone(),
            TrayAction::ToggleBranding => {
                let v = self.toggle(TrayAction::ToggleBranding, |c| &mut c.branding.enabled);
                self.refresh_tray_icon();
                self.log(format!("Branding {}; applies to next import.", on_off(v)), theme::ACCENT);
                Task::none()
            }
            TrayAction::EditBranding => {
                if let Some(focus) = self.focus_existing(|k| matches!(k, WindowKind::Branding(_))) {
                    return focus;
                }
                let state = BrandingState::new(lock(&self.config).branding.clone());
                let (id, opened) = window::open(dialog_settings(Size::new(branding::WIDTH, branding::HEIGHT)));
                self.windows.insert(id, WindowKind::Branding(state));
                Task::batch([opened.discard(), self.request_preview(id)])
            }
            TrayAction::ToggleAutostart => {
                self.toggle_autostart();
                Task::none()
            }
            TrayAction::About => self
                .focus_existing(|k| matches!(k, WindowKind::About))
                .unwrap_or_else(|| self.open(WindowKind::About, dialog_settings(dialogs::ABOUT_SIZE))),
            TrayAction::Exit => {
                self.coordinator.stop();
                self.tray.quit();
                iced::exit()
            }
        }
    }

    /// Flips one boolean setting, saves, and syncs the tray check mark.
    fn toggle(&mut self, action: TrayAction, field: fn(&mut AppConfig) -> &mut bool) -> bool {
        let value = {
            let mut cfg = lock(&self.config);
            let slot = field(&mut cfg);
            *slot = !*slot;
            let v = *slot;
            save_config(&cfg);
            v
        };
        self.tray.set_checked(action, value);
        value
    }

    /// Turning phone deletion on asks first; turning it off does not.
    fn on_toggle_delete_from_phone(&mut self) -> Task<Message> {
        if lock(&self.config).delete_from_phone_after_import {
            self.set_delete_from_phone(false);
            return Task::none();
        }
        // GTK ticked the item on click; it stays unticked until confirmed.
        self.tray.set_checked(TrayAction::ToggleDeleteFromPhone, false);
        self.focus_existing(|k| matches!(k, WindowKind::ConfirmPhoneDelete))
            .unwrap_or_else(|| {
                let mut settings = dialog_settings(dialogs::CONFIRM_SIZE);
                settings.level = Level::AlwaysOnTop;
                self.open(WindowKind::ConfirmPhoneDelete, settings)
            })
    }

    fn set_delete_from_phone(&mut self, value: bool) {
        {
            let mut cfg = lock(&self.config);
            cfg.delete_from_phone_after_import = value;
            save_config(&cfg);
        }
        self.tray.set_checked(TrayAction::ToggleDeleteFromPhone, value);
        self.log(
            format!("Phone delete {}; applies to next phone import. SD/USB unaffected.", on_off(value)),
            theme::ACCENT,
        );
    }

    fn toggle_autostart(&mut self) {
        let result = if autostart::is_enabled() {
            autostart::disable().map(|()| "Removed from autostart. AutoIngest won't start at login.".to_string())
        } else {
            autostart::enable().map(|copied| {
                if copied {
                    format!(
                        "Installed to {} and added to autostart. Starts at next login.",
                        autostart::stable_home().display()
                    )
                } else {
                    "Added to autostart (already installed). Starts at next login.".to_string()
                }
            })
        };
        match result {
            Ok(msg) => self.log(msg, theme::GREEN),
            Err(e) => self.log(format!("Autostart change failed: {}", e), theme::RED),
        }
        self.tray.set_checked(TrayAction::ToggleAutostart, autostart::is_enabled());
    }

    fn open_import_folder(&mut self) {
        let pictures = autoingest_core::platform::pictures::pictures_dir();
        let today = pictures
            .as_ref()
            .map(|p| p.join(chrono::Local::now().format("%Y-%m-%d").to_string()));
        let target = [today, pictures].into_iter().flatten().find(|p| p.is_dir());
        match target {
            Some(t) => {
                if let Err(e) = open_folder::open_folder(&t) {
                    self.log(format!("Could not open {}: {}", t.display(), e), theme::RED);
                }
            }
            None => self.log("No Pictures folder found.", theme::RED),
        }
    }

    fn refresh_tray_icon(&self) {
        let icon = tray_bitmap::build(&lock(&self.config).branding);
        self.tray.set_icon(icon);
    }

    // ---- settings ----------------------------------------------------------------

    fn open_settings(&mut self) -> Task<Message> {
        if let Some(focus) = self.focus_existing(|k| matches!(k, WindowKind::Settings(_))) {
            return focus;
        }
        let state = SettingsState::from_config(&lock(&self.config), self.coordinator.is_access_time_tracking_enabled());
        let (id, opened) = window::open(dialog_settings(Size::new(settings::WIDTH, settings::HEIGHT)));
        self.windows.insert(id, WindowKind::Settings(state));
        Task::batch([opened.discard(), self.load_connected(id)])
    }

    fn load_connected(&mut self, id: window::Id) -> Task<Message> {
        if let Some(WindowKind::Settings(s)) = self.windows.get_mut(&id) {
            s.loading_connected = true;
        }
        let coordinator = self.coordinator.clone();
        let config = self.config.clone();
        Task::perform(
            blocking(move || {
                let connected = coordinator.get_currently_connected();
                settings::connected_rows(&lock(&config), &connected)
            }),
            move |rows| Message::ConnectedLoaded(id, rows.unwrap_or_default()),
        )
    }

    fn refresh_registered(&mut self, id: window::Id) {
        let rows = settings::registered_rows(&lock(&self.config));
        if let Some(WindowKind::Settings(s)) = self.windows.get_mut(&id) {
            s.registered = rows;
        }
    }

    fn on_settings(&mut self, id: window::Id, msg: SettingsMessage) -> Task<Message> {
        let Some(WindowKind::Settings(state)) = self.windows.get_mut(&id) else {
            return Task::none();
        };
        match msg {
            SettingsMessage::Close => return self.close(id),
            SettingsMessage::RemoveSelected(dev) => state.confirm_remove = Some(dev),
            SettingsMessage::CancelRemove => state.confirm_remove = None,
            SettingsMessage::ConfirmRemove(dev) => {
                state.confirm_remove = None;
                {
                    let mut cfg = lock(&self.config);
                    DeviceRegistry::new(&mut cfg).remove(&dev);
                    save_config(&cfg);
                }
                // A removed device that is still plugged in moves to the
                // "connected" list, where it can be registered again.
                self.refresh_registered(id);
                return self.load_connected(id);
            }
            SettingsMessage::RegisterSelected(dev, name, kind) => {
                {
                    let mut cfg = lock(&self.config);
                    DeviceRegistry::new(&mut cfg).register(&dev, &name, &kind);
                    save_config(&cfg);
                }
                self.coordinator.forget_ignored(&dev);
                self.refresh_registered(id);
                return self.load_connected(id);
            }
            SettingsMessage::RefreshConnected => return self.load_connected(id),
            SettingsMessage::PromptToggle(v) => {
                state.prompt_on_unknown = v;
                self.save_with(|c| c.prompt_on_unknown = v);
            }
            SettingsMessage::RetentionEnableToggle(v) => {
                state.retention_enabled = v;
                self.save_with(|c| c.retention_enabled = v);
            }
            SettingsMessage::RetentionAgeSelected(days) => {
                state.retention_days = days;
                self.save_with(|c| c.retention_days = days);
            }
            SettingsMessage::RunSweepNow => {
                state.sweeping = true;
                state.sweep_status = None;
                let coordinator = self.coordinator.clone();
                return Task::perform(blocking(move || coordinator.run_retention_sweep_now()), move |r| {
                    Message::SweepFinished(id, r)
                });
            }
        }
        Task::none()
    }

    fn save_with(&self, change: impl FnOnce(&mut AppConfig)) {
        let mut cfg = lock(&self.config);
        change(&mut cfg);
        save_config(&cfg);
    }

    // ---- branding ------------------------------------------------------------------

    /// The branding editor state of a Branding window or a Welcome window.
    fn branding_state(&mut self, id: window::Id) -> Option<&mut BrandingState> {
        match self.windows.get_mut(&id) {
            Some(WindowKind::Branding(b)) => Some(b),
            Some(WindowKind::Welcome(w)) => Some(&mut w.branding),
            _ => None,
        }
    }

    fn request_preview(&mut self, id: window::Id) -> Task<Message> {
        let Some(state) = self.branding_state(id) else {
            return Task::none();
        };
        state.preview_gen += 1;
        let generation = state.preview_gen;
        let branding = state.branding.clone();
        Task::perform(
            blocking(move || autoingest_core::engine::image_converter::render_sample_preview(&branding)),
            move |r| {
                Message::PreviewRendered(
                    id,
                    generation,
                    r.unwrap_or_else(|| Err("the preview renderer stopped".to_string())),
                )
            },
        )
    }

    /// Stores the edited branding, as Save and Finish do.
    fn save_branding(&mut self, id: window::Id) {
        let Some(state) = self.branding_state(id) else {
            return;
        };
        state.update(BrandingMessage::Save);
        let branding = state.branding.clone();
        let enabled = branding.enabled;
        self.save_with(|c| c.branding = branding);
        self.tray.set_checked(TrayAction::ToggleBranding, enabled);
        self.refresh_tray_icon();
    }

    fn on_branding(&mut self, id: window::Id, msg: BrandingMessage) -> Task<Message> {
        match msg {
            BrandingMessage::Save => {
                self.save_branding(id);
                self.log("Branding saved; applies to next import.", theme::GREEN);
                self.close(id)
            }
            BrandingMessage::Cancel => self.close(id),
            BrandingMessage::BrowseLogoFile => {
                if !self.tray.gtk {
                    self.log("No file chooser available; type the logo path instead.", theme::RED);
                    return Task::none();
                }
                let tray = self.tray.clone();
                Task::perform(blocking(move || tray.pick_logo()), move |p| Message::LogoPicked(id, p.flatten()))
            }
            other => {
                let rerender = self.branding_state(id).is_some_and(|s| s.update(other));
                if rerender {
                    self.request_preview(id)
                } else {
                    Task::none()
                }
            }
        }
    }

    // ---- welcome ----------------------------------------------------------------------

    /// Marks setup done; with `Some(id)` the wizard's branding is saved first.
    fn finish_setup(&mut self, save_branding_from: Option<window::Id>) {
        if let Some(id) = save_branding_from {
            self.save_branding(id);
        }
        self.save_with(|c| c.setup_completed = true);
    }

    fn on_welcome(&mut self, id: window::Id, msg: WelcomeMessage) -> Task<Message> {
        match msg {
            WelcomeMessage::Customize | WelcomeMessage::Back => {
                let customize = matches!(msg, WelcomeMessage::Customize);
                if let Some(WindowKind::Welcome(w)) = self.windows.get_mut(&id) {
                    w.page = if customize { WelcomePage::Branding } else { WelcomePage::Welcome };
                }
                if customize {
                    self.request_preview(id)
                } else {
                    Task::none()
                }
            }
            WelcomeMessage::Skip => {
                self.finish_setup(None);
                self.close(id)
            }
            WelcomeMessage::Finish => {
                self.finish_setup(Some(id));
                self.close(id)
            }
            WelcomeMessage::Branding(m) => self.on_branding(id, m),
        }
    }
}

/// Menu clicks from the tray, as a channel any thread can read.
fn tray_icon_menu_receiver() -> Receiver<::tray_icon::menu::MenuEvent> {
    ::tray_icon::menu::MenuEvent::receiver().clone()
}
