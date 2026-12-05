//! Simulation-event controller.
//!
//! Rust port of the C++ `hako::HakoSimulationEventController` (the C++
//! `hako_simevent_impl.hpp/.cpp`). This controller drives the simulation
//! state machine and performs the per-step event handling that the conductor's
//! tight loop calls into (`do_event_handling`).
//!
//! The C++ implementation stores a
//! `std::shared_ptr<hako::data::HakoMasterData>` plus a
//! `std::shared_ptr<hako::IHakoAssetController>` (obtained once via
//! `hako::create_asset_controller()`). On the Rust side the shared data lives
//! forever in the process-wide segment, so we hold a raw `*mut HakoMasterData`
//! pointer rather than an `Arc`. Likewise the asset controller is boxed; its
//! lifetime extends for the process, and its `notify()` path only touches
//! master-data via the stored raw pointer.

use crate::api::hako_asset::AssetController;
use crate::api::hako_simevent::SimeventController;
use crate::config::HAKO_DATA_MAX_ASSET_NUM;
use crate::data::hako_base_data::{HakoAssetEventType, HakoAssetType};
use crate::data::hako_master_data::HakoMasterData;
use crate::hako::core::rpc;
use crate::hako::hako_asset_impl::HakoAssetControllerImpl;
use crate::hako::log::add as hako_log;
use crate::types::hako_types::{HakoAssetIdType, HakoPduChannelIdType, HakoSimulationStateType};

/// Simulation-event controller (mirrors `hako::HakoSimulationEventController`).
pub struct HakoSimulationEventController {
    /// Raw view into the process-lifetime master-data segment.
    master_data: *mut HakoMasterData,
    /// Owned asset controller, created once via `create_asset_controller()`.
    asset_controller: Option<Box<HakoAssetControllerImpl>>,
}

// SAFETY: the master-data segment lives for the process lifetime; the asset
// controller is only ever read (its notify path is called through master-data).
unsafe impl Send for HakoSimulationEventController {}
unsafe impl Sync for HakoSimulationEventController {}

impl HakoSimulationEventController {
    /// Construct the controller, attaching to the master-data segment and
    /// creating the asset controller on first use.
    pub fn new(master_data: *mut HakoMasterData) -> Self {
        Self {
            master_data,
            asset_controller: None,
        }
    }

    #[inline]
    #[allow(clippy::mut_from_ref)]
    fn master(&self) -> &mut HakoMasterData {
        // SAFETY: segment lives for process lifetime; the simevent controller
        // is the sole owner of this segment view.
        unsafe { &mut *self.master_data }
    }

    /// Access the asset controller, creating it on first use.
    fn asset_controller(&mut self) -> &mut HakoAssetControllerImpl {
        if self.asset_controller.is_none() {
            self.asset_controller = Some(Box::new(HakoAssetControllerImpl::new(self.master_data)));
        }
        // SAFETY: the `Option` field is guaranteed `Some` after the check above
        // and stays `Some` for the returned reference's lifetime.
        self.asset_controller
            .as_deref_mut()
            .expect("asset controller initialized")
    }

    fn trigger_event(
        &self,
        curr_state: HakoSimulationStateType,
        next_state: HakoSimulationStateType,
        event: HakoAssetEventType,
    ) -> bool {
        let ret = true;
        self.master().lock();
        {
            let state = self.master().ref_state_nolock();
            if *state == curr_state {
                *state = next_state;
                for i in 0..HAKO_DATA_MAX_ASSET_NUM {
                    let id = i as HakoAssetIdType;
                    if let Some(ev) = self.master().mut_get_asset_event_nolock(id) {
                        ev.event_feedback = false;
                    }
                }
            } else if next_state == HakoSimulationStateType::Error {
                *state = next_state;
            } else {
                return false;
            }
        }
        self.master().unlock();

        if ret {
            self.publish_event_nolock(event);
        }
        ret
    }

    fn publish_event_nolock(&self, event: HakoAssetEventType) {
        // FIX_PDU_CREATE_TIMING: the client polls `is_pdu_created()` when it
        // receives `Start`, so the master PDU (asset_num) must be created
        // *before* any event is published; otherwise an asset sees
        // "Start arrived before PDU creation". This must happen exactly once,
        // before the loop: `create()` re-allocates and zeroes the whole ID_1
        // region, so calling it per-asset would wipe PDU data that an asset
        // already wrote after receiving its `Start` earlier in this same loop.
        // Mirrors the C++ `publish_event_nolock()` guard.
        if event == HakoAssetEventType::Start {
            self.master().create_pdu_data();
        }
        for i in 0..HAKO_DATA_MAX_ASSET_NUM {
            let id = i as HakoAssetIdType;
            let entry = match self.master().get_asset(id) {
                Some(e) => e,
                None => continue,
            };
            if entry.asset_type == HakoAssetType::Unknown {
                continue;
            }
            if let Some(entry_ev) = self.master().mut_get_asset_event_nolock(id) {
                match event {
                    HakoAssetEventType::Reset => {
                        if entry_ev.event == HakoAssetEventType::Error {
                            entry_ev.event_feedback = true;
                        } else {
                            rpc::notify(self.master_data, id, event);
                        }
                    }
                    HakoAssetEventType::Start => {
                        rpc::notify(self.master_data, id, event);
                    }
                    HakoAssetEventType::Stop => {
                        rpc::notify(self.master_data, id, event);
                    }
                    HakoAssetEventType::Error => {
                        entry_ev.event = event;
                        entry_ev.event_feedback = true;
                    }
                    _ => {}
                }
            }
        }
    }
}

impl SimeventController for HakoSimulationEventController {
    fn state(&self) -> HakoSimulationStateType {
        *self.master().ref_state_nolock()
    }

    fn start(&mut self) -> bool {
        hako_log("INFO", file!(), line!(), "Simevent", "Event: Start");
        self.trigger_event(
            HakoSimulationStateType::Stopped,
            HakoSimulationStateType::Runnable,
            HakoAssetEventType::Start,
        )
    }

    fn stop(&mut self) -> bool {
        hako_log("INFO", file!(), line!(), "Simevent", "Event: Stop");
        self.trigger_event(
            HakoSimulationStateType::Running,
            HakoSimulationStateType::Stopping,
            HakoAssetEventType::Stop,
        )
    }

    fn reset(&mut self) -> bool {
        hako_log("INFO", file!(), line!(), "Simevent", "Event: Reset");
        let state = *self.master().ref_state_nolock();
        if state == HakoSimulationStateType::Stopped {
            self.trigger_event(
                HakoSimulationStateType::Stopped,
                HakoSimulationStateType::Resetting,
                HakoAssetEventType::Reset,
            )
        } else if state == HakoSimulationStateType::Error {
            self.trigger_event(
                HakoSimulationStateType::Error,
                HakoSimulationStateType::Stopped,
                HakoAssetEventType::Reset,
            )
        } else {
            false
        }
    }

    fn assets(&self, asset_list: &mut Vec<String>) {
        self.master().get_asset_names(asset_list);
    }

    fn get_pdu_channel(
        &self,
        asset_name: &str,
        channel_id: HakoPduChannelIdType,
    ) -> HakoPduChannelIdType {
        self.master()
            .get_pdu_data()
            .get_pdu_channel(asset_name, channel_id)
    }

    fn write_pdu(&self, channel_id: HakoPduChannelIdType, pdu_data: *const u8, len: usize) -> bool {
        // Mirror the C++ reference: the nolock accessors lazily attach the
        // payload region (load(false)) when pdu_ is still null.
        self.master().get_pdu_data_mut().ensure_loaded();
        self.master()
            .get_pdu_data()
            .write_pdu_nolock(channel_id, pdu_data, len)
    }

    fn read_pdu(&self, channel_id: HakoPduChannelIdType, pdu_data: *mut u8, len: usize) -> bool {
        self.master().get_pdu_data_mut().ensure_loaded();
        self.master()
            .get_pdu_data()
            .read_pdu_nolock(channel_id, pdu_data, len)
    }

    fn pdu_size(&self, channel_id: HakoPduChannelIdType) -> usize {
        self.master().get_pdu_data().pdu_size_nolock(channel_id)
    }

    fn print_master_data(&mut self) {
        self.master().print_master_data();
    }

    fn print_memory_log(&mut self) {
        self.master().print_log();
    }
}

impl HakoSimulationEventController {
    /// No-arg event-handling step used by the C++ `do_event_handling()` overload.
    pub fn do_event_handling_step(&mut self) {
        let _ = self.do_event_handling();
    }

    /// Per-step event handling (mirrors the C++ overload). Returns whether the
    /// simulation state changed this step.
    pub fn do_event_handling(&mut self) -> bool {
        // Only transitional states have work to do. The conductor calls this in a
        // tight loop; the master lock is a file lock, so taking it on every
        // iteration made hako-cmd wait seconds on Windows. Read the state without
        // the lock first; a stale read is caught on the next call, and a
        // transition re-reads it under the lock.
        let peek = *self.master().ref_state_nolock();
        if !sim_event_needs_handling(peek) {
            return false;
        }

        self.master().lock();
        let prev = *self.master().ref_state_nolock();
        let error_assets = self.do_event_handling_nolock();
        let next = *self.master().ref_state_nolock();
        self.master().unlock();

        if !error_assets.is_empty() {
            let _ = self.trigger_event(
                HakoSimulationStateType::Any,
                HakoSimulationStateType::Error,
                HakoAssetEventType::Error,
            );
        }

        for asset_id in error_assets {
            if let Some(entry) = self.master().get_asset(asset_id) {
                let asset_name = crate::hako::utils::hako_string::hako_fixed2string(&entry.name);
                hako_log(
                    "ERROR",
                    file!(),
                    line!(),
                    "Simevent",
                    &format!("asset[{asset_name}] timeout"),
                );
                self.asset_controller().asset_unregister(&asset_name);
            }
        }
        prev != next
    }

    fn do_event_handling_nolock(&self) -> Vec<HakoAssetIdType> {
        let state = *self.master().ref_state_nolock();
        let mut error_assets: Vec<HakoAssetIdType> = Vec::new();
        match state {
            HakoSimulationStateType::Runnable => {
                if self.master().is_all_feedback_nolock() {
                    // state advanced below
                } else {
                    self.do_event_handling_timeout_nolock(&mut error_assets);
                }
            }
            HakoSimulationStateType::Stopping | HakoSimulationStateType::Resetting => {
                if self.master().is_all_feedback_nolock() {
                    // handled by state re-read
                } else {
                    self.do_event_handling_timeout_nolock(&mut error_assets);
                }
            }
            HakoSimulationStateType::Running => {}
            _ => {}
        }

        // Advance state per the C++ semantics; the state is re-read after this
        // returns, so a simple in-place update works.
        match state {
            HakoSimulationStateType::Runnable if self.master().is_all_feedback_nolock() => {
                *self.master().ref_state_nolock() = HakoSimulationStateType::Running;
            }
            HakoSimulationStateType::Stopping | HakoSimulationStateType::Resetting
                if self.master().is_all_feedback_nolock() =>
            {
                *self.master().ref_state_nolock() = HakoSimulationStateType::Stopped;
            }
            _ => {}
        }
        error_assets
    }

    fn do_event_handling_timeout_nolock(&self, error_assets: &mut Vec<HakoAssetIdType>) {
        for idx in 0..HAKO_DATA_MAX_ASSET_NUM {
            let id = idx as HakoAssetIdType;
            // Guard on a *registered* asset only, mirroring the C++
            // `do_event_handling_timeout_nolock` `if (asset_ev != nullptr)`
            // check. Unregistered slots have `update_time == 0`, and since
            // `hako_clock_is_timeout` computes `(check_time + timeout) <=
            // wall_clock`, an unregistered slot would report as timed out
            // on the very first call. Without this guard the conductor
            // collects every empty slot as "error" and enters the Error
            // state immediately after start, before any asset ever
            // receives Start.
            if self.master().get_asset_event_nolock(id).is_some()
                && self.master().is_asset_timeout_nolock(id)
            {
                let state = *self.master().ref_state_nolock();
                hako_log(
                    "ERROR",
                    file!(),
                    line!(),
                    "Simevent",
                    &format!("ERROR: timeout asset_id={id} stated={state:?}"),
                );
                error_assets.push(id);
            }
        }
    }
}

/// Return `true` when event handling has work for the given state.
///
/// Ported from `hako_simevent_states.hpp` and shared with the conductor: the
/// transitional states (Runnable/Stopping/Resetting) need asset feedback and
/// timeout handling, every other state is a no-op.
fn sim_event_needs_handling(state: HakoSimulationStateType) -> bool {
    matches!(
        state,
        HakoSimulationStateType::Runnable
            | HakoSimulationStateType::Stopping
            | HakoSimulationStateType::Resetting
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::hako_types::HakoSimulationStateType as State;

    #[test]
    fn needs_handling_for_transitional_states() {
        assert!(sim_event_needs_handling(State::Runnable));
        assert!(sim_event_needs_handling(State::Stopping));
        assert!(sim_event_needs_handling(State::Resetting));
    }

    #[test]
    fn does_not_need_handling_for_terminal_states() {
        assert!(!sim_event_needs_handling(State::Stopped));
        assert!(!sim_event_needs_handling(State::Running));
        assert!(!sim_event_needs_handling(State::Error));
        assert!(!sim_event_needs_handling(State::Terminated));
        assert!(!sim_event_needs_handling(State::Any));
    }
}
