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
//! `extern "C"` trampolines here via [`hako_rust_register_pdu_hooks`], and
//! `HakoMasterData::create_pdu_data` / `destroy_pdu_data` fire them at the
//! same points the C++ reference fires the extension hooks.
//!
//! In processes that never register (assets, clients, servers) the hooks stay
//! null and firing is a no-op, matching the C++ `master_ext_ == nullptr`
//! guard.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Signature of the C++ trampolines registered by `hako::init()`.
type HookFn = extern "C" fn();

static ON_PDU_DATA_CREATE: AtomicUsize = AtomicUsize::new(0);
static ON_PDU_DATA_RESET: AtomicUsize = AtomicUsize::new(0);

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
#[no_mangle]
pub extern "C" fn hako_rust_register_pdu_hooks(on_create: Option<HookFn>, on_reset: Option<HookFn>) {
    let create_val = on_create.map_or(0, |f| f as usize);
    let reset_val = on_reset.map_or(0, |f| f as usize);
    ON_PDU_DATA_CREATE.store(create_val, Ordering::SeqCst);
    ON_PDU_DATA_RESET.store(reset_val, Ordering::SeqCst);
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
