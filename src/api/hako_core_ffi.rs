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
//! [`hako_master_create`] / [`hako_master_load`] install a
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
//! [`hako_shm_open`] produces a process-wide *handle* (the FFI analogue of a
//! C++ `std::shared_ptr<HakoSharedMemory>` from the factory), and
//! [`hako_shm_create_memory`] / [`hako_shm_load_memory`] /
//! [`hako_shm_lock_memory`] / [`hako_shm_unlock_memory`] /
//! [`hako_shm_destroy_memory`] / [`hako_shm_close`] operate on that handle.
//! Each handle owns its own id-keyed map — exactly the C++
//! `HakoSharedMemoryMmap::shared_memory_map_` per-object layout — so two
//! pro objects (e.g. `HakoProData` and `HakoPduData`) never evict each
//! other's mappings. The payload pointer returned by `load` stays valid
//! until the matching `destroy` on the same handle.
//!
//! # shm_type
//!
//! The Rust backend implements the file-backed mmap segment only; the
//! `shm_type` argument is accepted for C++ call-site parity and recorded on
//! the master data, but System V shm is not available (AGENTS.md §1).

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::Mutex;

use crate::data::hako_base_data::HakoTimeSetType;
use crate::data::hako_master_data::HakoMasterData;
use crate::hako::utils::hako_clock;
use crate::hako::utils::hako_config_loader;
use crate::hako::utils::hako_share::r#impl::hako_flock::{self, HakoFlockObject};
use crate::hako::utils::hako_share::r#impl::hako_flock_wait;
use crate::hako::utils::hako_share::r#impl::hako_flock_wait::HakoFlockWaitErrorType;
use crate::hako::utils::hako_share::r#impl::hako_sem_flock::{
    self, MasterLockInspection, MasterLockOutcome,
};
use crate::hako::utils::hako_string;
use crate::share::hako_shared_memory::HakoSharedMemory;
use crate::types::hako_types::HakoFixedStringType;

use super::hako_error_ffi::{clear_last_error, set_last_error};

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

impl MasterSlot {
    /// Shared view of the leaked `HakoMasterData` wrapper.
    ///
    /// The single read accessor through which every FFI entry point borrows
    /// the master data, so the raw `data` pointer is dereferenced exactly
    /// here. Callers hold the `MASTER` mutex (via `lock_slot`) for the whole
    /// borrow, so no other FFI call mutates the wrapper concurrently.
    #[inline]
    fn get(&self) -> &HakoMasterData {
        // SAFETY: `data` is the wrapper leaked by `hako_master_create`/
        // `hako_master_load` and lives for the process lifetime; the MASTER
        // mutex guarantees no concurrent mutation while this borrow is held.
        unsafe { &*self.data }
    }

    /// Mutable view of the leaked `HakoMasterData` wrapper.
    ///
    /// Takes `&self` (the slot is reached through `slot.as_ref()`) to mirror
    /// the C++ `master_data_ptr->...` calls, where a shared pointer mutates
    /// segment state that is logically guarded by the master lock rather than
    /// by Rust's borrow checker. Exclusive access to the wrapper is provided by
    /// the `MASTER` mutex; segment mutation across processes is serialised by
    /// the master lock (same contract as the C++ `shared_ptr`).
    // Intentional `&self` -> `&mut` seam: the exclusive borrow is guaranteed by
    // the MASTER mutex guard held by the caller, not by Rust's aliasing rules.
    #[allow(clippy::mut_from_ref)]
    #[inline]
    fn get_mut(&self) -> &mut HakoMasterData {
        // SAFETY: see `get`; the MASTER mutex guard held by the caller makes
        // this the only live mutable borrow of the wrapper.
        unsafe { &mut *self.data }
    }
}

static MASTER: Mutex<Option<MasterSlot>> = Mutex::new(None);

fn lock_slot<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A panic while the mutex is held means the core is already in an
    // undefined state; recovering the guard matches the C++ behaviour of
    // not poisoning at all, and keeps the FFI boundary panic-free.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Catch a panic raised inside an FFI body so it never unwinds across the
/// `extern "C"` boundary — unwinding into C is undefined behaviour and, since
/// Rust 1.81, an immediate process abort. Each entry point maps `Err` onto
/// its documented failure value (false / NULL / -1 / health-failure), so a
/// library-internal bug degrades to a C-visible error instead of killing the
/// host process.
pub(crate) fn ffi_catch<T>(f: impl FnOnce() -> T) -> std::thread::Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
}

/// Log a caught panic payload (both `&str` and `String` payloads) together
/// with the entry-point name so the failure is diagnosable from the C++ side.
pub(crate) fn ffi_panic_log(name: &str, payload: &(dyn std::any::Any + Send)) {
    let msg = if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        String::from("non-string panic payload")
    };
    eprintln!("ERROR: {name} caught Rust panic: {msg}");
}

/// Decode a C string, treating NULL and invalid UTF-8 as `default`.
///
/// # Safety
/// `ptr` must be NULL or a valid NUL-terminated C string.
pub(crate) unsafe fn cstr_or(ptr: *const c_char, default: &str) -> &str {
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
/// Returns `false` only when the segment cannot be created. An already
/// initialised slot succeeds (returns `true`) without re-creating the segment
/// (the C++ guard `master_data_ptr == nullptr`).
///
/// # Safety
/// `shm_type` must be NULL or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_master_create(shm_type: *const c_char) -> bool {
    match ffi_catch(|| {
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
        *slot = Some(MasterSlot {
            data,
            shm_type: shm_type_ptr,
        });
        true
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_create", p.as_ref());
            false
        }
    }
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
pub unsafe extern "C" fn hako_master_load(shm_type: *const c_char) -> bool {
    match ffi_catch(|| {
        // SAFETY: FFI contract — `shm_type` is NULL or a valid C string.
        let shm_type = unsafe { cstr_or(shm_type, "mmap") };
        let mut slot = lock_slot(&MASTER);
        if let Some(existing) = slot.as_ref() {
            return existing.get_mut().load(shm_type).unwrap_or(false);
        }
        let mut data = Box::new(HakoMasterData::new());
        match data.load(shm_type) {
            Ok(true) => {}
            _ => return false,
        }
        let shm_type_ptr = leak_cstring(data.get_shm_type());
        let data = Box::leak(data);
        *slot = Some(MasterSlot {
            data,
            shm_type: shm_type_ptr,
        });
        true
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_load", p.as_ref());
            false
        }
    }
}

/// Tear down the master-data segment and clear the slot. Mirrors C++
/// `master_data_ptr->destroy()` followed by `master_data_ptr = nullptr`.
#[no_mangle]
pub extern "C" fn hako_master_destroy() {
    match ffi_catch(|| {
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
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_destroy", p.as_ref());
        }
    }
}

/// Shared-memory type string as a static-lifetime C string. Mirrors C++
/// `master_data_ptr->get_shm_type().c_str()`. Returns NULL when the master
/// data is not initialised.
#[no_mangle]
pub extern "C" fn hako_master_get_shm_type() -> *const c_char {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        match slot.as_ref() {
            Some(entry) => entry.shm_type,
            None => std::ptr::null(),
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_get_shm_type", p.as_ref());
            std::ptr::null()
        }
    }
}

/// Set the asset heartbeat timeout (µs). Mirrors C++
/// `master_data_ptr->set_asset_timeout_usec()`.
///
/// The parameter is the plain `int64_t` of the C ABI rather than the
/// `HakoTimeType` alias so the cbindgen-generated header stays
/// self-contained (`HakoTimeType` is just `i64`).
#[no_mangle]
pub extern "C" fn hako_master_set_asset_timeout_usec(timeout_usec: i64) {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        if let Some(entry) = slot.as_ref() {
            entry.get_mut().set_asset_timeout_usec(timeout_usec);
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_set_asset_timeout_usec", p.as_ref());
        }
    }
}

/// Acquire the data-exclusive master lock. Mirrors C++ `lock()`.
#[no_mangle]
pub extern "C" fn hako_master_lock() {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        if let Some(entry) = slot.as_ref() {
            entry.get_mut().lock();
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_lock", p.as_ref());
        }
    }
}

/// Release the data-exclusive master lock. Mirrors C++ `unlock()`.
#[no_mangle]
pub extern "C" fn hako_master_unlock() {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        if let Some(entry) = slot.as_ref() {
            entry.get_mut().unlock();
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_unlock", p.as_ref());
        }
    }
}

/// Whether the master lock is currently held by this process. Mirrors C++
/// `is_locked()` (the guard `hako::log::add` consults before appending).
/// Returns `false` when the master data is not initialised.
#[no_mangle]
pub extern "C" fn hako_master_is_locked() -> bool {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        match slot.as_ref() {
            Some(entry) => entry.get().is_locked(),
            None => false,
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_is_locked", p.as_ref());
            false
        }
    }
}

/// Master process pid read from shared memory. Mirrors C++
/// `get_master_pid()` (the pid guard in `hako::destroy()`). Returns 0 when
/// the master data is not attached.
#[no_mangle]
pub extern "C" fn hako_master_get_master_pid() -> u32 {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        match slot.as_ref() {
            Some(entry) => {
                let data = entry.get();
                if data.is_attached() {
                    data.get_master_pid()
                } else {
                    0
                }
            }
            None => 0,
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_get_master_pid", p.as_ref());
            0
        }
    }
}

/// Mutable pointer to the time configuration inside shared memory. Mirrors
/// C++ `ref_time_nolock()` — the caller must hold the master lock. Returns
/// NULL when the master data is not attached.
///
/// Returned as the opaque `void *` of the C ABI (the concrete pointee is
/// `HakoTimeSetType`); the C++ side casts it to `HakoTimeSetType *` exactly
/// like the hand-written header it replaces declared it.
#[no_mangle]
pub extern "C" fn hako_master_ref_time() -> *mut std::ffi::c_void {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        match slot.as_ref() {
            Some(entry) => {
                let data = entry.get_mut();
                if data.is_attached() {
                    data.ref_time_nolock() as *mut HakoTimeSetType as *mut std::ffi::c_void
                } else {
                    std::ptr::null_mut()
                }
            }
            None => std::ptr::null_mut(),
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_ref_time", p.as_ref());
            std::ptr::null_mut()
        }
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
pub unsafe extern "C" fn hako_master_add_log(
    level: *const c_char,
    file: *const c_char,
    line: u32,
    function: *const c_char,
    message: *const c_char,
) {
    match ffi_catch(|| {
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
        let data = entry.get();
        if !data.is_attached() {
            return;
        }
        if data.is_locked() {
            eprintln!("WARN: hako log is discarded because of master lock is locked....");
            return;
        }
        data.add_log_internal(level, file, line, function, message);
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_add_log", p.as_ref());
        }
    }
}

/// Fire the PDU *load* path on the FFI master data. Mirrors C++
/// `hako::data::pro::trigger_pdu_data_load()`: lazily attaches the PDU
/// payload region (firing the registered `on_pdu_data_load` hook, see
/// [`crate::data::hako_pdu_hooks`]) when the master has created channels but
/// this process has not mapped them yet. No-op when the master data is not
/// initialised or no channels exist.
#[no_mangle]
pub extern "C" fn hako_trigger_pdu_data_load() {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        let Some(entry) = slot.as_ref() else {
            return;
        };
        let data = entry.get_mut();
        if !data.is_attached() {
            return;
        }
        data.get_pdu_data_mut().ensure_loaded();
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_trigger_pdu_data_load", p.as_ref());
        }
    }
}

/// Resolve a logical channel id to its real index on the FFI master data's
/// PDU view. Mirrors C++ `master_data_->get_pdu_data()->get_pdu_channel()`.
/// Returns -1 when the master is not attached or the channel is unknown.
///
/// # Safety
/// `robo_name` must be a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_pdu_get_channel(robo_name: *const c_char, channel_id: i32) -> i32 {
    match ffi_catch(|| {
        // SAFETY: FFI contract — `robo_name` is a valid C string.
        let robo_name = unsafe { cstr_or(robo_name, "") };
        let slot = lock_slot(&MASTER);
        let Some(entry) = slot.as_ref() else {
            return -1;
        };
        let data = entry.get_mut();
        if !data.is_attached() {
            return -1;
        }
        data.get_pdu_data_mut()
            .get_pdu_channel(robo_name, channel_id)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_pdu_get_channel", p.as_ref());
            -1
        }
    }
}

/// Register (or look up) a logical channel bound to `robo_name`. Mirrors C++
/// `master_data_->get_pdu_data()->create_lchannel()`.
///
/// # Safety
/// `robo_name` must be a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_pdu_create_lchannel(
    robo_name: *const c_char,
    channel_id: i32,
    size: usize,
) -> bool {
    match ffi_catch(|| {
        // SAFETY: FFI contract — `robo_name` is a valid C string.
        let robo_name = unsafe { cstr_or(robo_name, "") };
        let slot = lock_slot(&MASTER);
        let Some(entry) = slot.as_ref() else {
            return false;
        };
        let data = entry.get_mut();
        if !data.is_attached() {
            return false;
        }
        data.get_pdu_data_mut()
            .create_local_channel(robo_name, channel_id, size)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_pdu_create_lchannel", p.as_ref());
            false
        }
    }
}

/// Whether a PDU channel table exists for the current asset count. Mirrors
/// C++ `master_data_->get_pdu_data()->is_pdu_created()`.
#[no_mangle]
pub extern "C" fn hako_pdu_is_created() -> bool {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        let Some(entry) = slot.as_ref() else {
            return false;
        };
        let data = entry.get_mut();
        if !data.is_attached() {
            return false;
        }
        data.get_pdu_data_mut().is_pdu_created()
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_pdu_is_created", p.as_ref());
            false
        }
    }
}

/// Write `len` bytes into `channel_id` (external writer path). Mirrors C++
/// `master_data_->get_pdu_data()->write_pdu()`.
///
/// # Safety
/// `pdu_data` must point at `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_pdu_write(channel_id: i32, pdu_data: *const u8, len: usize) -> bool {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        let Some(entry) = slot.as_ref() else {
            return false;
        };
        let data = entry.get_mut();
        if !data.is_attached() {
            return false;
        }
        data.get_pdu_data_mut().write_pdu(channel_id, pdu_data, len)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_pdu_write", p.as_ref());
            false
        }
    }
}

/// Read `len` bytes from `channel_id` for asset `asset_id`. Mirrors C++
/// `master_data_->get_pdu_data()->read_pdu()`.
///
/// # Safety
/// `pdu_data` must point at `len` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_pdu_read(
    asset_id: i32,
    channel_id: i32,
    pdu_data: *mut u8,
    len: usize,
) -> bool {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        let Some(entry) = slot.as_ref() else {
            return false;
        };
        let data = entry.get_mut();
        if !data.is_attached() {
            return false;
        }
        data.get_pdu_data_mut()
            .read_pdu(asset_id, channel_id, pdu_data, len)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_pdu_read", p.as_ref());
            false
        }
    }
}

/// Read `len` bytes from `channel_id` for an external (non-asset) reader.
/// Mirrors C++ `master_data_->get_pdu_data()->read_pdu_for_external()`.
///
/// # Safety
/// `pdu_data` must point at `len` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_pdu_read_for_external(
    channel_id: i32,
    pdu_data: *mut u8,
    len: usize,
) -> bool {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        let Some(entry) = slot.as_ref() else {
            return false;
        };
        let data = entry.get_mut();
        if !data.is_attached() {
            return false;
        }
        data.get_pdu_data_mut()
            .read_pdu_for_external(channel_id, pdu_data, len)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_pdu_read_for_external", p.as_ref());
            false
        }
    }
}

/// Take the reader-busy flag on `channel_id` without copying. Mirrors C++
/// `master_data_->get_pdu_data()->read_pdu_spin_lock()` (`asset_id < 0`
/// claims the external slot).
#[no_mangle]
pub extern "C" fn hako_pdu_read_spin_lock(asset_id: i32, channel_id: i32) -> bool {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        let Some(entry) = slot.as_ref() else {
            return false;
        };
        let data = entry.get_mut();
        if !data.is_attached() {
            return false;
        }
        data.get_pdu_data_mut()
            .read_pdu_spin_lock(asset_id, channel_id)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_pdu_read_spin_lock", p.as_ref());
            false
        }
    }
}

/// Release the reader-busy flag taken by [`hako_pdu_read_spin_lock`].
/// Mirrors C++ `master_data_->get_pdu_data()->read_pdu_spin_unlock()`.
#[no_mangle]
pub extern "C" fn hako_pdu_read_spin_unlock(asset_id: i32, channel_id: i32) -> bool {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        let Some(entry) = slot.as_ref() else {
            return false;
        };
        let data = entry.get_mut();
        if !data.is_attached() {
            return false;
        }
        data.get_pdu_data_mut()
            .read_pdu_spin_unlock(asset_id, channel_id)
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_pdu_read_spin_unlock", p.as_ref());
            false
        }
    }
}

/// Look up an asset's id by name without taking the master lock. Mirrors C++
/// `master_data_->get_asset_nolock(name)->id`. Returns -1 when the master is
/// not attached or no asset has that name.
///
/// # Safety
/// `name` must be a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_master_get_asset_id_nolock(name: *const c_char) -> i32 {
    match ffi_catch(|| {
        // SAFETY: FFI contract — `name` is a valid C string.
        let name = unsafe { cstr_or(name, "") };
        let slot = lock_slot(&MASTER);
        let Some(entry) = slot.as_ref() else {
            return -1;
        };
        let data = entry.get();
        if !data.is_attached() {
            return -1;
        }
        match data.get_asset_nolock(name) {
            Some(asset) => asset.id,
            None => -1,
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_get_asset_id_nolock", p.as_ref());
            -1
        }
    }
}

/// Read the simulation state without taking the master lock. Mirrors C++
/// `master_data_->ref_state_nolock()` (compared against `HakoSim_Running`).
/// Returns the state discriminant, or -1 when the master is not attached.
#[no_mangle]
pub extern "C" fn hako_master_ref_state_nolock() -> i32 {
    match ffi_catch(|| {
        let slot = lock_slot(&MASTER);
        let Some(entry) = slot.as_ref() else {
            return -1;
        };
        let data = entry.get_mut();
        if !data.is_attached() {
            return -1;
        }
        // The state enum is `#[repr(C)]` over an int discriminant.
        *data.ref_state_nolock() as i32
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_master_ref_state_nolock", p.as_ref());
            -1
        }
    }
}

/// Process-wide region handle (FFI analogue of a C++ factory-created
/// `std::shared_ptr<HakoSharedMemory>`).
///
/// Each handle owns its own id-keyed region map, mirroring the C++
/// `HakoSharedMemoryMmap::shared_memory_map_` **per-object** layout: two pro
/// objects (e.g. `HakoProData` and `HakoPduData`) mapping different ids
/// never evict each other's entries, which a shared global map would.
struct HakoShmInner {
    regions: Mutex<HashMap<i32, HakoSharedMemory>>,
}

/// Opaque handle type alias for the C declarations
/// (`typedef void hako_shm_handle;`).
pub type HakoShmHandle = std::ffi::c_void;

fn shm_inner(handle: *mut HakoShmHandle) -> Option<&'static HakoShmInner> {
    if handle.is_null() {
        return None;
    }
    // SAFETY: FFI contract — the pointer was produced by `hako_shm_open`
    // and not yet closed.
    Some(unsafe { &*(handle as *mut HakoShmInner) })
}

/// Open a new region handle. Mirrors C++
/// `hako_shared_memory_create(shm_type)` from the pro-layer factory (the
/// `shm_type` argument is dropped there: the Rust backend is mmap-only).
/// The returned pointer is only released by [`hako_shm_close`].
#[no_mangle]
pub extern "C" fn hako_shm_open() -> *mut HakoShmHandle {
    match ffi_catch(|| {
        Box::leak(Box::new(HakoShmInner {
            regions: Mutex::new(HashMap::new()),
        })) as *mut HakoShmInner as *mut HakoShmHandle
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_shm_open", p.as_ref());
            std::ptr::null_mut()
        }
    }
}

/// Close a region handle, unmapping every region it still owns (the backing
/// files stay on disk, exactly like C++ process teardown with a leaked
/// `shared_ptr`). Passing NULL or double-closing is undefined; the C++ side
/// manages this through `shared_ptr` lifetimes.
///
/// # Safety
/// `handle` must be NULL or a pointer returned by [`hako_shm_open`] that has
/// not been closed yet, with no other thread using it.
#[no_mangle]
pub unsafe extern "C" fn hako_shm_close(handle: *mut HakoShmHandle) {
    match ffi_catch(|| {
        if handle.is_null() {
            return;
        }
        // SAFETY: FFI contract — the handle is a live `hako_shm_open` result and
        // is not used afterwards; reclaiming the Box releases every mmap.
        drop(unsafe { Box::from_raw(handle as *mut HakoShmInner) });
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_shm_close", p.as_ref());
        }
    }
}

fn handle_regions(
    handle: *mut HakoShmHandle,
) -> Option<&'static Mutex<HashMap<i32, HakoSharedMemory>>> {
    shm_inner(handle).map(|inner| &inner.regions)
}

/// Create a shared-memory region of `size` payload bytes for `id` on this
/// handle. Mirrors C++ `shmp_->create_memory(id, size)`: grow-only backing
/// file, fresh meta header, flock-based semaphore allocated.
///
/// `shm_type` is accepted for call-site parity; the Rust backend is mmap-only.
/// Replaces (and unmaps) any region previously registered for `id` **on this
/// handle** — other handles are unaffected.
///
/// # Safety
/// `handle` must be NULL or a live [`hako_shm_open`] handle; `shm_type` must
/// be NULL or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_shm_create_memory(
    handle: *mut HakoShmHandle,
    shm_type: *const c_char,
    id: i32,
    size: usize,
) -> bool {
    match ffi_catch(|| {
        // SAFETY: FFI contract — `shm_type` is NULL or a valid C string.
        let _shm_type = unsafe { cstr_or(shm_type, "mmap") };
        let Some(regions) = handle_regions(handle) else {
            return false;
        };
        let mut regions = lock_slot(regions);
        let mut shmem = HakoSharedMemory::new();
        match shmem.create_memory(id, size) {
            Ok(_) => {
                regions.insert(id, shmem);
                true
            }
            Err(_) => false,
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_shm_create_memory", p.as_ref());
            false
        }
    }
}

/// Attach to an existing region on this handle and return its payload
/// pointer. Mirrors C++ `shmp_->load_memory(id, size)` including the
/// existing-key shortcut: when this handle already maps `id`, the current
/// payload pointer is returned without remapping (pointer stability across
/// repeated loads, as the C++ pro layer relies on).
/// Returns NULL when the segment cannot be opened or validated.
///
/// # Safety
/// `handle` must be NULL or a live [`hako_shm_open`] handle; `shm_type` must
/// be NULL or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_shm_load_memory(
    handle: *mut HakoShmHandle,
    shm_type: *const c_char,
    id: i32,
    size: usize,
) -> *mut u8 {
    match ffi_catch(|| {
        // SAFETY: FFI contract — `shm_type` is NULL or a valid C string.
        let _shm_type = unsafe { cstr_or(shm_type, "mmap") };
        let Some(regions) = handle_regions(handle) else {
            return std::ptr::null_mut();
        };
        let mut regions = lock_slot(regions);
        if let Some(shmem) = regions.get(&id) {
            return shmem.payload_ptr();
        }
        let mut shmem = HakoSharedMemory::new();
        match shmem.load_memory(id, size) {
            Ok(ptr) => {
                regions.insert(id, shmem);
                ptr
            }
            Err(_) => std::ptr::null_mut(),
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_shm_load_memory", p.as_ref());
            std::ptr::null_mut()
        }
    }
}

/// Acquire the flock-based master lock on `id` and return its payload
/// pointer. Mirrors C++ `shmp_->lock_memory(id)`. Returns NULL when the
/// handle does not map `id` (the C++ shim surfaces that as an error).
///
/// # Safety
/// `handle` must be NULL or a live [`hako_shm_open`] handle.
#[no_mangle]
pub unsafe extern "C" fn hako_shm_lock_memory(handle: *mut HakoShmHandle, id: i32) -> *mut u8 {
    match ffi_catch(|| {
        let Some(regions) = handle_regions(handle) else {
            return std::ptr::null_mut();
        };
        let mut regions = lock_slot(regions);
        match regions.get_mut(&id) {
            Some(shmem) => shmem.lock_memory(id),
            None => std::ptr::null_mut(),
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_shm_lock_memory", p.as_ref());
            std::ptr::null_mut()
        }
    }
}

/// Release the master lock on `id`. Mirrors C++ `shmp_->unlock_memory(id)`.
/// No-op when the handle does not map `id`.
///
/// # Safety
/// `handle` must be NULL or a live [`hako_shm_open`] handle.
#[no_mangle]
pub unsafe extern "C" fn hako_shm_unlock_memory(handle: *mut HakoShmHandle, id: i32) {
    match ffi_catch(|| {
        let Some(regions) = handle_regions(handle) else {
            return;
        };
        let mut regions = lock_slot(regions);
        if let Some(shmem) = regions.get_mut(&id) {
            shmem.unlock_memory(id);
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_shm_unlock_memory", p.as_ref());
        }
    }
}

/// Release the region registered for `id` on this handle: unmap the segment
/// and destroy its semaphore, **leaving the backing file on disk** — exactly
/// the C++ `destroy_memory` semantics (truncating would SIGBUS any other
/// process still holding the mapping). Returns `false` when the handle does
/// not map `id`.
///
/// # Safety
/// `handle` must be NULL or a live [`hako_shm_open`] handle.
#[no_mangle]
pub unsafe extern "C" fn hako_shm_destroy_memory(handle: *mut HakoShmHandle, id: i32) -> bool {
    match ffi_catch(|| {
        let Some(regions) = handle_regions(handle) else {
            return false;
        };
        let mut regions = lock_slot(regions);
        match regions.remove(&id) {
            Some(shmem) => {
                // C++ parity: unmap (drop) + `sem::flock::destroy(sem_id)`; the
                // backing file is intentionally left in place.
                hako_sem_flock::destroy(shmem.sem_id());
                drop(shmem);
                true
            }
            None => false,
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_shm_destroy_memory", p.as_ref());
            false
        }
    }
}

/// Semaphore id of the region registered for `id` on this handle, or -1
/// when unmapped. Mirrors C++ `shmp_->get_semid(id)`.
///
/// # Safety
/// `handle` must be NULL or a live [`hako_shm_open`] handle.
#[no_mangle]
pub unsafe extern "C" fn hako_shm_get_semid(handle: *mut HakoShmHandle, id: i32) -> i32 {
    match ffi_catch(|| {
        let Some(regions) = handle_regions(handle) else {
            return -1;
        };
        let regions = lock_slot(regions);
        match regions.get(&id) {
            Some(shmem) => shmem.sem_id(),
            None => -1,
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_shm_get_semid", p.as_ref());
            -1
        }
    }
}

/// Payload pointer of the region registered for `id` on this handle without
/// (re)mapping or locking, or NULL when unmapped. Lets the C++ shim compose
/// `lock_memory` from the outcome-returning `hako_sem_flock_master_lock`
/// (exception contract stays in C++) plus this pointer read.
///
/// # Safety
/// `handle` must be NULL or a live [`hako_shm_open`] handle.
#[no_mangle]
pub unsafe extern "C" fn hako_shm_payload_ptr(handle: *mut HakoShmHandle, id: i32) -> *mut u8 {
    match ffi_catch(|| {
        let Some(regions) = handle_regions(handle) else {
            return std::ptr::null_mut();
        };
        let regions = lock_slot(regions);
        match regions.get(&id) {
            Some(shmem) => shmem.payload_ptr(),
            None => std::ptr::null_mut(),
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_shm_payload_ptr", p.as_ref());
            std::ptr::null_mut()
        }
    }
}

// ============================================================================
// sem::flock (master lock) FFI surface
// ============================================================================

/// Outcome codes returned by [`hako_sem_flock_master_lock`] /
/// [`hako_sem_flock_master_unlock`]. The C++ shim maps these onto the C++
/// exception contract (`MasterLockStateError` on `HEALTH_FAILURE`,
/// `HakoFlockWaitError` on `WAIT_TIMEOUT` / `WAIT_INTERRUPTED`).
pub const HAKO_MASTER_LOCK_ACQUIRED: i32 = 0;
/// Bounded file-lock wait elapsed (throw `HakoFlockWaitError::Timeout`).
pub const HAKO_MASTER_LOCK_WAIT_TIMEOUT: i32 = 1;
/// Wait interrupted via an active wait scope (throw `HakoFlockWaitError::Interrupted`).
pub const HAKO_MASTER_LOCK_WAIT_INTERRUPTED: i32 = 2;
/// Lock health was not OK (throw `MasterLockStateError`); `out` describes it.
pub const HAKO_MASTER_LOCK_HEALTH_FAILURE: i32 = 3;

/// Flat `repr(C)` form of [`MasterLockInspection`] for the C++ boundary.
/// Mirrors the C++ `MasterLockInspection` struct minus the `std::string`
/// (flattened into a fixed buffer).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HakoMasterLockInspection {
    /// `MasterLockHealth` discriminant (0=OK, 1=ABORT, 2=UNKNOWN).
    pub health: i32,
    /// `MasterLockState` discriminant (0..3).
    pub state: i32,
    /// Raw master semaphore counter (1 = unlocked, 0 = locked).
    pub counter: i32,
    /// Owner pid (0 when unknown).
    pub owner_pid: i64,
    /// Owner start token (0 when unknown).
    pub owner_start_token: u64,
    /// Lock generation counter.
    pub generation: u64,
    /// `MasterLockUnknownCause` discriminant (0..6).
    pub unknown_cause: i32,
    /// Human-readable reason, NUL-terminated.
    pub reason: [std::ffi::c_char; 256],
}

fn fill_inspection(out: *mut HakoMasterLockInspection, value: &MasterLockInspection) {
    if out.is_null() {
        return;
    }
    // SAFETY: FFI contract — `out` is NULL or a writable
    // `HakoMasterLockInspection`. One guarded reference is taken here so the
    // raw pointer is dereferenced exactly once; every field write below goes
    // through it.
    let out = unsafe { &mut *out };
    let reason = &mut out.reason;
    for slot in reason.iter_mut() {
        *slot = 0;
    }
    let bytes = value.reason.as_bytes();
    let n = bytes.len().min(reason.len() - 1);
    for (dst, src) in reason.iter_mut().zip(bytes[..n].iter().copied()) {
        *dst = src as std::ffi::c_char;
    }
    reason[n] = 0;
    out.health = value.health as i32;
    out.state = value.state as i32;
    out.counter = value.counter;
    out.owner_pid = value.owner_pid;
    out.owner_start_token = value.owner_start_token;
    out.generation = value.generation;
    out.unknown_cause = value.unknown_cause as i32;
}

fn outcome_code(attempt: &hako_sem_flock::MasterLockAttempt) -> i32 {
    match attempt.outcome {
        MasterLockOutcome::Acquired => HAKO_MASTER_LOCK_ACQUIRED,
        MasterLockOutcome::WaitTimeout => HAKO_MASTER_LOCK_WAIT_TIMEOUT,
        MasterLockOutcome::WaitInterrupted => HAKO_MASTER_LOCK_WAIT_INTERRUPTED,
        MasterLockOutcome::HealthFailure => HAKO_MASTER_LOCK_HEALTH_FAILURE,
    }
}

/// Create/open the process flock. Mirrors C++ `sem::flock::create(key)`;
/// returns `key` on success, -1 on failure.
#[no_mangle]
pub extern "C" fn hako_sem_flock_create(key: i32) -> i32 {
    match ffi_catch(|| hako_sem_flock::create(key)) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_sem_flock_create", p.as_ref());
            -1
        }
    }
}

/// Close the process flock handle (the backing file is left on disk).
/// Mirrors C++ `sem::flock::destroy(sem_id)`.
#[no_mangle]
pub extern "C" fn hako_sem_flock_destroy(sem_id: i32) {
    match ffi_catch(|| {
        hako_sem_flock::destroy(sem_id);
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_sem_flock_destroy", p.as_ref());
        }
    }
}

/// Acquire the master lock without raising. Mirrors C++ `master_lock(sem_id)`
/// but returns [`HAKO_MASTER_LOCK_ACQUIRED`] or a failure code instead of
/// throwing; on `HEALTH_FAILURE`, `out` receives the failing inspection.
///
/// # Safety
/// `out` must be NULL or a writable [`HakoMasterLockInspection`].
#[no_mangle]
pub unsafe extern "C" fn hako_sem_flock_master_lock(
    sem_id: i32,
    out: *mut HakoMasterLockInspection,
) -> i32 {
    match ffi_catch(|| {
        if !out.is_null() {
            // SAFETY: FFI contract — `out` is writable.
            unsafe { std::ptr::write(out, std::mem::zeroed()) };
        }
        let attempt = hako_sem_flock::master_lock_core(sem_id);
        let code = outcome_code(&attempt);
        if let Some(inspection) = &attempt.inspection {
            fill_inspection(out, inspection);
        }
        code
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_sem_flock_master_lock", p.as_ref());
            HAKO_MASTER_LOCK_HEALTH_FAILURE
        }
    }
}

/// Release the master lock without raising. Mirrors C++ `master_unlock(sem_id)`;
/// same return contract as [`hako_sem_flock_master_lock`].
///
/// # Safety
/// `out` must be NULL or a writable [`HakoMasterLockInspection`].
#[no_mangle]
pub unsafe extern "C" fn hako_sem_flock_master_unlock(
    sem_id: i32,
    out: *mut HakoMasterLockInspection,
) -> i32 {
    match ffi_catch(|| {
        if !out.is_null() {
            // SAFETY: FFI contract — `out` is writable.
            unsafe { std::ptr::write(out, std::mem::zeroed()) };
        }
        let attempt = hako_sem_flock::master_unlock_core(sem_id);
        let code = outcome_code(&attempt);
        if let Some(inspection) = &attempt.inspection {
            fill_inspection(out, inspection);
        }
        code
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_sem_flock_master_unlock", p.as_ref());
            HAKO_MASTER_LOCK_HEALTH_FAILURE
        }
    }
}

/// Inspect the master lock without taking it. Mirrors C++
/// `inspect_master_lock(timeout_ms, force_wait)`; `out` receives the flat
/// snapshot (zeroed when `out` is NULL).
///
/// # Safety
/// `out` must be NULL or a writable [`HakoMasterLockInspection`].
#[no_mangle]
pub unsafe extern "C" fn hako_sem_flock_inspect(
    timeout_ms: u32,
    force_wait: bool,
    out: *mut HakoMasterLockInspection,
) {
    match ffi_catch(|| {
        if !out.is_null() {
            // SAFETY: FFI contract — `out` is writable.
            unsafe { std::ptr::write(out, std::mem::zeroed()) };
        }
        let value = hako_sem_flock::inspect_master_lock(timeout_ms, force_wait);
        fill_inspection(out, &value);
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_sem_flock_inspect", p.as_ref());
        }
    }
}

/// `MasterLockHealth` name ("OK" / "ABORT" / "UNKNOWN"). Mirrors C++
/// `master_lock_health_name`. The returned pointer is a static string.
#[no_mangle]
pub extern "C" fn hako_sem_flock_health_name(health: i32) -> *const c_char {
    match ffi_catch(|| {
        let name = match health {
            0 => c"OK",
            1 => c"ABORT",
            _ => c"UNKNOWN",
        };
        name.as_ptr()
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_sem_flock_health_name", p.as_ref());
            c"UNKNOWN".as_ptr()
        }
    }
}

/// `MasterLockState` name. Mirrors C++ `master_lock_state_name`. The returned
/// pointer is a static string.
#[no_mangle]
pub extern "C" fn hako_sem_flock_state_name(state: i32) -> *const c_char {
    match ffi_catch(|| {
        let name = match state {
            0 => c"UNLOCKED",
            1 => c"ACQUIRING",
            2 => c"LOCKED",
            3 => c"RELEASING",
            _ => c"INVALID",
        };
        name.as_ptr()
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_sem_flock_state_name", p.as_ref());
            c"INVALID".as_ptr()
        }
    }
}

/// `MasterLockUnknownCause` name. Mirrors C++
/// `master_lock_unknown_cause_name`. The returned pointer is a static string.
#[no_mangle]
pub extern "C" fn hako_sem_flock_unknown_cause_name(cause: i32) -> *const c_char {
    match ffi_catch(|| {
        let name = match cause {
            0 => c"NONE",
            1 => c"IDENTITY",
            2 => c"FORMAT",
            3 => c"CORRUPT",
            4 => c"UNSUPPORTED",
            5 => c"CONTENTION",
            _ => c"SYSTEM",
        };
        name.as_ptr()
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_sem_flock_unknown_cause_name", p.as_ref());
            c"SYSTEM".as_ptr()
        }
    }
}

// ============================================================================
// Bounded file-lock wait scope FFI
// ============================================================================

/// Enable a bounded file-lock wait on the calling thread for the duration of
/// a C++ `HakoFlockWaitScope`. `interrupted` is a non-owning pointer to a
/// caller-owned counter (C `volatile sig_atomic_t*`, NULL = none) that must
/// outlive the scope. Matches the nested RAII behaviour of the C++ scope.
///
/// # Safety
/// `interrupted` must be NULL or point to an `int` valid until the matching
/// [`hako_flock_wait_scope_pop`] call on the same thread.
#[no_mangle]
pub unsafe extern "C" fn hako_flock_wait_scope_push(timeout_ms: u32, interrupted: *mut i32) {
    match ffi_catch(|| {
        hako_flock_wait::hako_flock_wait_push(timeout_ms, interrupted);
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_flock_wait_scope_push", p.as_ref());
        }
    }
}

/// Restore the wait state saved by the matching push. Unmatched pops are no-ops.
#[no_mangle]
pub extern "C" fn hako_flock_wait_scope_pop() {
    match ffi_catch(|| {
        hako_flock_wait::hako_flock_wait_pop();
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_flock_wait_scope_pop", p.as_ref());
        }
    }
}

// ============================================================================
// Advisory file lock (flock) FFI surface
// ============================================================================
//
// Replaces the hand-written C++ `hako_flock.{hpp,cpp}` (posix `flock(2)` /
// win `LockFileEx`). The Rust core already owned a faithful port of that
// logic (`hako::utils::hako_share::r#impl::hako_flock`), and the C++ copies
// were duplicates drifting from it. The lock substrate is `std::fs::File`
// locking, so the same binary serves every platform and every language.
//
// The object is exposed as an *opaque handle* (same idiom as
// [`hako_shm_handle`]): only [`hako_flock_create`] / [`hako_flock_open`]
// produce one and only [`hako_flock_destroy`] releases it. Bounded waits keep
// working unchanged because a live [`hako_flock_wait_scope_push`] scope on
// the calling thread is honoured by the Rust acquire loop.

/// Opaque handle type alias for the C declarations
/// (`typedef void hako_flock_handle;`).
pub type HakoFlockHandle = c_void;

/// [`hako_flock_acquire`] outcome: the lock is held.
pub const HAKO_FLOCK_ACQUIRED: i32 = 0;
/// [`hako_flock_acquire`] outcome: the bounded wait timed out.
pub const HAKO_FLOCK_WAIT_TIMEOUT: i32 = 1;
/// [`hako_flock_acquire`] outcome: the wait was interrupted via a wait scope.
pub const HAKO_FLOCK_WAIT_INTERRUPTED: i32 = 2;
/// [`hako_flock_acquire`] outcome: a system-level lock error (see `hako_last_error_*`).
pub const HAKO_FLOCK_SYSTEM_ERROR: i32 = 3;

fn flock_handle(handle: *mut HakoFlockHandle) -> Option<&'static mut HakoFlockObject> {
    if handle.is_null() {
        return None;
    }
    // SAFETY: FFI contract — the pointer was produced by `hako_flock_create`/
    // `hako_flock_open` and not yet destroyed, and the caller serialises use.
    Some(unsafe { &mut *(handle as *mut HakoFlockObject) })
}

/// Create (or open, when it exists) a lock file sized `create_size` bytes.
/// `create_size == 0` uses the historical default
/// (`sizeof(int) * HAKO_CONFIG_MAX_SEM`). Returns NULL on failure
/// (diagnostic on stderr, mirroring the C++ reference).
///
/// # Safety
/// `filepath` must be a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_flock_create(filepath: *const c_char, create_size: usize) -> *mut HakoFlockHandle {
    match ffi_catch(|| {
        // SAFETY: FFI contract — `filepath` is a valid C string.
        let path = unsafe { CStr::from_ptr(filepath) }.to_string_lossy();
        let obj = if create_size == 0 {
            hako_flock::create(&path)
        } else {
            hako_flock::create_with_size(&path, create_size)
        };
        match obj {
            Some(obj) => Box::into_raw(Box::new(obj)) as *mut HakoFlockHandle,
            None => std::ptr::null_mut(),
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_flock_create", p.as_ref());
            std::ptr::null_mut()
        }
    }
}

/// Open an existing lock file without creating it. NULL when absent.
///
/// # Safety
/// `filepath` must be a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn hako_flock_open(filepath: *const c_char) -> *mut HakoFlockHandle {
    match ffi_catch(|| {
        // SAFETY: FFI contract — `filepath` is a valid C string.
        let path = unsafe { CStr::from_ptr(filepath) }.to_string_lossy();
        match hako_flock::open(&path) {
            Some(obj) => Box::into_raw(Box::new(obj)) as *mut HakoFlockHandle,
            None => std::ptr::null_mut(),
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_flock_open", p.as_ref());
            std::ptr::null_mut()
        }
    }
}

/// Acquire the lock (nesting-aware). Blocks unless a bounded-wait scope is
/// active on this thread. Returns a [`HAKO_FLOCK_ACQUIRED`]..
/// [`HAKO_FLOCK_SYSTEM_ERROR`] outcome; on non-zero the C++/Python/Node
/// wrapper raises the corresponding error using `hako_last_error_message`.
///
/// # Safety
/// `handle` must be a live [`hako_flock_create`] / [`hako_flock_open`] handle.
#[no_mangle]
pub unsafe extern "C" fn hako_flock_acquire(handle: *mut HakoFlockHandle) -> i32 {
    match ffi_catch(|| {
        let Some(obj) = flock_handle(handle) else {
            set_last_error(HAKO_FLOCK_SYSTEM_ERROR, "hako_flock_acquire: null handle");
            return HAKO_FLOCK_SYSTEM_ERROR;
        };
        match obj.acquire() {
            Ok(()) => {
                clear_last_error();
                HAKO_FLOCK_ACQUIRED
            }
            Err(err) => {
                let outcome = match err.error_type() {
                    HakoFlockWaitErrorType::Timeout => HAKO_FLOCK_WAIT_TIMEOUT,
                    HakoFlockWaitErrorType::Interrupted => HAKO_FLOCK_WAIT_INTERRUPTED,
                    HakoFlockWaitErrorType::SystemError => HAKO_FLOCK_SYSTEM_ERROR,
                };
                set_last_error(outcome, &err.to_string());
                outcome
            }
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_flock_acquire", p.as_ref());
            HAKO_FLOCK_SYSTEM_ERROR
        }
    }
}

/// Release one nesting level; unlocks when the depth reaches zero.
///
/// # Safety
/// `handle` must be a live flock handle.
#[no_mangle]
pub unsafe extern "C" fn hako_flock_release(handle: *mut HakoFlockHandle) {
    match ffi_catch(|| {
        if let Some(obj) = flock_handle(handle) {
            obj.release();
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_flock_release", p.as_ref());
        }
    }
}

/// Destroy a lock handle (releases the lock and frees the object). The
/// handle must not be used afterwards. NULL is a no-op.
///
/// # Safety
/// `handle` must be NULL or a live flock handle with no further use.
#[no_mangle]
pub unsafe extern "C" fn hako_flock_destroy(handle: *mut HakoFlockHandle) {
    match ffi_catch(|| {
        if handle.is_null() {
            return;
        }
        // SAFETY: FFI contract — the handle came from create/open, is live,
        // and is not reused after this call.
        drop(unsafe { Box::from_raw(handle as *mut HakoFlockObject) });
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_flock_destroy", p.as_ref());
        }
    }
}

// ============================================================================
// Clock FFI surface
// ============================================================================
//
// Replaces the hand-written `utils/hako_clock.hpp` (static inline
// `clock_gettime` / `QueryPerformanceCounter`). The Rust core owns the
// identical wall-clock-microsecond semantics (`hako::utils::hako_clock`).

/// Current wall-clock time in microseconds since the epoch
/// (mirrors the C++ `hako_get_clock`).
#[no_mangle]
pub extern "C" fn hako_clock_now_usec() -> i64 {
    match ffi_catch(hako_clock::hako_get_clock) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_clock_now_usec", p.as_ref());
            0
        }
    }
}

/// `true` when `check_time + timeout_usec` has elapsed (mirrors the C++
/// `hako_clock_is_timeout`).
#[no_mangle]
pub extern "C" fn hako_clock_is_timeout_usec(check_time: i64, timeout_usec: i64) -> bool {
    match ffi_catch(|| hako_clock::hako_clock_is_timeout(check_time, timeout_usec)) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_clock_is_timeout_usec", p.as_ref());
            false
        }
    }
}

// ============================================================================
// Fixed-string conversion FFI surface
// ============================================================================
//
// Replaces the hand-written `utils/hako_string.{hpp,cpp}`. The shared-memory
// `HakoFixedStringType` layout (u32 len + NUL-terminated buffer) is owned by
// the Rust core, so the converters live here too and cross the boundary as
// plain pointers.

/// Copy the `len` bytes of the fixed string `src` into `dst` as a
/// NUL-terminated UTF-8 string. `src` is an opaque pointer to a
/// `HakoFixedStringType` (layout in the generated `hako_abi_types.hpp`) —
/// opaque so this header never redefines the shared-memory struct.
/// Returns the number of bytes written (excluding the terminator), or `-1`
/// when `dst_len` is too small / arguments are invalid.
///
/// # Safety
/// `src` must be NULL or a live `HakoFixedStringType`; `dst` must have room
/// for `dst_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_fixed_to_utf8(
    src: *const c_void,
    dst: *mut c_char,
    dst_len: usize,
) -> i32 {
    match ffi_catch(|| {
        if src.is_null() || dst.is_null() || dst_len == 0 {
            return -1;
        }
        // SAFETY: FFI contract — `src` is a live fixed string.
        let text = hako_string::hako_fixed2string(unsafe { &*(src as *const HakoFixedStringType) });
        let bytes = text.as_bytes();
        if bytes.len() + 1 > dst_len {
            return -1;
        }
        // SAFETY: FFI contract — `dst` has room for `dst_len` bytes and
        // bytes.len() + 1 <= dst_len.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, dst, bytes.len());
            *dst.add(bytes.len()) = 0;
        }
        bytes.len() as i32
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_fixed_to_utf8", p.as_ref());
            -1
        }
    }
}

/// Copy the NUL-terminated UTF-8 string `src` into the fixed string `dst`
/// (opaque pointer to a `HakoFixedStringType`, see [`hako_fixed_to_utf8`]).
/// Returns `false` (and records `hako_last_error_*`) when `src` is longer
/// than `HAKO_FIXED_STRLEN_MAX` — the C++ version asserted instead.
///
/// # Safety
/// `src` must be a valid NUL-terminated C string; `dst` NULL or a writable
/// fixed string.
#[no_mangle]
pub unsafe extern "C" fn hako_utf8_to_fixed(src: *const c_char, dst: *mut c_void) -> bool {
    match ffi_catch(|| {
        if src.is_null() || dst.is_null() {
            set_last_error(-1, "hako_utf8_to_fixed: null argument");
            return false;
        }
        // SAFETY: FFI contract — `src` is a valid C string.
        let text = unsafe { CStr::from_ptr(src) }.to_string_lossy();
        // SAFETY: FFI contract — `dst` is a writable fixed string.
        match hako_string::hako_string2fixed(&text, unsafe { &mut *(dst as *mut HakoFixedStringType) }) {
            Ok(()) => {
                clear_last_error();
                true
            }
            Err(err) => {
                set_last_error(-1, &err);
                false
            }
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_utf8_to_fixed", p.as_ref());
            false
        }
    }
}

// ============================================================================
// Runtime-config path FFI surface
// ============================================================================
//
// Replaces the resolution half of the hand-written
// `utils/hako_config_loader.hpp`. The Rust core resolves the runtime config
// (`HAKO_CONFIG_PATH`, then `~/.hakoniwa/cpp_core_config.json`, then the
// system default) exactly once — the C++ pro layer reads the *resolved
// values* through these accessors instead of re-implementing the lookup.
// The `HakoConfigType` json struct is kept C++-side only where hako-cmd
// indexes arbitrary keys.

/// Copy the resolved `core_mmap_path` (expanded `~`, trailing separators
/// trimmed, directory created) into `buf`. Returns `true` on success;
/// `false` with a diagnostic in `hako_last_error_message` when the config
/// is missing/incomplete (mirrors the C++ `hako_core_mmap_path(path, reason)`
/// fail-stop contract).
///
/// # Safety
/// `buf` must have room for `buf_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_config_get_core_mmap_path(buf: *mut c_char, buf_len: usize) -> bool {
    match ffi_catch(|| {
        if buf.is_null() || buf_len == 0 {
            set_last_error(-1, "hako_config_get_core_mmap_path: null buffer");
            return false;
        }
        match hako_config_loader::core_mmap_path() {
            Ok(path) => {
                let bytes = path.as_bytes();
                if bytes.len() + 1 > buf_len {
                    set_last_error(-1, "hako_config_get_core_mmap_path: buffer too small");
                    return false;
                }
                // SAFETY: FFI contract — `buf` has room for `buf_len` bytes.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, buf, bytes.len());
                    *buf.add(bytes.len()) = 0;
                }
                clear_last_error();
                true
            }
            Err(reason) => {
                set_last_error(-1, &reason);
                false
            }
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_config_get_core_mmap_path", p.as_ref());
            false
        }
    }
}

/// Copy the resolved default config file path (platform-dependent, mirrors
/// the C++ `hako_config_default_path`) into `buf`. Returns the string length
/// or `-1` on invalid arguments.
///
/// # Safety
/// `buf` must have room for `buf_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_config_get_default_path(buf: *mut c_char, buf_len: usize) -> i32 {
    match ffi_catch(|| {
        if buf.is_null() || buf_len == 0 {
            return -1;
        }
        let path = crate::config::config_default_path();
        let bytes = path.as_bytes();
        if bytes.len() + 1 > buf_len {
            return -1;
        }
        // SAFETY: FFI contract — `buf` has room for `buf_len` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, buf, bytes.len());
            *buf.add(bytes.len()) = 0;
        }
        bytes.len() as i32
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_config_get_default_path", p.as_ref());
            -1
        }
    }
}

/// `true` when the runtime config file was found and parsed — the C++
/// `config.param != nullptr` check (`hako_config_load` + json null test).
#[no_mangle]
pub extern "C" fn hako_config_is_loaded() -> bool {
    match ffi_catch(|| match hako_config_loader::hako_config_load() {
        Ok(config) => config.param.is_some(),
        Err(_) => false,
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_config_is_loaded", p.as_ref());
            false
        }
    }
}

/// Copy the configured `shm_type` string (default `"mmap"` when absent —
/// the C++ `config.param["shm_type"]` read, whose json `null` converted to
/// the `"shm"` default downstream) into `buf`. Returns `true` on success.
///
/// # Safety
/// `buf` must have room for `buf_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_config_get_shm_type(buf: *mut c_char, buf_len: usize) -> bool {
    match ffi_catch(|| {
        if buf.is_null() || buf_len == 0 {
            set_last_error(-1, "hako_config_get_shm_type: null buffer");
            return false;
        }
        let value = hako_config_loader::hako_config_load()
            .ok()
            .and_then(|config| config.param)
            .as_ref()
            .and_then(|param| param.get("shm_type"))
            .and_then(|v| v.as_str())
            .unwrap_or("mmap")
            .to_string();
        let bytes = value.as_bytes();
        if bytes.len() + 1 > buf_len {
            set_last_error(-1, "hako_config_get_shm_type: buffer too small");
            return false;
        }
        // SAFETY: FFI contract — `buf` has room for `buf_len` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, buf, bytes.len());
            *buf.add(bytes.len()) = 0;
        }
        clear_last_error();
        true
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_config_get_shm_type", p.as_ref());
            false
        }
    }
}

/// Read the configured `asset_timeout_usec` (integer key) into `out`.
/// Returns `false` when the key is missing or not a number — exactly the
/// C++ `contains("asset_timeout_usec") && is_number()` guard.
///
/// # Safety
/// `out` must be NULL or a writable `int64_t`.
#[no_mangle]
pub unsafe extern "C" fn hako_config_get_asset_timeout_usec(out: *mut i64) -> bool {
    match ffi_catch(|| {
        let value = hako_config_loader::hako_config_load()
            .ok()
            .and_then(|config| config.param)
            .as_ref()
            .and_then(|param| param.get("asset_timeout_usec"))
            .and_then(|v| v.as_i64());
        match value {
            Some(v) => {
                if !out.is_null() {
                    // SAFETY: FFI contract — `out` is a writable int64.
                    unsafe { *out = v };
                }
                clear_last_error();
                true
            }
            None => false,
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_config_get_asset_timeout_usec", p.as_ref());
            false
        }
    }
}

/// Copy the raw `core_mmap_path` config value (expanded `~`, *without*
/// directory creation or trimming) into `buf` — the C++
/// `expand_user_path(config.param["core_mmap_path"])` composition used by the
/// hako-cmd diagnostics. Returns `true` on success.
///
/// # Safety
/// `buf` must have room for `buf_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_config_get_raw_mmap_path(buf: *mut c_char, buf_len: usize) -> bool {
    match ffi_catch(|| {
        if buf.is_null() || buf_len == 0 {
            set_last_error(-1, "hako_config_get_raw_mmap_path: null buffer");
            return false;
        }
        let value = (|| -> Result<Option<String>, String> {
            let config = hako_config_loader::hako_config_load()?;
            let Some(param) = config.param else {
                return Ok(None);
            };
            let raw = param
                .get("core_mmap_path")
                .and_then(|v| v.as_str())
                .filter(|v| !v.trim().is_empty())
                .map(hako_config_loader::expand_user_path);
            Ok(raw)
        })();
        match value {
            Ok(Some(path)) => {
                let bytes = path.as_bytes();
                if bytes.len() + 1 > buf_len {
                    set_last_error(-1, "hako_config_get_raw_mmap_path: buffer too small");
                    return false;
                }
                // SAFETY: FFI contract — `buf` has room for `buf_len` bytes.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, buf, bytes.len());
                    *buf.add(bytes.len()) = 0;
                }
                clear_last_error();
                true
            }
            Ok(None) => {
                set_last_error(-1, "hakoniwa core config has no string core_mmap_path key");
                false
            }
            Err(err) => {
                set_last_error(-1, &err);
                false
            }
        }
    }) {
        Ok(v) => v,
        Err(p) => {
            ffi_panic_log("hako_config_get_raw_mmap_path", p.as_ref());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::hako_error_ffi::{hako_last_error_code, hako_last_error_message};
    use crate::data::hako_pdu_hooks::{fire_on_pdu_data_load, hako_register_pdu_load_hook};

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
        assert!(unsafe { hako_master_create(std::ptr::null()) });
        // Second init is a no-op success (C++ nullptr guard parity).
        // SAFETY: as above.
        assert!(unsafe { hako_master_create(std::ptr::null()) });

        let shm_type = hako_master_get_shm_type();
        assert!(!shm_type.is_null());
        // SAFETY: the FFI returned a valid C string.
        assert_eq!(
            unsafe { CStr::from_ptr(shm_type) }.to_str().unwrap(),
            "mmap"
        );

        let pid = hako_master_get_master_pid();
        assert_eq!(pid, std::process::id());

        let timep = hako_master_ref_time() as *mut HakoTimeSetType;
        assert!(!timep.is_null());
        // SAFETY: the pointer targets the mapped time struct; single-threaded
        // under the test serialisation lock.
        unsafe {
            (*timep).delta = 12345;
            assert_eq!((*timep).delta, 12345);
        }

        assert!(!hako_master_is_locked());
        hako_master_lock();
        assert!(hako_master_is_locked());
        hako_master_unlock();
        assert!(!hako_master_is_locked());

        // add_log must not panic while unlocked, and must be discarded (not
        // corrupt the queue) while locked.
        let msg = CString::new("ffi smoke log").unwrap();
        let lvl = CString::new("INFO").unwrap();
        // SAFETY: valid C strings / NULL.
        unsafe {
            hako_master_add_log(
                lvl.as_ptr(),
                std::ptr::null(),
                1,
                std::ptr::null(),
                msg.as_ptr(),
            );
        }
        hako_master_lock();
        // SAFETY: valid C strings / NULL.
        unsafe {
            hako_master_add_log(
                lvl.as_ptr(),
                std::ptr::null(),
                2,
                std::ptr::null(),
                msg.as_ptr(),
            );
        }
        hako_master_unlock();

        hako_master_destroy();
        assert!(hako_master_get_shm_type().is_null());
        assert_eq!(hako_master_get_master_pid(), 0);
        assert!(hako_master_ref_time().is_null());
    }

    #[test]
    fn region_create_load_destroy_roundtrip() {
        let _serial = master_test_lock();
        let _cfg = TestConfig::new();
        let id = unique_id() + 7;
        let size = 4096usize;

        let handle = hako_shm_open();
        assert!(!handle.is_null());

        // SAFETY: handle is live, NULL shm_type defaults to "mmap".
        assert!(unsafe { hako_shm_create_memory(handle, std::ptr::null(), id, size) });
        // SAFETY: as above.
        let p1 = unsafe { hako_shm_load_memory(handle, std::ptr::null(), id, size) };
        assert!(!p1.is_null());
        // The payload is writable and visible through a second mapping.
        // SAFETY: p1 points at `size` bytes of the mapped payload.
        unsafe { std::ptr::write_bytes(p1, 0xAB, size) };
        // Re-loading on the same handle reuses the existing mapping (C++
        // `load_memory` key shortcut): the pointer is stable.
        // SAFETY: as above.
        let p2 = unsafe { hako_shm_load_memory(handle, std::ptr::null(), id, size) };
        assert_eq!(p1, p2);
        // SAFETY: p2 points at the mapped payload.
        assert_eq!(unsafe { *p2 }, 0xAB);

        // The region's semaphore exists (create stamps it).
        // SAFETY: as above.
        assert_ne!(unsafe { hako_shm_get_semid(handle, id) }, -1);

        // Lock/unlock round-trip through the handle (flock-based master lock).
        // SAFETY: as above.
        assert_eq!(unsafe { hako_shm_lock_memory(handle, id) }, p1);
        // SAFETY: as above.
        unsafe { hako_shm_unlock_memory(handle, id) };

        assert!(unsafe { hako_shm_destroy_memory(handle, id) });
        // Destroying twice reports false (no region registered on this handle).
        assert!(unsafe { !hako_shm_destroy_memory(handle, id) });
        // C++ parity: destroy unmaps but leaves the backing file on disk, so
        // a fresh load succeeds again.
        // SAFETY: as above.
        assert!(!unsafe { hako_shm_load_memory(handle, std::ptr::null(), id, size) }.is_null());

        // SAFETY: handle is live and unused afterwards.
        unsafe { hako_shm_close(handle) };
    }

    /// Two handles must not interfere: the C++ pro layer gives every owner
    /// (`HakoProData`, `HakoPduData`, …) its own `shared_ptr` backend with a
    /// per-object region map, so destroying a region on one handle leaves the
    /// other handle's mapping (and live payload pointer) intact.
    #[test]
    fn region_handles_are_isolated() {
        let _serial = master_test_lock();
        let _cfg = TestConfig::new();
        let id = unique_id() + 11;
        let size = 1024usize;

        let a = hako_shm_open();
        let b = hako_shm_open();
        // SAFETY: handles are live.
        assert!(unsafe { hako_shm_create_memory(a, std::ptr::null(), id, size) });
        // SAFETY: as above.
        let pa = unsafe { hako_shm_load_memory(a, std::ptr::null(), id, size) };
        assert!(!pa.is_null());
        unsafe { std::ptr::write_bytes(pa, 0xCD, size) };

        // B attaches to the same backing file independently.
        // SAFETY: as above.
        let pb = unsafe { hako_shm_load_memory(b, std::ptr::null(), id, size) };
        assert!(!pb.is_null());
        assert_ne!(pa, pb, "independent handles map independently");
        // SAFETY: pb points at the shared backing file's payload.
        assert_eq!(unsafe { *pb }, 0xCD);

        // Destroying on A must not evict B's entry.
        assert!(unsafe { hako_shm_destroy_memory(a, id) });
        // SAFETY: as above.
        assert_ne!(
            unsafe { hako_shm_get_semid(b, id) },
            -1,
            "B keeps its mapping"
        );
        // B's payload pointer is still valid and readable.
        // SAFETY: pb is still mapped through B.
        assert_eq!(unsafe { *pb }, 0xCD);
        // B can destroy its own entry.
        assert!(unsafe { hako_shm_destroy_memory(b, id) });

        // SAFETY: handles are live and unused afterwards.
        unsafe {
            hako_shm_close(a);
            hako_shm_close(b);
        }
    }

    /// ABI guard for [`HakoMasterLockInspection`]: the C header
    /// (cbindgen-generated `hako_core.h`) mirrors this layout, so pin the
    /// size and field offsets exactly. Keep in sync with the C `offsetof`
    /// check in the pro build.
    #[test]
    fn master_lock_inspection_abi_layout() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<HakoMasterLockInspection>(), 304);
        assert_eq!(offset_of!(HakoMasterLockInspection, health), 0);
        assert_eq!(offset_of!(HakoMasterLockInspection, state), 4);
        assert_eq!(offset_of!(HakoMasterLockInspection, counter), 8);
        assert_eq!(offset_of!(HakoMasterLockInspection, owner_pid), 16);
        assert_eq!(offset_of!(HakoMasterLockInspection, owner_start_token), 24);
        assert_eq!(offset_of!(HakoMasterLockInspection, generation), 32);
        assert_eq!(offset_of!(HakoMasterLockInspection, unknown_cause), 40);
        assert_eq!(offset_of!(HakoMasterLockInspection, reason), 44);
    }

    #[test]
    fn master_lock_ffi_acquire_release() {
        let _serial = master_test_lock();
        let _cfg = TestConfig::new();

        // Create the flock via the FFI, mirroring the C++ recovery tests.
        assert_eq!(hako_sem_flock_create(0x00FF), 0x00FF);

        let mut out = std::mem::MaybeUninit::<HakoMasterLockInspection>::zeroed();
        // SAFETY: out is a writable inspection struct.
        let code = unsafe { hako_sem_flock_master_lock(0x00FF, out.as_mut_ptr()) };
        assert_eq!(code, HAKO_MASTER_LOCK_ACQUIRED);

        // While held, inspection reports the lock as Locked with this pid.
        // SAFETY: out is a writable inspection struct.
        unsafe { hako_sem_flock_inspect(0, false, out.as_mut_ptr()) };
        // SAFETY: out was initialised by inspect.
        let value = unsafe { out.assume_init() };
        assert_eq!(value.health, 0 /* OK */);
        assert_eq!(value.state, 2 /* LOCKED */);
        assert_eq!(value.counter, 0);
        assert_eq!(value.owner_pid, std::process::id() as i64);

        // SAFETY: out is a writable inspection struct.
        let code = unsafe { hako_sem_flock_master_unlock(0x00FF, out.as_mut_ptr()) };
        assert_eq!(code, HAKO_MASTER_LOCK_ACQUIRED);

        hako_sem_flock_destroy(0x00FF);
    }

    #[test]
    fn wait_scope_push_pop_bounds_lock() {
        let _serial = master_test_lock();
        let _cfg = TestConfig::new();
        assert_eq!(hako_sem_flock_create(0x00FF), 0x00FF);

        // Hold the master lock, then bound-wait on it from the same thread.
        // The logical master lock is not re-entrant, so the loop can only
        // end via the pushed scope's timeout — deterministically.
        let mut out = std::mem::MaybeUninit::<HakoMasterLockInspection>::zeroed();
        // SAFETY: out is writable.
        assert_eq!(
            unsafe { hako_sem_flock_master_lock(0x00FF, std::ptr::null_mut()) },
            HAKO_MASTER_LOCK_ACQUIRED
        );

        let interrupted = 0i32;
        // SAFETY: interrupted outlives the pushed scope and nothing writes
        // through it; the scope is popped before this block ends.
        unsafe {
            hako_flock_wait_scope_push(50, &interrupted as *const i32 as *mut i32);
            let code = hako_sem_flock_master_lock(0x00FF, out.as_mut_ptr());
            hako_flock_wait_scope_pop();
            assert_eq!(code, HAKO_MASTER_LOCK_WAIT_TIMEOUT);
            hako_sem_flock_master_unlock(0x00FF, std::ptr::null_mut());
        }
        // After pop, waits are unbounded again (default state restored).
        assert!(!hako_flock_wait::hako_flock_wait_is_enabled());

        hako_sem_flock_destroy(0x00FF);
    }

    #[test]
    fn pdu_load_hook_register_fire_clear() {
        let _serial = master_test_lock();
        let before = LOAD_HOOK_COUNT.load(std::sync::atomic::Ordering::SeqCst);

        hako_register_pdu_load_hook(Some(count_load_hook));
        fire_on_pdu_data_load();
        assert_eq!(
            LOAD_HOOK_COUNT.load(std::sync::atomic::Ordering::SeqCst),
            before + 1
        );

        hako_register_pdu_load_hook(None);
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
        hako_trigger_pdu_data_load();
    }

    #[test]
    fn pdu_channel_and_state_ffi_roundtrip() {
        let _serial = master_test_lock();
        let _cfg = TestConfig::new();

        // SAFETY: NULL shm_type is allowed (defaults to "mmap").
        assert!(unsafe { hako_master_create(std::ptr::null()) });

        let robo = CString::new("ffi-robot").unwrap();
        // Fresh master: no channels, no assets, state Stopped (zeroed).
        assert!(!hako_pdu_is_created());
        // SAFETY: valid C string.
        assert_eq!(unsafe { hako_pdu_get_channel(robo.as_ptr(), 7) }, -1);
        // SAFETY: valid C string.
        assert_eq!(
            unsafe { hako_master_get_asset_id_nolock(robo.as_ptr()) },
            -1
        );
        assert_eq!(hako_master_ref_state_nolock(), 0);

        // Register a logical channel and resolve it back.
        // SAFETY: valid C string.
        assert!(unsafe { hako_pdu_create_lchannel(robo.as_ptr(), 7, 64) });
        // Idempotent: second call finds the existing mapping.
        // SAFETY: as above.
        assert!(unsafe { hako_pdu_create_lchannel(robo.as_ptr(), 7, 64) });
        // SAFETY: valid C string.
        let real = unsafe { hako_pdu_get_channel(robo.as_ptr(), 7) };
        assert_eq!(real, 0);
        // Unknown logical id for the same robot stays unresolved.
        // SAFETY: valid C string.
        assert_eq!(unsafe { hako_pdu_get_channel(robo.as_ptr(), 8) }, -1);

        // The payload region is not created (asset_num == 0), so the locking
        // write path must refuse rather than dereference a null pdu_.
        let payload = [0u8; 8];
        // SAFETY: payload points at 8 readable bytes.
        assert!(!unsafe { hako_pdu_write(real, payload.as_ptr(), payload.len()) });

        // Reader busy flags live in the meta table and work without pdu_.
        assert!(hako_pdu_read_spin_lock(0, real));
        assert!(hako_pdu_read_spin_unlock(0, real));

        hako_master_destroy();
        // All PDU entry points degrade cleanly after destroy.
        assert!(!hako_pdu_is_created());
        // SAFETY: valid C string.
        assert_eq!(unsafe { hako_pdu_get_channel(robo.as_ptr(), 7) }, -1);
        assert_eq!(hako_master_ref_state_nolock(), -1);
        assert!(!hako_pdu_read_spin_lock(0, 0));
    }

    /// A negative channel id — what `hako_pdu_get_channel` returns for an
    /// unknown channel — must be rejected by every PDU entry point instead of
    /// wrapping to a huge `usize` and panicking through the FFI boundary.
    #[test]
    fn negative_channel_and_asset_ids_are_rejected() {
        let _serial = master_test_lock();
        let _cfg = TestConfig::new();
        // SAFETY: NULL shm_type is allowed (defaults to "mmap").
        assert!(unsafe { hako_master_create(std::ptr::null()) });

        let payload = [0u8; 8];
        let mut out = [0u8; 8];
        // SAFETY: buffers point at 8 readable/writable bytes; ids are invalid.
        assert!(!unsafe { hako_pdu_write(-1, payload.as_ptr(), payload.len()) });
        // SAFETY: as above.
        assert!(!unsafe { hako_pdu_read(0, -1, out.as_mut_ptr(), out.len()) });
        // SAFETY: as above.
        assert!(!unsafe { hako_pdu_read_for_external(-1, out.as_mut_ptr(), out.len()) });
        assert!(!hako_pdu_read_spin_lock(0, -1));
        assert!(!hako_pdu_read_spin_unlock(0, -1));
        // A negative asset id with a valid channel is fine for the external
        // slot (asset_id < 0 selects it), but a huge negative asset id with
        // the per-asset path is rejected by the in-bounds checks above.
        assert!(hako_pdu_read_spin_lock(-1, 0));
        assert!(hako_pdu_read_spin_unlock(-1, 0));

        hako_master_destroy();
    }

    /// Every region / PDU / lock entry point must degrade to its documented
    /// failure value when handed NULL handles or output pointers instead of
    /// crashing — the C++ shims forward caller-owned pointers verbatim.
    #[test]
    fn null_handles_and_pointers_do_not_crash() {
        let _serial = master_test_lock();
        let _cfg = TestConfig::new();

        // Region API on a NULL handle.
        // SAFETY: NULL handle is part of the documented contract.
        unsafe {
            hako_shm_close(std::ptr::null_mut());
            assert!(!hako_shm_create_memory(
                std::ptr::null_mut(),
                std::ptr::null(),
                0x4100,
                64
            ));
            assert!(
                hako_shm_load_memory(std::ptr::null_mut(), std::ptr::null(), 0x4100, 64).is_null()
            );
            assert!(hako_shm_lock_memory(std::ptr::null_mut(), 0x4100).is_null());
            hako_shm_unlock_memory(std::ptr::null_mut(), 0x4100);
            assert!(!hako_shm_destroy_memory(std::ptr::null_mut(), 0x4100));
            assert_eq!(hako_shm_get_semid(std::ptr::null_mut(), 0x4100), -1);
            assert!(hako_shm_payload_ptr(std::ptr::null_mut(), 0x4100).is_null());

            // PDU entry points with NULL payload buffers (master attached).
            assert!(hako_master_create(std::ptr::null()));
            assert!(!hako_pdu_write(0, std::ptr::null(), 8));
            assert!(!hako_pdu_read(0, 0, std::ptr::null_mut(), 8));
            assert!(!hako_pdu_read_for_external(0, std::ptr::null_mut(), 8));
            assert_eq!(hako_pdu_get_channel(std::ptr::null(), 0), -1);
            assert_eq!(hako_master_get_asset_id_nolock(std::ptr::null()), -1);

            // Lock API tolerates a NULL inspection out-pointer.
            assert_eq!(hako_sem_flock_create(0x00FE), 0x00FE);
            assert_eq!(
                hako_sem_flock_master_lock(0x00FE, std::ptr::null_mut()),
                HAKO_MASTER_LOCK_ACQUIRED
            );
            hako_sem_flock_inspect(0, false, std::ptr::null_mut());
            assert_eq!(
                hako_sem_flock_master_unlock(0x00FE, std::ptr::null_mut()),
                HAKO_MASTER_LOCK_ACQUIRED
            );
            hako_sem_flock_destroy(0x00FE);
        }

        hako_master_destroy();
    }

    #[test]
    fn flock_ffi_roundtrip_and_bounded_wait() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("test.flock");
        let cpath = CString::new(path.to_str().unwrap()).unwrap();

        // SAFETY: valid C strings / handles below are live until destroyed.
        unsafe {
            let handle = hako_flock_create(cpath.as_ptr(), 0);
            assert!(!handle.is_null());
            assert_eq!(hako_flock_acquire(handle), HAKO_FLOCK_ACQUIRED);
            // Nesting: a second acquire on the same handle succeeds.
            assert_eq!(hako_flock_acquire(handle), HAKO_FLOCK_ACQUIRED);
            hako_flock_release(handle);
            hako_flock_release(handle);

            // open() finds the existing file; destroy() frees both handles.
            let second = hako_flock_open(cpath.as_ptr());
            assert!(!second.is_null());
            hako_flock_destroy(second);
            hako_flock_destroy(handle);
            hako_flock_destroy(std::ptr::null_mut()); // no-op
        }

        // open() on a missing file returns NULL, create() makes it.
        let missing = dir.path().join("missing.flock");
        let cmissing = CString::new(missing.to_str().unwrap()).unwrap();
        // SAFETY: valid C strings.
        unsafe {
            assert!(hako_flock_open(cmissing.as_ptr()).is_null());
            let h = hako_flock_create(cmissing.as_ptr(), 8);
            assert!(!h.is_null());
            hako_flock_destroy(h);
        }
    }

    #[test]
    fn clock_string_config_error_ffi() {
        let _serial = master_test_lock();
        let _cfg = TestConfig::new();

        // Clock: now > 0 and a zero timeout against "now" is expired.
        let now = hako_clock_now_usec();
        assert!(now > 0);
        assert!(hako_clock_is_timeout_usec(now - 1, 0));
        assert!(!hako_clock_is_timeout_usec(now + 1_000_000_000, 1_000));

        // Fixed-string roundtrip through the opaque-pointer converters.
        let mut fixed = HakoFixedStringType::default();
        let src = CString::new("ffi-asset").unwrap();
        // SAFETY: valid C string + writable struct.
        assert!(unsafe { hako_utf8_to_fixed(src.as_ptr(), &mut fixed as *mut _ as *mut c_void) });
        assert_eq!(fixed.len, 9);
        let mut buf = [0i8; 32];
        // SAFETY: valid fixed string + writable buffer.
        let n = unsafe {
            hako_fixed_to_utf8(&fixed as *const _ as *const c_void, buf.as_mut_ptr(), buf.len())
        };
        assert_eq!(n, 9);
        assert_eq!(unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap(), "ffi-asset");
        // A too-small buffer fails without panicking.
        // SAFETY: 4-byte buffer cannot hold 9 chars + NUL.
        assert_eq!(
            unsafe { hako_fixed_to_utf8(&fixed as *const _ as *const c_void, buf.as_mut_ptr(), 4) },
            -1
        );

        // Config: the resolved mmap path matches the test config.
        let mut path_buf = [0i8; 4096];
        // SAFETY: large writable buffer.
        assert!(unsafe { hako_config_get_core_mmap_path(path_buf.as_mut_ptr(), path_buf.len()) });
        let resolved = unsafe { CStr::from_ptr(path_buf.as_ptr()) }.to_str().unwrap().to_string();
        assert!(resolved.ends_with("mmap"), "unexpected path: {resolved}");

        // last-error: a failing call records a message, a success clears it.
        // SAFETY: null buffer fails.
        assert!(!unsafe { hako_config_get_core_mmap_path(std::ptr::null_mut(), 0) });
        assert_ne!(hako_last_error_code(), 0);
        let mut msg = [0i8; 256];
        let len = unsafe { hako_last_error_message(msg.as_mut_ptr(), msg.len()) };
        assert!(len > 0);
        // Success clears the slot.
        // SAFETY: valid buffers.
        assert!(unsafe { hako_config_get_core_mmap_path(path_buf.as_mut_ptr(), path_buf.len()) });
        assert_eq!(hako_last_error_code(), 0);
    }
}
