#ifndef _HAKO_SHARED_MEMORY_HPP_
#define _HAKO_SHARED_MEMORY_HPP_

/*
 * The shared-memory C++ face (on-disk meta header + magic / layout-version
 * constants, the HakoSharedMemory interface, the mmap backend and the
 * factory function) is now GENERATED from the Rust core by
 * hakoniwa-core-rs/build.rs: `hako_abi_shared_memory_cpp.hpp`
 * (generated ABI include root, propagated through the hakoniwa_core_rs
 * INTERFACE include path). This thin header only keeps the historical
 * include name working so existing consumers do not change.
 */
#include "hako_abi_shared_memory_cpp.hpp"

#endif /* _HAKO_SHARED_MEMORY_HPP_ */