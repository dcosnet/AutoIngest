//! MTP (phone / portable-device) source. Port of `Engine/MtpDeviceSource.cs`.
//!
//! Two back ends, tried in this order:
//!
//! 1. **libmtp**, loaded at runtime (`libmtp.so.9`), so the binary builds and runs
//!    without it and phone support turns on once libmtp is installed. Each poll
//!    runs `LIBMTP_Detect_Raw_Devices`, a USB scan that does not open the phone.
//!    A phone is opened once to read its serial and name; that identity is cached
//!    by USB bus and device number for as long as it stays plugged in. The phone
//!    is opened again only while an import runs, and released when the import's
//!    provider is dropped.
//! 2. **GVfs**: `$XDG_RUNTIME_DIR/gvfs/mtp:*` mounts, read as plain folders. Used
//!    when libmtp is missing, or when GVfs holds the phone so libmtp cannot open it.
//!
//! Both produce a `DeviceIdentity` with kind `"Phone"`, or `"Phone-weak"` when the
//! phone reports no serial number.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::fs;
use std::os::raw::{c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use libloading::Library;

use crate::consts::MAX_MTP_DEPTH;
use crate::engine::device_identity::DeviceIdentity;
use crate::engine::device_importer;
use crate::engine::device_source::IDeviceSource;
use crate::engine::photo_provider::IPhotoProvider;

/// `LIBMTP_FILETYPE_FOLDER`, the first value of `LIBMTP_filetype_t`.
const FILETYPE_FOLDER: c_int = 0;
/// `LIBMTP_FILES_AND_FOLDERS_ROOT`.
const FILES_AND_FOLDERS_ROOT: u32 = 0xFFFF_FFFF;
/// `LIBMTP_STORAGE_SORTBY_NOTSORTED`.
const STORAGE_SORTBY_NOTSORTED: c_int = 0;
/// `LIBMTP_ERROR_NONE`.
const ERROR_NONE: c_int = 0;

/// Top-level phone folders that hold photos. DCIM is the camera standard.
const PHOTO_FOLDERS: &[&str] = &["DCIM", "Pictures"];
/// Folders never walked: thumbnails and vendor scratch space.
const SKIP_FOLDERS: &[&str] = &["THM", "MISC", ".thumbnails"];

/// Callback that says whether phone originals are deleted after import.
type DeleteFlag = Arc<dyn Fn() -> bool + Send + Sync>;

/// Phone / portable-device source.
pub struct MtpDeviceSource {
    /// Identities of phones currently on the bus, keyed by USB (bus, devnum).
    identities: Mutex<HashMap<UsbKey, CachedIdentity>>,
    /// Read per import so the tray toggle takes effect at once.
    should_delete_from_phone: DeleteFlag,
}

impl MtpDeviceSource {
    pub fn new<F>(should_delete_from_phone: F) -> Self
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        Self {
            identities: Mutex::new(HashMap::new()),
            should_delete_from_phone: Arc::new(should_delete_from_phone),
        }
    }

    /// libmtp devices. The flag is true when a phone was seen on the bus but could
    /// not be opened (usually because GVfs holds it).
    fn libmtp_devices(&self, api: &Arc<Api>) -> (Vec<DeviceIdentity>, bool) {
        let raws = api.detect_raw_devices();
        let mut cache = self.identities.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|key, _| raws.iter().any(|r| UsbKey::of(r) == *key));

        let mut out = Vec::new();
        let mut unopened = false;
        for raw in &raws {
            let key = UsbKey::of(raw);
            let identity = match cache.get(&key) {
                Some(found) => found.clone(),
                None => match api.read_identity(raw) {
                    Some(read) => {
                        cache.insert(key, read.clone());
                        read
                    }
                    None => {
                        unopened = true;
                        continue;
                    }
                },
            };
            out.push(DeviceIdentity {
                id: identity.id,
                display_name: identity.name,
                kind: identity.kind.to_string(),
                photos: Arc::new(MtpPhotoProvider {
                    api: api.clone(),
                    key,
                    should_delete_from_phone: self.should_delete_from_phone.clone(),
                    session: Mutex::new(None),
                }),
            });
        }
        (out, unopened)
    }
}

impl IDeviceSource for MtpDeviceSource {
    fn source_name(&self) -> &'static str {
        "Phone (MTP)"
    }

    fn get_connected_devices(&self) -> Vec<DeviceIdentity> {
        let (mut devices, unopened) = match api() {
            Some(api) => self.libmtp_devices(&api),
            None => (Vec::new(), false),
        };
        if devices.is_empty() || unopened {
            devices.extend(enumerate_via_gvfs(&self.should_delete_from_phone));
        }
        devices
    }
}

// ============================================================================
// libmtp FFI. Layouts match libmtp.h 1.1.x on LP64; the asserts below pin them.
// ============================================================================

/// Opaque `LIBMTP_mtpdevice_t*`.
type Dev = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct DeviceEntry {
    vendor: *mut c_char,
    vendor_id: u16,
    product: *mut c_char,
    product_id: u16,
    device_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawDevice {
    device_entry: DeviceEntry,
    bus_location: u32,
    devnum: u8,
}

/// Leading fields of `LIBMTP_mtpdevice_t`, up to the storage list.
#[repr(C)]
struct DevicePrefix {
    object_bitsize: u8,
    params: *mut c_void,
    usbinfo: *mut c_void,
    storage: *mut Storage,
}

#[repr(C)]
struct Storage {
    id: u32,
    storage_type: u16,
    filesystem_type: u16,
    access_capability: u16,
    max_capacity: u64,
    free_space_in_bytes: u64,
    free_space_in_objects: u64,
    storage_description: *mut c_char,
    volume_identifier: *mut c_char,
    next: *mut Storage,
    prev: *mut Storage,
}

#[repr(C)]
struct MtpFile {
    item_id: u32,
    parent_id: u32,
    storage_id: u32,
    filename: *mut c_char,
    filesize: u64,
    modificationdate: i64,
    filetype: c_int,
    next: *mut MtpFile,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<DeviceEntry>() == 32);
    assert!(size_of::<RawDevice>() == 40);
    assert!(offset_of!(RawDevice, bus_location) == 32);
    assert!(offset_of!(RawDevice, devnum) == 36);
    assert!(offset_of!(DevicePrefix, storage) == 24);
    assert!(offset_of!(Storage, max_capacity) == 16);
    assert!(offset_of!(Storage, next) == 56);
    assert!(size_of::<Storage>() == 72);
    assert!(offset_of!(MtpFile, filename) == 16);
    assert!(offset_of!(MtpFile, filetype) == 40);
    assert!(offset_of!(MtpFile, next) == 48);
    assert!(size_of::<MtpFile>() == 56);
};

/// The libmtp entry points this source calls, resolved once.
struct Api {
    detect: unsafe extern "C" fn(*mut *mut RawDevice, *mut c_int) -> c_int,
    open_raw: unsafe extern "C" fn(*mut RawDevice) -> Dev,
    release: unsafe extern "C" fn(Dev),
    serial: unsafe extern "C" fn(Dev) -> *mut c_char,
    friendly_name: unsafe extern "C" fn(Dev) -> *mut c_char,
    model_name: unsafe extern "C" fn(Dev) -> *mut c_char,
    get_storage: unsafe extern "C" fn(Dev, c_int) -> c_int,
    files_and_folders: unsafe extern "C" fn(Dev, u32, u32) -> *mut MtpFile,
    destroy_file: unsafe extern "C" fn(*mut MtpFile),
    get_file_to_file:
        unsafe extern "C" fn(Dev, u32, *const c_char, *const c_void, *const c_void) -> c_int,
    delete_object: unsafe extern "C" fn(Dev, u32) -> c_int,
    clear_errorstack: unsafe extern "C" fn(Dev),
    /// Keeps the symbols above valid; declared last so it drops last.
    _lib: Library,
}

/// The process-wide libmtp handle, or `None` when libmtp is not installed.
fn api() -> Option<Arc<Api>> {
    static API: OnceLock<Option<Arc<Api>>> = OnceLock::new();
    API.get_or_init(|| Api::load().map(Arc::new)).clone()
}

impl Api {
    fn load() -> Option<Self> {
        // SAFETY: loading libmtp runs no initializers with preconditions;
        // LIBMTP_Init is called below before any other entry point.
        let lib = unsafe { Library::new("libmtp.so.9") }
            .or_else(|_| unsafe { Library::new("libmtp.so") })
            .ok()?;
        // SAFETY: each symbol is cast to the prototype libmtp.h declares for it.
        unsafe {
            let init: unsafe extern "C" fn() = *lib.get(b"LIBMTP_Init\0").ok()?;
            let api = Self {
                detect: *lib.get(b"LIBMTP_Detect_Raw_Devices\0").ok()?,
                open_raw: *lib.get(b"LIBMTP_Open_Raw_Device_Uncached\0").ok()?,
                release: *lib.get(b"LIBMTP_Release_Device\0").ok()?,
                serial: *lib.get(b"LIBMTP_Get_Serialnumber\0").ok()?,
                friendly_name: *lib.get(b"LIBMTP_Get_Friendlyname\0").ok()?,
                model_name: *lib.get(b"LIBMTP_Get_Modelname\0").ok()?,
                get_storage: *lib.get(b"LIBMTP_Get_Storage\0").ok()?,
                files_and_folders: *lib.get(b"LIBMTP_Get_Files_And_Folders\0").ok()?,
                destroy_file: *lib.get(b"LIBMTP_destroy_file_t\0").ok()?,
                get_file_to_file: *lib.get(b"LIBMTP_Get_File_To_File\0").ok()?,
                delete_object: *lib.get(b"LIBMTP_Delete_Object\0").ok()?,
                clear_errorstack: *lib.get(b"LIBMTP_Clear_Errorstack\0").ok()?,
                _lib: lib,
            };
            init();
            Some(api)
        }
    }

    /// Phones on the USB bus. Copies the list libmtp returns and frees it.
    fn detect_raw_devices(&self) -> Vec<RawDevice> {
        let mut list: *mut RawDevice = std::ptr::null_mut();
        let mut count: c_int = 0;
        // SAFETY: libmtp fills `list` with `count` entries allocated by malloc.
        unsafe {
            let rc = (self.detect)(&mut list, &mut count);
            if list.is_null() {
                return Vec::new();
            }
            let out = if rc == ERROR_NONE && count > 0 {
                std::slice::from_raw_parts(list, count as usize).to_vec()
            } else {
                Vec::new()
            };
            libc::free(list.cast());
            out
        }
    }

    /// Opens the phone, reads serial, name and (for the weak id) storage size, and
    /// releases it again. `None` when the phone cannot be opened.
    fn read_identity(&self, raw: &RawDevice) -> Option<CachedIdentity> {
        let mut raw = *raw;
        // SAFETY: `raw` is a copy of an entry libmtp returned; the device is
        // released before this function returns.
        unsafe {
            let dev = (self.open_raw)(&mut raw);
            if dev.is_null() {
                return None;
            }
            let serial = take_string((self.serial)(dev));
            let name = [
                take_string((self.friendly_name)(dev)),
                take_string((self.model_name)(dev)),
            ]
            .into_iter()
            .find(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Phone".to_string());
            let identity = if serial.is_empty() {
                let capacity = self.first_storage_capacity(dev);
                CachedIdentity {
                    id: format!("WEAK:MTP:{}:{}", name.to_uppercase(), capacity),
                    name,
                    kind: "Phone-weak",
                }
            } else {
                CachedIdentity {
                    id: format!("MTP:{}:{}", serial, name.to_uppercase()),
                    name,
                    kind: "Phone",
                }
            };
            (self.release)(dev);
            Some(identity)
        }
    }

    /// Storage ids of an open device, in device order.
    ///
    /// SAFETY: `dev` must be an open device handle.
    unsafe fn storage_ids(&self, dev: Dev) -> Vec<u32> {
        if (self.get_storage)(dev, STORAGE_SORTBY_NOTSORTED) != 0 {
            (self.clear_errorstack)(dev);
            return Vec::new();
        }
        let mut ids = Vec::new();
        let mut cur = (*(dev as *const DevicePrefix)).storage;
        while !cur.is_null() {
            ids.push((*cur).id);
            cur = (*cur).next;
        }
        ids
    }

    /// SAFETY: `dev` must be an open device handle.
    unsafe fn first_storage_capacity(&self, dev: Dev) -> u64 {
        if self.storage_ids(dev).is_empty() {
            return 0;
        }
        let first = (*(dev as *const DevicePrefix)).storage;
        if first.is_null() {
            0
        } else {
            (*first).max_capacity
        }
    }

    /// Children of `parent` on `storage`. Each node libmtp returns is freed here.
    ///
    /// SAFETY: `dev` must be an open device handle.
    unsafe fn list(&self, dev: Dev, storage: u32, parent: u32) -> Vec<Entry> {
        let head = (self.files_and_folders)(dev, storage, parent);
        if head.is_null() {
            (self.clear_errorstack)(dev);
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut cur = head;
        while !cur.is_null() {
            let next = (*cur).next;
            let name = if (*cur).filename.is_null() {
                String::new()
            } else {
                CStr::from_ptr((*cur).filename).to_string_lossy().into_owned()
            };
            out.push(Entry {
                id: (*cur).item_id,
                name,
                folder: (*cur).filetype == FILETYPE_FOLDER,
            });
            (self.destroy_file)(cur);
            cur = next;
        }
        out
    }
}

/// Copies a string libmtp allocated, then frees it.
///
/// SAFETY: `ptr` must be null or a NUL-terminated string allocated with malloc.
unsafe fn take_string(ptr: *mut c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let s = CStr::from_ptr(ptr).to_string_lossy().into_owned();
    libc::free(ptr.cast());
    s
}

/// USB position of a phone; stable while it stays plugged in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct UsbKey {
    bus: u32,
    devnum: u8,
}

impl UsbKey {
    fn of(raw: &RawDevice) -> Self {
        Self {
            bus: raw.bus_location,
            devnum: raw.devnum,
        }
    }
}

#[derive(Clone)]
struct CachedIdentity {
    id: String,
    name: String,
    kind: &'static str,
}

/// One file or folder as libmtp lists it.
struct Entry {
    id: u32,
    name: String,
    folder: bool,
}

// ============================================================================
// libmtp photo provider
// ============================================================================

/// Photos on one libmtp phone. The phone is opened by `enumerate_photos`, stays
/// open for the import's `remove_source` calls, and is released on drop.
struct MtpPhotoProvider {
    api: Arc<Api>,
    key: UsbKey,
    should_delete_from_phone: DeleteFlag,
    session: Mutex<Option<Session>>,
}

/// An open phone plus the files staged from it.
struct Session {
    dev: Dev,
    temp_dir: PathBuf,
    /// Staged temp path → MTP object id, for delete-after-import.
    staged: HashMap<PathBuf, u32>,
}

// SAFETY: the device handle is used only while the provider's mutex is held, so
// no two threads touch it at once.
unsafe impl Send for Session {}

impl MtpPhotoProvider {
    /// Finds this phone on the bus again and opens it.
    fn open(&self) -> Option<Dev> {
        let mut raw = self
            .api
            .detect_raw_devices()
            .into_iter()
            .find(|r| UsbKey::of(r) == self.key)?;
        // SAFETY: `raw` is a fresh copy of a libmtp entry.
        let dev = unsafe { (self.api.open_raw)(&mut raw) };
        (!dev.is_null()).then_some(dev)
    }

    /// Walks one storage: photo folders at the top level (DCIM, Pictures, or any
    /// folder holding images directly), then up to `MAX_MTP_DEPTH` levels below.
    fn walk_storage(&self, session: &mut Session, storage: u32, out: &mut Vec<PathBuf>) {
        // SAFETY: the session's device is open while the session exists.
        let top = unsafe { self.api.list(session.dev, storage, FILES_AND_FOLDERS_ROOT) };
        for folder in top.iter().filter(|e| e.folder) {
            let named = PHOTO_FOLDERS.iter().any(|p| p.eq_ignore_ascii_case(&folder.name));
            if named || self.has_images(session, storage, folder.id) {
                self.walk(session, storage, folder.id, 0, out);
            }
        }
    }

    fn has_images(&self, session: &Session, storage: u32, folder: u32) -> bool {
        // SAFETY: as above.
        unsafe { self.api.list(session.dev, storage, folder) }
            .iter()
            .any(|e| !e.folder && device_importer::is_image_name(&e.name))
    }

    fn walk(&self, session: &mut Session, storage: u32, folder: u32, depth: u32, out: &mut Vec<PathBuf>) {
        if depth > MAX_MTP_DEPTH {
            return;
        }
        // SAFETY: as above.
        let entries = unsafe { self.api.list(session.dev, storage, folder) };
        for e in entries {
            if e.folder {
                if !SKIP_FOLDERS.iter().any(|s| s.eq_ignore_ascii_case(&e.name)) {
                    self.walk(session, storage, e.id, depth + 1, out);
                }
            } else if device_importer::is_image_name(&e.name) {
                if let Some(path) = self.stage(session, e.id, &e.name) {
                    out.push(path);
                }
            }
        }
    }

    /// Copies one object into the session's temp folder.
    fn stage(&self, session: &mut Session, obj_id: u32, name: &str) -> Option<PathBuf> {
        let dest = session
            .temp_dir
            .join(format!("{:05}_{}", session.staged.len(), safe_file_name(name)));
        let dest_c = CString::new(dest.as_os_str().as_encoded_bytes()).ok()?;
        // SAFETY: open device; the path is NUL-terminated; no progress callback.
        let rc = unsafe {
            (self.api.get_file_to_file)(
                session.dev,
                obj_id,
                dest_c.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if rc != 0 || !dest.is_file() {
            // SAFETY: open device.
            unsafe { (self.api.clear_errorstack)(session.dev) };
            let _ = fs::remove_file(&dest);
            return None;
        }
        session.staged.insert(dest.clone(), obj_id);
        Some(dest)
    }
}

impl IPhotoProvider for MtpPhotoProvider {
    fn enumerate_photos(&self) -> Vec<PathBuf> {
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let Some(dev) = self.open() else {
                return Vec::new();
            };
            let Some(temp_dir) = make_temp_dir() else {
                // SAFETY: `dev` was opened above and is not stored anywhere.
                unsafe { (self.api.release)(dev) };
                return Vec::new();
            };
            *guard = Some(Session {
                dev,
                temp_dir,
                staged: HashMap::new(),
            });
        }
        let Some(session) = guard.as_mut() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // SAFETY: open device.
        for storage in unsafe { self.api.storage_ids(session.dev) } {
            self.walk_storage(session, storage, &mut out);
        }
        out
    }

    fn remove_source(&self, path: &Path) -> bool {
        // The staged temp copy always goes.
        let _ = fs::remove_file(path);
        if !(self.should_delete_from_phone)() {
            return false;
        }
        let guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = guard.as_ref() else {
            return false;
        };
        let Some(&obj_id) = session.staged.get(path) else {
            return false;
        };
        // SAFETY: open device.
        let ok = unsafe { (self.api.delete_object)(session.dev, obj_id) } == 0;
        if !ok {
            // SAFETY: open device.
            unsafe { (self.api.clear_errorstack)(session.dev) };
        }
        ok
    }
}

impl Drop for MtpPhotoProvider {
    fn drop(&mut self) {
        let session = self.session.get_mut().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(session) = session {
            let _ = fs::remove_dir_all(&session.temp_dir);
            // SAFETY: the device was opened by this provider and is released once.
            unsafe { (self.api.release)(session.dev) };
        }
    }
}

/// A private (0700) staging folder under the system temp dir.
fn make_temp_dir() -> Option<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let base = std::env::temp_dir().join("autoingest_mtp");
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&base).ok()?;
    let dir = base.join(uuid::Uuid::new_v4().simple().to_string());
    fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
    Some(dir)
}

/// The last path component of a name the phone reported, so a name such as
/// `../x.jpg` cannot place a staged file outside the staging folder.
fn safe_file_name(name: &str) -> String {
    Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("photo")
        .to_string()
}

// ============================================================================
// GVfs fallback
// ============================================================================

/// MTP and gphoto2 mounts GVfs exposes for this user, as devices.
fn enumerate_via_gvfs(should_delete_from_phone: &DeleteFlag) -> Vec<DeviceIdentity> {
    gvfs_mtp_mount_dirs()
        .into_iter()
        .map(|mp| {
            let dir_name = mp
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("MTP device")
                .to_string();
            let serial = parse_gvfs_serial(&dir_name);
            let name = parse_gvfs_name(&dir_name).unwrap_or_else(|| dir_name.clone());
            let (id, kind) = if serial.is_empty() {
                (format!("WEAK:MTP:{}:{}", name.to_uppercase(), dir_name), "Phone-weak")
            } else {
                (format!("MTP:{}:{}", serial, name.to_uppercase()), "Phone")
            };
            DeviceIdentity {
                id,
                display_name: name,
                kind: kind.to_string(),
                photos: Arc::new(GvfsPhotoProvider {
                    root: mp,
                    should_delete_from_phone: should_delete_from_phone.clone(),
                }),
            }
        })
        .collect()
}

/// GVfs mount folders: `$XDG_RUNTIME_DIR/gvfs` (or `/run/user/<uid>/gvfs`) and
/// the older `~/.gvfs`.
fn gvfs_mtp_mount_dirs() -> Vec<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        // SAFETY: getuid has no preconditions and cannot fail.
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() })));
    let mut out = Vec::new();
    scan_gvfs_dir(&runtime.join("gvfs"), &mut out);
    if let Some(home) = dirs::home_dir() {
        scan_gvfs_dir(&home.join(".gvfs"), &mut out);
    }
    out
}

fn scan_gvfs_dir(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for p in entries.flatten().map(|e| e.path()) {
        let is_phone = p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("mtp:") || n.starts_with("gphoto2:"));
        if is_phone && p.is_dir() {
            out.push(p);
        }
    }
}

/// The serial from a `mtp:host=Vendor_Model_SERIAL` mount name. Names of the form
/// `mtp:host=%5Busb%3A001%2C004%5D` carry a USB address instead, which changes
/// from port to port, so they yield no serial.
fn parse_gvfs_serial(dir_name: &str) -> String {
    let Some(idx) = dir_name.find("host=") else {
        return String::new();
    };
    let host = url_decode(&dir_name[idx + 5..]);
    if host.starts_with('[') {
        return String::new();
    }
    host.rsplit_once('_')
        .map(|(_, serial)| serial.to_string())
        .unwrap_or_default()
}

/// The vendor and model from a `mtp:host=Vendor_Model_SERIAL` mount name.
fn parse_gvfs_name(dir_name: &str) -> Option<String> {
    let host = url_decode(&dir_name[dir_name.find("host=")? + 5..]);
    let (name, _serial) = host.rsplit_once('_')?;
    Some(name.replace('_', " "))
}

/// Decodes `%XX` escapes as UTF-8.
fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A GVfs-mounted phone, read as plain files.
struct GvfsPhotoProvider {
    root: PathBuf,
    should_delete_from_phone: DeleteFlag,
}

impl IPhotoProvider for GvfsPhotoProvider {
    fn enumerate_photos(&self) -> Vec<PathBuf> {
        device_importer::find_photos_on_root(&self.root)
    }

    fn remove_source(&self, path: &Path) -> bool {
        (self.should_delete_from_phone)() && fs::remove_file(path).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gvfs_names_parse() {
        let dir = "mtp:host=Google_Pixel_7_2A111FDH200ABC";
        assert_eq!(parse_gvfs_serial(dir), "2A111FDH200ABC");
        assert_eq!(parse_gvfs_name(dir).as_deref(), Some("Google Pixel 7"));
        // A bus address is not a serial.
        assert_eq!(parse_gvfs_serial("mtp:host=%5Busb%3A001%2C004%5D"), "");
        assert_eq!(parse_gvfs_serial("gphoto2:host=Canon"), "");
    }

    #[test]
    fn url_decode_handles_utf8_and_stray_percent() {
        assert_eq!(url_decode("caf%C3%A9"), "café");
        assert_eq!(url_decode("100%"), "100%");
        assert_eq!(url_decode("%zz"), "%zz");
    }

    #[test]
    fn staged_names_stay_in_the_staging_folder() {
        assert_eq!(safe_file_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_file_name("IMG_0001.JPG"), "IMG_0001.JPG");
        assert_eq!(safe_file_name(".."), "photo");
        assert_eq!(safe_file_name(""), "photo");
    }
}
