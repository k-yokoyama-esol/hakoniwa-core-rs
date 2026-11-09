//! Logger initialization utilities.
//!
//! Rust port of the C++ `hako_logger.{hpp,cpp}`. The C++ logger is a thin
//! wrapper over `spdlog` whose `init` creates the per-id log directory. The
//! original implementation is guarded by `#if 0`, so this port reproduces the
//! essential, platform-independent behavior (creating the log directory) using
//! only `std::fs`, avoiding an external `spdlog` dependency.

use crate::config::HAKO_LOGGER_DIRPATH;

/// Create the log directory backing the given directory path.
///
/// Best-effort: an existing directory (the common case on a second call) is
/// not an error, mirroring the C++ `(void)mkdir(...)` call that ignores the
/// `EEXIST` condition.
fn ensure_log_dir(dir: &str) {
    // The C++ build appends a trailing slash before joining the id/file name.
    let _ = std::fs::create_dir_all(format!("{dir}/"));
}

/// Initialize the logger for the given logical `id`.
///
/// Mirrors `hako::utils::logger::init`: it best-effort creates the shared log
/// directory at `HAKO_LOGGER_DIRPATH` before anything else. In the C++
/// implementation the `id` selects the per-asset/per-role log file name suffix;
/// the directory itself is shared, so creating it is idempotent.
pub fn init(id: &str) {
    let _ = id;
    ensure_log_dir(HAKO_LOGGER_DIRPATH);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_does_not_panic_and_is_idempotent() {
        // Real call goes through the module-level constant (`./log/`).
        init("unit-test");
        init("unit-test");
    }

    #[test]
    fn ensure_log_dir_creates_nested_directory() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path().join("nested").join("logs");
        let dir = base.to_str().unwrap();
        ensure_log_dir(&dir);
        assert!(std::path::Path::new(&dir).is_dir(), "log dir should exist");
    }

    #[test]
    fn ensure_log_dir_existing_path_is_not_error() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path().join("existing");
        let dir = base.to_str().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        // Must not error when the directory already exists.
        ensure_log_dir(&dir);
        assert!(std::path::Path::new(&dir).is_dir());
    }
}
