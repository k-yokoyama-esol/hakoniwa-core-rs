//! RPC: notify() + HakoInternalRpc

//! C++ port of `core/rpc/hako_internal_rpc.hpp`.
//!
//! Two things live here:
//!  * `notify()` — a free function that stamps an event into an asset's shared
//!    state and wakes it up (either via a semaphore for remote assets or by
//!    calling its in-process callback).
//!  * `HakoInternalRpc` — the per-asset RPC object that owns a proxy thread
//!    delivering those events when the asset lives in a different process.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::data::hako_master_data::HakoMasterData;
use crate::hako::core::context::hako_context::HakoContext;
use crate::hako::log::add as hako_log;
use crate::hako::utils::hako_share::r#impl::hako_sem_flock;
use crate::hako::utils::hako_string::hako_fixed2string;
use crate::types::hako_types::HakoAssetIdType;
use crate::data::hako_base_data::HakoAssetEventType;

/// Wrapper around the raw master-data pointer so it can be moved into the
/// asset proxy thread. The master-data segment lives for the lifetime of the
/// process, so shipping the pointer across the thread boundary is sound as
/// long as callers follow the C++ contract: join the proxy thread before the
/// owning `HakoInternalRpc` (and thus the pointer) is dropped.
struct MasterDataPtr(*mut HakoMasterData);
unsafe impl Send for MasterDataPtr {}

/// Return whether a `u32` master-data pid belongs to the current process.
///
/// The pid fields in the shared master-data layout are `u32` (ABI), while
/// [`HakoContext::is_same_pid`] compares against a `PidType` (`i32` on Unix,
/// `u32` on Windows). This adapter converts and forwards the comparison.
fn is_same_process(pid: u32) -> bool {
    HakoContext::new().is_same_pid(pid as crate::types::hako_osdeps::PidType)
}

// `not_unsafe_ptr_arg_deref` is triggered because this free function
// dereferences `master_data` (a raw pointer) inside `unsafe {}` blocks. The
// dereferences are pre-guarded by an `is_null()` check at the top, so the
// function is already safe to call with a non-null pointer. Marking the whole
// public signature `unsafe fn` would break the call site (`rpc::notify`).
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn notify(master_data: *mut HakoMasterData, asset_id: HakoAssetIdType, event_id: HakoAssetEventType) {
    if master_data.is_null() {
        return;
    }

    // Stamp the event into the shared event slot and reset the feedback flag.
    // The asset's pid lives on the event entry, so capture it here while we
    // hold the mutable borrow of that slot (needed after the borrow is released
    // for the cross-process check below).
    // SAFETY: `master_data` is non-null (guarded above) and points at the
    // process-lifetime master-data segment.
    let (asset_pid, semid, asset) = unsafe {
        let master = &mut *master_data;
        let ev = master
            .mut_get_asset_event_nolock(asset_id)
            .expect("event slot should be allocated");
        ev.event = event_id;
        ev.event_feedback = false;
        let pid = ev.pid;
        // Capture the master semid while the borrow is live; the
        // cross-process wake-up below needs it after `asset` is consumed.
        (pid, master.get_semid(), master.get_asset(asset_id))
    };
    match asset {
        Some(a) => {
            // No start callback => asset runs in a separate process; notify it.
            let cb: usize = a.callback.start as usize;
            if cb == 0 {
                return;
            }

            // If the asset runs in another process, signal the semaphore and
            // return; the asset's proxy thread will pick up the event.
            if !HakoContext::new().is_same_pid(asset_pid as crate::types::hako_osdeps::PidType) {
                hako_sem_flock::asset_up(semid, asset_id);
                return;
            }

            // Same process: call the in-process callback directly.
            match event_id {
                HakoAssetEventType::Start => {
                    hako_log(
                        "INFO",
                        file!(),
                        line!(),
                        "notify",
                        &format!(
                            "asset_id={}, notify:start",
                            hako_fixed2string(&a.name)
                        ),
                    );
                    (a.callback.start)();
                }
                HakoAssetEventType::Stop => {
                    hako_log(
                        "INFO",
                        file!(),
                        line!(),
                        "notify",
                        &format!(
                            "asset_id={}, notify:stop",
                            hako_fixed2string(&a.name)
                        ),
                    );
                    (a.callback.stop)();
                }
                HakoAssetEventType::Reset => {
                    hako_log(
                        "INFO",
                        file!(),
                        line!(),
                        "notify",
                        &format!(
                            "asset_id={}, notify:reset",
                            hako_fixed2string(&a.name)
                        ),
                    );
                    (a.callback.reset)();
                }
                _ => {}
            }
        }
        None => {
            hako_log(
                "INFO",
                file!(),
                line!(),
                "notify",
                &format!("asset_id={} not found", asset_id),
            );
        }
    }
}

/// Per-asset RPC controller (mirrors the C++ `IHakoInternalRpc`).
///
/// Owns the map of asset-event -> callback used to dispatch lifecycle events
/// to an in-process asset, and (for assets in another process) a proxy thread
/// that polls the master-data event slot and calls the matching callback.
pub struct HakoInternalRpc {
    /// Map of HAKO_CONFIG asset event ids to their registered callbacks.
    map_: Mutex<HashMap<HakoAssetEventType, fn()>>,
    /// Id of the owning asset.
    asset_id_: HakoAssetIdType,
    /// Raw pointer to the shared master data segment.
    master_data_: *mut HakoMasterData,
    /// Handle to the proxy thread, present only for cross-process assets.
    proxy_thread_: Option<std::thread::JoinHandle<()>>,
}

impl HakoInternalRpc {
    /// Create a new RPC controller for `asset_id` backed by `master_data`.
    pub fn new(asset_id_: HakoAssetIdType, master_data_: *mut HakoMasterData) -> Self {
        HakoInternalRpc {
            map_: Mutex::new(HashMap::new()),
            asset_id_,
            master_data_,
            proxy_thread_: None,
        }
    }

    /// Shared reference to the master-data segment.
    ///
    /// The single safe accessor through which every read of the raw
    /// `master_data_` pointer flows: the pointer stays private and the deref
    /// happens exactly here.
    #[inline]
    fn master(&self) -> &HakoMasterData {
        // SAFETY: `master_data_` points at the process-lifetime master-data
        // segment, set in `new()` and valid for the whole life of this object
        // (the C++ owner drops `HakoInternalRpc` before detaching the segment).
        unsafe { &*self.master_data_ }
    }

    /// Register the callback invoked for a given HAKO_CONFIG asset event.
    ///
    /// Mirrors `IHakoInternalRpc::register_callback`. Cross-process assets
    /// additionally take the asset semaphore down so the proxy thread can poll
    /// the shared event slot.
    pub fn register_callback(&mut self, event_id: HakoAssetEventType, callback: fn()) {
        // C++ passes a raw void(*)() pointer; a null callback is a null
        // function pointer (usize 0).
        if (callback as usize) == 0 {
            return;
        }

        if self.master_data_.is_null() {
            return;
        }

        // Cross-process assets live in a different segment; acquire the asset
        // semaphore so the proxy thread can read the event slot.
        let master = self.master();
        if !is_same_process(master.get_master_pid()) {
            hako_sem_flock::asset_down(master.get_semid(), self.asset_id_);
        }

        self.map_.lock().unwrap().insert(event_id, callback);
    }

    /// Start delivering events.
    ///
    /// No-op for in-process assets (the dispatcher calls callbacks directly);
    /// spawns a proxy thread for cross-process assets.
    pub fn start(&mut self) {
        let master = self.master();
        if !is_same_process(master.get_master_pid()) {
            let data = MasterDataPtr(self.master_data_);
            let map = self.map_.lock().unwrap().clone();
            let asset_id = self.asset_id_;
            self.proxy_thread_ = Some(std::thread::spawn(move || {
                HakoInternalRpc::proxy_thread(data, map, asset_id);
            }));
        }
    }

    /// Stop delivering events.
    ///
    /// For cross-process assets, releases the asset semaphore and joins the
    /// proxy thread.
    pub fn stop(&mut self) {
        // The proxy thread is joined below before this object is dropped, so
        // the segment borrow stays valid through `asset_up`.
        let master = self.master();
        if !is_same_process(master.get_master_pid()) {
            hako_sem_flock::asset_up(master.get_semid(), self.asset_id_);
            if let Some(handle) = self.proxy_thread_.take() {
                let _ = handle.join();
            }
        }
        self.map_.lock().unwrap().clear();
    }

    /// The proxy-thread entrypoint for cross-process assets.
    ///
    /// Loops: acquire the asset semaphore, read the shared event slot, and
    /// invoke the registered callback for the observed event.
    fn proxy_thread(data: MasterDataPtr, map: HashMap<HakoAssetEventType, fn()>, asset_id: HakoAssetIdType) {
        // SAFETY: `data.0` is the process-lifetime master-data segment; the
        // owning HakoInternalRpc joins this thread before the pointer dies.
        // One guarded borrow replaces the per-iteration raw derefs.
        let master = unsafe { &*data.0 };
        let semid = master.get_semid();

        loop {
            hako_sem_flock::asset_down(semid, asset_id);

            let ev = master.get_asset_event_nolock(asset_id);
            match ev.map(|e| e.event) {
                Some(HakoAssetEventType::Start)
                | Some(HakoAssetEventType::Stop)
                | Some(HakoAssetEventType::Reset) => {
                    let cb = map.get(&ev.unwrap().event).copied();
                    if let Some(cb) = cb {
                        cb();
                    }
                }
                _ => {}
            }
        }
    }
}
