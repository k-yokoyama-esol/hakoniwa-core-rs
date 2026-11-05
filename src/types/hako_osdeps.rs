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
#[inline]
pub fn get_pid() -> PidType {
    #[cfg(unix)]
    {
        std::process::id() as i32
    }
    #[cfg(windows)]
    {
        0 // Placeholder for Windows
    }
}
