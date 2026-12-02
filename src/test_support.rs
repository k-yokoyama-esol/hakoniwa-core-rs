//! Test-only helpers.
//!
//! Several test modules read or write the process-global `HAKO_CONFIG_PATH`
//! environment variable (the config loader resolves it, and the mmap shared-
//! memory backends derive their backing-file directory from `core_mmap_path`
//! inside that config). Because `cargo test` runs every `#[test]` as a thread
//! inside a single process, one test pointing `HAKO_CONFIG_PATH` at a
//! temporary directory that it then deletes makes a *concurrently running*
//! config-reading test fail with a spurious `No such file or directory`.
//!
//! [`config_serial_lock`] hands out a single crate-wide mutex that every
//! config-touching test must hold for its whole body. Holding it serialises
//! exactly those tests, which is cheap (they are all tiny) and removes the
//! race without weakening any individual test's isolation.
//!
//! This module is compiled only under `cargo test` (`#[cfg(test)]` in
//! `lib.rs`), so it never appears in the shipped `cdylib`.

#[cfg(test)]
use std::sync::{Mutex, MutexGuard};

/// Crate-wide serialisation for tests that touch `HAKO_CONFIG_PATH`.
///
/// Acquire it as the *first* statement of a test body and keep the guard alive
/// for the whole test:
///
/// ```ignore
/// let _serial = config_serial_lock();
/// ```
///
/// A test that panics while holding the mutex poisons it, which would make
/// every later holder fail spuriously. Tests are independent, so the guard is
/// recovered from the poisoned `LockResult` via `into_inner` instead of
/// propagating the failure.
#[cfg(test)]
pub fn config_serial_lock() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}
