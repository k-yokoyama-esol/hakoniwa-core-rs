#ifndef _HAKO_BASE_DATA_HPP_
#define _HAKO_BASE_DATA_HPP_

#include "types/hako_types.hpp"
#include <atomic>
#include <cstdint>
#include <thread>
#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <immintrin.h>
#endif

/*
 * Lock-free helpers over the plain-C shared-memory fields.
 *
 * These stay hand-written: they are C++ implementation (std::atomic_ref /
 * __atomic builtins, spin backoff), not part of the Rust-owned data layout.
 */
static inline void hako_cpu_relax_backoff(int& spins) {
#if defined(_MSC_VER)
  _mm_pause();
  if (++spins >= 64) { spins = 0; SwitchToThread(); }
#elif defined(__x86_64__) || defined(__i386__)
  __builtin_ia32_pause();
  if (++spins >= 64) { spins = 0; std::this_thread::yield(); }
#else
  if (++spins >= 64) { spins = 0; std::this_thread::yield(); }
#endif
}

static inline bool hako_atomic_load_bool(const bool* p) {
#if defined(_MSC_VER)
  std::atomic_ref<const bool> a(*p);
  return a.load(std::memory_order_acquire);
#elif defined(__cpp_lib_atomic_ref)
  std::atomic_ref<const bool> a(*p);
  return a.load(std::memory_order_acquire);
#else
  return __atomic_load_n(p, __ATOMIC_ACQUIRE);
#endif
}

static inline void hako_atomic_store_bool(bool* p, bool v) {
#if defined(_MSC_VER)
  std::atomic_ref<bool> a(*p);
  a.store(v, std::memory_order_release);
#elif defined(__cpp_lib_atomic_ref)
  std::atomic_ref<bool> a(*p);
  a.store(v, std::memory_order_release);
#else
  __atomic_store_n(p, v, __ATOMIC_RELEASE);
#endif
}

static inline bool hako_atomic_exchange_bool(bool* p, bool v) {
#if defined(_MSC_VER)
  std::atomic_ref<bool> a(*p);
  return a.exchange(v, std::memory_order_acq_rel);
#elif defined(__cpp_lib_atomic_ref)
  std::atomic_ref<bool> a(*p);
  return a.exchange(v, std::memory_order_acq_rel);
#else
  return __atomic_exchange_n(p, v, __ATOMIC_ACQ_REL);
#endif
}

static inline uint32_t hako_atomic_load_u32(const uint32_t* p) {
#if defined(_MSC_VER)
  std::atomic_ref<const uint32_t> a(*p);
  return a.load(std::memory_order_acquire);
#elif defined(__cpp_lib_atomic_ref)
  std::atomic_ref<const uint32_t> a(*p);
  return a.load(std::memory_order_acquire);
#else
  return __atomic_load_n(p, __ATOMIC_ACQUIRE);
#endif
}

static inline void hako_atomic_store_u32(uint32_t* p, uint32_t v) {
#if defined(_MSC_VER)
  std::atomic_ref<uint32_t> a(*p);
  a.store(v, std::memory_order_release);
#elif defined(__cpp_lib_atomic_ref)
  std::atomic_ref<uint32_t> a(*p);
  a.store(v, std::memory_order_release);
#else
  __atomic_store_n(p, v, __ATOMIC_RELEASE);
#endif
}

static inline uint32_t hako_atomic_fetch_add_u32(uint32_t* p, uint32_t inc = 1) {
#if defined(_MSC_VER)
  std::atomic_ref<uint32_t> a(*p);
  return a.fetch_add(inc, std::memory_order_release);
#elif defined(__cpp_lib_atomic_ref)
  std::atomic_ref<uint32_t> a(*p);
  return a.fetch_add(inc, std::memory_order_release);
#else
  return __atomic_fetch_add(p, inc, __ATOMIC_RELEASE);
#endif
}

static inline bool hako_spin_lock_bool(bool* p) {
  int spins = 0;
  while (hako_atomic_exchange_bool(p, true)) {
    hako_cpu_relax_backoff(spins);
  }
  return true;
}

static inline void hako_spin_unlock_bool(bool* p) {
  hako_atomic_store_bool(p, false);
}

/*
 * Debug assertion used by the pro-layer data helpers (the Rust core has its
 * own `hako_assert!` macro; this one guards the C++ side only). Kept here
 * because every shared-memory record consumer already includes this header
 * (the former utils/hako_assert.hpp was folded into this file).
 */
#include <cassert>
#include <cstdio>
#if !defined(NDEBUG)
#define HAKO_ASSERT(expr) \
do { \
    if (!(expr)) { \
        printf("ASSERTION FAILED:%s:%s:%d:%s", __FILE__, __FUNCTION__, __LINE__, #expr); \
        assert(!(expr)); \
    } \
} while (0)
#else
#define HAKO_ASSERT(ignore) ((void)0)
#endif

/*
 * Base shared-memory records (`hako::data`).
 *
 * GENERATED from the Rust core during `cargo build` — see
 * hakoniwa-core-rs/build.rs and the generated ABI include root (reached
 * through the hakoniwa_core_rs PUBLIC include path). The Rust `repr(C)` definitions
 * own the layout (pinned by hakoniwa-core-rs/tests/abi_layout.rs), so the
 * C++ side must not mirror them:
 *
 *   hako_abi_base_data.hpp   (src/data/hako_base_data.rs)
 *       HakoTimeSetType, HakoAssetType (HakoAssetType_Unknown.._Count),
 *       HakoAssetEntryType (C++ field `type`; the Rust source field is
 *       `asset_type` because `type` is a Rust keyword — build.rs renames
 *       the emitted C++ field back to core-cpp's `type`), HakoAssetEventType
 *       (HakoAssetEventType_None.._Count), HakoAssetEntryEventType
 *       (uint32_t `pid`), HakoPduChannelType {offset,size},
 *       HakoPduChannelMapType, HakoTimeModeType (_Master/_Asset/_Num)
 *   hako_abi_master_data.hpp (src/data/hako_master_data.rs)
 *       HakoPduMetaDataType, HakoLogDataType
 *
 * The removed hand-written `HakoPduChannelDataType` had no consumer.
 */
#include "hako_abi_base_data.hpp"
#include "hako_abi_master_data.hpp"

#endif /* _HAKO_BASE_DATA_HPP_ */
