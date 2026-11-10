//! Public API layer.
//!
//! Rust port of the C++ `include/` public API headers. These modules define
//! the controller interface traits that master, asset, and simulation-event
//! controllers implement, plus the optional extension hooks.
//!
//! Traits intentionally mirror the C++ `IHako*Controller` virtual interfaces
//! so the Rust controller implementations keep the same public contract.

pub mod hako_asset;
pub mod hako_extension;
pub mod hako_master;
pub mod hako_simevent;

// Re-export the controller traits at the module root for convenience.
pub use hako_asset::{AssetCallbacks, AssetController};
pub use hako_master::MasterController;
pub use hako_simevent::SimeventController;
