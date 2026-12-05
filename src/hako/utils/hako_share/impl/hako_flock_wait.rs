//! Bounded file-lock wait helpers.
//!
//! Rust port of the C++ `hako_flock_wait.{hpp,cpp}`. The C++ file-lock acquire
//! loops until the lock is released, which can block forever. These helpers let
//! a single thread opt into a *bounded* wait: while a `HakoFlockWaitScope` is
//! live on the current thread, `hako_flock_wait_checkpoint` raises an error
//! when the configured timeout elapses or an external interruption flag is
//! observed, instead of blocking indefinitely.
//!
//! The only state involved is thread-local (`wait_enabled` and the active
//! `HakoFlockWaitOptions`), so this module contains no OS dependency of its own.
//! The `interrupted` flag is borrowed from the caller and must stay valid for
//! the lifetime of the active scope.

use core::ptr::NonNull;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

thread_local! {
    static WAIT_ENABLED: AtomicBool = const { AtomicBool::new(false) };
    static WAIT_OPTIONS: RefCell<HakoFlockWaitOptions> = RefCell::new(HakoFlockWaitOptions::default());
}

/// Classification of a failed bounded file-lock wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HakoFlockWaitErrorType {
    Timeout,
    Interrupted,
    SystemError,
}

/// Error raised by `hako_flock_wait_checkpoint` when a bounded wait fails.
///
/// Mirrors the C++ `HakoFlockWaitError : std::runtime_error`, carrying the
/// [`HakoFlockWaitErrorType`] from the original `type()` accessor.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct HakoFlockWaitError {
    error_type: HakoFlockWaitErrorType,
    message: String,
}

impl HakoFlockWaitError {
    pub fn new(error_type: HakoFlockWaitErrorType, message: &str) -> Self {
        Self {
            error_type,
            message: message.to_string(),
        }
    }

    /// Raised when the configured timeout elapses while waiting.
    pub fn timeout() -> Self {
        Self::new(HakoFlockWaitErrorType::Timeout, "file-lock wait timed out")
    }

    /// Raised when an external interruption flag is observed while waiting.
    pub fn interrupted() -> Self {
        Self::new(
            HakoFlockWaitErrorType::Interrupted,
            "file-lock wait interrupted",
        )
    }

    /// The classification of this error.
    ///
    /// Mirrors the C++ `HakoFlockWaitError::type()` accessor.
    pub fn error_type(&self) -> HakoFlockWaitErrorType {
        self.error_type
    }
}

impl std::fmt::Display for HakoFlockWaitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for HakoFlockWaitError {}

/// Options that configure a bounded file-lock wait for the current thread.
///
/// Mirrors the C++ `HakoFlockWaitOptions` struct. `interrupted` borrows a
/// caller-owned counter that the waiter polls: when it is non-zero the wait is
/// considered interrupted. The C++ field was a `const volatile sig_atomic_t*`,
/// represented here as a non-owning pointer to an `AtomicI32`.
#[derive(Debug, Clone, Copy, Default)]
pub struct HakoFlockWaitOptions {
    pub timeout_ms: u32,
    pub interrupted: Option<NonNull<AtomicI32>>,
}

/// RAII scope that enables a bounded file-lock wait for the current thread.
///
/// Constructing a scope restores the previous thread-local state on drop, so
/// scopes may be nested and only the innermost active scope is observed while
/// it is live. Mirrors the C++ `HakoFlockWaitScope`.
pub struct HakoFlockWaitScope {
    had_previous: bool,
    previous_options: HakoFlockWaitOptions,
}

impl HakoFlockWaitScope {
    pub fn new(options: HakoFlockWaitOptions) -> Self {
        let previous_options = WAIT_OPTIONS.with(|cell| *cell.borrow());
        let had_previous = WAIT_ENABLED.with(|cell| cell.swap(true, Ordering::Relaxed));
        WAIT_OPTIONS.with(|cell| *cell.borrow_mut() = options);
        Self {
            had_previous,
            previous_options,
        }
    }
}

impl Drop for HakoFlockWaitScope {
    fn drop(&mut self) {
        WAIT_OPTIONS.with(|cell| *cell.borrow_mut() = self.previous_options);
        WAIT_ENABLED.with(|cell| cell.store(self.had_previous, Ordering::Relaxed));
    }
}

/// Returns `true` when a bounded file-lock wait is currently active on the
/// calling thread. Returns `false` by default, preserving the historical
/// blocking behaviour for callers that never create a scope.
pub fn hako_flock_wait_is_enabled() -> bool {
    WAIT_ENABLED.with(|cell| cell.load(Ordering::Relaxed))
}

/// Returns the current time as milliseconds since the UNIX epoch.
pub fn hako_flock_wait_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Inspects a waiting acquire at a checkpoint.
///
/// Returns `Ok(())` when the wait may continue. When a bounded wait is not
/// enabled on the current thread it always returns `Ok(())`. Otherwise it
/// returns an error if an external interruption flag is set or if the
/// configured timeout (measured against `started_at_ms`) has elapsed.
///
/// Mirrors the C++ `hako_flock_wait_checkpoint`, whose interruption check
/// precedes the timeout check.
pub fn hako_flock_wait_checkpoint(started_at_ms: u64) -> Result<(), HakoFlockWaitError> {
    if !hako_flock_wait_is_enabled() {
        return Ok(());
    }

    let options = WAIT_OPTIONS.with(|cell| *cell.borrow());

    if let Some(interrupted) = options.interrupted {
        // SAFETY: the pointer is borrowed from the caller and guaranteed valid
        // for the lifetime of the active scope, so the deref below is sound.
        // The C++ code dereferenced the same raw pointer without guarding.
        let value = unsafe { (*interrupted.as_ref()).load(Ordering::Acquire) };
        if value != 0 {
            return Err(HakoFlockWaitError::interrupted());
        }
    }

    let now_ms = hako_flock_wait_now_ms();
    if now_ms.saturating_sub(started_at_ms) >= options.timeout_ms as u64 {
        return Err(HakoFlockWaitError::timeout());
    }

    Ok(())
}

// ============================================================================
// FFI scope bridge
// ============================================================================

thread_local! {
    /// Stack of thread-local states saved by [`hako_flock_wait_push`], so a
    /// C `HakoFlockWaitScope` (constructed/destructed across the FFI boundary)
    /// nests exactly like the RAII [`HakoFlockWaitScope`].
    static WAIT_FFI_STACK: RefCell<Vec<(bool, HakoFlockWaitOptions)>> =
        const { RefCell::new(Vec::new()) };
}

/// Enable a bounded file-lock wait for the calling thread (FFI form of
/// [`HakoFlockWaitScope::new`]).
///
/// `interrupted` is a non-owning pointer to a caller-owned counter polled by
/// the wait loops (C `volatile sig_atomic_t*`); NULL means no interruption
/// source. The pointer must stay valid until the matching
/// [`hako_flock_wait_pop`].
pub fn hako_flock_wait_push(timeout_ms: u32, interrupted: *mut i32) {
    // SAFETY: the C++ scope guarantees the pointer (when non-null) outlives
    // the pushed scope, mirroring the C++ `const volatile sig_atomic_t*`.
    let options = HakoFlockWaitOptions {
        timeout_ms,
        interrupted: NonNull::new(interrupted as *mut AtomicI32),
    };
    let previous_options = WAIT_OPTIONS.with(|cell| *cell.borrow());
    let previous_enabled = WAIT_ENABLED.with(|cell| cell.swap(true, Ordering::Relaxed));
    WAIT_OPTIONS.with(|cell| *cell.borrow_mut() = options);
    WAIT_FFI_STACK.with(|stack| {
        stack
            .borrow_mut()
            .push((previous_enabled, previous_options))
    });
}

/// Restore the bounded-wait state saved by the matching
/// [`hako_flock_wait_push`] (FFI form of `HakoFlockWaitScope::~HakoFlockWaitScope`).
/// Unmatched pops are no-ops.
pub fn hako_flock_wait_pop() {
    let entry = WAIT_FFI_STACK.with(|stack| stack.borrow_mut().pop());
    if let Some((previous_enabled, previous_options)) = entry {
        WAIT_OPTIONS.with(|cell| *cell.borrow_mut() = previous_options);
        WAIT_ENABLED.with(|cell| cell.store(previous_enabled, Ordering::Relaxed));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_by_default() {
        // Existing callers remain in blocking mode unless a scope is created.
        assert!(!hako_flock_wait_is_enabled());
        assert!(hako_flock_wait_checkpoint(0).is_ok());
    }

    #[test]
    fn scope_enables_and_checkpoint_passes_when_not_elapsed() {
        let _scope = HakoFlockWaitScope::new(HakoFlockWaitOptions {
            timeout_ms: 1000,
            interrupted: None,
        });
        assert!(hako_flock_wait_is_enabled());
        // A freshly started wait must not time out.
        assert!(hako_flock_wait_checkpoint(hako_flock_wait_now_ms()).is_ok());
    }

    #[test]
    fn timeout_fires_when_elapsed() {
        let _scope = HakoFlockWaitScope::new(HakoFlockWaitOptions {
            timeout_ms: 80,
            interrupted: None,
        });
        // Backdate the start time so the elapsed window is already exceeded.
        let err = hako_flock_wait_checkpoint(0).unwrap_err();
        assert_eq!(err.error_type(), HakoFlockWaitErrorType::Timeout);
    }

    #[test]
    fn interrupted_fires_before_timeout() {
        let interrupted = AtomicI32::new(1);
        let _scope = HakoFlockWaitScope::new(HakoFlockWaitOptions {
            timeout_ms: 1000,
            interrupted: Some(NonNull::from(&interrupted)),
        });
        // Interruption takes precedence over the not-yet-reached timeout.
        let err = hako_flock_wait_checkpoint(hako_flock_wait_now_ms()).unwrap_err();
        assert_eq!(err.error_type(), HakoFlockWaitErrorType::Interrupted);
    }

    #[test]
    fn interrupted_flag_not_set_passes() {
        let interrupted = AtomicI32::new(0);
        let _scope = HakoFlockWaitScope::new(HakoFlockWaitOptions {
            timeout_ms: 1000,
            interrupted: Some(NonNull::from(&interrupted)),
        });
        // A clear flag and a fresh start time must allow the wait to proceed.
        assert!(hako_flock_wait_checkpoint(hako_flock_wait_now_ms()).is_ok());
    }

    #[test]
    fn scope_restores_disabled_state_on_drop() {
        {
            let _scope = HakoFlockWaitScope::new(HakoFlockWaitOptions {
                timeout_ms: 1000,
                interrupted: None,
            });
            assert!(hako_flock_wait_is_enabled());
        }
        assert!(!hako_flock_wait_is_enabled());
    }

    #[test]
    fn nesting_restores_previous_options() {
        let _inner_scope = HakoFlockWaitScope::new(HakoFlockWaitOptions {
            timeout_ms: 5000,
            interrupted: None,
        });
        {
            let _outer = HakoFlockWaitScope::new(HakoFlockWaitOptions {
                timeout_ms: 10,
                interrupted: None,
            });
            // While the outer scope is live, its tighter timeout governs.
            assert!(hako_flock_wait_checkpoint(hako_flock_wait_now_ms()).is_ok());
        }
        // On outer drop the inner (5000ms) scope is restored; a fresh start
        // still fits within its window.
        assert!(hako_flock_wait_is_enabled());
        assert!(hako_flock_wait_checkpoint(hako_flock_wait_now_ms()).is_ok());
    }

    #[test]
    fn display_and_error_trait_present() {
        let err = HakoFlockWaitError::timeout();
        assert!(err.to_string().contains("timed out"));
        // `Box<dyn Error>` compatibility.
        let _boxed: Box<dyn std::error::Error> = Box::new(err);
    }
}
