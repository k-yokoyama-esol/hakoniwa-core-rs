//! Master data structures and shared memory management

use crate::config::{
    HAKO_ASSET_TIMEOUT_USEC, HAKO_FIXED_STRLEN_MAX, HAKO_LOGGER_ENTRYSIZE, HAKO_LOGGER_LOGNUM,
    HAKO_PDU_CHANNEL_MAX,
};
use crate::data::hako_base_data::{
    HakoAssetEntryEventType, HakoAssetEntryType, HakoAssetType, HakoPduChannelMapType,
    HakoPduChannelType, HakoTimeModeType, HakoTimeSetType,
};
use crate::data::hako_pdu_data::HakoPduData;
use crate::data::hako_pdu_hooks::{fire_on_pdu_data_create, fire_on_pdu_data_reset};
use crate::hako::core::context::hako_context::HakoContext;
use crate::hako::utils::hako_clock::{hako_clock_is_timeout, hako_get_clock};
use crate::hako::utils::hako_string::{hako_fixed2string, hako_string2fixed};
use crate::share::hako_shared_memory::HakoSharedMemory;
use crate::types::hako_types::{
    AssetCallbackType, HakoAssetIdType, HakoFixedStringType, HakoSimulationStateType, HakoTimeType,
};
use std::cmp::min;

/// Re-export the canonical asset-count constant so downstream modules (tests
/// included) can name it from `crate::data::hako_master_data` rather than
/// reaching into `crate::config`. The value itself is defined once in
/// `crate::config`.
pub use crate::config::HAKO_DATA_MAX_ASSET_NUM;

// Module-private copies: the canonical definitions live in [`crate::config`]
// (imported below); shadowing them here as `pub` duplicated the ABI constant
// names and made the cbindgen header generation ambiguous.
const HAKO_SHARED_MEMORY_ID_0: i32 = 255;

/// PDU metadata for shared memory.
///
/// This is a very large structure in the C++ implementation: it carries the
/// per-channel busy flags and read/write version arrays indexed by
/// `HAKO_PDU_CHANNEL_MAX` (8192) and `HAKO_DATA_MAX_ASSET_NUM` (16), plus the
/// logical-channel map table. `sizeof` is 3_039_272 bytes (8-byte aligned).
/// The Rust port mirrors the exact field order so the layout is ABI-compatible.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HakoPduMetaDataType {
    pub mode: HakoTimeModeType,
    pub asset_num: HakoAssetIdType,
    pub pdu_sync_asset_id: HakoAssetIdType,
    pub asset_pdu_check_status: [bool; HAKO_DATA_MAX_ASSET_NUM],
    pub channel_num: i32,
    pub atomic_is_dirty: [bool; HAKO_PDU_CHANNEL_MAX],
    pub atomic_is_rbusy: [[bool; HAKO_PDU_CHANNEL_MAX]; HAKO_DATA_MAX_ASSET_NUM],
    pub atomic_is_rbusy_for_external: [bool; HAKO_PDU_CHANNEL_MAX],
    pub atomic_is_wbusy: [bool; HAKO_PDU_CHANNEL_MAX],
    pub atomic_is_channel_table_busy: bool,
    pub channel: [HakoPduChannelType; HAKO_PDU_CHANNEL_MAX],
    pub atomic_pdu_read_version: [[u32; HAKO_PDU_CHANNEL_MAX]; HAKO_DATA_MAX_ASSET_NUM],
    pub atomic_pdu_write_version: [u32; HAKO_PDU_CHANNEL_MAX],
    pub channel_map: [HakoPduChannelMapType; HAKO_PDU_CHANNEL_MAX],
}

/// Log data for debugging.
///
/// C++ layout: `int index; char data[HAKO_LOGGER_LOGNUM][HAKO_LOGGER_ENTRYSIZE];`
/// where `HAKO_LOGGER_LOGNUM=4096` and `HAKO_LOGGER_ENTRYSIZE=256`.
/// `sizeof` is 1_048_580 bytes (4096*256 + 4, aligned to 4).
/// The element type is `c_char` so the generated ABI header emits `char`
/// exactly like the C++ consumer (`vsnprintf` into `log.data[i]`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HakoLogDataType {
    pub index: i32,
    pub data: [[std::ffi::c_char; HAKO_LOGGER_ENTRYSIZE]; HAKO_LOGGER_LOGNUM],
}

/// Master data structure stored in shared memory
#[repr(C)]
#[derive(Debug, Clone)]
pub struct HakoMasterDataType {
    pub master_pid: u32,
    pub state: HakoSimulationStateType,
    pub time_usec: HakoTimeSetType,
    pub asset_num: u32,
    pub assets: [HakoAssetEntryType; HAKO_DATA_MAX_ASSET_NUM],
    pub assets_ev: [HakoAssetEntryEventType; HAKO_DATA_MAX_ASSET_NUM],
    pub pdu_meta_data: HakoPduMetaDataType,
    pub log: HakoLogDataType,
}

fn zeroed_asset_array() -> [HakoAssetEntryType; HAKO_DATA_MAX_ASSET_NUM] {
    // Every element is built from a well-defined value, so no `zeroed()` /
    // `MaybeUninit` dance is needed: the `fn()` callback field takes the null
    // pointer through `AssetCallbackType::default()`, which constructs it
    // soundly from the integer 0.
    core::array::from_fn(|_| HakoAssetEntryType {
        id: 0,
        name: HakoFixedStringType {
            len: 0,
            data: [0; HAKO_FIXED_STRLEN_MAX + 1],
        },
        asset_type: HakoAssetType::Unknown,
        callback: AssetCallbackType::default(),
    })
}

impl Default for HakoMasterDataType {
    fn default() -> Self {
        Self {
            master_pid: 0,
            state: HakoSimulationStateType::Stopped,
            time_usec: HakoTimeSetType {
                max_delay: 0,
                delta: 0,
                current: 0,
            },
            asset_num: 0,
            assets: zeroed_asset_array(),
            // SAFETY: `assets_ev`, `pdu_meta_data` and `log` are plain-C
            // layouts (integers, bools, fixed arrays — no `fn()` pointers or
            // enums) whose all-zero bit pattern is a valid value. They are
            // multi-megabyte shared-memory buffers, so `zeroed()` stays the
            // cheap correct choice over a `Default` derive.
            assets_ev: unsafe { std::mem::zeroed() },
            pdu_meta_data: unsafe { std::mem::zeroed() },
            log: unsafe { std::mem::zeroed() },
        }
    }
}

/// Shared-memory-backed master-data access layer.
///
/// Rust port of the C++ `hako::data::HakoMasterData` wrapper. The C++ class is
/// a thin handle over the master-data shared-memory segment (`HAKO_SHARED_MEMORY_ID_0`):
/// it keeps a mapped `HakoMasterDataType *`, owns the backing [`HakoSharedMemory`],
/// and lazily constructs the [`HakoPduData`] that views the PDU region embedded in
/// the same segment. It also hosts the data-exclusive master lock (`lock`/`unlock`)
/// that the logging API consults before appending a log entry.
///
/// The port faithfully reproduces the field order, lock bookkeeping, and the
/// log-append queue of the C++ implementation. Platform details (System V shm vs.
/// file-backed mmap) are delegated to [`HakoSharedMemory`], and the PDU region is
/// handed to [`HakoPduData`] exactly as the C++ code does.
pub struct HakoMasterData {
    /// Shared-memory segment backing this master data.
    shmp: HakoSharedMemory,
    /// Pointer to the mapped master-data struct (valid while `shmp` is alive).
    master_datap: *mut HakoMasterDataType,
    /// Views the PDU region embedded in the master-data segment.
    pdu: Option<HakoPduData>,
    /// Current shared-memory type string ("shm" / "mmap").
    shm_type: String,
    /// Asset heartbeat timeout (µs), defaulting to the crate constant.
    asset_timeout_usec: HakoTimeType,
    /// Master lock bookkeeping; the mmap backend uses a no-op lock.
    is_master_locked: bool,
}

// SAFETY: the master-data segment is mapped once per process and stays mapped
// for the whole process lifetime (the C++ port uses a leaked `static
// std::shared_ptr`). Concurrent mutation by the multiple controllers is
// serialized by the master lock, so exposing `HakoMasterData` across threads
// is sound. We therefore blanket it `Send + Sync`.
unsafe impl Send for HakoMasterData {}
unsafe impl Sync for HakoMasterData {}

impl HakoMasterData {
    /// Return a pointer to this `HakoMasterData` wrapper for use by the
    /// process-lifetime controller factories.
    ///
    /// Mirrors the C++ `hako::data::HakoMasterData*` accessor. The controllers
    /// store the resulting `*mut HakoMasterData` and deref it via `&mut *ptr`,
    /// which is sound because the owning `Box` lives for the process lifetime.
    pub fn as_ptr(&self) -> *mut Self {
        self as *const Self as *mut Self
    }

    /// Shared reference to the mapped master-data struct.
    ///
    /// The single safe accessor through which every field access in this
    /// module flows: the raw `master_datap` pointer stays private and the
    /// deref happens exactly here. The pointer is non-null while attached
    /// (`is_attached()`), and the backing segment is mapped for the whole
    /// process lifetime, so the returned reference is valid for `&self`.
    /// Callers must not access fields before `init()`/`load()` succeeded.
    #[inline]
    fn data(&self) -> &HakoMasterDataType {
        // SAFETY: `master_datap` is set by init()/load() to the mapped
        // segment start and only nulled in destroy(); the mapping outlives
        // `self` (process-lifetime segment).
        unsafe { &*self.master_datap }
    }

    /// Mutable reference to the mapped master-data struct.
    ///
    /// Mutation is serialized by the master lock (same contract as the C++
    /// `master_datap_`), so the exclusive borrow is sound while the caller
    /// holds it. See [`Self::data`] for the validity argument.
    #[inline]
    fn data_mut(&mut self) -> &mut HakoMasterDataType {
        // SAFETY: see `data()`.
        unsafe { &mut *self.master_datap }
    }

    /// Mutable reference to the mapped master-data struct from `&self`.
    ///
    /// For `&self` methods (like [`Self::add_log`]) that mutate the segment
    /// under the master-lock contract: mutation is serialized by the master
    /// lock, exactly as in C++ where `master_datap_` is a mutable pointer
    /// reached through a const object. See [`Self::data_mut`] for the
    /// `&mut self` variant used by locking callers.
    #[inline]
    #[allow(clippy::mut_from_ref)]
    fn shared_data_mut(&self) -> &mut HakoMasterDataType {
        // SAFETY: see `data()`; exclusivity is provided by the master lock,
        // not the borrow checker (same contract as `data_mut`).
        unsafe { &mut *self.master_datap }
    }

    /// Construct a master-data handle, defaulting to `shm`-type segment.
    pub fn new() -> Self {
        Self {
            shmp: HakoSharedMemory::new(),
            master_datap: std::ptr::null_mut(),
            pdu: None,
            shm_type: String::from("shm"),
            asset_timeout_usec: HAKO_ASSET_TIMEOUT_USEC,
            is_master_locked: false,
        }
    }

    /// Shared-memory type string. Mirrors the C++ `get_shm_type()`.
    pub fn get_shm_type(&self) -> &str {
        &self.shm_type
    }

    /// Whether the master-data segment is currently attached (init/load
    /// succeeded and destroy has not run since). The FFI layer consults this
    /// before dereferencing the mapped struct.
    pub fn is_attached(&self) -> bool {
        !self.master_datap.is_null()
    }

    /// Create (and zero) the master-data segment, initializing the master pid.
    ///
    /// Mirrors the C++ `init("shm")`: it allocates a segment of
    /// `sizeof(HakoMasterDataType)` bytes, zeroes it, stamps the master pid from
    /// the current process, then attaches the [`HakoPduData`] view.
    pub fn init(&mut self, shm_type: &str) -> Result<(), String> {
        if !shm_type.is_empty() && shm_type != "shm" {
            self.shm_type = shm_type.to_string();
        }
        let size = std::mem::size_of::<HakoMasterDataType>();
        self.shmp
            .create_memory(HAKO_SHARED_MEMORY_ID_0, size)
            .map_err(|e| format!("HakoMasterData::init: create_memory failed: {e}"))?;
        let mut_datap: *mut u8 = self.shmp.lock_memory(HAKO_SHARED_MEMORY_ID_0);
        if mut_datap.is_null() {
            return Err("HakoMasterData::init: lock_memory returned null".to_string());
        }
        let datap = mut_datap as *mut HakoMasterDataType;
        self.master_datap = datap;
        // Zero the segment, then stamp the master pid from this process.
        // SAFETY: `datap` points at the freshly mapped segment of
        // `size_of::<HakoMasterDataType>()` bytes (mapped by `create_memory`
        // above, still locked for this thread).
        unsafe {
            std::ptr::write_bytes(datap, 0, 1);
        }
        self.data_mut().master_pid = HakoContext::new().get_pid() as u32;
        self.shmp.unlock_memory(HAKO_SHARED_MEMORY_ID_0);
        let pdu_meta = &mut self.data_mut().pdu_meta_data as *mut _;
        self.pdu = Some(HakoPduData::new(pdu_meta));
        Ok(())
    }

    /// Attach to a previously created master-data segment.
    ///
    /// Mirrors the C++ `load()`: returns `true` if already attached, otherwise
    /// opens the segment and attaches the PDU view. Returns `false` if the
    /// segment cannot be opened.
    pub fn load(&mut self, shm_type: &str) -> Result<bool, String> {
        if self.shmp.get_semid(HAKO_SHARED_MEMORY_ID_0) != 0 && self.master_datap.is_null() {
            // Segment never attached; fall through to attach below.
        }
        if !self.master_datap.is_null() {
            return Ok(true);
        }
        if !shm_type.is_empty() && shm_type != "shm" {
            self.shm_type = shm_type.to_string();
        }
        let size = std::mem::size_of::<HakoMasterDataType>();
        let datap: *mut HakoMasterDataType = self
            .shmp
            .load_memory(HAKO_SHARED_MEMORY_ID_0, size)
            .map_err(|e| format!("HakoMasterData::load: load_memory failed: {e}"))?
            as *mut HakoMasterDataType;
        if datap.is_null() {
            return Ok(false);
        }
        self.master_datap = datap;
        let pdu_meta = &mut self.data_mut().pdu_meta_data as *mut _;
        self.pdu = Some(HakoPduData::new(pdu_meta));
        Ok(true)
    }

    /// Destroy the PDU view and detach the shared-memory segment.
    ///
    /// Mirrors the C++ `destroy()`: the segment (id 0) is released and all
    /// state is reset to the unattached defaults.
    pub fn destroy(&mut self) {
        if let Some(pdu) = self.pdu.take() {
            let _ = pdu; // HakoPduData holds only a raw view pointer; nothing to free.
        }
        let _ = self.shmp.destroy_memory(HAKO_SHARED_MEMORY_ID_0);
        self.master_datap = std::ptr::null_mut();
    }

    /// Current master process pid. Mirrors the C++ `get_master_pid()`.
    pub fn get_master_pid(&self) -> u32 {
        self.data().master_pid
    }

    /// Test-only: overwrite the stamped master pid so a single-process test
    /// can simulate a master owned by *another* process (the cross-process
    /// rpc / asset-event paths key off this field).
    #[cfg(test)]
    pub fn set_master_pid_for_test(&mut self, pid: u32) {
        self.data_mut().master_pid = pid;
    }

    /// Semaphore id coordinating the master lock on segment 0.
    pub fn get_semid(&self) -> i32 {
        self.shmp.get_semid(HAKO_SHARED_MEMORY_ID_0)
    }

    /// Acquire the data-exclusive master lock.
    ///
    /// Mirrors the C++ `lock()`: engages the shared-memory lock on segment 0 and
    /// records `is_master_locked = true`.
    pub fn lock(&mut self) {
        self.shmp.lock_memory(HAKO_SHARED_MEMORY_ID_0);
        self.is_master_locked = true;
    }

    /// Release the data-exclusive master lock.
    ///
    /// Mirrors the C++ `unlock()`: disengages the shared-memory lock on segment 0
    /// and records `is_master_locked = false`.
    pub fn unlock(&mut self) {
        self.is_master_locked = false;
        self.shmp.unlock_memory(HAKO_SHARED_MEMORY_ID_0);
    }

    /// Whether the master lock is currently held.
    pub fn is_locked(&self) -> bool {
        self.is_master_locked
    }

    /// Copy the time configuration out of shared memory under lock.
    ///
    /// Mirrors the C++ `get_time()`.
    pub fn get_time(&mut self) -> HakoTimeSetType {
        self.lock();
        let timeset = self.data().time_usec;
        self.unlock();
        timeset
    }

    /// Mutable reference to the time configuration in shared memory.
    ///
    /// Mirrors the C++ `ref_time_nolock()`. The caller must hold the master lock.
    pub fn ref_time_nolock(&mut self) -> &mut HakoTimeSetType {
        &mut self.data_mut().time_usec
    }

    /// Mutable reference to the simulation state in shared memory.
    ///
    /// Mirrors the C++ `ref_state_nolock()`.
    pub fn ref_state_nolock(&mut self) -> &mut HakoSimulationStateType {
        &mut self.data_mut().state
    }

    /// Set the asset heartbeat timeout (µs).
    ///
    /// Mirrors the C++ `set_asset_timeout_usec()`.
    pub fn set_asset_timeout_usec(&mut self, timeout_usec: HakoTimeType) {
        self.asset_timeout_usec = timeout_usec;
    }

    /// Stamp the update-time of asset `id` to "now".
    ///
    /// Mirrors the C++ `update_asset_time()`.
    pub fn update_asset_time(&mut self, id: HakoAssetIdType) {
        if (0..HAKO_DATA_MAX_ASSET_NUM as HakoAssetIdType).contains(&id)
            && self.data().assets[id as usize].asset_type != HakoAssetType::Unknown
        {
            self.data_mut().assets_ev[id as usize].update_time = hako_get_clock();
        }
    }

    /// Allocate an asset slot, returning its id (or `-1` on failure).
    ///
    /// Mirrors the C++ `alloc_asset()`: a slot is only allocated while the
    /// simulation is `Stopped`, the name is not already registered, and there is
    /// room (`asset_num < HAKO_DATA_MAX_ASSET_NUM`).
    pub fn alloc_asset(
        &mut self,
        name: &str,
        asset_type: HakoAssetType,
        callback: Option<&AssetCallbackType>,
    ) -> HakoAssetIdType {
        if asset_type == HakoAssetType::Unknown {
            return -1;
        }
        if name.len() > HAKO_FIXED_STRLEN_MAX {
            return -1;
        }
        let mut id: HakoAssetIdType = -1;
        self.lock();
        let st = *self.ref_state_nolock();
        let name_reg = self.get_asset_nolock(name).is_some();
        let count = self.data().asset_num as usize;
        if st == HakoSimulationStateType::Stopped && !name_reg && count < HAKO_DATA_MAX_ASSET_NUM {
            for i in 0..HAKO_DATA_MAX_ASSET_NUM {
                if self.data().assets[i].asset_type == HakoAssetType::Unknown {
                    // `data_mut()` borrows the mapped struct directly, so every
                    // write below lands in the shared-memory slot. (An earlier
                    // port bound `&mut` to a discarded rvalue of the field
                    // access instead of the slot itself, so the asset name was
                    // written to dead stack memory and every lookup failed.
                    // See git history.)
                    let master = self.data_mut();
                    master.assets[i].id = i as HakoAssetIdType;
                    master.assets[i].asset_type = asset_type;
                    master.assets[i].callback = match callback {
                        Some(cb) => *cb,
                        None => AssetCallbackType::default(),
                    };
                    master.assets_ev[i].semid = -1;
                    master.assets_ev[i].pid = HakoContext::new().get_pid() as u32;
                    master.assets_ev[i].ctime = 0;
                    self.update_asset_time(i as HakoAssetIdType);
                    if let Ok(()) = hako_string2fixed(name, &mut self.data_mut().assets[i].name) {
                        // name copied into fixed buffer
                    }
                    self.data_mut().asset_num += 1;
                    id = i as HakoAssetIdType;
                    break;
                }
            }
        }
        self.unlock();
        id
    }

    /// Return the asset id registered by this process (or `-1`).
    ///
    /// Mirrors the C++ `get_asset_id()`.
    pub fn get_asset_id(&self) -> HakoAssetIdType {
        let pid = HakoContext::new().get_pid() as u32;
        let mut id: HakoAssetIdType = -1;
        for i in 0..HAKO_DATA_MAX_ASSET_NUM {
            if self.data().assets[i].asset_type != HakoAssetType::Unknown
                && self.data().assets_ev[i].pid == pid
            {
                id = i as HakoAssetIdType;
                break;
            }
        }
        id
    }

    /// Free (unregister) the asset named `name`.
    ///
    /// Mirrors the C++ `free_asset()`: only succeeds while `Stopped` or `Error`.
    pub fn free_asset(&mut self, name: &str) -> bool {
        let mut ret = false;
        self.lock();
        if matches!(
            *self.ref_state_nolock(),
            HakoSimulationStateType::Stopped | HakoSimulationStateType::Error
        ) {
            if let Some(entry) = self.get_asset_nolock(name) {
                // Copy the id out before re-borrowing the segment mutably.
                let entry_id = entry.id as usize;
                let master = self.data_mut();
                master.assets[entry_id].asset_type = HakoAssetType::Unknown;
                master.asset_num -= 1;
                ret = true;
            }
        }
        self.unlock();
        ret
    }

    /// Borrow the asset entry at index `id` (in range and registered).
    ///
    /// Mirrors the C++ `get_asset(id)` which returns `&this->master_datap_->assets[id]`,
    /// i.e. a reference into the shared-memory segment (not a copy).
    pub fn get_asset(&self, id: HakoAssetIdType) -> Option<&HakoAssetEntryType> {
        if (0..HAKO_DATA_MAX_ASSET_NUM as HakoAssetIdType).contains(&id)
            && self.data().assets[id as usize].asset_type != HakoAssetType::Unknown
        {
            Some(&self.data().assets[id as usize])
        } else {
            None
        }
    }

    /// Borrow the asset event entry at index `id` (registered).
    ///
    /// Mirrors the C++ `get_asset_event_nolock(id)`.
    pub fn get_asset_event_nolock(&self, id: HakoAssetIdType) -> Option<&HakoAssetEntryEventType> {
        if (0..HAKO_DATA_MAX_ASSET_NUM as HakoAssetIdType).contains(&id)
            && self.data().assets[id as usize].asset_type != HakoAssetType::Unknown
        {
            Some(&self.data().assets_ev[id as usize])
        } else {
            None
        }
    }

    /// Mutably borrow the asset event entry at index `id` (registered).
    ///
    /// Some call sites (notably `notify`) need to write back into the shared
    /// master-data segment — stamping the event and clearing the feedback flag —
    /// which a shared borrow cannot express. This mirrors the C++ non-const
    /// access to `assets_ev[i]`. The caller must hold the master lock; the
    /// field access is therefore unsafely mutable.
    pub fn mut_get_asset_event_nolock(
        &mut self,
        id: HakoAssetIdType,
    ) -> Option<&mut HakoAssetEntryEventType> {
        if (0..HAKO_DATA_MAX_ASSET_NUM as HakoAssetIdType).contains(&id)
            && self.data().assets[id as usize].asset_type != HakoAssetType::Unknown
        {
            Some(&mut self.data_mut().assets_ev[id as usize])
        } else {
            None
        }
    }

    /// Borrow the asset entry named `name` (registered).
    ///
    /// Mirrors the C++ `get_asset_nolock(name)`.
    pub fn get_asset_nolock(&self, name: &str) -> Option<&HakoAssetEntryType> {
        for i in 0..HAKO_DATA_MAX_ASSET_NUM {
            let entry = &self.data().assets[i];
            if entry.asset_type == HakoAssetType::Unknown {
                continue;
            }
            let stored = hako_fixed2string(&entry.name);
            if stored == name {
                return Some(&self.data().assets[i]);
            }
        }
        None
    }

    /// Whether every registered asset has already fed back its event.
    ///
    /// Mirrors the C++ `is_all_feedback_nolock()`.
    pub fn is_all_feedback_nolock(&self) -> bool {
        let mut ret = true;
        for i in 0..HAKO_DATA_MAX_ASSET_NUM {
            let entry = &self.data().assets[i];
            if entry.asset_type == HakoAssetType::Unknown {
                continue;
            }
            if !self.data().assets_ev[i].event_feedback {
                ret = false;
                break;
            }
        }
        ret
    }

    /// Whether asset `id` has not updated within the heartbeat timeout.
    ///
    /// Mirrors the C++ `is_asset_timeout_nolock()`.
    pub fn is_asset_timeout_nolock(&self, id: HakoAssetIdType) -> bool {
        if !(0..HAKO_DATA_MAX_ASSET_NUM as HakoAssetIdType).contains(&id) {
            return false;
        }
        let timeout = if self.asset_timeout_usec <= 0 {
            HAKO_ASSET_TIMEOUT_USEC
        } else {
            self.asset_timeout_usec
        };
        hako_clock_is_timeout(self.data().assets_ev[id as usize].update_time, timeout)
    }

    /// Collect the `ctime` of every registered asset.
    ///
    /// Mirrors the C++ `get_asset_times()`.
    pub fn get_asset_times(&self, asset_times: &mut Vec<HakoTimeType>) {
        for i in 0..HAKO_DATA_MAX_ASSET_NUM {
            let entry = &self.data().assets[i];
            if entry.asset_type == HakoAssetType::Unknown {
                continue;
            }
            asset_times.push(self.data().assets_ev[i].ctime);
        }
    }

    /// Collect the names of every registered asset.
    ///
    /// Mirrors the C++ `get_asset_names()`.
    pub fn get_asset_names(&self, asset_names: &mut Vec<String>) {
        for i in 0..HAKO_DATA_MAX_ASSET_NUM {
            let entry = &self.data().assets[i];
            if entry.asset_type == HakoAssetType::Unknown {
                continue;
            }
            asset_names.push(hako_fixed2string(&self.data().assets[i].name));
        }
    }

    /// Zero every registered asset's `ctime`.
    ///
    /// Mirrors the C++ `reset_asset_ctime_nolock()`.
    pub fn reset_asset_ctime_nolock(&mut self) {
        for i in 0..HAKO_DATA_MAX_ASSET_NUM {
            let entry = &self.data().assets[i];
            if entry.asset_type == HakoAssetType::Unknown {
                continue;
            }
            self.data_mut().assets_ev[i].ctime = 0;
        }
    }

    /// Views the PDU region embedded in the master-data segment.
    pub fn get_pdu_data(&self) -> &HakoPduData {
        self.pdu
            .as_ref()
            .expect("HakoMasterData: pdu view not attached")
    }

    /// Mutably views the PDU region, for callers that mutate it (e.g.
    /// `create_local_channel`).
    pub fn get_pdu_data_mut(&mut self) -> &mut HakoPduData {
        self.pdu
            .as_mut()
            .expect("HakoMasterData: pdu view not attached")
    }

    /// Reset the PDU region (clear channels / maps).
    ///
    /// Mirrors the C++ `destroy_pdu_data()` without releasing the segment.
    /// The C++ reference fires `master_ext_->on_pdu_data_reset()` *before*
    /// `pdu_datap_->reset()` (`hako_master_data.hpp`), which clears the
    /// service-protocol run flags for the run being torn down; fire the
    /// registered C++ hook at the same point.
    pub fn destroy_pdu_data(&mut self) {
        fire_on_pdu_data_reset();
        if let Some(pdu) = self.pdu.as_mut() {
            pdu.reset();
        }
    }

    /// (Re)build the PDU channel table to match the current asset count.
    ///
    /// Mirrors the C++ `create_pdu_data()`. The C++ reference fires
    /// `master_ext_->on_pdu_data_create()` inside `HakoPduData::create()`
    /// after the payload region is zeroed (`hako_pdu_data.hpp`), bumping
    /// `run_generation` and clearing the previous run's service flags; fire
    /// the registered C++ hook at the same point (after `create()` returns).
    pub fn create_pdu_data(&mut self) {
        let asset_num = self.data().asset_num;
        if let Some(pdu) = self.pdu.as_mut() {
            pdu.create(asset_num);
        }
        fire_on_pdu_data_create();
    }

    /// Attach the PDU payload region without zeroing it.
    ///
    /// Mirrors the C++ `get_pdu_data()->load(false)` on the Runnable->Running
    /// transition under `FIX_PDU_CREATE_TIMING`: the segment was already
    /// created (and zeroed) by `create_pdu_data()` on the Start event, so the
    /// conductor must only map it here — re-creating it would wipe live data.
    pub fn load_pdu_data(&mut self) {
        if let Some(pdu) = self.pdu.as_mut() {
            pdu.load();
        }
    }

    /// Append a formatted log entry to the shared-memory log queue.
    ///
    /// Mirrors the C++ `add_log()`: entries are bounded to
    /// `HAKO_LOGGER_ENTRYSIZE` bytes and the index advances under the master
    /// lock. Once the queue holds `HAKO_LOGGER_LOGNUM` entries, further logs
    /// are dropped (the C++ original stops the same way; the index does not
    /// wrap).
    pub fn add_log(&self, format: &str, args: &[std::fmt::Arguments<'_>]) {
        if self.data().log.index as usize >= HAKO_LOGGER_LOGNUM {
            return;
        }
        let mut formatted = String::new();
        use std::fmt::Write;
        let _ = write!(formatted, "{}", format);
        for arg in args {
            let _ = write!(formatted, "{arg}");
        }
        // NUL-terminate into the fixed-size buffer, matching C++ vsnprintf semantics.
        let bytes = formatted.as_bytes();
        let len = bytes.len().min(HAKO_LOGGER_ENTRYSIZE - 1);
        let master = self.shared_data_mut();
        let idx = master.log.index as usize;
        let dst = &mut master.log.data[idx][..len];
        for (d, &b) in dst.iter_mut().zip(bytes) {
            *d = b as std::ffi::c_char;
        }
        master.log.data[idx][len] = 0;
        master.log.index += 1;
    }

    /// Append a leveled log entry, prepending "[LEVEL [file:line func]]".
    ///
    /// Mirrors the C++ `add_log_internal()`.
    pub fn add_log_internal(
        &self,
        level: &str,
        file: &str,
        line: u32,
        function: &str,
        format: &str,
    ) {
        let new_format = format!("[{level} [{file}:{line} {function}]] {format}");
        self.add_log(&new_format, &[]);
    }

    /// Print all log entries from the shared-memory log queue to stdout.
    ///
    /// Mirrors the C++ `print_log()`.
    pub fn print_log(&self) {
        // `log.index` lives in shared memory; clamp to the queue capacity so a
        // corrupt value cannot drive the slice index out of bounds.
        let index = min(self.data().log.index as usize, HAKO_LOGGER_LOGNUM);
        for i in 0..index {
            let entry = &self.data().log.data[i];
            let len = entry
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(HAKO_LOGGER_ENTRYSIZE);
            // SAFETY: c_char and u8 share size/alignment and every bit
            // pattern is a valid u8 — a plain byte view of the char buffer.
            let bytes = unsafe { std::slice::from_raw_parts(entry.as_ptr() as *const u8, len) };
            let s = std::str::from_utf8(bytes).unwrap_or_default();
            println!("{s}");
        }
    }
    /// Print the master data state to stdout.
    ///
    /// Mirrors the C++ `print_master_data()`: dumps the simulation state,
    /// master pid, asset table and PDU summary. This is a debug helper.
    pub fn print_master_data(&self) {
        let state = self.data().state;
        let master_pid = self.data().master_pid;
        println!("print_master_data: master_pid={master_pid} state={state:?}");
        for i in 0..HAKO_DATA_MAX_ASSET_NUM {
            let entry = &self.data().assets[i];
            if entry.asset_type == HakoAssetType::Unknown {
                continue;
            }
            let name = hako_fixed2string(&entry.name);
            println!(
                "  asset[{i}] id={} name=\"{name}\" type={:?}",
                entry.id, entry.asset_type
            );
        }
    }
}

impl Default for HakoMasterData {
    fn default() -> Self {
        Self::new()
    }
}
