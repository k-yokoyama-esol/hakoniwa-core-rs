//! Public API layer.
//!
//! Rust port of the C++ `include/` public API headers. These modules define
//! the controller interface traits that master, asset, and simulation-event
//! controllers implement, plus the optional extension hooks.
//!
//! Traits intentionally mirror the C++ `IHako*Controller` virtual interfaces
//! so the Rust controller implementations keep the same public contract.

pub mod hako_asset;
/// cxx bridge between the C++ shakoc/conductor/command layers and the Rust
/// core controllers. The build script compiles the generated C++ header and
/// re-exports the include path through `HAKO_CXXBRIDGE_INCLUDE_DIR`.
pub mod hako_bridge;
/// Flat `extern "C"` surface (master data / shm regions / PDU load trigger)
/// consumed by the C++ pro layer without the cxx bridge.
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
