//! Simulation event controller interface.
//!
//! Rust port of the C++ `include/hako_simevent.hpp`
//! (`hako::IHakoSimulationEventController`): the interface the conductor uses
//! to drive the simulation and to inspect/write PDU channels. The trait keeps
//! the exact C++ method set, using `Vec<String>` for the C++
//! `std::vector<std::shared_ptr<std::string>>` parameter.

use crate::types::hako_types::{HakoPduChannelIdType, HakoSimulationStateType};

/// Simulation-event control surface (mirrors `hako::IHakoSimulationEventController`).
pub trait SimeventController {
    /// Current simulation state.
    fn state(&self) -> HakoSimulationStateType;

    // simulation execution events
    /// Start the simulation.
    fn start(&mut self) -> bool;
    /// Stop the simulation.
    fn stop(&mut self) -> bool;
    /// Reset the simulation.
    fn reset(&mut self) -> bool;
    /// List the current assets.
    fn assets(&self, asset_list: &mut Vec<String>);

    // PDU inspectors
    /// Resolve a logical channel id.
    fn get_pdu_channel(
        &self,
        asset_name: &str,
        channel_id: HakoPduChannelIdType,
    ) -> HakoPduChannelIdType;
    /// Write a PDU payload.
    fn write_pdu(&self, channel_id: HakoPduChannelIdType, pdu_data: *const u8, len: usize) -> bool;
    /// Read a PDU payload.
    fn read_pdu(&self, channel_id: HakoPduChannelIdType, pdu_data: *mut u8, len: usize) -> bool;
    /// Query the size of a PDU channel.
    fn pdu_size(&self, channel_id: HakoPduChannelIdType) -> usize;

    // debug APIs
    /// Print the current master data.
    fn print_master_data(&mut self);
    /// Print the shared memory log.
    fn print_memory_log(&mut self);
}
