//! Flat `extern "C"` surface for the three core controllers.
//!
//! This replaces the former `#[cxx::bridge]` module (`hako_bridge.rs`). The
//! C++ pro layer (`hako` / `shakoc` / `conductor`) drives the master,
//! simulation-event and asset controllers through these plain-C entry points
//! instead of a C++-ABI cxx shim, so the *only* interface foreign languages
//! bind to stays the flat C ABI (`hako_abi.h` / `hako_core.h`). The C++
//! adapter classes are generated from this module by cbindgen
//! (`build.rs` -> `hako_abi_controllers.hpp`), so no hand-written shim and no
//! `rust::String` / `rust::Vec` runtime is compiled into any consumer.
//!
//! # Ownership model
//!
//! Each controller is a process-lifetime Rust singleton held in an `OnceLock`
//! inside [`crate::hako::hako_impl`]. The factories return an *opaque handle*
//! (`hako_master_handle` / `hako_simevent_handle` / `hako_asset_handle`, all
//! `void*`) that points into that singleton; C++ must **never** free it. A
//! null handle means the master-data segment could not be located, and every
//! method short-circuits to its documented failure value on a null handle.
//!
//! # Conventions
//!
//! Times cross as `int64_t`, PDU ids as `int32_t`, the simulation / asset-event
//! enums as `int32_t` discriminants (their `#[repr(C)]` values), byte payloads
//! as `ptr + len`, and strings as UTF-8 `char*`. Asset lifecycle callbacks are
//! passed as three `uintptr_t` slots (the C++ `void (*)()` addresses) so no
//! non-null `fn()` invariant is violated at the boundary. Failures set the
//! thread-local last-error ([`crate::api::hako_error_ffi`]).

use std::ffi::{c_char, c_void};

use crate::api::hako_asset::AssetCallbacks;
use crate::api::hako_core_ffi::{cstr_or, ffi_catch, ffi_panic_log};
use crate::api::hako_error_ffi::set_last_error;
use crate::api::{AssetController, MasterController, SimeventController};
use crate::hako::hako_asset_impl::HakoAssetControllerImpl;
use crate::hako::hako_impl;
use crate::hako::hako_master_impl::HakoMasterControllerImpl;
use crate::hako::hako_simevent_impl::HakoSimulationEventController;
use crate::types::hako_types::{HakoSimulationAssetEventType, HakoSimulationStateType};

/// Opaque master-controller handle (`void*`). Process-lifetime; never freed.
pub type HakoMasterHandle = c_void;
/// Opaque simulation-event-controller handle (`void*`). Process-lifetime.
pub type HakoSimeventHandle = c_void;
/// Opaque asset-controller handle (`void*`). Process-lifetime.
pub type HakoAssetHandle = c_void;

// The handle aliases must reach cbindgen as distinct opaque typedefs
// (`typedef void hako_master_handle;`), driven by the `rename` map in
// cbindgen.toml.

/// Reinterpret a `uintptr_t` callback slot back into a Rust `fn()` trampoline.
/// A zero slot is "no callback": transmuting the null provenance into `fn()`
/// is the same convention the C++ side uses for a missing callback.
#[allow(clippy::transmute_null_to_fn)]
fn fn_slot(raw: usize) -> fn() {
    // SAFETY: `raw` is either 0 (null trampoline, never called) or a real
    // C `void (*)()` address captured from the C++ `AssetCallbackType`.
    unsafe { std::mem::transmute::<usize, fn()>(raw) }
}

// ---------------------------------------------------------------------------
// Factories
// ---------------------------------------------------------------------------

/// Create (once) the master controller. Returns NULL if the master-data
/// segment cannot be located. The handle is valid for the process lifetime.
#[no_mangle]
pub extern "C" fn hako_master_controller() -> *mut HakoMasterHandle {
    match ffi_catch(|| match hako_impl::create_master() {
        Some(controller) => {
            let raw: *mut HakoMasterControllerImpl =
                controller as *const HakoMasterControllerImpl as *mut HakoMasterControllerImpl;
            raw as *mut HakoMasterHandle
        }
        None => {
            set_last_error(-1, "hako_master_controller: master data unavailable");
            std::ptr::null_mut()
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_controller", p.as_ref());
            std::ptr::null_mut()
        }
    }
}

/// Create (once) the asset controller. Returns NULL if the segment is missing.
#[no_mangle]
pub extern "C" fn hako_asset_controller() -> *mut HakoAssetHandle {
    match ffi_catch(|| match hako_impl::create_asset_controller() {
        Some(controller) => {
            let raw: *mut HakoAssetControllerImpl =
                controller as *const HakoAssetControllerImpl as *mut HakoAssetControllerImpl;
            raw as *mut HakoAssetHandle
        }
        None => {
            set_last_error(-1, "hako_asset_controller: master data unavailable");
            std::ptr::null_mut()
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_asset_controller", p.as_ref());
            std::ptr::null_mut()
        }
    }
}

/// Create (once) the simulation-event controller. NULL if the segment is missing.
#[no_mangle]
pub extern "C" fn hako_simevent_controller() -> *mut HakoSimeventHandle {
    match ffi_catch(|| match hako_impl::get_simevent_controller() {
        Some(controller) => {
            let raw: *mut HakoSimulationEventController =
                controller as *const HakoSimulationEventController
                    as *mut HakoSimulationEventController;
            raw as *mut HakoSimeventHandle
        }
        None => {
            set_last_error(-1, "hako_simevent_controller: master data unavailable");
            std::ptr::null_mut()
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_simevent_controller", p.as_ref());
            std::ptr::null_mut()
        }
    }
}

// ---------------------------------------------------------------------------
// Master controller methods
// ---------------------------------------------------------------------------

/// `IHakoMasterController::execute`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_master_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_master_execute(handle: *mut HakoMasterHandle) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        // SAFETY: process-lifetime singleton; the handle is its stable address.
        let controller = unsafe { &mut *(handle as *mut HakoMasterControllerImpl) };
        controller.execute()
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_master_execute", p.as_ref());
            false
        }
    }
}

/// `IHakoMasterController::set_config_simtime`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_master_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_master_set_config_simtime(
    handle: *mut HakoMasterHandle,
    max_delay_usec: i64,
    delta_usec: i64,
) {
    if handle.is_null() {
        return;
    }
    match ffi_catch(|| {
        let controller = unsafe { &mut *(handle as *mut HakoMasterControllerImpl) };
        controller.set_config_simtime(max_delay_usec, delta_usec);
    }) {
        Ok(()) => {}
        Err(p) => ffi_panic_log("hako_ctl_master_set_config_simtime", p.as_ref()),
    }
}

/// `IHakoMasterController::get_max_deltay_time_usec`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_master_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_master_get_max_deltay_time_usec(
    handle: *mut HakoMasterHandle,
) -> i64 {
    if handle.is_null() {
        return 0;
    }
    match ffi_catch(|| {
        // SAFETY: process-lifetime singleton handle.
        let controller = unsafe { &*(handle as *mut HakoMasterControllerImpl) };
        controller.get_max_deltay_time_usec()
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_master_get_max_deltay_time_usec", p.as_ref());
            0
        }
    }
}

/// `IHakoMasterController::get_delta_time_usec`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_master_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_master_get_delta_time_usec(handle: *mut HakoMasterHandle) -> i64 {
    if handle.is_null() {
        return 0;
    }
    match ffi_catch(|| {
        let controller = unsafe { &*(handle as *mut HakoMasterControllerImpl) };
        controller.get_delta_time_usec()
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_master_get_delta_time_usec", p.as_ref());
            0
        }
    }
}

// ---------------------------------------------------------------------------
// Simulation-event controller methods
// ---------------------------------------------------------------------------

/// `IHakoSimulationEventController::state` as an `int32_t` discriminant.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_simevent_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_simevent_state(handle: *mut HakoSimeventHandle) -> i32 {
    if handle.is_null() {
        return HakoSimulationStateType::Stopped as i32;
    }
    match ffi_catch(|| {
        let controller = unsafe { &*(handle as *mut HakoSimulationEventController) };
        controller.state() as i32
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_simevent_state", p.as_ref());
            HakoSimulationStateType::Stopped as i32
        }
    }
}

macro_rules! simevent_bool {
    ($fname:literal, $handle:ident, $method:ident $(, $arg:expr)*) => {{
        if $handle.is_null() {
            return false;
        }
        match ffi_catch(|| {
            // SAFETY: non-null handle is the stable address of the
            // process-lifetime singleton.
            let controller = unsafe { &mut *($handle as *mut HakoSimulationEventController) };
            controller.$method($($arg),*)
        }) {
            Ok(v) => v,
            Err(p) => {
                ffi_panic_log($fname, p.as_ref());
                false
            }
        }
    }};
}

/// `IHakoSimulationEventController::start`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_simevent_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_simevent_start(handle: *mut HakoSimeventHandle) -> bool {
    simevent_bool!("hako_ctl_simevent_start", handle, start)
}

/// `IHakoSimulationEventController::stop`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_simevent_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_simevent_stop(handle: *mut HakoSimeventHandle) -> bool {
    simevent_bool!("hako_ctl_simevent_stop", handle, stop)
}

/// `IHakoSimulationEventController::reset`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_simevent_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_simevent_reset(handle: *mut HakoSimeventHandle) -> bool {
    simevent_bool!("hako_ctl_simevent_reset", handle, reset)
}

/// Number of assets reported by the simulation-event controller. `IHako*`
/// asset-list retrieval is split into a count + per-index copy so the flat C
/// ABI never crosses a `Vec<String>`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_simevent_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_simevent_asset_count(handle: *mut HakoSimeventHandle) -> i32 {
    if handle.is_null() {
        return 0;
    }
    match ffi_catch(|| {
        let controller = unsafe { &*(handle as *mut HakoSimulationEventController) };
        let mut names: Vec<String> = Vec::new();
        controller.assets(&mut names);
        names.len() as i32
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_simevent_asset_count", p.as_ref());
            0
        }
    }
}

/// Copy the asset name at `index` into `buf` (`buf_len` bytes, NUL-terminated).
/// Returns false when out of range or the buffer is too small.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_simevent_controller`];
/// `buf` has room for `buf_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_simevent_asset_name_at(
    handle: *mut HakoSimeventHandle,
    index: i32,
    buf: *mut c_char,
    buf_len: usize,
) -> bool {
    if handle.is_null() || buf.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let controller = unsafe { &*(handle as *mut HakoSimulationEventController) };
        let mut names: Vec<String> = Vec::new();
        controller.assets(&mut names);
        let Some(name) = names.get(index as usize) else {
            return false;
        };
        let bytes = name.as_bytes();
        if bytes.len() + 1 > buf_len {
            set_last_error(-1, "hako_ctl_simevent_asset_name_at: buffer too small");
            return false;
        }
        // SAFETY: FFI contract — `buf` has room for `buf_len` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, buf, bytes.len());
            *buf.add(bytes.len()) = 0;
        }
        true
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_simevent_asset_name_at", p.as_ref());
            false
        }
    }
}

/// `IHakoSimulationEventController::get_pdu_channel`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_simevent_controller`];
/// `asset_name` is a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_simevent_get_pdu_channel(
    handle: *mut HakoSimeventHandle,
    asset_name: *const c_char,
    channel_id: i32,
) -> i32 {
    if handle.is_null() {
        return -1;
    }
    match ffi_catch(|| {
        // SAFETY: FFI contract — `asset_name` is a valid C string.
        let asset_name = unsafe { cstr_or(asset_name, "") };
        let controller = unsafe { &*(handle as *mut HakoSimulationEventController) };
        controller.get_pdu_channel(asset_name, channel_id)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_simevent_get_pdu_channel", p.as_ref());
            -1
        }
    }
}

/// `IHakoSimulationEventController::write_pdu`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `pdu_data` has `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_simevent_write_pdu(
    handle: *mut HakoSimeventHandle,
    channel_id: i32,
    pdu_data: *const u8,
    len: usize,
) -> bool {
    simevent_bool!(
        "hako_ctl_simevent_write_pdu",
        handle,
        write_pdu,
        channel_id,
        pdu_data,
        len
    )
}

/// `IHakoSimulationEventController::read_pdu`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `pdu_data` has `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_simevent_read_pdu(
    handle: *mut HakoSimeventHandle,
    channel_id: i32,
    pdu_data: *mut u8,
    len: usize,
) -> bool {
    simevent_bool!(
        "hako_ctl_simevent_read_pdu",
        handle,
        read_pdu,
        channel_id,
        pdu_data,
        len
    )
}

/// `IHakoSimulationEventController::pdu_size`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_simevent_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_simevent_pdu_size(
    handle: *mut HakoSimeventHandle,
    channel_id: i32,
) -> usize {
    if handle.is_null() {
        return 0;
    }
    match ffi_catch(|| {
        let controller = unsafe { &*(handle as *mut HakoSimulationEventController) };
        controller.pdu_size(channel_id)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_simevent_pdu_size", p.as_ref());
            0
        }
    }
}

/// `IHakoSimulationEventController::print_master_data`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_simevent_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_simevent_print_master_data(handle: *mut HakoSimeventHandle) {
    if handle.is_null() {
        return;
    }
    match ffi_catch(|| {
        let controller = unsafe { &mut *(handle as *mut HakoSimulationEventController) };
        controller.print_master_data();
    }) {
        Ok(()) => {}
        Err(p) => ffi_panic_log("hako_ctl_simevent_print_master_data", p.as_ref()),
    }
}

/// `IHakoSimulationEventController::print_memory_log`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_simevent_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_simevent_print_memory_log(handle: *mut HakoSimeventHandle) {
    if handle.is_null() {
        return;
    }
    match ffi_catch(|| {
        let controller = unsafe { &mut *(handle as *mut HakoSimulationEventController) };
        controller.print_memory_log();
    }) {
        Ok(()) => {}
        Err(p) => ffi_panic_log("hako_ctl_simevent_print_memory_log", p.as_ref()),
    }
}

// ---------------------------------------------------------------------------
// Asset controller methods
// ---------------------------------------------------------------------------

/// `IHakoAssetController::asset_register`. Callbacks arrive as three
/// `uintptr_t` slots (the C++ `void (*)()` addresses); 0 means "no callback".
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_asset_controller`];
/// `name` is a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_register(
    handle: *mut HakoAssetHandle,
    name: *const c_char,
    start: usize,
    stop: usize,
    reset: usize,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        // SAFETY: FFI contract — `name` is a valid C string.
        let name = unsafe { cstr_or(name, "") };
        let callbacks = AssetCallbacks {
            start: fn_slot(start),
            stop: fn_slot(stop),
            reset: fn_slot(reset),
        };
        let controller = unsafe { &mut *(handle as *mut HakoAssetControllerImpl) };
        controller.asset_register(name, callbacks)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_register", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::asset_register_polling`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_asset_controller`];
/// `name` is a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_register_polling(
    handle: *mut HakoAssetHandle,
    name: *const c_char,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let name = unsafe { cstr_or(name, "") };
        let controller = unsafe { &mut *(handle as *mut HakoAssetControllerImpl) };
        controller.asset_register_polling(name)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_register_polling", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::asset_get_event` as an `int32_t` discriminant.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `name` is a C string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_get_event(
    handle: *mut HakoAssetHandle,
    name: *const c_char,
) -> i32 {
    if handle.is_null() {
        return HakoSimulationAssetEventType::None as i32;
    }
    match ffi_catch(|| {
        let name = unsafe { cstr_or(name, "") };
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.asset_get_event(name) as i32
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_get_event", p.as_ref());
            HakoSimulationAssetEventType::None as i32
        }
    }
}

/// `IHakoAssetController::asset_unregister`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `name` is a C string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_unregister(
    handle: *mut HakoAssetHandle,
    name: *const c_char,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let name = unsafe { cstr_or(name, "") };
        let controller = unsafe { &mut *(handle as *mut HakoAssetControllerImpl) };
        controller.asset_unregister(name)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_unregister", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::notify_simtime`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `name` is a C string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_notify_simtime(
    handle: *mut HakoAssetHandle,
    name: *const c_char,
    simtime: i64,
) {
    if handle.is_null() {
        return;
    }
    match ffi_catch(|| {
        let name = unsafe { cstr_or(name, "") };
        let controller = unsafe { &mut *(handle as *mut HakoAssetControllerImpl) };
        controller.notify_simtime(name, simtime);
    }) {
        Ok(()) => {}
        Err(p) => ffi_panic_log("hako_ctl_asset_notify_simtime", p.as_ref()),
    }
}

/// `IHakoAssetController::get_worldtime`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_asset_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_get_worldtime(handle: *mut HakoAssetHandle) -> i64 {
    if handle.is_null() {
        return 0;
    }
    match ffi_catch(|| {
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.get_worldtime()
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_get_worldtime", p.as_ref());
            0
        }
    }
}

/// `IHakoAssetController::get_min_asset_time`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_asset_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_get_min_asset_time(handle: *mut HakoAssetHandle) -> i64 {
    if handle.is_null() {
        return 0;
    }
    match ffi_catch(|| {
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.get_min_asset_time()
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_get_min_asset_time", p.as_ref());
            0
        }
    }
}

macro_rules! asset_name_bool {
    ($fname:literal, $handle:ident, $name:ident, $method:ident, $($arg:expr),+) => {{
        if $handle.is_null() {
            return false;
        }
        match ffi_catch(|| {
            // SAFETY: FFI contract — `$name` is a valid C string.
            let asset_name = unsafe { cstr_or($name, "") };
            let controller = unsafe { &mut *($handle as *mut HakoAssetControllerImpl) };
            controller.$method(asset_name, $($arg),+)
        }) {
            Ok(v) => v,
            Err(p) => {
                ffi_panic_log($fname, p.as_ref());
                false
            }
        }
    }};
}

/// `IHakoAssetController::start_feedback`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `asset_name` is a C string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_start_feedback(
    handle: *mut HakoAssetHandle,
    asset_name: *const c_char,
    is_ok: bool,
) -> bool {
    asset_name_bool!(
        "hako_ctl_asset_start_feedback",
        handle,
        asset_name,
        start_feedback,
        is_ok
    )
}

/// `IHakoAssetController::stop_feedback`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `asset_name` is a C string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_stop_feedback(
    handle: *mut HakoAssetHandle,
    asset_name: *const c_char,
    is_ok: bool,
) -> bool {
    asset_name_bool!(
        "hako_ctl_asset_stop_feedback",
        handle,
        asset_name,
        stop_feedback,
        is_ok
    )
}

/// `IHakoAssetController::reset_feedback`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `asset_name` is a C string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_reset_feedback(
    handle: *mut HakoAssetHandle,
    asset_name: *const c_char,
    is_ok: bool,
) -> bool {
    asset_name_bool!(
        "hako_ctl_asset_reset_feedback",
        handle,
        asset_name,
        reset_feedback,
        is_ok
    )
}

/// `IHakoAssetController::create_pdu_channel`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_asset_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_create_pdu_channel(
    handle: *mut HakoAssetHandle,
    channel_id: i32,
    pdu_size: usize,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let controller = unsafe { &mut *(handle as *mut HakoAssetControllerImpl) };
        controller.create_pdu_channel(channel_id, pdu_size)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_create_pdu_channel", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::create_pdu_lchannel`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `robo_name` is a C string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_create_pdu_lchannel(
    handle: *mut HakoAssetHandle,
    robo_name: *const c_char,
    channel_id: i32,
    pdu_size: usize,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let robo_name = unsafe { cstr_or(robo_name, "") };
        let controller = unsafe { &mut *(handle as *mut HakoAssetControllerImpl) };
        controller.create_pdu_lchannel(robo_name, channel_id, pdu_size)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_create_pdu_lchannel", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::get_pdu_channel`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `robo_name` is a C string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_get_pdu_channel(
    handle: *mut HakoAssetHandle,
    robo_name: *const c_char,
    channel_id: i32,
) -> i32 {
    if handle.is_null() {
        return -1;
    }
    match ffi_catch(|| {
        let robo_name = unsafe { cstr_or(robo_name, "") };
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.get_pdu_channel(robo_name, channel_id)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_get_pdu_channel", p.as_ref());
            -1
        }
    }
}

/// `IHakoAssetController::is_pdu_dirty`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; the names are C strings.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_is_pdu_dirty(
    handle: *mut HakoAssetHandle,
    asset_name: *const c_char,
    robo_name: *const c_char,
    channel_id: i32,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let asset_name = unsafe { cstr_or(asset_name, "") };
        let robo_name = unsafe { cstr_or(robo_name, "") };
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.is_pdu_dirty(asset_name, robo_name, channel_id)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_is_pdu_dirty", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::write_pdu`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; the names are C strings;
/// `pdu_data` has `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_write_pdu(
    handle: *mut HakoAssetHandle,
    asset_name: *const c_char,
    robo_name: *const c_char,
    channel_id: i32,
    pdu_data: *const u8,
    len: usize,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let asset_name = unsafe { cstr_or(asset_name, "") };
        let robo_name = unsafe { cstr_or(robo_name, "") };
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.write_pdu(asset_name, robo_name, channel_id, pdu_data, len)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_write_pdu", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::write_pdu_for_external`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `robo_name` is a C string;
/// `pdu_data` has `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_write_pdu_for_external(
    handle: *mut HakoAssetHandle,
    robo_name: *const c_char,
    channel_id: i32,
    pdu_data: *const u8,
    len: usize,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let robo_name = unsafe { cstr_or(robo_name, "") };
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.write_pdu_for_external(robo_name, channel_id, pdu_data, len)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_write_pdu_for_external", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::read_pdu`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; the names are C strings;
/// `pdu_data` has `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_read_pdu(
    handle: *mut HakoAssetHandle,
    asset_name: *const c_char,
    robo_name: *const c_char,
    channel_id: i32,
    pdu_data: *mut u8,
    len: usize,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let asset_name = unsafe { cstr_or(asset_name, "") };
        let robo_name = unsafe { cstr_or(robo_name, "") };
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.read_pdu(asset_name, robo_name, channel_id, pdu_data, len)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_read_pdu", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::read_pdu_for_external`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `robo_name` is a C string;
/// `pdu_data` has `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_read_pdu_for_external(
    handle: *mut HakoAssetHandle,
    robo_name: *const c_char,
    channel_id: i32,
    pdu_data: *mut u8,
    len: usize,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let robo_name = unsafe { cstr_or(robo_name, "") };
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.read_pdu_for_external(robo_name, channel_id, pdu_data, len)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_read_pdu_for_external", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::notify_read_pdu_done`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `asset_name` is a C string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_notify_read_pdu_done(
    handle: *mut HakoAssetHandle,
    asset_name: *const c_char,
) {
    if handle.is_null() {
        return;
    }
    match ffi_catch(|| {
        let asset_name = unsafe { cstr_or(asset_name, "") };
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.notify_read_pdu_done(asset_name);
    }) {
        Ok(()) => {}
        Err(p) => ffi_panic_log("hako_ctl_asset_notify_read_pdu_done", p.as_ref()),
    }
}

/// `IHakoAssetController::notify_write_pdu_done`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `asset_name` is a C string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_notify_write_pdu_done(
    handle: *mut HakoAssetHandle,
    asset_name: *const c_char,
) {
    if handle.is_null() {
        return;
    }
    match ffi_catch(|| {
        let asset_name = unsafe { cstr_or(asset_name, "") };
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.notify_write_pdu_done(asset_name);
    }) {
        Ok(()) => {}
        Err(p) => ffi_panic_log("hako_ctl_asset_notify_write_pdu_done", p.as_ref()),
    }
}

/// `IHakoAssetController::is_pdu_sync_mode`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `asset_name` is a C string.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_is_pdu_sync_mode(
    handle: *mut HakoAssetHandle,
    asset_name: *const c_char,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let asset_name = unsafe { cstr_or(asset_name, "") };
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.is_pdu_sync_mode(asset_name)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_is_pdu_sync_mode", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::is_simulation_mode`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_asset_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_is_simulation_mode(handle: *mut HakoAssetHandle) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.is_simulation_mode()
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_is_simulation_mode", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::is_pdu_created`.
///
/// # Safety
/// `handle` is NULL or a value returned by [`hako_asset_controller`].
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_is_pdu_created(handle: *mut HakoAssetHandle) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.is_pdu_created()
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_is_pdu_created", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::write_pdu_nolock`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `robo_name` is a C string;
/// `pdu_data` has `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_write_pdu_nolock(
    handle: *mut HakoAssetHandle,
    robo_name: *const c_char,
    channel_id: i32,
    pdu_data: *const u8,
    len: usize,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let robo_name = unsafe { cstr_or(robo_name, "") };
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.write_pdu_nolock(robo_name, channel_id, pdu_data, len)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_write_pdu_nolock", p.as_ref());
            false
        }
    }
}

/// `IHakoAssetController::read_pdu_nolock`.
///
/// # Safety
/// `handle` is NULL or a valid controller handle; `robo_name` is a C string;
/// `pdu_data` has `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_ctl_asset_read_pdu_nolock(
    handle: *mut HakoAssetHandle,
    robo_name: *const c_char,
    channel_id: i32,
    pdu_data: *mut u8,
    len: usize,
) -> bool {
    if handle.is_null() {
        return false;
    }
    match ffi_catch(|| {
        let robo_name = unsafe { cstr_or(robo_name, "") };
        let controller = unsafe { &*(handle as *mut HakoAssetControllerImpl) };
        controller.read_pdu_nolock(robo_name, channel_id, pdu_data, len)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_ctl_asset_read_pdu_nolock", p.as_ref());
            false
        }
    }
}
