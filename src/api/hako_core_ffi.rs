//! Flat `extern "C"` surface for the C++ pro layer (hakoniwa-core-pro).
//!
//! The pro layer (`hako` / `shakoc` / `conductor` / `hako-cmd`) keeps its
//! business logic in C++ and reads the core services (master data, shared
//! memory regions, PDU hooks, logging) through this boundary instead of
//! compiling the legacy C++ shared-memory layer. This mirrors the trampoline
//! registration style already proven in [`crate::data::hako_pdu_hooks`]:
//! plain C types, no C++ ABI, no panics across the boundary.
//!
//! # Master-data singleton
//!
//! [`hako_rust_master_init`] / [`hako_rust_master_load`] install a
//! process-lifetime [`HakoMasterData`] wrapper (the FFI analogue of the C++
//! `static std::shared_ptr<HakoMasterData> master_data_ptr` in
//! `hako_pro.cpp`). It is a *separate mapping* from the cxx-bridge
//! controllers' singleton (`hako::hako_impl::MASTER_DATA`), exactly as the C++
//! pro layer's instance is separate from the Rust controllers' instance in
//! the current hybrid runtime.
//!
//! All entry points take the slot mutex for the duration of the call, so a
//! blocking `lock()` (flock master lock) serialises other FFI calls on the
//! same process. The C++ pro layer never calls `lock()`/`unlock()` through
//! this surface (it only reads `is_locked()` from the same thread), so this
//! matches the C++ semantics where it matters.
//!
//! # Region API
//!
//! [`hako_rust_shm_create_memory`] / [`hako_rust_shm_load_memory`] /
//! [`hako_rust_shm_destroy_memory`] manage named segments (the pro table
//! region `HAKO_SHARED_MEMORY_ID_1` and friends) through the same mmap
//! backend the controllers use, keyed by id in a process-global map. The
//! payload pointer returned by `load` stays valid until the matching
//! `destroy` (or a `create` replacing the entry) — the same lifetime contract
//! the C++ `HakoSharedMemoryMmap` object gives its holder.
//!
//! # shm_type
//!
//! The Rust backend implements the file-backed mmap segment only; the
//! `shm_type` argument is accepted for C++ call-site parity and recorded on
//! the master data, but System V shm is not available (AGENTS.md §1).

use std::collections::HashMap;
use std::ffi::{c_char, CStr, CString};
use std::sync::Mutex;

use crate::data::hako_base_data::HakoTimeSetType;
use crate::data::hako_master_data::HakoMasterData;
use crate::share::hako_shared_memory::HakoSharedMemory;
use crate::types::hako_types::HakoTimeType;

/// Process-lifetime master-data slot (FFI analogue of C++ `master_data_ptr`).
///
/// The `Box` is leaked on init/load so the raw pointer stays valid for the
/// process lifetime, matching the C++ leaked `shared_ptr` and the
/// `OnceLock<Box<HakoMasterData>>` precedent in `hako::hako_impl`.
struct MasterSlot {
    data: *mut HakoMasterData,
    /// `CString` copy of `get_shm_type()`, leaked so the returned
    /// `*const c_char` stays valid after the call returns.
    shm_type: *const c_char,
}

// SAFETY: the slot is only mutated behind `MASTER`'s mutex, and the leaked
// `HakoMasterData` is `unsafe impl Send + Sync` (segment mutation is
// serialised by the master lock, same contract as the C++ shared_ptr).
unsafe impl Send for MasterSlot {}

static MASTER: Mutex<Option<MasterSlot>> = Mutex::new(None);

/// Process-global region map, keyed by shared-memory id.
///
/// Each entry owns the `HakoSharedMemory` (and therefore the `MmapMut`), so
/// payload pointers handed out by `load` stay valid while the entry lives.
/// `OnceLock` because `HashMap::new` is not const-evaluable for a `static`.
static REGIONS: std::sync::OnceLock<Mutex<HashMap<i32, HakoSharedMemory>>> =
    std::sync::OnceLock::new();

fn regions() -> &'static Mutex<HashMap<i32, HakoSharedMemory>> {
    REGIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_slot<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A panic while the mutex is held means the core is already in an
    // undefined state; recovering the guard matches the C++ behaviour of
    // not poisoning at all, and keeps the FFI boundary panic-free.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Decode a C string, treating NULL and invalid UTF-8 as `default`.
///
/// # Safety
/// `ptr` must be NULL or a valid NUL-terminated C string.
unsafe fn cstr_or(ptr: *const c_char, default: &str) -> &str {
    if ptr.is_null() {
        return default;
    }
    // SAFETY: the caller guarantees `ptr` is a valid C string.
    match unsafe { CStr::from_ptr(ptr) }.to_str() {
        Ok(s) => s,
        Err(_) => default,
    }
}

/// Leak a fresh `CString` for the shm-type accessor. The previous value is
/// intentionally leaked (not freed) so pointers already handed out stay
/// valid; this happens at most once per init/load, i.e. a bounded number of
/// times per process.
fn leak_cstring(value: &str) -> *const c_char {
    CString::new(value)
        .unwrap_or_else(|_| CString::new("mmap").expect("static string has no NUL"))
        .into_raw() as *const c_char
}

/// Create (and zero) the master-data segment. Mirrors C++
/// `master_data_ptr->init(shm_type)` in `hako::init()`.
///
/// Returns `false` when the segment cannot be created or the slot is already
/// initialised (the C++ guard `master_data_ptr == nullptr`).
///
/// # Safety
/// `shm_type` must be NULL or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_rust_master_init(shm_type: *const c_char) -> bool {
    // SAFETY: FFI contract — `shm_type` is NULL or a valid C string.
    let shm_type = unsafe { cstr_or(shm_type, "mmap") };
    let mut slot = lock_slot(&MASTER);
    if slot.is_some() {
        return true;
    }
    let mut data = Box::new(HakoMasterData::new());
    if data.init(shm_type).is_err() {
        return false;
    }
    let shm_type_ptr = leak_cstring(data.get_shm_type());
    let data = Box::leak(data);
    *slot = Some(MasterSlot { data, shm_type: shm_type_ptr });
    true
}

/// Attach to an existing master-data segment. Mirrors C++
/// `master_data_ptr->load(shm_type)` in the asset/client path.
///
/// Returns `false` when the segment cannot be attached. Already-attached
/// slots succeed without re-attaching (mirrors C++ `load()` returning true
/// when `master_datap_` is set).
///
/// # Safety
/// `shm_type` must be NULL or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_rust_master_load(shm_type: *const c_char) -> bool {
    // SAFETY: FFI contract — `shm_type` is NULL or a valid C string.
    let shm_type = unsafe { cstr_or(shm_type, "mmap") };
    let mut slot = lock_slot(&MASTER);
    if let Some(existing) = slot.as_ref() {
        // SAFETY: `data` points at the leaked wrapper owned by this slot and
        // no other FFI call mutates it while the slot mutex is held.
        let data = unsafe { &mut *existing.data };
        return data.load(shm_type).unwrap_or(false);
    }
    let mut data = Box::new(HakoMasterData::new());
    match data.load(shm_type) {
        Ok(true) => {}
        _ => return false,
    }
    let shm_type_ptr = leak_cstring(data.get_shm_type());
    let data = Box::leak(data);
    *slot = Some(MasterSlot { data, shm_type: shm_type_ptr });
    true
}

/// Tear down the master-data segment and clear the slot. Mirrors C++
/// `master_data_ptr->destroy()` followed by `master_data_ptr = nullptr`.
#[no_mangle]
pub extern "C" fn hako_rust_master_destroy() {
    let mut slot = lock_slot(&MASTER);
    if let Some(entry) = slot.take() {
        // SAFETY: `data` points at the wrapper leaked by init/load; the slot
        // mutex guarantees exclusive access, and dropping it back into a Box
        // only releases the wrapper (the C++ counterpart leaks the mapping
        // too, and `HakoMasterData::destroy` releases the segment).
        let data = unsafe { Box::from_raw(entry.data) };
        let mut data = data;
        data.destroy();
        drop(data);
        // The leaked shm-type CString is intentionally not reclaimed so any
        // pointer already handed to C++ stays readable until process exit.
    }
}

/// Shared-memory type string as a static-lifetime C string. Mirrors C++
/// `master_data_ptr->get_shm_type().c_str()`. Returns NULL when the master
/// data is not initialised.
#[no_mangle]
pub extern "C" fn hako_rust_master_get_shm_type() -> *const c_char {
    let slot = lock_slot(&MASTER);
    match slot.as_ref() {
        Some(entry) => entry.shm_type,
        None => std::ptr::null(),
    }
}

/// Set the asset heartbeat timeout (µs). Mirrors C++
/// `master_data_ptr->set_asset_timeout_usec()`.
#[no_mangle]
pub extern "C" fn hako_rust_master_set_asset_timeout_usec(timeout_usec: HakoTimeType) {
    let slot = lock_slot(&MASTER);
    if let Some(entry) = slot.as_ref() {
        // SAFETY: exclusive access under the slot mutex (see `destroy`).
        unsafe { (*entry.data).set_asset_timeout_usec(timeout_usec) };
    }
}

/// Acquire the data-exclusive master lock. Mirrors C++ `lock()`.
#[no_mangle]
pub extern "C" fn hako_rust_master_lock() {
    let slot = lock_slot(&MASTER);
    if let Some(entry) = slot.as_ref() {
        // SAFETY: exclusive access under the slot mutex (see `destroy`).
        unsafe { (*entry.data).lock() };
    }
}

/// Release the data-exclusive master lock. Mirrors C++ `unlock()`.
#[no_mangle]
pub extern "C" fn hako_rust_master_unlock() {
    let slot = lock_slot(&MASTER);
    if let Some(entry) = slot.as_ref() {
        // SAFETY: exclusive access under the slot mutex (see `destroy`).
        unsafe { (*entry.data).unlock() };
    }
}

/// Whether the master lock is currently held by this process. Mirrors C++
/// `is_locked()` (the guard `hako::log::add` consults before appending).
/// Returns `false` when the master data is not initialised.
#[no_mangle]
pub extern "C" fn hako_rust_master_is_locked() -> bool {
    let slot = lock_slot(&MASTER);
    match slot.as_ref() {
        // SAFETY: read-only access under the slot mutex (see `destroy`).
        Some(entry) => unsafe { (*entry.data).is_locked() },
        None => false,
    }
}

/// Master process pid read from shared memory. Mirrors C++
/// `get_master_pid()` (the pid guard in `hako::destroy()`). Returns 0 when
/// the master data is not attached.
#[no_mangle]
pub extern "C" fn hako_rust_master_get_master_pid() -> u32 {
    let slot = lock_slot(&MASTER);
    match slot.as_ref() {
        Some(entry) => {
            // SAFETY: read-only access under the slot mutex; `is_attached`
            // guarantees the mapped struct is live before the deref inside.
            let data = unsafe { &*entry.data };
            if data.is_attached() {
                data.get_master_pid()
            } else {
                0
            }
        }
        None => 0,
    }
}

/// Mutable pointer to the time configuration inside shared memory. Mirrors
/// C++ `ref_time_nolock()` — the caller must hold the master lock. Returns
/// NULL when the master data is not attached.
#[no_mangle]
pub extern "C" fn hako_rust_master_ref_time() -> *mut HakoTimeSetType {
    let slot = lock_slot(&MASTER);
    match slot.as_ref() {
        Some(entry) => {
            // SAFETY: exclusive access under the slot mutex (see `destroy`).
            let data = unsafe { &mut *entry.data };
            if data.is_attached() {
                data.ref_time_nolock() as *mut HakoTimeSetType
            } else {
                std::ptr::null_mut()
            }
        }
        None => std::ptr::null_mut(),
    }
}

/// Append a leveled log entry to the shared-memory log queue. Mirrors C++
/// `hako::log::add(level, file, line, function, message)`: entries are
/// discarded (with a stderr warning) while the master lock is held, because
/// the queue is guarded by that lock.
///
/// # Safety
/// All pointer arguments must be NULL or valid NUL-terminated C strings.
#[no_mangle]
pub unsafe extern "C" fn hako_rust_master_add_log(
    level: *const c_char,
    file: *const c_char,
    line: u32,
    function: *const c_char,
    message: *const c_char,
) {
    // SAFETY: FFI contract — each pointer is NULL or a valid C string.
    let level = unsafe { cstr_or(level, "INFO") };
    // SAFETY: as above.
    let file = unsafe { cstr_or(file, "") };
    // SAFETY: as above.
    let function = unsafe { cstr_or(function, "") };
    // SAFETY: as above.
    let message = unsafe { cstr_or(message, "") };

    let slot = lock_slot(&MASTER);
    let Some(entry) = slot.as_ref() else {
        return;
    };
    // SAFETY: read-only access under the slot mutex (see `destroy`).
    let data = unsafe { &*entry.data };
    if !data.is_attached() {
        return;
    }
    if data.is_locked() {
        eprintln!("WARN: hako log is discarded because of master lock is locked....");
        return;
    }
    data.add_log_internal(level, file, line, function, message);
}

/// Fire the PDU *load* path on the FFI master data. Mirrors C++
/// `hako::data::pro::trigger_pdu_data_load()`: lazily attaches the PDU
/// payload region (firing the registered `on_pdu_data_load` hook, see
/// [`crate::data::hako_pdu_hooks`]) when the master has created channels but
/// this process has not mapped them yet. No-op when the master data is not
/// initialised or no channels exist.
#[no_mangle]
pub extern "C" fn hako_rust_trigger_pdu_data_load() {
    let slot = lock_slot(&MASTER);
    let Some(entry) = slot.as_ref() else {
        return;
    };
    // SAFETY: exclusive access under the slot mutex (see `destroy`).
    let data = unsafe { &mut *entry.data };
    if !data.is_attached() {
        return;
    }
    data.get_pdu_data_mut().ensure_loaded();
}

/// Resolve a logical channel id to its real index on the FFI master data's
/// PDU view. Mirrors C++ `master_data_->get_pdu_data()->get_pdu_channel()`.
/// Returns -1 when the master is not attached or the channel is unknown.
///
/// # Safety
/// `robo_name` must be a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_rust_pdu_get_channel(
    robo_name: *const c_char,
    channel_id: i32,
) -> i32 {
    // SAFETY: FFI contract — `robo_name` is a valid C string.
    let robo_name = unsafe { cstr_or(robo_name, "") };
    let slot = lock_slot(&MASTER);
    let Some(entry) = slot.as_ref() else {
        return -1;
    };
    // SAFETY: exclusive access under the slot mutex (see `destroy`).
    let data = unsafe { &mut *entry.data };
    if !data.is_attached() {
        return -1;
    }
    data.get_pdu_data_mut().get_pdu_channel(robo_name, channel_id)
}

/// Register (or look up) a logical channel bound to `robo_name`. Mirrors C++
/// `master_data_->get_pdu_data()->create_lchannel()`.
///
/// # Safety
/// `robo_name` must be a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_rust_pdu_create_lchannel(
    robo_name: *const c_char,
    channel_id: i32,
    size: usize,
) -> bool {
    // SAFETY: FFI contract — `robo_name` is a valid C string.
    let robo_name = unsafe { cstr_or(robo_name, "") };
    let slot = lock_slot(&MASTER);
    let Some(entry) = slot.as_ref() else {
        return false;
    };
    // SAFETY: exclusive access under the slot mutex (see `destroy`).
    let data = unsafe { &mut *entry.data };
    if !data.is_attached() {
        return false;
    }
    data.get_pdu_data_mut()
        .create_local_channel(robo_name, channel_id, size)
}

/// Whether a PDU channel table exists for the current asset count. Mirrors
/// C++ `master_data_->get_pdu_data()->is_pdu_created()`.
#[no_mangle]
pub extern "C" fn hako_rust_pdu_is_created() -> bool {
    let slot = lock_slot(&MASTER);
    let Some(entry) = slot.as_ref() else {
        return false;
    };
    // SAFETY: exclusive access under the slot mutex (see `destroy`).
    let data = unsafe { &mut *entry.data };
    if !data.is_attached() {
        return false;
    }
    data.get_pdu_data_mut().is_pdu_created()
}

/// Write `len` bytes into `channel_id` (external writer path). Mirrors C++
/// `master_data_->get_pdu_data()->write_pdu()`.
///
/// # Safety
/// `pdu_data` must point at `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_rust_pdu_write(
    channel_id: i32,
    pdu_data: *const u8,
    len: usize,
) -> bool {
    let slot = lock_slot(&MASTER);
    let Some(entry) = slot.as_ref() else {
        return false;
    };
    // SAFETY: exclusive access under the slot mutex (see `destroy`).
    let data = unsafe { &mut *entry.data };
    if !data.is_attached() {
        return false;
    }
    data.get_pdu_data_mut().write_pdu(channel_id, pdu_data, len)
}

/// Read `len` bytes from `channel_id` for asset `asset_id`. Mirrors C++
/// `master_data_->get_pdu_data()->read_pdu()`.
///
/// # Safety
/// `pdu_data` must point at `len` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_rust_pdu_read(
    asset_id: i32,
    channel_id: i32,
    pdu_data: *mut u8,
    len: usize,
) -> bool {
    let slot = lock_slot(&MASTER);
    let Some(entry) = slot.as_ref() else {
        return false;
    };
    // SAFETY: exclusive access under the slot mutex (see `destroy`).
    let data = unsafe { &mut *entry.data };
    if !data.is_attached() {
        return false;
    }
    data.get_pdu_data_mut().read_pdu(asset_id, channel_id, pdu_data, len)
}

/// Read `len` bytes from `channel_id` for an external (non-asset) reader.
/// Mirrors C++ `master_data_->get_pdu_data()->read_pdu_for_external()`.
///
/// # Safety
/// `pdu_data` must point at `len` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_rust_pdu_read_for_external(
    channel_id: i32,
    pdu_data: *mut u8,
    len: usize,
) -> bool {
    let slot = lock_slot(&MASTER);
    let Some(entry) = slot.as_ref() else {
        return false;
    };
    // SAFETY: exclusive access under the slot mutex (see `destroy`).
    let data = unsafe { &mut *entry.data };
    if !data.is_attached() {
        return false;
    }
    data.get_pdu_data_mut()
        .read_pdu_for_external(channel_id, pdu_data, len)
}

/// Take the reader-busy flag on `channel_id` without copying. Mirrors C++
/// `master_data_->get_pdu_data()->read_pdu_spin_lock()` (`asset_id < 0`
/// claims the external slot).
#[no_mangle]
pub extern "C" fn hako_rust_pdu_read_spin_lock(asset_id: i32, channel_id: i32) -> bool {
    let slot = lock_slot(&MASTER);
    let Some(entry) = slot.as_ref() else {
        return false;
    };
    // SAFETY: exclusive access under the slot mutex (see `destroy`).
    let data = unsafe { &mut *entry.data };
    if !data.is_attached() {
        return false;
    }
    data.get_pdu_data_mut().read_pdu_spin_lock(asset_id, channel_id)
}

/// Release the reader-busy flag taken by [`hako_rust_pdu_read_spin_lock`].
/// Mirrors C++ `master_data_->get_pdu_data()->read_pdu_spin_unlock()`.
#[no_mangle]
pub extern "C" fn hako_rust_pdu_read_spin_unlock(asset_id: i32, channel_id: i32) -> bool {
    let slot = lock_slot(&MASTER);
    let Some(entry) = slot.as_ref() else {
        return false;
    };
    // SAFETY: exclusive access under the slot mutex (see `destroy`).
    let data = unsafe { &mut *entry.data };
    if !data.is_attached() {
        return false;
    }
    data.get_pdu_data_mut().read_pdu_spin_unlock(asset_id, channel_id)
}

/// Look up an asset's id by name without taking the master lock. Mirrors C++
/// `master_data_->get_asset_nolock(name)->id`. Returns -1 when the master is
/// not attached or no asset has that name.
///
/// # Safety
/// `name` must be a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_rust_master_get_asset_id_nolock(name: *const c_char) -> i32 {
    // SAFETY: FFI contract — `name` is a valid C string.
    let name = unsafe { cstr_or(name, "") };
    let slot = lock_slot(&MASTER);
    let Some(entry) = slot.as_ref() else {
        return -1;
    };
    // SAFETY: read-only access under the slot mutex (see `destroy`).
    let data = unsafe { &*entry.data };
    if !data.is_attached() {
        return -1;
    }
    match data.get_asset_nolock(name) {
        Some(asset) => asset.id,
        None => -1,
    }
}

/// Read the simulation state without taking the master lock. Mirrors C++
/// `master_data_->ref_state_nolock()` (compared against `HakoSim_Running`).
/// Returns the state discriminant, or -1 when the master is not attached.
#[no_mangle]
pub extern "C" fn hako_rust_master_ref_state_nolock() -> i32 {
    let slot = lock_slot(&MASTER);
    let Some(entry) = slot.as_ref() else {
        return -1;
    };
    // SAFETY: exclusive access under the slot mutex (see `destroy`).
    let data = unsafe { &mut *entry.data };
    if !data.is_attached() {
        return -1;
    }
    // The state enum is `#[repr(C)]` over an int discriminant.
    *data.ref_state_nolock() as i32
}

/// Create a shared-memory region of `size` payload bytes for `id`. Mirrors
/// C++ `hako_shared_memory_create(shm_type)->create_memory(id, size)`.
///
/// `shm_type` is accepted for call-site parity; the Rust backend is mmap-only.
/// Replaces (and unmaps) any region previously registered for `id`, so
/// pointers handed out for `id` by an earlier load become invalid.
///
/// # Safety
/// `shm_type` must be NULL or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_rust_shm_create_memory(
    shm_type: *const c_char,
    id: i32,
    size: usize,
) -> bool {
    // SAFETY: FFI contract — `shm_type` is NULL or a valid C string.
    let _shm_type = unsafe { cstr_or(shm_type, "mmap") };
    let mut regions = lock_slot(regions());
    let mut shmem = HakoSharedMemory::new();
    match shmem.create_memory(id, size) {
        Ok(_) => {
            regions.insert(id, shmem);
            true
        }
        Err(_) => false,
    }
}

/// Attach to an existing region and return its payload pointer. Mirrors C++
/// `->load_memory(id, size)`. The pointer stays valid until the matching
/// [`hako_rust_shm_destroy_memory`] (or a replacing create) for `id`.
/// Returns NULL when the segment cannot be opened or validated.
///
/// # Safety
/// `shm_type` must be NULL or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_rust_shm_load_memory(
    shm_type: *const c_char,
    id: i32,
    size: usize,
) -> *mut u8 {
    // SAFETY: FFI contract — `shm_type` is NULL or a valid C string.
    let _shm_type = unsafe { cstr_or(shm_type, "mmap") };
    let mut regions = lock_slot(regions());
    let mut shmem = HakoSharedMemory::new();
    match shmem.load_memory(id, size) {
        Ok(ptr) => {
            regions.insert(id, shmem);
            ptr
        }
        Err(_) => std::ptr::null_mut(),
    }
}

/// Release the region registered for `id` (unmap + truncate the backing
/// file). Mirrors C++ `->destroy_memory(id)`. Returns `false` when no region
/// is registered or the backing file cannot be truncated.
#[no_mangle]
pub extern "C" fn hako_rust_shm_destroy_memory(id: i32) -> bool {
    let mut regions = lock_slot(regions());
    match regions.remove(&id) {
        Some(mut shmem) => shmem.destroy_memory(id).is_ok(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::hako_pdu_hooks::{fire_on_pdu_data_load, hako_rust_register_pdu_load_hook};

    /// Unique region id per test process, outside the backend's static key
    /// range (`0x0100`–`0x0105`), mirroring the `hako_shared_memory` tests.
    fn unique_id() -> i32 {
        0x4000 + (std::process::id() % 0x0FFF) as i32
    }

    /// Point `HAKO_CONFIG_PATH` at a temp config so the mmap backing files
    /// and `flock.bin` land in a throwaway directory. The guard restores the
    /// previous value on drop.
    struct TestConfig {
        dir: tempfile::TempDir,
        previous: Option<std::ffi::OsString>,
    }

    impl TestConfig {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let mmap_dir = dir.path().join("mmap");
            std::fs::create_dir_all(&mmap_dir).expect("mmap dir");
            let config_path = dir.path().join("cpp_core_config.json");
            std::fs::write(
                &config_path,
                format!(
                    "{{\"shm_type\": \"mmap\", \"core_mmap_path\": \"{}\"}}",
                    mmap_dir.display()
                ),
            )
            .expect("write config");
            let previous = std::env::var_os("HAKO_CONFIG_PATH");
            std::env::set_var("HAKO_CONFIG_PATH", &config_path);
            Self { dir, previous }
        }
    }

    impl Drop for TestConfig {
        fn drop(&mut self) {
            match &self.previous {
                Some(v) => std::env::set_var("HAKO_CONFIG_PATH", v),
                None => std::env::remove_var("HAKO_CONFIG_PATH"),
            }
            let _ = &self.dir;
        }
    }

    extern "C" fn count_load_hook() {
        LOAD_HOOK_COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    static LOAD_HOOK_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Serialise the tests that mutate the process-global master slot and
    /// `HAKO_CONFIG_PATH` (cargo runs tests in threads of one process). Delegates
    /// to the crate-wide config serialisation lock so the mmap / config-loader
    /// tests that read `HAKO_CONFIG_PATH` concurrently are covered too.
    fn master_test_lock() -> std::sync::MutexGuard<'static, ()> {
        crate::test_support::config_serial_lock()
    }

    #[test]
    fn master_init_ref_time_pid_and_destroy() {
        let _serial = master_test_lock();
        let _cfg = TestConfig::new();

        // SAFETY: NULL shm_type is allowed (defaults to "mmap").
        assert!(unsafe { hako_rust_master_init(std::ptr::null()) });
        // Second init is a no-op success (C++ nullptr guard parity).
        // SAFETY: as above.
        assert!(unsafe { hako_rust_master_init(std::ptr::null()) });

        let shm_type = hako_rust_master_get_shm_type();
        assert!(!shm_type.is_null());
        // SAFETY: the FFI returned a valid C string.
        assert_eq!(unsafe { CStr::from_ptr(shm_type) }.to_str().unwrap(), "mmap");

        let pid = hako_rust_master_get_master_pid();
        assert_eq!(pid, std::process::id());

        let timep = hako_rust_master_ref_time();
        assert!(!timep.is_null());
        // SAFETY: the pointer targets the mapped time struct; single-threaded
        // under the test serialisation lock.
        unsafe {
            (*timep).delta = 12345;
            assert_eq!((*timep).delta, 12345);
        }

        assert!(!hako_rust_master_is_locked());
        hako_rust_master_lock();
        assert!(hako_rust_master_is_locked());
        hako_rust_master_unlock();
        assert!(!hako_rust_master_is_locked());

        // add_log must not panic while unlocked, and must be discarded (not
        // corrupt the queue) while locked.
        let msg = CString::new("ffi smoke log").unwrap();
        let lvl = CString::new("INFO").unwrap();
        // SAFETY: valid C strings / NULL.
        unsafe {
            hako_rust_master_add_log(
                lvl.as_ptr(),
                std::ptr::null(),
                1,
                std::ptr::null(),
                msg.as_ptr(),
            );
        }
        hako_rust_master_lock();
        // SAFETY: valid C strings / NULL.
        unsafe {
            hako_rust_master_add_log(
                lvl.as_ptr(),
                std::ptr::null(),
                2,
                std::ptr::null(),
                msg.as_ptr(),
            );
        }
        hako_rust_master_unlock();

        hako_rust_master_destroy();
        assert!(hako_rust_master_get_shm_type().is_null());
        assert_eq!(hako_rust_master_get_master_pid(), 0);
        assert!(hako_rust_master_ref_time().is_null());
    }

    #[test]
    fn region_create_load_destroy_roundtrip() {
        let _serial = master_test_lock();
        let _cfg = TestConfig::new();
        let id = unique_id() + 7;
        let size = 4096usize;

        // SAFETY: NULL shm_type is allowed (defaults to "mmap").
        assert!(unsafe { hako_rust_shm_create_memory(std::ptr::null(), id, size) });
        // SAFETY: as above.
        let p1 = unsafe { hako_rust_shm_load_memory(std::ptr::null(), id, size) };
        assert!(!p1.is_null());
        // The payload is writable and visible through a second mapping.
        // SAFETY: p1 points at `size` bytes of the mapped payload.
        unsafe { std::ptr::write_bytes(p1, 0xAB, size) };
        // SAFETY: as above.
        let p2 = unsafe { hako_rust_shm_load_memory(std::ptr::null(), id, size) };
        assert!(!p2.is_null());
        // SAFETY: p2 points at the same backing file's payload.
        assert_eq!(unsafe { *p2 }, 0xAB);

        assert!(hako_rust_shm_destroy_memory(id));
        // Destroying twice reports false (no region registered).
        assert!(!hako_rust_shm_destroy_memory(id));
        // Loading a destroyed (truncated) segment fails cleanly.
        // SAFETY: as above.
        assert!(unsafe { hako_rust_shm_load_memory(std::ptr::null(), id, size) }.is_null());
    }

    #[test]
    fn pdu_load_hook_register_fire_clear() {
        let _serial = master_test_lock();
        let before = LOAD_HOOK_COUNT.load(std::sync::atomic::Ordering::SeqCst);

        hako_rust_register_pdu_load_hook(Some(count_load_hook));
        fire_on_pdu_data_load();
        assert_eq!(
            LOAD_HOOK_COUNT.load(std::sync::atomic::Ordering::SeqCst),
            before + 1
        );

        hako_rust_register_pdu_load_hook(None);
        fire_on_pdu_data_load();
        assert_eq!(
            LOAD_HOOK_COUNT.load(std::sync::atomic::Ordering::SeqCst),
            before + 1
        );
    }

    #[test]
    fn trigger_pdu_data_load_without_master_is_noop() {
        let _serial = master_test_lock();
        // No master slot installed (other tests destroy it); must not crash.
        hako_rust_trigger_pdu_data_load();
    }

    #[test]
    fn pdu_channel_and_state_ffi_roundtrip() {
        let _serial = master_test_lock();
        let _cfg = TestConfig::new();

        // SAFETY: NULL shm_type is allowed (defaults to "mmap").
        assert!(unsafe { hako_rust_master_init(std::ptr::null()) });

        let robo = CString::new("ffi-robot").unwrap();
        // Fresh master: no channels, no assets, state Stopped (zeroed).
        assert!(!hako_rust_pdu_is_created());
        // SAFETY: valid C string.
        assert_eq!(unsafe { hako_rust_pdu_get_channel(robo.as_ptr(), 7) }, -1);
        // SAFETY: valid C string.
        assert_eq!(unsafe { hako_rust_master_get_asset_id_nolock(robo.as_ptr()) }, -1);
        assert_eq!(hako_rust_master_ref_state_nolock(), 0);

        // Register a logical channel and resolve it back.
        // SAFETY: valid C string.
        assert!(unsafe { hako_rust_pdu_create_lchannel(robo.as_ptr(), 7, 64) });
        // Idempotent: second call finds the existing mapping.
        // SAFETY: as above.
        assert!(unsafe { hako_rust_pdu_create_lchannel(robo.as_ptr(), 7, 64) });
        // SAFETY: valid C string.
        let real = unsafe { hako_rust_pdu_get_channel(robo.as_ptr(), 7) };
        assert_eq!(real, 0);
        // Unknown logical id for the same robot stays unresolved.
        // SAFETY: valid C string.
        assert_eq!(unsafe { hako_rust_pdu_get_channel(robo.as_ptr(), 8) }, -1);

        // The payload region is not created (asset_num == 0), so the locking
        // write path must refuse rather than dereference a null pdu_.
        let payload = [0u8; 8];
        // SAFETY: payload points at 8 readable bytes.
        assert!(!unsafe { hako_rust_pdu_write(real, payload.as_ptr(), payload.len()) });

        // Reader busy flags live in the meta table and work without pdu_.
        assert!(hako_rust_pdu_read_spin_lock(0, real));
        assert!(hako_rust_pdu_read_spin_unlock(0, real));

        hako_rust_master_destroy();
        // All PDU entry points degrade cleanly after destroy.
        assert!(!hako_rust_pdu_is_created());
        // SAFETY: valid C string.
        assert_eq!(unsafe { hako_rust_pdu_get_channel(robo.as_ptr(), 7) }, -1);
        assert_eq!(hako_rust_master_ref_state_nolock(), -1);
        assert!(!hako_rust_pdu_read_spin_lock(0, 0));
    }
}
