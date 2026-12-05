//! Hakoniwa Core Library - Rust port
//!
//! This crate provides the core functionality for hakoniwa simulation hub.
//! It manages shared memory for master/asset communication and PDU data exchange.

// The cxx bridge in `api/hako_bridge.rs` exposes the FFI surface: Rust
// `unsafe fn` bodies that receive raw pointers from C++ and dereference them
// inside `unsafe` blocks. No `extern "C"` entry takes an unguarded raw pointer,
// so the `not_unsafe_ptr_arg_deref` lint is not needed for this crate.
// (The earlier hand-written `hako_extern_c.rs` `extern "C"` layer has been
// removed in favour of the cxx bridge.)

pub mod api;
pub mod config;
pub mod data;
pub mod hako;
pub mod share;
pub mod types;

#[cfg(test)]
pub mod test_support;

#[cfg(test)]
mod lib_test;

// Re-export public API
// pub use hako::hako_impl::{init, destroy, create_master, create_asset_controller, get_simevent_controller};
