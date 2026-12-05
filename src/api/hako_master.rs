//! Master controller interface.
//!
//! Rust port of the C++ `include/hako_master.hpp`
//! (`hako::IHakoMasterController`).
//!
//! The C++ declaration is an abstract base class (interface) consumed by the
//! master process and the conductor. This port mirrors the exact method set
//! as a Rust `trait` so the public API surface stays ABI/behavior compatible
//! with the original. The concrete master implementation lives in
//! `crate::hako` and can implement this trait.

use crate::types::hako_types::HakoTimeType;

/// Master control surface (mirrors `hako::IHakoMasterController`).
///
/// Methods return `bool` where the C++ originals return a boolean success
/// flag, and `HakoTimeType` (microseconds) where the C++ originals return
/// `int64_t`.
pub trait MasterController {
    /// Run a single master execution step. Mirrors `IHakoMasterController::execute`.
    fn execute(&mut self) -> bool;

    /// Set the simulation clock schedule. Mirrors
    /// `IHakoMasterController::set_config_simtime`.
    fn set_config_simtime(
        &mut self,
        max_delay_time_usec: HakoTimeType,
        delta_time_usec: HakoTimeType,
    );

    /// Get the maximum inter-step delay, in microseconds. Mirrors
    /// `IHakoMasterController::get_max_deltay_time_usec`.
    fn get_max_deltay_time_usec(&self) -> HakoTimeType;

    /// Get the simulation clock delta, in microseconds. Mirrors
    /// `IHakoMasterController::get_delta_time_usec`.
    fn get_delta_time_usec(&self) -> HakoTimeType;
}
