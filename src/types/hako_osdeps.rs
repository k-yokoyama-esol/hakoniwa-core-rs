//! OS-specific dependencies and utilities

#[cfg(unix)]
pub type PidType = i32;

#[cfg(windows)]
pub type PidType = u32;

/// Microsecond sleep
#[inline]
pub fn usleep(microseconds: u64) {
    std::thread::sleep(std::time::Duration::from_micros(microseconds));
}

/// Get current process ID
///
/// `std::process::id()` is platform-independent and returns the OS process id,
/// which the master lock records as its owner pid. The previous Windows
/// placeholder returned `0`, which the master-lock recovery logic treats as
/// "not captured" and broke stale-lock detection; the real pid is required.
#[inline]
pub fn get_pid() -> PidType {
    std::process::id() as PidType
}
