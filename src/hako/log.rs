//! Leveled logging API.
//!
//! Rust port of the C++ `hako::log::add` (declared in `include/hako_log.hpp`).
//!
//! The C++ implementation appends a leveled log entry into the log queue that
//! lives inside the process-wide [`HakoMasterData`] shared-memory segment. This
//! port mirrors that design: `add()` takes a global handle to the current
//! master data, refuses to log while the data-exclusive master lock is held
//! (the shared-memory log queue is protected by that lock, so appending to it
//! from a lock holder would deadlock or corrupt the queue), and otherwise
//! forwards the formatted entry to
//! [`HakoMasterData::add_log_internal`].
//!
//! Callers use the [`HAKO_LOG_INFO`] / [`HAKO_LOG_WARN`] / [`HAKO_LOG_ERROR`]
//! helpers, which expand to a call to [`add`] with the file, line and function
//! fixed up — exactly as the C++ `#define` macros do.
//!
//! # Safety / locking contract
//!
//! The C++ header documents in Japanese that this API must **not** be called
//! from within a lock section: it does so because
//! [`HakoMasterData::add_log_internal`] appends into a queue guarded by the
//! master lock. [`add`] honors that contract by checking [`HakoMasterData::is_locked`]
//! and discarding the entry (printing a warning to stderr) when a lock is held.

use crate::config::HAKO_LOGGER_DIRPATH;
use crate::data::hako_master_data::HakoMasterData;

use std::sync::OnceLock;

/// Wrapper marking the master-data global as `Send + Sync` for the life of the
/// process. The master-data segment is written exactly once (during
/// `hako::init`) and lives until process exit, so a leaked `'static` view is
/// sound to share across threads even though `HakoMasterData` itself holds raw
/// pointers.
struct SyncHakoMasterData(HakoMasterData);
unsafe impl Send for SyncHakoMasterData {}
unsafe impl Sync for SyncHakoMasterData {}

/// Global, process-wide handle to the master-data shared-memory segment.
///
/// This mirrors the C++ `static std::shared_ptr<hako::data::HakoMasterData>`
/// `master_data_ptr`. It is created via [`set_master_data`] exactly once during
/// `hako::init`, so a [`OnceLock`] with the `SyncHakoMasterData` marker above
/// is sufficient and sound.
static MASTER_DATA: OnceLock<SyncHakoMasterData> = OnceLock::new();

/// Register the master-data segment that the logger appends into.
///
/// Called by the factory functions (`hako::init`, etc.) once the shared-memory
/// segment has been created or attached.
pub(crate) fn set_master_data(data: Box<HakoMasterData>) {
    let _ = MASTER_DATA.set(SyncHakoMasterData(*data)).ok();
}

/// Fetch the current global master-data handle, if registered.
///
/// Returns a reference to the stored master data; the caller may inspect it
/// but must not drop or clone it.
pub(crate) fn master_data() -> Option<&'static HakoMasterData> {
    MASTER_DATA.get().map(|inner| &inner.0)
}

/// Initialize the logger for the given logical `id`.
///
/// Best-effort: creates the shared log directory
/// (`HAKO_LOGGER_DIRPATH`, e.g. `./log/`). Idempotent — an existing directory is
/// not an error — matching the C++ `(void)mkdir(...)` call that ignores `EEXIST`.
pub fn init(_id: &str) {
    let _ = std::fs::create_dir_all(format!("{HAKO_LOGGER_DIRPATH}/"));
}

/// Append a leveled log entry to the shared-memory log queue.
///
/// C++ signature: `void hako::log::add(const char* level, const char* file,
/// int line, const char* function, const char* format, ...)` — the Rust port
/// replaces the variadic `...` with a pre-formatted string, letting callers use
/// `format!` / `{}` placeholders directly.
///
/// Behavior matches the C++ implementation:
/// - If no master-data segment is registered, the entry is dropped silently.
/// - If the data-exclusive master lock is held, the entry is discarded (a
///   warning is printed to stderr) to honor the "do not log under lock"
///   contract, since [`HakoMasterData::add_log_internal`] appends into a
///   queue guarded by that lock.
/// - Otherwise the entry is forwarded to
///   [`HakoMasterData::add_log_internal`], which prepends
///   `[LEVEL [file:line func]]` and enqueues it.
pub fn add(level: &str, file: &str, line: u32, function: &str, format: &str) {
    let master = match master_data() {
        Some(m) => m,
        None => return,
    };
    if master.is_locked() {
        eprintln!("WARN: hako log is discarded because of master lock is locked....");
        return;
    }
    master.add_log_internal(level, file, line, function, format);
}

/// Format + log an INFO-level message.
///
/// Mirrors the C++ `HAKO_LOG_INFO(...)` macro.
#[macro_export]
macro_rules! hako_log_info {
    ($($arg:tt)*) => {
        $crate::hako::log::add("INFO", file!(), line!(), function!(), format!($($arg)*).to_string())
    };
}

/// Format + log a WARN-level message.
///
/// Mirrors the C++ `HAKO_LOG_WARN(...)` macro.
#[macro_export]
macro_rules! hako_log_warn {
    ($($arg:tt)*) => {
        $crate::hako::log::add("WARN", file!(), line!(), function!(), format!($($arg)*).to_string())
    };
}

/// Format + log an ERROR-level message.
///
/// Mirrors the C++ `HAKO_LOG_ERROR(...)` macro.
#[macro_export]
macro_rules! hako_log_error {
    ($($arg:tt)*) => {
        $crate::hako::log::add("ERROR", file!(), line!(), function!(), format!($($arg)*).to_string())
    };
}

/// Format + log an ERROR-level message.

/// Format + log an INFO-level message.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_without_master_data_is_safe_no_panic() {
        // With no master-data registered, add() must silently return.
        add("INFO", file!(), 1, "test", "no master");
    }
}
