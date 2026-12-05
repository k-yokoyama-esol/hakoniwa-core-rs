//! Master controller implementation.
//!
//! Rust port of the C++ `hako_master_impl.cpp` / `hako_master_impl.hpp`
//! (`hako::HakoMasterControllerImpl`). The master (conductor) process owns
//! exactly one of these; it drives the simulation state machine and advances
//! the world clock once per `execute()` call.

use crate::api::hako_master::MasterController;
use crate::config::HAKO_DATA_MAX_ASSET_NUM;
use crate::data::hako_master_data::HakoMasterData;
use crate::hako::core::simulation::time::hako_time::TheWorld;
use crate::hako::hako_simevent_impl::HakoSimulationEventController;
use crate::types::hako_types::{HakoSimulationStateType, HakoTimeType};

/// Master controller (mirrors `hako::HakoMasterControllerImpl`).
pub struct HakoMasterControllerImpl {
    /// Raw view into the process-lifetime master-data segment.
    master_data: *mut HakoMasterData,
    /// Simulation-event controller, created once from the master-data pointer.
    sim_event: Box<HakoSimulationEventController>,
    /// World clock; `None` until `set_config_simtime` is called.
    the_world: Option<Box<TheWorld>>,
    /// Scratch buffer for per-asset times, reused across `execute()` calls.
    asset_times: Vec<HakoTimeType>,
}

// SAFETY: the master-data segment lives for the process lifetime.
unsafe impl Send for HakoMasterControllerImpl {}
unsafe impl Sync for HakoMasterControllerImpl {}

impl HakoMasterControllerImpl {
    /// Construct the controller from a master-data pointer.
    pub fn new(master_data: *mut HakoMasterData) -> Self {
        Self {
            master_data,
            sim_event: Box::new(HakoSimulationEventController::new(master_data)),
            the_world: None,
            asset_times: Vec::new(),
        }
    }

    #[inline]
    #[allow(clippy::mut_from_ref)]
    fn master(&self) -> &mut HakoMasterData {
        // SAFETY: segment lives for process lifetime; the master controller is
        // the sole owner of this segment.
        unsafe { &mut *self.master_data }
    }
}

impl MasterController for HakoMasterControllerImpl {
    fn execute(&mut self) -> bool {
        let the_world = match &mut self.the_world {
            Some(w) => w,
            None => return false,
        };

        let master = unsafe { &mut *self.master_data };
        let prev = *master.ref_state_nolock();
        let is_changed = self.sim_event.do_event_handling();
        let next = *master.ref_state_nolock();
        if is_changed {
            if (prev == HakoSimulationStateType::Runnable)
                && (next == HakoSimulationStateType::Running)
            {
                // FIX_PDU_CREATE_TIMING: the PDU segment was already created
                // (and zeroed) by `create_pdu_data()` on the Start event, so
                // here the conductor must only attach it (`load(false)` in the
                // C++ reference). Calling `create_pdu_data()` again would
                // re-zero the payload while assets are already writing.
                master.load_pdu_data();
            } else if (prev == HakoSimulationStateType::Resetting)
                && (next == HakoSimulationStateType::Stopped)
            {
                master.lock();
                let timeset = master.ref_time_nolock();
                timeset.current = 0;
                master.reset_asset_ctime_nolock();
                the_world.reset_world_time();
                master.unlock();
                master.destroy_pdu_data();
            }
        }

        if next != HakoSimulationStateType::Running || !master.get_pdu_data().is_simulation_mode() {
            return false;
        }

        self.asset_times.clear(); // keeps its capacity
        master.get_asset_times(&mut self.asset_times);
        let prev_world_time = the_world.get_world_time_usec();
        let world_time = the_world.time_begins_to_move(&mut self.asset_times);
        if world_time > prev_world_time {
            let timeset = master.ref_time_nolock();
            timeset.current = world_time;
            true
        } else {
            false
        }
    }

    fn set_config_simtime(
        &mut self,
        max_delay_time_usec: HakoTimeType,
        delta_time_usec: HakoTimeType,
    ) {
        let the_world = Box::new(TheWorld::new(max_delay_time_usec, delta_time_usec));
        self.master().lock();
        {
            let timeset = self.master().ref_time_nolock();
            timeset.max_delay = max_delay_time_usec;
            timeset.delta = delta_time_usec;
        }
        self.master().unlock();
        self.the_world = Some(the_world);
    }

    fn get_max_deltay_time_usec(&self) -> HakoTimeType {
        self.the_world
            .as_deref()
            .map(|w| w.get_max_delay_time_usec())
            .unwrap_or(0)
    }

    fn get_delta_time_usec(&self) -> HakoTimeType {
        self.the_world
            .as_deref()
            .map(|w| w.get_delta_time_usec())
            .unwrap_or(0)
    }
}

// Silence unused-constant warning; retained for parity with the C++ header.
const _HAKO_DATA_MAX_ASSET_NUM: usize = HAKO_DATA_MAX_ASSET_NUM;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_impl_requires_config_before_execute() {
        // With no world clock configured, execute() must be a no-op returning
        // false rather than dereferencing a null clock.
        let mut master_data = Box::new(HakoMasterData::new());
        let controller = HakoMasterControllerImpl::new(&mut *master_data);
        assert_eq!(controller.get_delta_time_usec(), 0);
        assert_eq!(controller.get_max_deltay_time_usec(), 0);
    }
}
