//! Process-context identity.
//!
//! Rust port of the C++ `hako_context.hpp` `HakoContext` class. A `HakoContext`
//! captures the current process's ID and answers whether another PID (or
//! another context) refers to the same process. This is used by the RPC layer
//! to short-circuit calls that would otherwise loop back to the sender (a
//! process talking to itself).
//!
//! The C++ constructor captures the PID once at construction time; we do the
//! same via [`crate::types::hako_osdeps::get_pid`].

use crate::types::hako_osdeps::get_pid;
use crate::types::hako_osdeps::PidType;

/// The current process identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HakoContext {
    pid: PidType,
}

impl HakoContext {
    /// Create a context capturing the current process ID.
    ///
    /// This mirrors the C++ default constructor, which records the PID of the
    /// calling process (via `getpid()` on Unix / `GetCurrentProcessId()` on
    /// Windows).
    pub fn new() -> Self {
        Self { pid: get_pid() }
    }

    /// Return the captured process ID.
    pub fn get_pid(&self) -> PidType {
        self.pid
    }

    /// Return whether the other context refers to the same process.
    pub fn is_same(&self, other: &HakoContext) -> bool {
        other.pid == self.pid
    }

    /// Return whether the given PID refers to the same process.
    pub fn is_same_pid(&self, pid: PidType) -> bool {
        pid == self.pid
    }
}

impl Default for HakoContext {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_context_matches_current_pid() {
        let ctx = HakoContext::new();
        assert_eq!(ctx.get_pid(), get_pid());
    }

    #[test]
    fn same_process_is_same() {
        let a = HakoContext::new();
        let b = HakoContext::new();
        assert!(a.is_same(&b));
    }

    #[test]
    fn current_pid_is_same() {
        let ctx = HakoContext::new();
        assert!(ctx.is_same_pid(get_pid()));
        assert!(ctx.is_same(&ctx));
    }

    #[test]
    fn nonexistent_pid_is_not_same() {
        let ctx = HakoContext::new();
        let fake = PidType::MAX;
        assert!(!ctx.is_same_pid(fake));
    }

    #[test]
    fn default_matches_new() {
        let a = HakoContext::default();
        let b = HakoContext::new();
        assert!(a.is_same(&b));
    }
}
