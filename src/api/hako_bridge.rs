//! cxx bridge between the C++ shakoc/conductor/command layers and the Rust
//! core controllers.
//!
//! cxx is a macro-only FFI library: the `#[cxx::bridge]` module in this file
//! declares an ABI contract, and the build script (`build.rs`) compiles the
//! generated C++ header (`bridge.h`) and a small C++ TU into the shared
//! library `libhakoniwa_core.so`, and emits the generated header at
//! `$OUT_DIR/cxxbridge/include/<crate>/src/hako_bridge.h` (exposed to the host
//! CMake project through the `HAKO_CXXBRIDGE_INCLUDE_DIR` env var).
//!
//! # Ownership model
//!
//! The three controllers (`Master`, `Simevent`, `Asset`) are
//! process-lifetime Rust singletons that attach to the shared-memory
//! master-data segment. The C++ side only ever holds an *opaque* handle — a
//! raw `Master*` / `Simevent*` / `Asset*` pointer — and forwards method calls to
//! Rust. The C++ side must **never** `delete` / `free` those pointers: the Rust
//! controllers live in `OnceLock` for the process lifetime. This mirrors how the
//! C++ original code used raw controllers created once and reused.
//!
//! # cxx method convention
//!
//! cxx only allows `self:` receiver methods on the C++ side. For
//! **Rust-implemented** methods that C++ calls, the receiver must instead be an
//! **explicit first argument** of reference type, e.g. `fn foo(master: &mut
//! Master)` → generated C++ `bool foo(::Master &)`. C++ therefore obtains a
//! reference (`*handle`) before calling.
//!
//! # Type mapping
//!
//! | C++                | Rust                                     |
//! |--------------------|------------------------------------------|
//! | `Master*`          | `*const Master` (opaque handle)          |
//! | `::std::string`    | `&str`                                   |
//! | `int64_t`          | `i64`                                    |
//! | `int32_t`          | `i32`                                    |
//! | `bool`             | `bool`                                   |
//! | `u8*` + `size_t`   | `*const u8` / `*mut u8` + `usize`        |
//! | `Vec<String>`      | `&mut Vec<String>` (out-param)           |
//! | enums              | `#[repr(C)]` enums                       |
//!
//! `c_void` is **not** supported by cxx, so opaque `usize` handles are used
//! where the previous hand-written FFI used `void*`. Pointer arguments to
//! `unsafe fn`s require the `unsafe` marker inside the bridge.

// Re-export the concrete controller impls so the `Master` / `Simevent` /
// `Asset` opaque types can be `#[repr(transparent)]` wrappers around them.
pub mod bridge {
    pub use crate::hako::hako_asset_impl::HakoAssetControllerImpl;
    pub use crate::hako::hako_master_impl::HakoMasterControllerImpl;
    pub use crate::hako::hako_simevent_impl::HakoSimulationEventController;
    pub use crate::hako::hako_impl::{
        create_asset_controller, create_master, get_simevent_controller,
    };
}

use crate::api::hako_asset::AssetCallbacks;
use crate::api::hako_asset::AssetController;
use crate::api::hako_master::MasterController;
use crate::api::hako_simevent::SimeventController;
use crate::types::hako_types::HakoSimulationAssetEventType;
use crate::types::hako_types::HakoSimulationStateType;

#[cxx::bridge]
mod ffi {
    // ---- enums ----
    pub enum SimState {
        Stopped,
        Runnable,
        Running,
        Stopping,
        Resetting,
        Error,
        Terminated,
        Any,
        Count,
    }

    pub enum AssetEvent {
        None,
        Start,
        Stop,
        Reset,
        Error,
        Count,
    }

    // ---- asset callbacks (cxx cannot express fn() pointers) ----
    pub struct AssetCallbacksBridge {
        pub start: usize,
        pub stop: usize,
        pub reset: usize,
    }

    // ---- opaque handle types ----
    extern "Rust" {
        type Master;
        type Simevent;
        type Asset;
    }

    // ---- factories ----
    extern "Rust" {
        fn create_master() -> *const Master;
        fn create_asset_controller() -> *const Asset;
        fn get_simevent_controller() -> *const Simevent;
    }

    // ---- master methods ----
    extern "Rust" {
        fn master_execute(master: &mut Master) -> bool;
        fn master_set_config_simtime(master: &mut Master, max_delay: i64, delta: i64);
        fn master_get_max_deltay_time_usec(master: &Master) -> i64;
        fn master_get_delta_time_usec(master: &Master) -> i64;
    }

    // ---- simevent methods ----
    extern "Rust" {
        fn simevent_state(simevent: &Simevent) -> SimState;
        fn simevent_start(simevent: &mut Simevent) -> bool;
        fn simevent_stop(simevent: &mut Simevent) -> bool;
        fn simevent_reset(simevent: &mut Simevent) -> bool;
        fn simevent_assets(simevent: &Simevent, assets: &mut Vec<String>);
        fn simevent_get_pdu_channel(simevent: &Simevent, asset_name: &str, channel_id: i32) -> i32;
        unsafe fn simevent_write_pdu(simevent: &Simevent, channel_id: i32, pdu_data: *const u8, len: usize) -> bool;
        unsafe fn simevent_read_pdu(simevent: &Simevent, channel_id: i32, pdu_data: *mut u8, len: usize) -> bool;
        fn simevent_pdu_size(simevent: &Simevent, channel_id: i32) -> usize;
        fn simevent_print_master_data(simevent: &mut Simevent);
        fn simevent_print_memory_log(simevent: &mut Simevent);
    }

    // ---- asset methods ----
    extern "Rust" {
        fn asset_register(asset: &mut Asset, name: &str, cb: &AssetCallbacksBridge) -> bool;
        fn asset_register_polling(asset: &mut Asset, name: &str) -> bool;
        fn asset_get_event(asset: &Asset, name: &str) -> AssetEvent;
        fn asset_unregister(asset: &mut Asset, name: &str) -> bool;
        fn asset_notify_simtime(asset: &mut Asset, name: &str, simtime: i64);
        fn asset_get_worldtime(asset: &Asset) -> i64;
        fn asset_get_min_asset_time(asset: &Asset) -> i64;
        fn asset_start_feedback(asset: &mut Asset, asset_name: &str, is_ok: bool) -> bool;
        fn asset_stop_feedback(asset: &mut Asset, asset_name: &str, is_ok: bool) -> bool;
        fn asset_reset_feedback(asset: &mut Asset, asset_name: &str, is_ok: bool) -> bool;
        fn asset_create_pdu_channel(asset: &mut Asset, channel_id: i32, pdu_size: usize) -> bool;
        fn asset_create_pdu_lchannel(asset: &mut Asset, robo_name: &str, channel_id: i32, pdu_size: usize) -> bool;
        fn asset_get_pdu_channel(asset: &Asset, robo_name: &str, channel_id: i32) -> i32;
        fn asset_is_pdu_dirty(asset: &Asset, asset_name: &str, robo_name: &str, channel_id: i32) -> bool;
        unsafe fn asset_write_pdu(asset: &Asset, asset_name: &str, robo_name: &str, channel_id: i32, pdu_data: *const u8, len: usize) -> bool;
        unsafe fn asset_write_pdu_for_external(asset: &Asset, robo_name: &str, channel_id: i32, pdu_data: *const u8, len: usize) -> bool;
        unsafe fn asset_read_pdu(asset: &Asset, asset_name: &str, robo_name: &str, channel_id: i32, pdu_data: *mut u8, len: usize) -> bool;
        unsafe fn asset_read_pdu_for_external(asset: &Asset, robo_name: &str, channel_id: i32, pdu_data: *mut u8, len: usize) -> bool;
        unsafe fn asset_write_pdu_nolock(asset: &Asset, robo_name: &str, channel_id: i32, pdu_data: *const u8, len: usize) -> bool;
        unsafe fn asset_read_pdu_nolock(asset: &Asset, robo_name: &str, channel_id: i32, pdu_data: *mut u8, len: usize) -> bool;
        fn asset_notify_read_pdu_done(asset: &Asset, asset_name: &str);
        fn asset_notify_write_pdu_done(asset: &Asset, asset_name: &str);
        fn asset_is_pdu_sync_mode(asset: &Asset, asset_name: &str) -> bool;
        fn asset_is_simulation_mode(asset: &Asset) -> bool;
        fn asset_is_pdu_created(asset: &Asset) -> bool;
    }
}

// ---------------------------------------------------------------------------
// Opaque handle wrappers
//
// Each `#[repr(transparent)]` newtype wraps a raw pointer into the process-
// lifetime Rust controller. The C++ side treats these as opaque `Master*` /
// `Simevent*` / `Asset*` handles it must never free.
// ---------------------------------------------------------------------------

/// Opaque master controller handle.
#[repr(transparent)]
pub struct Master(*mut bridge::HakoMasterControllerImpl);
/// Opaque simulation-event controller handle.
#[repr(transparent)]
pub struct Simevent(*mut bridge::HakoSimulationEventController);
/// Opaque asset controller handle.
#[repr(transparent)]
pub struct Asset(*mut bridge::HakoAssetControllerImpl);

// ---------------------------------------------------------------------------
// Factories
//
// cxx requires the factory functions to be `pub` and non-`unsafe`. The Rust
// controllers live in `OnceLock` for the process lifetime, so `create_*`
// returns a `'static` shared reference. We wrap it in the newtype and leak the
// wrapper so the returned `*const` handle stays valid for the process lifetime
// (exactly matching the C++ process-lifetime singletons).
// ---------------------------------------------------------------------------

/// Create (once) the master controller. Returns a null pointer if the master
/// data segment cannot be located.
pub fn create_master() -> *const Master {
    match bridge::create_master() {
        Some(controller) => {
            // The OnceLock owns the controller for the process lifetime, so a
            // raw pointer to it is always valid. We leak the boxed wrapper so
            // the C++ side holds a stable handle.
            let raw: *mut bridge::HakoMasterControllerImpl =
                controller as *const _ as *mut bridge::HakoMasterControllerImpl;
            Box::leak(Box::new(Master(raw))) as *const Master
        }
        None => std::ptr::null(),
    }
}

/// Create (once) the asset controller. Returns a null pointer if the master
/// data segment cannot be located.
pub fn create_asset_controller() -> *const Asset {
    match bridge::create_asset_controller() {
        Some(controller) => {
            let raw: *mut bridge::HakoAssetControllerImpl =
                controller as *const _ as *mut bridge::HakoAssetControllerImpl;
            Box::leak(Box::new(Asset(raw))) as *const Asset
        }
        None => std::ptr::null(),
    }
}

/// Create (once) the simulation-event controller. Returns a null pointer if the
/// master data segment cannot be located.
pub fn get_simevent_controller() -> *const Simevent {
    match bridge::get_simevent_controller() {
        Some(controller) => {
            let raw: *mut bridge::HakoSimulationEventController =
                controller as *const _ as *mut bridge::HakoSimulationEventController;
            Box::leak(Box::new(Simevent(raw))) as *const Simevent
        }
        None => std::ptr::null(),
    }
}

// ---------------------------------------------------------------------------
// Master methods (cxx explicit first-argument convention)
// ---------------------------------------------------------------------------

fn master_execute(master: &mut Master) -> bool {
    unsafe { (&mut *master.0).execute() }
}

fn master_set_config_simtime(master: &mut Master, max_delay: i64, delta: i64) {
    unsafe { (&mut *master.0).set_config_simtime(max_delay, delta) }
}

fn master_get_max_deltay_time_usec(master: &Master) -> i64 {
    unsafe { &*master.0 }.get_max_deltay_time_usec()
}

fn master_get_delta_time_usec(master: &Master) -> i64 {
    unsafe { &*master.0 }.get_delta_time_usec()
}

// ---------------------------------------------------------------------------
// Simevent methods
// ---------------------------------------------------------------------------

fn simevent_state(simevent: &Simevent) -> ffi::SimState {
    unsafe { (&*simevent.0).state().into() }
}

fn simevent_start(simevent: &mut Simevent) -> bool {
    unsafe { (&mut *simevent.0).start() }
}

fn simevent_stop(simevent: &mut Simevent) -> bool {
    unsafe { (&mut *simevent.0).stop() }
}

fn simevent_reset(simevent: &mut Simevent) -> bool {
    unsafe { (&mut *simevent.0).reset() }
}

fn simevent_assets(simevent: &Simevent, assets: &mut Vec<String>) {
    unsafe { (&*simevent.0).assets(assets); }
}

fn simevent_get_pdu_channel(simevent: &Simevent, asset_name: &str, channel_id: i32) -> i32 {
    unsafe { (&*simevent.0).get_pdu_channel(asset_name, channel_id) }
}

fn simevent_write_pdu(simevent: &Simevent, channel_id: i32, pdu_data: *const u8, len: usize) -> bool {
    unsafe { (&*simevent.0).write_pdu(channel_id, pdu_data, len) }
}

fn simevent_read_pdu(simevent: &Simevent, channel_id: i32, pdu_data: *mut u8, len: usize) -> bool {
    unsafe { (&*simevent.0).read_pdu(channel_id, pdu_data, len) }
}

fn simevent_pdu_size(simevent: &Simevent, channel_id: i32) -> usize {
    unsafe { (&*simevent.0).pdu_size(channel_id) }
}

fn simevent_print_master_data(simevent: &mut Simevent) {
    unsafe { (&mut *simevent.0).print_master_data() }
}

fn simevent_print_memory_log(simevent: &mut Simevent) {
    unsafe { (&mut *simevent.0).print_memory_log() }
}

// ---------------------------------------------------------------------------
// Asset methods
// ---------------------------------------------------------------------------

fn asset_register(asset: &mut Asset, name: &str, cb: &ffi::AssetCallbacksBridge) -> bool {
    let callbacks = translate_callbacks(cb);
    unsafe { (&mut *asset.0).asset_register(name, callbacks) }
}

fn asset_register_polling(asset: &mut Asset, name: &str) -> bool {
    unsafe { (&mut *asset.0).asset_register_polling(name) }
}

fn asset_get_event(asset: &Asset, name: &str) -> ffi::AssetEvent {
    unsafe { (&*asset.0).asset_get_event(name).into() }
}

fn asset_unregister(asset: &mut Asset, name: &str) -> bool {
    unsafe { (&mut *asset.0).asset_unregister(name) }
}

fn asset_notify_simtime(asset: &mut Asset, name: &str, simtime: i64) {
    unsafe { (&mut *asset.0).notify_simtime(name, simtime) }
}

fn asset_get_worldtime(asset: &Asset) -> i64 {
    unsafe { (&*asset.0).get_worldtime() }
}

fn asset_get_min_asset_time(asset: &Asset) -> i64 {
    unsafe { (&*asset.0).get_min_asset_time() }
}

fn asset_start_feedback(asset: &mut Asset, asset_name: &str, is_ok: bool) -> bool {
    unsafe { (&mut *asset.0).start_feedback(asset_name, is_ok) }
}

fn asset_stop_feedback(asset: &mut Asset, asset_name: &str, is_ok: bool) -> bool {
    unsafe { (&mut *asset.0).stop_feedback(asset_name, is_ok) }
}

fn asset_reset_feedback(asset: &mut Asset, asset_name: &str, is_ok: bool) -> bool {
    unsafe { (&mut *asset.0).reset_feedback(asset_name, is_ok) }
}

fn asset_create_pdu_channel(asset: &mut Asset, channel_id: i32, pdu_size: usize) -> bool {
    unsafe { (&mut *asset.0).create_pdu_channel(channel_id, pdu_size) }
}

fn asset_create_pdu_lchannel(
    asset: &mut Asset,
    robo_name: &str,
    channel_id: i32,
    pdu_size: usize,
) -> bool {
    unsafe { (&mut *asset.0).create_pdu_lchannel(robo_name, channel_id, pdu_size) }
}

fn asset_get_pdu_channel(asset: &Asset, robo_name: &str, channel_id: i32) -> i32 {
    unsafe { (&*asset.0).get_pdu_channel(robo_name, channel_id) }
}

fn asset_is_pdu_dirty(
    asset: &Asset,
    asset_name: &str,
    robo_name: &str,
    channel_id: i32,
) -> bool {
    unsafe { (&*asset.0).is_pdu_dirty(asset_name, robo_name, channel_id) }
}

fn asset_write_pdu(
    asset: &Asset,
    asset_name: &str,
    robo_name: &str,
    channel_id: i32,
    pdu_data: *const u8,
    len: usize,
) -> bool {
    unsafe { (&*asset.0).write_pdu(asset_name, robo_name, channel_id, pdu_data, len) }
}

fn asset_write_pdu_for_external(
    asset: &Asset,
    robo_name: &str,
    channel_id: i32,
    pdu_data: *const u8,
    len: usize,
) -> bool {
    unsafe { (&*asset.0).write_pdu_for_external(robo_name, channel_id, pdu_data, len) }
}

fn asset_read_pdu(
    asset: &Asset,
    asset_name: &str,
    robo_name: &str,
    channel_id: i32,
    pdu_data: *mut u8,
    len: usize,
) -> bool {
    unsafe { (&*asset.0).read_pdu(asset_name, robo_name, channel_id, pdu_data, len) }
}

fn asset_read_pdu_for_external(
    asset: &Asset,
    robo_name: &str,
    channel_id: i32,
    pdu_data: *mut u8,
    len: usize,
) -> bool {
    unsafe { (&*asset.0).read_pdu_for_external(robo_name, channel_id, pdu_data, len) }
}

fn asset_write_pdu_nolock(
    asset: &Asset,
    robo_name: &str,
    channel_id: i32,
    pdu_data: *const u8,
    len: usize,
) -> bool {
    unsafe { (&*asset.0).write_pdu_nolock(robo_name, channel_id, pdu_data, len) }
}

fn asset_read_pdu_nolock(
    asset: &Asset,
    robo_name: &str,
    channel_id: i32,
    pdu_data: *mut u8,
    len: usize,
) -> bool {
    unsafe { (&*asset.0).read_pdu_nolock(robo_name, channel_id, pdu_data, len) }
}

fn asset_notify_read_pdu_done(asset: &Asset, asset_name: &str) {
    unsafe { (&*asset.0).notify_read_pdu_done(asset_name); }
}

fn asset_notify_write_pdu_done(asset: &Asset, asset_name: &str) {
    unsafe { (&*asset.0).notify_write_pdu_done(asset_name); }
}

fn asset_is_pdu_sync_mode(asset: &Asset, asset_name: &str) -> bool {
    unsafe { (&*asset.0).is_pdu_sync_mode(asset_name) }
}

fn asset_is_simulation_mode(asset: &Asset) -> bool {
    unsafe { (&*asset.0).is_simulation_mode() }
}

fn asset_is_pdu_created(asset: &Asset) -> bool {
    unsafe { (&*asset.0).is_pdu_created() }
}

// ---------------------------------------------------------------------------
// Helper: translate the cxx `AssetCallbacksBridge` (fn-pointer slots) into the
// Rust `AssetCallbacks` used by the controller impls.
// ---------------------------------------------------------------------------

fn translate_callbacks(cb: &ffi::AssetCallbacksBridge) -> AssetCallbacks {
    AssetCallbacks {
        start: fn_slot(cb.start),
        stop: fn_slot(cb.stop),
        reset: fn_slot(cb.reset),
    }
}

/// Reinterpret an opaque function-pointer slot (from C++ as `usize`) back into a
/// Rust `fn()` trampoline. A zero slot means "no callback".
fn fn_slot(raw: usize) -> fn() {
    if raw == 0 {
        // Null trampoline: represents "no callback". Transmute of a zero
        // integer (no provenance) into `fn()` is sound; the resulting pointer is
        // a null, non-callable trampoline, matching C++ semantics for a missing
        // callback.
        #[allow(clippy::transmute_null_to_fn)]
        #[allow(invalid_value)]
        unsafe {
            std::mem::transmute::<usize, fn()>(0usize)
        }
    } else {
        #[allow(clippy::transmute_null_to_fn)]
        unsafe {
            std::mem::transmute::<usize, fn()>(raw)
        }
    }
}

// ---------------------------------------------------------------------------
// Conversions between cxx enums and the Rust trait enums. cxx enums carry an
// extra `repr` field for arbitrary discriminants, so every arm matches and the
// catch-all `repr` arm defaults to a safe value.
// ---------------------------------------------------------------------------

impl From<HakoSimulationStateType> for ffi::SimState {
    fn from(value: HakoSimulationStateType) -> Self {
        match value {
            HakoSimulationStateType::Stopped => ffi::SimState::Stopped,
            HakoSimulationStateType::Runnable => ffi::SimState::Runnable,
            HakoSimulationStateType::Running => ffi::SimState::Running,
            HakoSimulationStateType::Stopping => ffi::SimState::Stopping,
            HakoSimulationStateType::Resetting => ffi::SimState::Resetting,
            HakoSimulationStateType::Error => ffi::SimState::Error,
            HakoSimulationStateType::Terminated => ffi::SimState::Terminated,
            HakoSimulationStateType::Any => ffi::SimState::Any,
            HakoSimulationStateType::Count => ffi::SimState::Count,
        }
    }
}

impl From<ffi::SimState> for HakoSimulationStateType {
    fn from(value: ffi::SimState) -> Self {
        match value {
            ffi::SimState::Stopped => HakoSimulationStateType::Stopped,
            ffi::SimState::Runnable => HakoSimulationStateType::Runnable,
            ffi::SimState::Running => HakoSimulationStateType::Running,
            ffi::SimState::Stopping => HakoSimulationStateType::Stopping,
            ffi::SimState::Resetting => HakoSimulationStateType::Resetting,
            ffi::SimState::Error => HakoSimulationStateType::Error,
            ffi::SimState::Terminated => HakoSimulationStateType::Terminated,
            ffi::SimState::Any => HakoSimulationStateType::Any,
            ffi::SimState::Count => HakoSimulationStateType::Count,
            // cxx enums carry a `repr` field for arbitrary discriminants.
            _ => HakoSimulationStateType::Stopped,
        }
    }
}

impl From<HakoSimulationAssetEventType> for ffi::AssetEvent {
    fn from(value: HakoSimulationAssetEventType) -> Self {
        match value {
            HakoSimulationAssetEventType::None => ffi::AssetEvent::None,
            HakoSimulationAssetEventType::Start => ffi::AssetEvent::Start,
            HakoSimulationAssetEventType::Stop => ffi::AssetEvent::Stop,
            HakoSimulationAssetEventType::Reset => ffi::AssetEvent::Reset,
            HakoSimulationAssetEventType::Error => ffi::AssetEvent::Error,
            HakoSimulationAssetEventType::Count => ffi::AssetEvent::Count,
        }
    }
}
