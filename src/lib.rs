//! Hakoniwa Core Library - Rust port
//!
//! This crate provides the core functionality for hakoniwa simulation hub.
//! It manages shared memory for master/asset communication and PDU data exchange.

pub mod api;
pub mod types;
pub mod config;
pub mod data;
pub mod hako;
pub mod share;

#[cfg(test)]
mod lib_test;

// Re-export public API
// pub use hako::hako_impl::{init, destroy, create_master, create_asset_controller, get_simevent_controller};
