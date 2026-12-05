//! Configuration loader.
//!
//! Ported from the C++ `hako_config_loader.hpp`. The C++ helper resolves a
//! config path from the `HAKO_CONFIG_PATH` environment variable (falling back
//! to `HAKO_CONFIG_DEFAULT_PATH`), reads the file, and parses it as JSON.

use serde_json::Value;

/// Parsed configuration parameters.
///
/// Mirrors the C++ `HakoConfigType { nlohmann::json param; }`.
pub struct HakoConfigType {
    /// The parsed JSON document, or `None` when the file could not be read.
    pub param: Option<Value>,
}

/// Per-user home directory (POSIX `$HOME`, Windows `%USERPROFILE%`).
pub fn user_home_dir() -> Option<String> {
    #[cfg(windows)]
    let key = "USERPROFILE";
    #[cfg(not(windows))]
    let key = "HOME";
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// The per-user config path `~/.hakoniwa/cpp_core_config.json`, when a home
/// directory is present in the environment.
pub fn home_config_path() -> Option<String> {
    user_home_dir().map(|home| format!("{}/.hakoniwa/cpp_core_config.json", home))
}

/// Expand a leading `~` (user home) in a configured path so
/// `cpp_core_config.json` can carry relocatable per-user defaults such as
/// `~/.hakoniwa/mmap` on both POSIX and Windows.
pub fn expand_user_path(path: &str) -> String {
    if path != "~" && !(path.starts_with("~/") || path.starts_with("~\\")) {
        return path.to_string();
    }
    match user_home_dir() {
        Some(home) => format!("{}{}", home, &path[1..]),
        None => path.to_string(),
    }
}

/// Load configuration from disk.
///
/// ```ignore
/// // resolves HAKO_CONFIG_PATH env var, else the first existing candidate:
/// // ~/.hakoniwa/cpp_core_config.json, then /etc/hakoniwa/cpp_core_config.json
/// // (POSIX only), reads the file and parses JSON
/// ```
///
/// Returns an `Err` if the file exists but is not valid JSON. The C++
/// reference silently sets `param = nullptr` when the file can't be opened.
pub fn hako_config_load() -> Result<HakoConfigType, String> {
    let config_path = match std::env::var_os("HAKO_CONFIG_PATH") {
        Some(p) => Some(p.to_string_lossy().into_owned()),
        None => {
            // Walk the candidate list in priority order, first existing wins.
            let mut found = None;
            if let Some(home_path) = home_config_path() {
                if std::fs::read_to_string(&home_path).is_ok() {
                    found = Some(home_path);
                }
            }
            if found.is_none() {
                let system_path = crate::config::config_default_path();
                if std::fs::read_to_string(&system_path).is_ok() {
                    found = Some(system_path);
                }
            }
            found
        }
    };
    let config_path = match config_path {
        Some(p) => p,
        None => return Ok(HakoConfigType { param: None }),
    };

    match std::fs::read_to_string(&config_path) {
        Ok(contents) => match serde_json::from_str::<Value>(&contents) {
            Ok(v) => Ok(HakoConfigType { param: Some(v) }),
            Err(e) => Err(format!(
                "hako_config_loader: failed to parse {}: {}",
                config_path, e
            )),
        },
        Err(_) => Ok(HakoConfigType { param: None }),
    }
}

/// Resolve the runtime mmap directory (`core_mmap_path`).
///
/// This is the single resolution point for every path derived from the
/// runtime config: the mmap backing files (`mmap-0x{id}.bin`), the master
/// lock (`flock.bin`) and the bootstrap locks (`pro_init.lock`,
/// `pdu_init.lock`) all live in this directory.
///
/// There is deliberately **no working-directory fallback**: when the config
/// file is missing, unreadable, not valid JSON, or does not carry a string
/// `core_mmap_path`, this returns `Err` with a diagnostic and the caller
/// fails the operation (logged, fail-stop contract). Silently writing lock
/// or shared-memory files into the current directory would mix concurrent
/// simulation sessions and scatter runtime state into source trees.
pub fn core_mmap_path() -> Result<String, String> {
    let default_path = crate::config::config_default_path();
    let config = hako_config_load()?;
    let param = match config.param {
        Some(v) => v,
        None => {
            return Err(format!(
                "hakoniwa core config not found: {} (set HAKO_CONFIG_PATH or install ~/.hakoniwa/cpp_core_config.json)",
                default_path
            ))
        }
    };
    match param.get("core_mmap_path").and_then(|v| v.as_str()) {
        Some(p) if !p.trim().is_empty() => {
            let mut path = expand_user_path(p);
            while path.len() > 1 && (path.ends_with('/') || path.ends_with('\\')) {
                path.pop();
            }
            // Per-user runtime state (~/.hakoniwa/mmap) is created on first
            // use so users never have to mkdir before the first run.
            std::fs::create_dir_all(&path)
                .map_err(|e| format!("cannot create core_mmap_path directory: {} ({})", path, e))?;
            Ok(path)
        }
        _ => Err(format!(
            "hakoniwa core config has no string core_mmap_path key: {}",
            default_path
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_parses_valid_json() {
        let _serial = crate::test_support::config_serial_lock();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, r#"{"key": "value", "n": 42}"#).unwrap();

        let _path = path.to_string_lossy().into_owned();
        std::env::set_var("HAKO_CONFIG_PATH", &_path);
        let cfg = hako_config_load().unwrap();
        std::env::remove_var("HAKO_CONFIG_PATH");

        assert!(cfg.param.is_some());
        assert_eq!(cfg.param.as_ref().unwrap()["n"], 42);
    }

    #[test]
    fn missing_file_yields_none() {
        let _serial = crate::test_support::config_serial_lock();
        std::env::set_var(
            "HAKO_CONFIG_PATH",
            "/nonexistent/hako_config_does_not_exist.json",
        );
        let cfg = hako_config_load().unwrap();
        std::env::remove_var("HAKO_CONFIG_PATH");
        assert!(cfg.param.is_none());
    }

    #[test]
    fn invalid_json_is_error() {
        let _serial = crate::test_support::config_serial_lock();
        std::env::set_var("HAKO_CONFIG_PATH", "/nonexistent/invalid.json");
        // fall through: write invalid file by pointing at a temp file
        std::env::remove_var("HAKO_CONFIG_PATH");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.json");
        std::fs::write(&path, "{ not valid json").unwrap();
        std::env::set_var("HAKO_CONFIG_PATH", path.to_string_lossy().into_owned());
        let result = hako_config_load();
        std::env::remove_var("HAKO_CONFIG_PATH");
        assert!(result.is_err());
    }
}
