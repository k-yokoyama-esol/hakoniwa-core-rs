//! Master controller interface.
//!
//! Rust port of the C++ `include/hako_master.hpp`
//! (`hako::IHakoMasterController`) — the abstract interface consumed by the
//! master process and the conductor. The trait keeps the exact C++ method set
//! so the public API surface stays ABI/behavior compatible; the concrete
//! implementation lives in `crate::hako`.

use crate::types::hako_types::HakoTimeType;

/// Master control surface (mirrors `hako::IHakoMasterController`).
///
/// Methods return `bool` where the C++ originals return a boolean success
/// flag, and `HakoTimeType` (microseconds) where the C++ originals return
/// `int64_t`.
pub trait MasterController {
    /// Run a single master execution step.
    fn execute(&mut self) -> bool;

    /// Set the simulation clock schedule.
    fn set_config_simtime(
        &mut self,
        max_delay_time_usec: HakoTimeType,
        delta_time_usec: HakoTimeType,
    );

    /// Get the maximum inter-step delay, in microseconds.
    fn get_max_deltay_time_usec(&self) -> HakoTimeType;

    /// Get the simulation clock delta, in microseconds.
    fn get_delta_time_usec(&self) -> HakoTimeType;
}
