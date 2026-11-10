//! Optional extension hooks.
//!
//! Rust port of the C++ `include/hako_extension.hpp`
//! (`hako::extension::IHakoAssetExtension`, `hako::extension::IHakoMasterExtension`).
//!
//! The C++ headers gate these on `HAKO_CORE_EXTENSION`. This port always
//! declares them so the extension point exists, but only exposes them behind
//! the crate feature `extension` so unused code does not generate warnings
//! in a default build.

/// Asset extension hook (mirrors `hako::extension::IHakoAssetExtension`).
#[cfg(feature = "extension")]
pub trait AssetExtension {
    /// Called before a PDU is written on the given real channel.
    fn on_pdu_data_before_write(&mut self, real_channel_id: i32) -> bool;
    /// Called after a PDU was written on the given real channel.
    fn on_pdu_data_write(&mut self, real_channel_id: i32) -> bool;
}

/// Master extension hook (mirrors `hako::extension::IHakoMasterExtension`).
#[cfg(feature = "extension")]
pub trait MasterExtension {
    /// Called when a PDU is created.
    fn on_pdu_data_create(&mut self) -> bool;
    /// Called when a PDU is loaded into shared memory.
    fn on_pdu_data_load(&mut self) -> bool;
    /// Called when a PDU is reset.
    fn on_pdu_data_reset(&mut self) -> bool;
    /// Called when a PDU is destroyed.
    fn on_pdu_data_destroy(&mut self) -> bool;
}
