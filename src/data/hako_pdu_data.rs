//! PDU data structures and management

use crate::config::{
    HAKO_DATA_MAX_ASSET_NUM, HAKO_FIXED_STRLEN_MAX, HAKO_PDU_CHANNEL_MAX, HAKO_SHARED_MEMORY_ID_1,
};
use crate::data::hako_base_data::HakoTimeModeType;
use crate::data::hako_master_data::HakoPduMetaDataType;
use crate::hako::utils::hako_string::hako_string2fixed;
use crate::share::hako_sem_flock::{hako_flock_acquire, hako_flock_create, HakoFlockObject};
use crate::share::hako_shared_memory::HakoSharedMemory;
use crate::types::hako_types::{HakoAssetIdType, HakoPduChannelIdType};

use std::cmp::min;
use std::ptr;
use std::sync::atomic::Ordering;

/// Reinterpret a plain shared-memory `bool` field as an `AtomicBool`.
///
/// The cross-process fields of `HakoPduMetaDataType` are declared as plain
/// `bool`/`u32` to mirror the C++ struct layout, exactly like the C++ side,
/// which reaches for `std::atomic_ref`/`__atomic_*` at every access. All
/// atomic access to those fields goes through these helpers so that the
/// spin-handshake and version counters below have well-defined semantics.
// Reinterpret a plain shared-memory `bool`/`u32` field as an atomic view.
// `from_ptr` is `unsafe` (it trusts the pointer is aligned and points at a
// live atomic-compatible cell); the pointer always comes from
// `ptr::addr_of!(self.meta_mut().<field>)`, i.e. an in-bounds field of the
// mapped struct, so the safety condition holds at every call site. The unsafe
// is encapsulated here so callers read/write through ordinary safe methods.
macro_rules! shm_bool {
    ($p:expr) => {
        // SAFETY: `$p` is `addr_of!` of a `bool` field of the mapped meta-data
        // struct (aligned, in-bounds, valid for the segment lifetime).
        unsafe { ::std::sync::atomic::AtomicBool::from_ptr($p as *const bool as *mut bool) }
    };
}
macro_rules! shm_u32 {
    ($p:expr) => {
        // SAFETY: `$p` is `addr_of!` of a `u32` field of the mapped meta-data
        // struct (aligned, in-bounds, valid for the segment lifetime).
        unsafe { ::std::sync::atomic::AtomicU32::from_ptr($p as *const u32 as *mut u32) }
    };
}

/// Spin-and-yield backoff, mirroring the C++ `hako_cpu_relax_backoff()`:
/// pause the CPU pipeline, and after 64 spins yield the thread.
/// Whether `channel_id` is a usable channel index.
///
/// The upper bound alone is not enough: the C++ lookup helpers return -1 for
/// an unknown channel (`hako::data::HakoPduData::get_pdu_channel`), and a
/// negative id casts to a huge `usize` and panics the slice index. Callers on
/// the FFI/cxx paths hand these ids straight in, so both bounds are checked.
#[inline]
fn channel_in_bounds(channel_id: HakoPduChannelIdType) -> bool {
    channel_id >= 0 && (channel_id as usize) < HAKO_PDU_CHANNEL_MAX
}

/// Whether `asset_id` is a usable asset index. See [`channel_in_bounds`] for
/// why the lower bound matters.
#[inline]
fn asset_in_bounds(asset_id: HakoAssetIdType) -> bool {
    asset_id >= 0 && (asset_id as usize) < HAKO_DATA_MAX_ASSET_NUM
}

/// Spin-and-yield backoff, mirroring the C++ `hako_cpu_relax_backoff()`:
/// pause the CPU pipeline, and after 64 spins yield the thread.
#[inline]
fn cpu_relax_backoff(spins: &mut u32) {
    crate::data::hako_base_data::atomic_ops::cpu_relax();
    *spins += 1;
    if *spins >= 64 {
        *spins = 0;
        std::thread::yield_now();
    }
}

/// Path of the PDU-init lock file, mirroring the C++
/// `get_pdu_init_lock_filepath()`: `<core_mmap_path>/pdu_init.lock`.
///
/// There is no `./pdu_init.lock` working-directory fallback: a missing or
/// invalid config is reported to the caller, which fails the operation
/// instead of scattering lock files into the current directory.
fn pdu_init_lock_filepath() -> Result<String, String> {
    let core_mmap_path = crate::hako::utils::hako_config_loader::core_mmap_path()?;
    Ok(format!("{}/pdu_init.lock", core_mmap_path))
}

/// Acquire the PDU-init flock, blocking until held. Mirrors the C++
/// `acquire_pdu_init_lock()`; the returned guard releases the lock on drop.
/// `hako_flock_acquire` maps to `flock(2)` `LOCK_EX` (blocking), so it
/// interoperates with the C++ asset process which takes the same lock in
/// `HakoPduData::load()`. A transient acquire error is ignored (best-effort
/// serialization; the segment create below is still correct). A missing
/// config or an un-creatable lock file is fatal for the operation: `None`
/// is returned with an ERROR log and the caller must abort.
fn acquire_pdu_init_lock() -> Option<HakoFlockObject> {
    let filepath = match pdu_init_lock_filepath() {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: failed to resolve pdu init lock file path: {}", err);
            return None;
        }
    };
    let mut lock = hako_flock_create(filepath);
    let _ = hako_flock_acquire(&mut lock);
    Some(lock)
}

/// Maximum PDU channels per asset. Must match C++ `HAKO_PDU_CHANNEL_MAX` = 8192
/// for binary compatibility with the master/asset process. Overridable at build
/// time via env var `HAKO_PDU_CHANNEL_MAX`. This re-exports the canonical
/// constant defined in `crate::config` (single source of truth).
pub use crate::config::HAKO_PDU_CHANNEL_MAX as _HAKO_PDU_CHANNEL_MAX;
pub const HAKO_PDU_DATA_MAX_CHANNELS: usize = 64;

/// PDU channel metadata
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HakoPduChannelMetaType {
    pub size: u32,
    pub _padding: [u8; 4],
}

/// PDU data for a single channel
#[repr(C)]
#[derive(Debug, Clone)]
pub struct HakoPduDataType {
    pub channel_id: HakoPduChannelIdType,
    pub robo_name: [u8; 256],
    pub busy: bool,
    pub data: [u8; 4096], // Variable size in practice
}

/// PDU channel entry with variable data
#[repr(C)]
#[derive(Debug, Clone)]
pub struct HakoPduChannelType {
    pub meta: HakoPduChannelMetaType,
    pub channel_id: HakoPduChannelIdType,
    pub robo_name: [u8; 256],
    pub data: [u8; 4096],
}

/// Channel cache: `(robo_name, channel_id) -> logical channel index`.
///
/// Mirrors the C++ `pdu_channel_cache_`, memoizing `get_pdu_channel` results so
/// the hot asset/asset-path does not rescan the channel table on every PDU
/// exchange.
#[derive(Default)]
struct ChannelCache {
    map: std::collections::HashMap<(String, HakoPduChannelIdType), usize>,
}

/// PDU manager for shared memory operations.
///
/// Rust port of the C++ `hako::data::HakoPduData`. The C++ class views the PDU
/// region embedded in the master-data segment (`pdu_meta_data_`) and lazily
/// attaches a second segment (`HAKO_SHARED_MEMORY_ID_1`) backing the per-channel
/// payloads (`pdu_`). That backing segment is created by the *asset* process in
/// the real system; on the master side the payloads live inline in the
/// master-data segment, so `pdu_` points into the same region.
///
/// The port keeps both handles in one [`HakoSharedMemory`] per backend so the
/// pointer lifetimes are bound to the mapping; `pdu_` is stored as a raw `*mut
/// u8` because it aliases the master-data segment rather than this object's own
/// mapping.
pub struct HakoPduData {
    pdu_meta_data: *mut HakoPduMetaDataType,
    /// The per-channel payload region (`HAKO_SHARED_MEMORY_ID_1` on the asset
    /// side; the embedded PDU region on the master side).
    pdu_: *mut u8,
    /// The second shared-memory segment that backs `pdu_`. On the master side
    /// this is the `HaloSharedMemoryID_1` payload region that `create()`
    /// allocates and zeroes so the asset side can `mmap` it. Kept for API
    /// parity with the C++ design (the C++ `HaloPduData` holds `asset_shmp_`).
    asset_shmp: HakoSharedMemory,
    /// Memoized `(robo_name, channel_id) -> index` lookups.
    channel_cache: std::sync::Mutex<ChannelCache>,
}

impl HakoPduData {
    pub fn new(pdu_meta_data: *mut HakoPduMetaDataType) -> Self {
        Self {
            pdu_meta_data,
            pdu_: std::ptr::null_mut(),
            asset_shmp: HakoSharedMemory::new(),
            channel_cache: std::sync::Mutex::new(ChannelCache::default()),
        }
    }

    /// Shared reference to the mapped PDU meta-data struct.
    ///
    /// The single read accessor through which every field read in this module
    /// flows, so the raw `pdu_meta_data` pointer stays private and the deref
    /// happens exactly here. Callers guard on `pdu_meta_data.is_null()` before
    /// reading; the backing master-data segment is mapped for the process
    /// lifetime, so the reference is valid for `&self`.
    #[inline]
    fn meta(&self) -> &HakoPduMetaDataType {
        // SAFETY: non-null (checked by callers) and the segment outlives
        // `self`.
        unsafe { &*self.pdu_meta_data }
    }

    /// Mutable reference to the mapped PDU meta-data struct.
    ///
    /// Takes `&self` (not `&mut self`) to mirror the C++ `HakoPduData`, whose
    /// `const` methods mutate the mapped segment: cross-process writes are
    /// serialized by the master lock and the per-channel busy flags, not by
    /// Rust's borrow checker. The returned `&mut` aliases the shared segment —
    /// the same aliasing contract the C++ reference relies on — so callers must
    /// hold the master lock (or the channel-table busy flag) for compound
    /// updates. The deref is centralized here; see [`Self::meta`] for validity.
    // Intentional `&self` -> `&mut` seam: the mapped segment is shared state
    // mutated under the master lock / busy flags (C++ `const`-mutation parity),
    // so Rust's exclusive-borrow invariant is enforced by those locks instead.
    #[allow(clippy::mut_from_ref)]
    #[inline]
    fn meta_mut(&self) -> &mut HakoPduMetaDataType {
        // SAFETY: see `meta()`; mutation is serialized by the master lock /
        // busy flags (C++ parity).
        unsafe { &mut *self.pdu_meta_data }
    }

    /// Total payload size of the currently-configured channels.
    #[inline]
    fn pdu_total_size(&self) -> u64 {
        if self.pdu_meta_data.is_null() {
            return 0;
        }
        let mut total: u64 = 0;
        for i in 0..HAKO_PDU_CHANNEL_MAX {
            let ch_size = self.meta().channel[i].size;
            if ch_size > u64::MAX - total {
                return u64::MAX;
            }
            total += ch_size;
        }
        total
    }

    /// (Re)build the channel cache from the shared channel map.
    ///
    /// Mirrors the C++ `rebuild_pdu_channel_index()`.
    fn rebuild_channel_index(&mut self) {
        if self.pdu_meta_data.is_null() {
            return;
        }
        let mut guard = self.channel_cache.lock().unwrap();
        guard.map.clear();
        for i in 0..HAKO_PDU_CHANNEL_MAX {
            let entry = &self.meta().channel_map[i];
            if entry.robo_name.len == 0 {
                continue;
            }
            // Bounds-checked slice of the fixed C-string buffer: also guards
            // against a corrupt `len` larger than the array (shared memory is
            // external input).
            let Some(name) = entry.robo_name.data.get(..entry.robo_name.len as usize) else {
                continue;
            };
            let robo_name = String::from_utf8_lossy(name).to_string();
            guard.map.insert((robo_name, entry.logical_channel_id), i);
        }
    }

    /// Create a PDU channel with the given logical `channel_id` and payload
    /// `size`.
    ///
    /// Rust port of the C++ `create_channel()`.
    pub fn create_channel(&self, channel_id: HakoPduChannelIdType, size: usize) -> bool {
        if self.pdu_meta_data.is_null() {
            return false;
        }
        if !channel_in_bounds(channel_id) {
            return false;
        }
        // The master-data segment is mapped once per process; the channel table
        // lives inside it and is protected by the channel-table busy flag.
        self.meta_mut().channel[channel_id as usize].size = size as u64;
        self.meta_mut().channel_num += 1;
        true
    }

    /// Whether a channel with the given logical id already exists.
    ///
    /// Rust port of the C++ `is_exist_lchannel()`.
    pub fn is_exist_channel(&self, robo_name: &str, channel_id: HakoPduChannelIdType) -> bool {
        self.get_pdu_channel(robo_name, channel_id) >= 0
    }

    /// Register (or look up) a logical channel bound to `robo_name`.
    ///
    /// Rust port of the C++ `create_lchannel()`.
    pub fn create_local_channel(
        &mut self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        size: usize,
    ) -> bool {
        if self.pdu_meta_data.is_null() {
            return false;
        }
        if robo_name.len() > HAKO_FIXED_STRLEN_MAX {
            return false;
        }
        if self.is_exist_channel(robo_name, channel_id) {
            return true;
        }
        let new_channel_id = self.meta().channel_num as usize;
        if new_channel_id >= HAKO_PDU_CHANNEL_MAX {
            return false;
        }
        if self.meta().channel[new_channel_id].size == 0 {
            let _ = hako_string2fixed(
                robo_name,
                &mut self.meta_mut().channel_map[new_channel_id].robo_name,
            );
            self.meta_mut().channel_map[new_channel_id].logical_channel_id = channel_id;
            self.meta_mut().channel[new_channel_id].size = size as u64;
            self.rebuild_channel_index();
            self.meta_mut().channel_num += 1;
            return true;
        }
        false
    }

    /// Resolve a logical channel id to its real index, caching the result.
    ///
    /// Rust port of the C++ `get_pdu_channel()`.
    pub fn get_pdu_channel(
        &self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
    ) -> HakoPduChannelIdType {
        {
            let guard = self.channel_cache.lock().unwrap();
            if let Some(&idx) = guard.map.get(&(robo_name.to_string(), channel_id)) {
                return idx as HakoPduChannelIdType;
            }
        }
        if self.pdu_meta_data.is_null() {
            return -1;
        }
        // `channel_num` lives in shared memory: a corrupt or ABI-mismatched
        // segment could claim more channels than the fixed table holds, so
        // clamp the scan to the table capacity instead of trusting it.
        let channel_num = min(self.meta().channel_num as usize, HAKO_PDU_CHANNEL_MAX);
        for i in 0..channel_num {
            let entry = &self.meta().channel_map[i];
            if entry.logical_channel_id != channel_id {
                continue;
            }
            let len = entry.robo_name.len as usize;
            if len != robo_name.len() {
                continue;
            }
            // `.data` is a fixed C-string array member, so it can never
            // be null; only the byte comparison is meaningful.
            if robo_name.as_bytes()[..len] != entry.robo_name.data[..len] {
                continue;
            }
            let mut guard = self.channel_cache.lock().unwrap();
            guard.map.insert((robo_name.to_string(), channel_id), i);
            return i as HakoPduChannelIdType;
        }
        -1
    }

    /// (Re)build the PDU channel table and (re)allocate the payload segment.
    ///
    /// Rust port of the C++ `HakoPduData::create`. Under the PDU-init flock it
    /// (re)creates the `HAKO_SHARED_MEMORY_ID_1` backing segment sized to the
    /// sum of the channel sizes, records the asset count and per-channel
    /// offsets, zeroes the payload region, and points `pdu_` at it so the
    /// conductor-side `read/write_pdu_nolock` operate on the same bytes the
    /// asset processes `mmap`. Because the build defines `FIX_PDU_CREATE_TIMING`
    /// (see `cmake-options/default-cmake-options.cmake`), the C++ reference
    /// always re-allocates and re-zeroes on every start — so we do too, rather
    /// than short-circuiting when `pdu_` is already set.
    pub fn create(&mut self, asset_num: u32) {
        if self.pdu_meta_data.is_null() {
            return;
        }
        // Serialize against the asset processes' `load()` on the same segment.
        // A missing config / un-creatable lock file aborts the create (ERROR
        // already logged), mirroring the C++ early return on a null init lock.
        let _init_lock = match acquire_pdu_init_lock() {
            Some(lock) => lock,
            None => return,
        };

        self.meta_mut().mode = HakoTimeModeType::Asset;

        let total_size = self.pdu_total_size();
        // `pdu_total_size` saturates to `u64::MAX` on overflow; reject that and
        // any size that cannot be represented as a native `size_t`.
        if total_size == u64::MAX || total_size > usize::MAX as u64 {
            return;
        }
        let total_size_usize = total_size as usize;

        // Grow (but never truncate) the ID_1 backing segment; see
        // `HakoSharedMemory::create_memory` for why truncation is unsafe here.
        if self
            .asset_shmp
            .create_memory(HAKO_SHARED_MEMORY_ID_1, total_size_usize)
            .is_err()
        {
            return;
        }
        let datap = self.asset_shmp.lock_memory(HAKO_SHARED_MEMORY_ID_1);
        if datap.is_null() {
            return;
        }
        self.meta_mut().asset_num = asset_num as i32;
        let mut off: u64 = 0;
        for i in 0..HAKO_PDU_CHANNEL_MAX {
            self.meta_mut().channel[i].offset = off;
            off += self.meta_mut().channel[i].size;
        }
        // SAFETY: `datap` is the locked, non-null base of the ID_1 segment
        // sized `total_size_usize` (grown above); zeroing the payload region
        // so a fresh start (and a restart, where the file is reused rather
        // than truncated) begins clean.
        unsafe {
            ptr::write_bytes(datap, 0, total_size_usize);
        }
        self.asset_shmp.unlock_memory(HAKO_SHARED_MEMORY_ID_1);

        self.pdu_ = datap;
        self.rebuild_channel_index();
    }

    /// Attach the `HAKO_SHARED_MEMORY_ID_1` payload region without zeroing it.
    ///
    /// Rust port of the C++ `HakoPduData::load`. Under the PDU-init flock it
    /// returns immediately when `pdu_` is already mapped; otherwise it maps the
    /// existing segment (created by `create()`) and points `pdu_` at it. Unlike
    /// `create()` this never zeroes the payload, so the conductor can safely
    /// (re)attach on the Runnable->Running transition (`FIX_PDU_CREATE_TIMING`)
    /// after assets have already begun writing PDU data.
    pub fn load(&mut self) -> bool {
        if self.pdu_meta_data.is_null() {
            return false;
        }
        let _init_lock = match acquire_pdu_init_lock() {
            Some(lock) => lock,
            None => return false,
        };
        if !self.pdu_.is_null() {
            return true;
        }
        let total_size = self.pdu_total_size();
        if total_size == u64::MAX || total_size > usize::MAX as u64 {
            return false;
        }
        let datap = match self
            .asset_shmp
            .load_memory(HAKO_SHARED_MEMORY_ID_1, total_size as usize)
        {
            Ok(p) => p,
            Err(_) => return false,
        };
        // The C++ reference fires `master_ext_->on_pdu_data_load()` here,
        // after the payload region attached and before `pdu_` is published
        // (hako_pdu_data.hpp `load()`); HakoProData implements it to populate
        // the service table. Fire the registered C++ trampoline at the same
        // point; a no-op when no hook is registered.
        crate::data::hako_pdu_hooks::fire_on_pdu_data_load();
        self.pdu_ = datap;
        self.rebuild_channel_index();
        true
    }

    /// Clear per-channel busy flags, sync state, and the payload region.
    ///
    /// Rust port of the C++ `HakoPduData::reset`. Under the PDU-init flock it
    /// resets the fields in the shared `pdu_meta_data` that the master loop
    /// reads and zeroes the `HAKO_SHARED_MEMORY_ID_1` payload region in place
    /// (the segment is reused, not released).
    pub fn reset(&mut self) {
        if self.pdu_meta_data.is_null() {
            return;
        }
        let _init_lock = match acquire_pdu_init_lock() {
            Some(lock) => lock,
            None => return,
        };
        if self.pdu_.is_null() {
            // PDU was never created; nothing to clear. Lock released on drop.
            return;
        }
        let total_size = self.pdu_total_size();
        self.meta_mut().pdu_sync_asset_id = 0;
        self.meta_mut().mode = HakoTimeModeType::Asset;
        for i in 0..HAKO_DATA_MAX_ASSET_NUM {
            self.meta_mut().asset_pdu_check_status[i] = false;
            for j in 0..HAKO_PDU_CHANNEL_MAX {
                self.meta_mut().atomic_is_rbusy[i][j] = false;
                self.meta_mut().atomic_pdu_read_version[i][j] = 0;
            }
        }
        for i in 0..HAKO_PDU_CHANNEL_MAX {
            if i == 0 {
                self.meta_mut().atomic_is_channel_table_busy = false;
            }
            self.meta_mut().atomic_is_rbusy_for_external[i] = false;
            self.meta_mut().atomic_is_dirty[i] = false;
            self.meta_mut().atomic_is_wbusy[i] = false;
            self.meta_mut().atomic_pdu_write_version[i] = 0;
        }
        // SAFETY: `self.pdu_` is the mapped payload base and `total_size`
        // is its in-bounds size (null/overflow guarded here and by `create`).
        if total_size != u64::MAX && total_size <= usize::MAX as u64 {
            unsafe {
                ptr::write_bytes(self.pdu_, 0, total_size as usize);
            }
        }
        self.rebuild_channel_index();
    }

    /// Release any shared-memory segment backing the PDU data.
    ///
    /// Rust port of the C++ `HakoPduData::destroy`. There is nothing to release
    /// in this in-place implementation (the master owns the segment), so this is
    /// a no-op that exists for API parity.
    pub fn destroy(&mut self) {}

    /// Whether a PDU channel has been created for the current asset count.
    ///
    /// Rust port of the C++ `is_pdu_created()`.
    pub fn is_pdu_created(&self) -> bool {
        if self.pdu_meta_data.is_null() {
            return false;
        }
        let asset_num = self.meta().asset_num;
        asset_num != 0
    }

    /// Lazily attach the `HAKO_SHARED_MEMORY_ID_1` payload region.
    ///
    /// Mirrors the C++ reference, where `is_pdu_created()` and the
    /// `read/write_pdu_nolock()` accessors call `load()` when `pdu_` is still
    /// null but the master has already created the segment
    /// (`asset_num > 0`). Without this, an asset process that never runs a
    /// conductor thread leaves `pdu_` null and the first PDU write dereferences
    /// it (segfault).
    pub fn ensure_loaded(&mut self) {
        if self.pdu_meta_data.is_null() {
            return;
        }
        let asset_num = self.meta().asset_num;
        if self.pdu_.is_null() && asset_num > 0 {
            let _ = self.load();
        }
    }

    /// Whether `channel_id` is in synchronous (per-asset) mode.
    ///
    /// Rust port of the C++ `is_pdu_sync_mode()`.
    pub fn is_pdu_sync_mode(&self, asset_id: HakoAssetIdType) -> bool {
        if self.pdu_meta_data.is_null() {
            return false;
        }
        if !asset_in_bounds(asset_id) {
            return false;
        }
        if self.meta().mode == HakoTimeModeType::Master {
            return false;
        }
        !self.meta().asset_pdu_check_status[asset_id as usize]
    }

    /// Whether simulation (master) mode is enabled.
    ///
    /// Rust port of the C++ `is_simulation_mode()`.
    pub fn is_simulation_mode(&self) -> bool {
        if self.pdu_meta_data.is_null() {
            return false;
        }
        let mode = self.meta().mode;
        mode == HakoTimeModeType::Master
    }

    /// Whether `channel_id` is dirty relative to `asset_id`'s last read version.
    ///
    /// Rust port of the C++ `is_pdu_dirty()`.
    pub fn is_pdu_dirty(
        &self,
        asset_id: HakoAssetIdType,
        channel_id: HakoPduChannelIdType,
    ) -> bool {
        if self.pdu_meta_data.is_null() {
            return false;
        }
        if !channel_in_bounds(channel_id) || !asset_in_bounds(asset_id) {
            return false;
        }
        let read_ver = shm_u32!(ptr::addr_of!(
            self.meta_mut().atomic_pdu_read_version[asset_id as usize][channel_id as usize]
        ))
        .load(Ordering::Acquire);
        let write_ver = shm_u32!(ptr::addr_of!(
            self.meta_mut().atomic_pdu_write_version[channel_id as usize]
        ))
        .load(Ordering::Acquire);
        read_ver != write_ver
    }

    /// Whether any reader (asset or external) is reading `channel_id`.
    ///
    /// Rust port of the C++ `is_pdu_rbusy()`.
    fn is_pdu_rbusy(&self, channel_id: HakoPduChannelIdType) -> bool {
        if shm_bool!(ptr::addr_of!(
            self.meta_mut().atomic_is_rbusy_for_external[channel_id as usize]
        ))
        .load(Ordering::Acquire)
        {
            return true;
        }
        for i in 0..HAKO_DATA_MAX_ASSET_NUM {
            if shm_bool!(ptr::addr_of!(
                self.meta_mut().atomic_is_rbusy[i][channel_id as usize]
            ))
            .load(Ordering::Acquire)
            {
                return true;
            }
        }
        false
    }

    /// Whether a writer is writing `channel_id`.
    ///
    /// Rust port of the C++ `is_pdu_wbusy()`.
    fn is_pdu_wbusy(&self, channel_id: HakoPduChannelIdType) -> bool {
        shm_bool!(ptr::addr_of!(
            self.meta_mut().atomic_is_wbusy[channel_id as usize]
        ))
        .load(Ordering::Acquire)
    }

    #[inline]
    fn set_pdu_wbusy_status(&self, channel_id: HakoPduChannelIdType, busy: bool) {
        shm_bool!(ptr::addr_of!(
            self.meta_mut().atomic_is_wbusy[channel_id as usize]
        ))
        .store(busy, Ordering::Release);
    }

    #[inline]
    fn set_pdu_rbusy_status(
        &self,
        asset_id: HakoAssetIdType,
        channel_id: HakoPduChannelIdType,
        busy: bool,
    ) {
        shm_bool!(ptr::addr_of!(
            self.meta_mut().atomic_is_rbusy[asset_id as usize][channel_id as usize]
        ))
        .store(busy, Ordering::Release);
    }

    #[inline]
    fn set_pdu_rbusy_status_for_external(&self, channel_id: HakoPduChannelIdType, busy: bool) {
        shm_bool!(ptr::addr_of!(
            self.meta_mut().atomic_is_rbusy_for_external[channel_id as usize]
        ))
        .store(busy, Ordering::Release);
    }

    /// Write `len` bytes into `channel_id` with the wbusy/rbusy handshake,
    /// dirty flag, and write-version bump that recv-event detection depends on.
    ///
    /// Rust port of the C++ locking `write_pdu()`.
    // Public ABI method mirroring C++; marking `unsafe fn` would break the
    // in-crate call sites that pass validated pointers.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn write_pdu(
        &self,
        channel_id: HakoPduChannelIdType,
        pdu_data: *const u8,
        len: usize,
    ) -> bool {
        if self.pdu_meta_data.is_null() || pdu_data.is_null() {
            return false;
        }
        if !channel_in_bounds(channel_id) {
            return false;
        }
        if len > self.meta_mut().channel[channel_id as usize].size as usize {
            return false;
        }
        if self.pdu_.is_null() {
            // FIX_PDU_CREATE_TIMING: the C++ reference refuses to lazily
            // load on the locking path; callers must ensure_loaded() first.
            return false;
        }
        self.set_pdu_wbusy_status(channel_id, true);
        let mut spins: u32 = 0;
        while self.is_pdu_rbusy(channel_id) {
            cpu_relax_backoff(&mut spins);
        }
        // IHakoAssetExtension::on_pdu_data_before_write: the C++ pro recv-event
        // hook returns false when the channel's recv_flag is still pending
        // (the reader has not consumed the previous write), applying
        // backpressure. With no hook registered this allows the write.
        if !crate::data::hako_pdu_hooks::fire_on_pdu_data_before_write(channel_id) {
            self.set_pdu_wbusy_status(channel_id, false);
            return false;
        }
        let off = self.meta_mut().channel[channel_id as usize].offset as usize;
        // SAFETY: `len` <= the channel size (checked above) and channels are
        // laid out inside the `total_size` payload region mapped at `pdu_`
        // (non-null, checked above), so `pdu_ + off .. + len` stays in bounds.
        // `pdu_data` is non-null and points at `len` readable bytes per the
        // FFI contract.
        unsafe {
            ptr::copy_nonoverlapping(pdu_data, self.pdu_.add(off), len);
        }
        shm_bool!(ptr::addr_of!(
            self.meta_mut().atomic_is_dirty[channel_id as usize]
        ))
        .store(true, Ordering::Release);
        shm_u32!(ptr::addr_of!(
            self.meta_mut().atomic_pdu_write_version[channel_id as usize]
        ))
        .fetch_add(1, Ordering::Release);
        // IHakoAssetExtension::on_pdu_data_write: sets the recv-event
        // recv_flag that hako_asset_check_data_recv_event() observes.
        crate::data::hako_pdu_hooks::fire_on_pdu_data_write(channel_id);
        self.set_pdu_wbusy_status(channel_id, false);
        true
    }

    /// Read `len` bytes from `channel_id` with the rbusy/wbusy handshake and
    /// read-version bookkeeping, so that `is_pdu_dirty()` clears afterwards.
    ///
    /// Rust port of the C++ locking `read_pdu()`.
    // Public ABI method mirroring C++; marking `unsafe fn` would break the
    // in-crate call sites that pass validated pointers.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn read_pdu(
        &self,
        asset_id: HakoAssetIdType,
        channel_id: HakoPduChannelIdType,
        pdu_data: *mut u8,
        len: usize,
    ) -> bool {
        if self.pdu_meta_data.is_null() || pdu_data.is_null() {
            return false;
        }
        if !channel_in_bounds(channel_id) || !asset_in_bounds(asset_id) {
            return false;
        }
        if len > self.meta_mut().channel[channel_id as usize].size as usize {
            return false;
        }
        if self.pdu_.is_null() {
            // FIX_PDU_CREATE_TIMING: see write_pdu().
            return false;
        }
        // READER waits until the WRITER is done (wbusy=false) in order to
        // avoid the two sides waiting for each other (mirrors C++).
        let mut spins: u32 = 0;
        loop {
            self.set_pdu_rbusy_status(asset_id, channel_id, true);
            if self.is_pdu_wbusy(channel_id) {
                self.set_pdu_rbusy_status(asset_id, channel_id, false);
                cpu_relax_backoff(&mut spins);
                continue;
            }
            break;
        }
        let off = self.meta_mut().channel[channel_id as usize].offset as usize;
        // SAFETY: in-bounds payload slice as in `write_pdu`; `pdu_data` is a
        // non-null writable buffer of `len` bytes per the FFI contract.
        unsafe {
            ptr::copy_nonoverlapping(self.pdu_.add(off), pdu_data, len);
        }
        let write_ver = shm_u32!(ptr::addr_of!(
            self.meta_mut().atomic_pdu_write_version[channel_id as usize]
        ))
        .load(Ordering::Acquire);
        shm_u32!(ptr::addr_of!(
            self.meta_mut().atomic_pdu_read_version[asset_id as usize][channel_id as usize]
        ))
        .store(write_ver, Ordering::Release);
        self.set_pdu_rbusy_status(asset_id, channel_id, false);
        true
    }

    /// Read `len` bytes from `channel_id` on behalf of an external (non-asset)
    /// reader, using the external rbusy slot.
    ///
    /// Rust port of the C++ `read_pdu_for_external()`.
    // Public ABI method mirroring C++; marking `unsafe fn` would break the
    // in-crate call sites that pass validated pointers.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn read_pdu_for_external(
        &self,
        channel_id: HakoPduChannelIdType,
        pdu_data: *mut u8,
        len: usize,
    ) -> bool {
        if self.pdu_meta_data.is_null() || pdu_data.is_null() {
            return false;
        }
        if !channel_in_bounds(channel_id) {
            return false;
        }
        if len > self.meta_mut().channel[channel_id as usize].size as usize {
            return false;
        }
        if self.pdu_.is_null() {
            return false;
        }
        {
            let mut spins: u32 = 0;
            loop {
                self.set_pdu_rbusy_status_for_external(channel_id, true);
                if self.is_pdu_wbusy(channel_id) {
                    self.set_pdu_rbusy_status_for_external(channel_id, false);
                    cpu_relax_backoff(&mut spins);
                    continue;
                }
                break;
            }
        }
        let off = self.meta_mut().channel[channel_id as usize].offset as usize;
        // SAFETY: in-bounds payload slice as in `write_pdu`; `pdu_data` is a
        // non-null writable buffer of `len` bytes per the FFI contract.
        unsafe {
            ptr::copy_nonoverlapping(self.pdu_.add(off), pdu_data, len);
        }
        self.set_pdu_rbusy_status_for_external(channel_id, false);
        true
    }

    /// Take the reader-busy flag on `channel_id` without copying data.
    ///
    /// Rust port of the C++ `read_pdu_spin_lock()` (HAKO_CORE_EXTENSION):
    /// `asset_id >= 0` claims the per-asset rbusy slot, a negative id claims
    /// the external slot. Spins (with the same backoff as `read_pdu`) until
    /// no writer holds the channel, so the caller can read the payload
    /// race-free, then must call [`Self::read_pdu_spin_unlock`].
    pub fn read_pdu_spin_lock(
        &self,
        asset_id: HakoAssetIdType,
        channel_id: HakoPduChannelIdType,
    ) -> bool {
        if self.pdu_meta_data.is_null() || !channel_in_bounds(channel_id) {
            return false;
        }
        if asset_id >= 0 && !asset_in_bounds(asset_id) {
            return false;
        }
        let external = asset_id < 0;
        let mut spins: u32 = 0;
        loop {
            if external {
                self.set_pdu_rbusy_status_for_external(channel_id, true);
            } else {
                self.set_pdu_rbusy_status(asset_id, channel_id, true);
            }
            if self.is_pdu_wbusy(channel_id) {
                if external {
                    self.set_pdu_rbusy_status_for_external(channel_id, false);
                } else {
                    self.set_pdu_rbusy_status(asset_id, channel_id, false);
                }
                cpu_relax_backoff(&mut spins);
                continue;
            }
            break;
        }
        true
    }

    /// Release the reader-busy flag taken by [`Self::read_pdu_spin_lock`].
    ///
    /// Rust port of the C++ `read_pdu_spin_unlock()`.
    pub fn read_pdu_spin_unlock(
        &self,
        asset_id: HakoAssetIdType,
        channel_id: HakoPduChannelIdType,
    ) -> bool {
        if self.pdu_meta_data.is_null() || !channel_in_bounds(channel_id) {
            return false;
        }
        if asset_id >= 0 && !asset_in_bounds(asset_id) {
            return false;
        }
        if asset_id < 0 {
            self.set_pdu_rbusy_status_for_external(channel_id, false);
        } else {
            self.set_pdu_rbusy_status(asset_id, channel_id, false);
        }
        true
    }

    /// Record that `asset_id` has read `channel_id`.
    ///
    /// Rust port of the C++ `notify_read_pdu_done()`.
    pub fn notify_read_pdu_done(&self, asset_id: HakoAssetIdType) {
        if self.pdu_meta_data.is_null() || asset_id >= HAKO_DATA_MAX_ASSET_NUM as HakoAssetIdType {
            // NOP in the master-only implementation; the version bookkeeping in
            // the C++ asset path is handled on the asset side.
        }
    }

    /// Acknowledge that `asset_id` has produced a write.
    ///
    /// Rust port of the C++ `notify_write_pdu_done()`.
    pub fn notify_write_pdu_done(&self, asset_id: HakoAssetIdType) {
        if self.pdu_meta_data.is_null() {
            return;
        }
        if !asset_in_bounds(asset_id) {
            return;
        }
        if self.meta().mode == HakoTimeModeType::Master {
            return;
        }
        self.meta_mut().asset_pdu_check_status[asset_id as usize] = true;
        let mut count: usize = 0;
        for i in 0..HAKO_DATA_MAX_ASSET_NUM {
            if self.meta().asset_pdu_check_status[i] {
                count += 1;
            }
        }
        if count >= self.meta().asset_num as usize {
            self.meta_mut().mode = HakoTimeModeType::Master;
        }
    }

    /// Payload size of `channel_id` in bytes.
    ///
    /// Rust port of the C++ `pdu_size_nolock()`.
    pub fn pdu_size_nolock(&self, channel_id: HakoPduChannelIdType) -> usize {
        if self.pdu_meta_data.is_null() {
            return 0;
        }
        if !channel_in_bounds(channel_id) {
            return 0;
        }
        self.meta().channel[channel_id as usize].size as usize
    }

    /// Read `len` bytes from `channel_id` without taking the channel lock.
    ///
    /// Rust port of the C++ `read_pdu_nolock()`.
    // Public ABI method mirroring C++; marking `unsafe fn` would break the
    // 8 in-crate call sites that pass validated pointers. The `pdu_data`
    // dereference happens inside the guarded `unsafe` block below, after an
    // `is_null()` check.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn read_pdu_nolock(
        &self,
        channel_id: HakoPduChannelIdType,
        pdu_data: *mut u8,
        len: usize,
    ) -> bool {
        if self.pdu_meta_data.is_null() || pdu_data.is_null() {
            return false;
        }
        if self.pdu_.is_null() {
            // Payload region not attached yet (see ensure_loaded).
            return false;
        }
        unsafe {
            if !channel_in_bounds(channel_id) {
                return false;
            }
            let ch_size = self.meta_mut().channel[channel_id as usize].size as usize;
            let copy_len = min(len, ch_size);
            let off = self.meta_mut().channel[channel_id as usize].offset as usize;
            ptr::copy_nonoverlapping(self.pdu_.add(off), pdu_data, copy_len);
        }
        true
    }

    /// Write `len` bytes into `channel_id` without taking the channel lock.
    ///
    /// Rust port of the C++ `write_pdu_nolock()`.
    // Public ABI method mirroring C++; marking `unsafe fn` would break the
    // 8 in-crate call sites that pass validated pointers. The `pdu_data`
    // dereference happens inside the guarded `unsafe` block below, after an
    // `is_null()` check.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn write_pdu_nolock(
        &self,
        channel_id: HakoPduChannelIdType,
        pdu_data: *const u8,
        len: usize,
    ) -> bool {
        if self.pdu_meta_data.is_null() || pdu_data.is_null() {
            return false;
        }
        if self.pdu_.is_null() {
            // Payload region not attached yet (see ensure_loaded).
            return false;
        }
        unsafe {
            if !channel_in_bounds(channel_id) {
                return false;
            }
            let ch_size = self.meta_mut().channel[channel_id as usize].size as usize;
            let copy_len = min(len, ch_size);
            let off = self.meta_mut().channel[channel_id as usize].offset as usize;
            ptr::copy_nonoverlapping(pdu_data, self.pdu_.add(off), copy_len);
            let _ = *ptr::addr_of!(self.meta_mut().atomic_pdu_write_version[channel_id as usize]);
            let _ = *ptr::addr_of!(self.meta_mut().atomic_is_dirty[channel_id as usize]);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::hako_master_data::HakoPduMetaDataType;

    /// A zeroed, heap-allocated PDU meta table.
    ///
    /// The meta struct is ~3 MB, so it is allocated directly (never through
    /// `Box::new`, which would stage it on the 2 MiB test-thread stack). It
    /// stands in for the master-data segment: `HakoPduData` only ever views
    /// this pointer, so meta-level logic is fully testable without shm.
    fn meta_box() -> Box<HakoPduMetaDataType> {
        unsafe {
            let layout = std::alloc::Layout::new::<HakoPduMetaDataType>();
            // SAFETY: layout is for a plain-C struct whose all-zero bit
            // pattern is valid; allocation failure aborts via `handle_alloc_error`.
            let p = std::alloc::alloc_zeroed(layout) as *mut HakoPduMetaDataType;
            if p.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            Box::from_raw(p)
        }
    }

    /// A `HakoPduData` viewing a fresh zeroed meta table, plus the owning box
    /// (kept alive; reclaimed on drop).
    fn pdu_with_meta() -> (HakoPduData, Box<HakoPduMetaDataType>) {
        let meta = meta_box();
        let pdu = HakoPduData::new(Box::into_raw(meta));
        // Re-take ownership so the box is dropped at the end of the test.
        let meta = unsafe { Box::from_raw(pdu.pdu_meta_data) };
        (pdu, meta)
    }

    #[test]
    fn create_local_channel_resolves_and_sizes() {
        let (mut pdu, _meta) = pdu_with_meta();
        assert!(pdu.create_local_channel("robot-a", 7, 64));
        // Idempotent: the existing mapping is found, not duplicated.
        assert!(pdu.create_local_channel("robot-a", 7, 64));
        assert_eq!(pdu.get_pdu_channel("robot-a", 7), 0);
        assert!(pdu.is_exist_channel("robot-a", 7));
        // Unknown logical id or name resolve to -1 (the value C++ returns).
        assert_eq!(pdu.get_pdu_channel("robot-a", 8), -1);
        assert_eq!(pdu.get_pdu_channel("robot-b", 7), -1);
        // Channel 0 carries the requested payload size.
        assert_eq!(pdu.pdu_size_nolock(0), 64);
        // A second robot gets the next real index.
        assert!(pdu.create_local_channel("robot-b", 1, 32));
        assert_eq!(pdu.get_pdu_channel("robot-b", 1), 1);
        assert_eq!(pdu.pdu_size_nolock(1), 32);
    }

    #[test]
    fn out_of_bounds_ids_are_rejected_at_meta_level() {
        let (pdu, _meta) = pdu_with_meta();
        // Negative and oversized channel ids never index the table.
        assert!(!pdu.create_channel(-1, 8));
        assert!(!pdu.create_channel(HAKO_PDU_CHANNEL_MAX as i32, 8));
        assert_eq!(pdu.pdu_size_nolock(-1), 0);
        assert_eq!(pdu.pdu_size_nolock(HAKO_PDU_CHANNEL_MAX as i32), 0);
        assert!(!pdu.is_pdu_dirty(0, -1));
        assert!(!pdu.is_pdu_dirty(HAKO_DATA_MAX_ASSET_NUM as i32, 0));
        assert!(!pdu.is_pdu_sync_mode(-1));
        assert!(!pdu.read_pdu_spin_lock(0, -1));
        assert!(!pdu.read_pdu_spin_unlock(0, -1));
        // Out-of-range asset with an in-range channel is rejected too.
        assert!(!pdu.read_pdu_spin_lock(HAKO_DATA_MAX_ASSET_NUM as i32, 0));
    }

    #[test]
    fn dirty_flag_tracks_read_write_versions() {
        let (pdu, _meta) = pdu_with_meta();
        assert!(!pdu.is_pdu_dirty(0, 0));
        // A write bumps the channel version: no asset has read it yet, so
        // the channel is dirty for every asset.
        shm_u32!(ptr::addr_of!(pdu.meta_mut().atomic_pdu_write_version[0]))
            .store(1, Ordering::Release);
        assert!(pdu.is_pdu_dirty(0, 0));
        assert!(pdu.is_pdu_dirty(1, 0));
        // Other channels are unaffected.
        assert!(!pdu.is_pdu_dirty(0, 1));
        // Once asset 0's read version catches up, only it sees the channel
        // as clean; asset 1 still lags behind.
        shm_u32!(ptr::addr_of!(
            pdu.meta_mut().atomic_pdu_read_version[0][0]
        ))
        .store(1, Ordering::Release);
        assert!(!pdu.is_pdu_dirty(0, 0));
        assert!(pdu.is_pdu_dirty(1, 0));
    }

    #[test]
    fn spin_lock_tracks_reader_busy_flags() {
        let (pdu, _meta) = pdu_with_meta();
        // Asset reader sets the per-asset flag only.
        assert!(pdu.read_pdu_spin_lock(2, 3));
        assert!(shm_bool!(ptr::addr_of!(
            pdu.meta_mut().atomic_is_rbusy[2][3]
        ))
        .load(Ordering::Acquire));
        assert!(!shm_bool!(ptr::addr_of!(
            pdu.meta_mut().atomic_is_rbusy_for_external[3]
        ))
        .load(Ordering::Acquire));
        assert!(pdu.read_pdu_spin_unlock(2, 3));
        assert!(!shm_bool!(ptr::addr_of!(
            pdu.meta_mut().atomic_is_rbusy[2][3]
        ))
        .load(Ordering::Acquire));

        // Negative asset id selects the external-reader slot.
        assert!(pdu.read_pdu_spin_lock(-1, 3));
        assert!(shm_bool!(ptr::addr_of!(
            pdu.meta_mut().atomic_is_rbusy_for_external[3]
        ))
        .load(Ordering::Acquire));
        assert!(pdu.read_pdu_spin_unlock(-1, 3));
        assert!(!shm_bool!(ptr::addr_of!(
            pdu.meta_mut().atomic_is_rbusy_for_external[3]
        ))
        .load(Ordering::Acquire));
    }

    #[test]
    fn notify_write_pdu_done_switches_to_master_mode() {
        let (pdu, _meta) = pdu_with_meta();
        {
            let meta = pdu.meta_mut();
            meta.mode = HakoTimeModeType::Asset;
            meta.asset_num = 2;
        }
        assert!(pdu.is_pdu_sync_mode(0));
        pdu.notify_write_pdu_done(0);
        // One of two assets acknowledged: still in per-asset sync mode.
        assert!(pdu.meta_mut().asset_pdu_check_status[0]);
        assert_eq!(pdu.meta().mode, HakoTimeModeType::Asset);
        pdu.notify_write_pdu_done(1);
        // All assets acknowledged: the run flips to master mode.
        assert_eq!(pdu.meta().mode, HakoTimeModeType::Master);
        assert!(pdu.is_simulation_mode());
        // Out-of-range acknowledgements are ignored (no panic).
        pdu.notify_write_pdu_done(-1);
        pdu.notify_write_pdu_done(HAKO_DATA_MAX_ASSET_NUM as i32);
    }

    #[test]
    fn nolock_paths_require_attached_payload() {
        let (pdu, _meta) = pdu_with_meta();
        let payload = [0u8; 8];
        let mut out = [0u8; 8];
        // `pdu_` is null (no payload region): nolock access must refuse.
        assert!(pdu.pdu_.is_null());
        assert!(!pdu.write_pdu_nolock(0, payload.as_ptr(), 8));
        assert!(!pdu.read_pdu_nolock(0, out.as_mut_ptr(), 8));
        // A null meta pointer degrades every entry point cleanly.
        let empty = HakoPduData::new(std::ptr::null_mut());
        assert!(!empty.create_channel(0, 8));
        let mut empty_mut = HakoPduData::new(std::ptr::null_mut());
        assert!(!empty_mut.create_local_channel("robot", 0, 8));
        assert_eq!(empty.get_pdu_channel("robot", 0), -1);
        assert!(!empty.is_pdu_dirty(0, 0));
        assert!(!empty.read_pdu_spin_lock(0, 0));
        assert_eq!(empty.pdu_size_nolock(0), 0);
        assert!(!empty.is_pdu_created());
        assert!(!empty.is_pdu_sync_mode(0));
        assert!(!empty.is_simulation_mode());
        empty.notify_write_pdu_done(0);
        empty.notify_read_pdu_done(0);
    }

    #[test]
    fn is_pdu_created_follows_asset_num() {
        let (pdu, _meta) = pdu_with_meta();
        assert!(!pdu.is_pdu_created());
        pdu.meta_mut().asset_num = 1;
        assert!(pdu.is_pdu_created());
    }

    /// The PDU write hooks are process-global statics; serialise the tests
    /// that register them against the ones relying on them staying clear.
    fn write_hook_lock() -> std::sync::MutexGuard<'static, ()> {
        static HOOK_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        HOOK_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Attach a heap payload buffer as the PDU region: channel 0 covers the
    /// whole buffer, mirroring what `create()` lays out for one channel.
    fn pdu_with_payload(bytes: usize) -> (HakoPduData, Box<HakoPduMetaDataType>, Vec<u8>) {
        let (mut pdu, meta) = pdu_with_meta();
        let payload = vec![0u8; bytes];
        pdu.pdu_ = payload.as_ptr() as *mut u8;
        pdu.meta_mut().channel[0].offset = 0;
        pdu.meta_mut().channel[0].size = bytes as u64;
        pdu.meta_mut().channel_num = 1;
        (pdu, meta, payload)
    }

    /// C4: locking write -> dirty/version bookkeeping -> asset read clears
    /// dirty -> external read follows, exercising the rbusy/wbusy handshake.
    #[test]
    fn locking_write_read_roundtrip() {
        // The before-write hook must stay clear for the happy path.
        let _hook_guard = write_hook_lock();
        let (pdu, _meta, mut payload) = pdu_with_payload(8);
        // The payload buffer must outlive every copy below.
        let payload_mut: &mut [u8] = payload.as_mut_slice();

        let msg = [1u8, 2, 3, 4, 5, 6, 7, 8];
        assert!(pdu.write_pdu(0, msg.as_ptr(), msg.len()));
        assert_eq!(&payload_mut[..], &msg[..]);
        assert!(pdu.is_pdu_dirty(0, 0));
        assert_eq!(
            shm_u32!(ptr::addr_of!(pdu.meta_mut().atomic_pdu_write_version[0]))
                .load(Ordering::Acquire),
            1
        );
        // Writing more than the channel size is refused without touching it.
        let big = [0u8; 9];
        assert!(!pdu.write_pdu(0, big.as_ptr(), big.len()));

        // The asset read copies the payload and syncs its read version,
        // clearing the dirty flag for that asset only.
        let mut out = [0u8; 8];
        assert!(pdu.read_pdu(0, 0, out.as_mut_ptr(), out.len()));
        assert_eq!(out, msg);
        assert!(!pdu.is_pdu_dirty(0, 0));
        assert!(pdu.is_pdu_dirty(1, 0));

        // The external reader path copies too and leaves the external rbusy
        // flag cleared.
        let mut out2 = [0u8; 8];
        assert!(pdu.read_pdu_for_external(0, out2.as_mut_ptr(), out2.len()));
        assert_eq!(out2, msg);
        assert!(!shm_bool!(ptr::addr_of!(
            pdu.meta_mut().atomic_is_rbusy_for_external[0]
        ))
        .load(Ordering::Acquire));
        // Oversized external reads are refused.
        assert!(!pdu.read_pdu_for_external(0, out2.as_mut_ptr(), 9));
        // And oversized asset reads too.
        assert!(!pdu.read_pdu(0, 0, out.as_mut_ptr(), 9));
    }

    /// C4: a registered before-write hook returning false applies backpressure
    /// (recv-event flag still pending) — the payload and version stay untouched.
    #[test]
    fn before_write_hook_backpressure_blocks_write() {
        let _hook_guard = write_hook_lock();
        extern "C" fn deny(_channel: i32) -> bool {
            false
        }
        crate::data::hako_pdu_hooks::hako_register_pdu_write_hooks(Some(deny), None);
        let (pdu, _meta, payload) = pdu_with_payload(8);
        let msg = [9u8; 8];
        assert!(!pdu.write_pdu(0, msg.as_ptr(), msg.len()));
        // Neither the payload nor the write version moved.
        assert!(payload.iter().all(|&b| b == 0));
        assert_eq!(
            shm_u32!(ptr::addr_of!(pdu.meta_mut().atomic_pdu_write_version[0]))
                .load(Ordering::Acquire),
            0
        );
        // The writer-busy flag was released on the aborted path.
        assert!(!shm_bool!(ptr::addr_of!(pdu.meta_mut().atomic_is_wbusy[0]))
            .load(Ordering::Acquire));
        crate::data::hako_pdu_hooks::hako_register_pdu_write_hooks(None, None);
    }
}
