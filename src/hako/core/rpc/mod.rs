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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::data::hako_base_data::HakoAssetEventType;
use crate::data::hako_master_data::HakoMasterData;
use crate::hako::core::context::hako_context::HakoContext;
use crate::hako::log::add as hako_log;
use crate::hako::utils::hako_share::r#impl::hako_sem_flock;
use crate::hako::utils::hako_string::hako_fixed2string;
use crate::types::hako_types::HakoAssetIdType;

/// Wrapper around the raw master-data pointer so it can be moved into the
/// asset proxy thread. The master-data segment lives for the lifetime of the
/// process, so shipping the pointer across the thread boundary is sound as
/// long as callers follow the C++ contract: join the proxy thread before the
/// owning `HakoInternalRpc` (and thus the pointer) is dropped.
struct MasterDataPtr(*mut HakoMasterData);
unsafe impl Send for MasterDataPtr {}

/// Callback map shared between a `HakoInternalRpc` and its proxy thread.
type AssetCallbackMap = Arc<Mutex<HashMap<HakoAssetEventType, fn()>>>;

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
pub fn notify(
    master_data: *mut HakoMasterData,
    asset_id: HakoAssetIdType,
    event_id: HakoAssetEventType,
) {
    if master_data.is_null() {
        return;
    }

    // Stamp the event into the shared event slot and reset the feedback flag.
    // The asset's pid lives on the event entry, so capture it here while we
    // hold the mutable borrow of that slot (needed after the borrow is released
    // for the cross-process check below).
    // SAFETY: `master_data` is non-null (guarded above) and points at the
    // process-lifetime master-data segment.
    let captured = unsafe {
        let master = &mut *master_data;
        match master.mut_get_asset_event_nolock(asset_id) {
            Some(ev) => {
                ev.event = event_id;
                ev.event_feedback = false;
                let pid = ev.pid;
                // Capture the master semid while the borrow is live; the
                // cross-process wake-up below needs it after `asset` is consumed.
                Some((pid, master.get_semid(), master.get_asset(asset_id)))
            }
            None => None,
        }
    };
    // The conductor can free an asset slot concurrently (asset-timeout
    // unregister); a missing slot is a lost notify, not a panic — the caller
    // (simevent start/stop/reset) crosses an FFI boundary into Rust.
    let Some((asset_pid, semid, asset)) = captured else {
        hako_log(
            "WARN",
            file!(),
            line!(),
            "notify",
            &format!("asset_id={} event slot is not allocated", asset_id),
        );
        return;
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
                        &format!("asset_id={}, notify:start", hako_fixed2string(&a.name)),
                    );
                    (a.callback.start)();
                }
                HakoAssetEventType::Stop => {
                    hako_log(
                        "INFO",
                        file!(),
                        line!(),
                        "notify",
                        &format!("asset_id={}, notify:stop", hako_fixed2string(&a.name)),
                    );
                    (a.callback.stop)();
                }
                HakoAssetEventType::Reset => {
                    hako_log(
                        "INFO",
                        file!(),
                        line!(),
                        "notify",
                        &format!("asset_id={}, notify:reset", hako_fixed2string(&a.name)),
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
    /// Shared with the proxy thread (via `Arc`) so callbacks registered after
    /// `start()` are still visible to it.
    map_: AssetCallbackMap,
    /// Id of the owning asset.
    asset_id_: HakoAssetIdType,
    /// Raw pointer to the shared master data segment.
    master_data_: *mut HakoMasterData,
    /// Termination flag for the proxy thread, set by `stop()`.
    running_: Option<Arc<AtomicBool>>,
    /// Handle to the proxy thread, present only for cross-process assets.
    proxy_thread_: Option<std::thread::JoinHandle<()>>,
}

impl HakoInternalRpc {
    /// Create a new RPC controller for `asset_id` backed by `master_data`.
    pub fn new(asset_id_: HakoAssetIdType, master_data_: *mut HakoMasterData) -> Self {
        HakoInternalRpc {
            map_: Arc::new(Mutex::new(HashMap::new())),
            asset_id_,
            master_data_,
            running_: None,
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
            let map = Arc::clone(&self.map_);
            let running = Arc::new(AtomicBool::new(true));
            self.running_ = Some(Arc::clone(&running));
            let asset_id = self.asset_id_;
            self.proxy_thread_ = Some(std::thread::spawn(move || {
                HakoInternalRpc::proxy_thread(data, map, asset_id, running);
            }));
        }
    }

    /// Stop delivering events.
    ///
    /// For cross-process assets, releases the asset semaphore and joins the
    /// proxy thread.
    pub fn stop(&mut self) {
        // Take what the proxy shutdown needs before touching `self` fields
        // again: the segment borrow ends with this block.
        let (cross_process, semid) = {
            let master = self.master();
            (
                !is_same_process(master.get_master_pid()),
                master.get_semid(),
            )
        };
        if cross_process {
            // Clear the termination flag first, then post the semaphore once
            // so a thread blocked in `asset_down` wakes, observes the flag,
            // and exits; without this the join below would block forever when
            // a Stop callback returns without exiting the process.
            if let Some(running) = self.running_.take() {
                running.store(false, Ordering::Release);
            }
            hako_sem_flock::asset_up(semid, self.asset_id_);
            if let Some(handle) = self.proxy_thread_.take() {
                let _ = handle.join();
            }
        }
        self.map_.lock().unwrap().clear();
    }

    /// The proxy-thread entrypoint for cross-process assets.
    ///
    /// Loops while `running` stays set: acquire the asset semaphore, read the
    /// shared event slot, and invoke the registered callback for the observed
    /// event. `stop()` clears the flag and posts the semaphore to break the
    /// blocking `asset_down`.
    fn proxy_thread(
        data: MasterDataPtr,
        map: AssetCallbackMap,
        asset_id: HakoAssetIdType,
        running: Arc<AtomicBool>,
    ) {
        // SAFETY: `data.0` is the process-lifetime master-data segment; the
        // owning HakoInternalRpc joins this thread before the pointer dies.
        // One guarded borrow replaces the per-iteration raw derefs.
        let master = unsafe { &*data.0 };
        let semid = master.get_semid();

        while running.load(Ordering::Acquire) {
            hako_sem_flock::asset_down(semid, asset_id);
            if !running.load(Ordering::Acquire) {
                break;
            }
            let event = master.get_asset_event_nolock(asset_id).map(|e| e.event);
            if matches!(
                event,
                Some(HakoAssetEventType::Start)
                    | Some(HakoAssetEventType::Stop)
                    | Some(HakoAssetEventType::Reset)
            ) {
                let cb = map.lock().unwrap().get(&event.unwrap()).copied();
                if let Some(cb) = cb {
                    cb();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::hako_base_data::HakoAssetType;
    use crate::test_support::{config_serial_lock, TempCoreConfig};
    use crate::types::hako_types::AssetCallbackType;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::time::Duration;

    /// Pid that cannot collide with a real pid on Linux (pid_max <= 2^22).
    const FOREIGN_PID: u32 = 4_000_000_000;

    static FIRED: AtomicUsize = AtomicUsize::new(0);
    fn count_cb() {
        FIRED.fetch_add(1, Ordering::SeqCst);
    }
    fn noop_cb() {}

    /// Move the rpc controller (raw master pointer inside) to a helper
    /// thread so `stop()` can be asserted deadlock-free with a bounded wait.
    /// The master segment outlives the thread: the test joins before destroy.
    struct SendRpc(HakoInternalRpc);
    // SAFETY: the test keeps the master segment alive until the thread that
    // owns this value has finished (bounded channel join before destroy).
    unsafe impl Send for SendRpc {}
    impl SendRpc {
        // Method on the wrapper so the closure captures the whole `SendRpc`
        // (disjoint field capture would otherwise grab the non-Send field).
        fn stop(self) {
            let mut inner = self.0;
            inner.stop();
        }
    }

    /// Bounded `stop()`: fails the test instead of hanging the suite if the
    /// proxy thread does not terminate (A5 regression).
    fn stop_bounded(rpc: HakoInternalRpc) {
        let (tx, rx) = mpsc::channel();
        let send = SendRpc(rpc);
        std::thread::spawn(move || {
            send.stop();
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(10))
            .expect("stop() deadlocked: proxy thread did not terminate");
    }

    /// Fresh mmap master with `master_pid` forged to another process and one
    /// registered asset whose event slot claims the foreign pid.
    fn foreign_master_with_asset(name: &str) -> (TempCoreConfig, HakoMasterData, HakoAssetIdType) {
        let (cfg, _dir) = TempCoreConfig::new();
        let mut master = HakoMasterData::new();
        master.init("mmap").expect("init master");
        master.set_master_pid_for_test(FOREIGN_PID);
        let cb = AssetCallbackType {
            start: count_cb,
            stop: noop_cb,
            reset: noop_cb,
        };
        let id = master.alloc_asset(name, HakoAssetType::Inside, Some(&cb));
        assert!(id >= 0, "alloc_asset failed");
        {
            let ev = master.mut_get_asset_event_nolock(id).expect("event slot");
            ev.pid = FOREIGN_PID;
        }
        (cfg, master, id)
    }

    #[test]
    fn stop_joins_proxy_thread_without_events() {
        let _serial = config_serial_lock();
        let (_cfg, master, id) = foreign_master_with_asset("rpc-stop");
        let semid = master.get_semid();

        // Permit for register_callback's asset_down (fresh flock counters are 0).
        hako_sem_flock::asset_up(semid, id);
        let mut rpc = HakoInternalRpc::new(id, master.as_ptr());
        rpc.register_callback(HakoAssetEventType::Start, noop_cb);
        rpc.start();

        // No event was ever posted: the proxy sits blocked in asset_down.
        // stop() must clear the flag, post the semaphore, and join.
        stop_bounded(rpc);
        drop(master);
    }

    #[test]
    fn proxy_delivers_cross_process_start_event() {
        let _serial = config_serial_lock();
        let (_cfg, master, id) = foreign_master_with_asset("rpc-deliver");
        let semid = master.get_semid();

        hako_sem_flock::asset_up(semid, id);
        let mut rpc = HakoInternalRpc::new(id, master.as_ptr());
        rpc.register_callback(HakoAssetEventType::Start, count_cb);
        rpc.start();

        let before = FIRED.load(Ordering::SeqCst);
        // Conductor side: stamp Start and wake the asset (cross-process pid
        // makes notify post the semaphore instead of calling the callback).
        notify(master.as_ptr(), id, HakoAssetEventType::Start);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while FIRED.load(Ordering::SeqCst) == before && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            FIRED.load(Ordering::SeqCst) > before,
            "proxy thread did not deliver the Start event"
        );

        stop_bounded(rpc);
        drop(master);
    }

    #[test]
    fn callback_registered_after_start_is_visible_to_proxy() {
        let _serial = config_serial_lock();
        let (_cfg, master, id) = foreign_master_with_asset("rpc-late");
        let semid = master.get_semid();

        // Start the proxy with an empty map, then register late: the shared
        // Arc<Mutex<HashMap>> must expose the callback to the running thread.
        let mut rpc = HakoInternalRpc::new(id, master.as_ptr());
        rpc.start();

        hako_sem_flock::asset_up(semid, id); // permit for asset_down in register
        rpc.register_callback(HakoAssetEventType::Start, count_cb);

        let before = FIRED.load(Ordering::SeqCst);
        notify(master.as_ptr(), id, HakoAssetEventType::Start);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while FIRED.load(Ordering::SeqCst) == before && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            FIRED.load(Ordering::SeqCst) > before,
            "callback registered after start() was not seen by the proxy"
        );

        stop_bounded(rpc);
        drop(master);
    }

    #[test]
    fn notify_missing_asset_slot_is_dropped_not_panicked() {
        let _serial = config_serial_lock();
        let (_cfg, _dir) = TempCoreConfig::new();
        let mut master = HakoMasterData::new();
        master.init("mmap").expect("init master");

        let before = FIRED.load(Ordering::SeqCst);
        // Unregistered asset id: the event slot lookup fails; notify must
        // log and return (A6 regression), never panic across the FFI boundary.
        notify(master.as_ptr(), 3, HakoAssetEventType::Start);
        assert_eq!(FIRED.load(Ordering::SeqCst), before);

        master.destroy();
    }

    #[test]
    fn notify_same_process_invokes_callback_directly() {
        let _serial = config_serial_lock();
        let (_cfg, _dir) = TempCoreConfig::new();
        let mut master = HakoMasterData::new();
        master.init("mmap").expect("init master");
        let cb = AssetCallbackType {
            start: count_cb,
            stop: noop_cb,
            reset: noop_cb,
        };
        let id = master.alloc_asset("rpc-local", HakoAssetType::Inside, Some(&cb));
        assert!(id >= 0);

        // Master pid stays this process: notify calls the callback inline.
        let before = FIRED.load(Ordering::SeqCst);
        notify(master.as_ptr(), id, HakoAssetEventType::Start);
        assert_eq!(FIRED.load(Ordering::SeqCst), before + 1);

        // In-process rpc has no proxy thread; start/stop only manage the map.
        let mut rpc = HakoInternalRpc::new(id, master.as_ptr());
        rpc.register_callback(HakoAssetEventType::Start, count_cb);
        rpc.start();
        rpc.stop();

        master.destroy();
    }
}
