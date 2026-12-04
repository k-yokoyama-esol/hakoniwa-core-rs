//! Configuration constants module.
//!
//! Rust port of the C++ `hako_config.hpp`. Holds the compile-time constants
//! that define shared-memory layouts and limits. Values match the C++
//! implementation to preserve binary compatibility. `HAKO_DATA_MAX_ASSET_NUM`
//! and `HAKO_PDU_CHANNEL_MAX` can be overridden via the
//! `HAKO_DATA_MAX_ASSET_NUM` / `HAKO_PDU_CHANNEL_MAX` environment variables at
//! build time (mirrors the `#define` overrides used by the C++ build).

/// Parse a base-10 integer from a string literal using only const-stable
/// operations. Unlike `str::parse`, which is not const-stable, this can run
/// inside a `const` context. Returns `0` for any input that isn't a
/// non-negative integer.
pub const fn parse_usize_const(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut result: usize = 0;
    let mut i = 0;
    while i < bytes.len() {
        let byte = unsafe { *bytes.as_ptr().add(i) };
        let digit = match byte {
            b'0'..=b'9' => (byte - b'0') as usize,
            _ => return 0,
        };
        result = match result.checked_mul(10) {
            Some(scaled) => match scaled.checked_add(digit) {
                Some(v) => v,
                None => break,
            },
            None => break,
        };
        i += 1;
    }
    result
}

/// Resolve a build-time environment variable override to a `usize`, falling
/// back to `default` when the variable is unset or holds a malformed
/// number. Runs entirely in a const context so it can back a `const` value.
pub const fn env_or(value: Option<&str>, default: usize) -> usize {
    match value {
        Some(s) => parse_usize_const(s),
        None => default,
    }
}

/// Maximum length of a fixed-size asset/robot name string.
pub const HAKO_FIXED_STRLEN_MAX: usize = 256;

/// Maximum number of assets trackable by the master data.
/// Overridable at build time via env var `HAKO_DATA_MAX_ASSET_NUM`.
#[allow(unused)]
pub const HAKO_DATA_MAX_ASSET_NUM: usize = env_or(option_env!("HAKO_DATA_MAX_ASSET_NUM"), 16);

/// Asset heartbeat timeout (usec).
pub const HAKO_ASSET_TIMEOUT_USEC: i64 = (30 * 1000 * 1000) as i64;

/// Base id for hakoniwa shared-memory segments.
pub const HAKO_SHARED_MEMORY_BASE_ID: i32 = 0x00FF;

/// Shared-memory id 0 (master data).
#[allow(unused)]
pub const HAKO_SHARED_MEMORY_ID_0: i32 = HAKO_SHARED_MEMORY_BASE_ID;
/// Shared-memory id 1 (PDU data).
#[allow(unused)]
pub const HAKO_SHARED_MEMORY_ID_1: i32 = 0x1 + HAKO_SHARED_MEMORY_BASE_ID;
/// Shared-memory id 2 (recv-event extension).
#[allow(unused)]
pub const HAKO_SHARED_MEMORY_ID_2: i32 = 0x2 + HAKO_SHARED_MEMORY_BASE_ID;

/// Default directory path used by the logger.
#[allow(unused)]
pub const HAKO_LOGGER_DIRPATH: &str = "./log/";
/// Default logger file prefix.
#[allow(unused)]
pub const HAKO_LOGGER_FILE_PREFIX: &str = "hako-";
/// Default logger file extension.
#[allow(unused)]
pub const HAKO_LOGGER_FILE_EXTENSION: &str = ".log";
/// Default logger entry size (bytes).
#[allow(unused)]
pub const HAKO_LOGGER_ENTRYSIZE: usize = 256;
/// Default logger max size (bytes).
#[allow(unused)]
pub const HAKO_LOGGER_MAXSIZE: usize = 1024 * 1024;
/// Default logger number of entries.
#[allow(unused)]
pub const HAKO_LOGGER_LOGNUM: usize = HAKO_LOGGER_MAXSIZE / HAKO_LOGGER_ENTRYSIZE;
/// Default logger rotation number.
#[allow(unused)]
pub const HAKO_LOGGER_ROTNUM: usize = 3;

/// Maximum PDU channels per asset.
/// Overridable at build time via env var `HAKO_PDU_CHANNEL_MAX`.
#[allow(unused)]
pub const HAKO_PDU_CHANNEL_MAX: usize = env_or(option_env!("HAKO_PDU_CHANNEL_MAX"), 8192);

/// Default path to the runtime configuration file (POSIX historical location).
#[allow(unused)]
pub const HAKO_CONFIG_DEFAULT_PATH: &str = "/etc/hakoniwa/cpp_core_config.json";

/// Resolve the default runtime config path for the current platform.
///
/// POSIX keeps the historical `/etc/hakoniwa` location. Windows has no
/// `/etc`, so the same-meaning location is `%PROGRAMDATA%\hakoniwa`
/// (per-machine application data), mirroring the C++
/// `hako_config_default_path()` and the CMake default install dir.
pub fn config_default_path() -> String {
    #[cfg(windows)]
    {
        let program_data = std::env::var("PROGRAMDATA")
            .unwrap_or_else(|_| "C:\\ProgramData".to_string());
        format!("{}\\hakoniwa\\cpp_core_config.json", program_data)
    }
    #[cfg(not(windows))]
    {
        HAKO_CONFIG_DEFAULT_PATH.to_string()
    }
}

/// Maximum number of semaphores.
#[allow(unused)]
pub const HAKO_CONFIG_MAX_SEM: usize = 1024;
