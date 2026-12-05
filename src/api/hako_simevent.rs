//! Simulation event controller interface.
//!
//! Rust port of the C++ `include/hako_simevent.hpp`
//! (`hako::IHakoSimulationEventController`).
//!
//! This is the interface the conductor uses to drive the simulation and to
// inspect/write PDU channels. It mirrors the exact method set as a Rust trait,
// using `Vec<String>` for the C++ `std::vector<std::shared_ptr<std::string>>`
// parameter.

use crate::types::hako_types::{HakoPduChannelIdType, HakoSimulationStateType};

/// Simulation-event control surface (mirrors `hako::IHakoSimulationEventController`).
pub trait SimeventController {
    /// Current simulation state. Mirrors `IHakoSimulationEventController::state`.
    fn state(&self) -> HakoSimulationStateType;

    /*
     * simulation execution event
     */
    /// Start the simulation. Mirrors `IHakoSimulationEventController::start`.
    fn start(&mut self) -> bool;
    /// Stop the simulation. Mirrors `IHakoSimulationEventController::stop`.
    fn stop(&mut self) -> bool;
    /// Reset the simulation. Mirrors `IHakoSimulationEventController::reset`.
    fn reset(&mut self) -> bool;
    /// List the current assets. Mirrors `IHakoSimulationEventController::assets`.
    fn assets(&self, asset_list: &mut Vec<String>);
    /*
     * PDU inspectors
     */
    /// Resolve a logical channel id. Mirrors `IHakoSimulationEventController::get_pdu_channel`.
    fn get_pdu_channel(
        &self,
        asset_name: &str,
        channel_id: HakoPduChannelIdType,
    ) -> HakoPduChannelIdType;
    /// Write a PDU payload. Mirrors `IHakoSimulationEventController::write_pdu`.
    fn write_pdu(&self, channel_id: HakoPduChannelIdType, pdu_data: *const u8, len: usize) -> bool;
    /// Read a PDU payload. Mirrors `IHakoSimulationEventController::read_pdu`.
    fn read_pdu(&self, channel_id: HakoPduChannelIdType, pdu_data: *mut u8, len: usize) -> bool;
    /// Query the size of a PDU channel. Mirrors `IHakoSimulationEventController::pdu_size`.
    fn pdu_size(&self, channel_id: HakoPduChannelIdType) -> usize;

    /*
     * debug apis
     */
    /// Print the current master data. Mirrors `IHakoSimulationEventController::print_master_data`.
    fn print_master_data(&mut self);
    /// Print the shared memory log. Mirrors `IHakoSimulationEventController::print_memory_log`.
    fn print_memory_log(&mut self);
}
