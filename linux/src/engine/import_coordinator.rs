//! Owns the polling thread. Port of `Engine/ImportCoordinator.cs`.
//!
//! Every tick it asks each `IDeviceSource` for connected devices and imports the
//! first one that is registered, or that the user approves when asked. Same
//! 4-second cadence as the C# version, one import at a time, gated by the opt-in
//! registry.
//!
//! The C# version raises .NET events; this one sends `CoordinatorEvent`s on one
//! channel the UI drains. The unknown-device question is a channel too: the
//! coordinator waits for the UI's reply, as the C# synchronous event call does,
//! while still answering commands (stop, reset) that arrive meanwhile.

use chrono::{DateTime, Utc};
use crossbeam_channel::{select, Receiver, RecvTimeoutError, Sender};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::consts;
use crate::core::config::{save_config, AppConfig};
use crate::core::device_registry::DeviceRegistry;
use crate::engine::access_time;
use crate::engine::device_identity::DeviceIdentity;
use crate::engine::device_importer::{self, ImportEvents};
use crate::engine::device_source::IDeviceSource;
use crate::engine::folder_retention;
use crate::platform::pictures::pictures_dir;

/// How long `stop` waits for the coordinator thread to finish.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Log colors, matching the C# palette.
const CLR_ACCENT: &str = "#58a6ff";
const CLR_GREEN: &str = "#3fb950";
const CLR_DIM: &str = "#8b949e";
const CLR_RED: &str = "#f85149";
const CLR_AMBER: &str = "#d29922";

/// Result the UI returns when asked about an unknown device. Matches the C# enum.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UnknownDeviceResolution {
    RegisterAndImport,
    ImportOnce,
    Ignore,
    /// The question window was closed without an answer.
    Dismissed,
}

/// Coordinator-to-UI messages. Subsumes the C# `DriveFound`/`ImportProgress`/`ImportDone`/
/// `ImportError`/`LogMessage`/`RetentionSweepDone` events.
#[derive(Clone, Debug)]
pub enum CoordinatorEvent {
    /// A device with photos was found and import is starting. `(device_id, label)`
    DriveFound(String, String),
    /// Per-file progress. `(current, total, filename)`
    ImportProgress(usize, usize, String),
    /// Import finished. `(moved, converted, size_str, dest_folder)`
    ImportDone(usize, usize, String, String),
    /// An error occurred during import. `(message)`
    ImportError(String),
    /// Log line. `(message, hex_color)`
    LogMessage(String, String),
    /// Retention sweep finished. `(folders_recycled, bytes_reclaimed)`
    RetentionSweepDone(usize, u64),
    /// An unknown device is connected and the coordinator waits for the user's
    /// answer, given through `CoordinatorHandle::resolve_unknown_device`.
    /// `(id, display_name, kind)`
    UnknownDevice(String, String, String),
}

/// Shared between the UI and the coordinator thread. Cloning is cheap; every clone
/// talks to the same thread.
#[derive(Clone)]
pub struct CoordinatorHandle {
    pub events: Receiver<CoordinatorEvent>,
    cmd_tx: Sender<CoordinatorCmd>,
    unknown_reply_tx: Sender<UnknownDeviceResolution>,
    access_time_enabled: Arc<AtomicBool>,
    sources: Arc<Vec<Arc<dyn IDeviceSource>>>,
    config: Arc<Mutex<AppConfig>>,
    event_tx: Sender<CoordinatorEvent>,
    thread: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl CoordinatorHandle {
    /// Clear the handled- and ignored-this-session sets.
    pub fn reset_memory(&self) {
        let _ = self.cmd_tx.send(CoordinatorCmd::ResetMemory);
    }

    /// Drop a device from the ignored-this-session set. Settings calls this when the
    /// user registers a device, so one ignored at the prompt earlier (for example
    /// after it was removed from the registry) imports on the next tick. A device
    /// already imported this session stays handled and is not imported twice.
    pub fn forget_ignored(&self, device_id: &str) {
        let _ = self
            .cmd_tx
            .send(CoordinatorCmd::ForgetIgnored(device_id.to_string()));
    }

    /// Devices connected right now, across all sources. Scans the buses, so the UI
    /// calls it off its own thread.
    pub fn get_currently_connected(&self) -> Vec<DeviceIdentity> {
        currently_connected(&self.sources, &self.event_tx)
    }

    /// Run a retention sweep now, ignoring the 24h throttle. Returns
    /// `(recycled, bytes_reclaimed)`. Walks the Pictures folder, so the UI calls it
    /// off its own thread.
    pub fn run_retention_sweep_now(&self) -> (usize, u64) {
        let cfg = lock(&self.config).clone();
        do_retention_sweep(&cfg, self.is_access_time_tracking_enabled(), true, &self.event_tx)
    }

    /// Answer an `UnknownDevice` event.
    pub fn resolve_unknown_device(&self, choice: UnknownDeviceResolution) {
        let _ = self.unknown_reply_tx.try_send(choice);
    }

    /// True if the Pictures mount updates `st_atime` (relatime/strictatime).
    pub fn is_access_time_tracking_enabled(&self) -> bool {
        self.access_time_enabled.load(Ordering::SeqCst)
    }

    /// Stop the coordinator and wait up to 5 seconds for its thread. A thread still
    /// busy with an import after that is left to finish on its own; it exits at its
    /// next check.
    pub fn stop(&self) {
        let _ = self.cmd_tx.send(CoordinatorCmd::Stop);
        let Some(handle) = lock(&self.thread).take() else {
            return;
        };
        let deadline = Instant::now() + STOP_TIMEOUT;
        while !handle.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        if handle.is_finished() {
            let _ = handle.join();
        }
    }
}

enum CoordinatorCmd {
    ResetMemory,
    ForgetIgnored(String),
    Stop,
}

/// Start the coordinator thread. Settings (auto-import, ask-before-import) are read
/// from `config` on every tick, so changes take effect without a restart.
pub fn spawn(config: Arc<Mutex<AppConfig>>, sources: Vec<Arc<dyn IDeviceSource>>) -> CoordinatorHandle {
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
    let (unknown_reply_tx, unknown_reply_rx) = crossbeam_channel::bounded(1);
    let access_time_enabled = Arc::new(AtomicBool::new(false));
    let sources = Arc::new(sources);

    let worker = Worker {
        config: config.clone(),
        sources: sources.clone(),
        event_tx: event_tx.clone(),
        cmd_rx,
        unknown_reply_rx,
        access_time_enabled: access_time_enabled.clone(),
        memory: SessionMemory::default(),
        stopping: Arc::new(AtomicBool::new(false)),
    };
    let thread = thread::Builder::new()
        .name("autoingest-coordinator".into())
        .spawn(move || worker.run())
        .ok();
    if thread.is_none() {
        let _ = event_tx.send(CoordinatorEvent::LogMessage(
            "Could not start the import monitor thread.".to_string(),
            CLR_RED.to_string(),
        ));
    }

    CoordinatorHandle {
        events: event_rx,
        cmd_tx,
        unknown_reply_tx,
        access_time_enabled,
        sources,
        config,
        event_tx,
        thread: Arc::new(Mutex::new(thread)),
    }
}

/// Devices already dealt with this session, by id.
#[derive(Default)]
struct SessionMemory {
    /// Imported while connected; forgotten when unplugged, so the next plug imports.
    handled: HashSet<String>,
    /// Ignored at the prompt; kept until restart, reset, or registration.
    ignored: HashSet<String>,
}

impl SessionMemory {
    fn skips(&self, id: &str) -> bool {
        self.handled.contains(id) || self.ignored.contains(id)
    }
}

/// What to do with one connected device.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Action {
    /// Import; `register` first when the user chose "register & import".
    Import { register: bool },
    /// Ignore for the rest of the session.
    Ignore,
    /// Not registered and asking is off: leave it, so registering it later imports it.
    Pass,
}

impl Action {
    fn from_resolution(r: UnknownDeviceResolution) -> Self {
        match r {
            UnknownDeviceResolution::RegisterAndImport => Action::Import { register: true },
            UnknownDeviceResolution::ImportOnce => Action::Import { register: false },
            UnknownDeviceResolution::Ignore | UnknownDeviceResolution::Dismissed => Action::Ignore,
        }
    }
}

struct Worker {
    config: Arc<Mutex<AppConfig>>,
    sources: Arc<Vec<Arc<dyn IDeviceSource>>>,
    event_tx: Sender<CoordinatorEvent>,
    cmd_rx: Receiver<CoordinatorCmd>,
    unknown_reply_rx: Receiver<UnknownDeviceResolution>,
    access_time_enabled: Arc<AtomicBool>,
    memory: SessionMemory,
    stopping: Arc<AtomicBool>,
}

impl Worker {
    fn run(mut self) {
        let atime_on = access_time::is_enabled();
        self.access_time_enabled.store(atime_on, Ordering::SeqCst);

        self.log("Auto-import monitor active. Insert a registered SD card, USB drive, or phone.", CLR_ACCENT);
        match pictures_dir() {
            Some(p) => self.log(&format!("Destination: {}/<today>/", p.display()), CLR_ACCENT),
            None => self.log("No home folder: imports cannot run.", CLR_RED),
        }

        let start_time = Utc::now();
        let mut last_sweep: Option<DateTime<Utc>> = None;
        while !self.stopping.load(Ordering::SeqCst) {
            self.poll_once();
            try_schedule_retention(&self.config, atime_on, start_time, &mut last_sweep, &self.event_tx);
            self.wait_for_next_tick();
        }
    }

    fn log(&self, msg: &str, color: &str) {
        let _ = self
            .event_tx
            .send(CoordinatorEvent::LogMessage(msg.to_string(), color.to_string()));
    }

    /// Sleeps one poll interval, applying commands as they arrive.
    fn wait_for_next_tick(&mut self) {
        let deadline = Instant::now() + Duration::from_millis(consts::CHECK_INTERVAL_MS);
        while !self.stopping.load(Ordering::SeqCst) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            match self.cmd_rx.recv_timeout(left) {
                Ok(cmd) => self.apply(cmd),
                Err(RecvTimeoutError::Timeout) => return,
                Err(RecvTimeoutError::Disconnected) => self.stopping.store(true, Ordering::SeqCst),
            }
        }
    }

    fn apply(&mut self, cmd: CoordinatorCmd) {
        match cmd {
            CoordinatorCmd::ResetMemory => {
                self.memory.handled.clear();
                self.memory.ignored.clear();
            }
            CoordinatorCmd::ForgetIgnored(id) => {
                self.memory.ignored.remove(&id);
            }
            CoordinatorCmd::Stop => self.stopping.store(true, Ordering::SeqCst),
        }
    }

    /// One tick: import the first actionable device, then forget handled devices
    /// that were unplugged.
    fn poll_once(&mut self) {
        if !lock(&self.config).auto_import {
            return;
        }
        let connected = currently_connected(&self.sources, &self.event_tx);
        for device in &connected {
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            if self.memory.skips(&device.id) {
                continue;
            }
            if self.handle_device(device) {
                break; // one import per tick
            }
        }
        let connected_ids: HashSet<&str> = connected.iter().map(|d| d.id.as_str()).collect();
        self.memory.handled.retain(|id| connected_ids.contains(id.as_str()));
    }

    /// Decides and carries out what happens to one device. True if it was imported.
    fn handle_device(&mut self, device: &DeviceIdentity) -> bool {
        let action = self.decide(device);
        match action {
            Action::Import { register } => {
                if register {
                    let mut cfg = lock(&self.config);
                    DeviceRegistry::new(&mut cfg).register(&device.id, &device.display_name, &device.kind);
                    save_config(&cfg);
                }
                self.memory.handled.insert(device.id.clone());
                import_device(device, &self.config, &self.event_tx);
                if register {
                    self.log(&format!("Registered '{}' ({}).", device.display_name, device.kind), CLR_GREEN);
                }
                true
            }
            Action::Ignore => {
                self.memory.ignored.insert(device.id.clone());
                self.log(&format!("Ignoring '{}' for this session.", device.display_name), CLR_DIM);
                false
            }
            Action::Pass => false,
        }
    }

    fn decide(&mut self, device: &DeviceIdentity) -> Action {
        let (registered, ask) = {
            let cfg = lock(&self.config);
            let registered = cfg.devices.iter().any(|d| d.id.eq_ignore_ascii_case(&device.id));
            (registered, cfg.prompt_on_unknown)
        };
        match (registered, ask) {
            (true, _) => Action::Import { register: false },
            (false, false) => Action::Pass,
            (false, true) => self
                .ask(device)
                .map(Action::from_resolution)
                .unwrap_or(Action::Pass),
        }
    }

    /// Asks the UI about an unknown device and waits for the answer. `None` when
    /// the coordinator is stopping.
    fn ask(&mut self, device: &DeviceIdentity) -> Option<UnknownDeviceResolution> {
        // A reply left over from an earlier question must not answer this one.
        while self.unknown_reply_rx.try_recv().is_ok() {}
        let _ = self.event_tx.send(CoordinatorEvent::UnknownDevice(
            device.id.clone(),
            device.display_name.clone(),
            device.kind.clone(),
        ));
        loop {
            select! {
                recv(self.unknown_reply_rx) -> reply => {
                    return Some(reply.unwrap_or(UnknownDeviceResolution::Dismissed));
                }
                recv(self.cmd_rx) -> cmd => {
                    match cmd {
                        Ok(cmd) => self.apply(cmd),
                        Err(_) => self.stopping.store(true, Ordering::SeqCst),
                    }
                    if self.stopping.load(Ordering::SeqCst) {
                        return None;
                    }
                }
            }
        }
    }
}

/// Locks a mutex, recovering the data if a panicking thread poisoned it.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn currently_connected(
    sources: &[Arc<dyn IDeviceSource>],
    event_tx: &Sender<CoordinatorEvent>,
) -> Vec<DeviceIdentity> {
    let mut list = Vec::new();
    for src in sources {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| src.get_connected_devices())) {
            Ok(devs) => list.extend(devs),
            Err(_) => {
                let _ = event_tx.send(CoordinatorEvent::LogMessage(
                    format!("{} scan failed", src.source_name()),
                    CLR_RED.to_string(),
                ));
            }
        }
    }
    list
}

fn import_device(device: &DeviceIdentity, config: &Arc<Mutex<AppConfig>>, event_tx: &Sender<CoordinatorEvent>) {
    let cfg = lock(config).clone();
    let result = device_importer::import(device, &cfg, &ImportEvents::new(event_tx.clone()));
    if result.found > 0 {
        let _ = event_tx.send(CoordinatorEvent::ImportDone(
            result.moved,
            result.converted,
            result.size_str,
            result.dest_folder.to_string_lossy().to_string(),
        ));
    }
}

fn do_retention_sweep(
    config: &AppConfig,
    prefer_access: bool,
    force_log: bool,
    event_tx: &Sender<CoordinatorEvent>,
) -> (usize, u64) {
    let log = |msg: String, color: &str| {
        let _ = event_tx.send(CoordinatorEvent::LogMessage(msg, color.to_string()));
    };
    if !config.retention_enabled {
        if force_log {
            log("Retention is off; sweep skipped.".to_string(), CLR_DIM);
        }
        return (0, 0);
    }

    let Some(pictures_base) = pictures_dir() else {
        log("No home folder; retention sweep skipped.".to_string(), CLR_RED);
        return (0, 0);
    };
    if force_log {
        log(
            format!(
                "Retention sweep starting (>{} days, {}): {}",
                config.retention_days,
                if prefer_access { "access time" } else { "import date" },
                pictures_base.display()
            ),
            CLR_AMBER,
        );
    }

    let (recycled, reclaimed) = folder_retention::sweep(
        &pictures_base,
        config.retention_days,
        prefer_access,
        |msg, color| log(msg.to_string(), color),
    );
    let _ = event_tx.send(CoordinatorEvent::RetentionSweepDone(recycled, reclaimed));
    (recycled, reclaimed)
}

/// One sweep shortly after startup, then at most every 24h. Runs on its own thread
/// so a slow disk never holds up the 4s import poll. A sweep racing the on-demand
/// one from Settings is harmless: a folder already recycled is not listed again.
fn try_schedule_retention(
    config: &Arc<Mutex<AppConfig>>,
    prefer_access: bool,
    start_time: DateTime<Utc>,
    last_sweep: &mut Option<DateTime<Utc>>,
    event_tx: &Sender<CoordinatorEvent>,
) {
    let cfg = lock(config).clone();
    if !cfg.retention_enabled {
        return;
    }
    let now = Utc::now();
    let startup_elapsed = now.signed_duration_since(start_time).num_seconds()
        >= consts::RETENTION_STARTUP_DELAY_SECS as i64;
    let interval_elapsed = last_sweep.map_or(true, |t| {
        now.signed_duration_since(t).num_hours() >= consts::RETENTION_INTERVAL_HOURS as i64
    });
    if !startup_elapsed || !interval_elapsed {
        return;
    }
    *last_sweep = Some(now);
    let tx = event_tx.clone();
    let spawned = thread::Builder::new()
        .name("autoingest-retention".into())
        .spawn(move || {
            do_retention_sweep(&cfg, prefer_access, false, &tx);
        });
    if spawned.is_err() {
        let _ = event_tx.send(CoordinatorEvent::LogMessage(
            "Could not start the retention sweep thread.".to_string(),
            CLR_RED.to_string(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::photo_provider::IPhotoProvider;
    use std::path::{Path, PathBuf};

    /// Test double: a device with no photos.
    struct EmptyProvider;
    impl IPhotoProvider for EmptyProvider {
        fn enumerate_photos(&self) -> Vec<PathBuf> {
            Vec::new()
        }
        fn remove_source(&self, _path: &Path) -> bool {
            false
        }
    }

    /// Test double: a source that always reports the same device.
    struct OneDevice(&'static str);
    impl IDeviceSource for OneDevice {
        fn get_connected_devices(&self) -> Vec<DeviceIdentity> {
            vec![DeviceIdentity {
                id: self.0.to_string(),
                display_name: "Test card".to_string(),
                kind: "SD".to_string(),
                photos: Arc::new(EmptyProvider),
            }]
        }
        fn source_name(&self) -> &'static str {
            "test"
        }
    }

    fn worker(prompt: bool) -> (Worker, Sender<CoordinatorCmd>, Sender<UnknownDeviceResolution>, Receiver<CoordinatorEvent>) {
        let config = AppConfig {
            prompt_on_unknown: prompt,
            ..AppConfig::default()
        };
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        let w = Worker {
            config: Arc::new(Mutex::new(config)),
            sources: Arc::new(vec![Arc::new(OneDevice("MS:TEST:CARD")) as Arc<dyn IDeviceSource>]),
            event_tx,
            cmd_rx,
            unknown_reply_rx: reply_rx,
            access_time_enabled: Arc::new(AtomicBool::new(false)),
            memory: SessionMemory::default(),
            stopping: Arc::new(AtomicBool::new(false)),
        };
        (w, cmd_tx, reply_tx, event_rx)
    }

    #[test]
    fn ignored_device_is_asked_again_after_forget() {
        let (mut w, _cmd, reply, events) = worker(true);
        reply.send(UnknownDeviceResolution::Ignore).unwrap();
        // The leftover-reply drain runs before the question, so answer from a thread.
        let answer = reply.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            answer.send(UnknownDeviceResolution::Ignore).unwrap();
        });
        w.poll_once();
        t.join().unwrap();
        assert!(w.memory.ignored.contains("MS:TEST:CARD"));
        assert!(events.try_iter().any(|e| matches!(e, CoordinatorEvent::UnknownDevice(..))));

        // Still ignored: no second question.
        w.poll_once();
        assert!(!events.try_iter().any(|e| matches!(e, CoordinatorEvent::UnknownDevice(..))));

        w.apply(CoordinatorCmd::ForgetIgnored("MS:TEST:CARD".to_string()));
        assert!(!w.memory.ignored.contains("MS:TEST:CARD"));
    }

    #[test]
    fn registering_a_passed_device_imports_it() {
        let (mut w, _cmd, _reply, events) = worker(false);
        // Asking is off: the device is left alone, not ignored.
        w.poll_once();
        assert!(w.memory.ignored.is_empty());
        assert!(w.memory.handled.is_empty());
        assert!(!events.try_iter().any(|e| matches!(e, CoordinatorEvent::UnknownDevice(..))));

        // Once registered, the next tick imports it.
        {
            let mut cfg = lock(&w.config);
            DeviceRegistry::new(&mut cfg).register("MS:TEST:CARD", "Test card", "SD");
        }
        w.poll_once();
        assert!(w.memory.handled.contains("MS:TEST:CARD"));
    }

    #[test]
    fn stop_interrupts_a_pending_question() {
        let (mut w, cmd, _reply, _events) = worker(true);
        cmd.send(CoordinatorCmd::Stop).unwrap();
        w.poll_once();
        assert!(w.stopping.load(Ordering::SeqCst));
        assert!(w.memory.ignored.is_empty());
    }
}
