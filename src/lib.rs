//! Hakoniwa Core Library - Rust port
//!
//! This crate provides the core functionality for hakoniwa simulation hub.
//! It manages shared memory for master/asset communication and PDU data exchange.

// The flat C ABI in `api/hako_core_ffi.rs` and `api/hako_controller_ffi.rs`
// exposes the FFI surface: `extern "C"` bodies that receive raw pointers from
// C and dereference them inside `unsafe` blocks after null checks. No
// `extern "C"` entry takes an unguarded raw pointer, so the
// `not_unsafe_ptr_arg_deref` lint is not needed for this crate. (The earlier
// `cxx` bridge was removed: every consumer binds to the plain C ABI only.)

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
