//! Leveled logging API.
//!
//! Rust port of the C++ `hako::log::add` (declared in `include/hako_log.hpp`).
//! Like the C++ implementation, `add()` appends a leveled entry into the log
//! queue inside the process-wide [`HakoMasterData`] shared-memory segment.
//!
//! # Safety / locking contract
//!
//! The queue is guarded by the data-exclusive master lock, so this API must
//! **not** be called from within a lock section (the C++ header documents the
//! same rule). [`add`] honors it by checking [`HakoMasterData::is_locked`]
//! and discarding the entry (with a stderr warning) when a lock is held.
//!
//! Callers use the [`hako_log_info!`] / [`hako_log_warn!`] / [`hako_log_error!`]
//! helpers, which expand to a call to [`add`] with the file, line and function
//! filled in — exactly as the C++ `#define` macros do.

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_without_master_data_is_safe_no_panic() {
        // With no master-data registered, add() must silently return.
        add("INFO", file!(), 1, "test", "no master");
    }
}
