//! Registration surface for the C++ master-extension PDU hooks.
//!
//! The C++ service protocol (`HakoProData`) implements
//! `IHakoMasterExtension::on_pdu_data_create` / `on_pdu_data_reset`, which the
//! C++ reference core fires from `HakoPduData::create()` and
//! `HakoMasterData::destroy_pdu_data()` (see
//! `hakoniwa-core-cpp/src/hako/data/hako_pdu_data.hpp` and
//! `hako_master_data.hpp`). Those hooks bump `run_generation` and clear the
//! per-run service flags (`hakoniwa-core-pro` #109), so the service-protocol
//! client/server `reset_if_new_run()` checks discard the previous run's state
//! on every start.
//!
//! In the hybrid runtime the PDU create/reset path lives in this Rust core,
//! while `HakoProData` lives in the C++ `hako` library. The conductor binary
//! exports no dynamic symbols, so the `.so` cannot call back into C++ by
//! symbol lookup; instead `hako::init()` (conductor-only) registers two
//! `extern "C"` trampolines here via [`hako_register_pdu_hooks`], and
//! `HakoMasterData::create_pdu_data` / `destroy_pdu_data` fire them at the
//! same points the C++ reference fires the extension hooks.
//!
//! In processes that never register (assets, clients, servers) the hooks stay
//! null and firing is a no-op, matching the C++ `master_ext_ == nullptr`
//! guard.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Signature of the C++ trampolines registered by `hako::init()`.
pub type HookFn = extern "C" fn();

/// Signature of the C++ asset-extension write trampolines registered by
/// `hako::create_asset_controller()`. They take the real channel id.
pub type WriteHookFn = extern "C" fn(i32);
pub type BeforeWriteHookFn = extern "C" fn(i32) -> bool;

static ON_PDU_DATA_CREATE: AtomicUsize = AtomicUsize::new(0);
static ON_PDU_DATA_RESET: AtomicUsize = AtomicUsize::new(0);
static ON_PDU_DATA_BEFORE_WRITE: AtomicUsize = AtomicUsize::new(0);
static ON_PDU_DATA_WRITE: AtomicUsize = AtomicUsize::new(0);
static ON_PDU_DATA_LOAD: AtomicUsize = AtomicUsize::new(0);

fn load_hook(slot: &AtomicUsize) -> Option<HookFn> {
    let value = slot.load(Ordering::Acquire);
    if value == 0 {
        return None;
    }
    // SAFETY: `value` was stored from a `HookFn` (a valid, process-lifetime
    // `extern "C"` function pointer) under `SeqCst` in the register call.
    Some(unsafe { std::mem::transmute::<usize, HookFn>(value) })
}

/// Register the C++ master-extension trampolines.
///
/// Called once from `hako::init()` in the conductor process. Passing `None`
/// for a hook clears it. The pointers must remain valid for the process
/// lifetime; the C++ side stores them in static trampolines, so they do.
// The parameters are written as inline `Option<extern "C" fn ..>` types
// rather than the `HookFn` aliases: cbindgen renders an inline function
// pointer as a proper C function-pointer parameter, while a named alias
// wrapped in `Option` becomes an opaque struct in the generated header.
// The aliases above stay the internal storage/`transmute` contract.
#[no_mangle]
pub extern "C" fn hako_register_pdu_hooks(
    on_create: Option<extern "C" fn()>,
    on_reset: Option<extern "C" fn()>,
) {
    let create_val = on_create.map_or(0, |f| f as usize);
    let reset_val = on_reset.map_or(0, |f| f as usize);
    ON_PDU_DATA_CREATE.store(create_val, Ordering::SeqCst);
    ON_PDU_DATA_RESET.store(reset_val, Ordering::SeqCst);
}

/// Register the C++ asset-extension PDU write trampolines.
///
/// Called from `hako::create_asset_controller()` in every asset process. The
/// C++ reference core fires `IHakoAssetExtension::on_pdu_data_before_write` /
/// `on_pdu_data_write` from the locking `HakoPduData::write_pdu()`; the
/// `on_pdu_data_write` hook is what sets the recv-event `recv_flag` that
/// `hako_asset_check_data_recv_event()` observes. The Rust locking
/// `write_pdu()` fires these trampolines at the same points.
#[no_mangle]
pub extern "C" fn hako_register_pdu_write_hooks(
    on_before_write: Option<extern "C" fn(i32) -> bool>,
    on_write: Option<extern "C" fn(i32)>,
) {
    let before_val = on_before_write.map_or(0, |f| f as usize);
    let write_val = on_write.map_or(0, |f| f as usize);
    ON_PDU_DATA_BEFORE_WRITE.store(before_val, Ordering::SeqCst);
    ON_PDU_DATA_WRITE.store(write_val, Ordering::SeqCst);
}

/// Register the C++ master-extension PDU *load* trampoline.
///
/// The C++ reference core fires `IHakoMasterExtension::on_pdu_data_load()`
/// from `HakoPduData::load()` once the PDU payload region has been attached;
/// `HakoProData` implements it to populate the service table in every process
/// that shares the PDU data. The C++ pro layer registers its static
/// trampoline here (via the FFI surface in `api::hako_core_ffi`) and
/// [`fire_on_pdu_data_load`] is called from the Rust `HakoPduData::load()` at
/// the same point. Passing `None` clears the hook.
#[no_mangle]
pub extern "C" fn hako_register_pdu_load_hook(on_load: Option<extern "C" fn()>) {
    let load_val = on_load.map_or(0, |f| f as usize);
    ON_PDU_DATA_LOAD.store(load_val, Ordering::SeqCst);
}

fn load_write_hook(slot: &AtomicUsize) -> Option<WriteHookFn> {
    let value = slot.load(Ordering::Acquire);
    if value == 0 {
        return None;
    }
    // SAFETY: `value` was stored from a `WriteHookFn` (a valid, process-lifetime
    // `extern "C"` function pointer) under `SeqCst` in the register call.
    Some(unsafe { std::mem::transmute::<usize, WriteHookFn>(value) })
}

/// Fire `IHakoAssetExtension::on_pdu_data_before_write` if registered.
///
/// Mirrors the C++ call site in the locking `HakoPduData::write_pdu()`: a
/// `false` return means the channel is busy and the write must be aborted.
/// With no hook registered (conductor, clients) this allows the write,
/// matching the C++ `asset_extension_ == nullptr` guard.
pub fn fire_on_pdu_data_before_write(real_channel_id: i32) -> bool {
    let value = ON_PDU_DATA_BEFORE_WRITE.load(Ordering::Acquire);
    if value == 0 {
        return true;
    }
    // SAFETY: `value` was stored from a `BeforeWriteHookFn` (a valid,
    // process-lifetime `extern "C"` function pointer) under `SeqCst`.
    let hook = unsafe { std::mem::transmute::<usize, BeforeWriteHookFn>(value) };
    hook(real_channel_id)
}

/// Fire `IHakoAssetExtension::on_pdu_data_write` if registered.
///
/// Mirrors the C++ call site in the locking `HakoPduData::write_pdu()`, after
/// the payload copy and version bump.
pub fn fire_on_pdu_data_write(real_channel_id: i32) {
    if let Some(hook) = load_write_hook(&ON_PDU_DATA_WRITE) {
        hook(real_channel_id);
    }
}

/// Fire `IHakoMasterExtension::on_pdu_data_create` if registered.
///
/// Mirrors the C++ call site in `HakoPduData::create()`: fired after the PDU
/// payload region has been (re)allocated and zeroed.
pub fn fire_on_pdu_data_create() {
    if let Some(hook) = load_hook(&ON_PDU_DATA_CREATE) {
        hook();
    }
}

/// Fire `IHakoMasterExtension::on_pdu_data_reset` if registered.
///
/// Mirrors the C++ call site in `HakoMasterData::destroy_pdu_data()`: fired
/// *before* the PDU payload region is zeroed.
pub fn fire_on_pdu_data_reset() {
    if let Some(hook) = load_hook(&ON_PDU_DATA_RESET) {
        hook();
    }
}

/// Fire `IHakoMasterExtension::on_pdu_data_load` if registered.
///
/// Mirrors the C++ call site in `HakoPduData::load()`, fired after the payload
/// region has been attached. With no hook registered (assets that never
/// register, clients) this is a no-op, matching the C++
/// `master_ext_ == nullptr` guard.
pub fn fire_on_pdu_data_load() {
    if let Some(hook) = load_hook(&ON_PDU_DATA_LOAD) {
        hook();
    }
}
