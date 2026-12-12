#ifndef _HAKO_FLOCK_HPP_
#define _HAKO_FLOCK_HPP_

/*
 * hako_flock.hpp — core-cpp-compatible C file-lock face over the Rust core.
 *
 * **Provided by hakoniwa-core-rs** (copied by build.rs into the generated
 * ABI include root). The lock itself lives in libhakoniwa_core.so (the
 * flat C ABI in hako_core.h, also wrapped by the RAII hako::utils::HakoFlock
 * in hako_abi_flock.hpp); this header only mirrors the historical
 * HakoFlockObjectType C API so existing consumers (hako_pro_data.cpp,
 * tests) compile unchanged.
 *
 * The byte-level read/write helpers of the C++ reference (write / read /
 * write_bytes / read_bytes / size) have no Rust-side counterpart and no
 * consumer outside hakoniwa-core-cpp itself; they are intentionally absent.
 */
#include "types/hako_types.hpp"
#include "config/hako_config.hpp"
#include "hako_abi_flock.hpp"
#include <cstddef>
#include <cstdint>
#include <string>

typedef struct {
    int lock_count;
    bool created;
    void *obj; /* hako_flock_handle* of the Rust core. */
} HakoFlockObjectType;

static inline HakoFlockObjectType* hako_flock_create(
    std::string &filepath,
    uint64_t create_size = static_cast<uint64_t>(sizeof(int)) * HAKO_CONFIG_MAX_SEM)
{
    hako_flock_handle* raw = ::hako_flock_create(filepath.c_str(), static_cast<uintptr_t>(create_size));
    if (raw == nullptr) {
        return nullptr;
    }
    HakoFlockObjectType* handle = new HakoFlockObjectType();
    handle->lock_count = 0;
    handle->created = true;
    handle->obj = raw;
    return handle;
}

static inline HakoFlockObjectType* hako_flock_open(std::string &filepath)
{
    hako_flock_handle* raw = ::hako_flock_open(filepath.c_str());
    if (raw == nullptr) {
        return nullptr;
    }
    HakoFlockObjectType* handle = new HakoFlockObjectType();
    handle->lock_count = 0;
    handle->created = false;
    handle->obj = raw;
    return handle;
}

/* Blocking acquire unless a HakoFlockWaitScope bounds the wait; mirrors the
 * hako::utils::HakoFlock::acquire() error contract. */
static inline void hako_flock_acquire(HakoFlockObjectType *handle)
{
    hako::utils::check_flock_outcome(::hako_flock_acquire(handle->obj));
    handle->lock_count++;
}

/* Historical contract: 0 acquired, non-zero not acquired. */
static inline int hako_flock_try_acquire(HakoFlockObjectType *handle)
{
    const int32_t outcome = ::hako_flock_acquire(handle->obj);
    if (outcome == HAKO_FLOCK_ACQUIRED) {
        handle->lock_count++;
        return 0;
    }
    return 1;
}

static inline void hako_flock_release(HakoFlockObjectType *handle)
{
    ::hako_flock_release(handle->obj);
    if (handle->lock_count > 0) {
        handle->lock_count--;
    }
}

static inline void hako_flock_close(HakoFlockObjectType *handle)
{
    hako_flock_release(handle);
    delete handle;
}

static inline void hako_flock_destroy(HakoFlockObjectType *handle)
{
    if (handle == nullptr) {
        return;
    }
    ::hako_flock_destroy(handle->obj);
    delete handle;
}

#endif /* _HAKO_FLOCK_HPP_ */
