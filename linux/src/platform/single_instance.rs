//! Single-instance guard. Linux analog of the C# `Mutex(true, "AutoIngest_SingleInstance")`.
//!
//! The `single-instance` crate uses a Unix domain socket in `XDG_RUNTIME_DIR` (or a
//! fallback lockfile) to detect a running instance. If `acquire()` returns `false`,
//! the second instance should show the user a message and exit.

use single_instance::SingleInstance;

const INSTANCE_ID: &str = "autoingest@dcos.net";

/// Acquire the single-instance lock. Returns `Some(_)` if acquired (the underlying
/// `SingleInstance` must be kept alive for the lifetime of the program), or `None`
/// if another instance is already running.
pub fn acquire() -> Option<SingleInstance> {
    let si = SingleInstance::new(INSTANCE_ID).ok()?;
    if si.is_single() {
        Some(si)
    } else {
        None
    }
}
