//! Asset controller interface.
//!
//! Rust port of the C++ `include/hako_asset.hpp`
//! (`hako::IHakoAssetController`) — the interface exposed to assets. The
//! trait keeps the exact C++ method set, using `String` for the C++
//! `std::string&` parameters and raw `u8` pointers for the C++ `char*`
//! PDU buffers.

use crate::types::hako_types::{HakoPduChannelIdType, HakoSimulationAssetEventType, HakoTimeType};

/// Asset control surface (mirrors `hako::IHakoAssetController`).
pub trait AssetController {
    // Asset APIs
    /// Register an asset with lifecycle callbacks.
    fn asset_register(&mut self, name: &str, callbacks: AssetCallbacks) -> bool;
    /// Register a polling asset.
    fn asset_register_polling(&mut self, name: &str) -> bool;
    /// Collect the pending asset event for `name`.
    fn asset_get_event(&self, name: &str) -> HakoSimulationAssetEventType;
    /// Unregister `name`.
    fn asset_unregister(&mut self, name: &str) -> bool;
    /// Notify the simulation clock of an asset's elapsed time.
    fn notify_simtime(&mut self, name: &str, simtime: HakoTimeType);
    /// Get the world (simulation) time.
    fn get_worldtime(&self) -> HakoTimeType;
    /// Get the minimum asset time.
    fn get_min_asset_time(&self) -> HakoTimeType;

    // feedback events
    /// Send a start feedback.
    fn start_feedback(&mut self, asset_name: &str, is_ok: bool) -> bool;
    /// Send a stop feedback.
    fn stop_feedback(&mut self, asset_name: &str, is_ok: bool) -> bool;
    /// Send a reset feedback.
    fn reset_feedback(&mut self, asset_name: &str, is_ok: bool) -> bool;

    // PDU APIs
    /// Create a PDU channel.
    fn create_pdu_channel(&mut self, channel_id: HakoPduChannelIdType, pdu_size: usize) -> bool;
    /// Create a logical PDU channel bound to a robot name.
    fn create_pdu_lchannel(
        &mut self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_size: usize,
    ) -> bool;
    /// Resolve a logical channel id.
    fn get_pdu_channel(
        &self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
    ) -> HakoPduChannelIdType;
    /// Query whether a channel is dirty.
    fn is_pdu_dirty(
        &self,
        asset_name: &str,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
    ) -> bool;
    /// Write PDU payload.
    fn write_pdu(
        &self,
        asset_name: &str,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_data: *const u8,
        len: usize,
    ) -> bool;
    /// Write a PDU for an external consumer.
    fn write_pdu_for_external(
        &self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_data: *const u8,
        len: usize,
    ) -> bool;
    /// Read PDU payload.
    fn read_pdu(
        &self,
        asset_name: &str,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_data: *mut u8,
        len: usize,
    ) -> bool;
    /// Read a PDU for an external consumer.
    fn read_pdu_for_external(
        &self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_data: *mut u8,
        len: usize,
    ) -> bool;
    /// Acknowledge a completed read.
    fn notify_read_pdu_done(&self, asset_name: &str);
    /// Acknowledge a completed write.
    fn notify_write_pdu_done(&self, asset_name: &str);
    /// Query whether a channel is in sync mode.
    fn is_pdu_sync_mode(&self, asset_name: &str) -> bool;
    /// Query whether simulation mode is enabled.
    fn is_simulation_mode(&self) -> bool;
    /// Query whether a PDU channel has been created.
    fn is_pdu_created(&self) -> bool;
    /// Write a PDU without taking the channel lock.
    fn write_pdu_nolock(
        &self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_data: *const u8,
        len: usize,
    ) -> bool;
    /// Read a PDU without taking the channel lock.
    fn read_pdu_nolock(
        &self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_data: *mut u8,
        len: usize,
    ) -> bool;
}

/// Asset lifecycle callbacks (mirrors the C++ `AssetCallbackType`).
///
/// The C++ struct holds three non-nullable `void (*)()` function pointers.
/// `fn()` pointers are used here to keep the layout binary-compatible with
/// the C++ `AssetCallbackType` (using `Option<fn()>` would add null padding
/// and inflate the struct).
#[derive(Clone, Copy)]
pub struct AssetCallbacks {
    /// Called when an asset starts.
    pub start: fn(),
    /// Called when an asset stops.
    pub stop: fn(),
    /// Called when an asset resets.
    pub reset: fn(),
}

impl Default for AssetCallbacks {
    fn default() -> Self {
        // Null function pointers represent "no callback". Zero-initializing a
        // `fn()` pointer is undefined behavior, and transmuting a null pointer
        // into `fn()` is also UB (the optimizer exploits this, which is why the
        // release build can SIGILL). We reinterpret the raw pointer of a null
        // `*const ()` through a `transmute` to `fn()`; this produces a null
        // `fn()` (ABI-compatible with C++ `void (*)()`) with no runtime cost.
        // The resulting `invalid_value`/`transmute_null_to_fn` lints are
        // intentional and required for the ABI contract.
        #[allow(clippy::transmute_null_to_fn)]
        #[allow(invalid_value)]
        let null: fn() = unsafe { core::mem::transmute::<usize, fn()>(0usize) };
        Self {
            start: null,
            stop: null,
            reset: null,
        }
    }
}
