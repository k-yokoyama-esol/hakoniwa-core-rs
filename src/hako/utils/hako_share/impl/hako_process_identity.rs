//! Process identity classification.
//!
//! Rust port of the C++ `hako_process_identity.{hpp,cpp}`.
//!
//! The C++ module identifies a running process two ways:
//! * `hako_current_process_identity` captures the PID of the calling process
//!   plus a monotonically increasing *start token* that the kernel derives
//!   from the process creation time. This is what `hako_sem_flock` records
//!   when a process takes the master lock, so that a stale lock left behind by
//!   a crashed owner can be told apart from a lock still held by a live
//!   process (the PID may have been recycled).
//! * `hako_check_process_identity` answers whether a previously captured
//!   identity still refers to a live process, matching the recorded start
//!   token against the live process.
//!
//! The tricky classification lives in the pure [`classify_lookup`] seam, which
//! is kept out of the platform-specific lookup code so it can be unit tested
//! without spawning or poking at other processes. It mirrors the C++
//! `hako::utils::process_identity::detail::classify_lookup`.
//!
//! The platform-specific start-token lookup is implemented for Linux via the
//! `/proc/<pid>/stat` file, mirroring the C++ POSIX `#else` branch. Other
//! platforms return [`HakoProcessIdentityStatus::Unknown`] via
//! [`hako_check_process_identity`] because an empty token fails the
//! pre-check in that function.

use crate::types::hako_osdeps::get_pid;

/// The kernel-derived start token used to identify a process instance.
///
/// Mirrors the C++ `hako::utils::process_identity::detail::process_start_token`
/// start-token concept: a monotonically increasing value derived from the
/// process creation time, unique for the lifetime of a given PID.
pub type StartToken = u64;

/// Classification of a captured process identity.
///
/// Mirrors the C++ `HakoProcessIdentityStatus` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HakoProcessIdentityStatus {
    /// The identity refers to a live, still-running process.
    Alive,
    /// The process is gone (its PID is missing or has exited).
    Dead,
    /// The liveness could not be determined (permission/lookup failure).
    Unknown,
}

/// A captured process identity: the PID plus the start token observed when it
/// was captured.
///
/// Mirrors the C++ `HakoProcessIdentity` struct, whose fields are
/// `int64_t pid` and `uint64_t start_token`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HakoProcessIdentity {
    /// The process ID. `0` denotes "not captured".
    pub pid: i64,
    /// The kernel-derived start token observed at capture time.
    pub start_token: StartToken,
}

impl HakoProcessIdentity {
    /// Capture the identity of the current process.
    ///
    /// Returns `Ok(identity)` on success, or an error string when the start
    /// token cannot be looked up. The C++ `hako_current_process_identity`
    /// returns `false` in that case; this mirrors that with an `Err`.
    pub fn current() -> Result<Self, String> {
        let mut identity = HakoProcessIdentity::default();
        identity.pid = get_pid() as i64;
        identity.start_token = process_start_token(identity.pid)?;
        Ok(identity)
    }
}

/// Look up the start token of a process from `/proc/<pid>/stat`.
///
/// Mirrors the C++ `hako::utils::process_identity::detail::process_start_token`
/// POSIX branch, which parses `/proc/<pid>/stat` and returns the value of field
/// 22 (`starttime`) as the start token. Returns an error string when the file
/// cannot be read or parsed, matching the C++ `false`-returns on failure.
#[cfg(unix)]
fn process_start_token(pid: i64) -> Result<StartToken, String> {
    if pid <= 0 {
        return Err(format!("negative or zero pid {}", pid));
    }
    let path = format!("/proc/{}/stat", pid);
    let line =
        std::fs::read_to_string(&path).map_err(|e| format!("failed to read {}: {}", path, e))?;

    // The command field (field 2) is wrapped in parentheses and may itself
    // contain spaces or closing parentheses. The C++ code locates the last
    // `)` and parses the fields that follow it.
    let end_comm = line
        .rfind(')')
        .ok_or_else(|| format!("{} has no closing paren", path))?;
    if end_comm + 2 >= line.len() {
        return Err(format!("{} too short to contain fields", path));
    }

    // After the closing paren comes a space then the single-character process
    // state. We read fields 3..=22 by counting tokens in the remainder of the
    // line; field 22 is `starttime`, the start token.
    let remainder = &line[end_comm + 2..];
    let mut tokens = remainder.split_whitespace();
    let mut token_value: Option<u64> = None;
    for field in 3..=22 {
        match tokens.next() {
            Some(value) if field == 22 => {
                token_value = value.parse().ok();
            }
            Some(_) => { /* skip intermediate fields */ }
            None => {
                return Err(format!("{} truncated before field 22", path));
            }
        }
    }

    token_value.ok_or_else(|| format!("{} field 22 not numeric", path))
}

/// Windows start-token lookup: the process creation time as a 64-bit
/// FILETIME (100ns ticks since 1601-01-01), obtained via `GetProcessTimes`.
///
/// This mirrors the Linux `starttime` role: a value derived from process
/// creation that distinguishes a recycled PID from the original owner. The
/// handle is opened with `PROCESS_QUERY_LIMITED_INFORMATION`, which succeeds
/// for most live processes without elevated rights.
#[cfg(windows)]
fn process_start_token(pid: i64) -> Result<StartToken, String> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32) };
    if handle.is_null() {
        let last_error = unsafe { GetLastError() };
        if last_error == ERROR_INVALID_PARAMETER {
            return Err(format!("process {} does not exist", pid));
        }
        return Err(format!(
            "failed to open process {}: win32 error {}",
            pid, last_error
        ));
    }
    let mut creation = 0u64;
    let mut exit = 0u64;
    let mut kernel = 0u64;
    let mut user = 0u64;
    let ok = unsafe {
        GetProcessTimes(
            handle,
            &mut creation as *mut u64 as *mut _,
            &mut exit as *mut u64 as *mut _,
            &mut kernel as *mut u64 as *mut _,
            &mut user as *mut u64 as *mut _,
        )
    };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        let last_error = unsafe { GetLastError() };
        if last_error == ERROR_ACCESS_DENIED {
            return Err(format!(
                "access denied reading start time of process {}",
                pid
            ));
        }
        return Err(format!(
            "failed to read start time of process {}: win32 error {}",
            pid, last_error
        ));
    }
    if creation == 0 {
        return Err(format!("process {} has a zero creation time", pid));
    }
    Ok(creation)
}

/// Whether `identity` still refers to a live process.
///
/// Mirrors the C++ `hako_check_process_identity`. Returns
/// [`HakoProcessIdentityStatus::Unknown`] when the captured identity is empty
/// (as the C++ reference does for `pid <= 0` or `start_token == 0`).
///
/// For a non-empty identity the caller sends a `kill(pid, 0)` probe and, when
/// the process is reachable, compares the recorded start token against the
/// token read from `/proc`.
pub fn hako_check_process_identity(identity: &HakoProcessIdentity) -> HakoProcessIdentityStatus {
    if identity.pid <= 0 || identity.start_token == 0 {
        return HakoProcessIdentityStatus::Unknown;
    }

    // Mirror the C++ probe: `kill(pid, 0)` reports liveness without delivering a
    // signal. `ESRCH` means the PID is definitely missing; `EPERM` means the
    // PID exists but we lack permission to signal it, so we fall through to the
    // start-token comparison.
    #[cfg(unix)]
    {
        let probe = unsafe { libc::kill(identity.pid as i32, 0) };
        if probe != 0 {
            let last_errno = unsafe { *libc::__errno_location() };
            match last_errno {
                libc::ESRCH => {
                    return classify_lookup(true, false, false, identity.start_token, 0);
                }
                libc::EPERM => { /* exists but unauthorized; compare tokens */ }
                _ => {
                    return HakoProcessIdentityStatus::Unknown;
                }
            }
        }
    }
    // Windows equivalent of the `kill(pid, 0)` probe: `OpenProcess` fails with
    // `ERROR_INVALID_PARAMETER` when the PID no longer exists. Access-denied
    // means the process is alive but not openable, so - like `EPERM` - we fall
    // through to the start-token comparison.
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_INVALID_PARAMETER};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let handle =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, identity.pid as u32) };
        if handle.is_null() {
            let last_error = unsafe { GetLastError() };
            if last_error == ERROR_INVALID_PARAMETER {
                return classify_lookup(true, false, false, identity.start_token, 0);
            }
            return HakoProcessIdentityStatus::Unknown;
        }
        unsafe { CloseHandle(handle) };
    }

    match process_start_token(identity.pid) {
        Ok(actual) => classify_lookup(false, true, false, identity.start_token, actual),
        Err(_) => classify_lookup(false, false, false, identity.start_token, 0),
    }
}

/// Classification of a failed or partial process lookup.
///
/// Pure seam shared by the platform-specific lookup paths. Mirrors the C++
/// `hako::utils::process_identity::detail::classify_lookup`.
///
/// * `definitely_missing` — the lookup returned an unambiguous "no such
///   process" (e.g. `kill(pid, 0)` reporting `ESRCH`).
/// * `lookup_succeeded` — the start token was read successfully.
/// * `terminated` — the process has exited (as opposed to still running).
/// * `expected_start_token` — the token recorded by the owner.
/// * `actual_start_token` — the token observed for the PID today.
pub fn classify_lookup(
    definitely_missing: bool,
    lookup_succeeded: bool,
    terminated: bool,
    expected_start_token: StartToken,
    actual_start_token: StartToken,
) -> HakoProcessIdentityStatus {
    if definitely_missing || (lookup_succeeded && terminated) {
        return HakoProcessIdentityStatus::Dead;
    }
    if !lookup_succeeded || expected_start_token == 0 || actual_start_token == 0 {
        return HakoProcessIdentityStatus::Unknown;
    }
    if actual_start_token == expected_start_token {
        HakoProcessIdentityStatus::Alive
    } else {
        HakoProcessIdentityStatus::Dead
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_lookup_definitely_missing_is_dead() {
        assert_eq!(
            classify_lookup(true, false, false, 123, 0),
            HakoProcessIdentityStatus::Dead
        );
    }

    #[test]
    fn classify_lookup_succeeded_and_terminated_is_dead() {
        assert_eq!(
            classify_lookup(false, true, true, 123, 0),
            HakoProcessIdentityStatus::Dead
        );
    }

    #[test]
    fn classify_lookup_failure_is_unknown() {
        assert_eq!(
            classify_lookup(false, false, false, 123, 0),
            HakoProcessIdentityStatus::Unknown
        );
    }

    #[test]
    fn classify_lookup_empty_tokens_are_unknown() {
        assert_eq!(
            classify_lookup(false, true, false, 0, 123),
            HakoProcessIdentityStatus::Unknown
        );
        assert_eq!(
            classify_lookup(false, true, false, 123, 0),
            HakoProcessIdentityStatus::Unknown
        );
    }

    #[test]
    fn classify_lookup_matching_token_is_alive() {
        assert_eq!(
            classify_lookup(false, true, false, 123, 123),
            HakoProcessIdentityStatus::Alive
        );
    }

    #[test]
    fn classify_lookup_reused_pid_with_different_token_is_dead() {
        assert_eq!(
            classify_lookup(false, true, false, 123, 124),
            HakoProcessIdentityStatus::Dead
        );
    }

    #[test]
    fn check_process_identity_empty_is_unknown() {
        assert_eq!(
            hako_check_process_identity(&HakoProcessIdentity::default()),
            HakoProcessIdentityStatus::Unknown
        );
    }

    #[test]
    fn check_current_identity_is_alive() {
        // The current process must always be reachable and its start token must
        // match what `/proc` reports, so it is reported as `Alive`.
        let identity = HakoProcessIdentity::current().expect("current identity is capturable");
        assert!(identity.pid > 0);
        assert!(identity.start_token != 0);
        assert_eq!(
            hako_check_process_identity(&identity),
            HakoProcessIdentityStatus::Alive
        );
    }

    #[test]
    fn reused_current_identity_with_different_token_is_dead() {
        let mut identity = HakoProcessIdentity::current().unwrap();
        // Increment the token so it no longer matches the live process.
        identity.start_token += 1;
        assert_eq!(
            hako_check_process_identity(&identity),
            HakoProcessIdentityStatus::Dead
        );
    }

    #[test]
    fn process_start_token_for_current_pid_matches_current() {
        let identity = HakoProcessIdentity::current().unwrap();
        let actual = process_start_token(identity.pid).unwrap();
        assert_eq!(actual, identity.start_token);
    }

    #[test]
    fn process_start_token_rejects_non_positive_pid() {
        assert!(process_start_token(0).is_err());
        assert!(process_start_token(-1).is_err());
    }

    #[test]
    fn process_start_token_missing_pid_is_err() {
        // A PID that does not exist (e.g. `2^31` on Linux, or any unlikely PID
        // at the top of the addressable range) cannot be read.
        let result = process_start_token(i64::MAX);
        assert!(result.is_err());
    }
}
