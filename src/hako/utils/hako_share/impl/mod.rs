//! Implementation submodules of the shared-memory layer.
//!
//! Only modules that have been fully ported to real Rust are wired in here.
//! Stub files (still written in C++) are intentionally *not* declared as
//! modules so they are left untouched until they are ready to port.
//!
//! The directory name `impl` is a Rust keyword, so the module is declared with
//! the raw-identifier escape `r#impl` (mirrors the C++ `utils/hako_share/impl`).

pub mod hako_flock;
pub mod hako_flock_wait;
pub mod hako_master_lock_helpers;
pub mod hako_mmap;
pub mod hako_process_identity;
pub mod hako_sem_flock;
pub mod hako_shared_memory_mmap;
