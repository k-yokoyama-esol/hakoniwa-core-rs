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

/// A temporary runtime config pointing `core_mmap_path` at a throwaway
/// directory, installed as `HAKO_CONFIG_PATH` for the guard's lifetime.
///
/// The runtime path resolution has no working-directory fallback (a missing
/// config fails the operation), so tests that exercise the mmap backends or
/// the flock files must install a config. Hold [`config_serial_lock`] for the
/// whole test body while the guard is alive — the env var is process-global.
#[cfg(test)]
pub struct TempCoreConfig {
    dir: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

#[cfg(test)]
impl TempCoreConfig {
    /// Create the temp config directory and point `HAKO_CONFIG_PATH` at it.
    ///
    /// Returns the guard and the `core_mmap_path` directory (where the
    /// `mmap-*.bin` / `flock.bin` / `*_init.lock` files will land).
    pub fn new() -> (Self, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let mmap_dir = dir.path().join("mmap");
        std::fs::create_dir_all(&mmap_dir).expect("mmap dir");
        let config_path = dir.path().join("cpp_core_config.json");
        std::fs::write(
            &config_path,
            format!(
                "{{\"shm_type\": \"mmap\", \"core_mmap_path\": \"{}\"}}",
                mmap_dir.display()
            ),
        )
        .expect("write config");
        let previous = std::env::var_os("HAKO_CONFIG_PATH");
        std::env::set_var("HAKO_CONFIG_PATH", &config_path);
        (Self { dir, previous }, mmap_dir)
    }

    /// The temp directory holding the config file itself.
    pub fn dir(&self) -> &std::path::Path {
        self.dir.path()
    }
}

#[cfg(test)]
impl Drop for TempCoreConfig {
    fn drop(&mut self) {
        match &self.previous {
            Some(v) => std::env::set_var("HAKO_CONFIG_PATH", v),
            None => std::env::remove_var("HAKO_CONFIG_PATH"),
        }
    }
}
