//! RPC: notify() + HakoInternalRpc

//! C++ port of `core/rpc/hako_internal_rpc.hpp`.
//!
//! Two things live here:
//!  * `notify()` — a free function that stamps an event into an asset's shared
//!    state and wakes it up (either via a semaphore for remote assets or by
//!    calling its in-process callback).
//!  * `HakoInternalRpc` — the per-asset RPC object that owns a proxy thread
//!    delivering those events when the asset lives in a different process.

use crate::data::hako_master_data::HakoMasterData;
use crate::hako::core::context::hako_context::HakoContext;
use crate::hako::log::add as hako_log;
use crate::hako::utils::hako_share::h_impl::hako_sem_flock;
use crate::hako::utils::hako_string::hako_fixed2string;
use crate::types::hako_types::HakoAssetIdType;
use crate::data::hako_base_data::HakoAssetEventType;

pub fn notify(master_data: *mut HakoMasterData, asset_id: HakoAssetIdType, event_id: HakoAssetEventType) {
    if master_data.is_null() {
        return;
    }

    // Stamp the event into the shared event slot and reset the feedback flag.
    // The asset's pid lives on the event entry, so capture it here while we
    // hold the mutable borrow of that slot (needed after the borrow is released
    // for the cross-process check below).
    let asset_pid: u32 = unsafe {
        let ev = (*master_data)
            .mut_get_asset_event_nolock(asset_id)
            .expect("event slot should be allocated");
        ev.event = event_id;
        ev.event_feedback = false;
        ev.pid
    };

    let asset = unsafe { (*master_data).get_asset(asset_id) };
    match asset {
        Some(a) => {
            // No start callback => asset runs in a separate process; notify it.
            let cb: usize = a.callback.start as usize;
            if cb == 0 {
                return;
            }

            // If the asset runs in another process, signal the semaphore and
            // return; the asset's proxy thread will pick up the event.
            if !HakoContext::new().is_same_pid(asset_pid as i32) {
                hako_sem_flock::asset_up(
                    unsafe { (*master_data).get_semid() },
                    asset_id,
                );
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
