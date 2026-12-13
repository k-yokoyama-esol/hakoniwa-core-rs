//! Public API layer.
//!
//! Rust port of the C++ `include/` public API headers. These modules define
//! the controller interface traits that master, asset, and simulation-event
//! controllers implement, plus the optional extension hooks.
//!
//! Traits intentionally mirror the C++ `IHako*Controller` virtual interfaces
//! so the Rust controller implementations keep the same public contract.

pub mod hako_asset;
/// Flat `extern "C"` controller surface (master / simevent / asset) consumed
/// by the C++ pro layer through cbindgen-generated header-only adapters.
pub mod hako_controller_ffi;
/// Flat `extern "C"` surface (master data / shm regions / PDU load trigger)
/// consumed by the C++ pro layer through cbindgen-generated declarations.
pub mod hako_core_ffi;
/// Thread-local last-error bridge (code + message) shared by every language
/// binding: outcome codes cross the boundary, details are fetched here.
pub mod hako_error_ffi;
pub mod hako_extension;
pub mod hako_master;
pub mod hako_simevent;

// Re-export the controller traits at the module root for convenience.
pub use hako_asset::{AssetCallbacks, AssetController};
pub use hako_master::MasterController;
pub use hako_simevent::SimeventController;
