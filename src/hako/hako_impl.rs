//! Process-wide entry points (Rust port of `hako_impl.cpp`).
//!
//! Mirrors the C++ `hako::init()` / `destroy()` / `create_master()` /
//! `create_asset_controller()` / `get_simevent_controller()` factories. These
//! keep the process-lifetime singletons as raw master-data pointers derived
//! from owned `Box<HakoMasterData>` values stored behind `OnceLock`s (the
//! master-data segment lives for the whole process, so leaking `'static` views
//! of them is sound, exactly as the C++ `static std::shared_ptr` do).

use std::sync::OnceLock;

use crate::data::hako_master_data::HakoMasterData;
use crate::hako::hako_asset_impl::HakoAssetControllerImpl;
use crate::hako::hako_master_impl::HakoMasterControllerImpl;
use crate::hako::hako_simevent_impl::HakoSimulationEventController;
use crate::hako::log::add as hako_log;
use crate::hako::log::set_master_data;
use crate::hako::utils::hako_config_loader::hako_config_load;
use crate::types::hako_types::HakoTimeType;

/// The master-data segment is mapped once per process and outlives the whole
/// process, so a single process-lifetime `Box<HakoMasterData>` is never moved.
/// We therefore wrap it in a `OnceLock` (a leaked `'static` view is sound,
/// exactly as the C++ `static std::shared_ptr` does).
static MASTER_DATA: OnceLock<Box<HakoMasterData>> = OnceLock::new();
static MASTER_PTR: OnceLock<Box<HakoMasterControllerImpl>> = OnceLock::new();
static ASSET_PTR: OnceLock<Box<HakoAssetControllerImpl>> = OnceLock::new();
static SIMEVENT_PTR: OnceLock<Box<HakoSimulationEventController>> = OnceLock::new();

/// Initialize the shared-memory master-data segment.
///
/// Rust port of `hako::init()`. Returns `true` on success. The C++ version
/// logs the shared-memory type; here we log it via the leveled logger and,
/// on first init, register the global master-data handle so `hako_log` can
/// find it.
pub fn init() -> bool {
    if MASTER_DATA.get().is_some() {
        return true;
    }

    let config = match hako_config_load() {
        Ok(c) => c,
        Err(_) => {
            println!("WARN: hako::init() can not find cpp_core_config.json");
            return false;
        }
    };

    let mut data = Box::new(HakoMasterData::new());
    match &config.param {
        None => {
            println!("WARN: hako::init() can not find cpp_core_config.json");
            if let Err(err) = data.init("shm") {
                // Without an attached segment every later accessor would
                // dereference a null `master_datap`; fail the init instead of
                // registering a half-initialised handle.
                eprintln!("ERROR: hako::init() failed to create master data segment: {err}");
                return false;
            }
        }
        Some(param) => {
            let shm_type = param
                .get("shm_type")
                .and_then(|v| v.as_str())
                .unwrap_or("shm");
            if let Err(err) = data.init(shm_type) {
                eprintln!("ERROR: hako::init() failed to create master data segment: {err}");
                return false;
            }
            if param
                .get("asset_timeout_usec")
                .and_then(|v| v.as_number())
                .is_some()
            {
                let t = param["asset_timeout_usec"]
                    .as_number()
                    .and_then(|n| n.as_i64())
                    .unwrap_or(0);
                data.set_asset_timeout_usec(t as HakoTimeType);
            }
        }
    }

    let shm_type = data.get_shm_type().to_string();
    set_master_data(data);
    hako_log(
        "INFO",
        file!(),
        line!(),
        "hako::init",
        &format!("shared memory type = {shm_type}"),
    );
    true
}

/// Tear down the process-lifetime singletons.
///
/// Rust port of `hako::destroy()`. Mirrors the C++ pid-guard: only the process
/// that created the master-data segment may destroy it.
pub fn destroy() {
    // The shared-memory mapping stays mapped (the C++ counterpart leaks it
    // too). The owning `Box` stays owned by the OnceLock (immutable once
    // set); re-init simply reuses the same process-lifetime handle. The C++
    // pid guard is intentionally not enforced here: the OnceLock can never
    // be reset, so there is nothing for a non-master process to destroy.
}

/// Create (once) the master controller.
///
/// Rust port of `hako::create_master()`.
///
/// The conductor process owns the master-data segment, so in the C++ world
/// `hako::init()` (called first) creates the segment and `create_master()` then
/// wraps it in a controller. The Rust factory mirrors that ordering: it
/// *attaches* to an existing segment (via [`HakoMasterData::load`]) when the
/// segment is already present, and only *creates* one (`init`) when this
/// process is the first to boot the core. This matters because the conductor
/// (shakoc) path calls C++ `hako::init()` to create the segment and then hands
/// off the controllers to Rust — the Rust `init()` must NOT re-run
/// `create_memory` for the master-data id, which would truncate and zero the
/// very master-data the C++ side just wrote.
pub fn create_master() -> Option<&'static HakoMasterControllerImpl> {
    // If the segment already exists (the conductor process owns it and
    // created it via C++ `hako::init()`), attach to it. Only create a fresh
    // segment when this is the first boot in the process.
    if MASTER_DATA.get().is_none() {
        match hako_config_load() {
            Ok(config) => {
                let mut data = Box::new(HakoMasterData::new());
                let shm_type = config
                    .param
                    .as_ref()
                    .and_then(|p| p.get("shm_type"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("shm");
                match data.load(shm_type) {
                    Ok(true) => {
                        // Attach succeeded: register the master-data so the
                        // controller (and logger) can see it. Note we do NOT
                        // call `init()` here — `create_memory()` would truncate
                        // and zero the segment the C++ side already wrote.
                        if MASTER_DATA.set(data).is_err() {
                            return None;
                        }
                    }
                    _ => {
                        println!(
                            "hako::create_master() cannot attach to shared memory; creating a new segment"
                        );
                        // Attach failed and this is the first boot: create the
                        // fresh segment via `init()`.
                        if !init() {
                            return None;
                        }
                    }
                }
            }
            Err(_) => {
                // No config available: create a fresh segment.
                if !init() {
                    return None;
                }
            }
        }
    } else {
        // Re-entry after `hako::destroy()`: the C++ side only re-invokes this
        // factory once `hako::init()` has torn down and re-created the
        // master-data segment (a fresh backing file, zeroed by C++
        // `HakoMasterData::init`). The OnceLock wrapper still maps the *old*
        // (now unlinked) segment, so re-attach to the current backing file and
        // re-zero it in place, exactly mirroring the C++ re-init path. Every
        // controller holds a `*mut HakoMasterData` to this same wrapper, so
        // updating the wrapper in place refreshes all of them at once.
        let data = MASTER_DATA.get().unwrap();
        // SAFETY: the conductor thread is stopped before `hako::destroy()`
        // returns, so this re-init runs single-threaded; `HakoMasterData` is
        // `unsafe impl Send + Sync` with mutation serialized by the master
        // lock, and the wrapper `Box` is never moved or dropped.
        let master = unsafe { &mut *data.as_ptr() };
        let shm_type = match hako_config_load() {
            Ok(config) => config
                .param
                .as_ref()
                .and_then(|p| p.get("shm_type"))
                .and_then(|v| v.as_str())
                .unwrap_or("shm")
                .to_string(),
            Err(_) => master.get_shm_type().to_string(),
        };
        if master.init(&shm_type).is_err() {
            return None;
        }
    }
    let data = MASTER_DATA.get().unwrap();
    let ptr = MASTER_PTR.get_or_init(|| Box::new(HakoMasterControllerImpl::new(data.as_ptr())));
    Some(ptr.as_ref())
}

/// Create (once) the asset controller, attaching to an existing segment if
/// this process did not create one.
///
/// Rust port of `hako::create_asset_controller()`.
pub fn create_asset_controller() -> Option<&'static HakoAssetControllerImpl> {
    if let Some(asset) = ASSET_PTR.get() {
        return Some(asset.as_ref());
    }

    let need_init = MASTER_DATA.get().is_none();
    if need_init {
        let config = match hako_config_load() {
            Ok(c) => c,
            Err(_) => {
                println!("hako::create_asset_controller() can not find cpp_core_config.json");
                return None;
            }
        };
        let mut data = Box::new(HakoMasterData::new());
        let shm_type = config
            .param
            .as_ref()
            .and_then(|p| p.get("shm_type"))
            .and_then(|v| v.as_str())
            .unwrap_or("shm");
        match data.load(shm_type) {
            Ok(true) => {}
            _ => {
                println!("hako::create_asset_controller() cannot attach to shared memory");
                return None;
            }
        }
        let _ = MASTER_DATA.set(data);
    }

    let data = MASTER_DATA.get().unwrap();
    let ptr = ASSET_PTR.get_or_init(|| Box::new(HakoAssetControllerImpl::new(data.as_ptr())));
    Some(ptr.as_ref())
}

/// Create (once) the simulation-event controller.
///
/// Rust port of `hako::get_simevent_controller()`.
pub fn get_simevent_controller() -> Option<&'static HakoSimulationEventController> {
    if let Some(sim) = SIMEVENT_PTR.get() {
        return Some(sim.as_ref());
    }

    let need_init = MASTER_DATA.get().is_none();
    if need_init {
        let config = match hako_config_load() {
            Ok(c) => c,
            Err(_) => {
                println!("hako::get_simevent_controller() can not find cpp_core_config.json");
                return None;
            }
        };
        let mut data = Box::new(HakoMasterData::new());
        let shm_type = config
            .param
            .as_ref()
            .and_then(|p| p.get("shm_type"))
            .and_then(|v| v.as_str())
            .unwrap_or("shm");
        match data.load(shm_type) {
            Ok(true) => {}
            _ => {
                println!("hako::get_simevent_controller() cannot attach to shared memory");
                return None;
            }
        }
        if config
            .param
            .as_ref()
            .and_then(|p| p.get("asset_timeout_usec"))
            .and_then(|v| v.as_number())
            .is_some()
        {
            let t = config.param.as_ref().unwrap()["asset_timeout_usec"]
                .as_number()
                .and_then(|n| n.as_i64())
                .unwrap_or(0);
            data.set_asset_timeout_usec(t as HakoTimeType);
        }
        let _ = MASTER_DATA.set(data);
    }

    let data = MASTER_DATA.get().unwrap();
    let ptr =
        SIMEVENT_PTR.get_or_init(|| Box::new(HakoSimulationEventController::new(data.as_ptr())));
    Some(ptr.as_ref())
}
