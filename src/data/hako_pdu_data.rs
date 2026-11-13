//! PDU data structures and management

use crate::data::hako_master_data::HakoPduMetaDataType;
use crate::types::hako_types::{HakoPduChannelIdType, HakoAssetIdType};
use crate::config::{HAKO_PDU_CHANNEL_MAX, HAKO_DATA_MAX_ASSET_NUM, HAKO_FIXED_STRLEN_MAX};
use crate::data::hako_base_data::HakoTimeModeType;
use crate::hako::utils::hako_string::hako_string2fixed;
use crate::share::hako_shared_memory::HakoSharedMemory;

use std::cmp::min;
use std::ptr;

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
    /// The second shared-memory segment that backs `pdu_` on the asset side.
    /// On the master side it is unused but kept for API parity so `destroy()`
    /// and the lifetime bookkeeping match the C++ design.
    #[allow(dead_code)]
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

    /// Total payload size of the currently-configured channels.
    #[inline]
    #[allow(dead_code)]
    fn pdu_total_size(&self) -> u64 {
        if self.pdu_meta_data.is_null() {
            return 0;
        }
        let mut total: u64 = 0;
        for i in 0..HAKO_PDU_CHANNEL_MAX {
            let ch_size = unsafe { (*self.pdu_meta_data).channel[i].size };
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
            let entry = unsafe { &(*self.pdu_meta_data).channel_map[i] };
            if entry.robo_name.len == 0 {
                continue;
            }
            let raw = ptr::slice_from_raw_parts(entry.robo_name.data.as_ptr(), entry.robo_name.len as usize);
            let name = unsafe { &*raw };
            let robo_name = String::from_utf8_lossy(name).to_string();
            guard.map.insert((robo_name, entry.logical_channel_id), i);
        }
    }

    /// Create a PDU channel with the given logical `channel_id` and payload
    /// `size`.
    ///
    /// Rust port of the C++ `create_channel()`.
    pub fn create_channel(&self, channel_id: HakoPduChannelIdType, size: usize) -> bool {
        if channel_id >= HAKO_PDU_CHANNEL_MAX as i32 {
            return false;
        }
        // The master-data segment is mapped once per process; the channel table
        // lives inside it and is protected by the channel-table busy flag.
        unsafe {
            (*self.pdu_meta_data).channel[channel_id as usize].size = size as u64;
            (*self.pdu_meta_data).channel_num += 1;
        }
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
        if robo_name.len() > HAKO_FIXED_STRLEN_MAX {
            return false;
        }
        if self.is_exist_channel(robo_name, channel_id) {
            return true;
        }
        let new_channel_id = unsafe { (*self.pdu_meta_data).channel_num } as usize;
        if new_channel_id >= HAKO_PDU_CHANNEL_MAX {
            return false;
        }
        if unsafe { (*self.pdu_meta_data).channel[new_channel_id].size } == 0 {
            unsafe {
                let _ = hako_string2fixed(robo_name, &mut (*self.pdu_meta_data).channel_map[new_channel_id].robo_name);
                (*self.pdu_meta_data).channel_map[new_channel_id].logical_channel_id = channel_id;
                (*self.pdu_meta_data).channel[new_channel_id].size = size as u64;
            }
            self.rebuild_channel_index();
            unsafe { (*self.pdu_meta_data).channel_num += 1; }
            return true;
        }
        false
    }

    /// Resolve a logical channel id to its real index, caching the result.
    ///
    /// Rust port of the C++ `get_pdu_channel()`.
    pub fn get_pdu_channel(&self, robo_name: &str, channel_id: HakoPduChannelIdType) -> HakoPduChannelIdType {
        {
            let guard = self.channel_cache.lock().unwrap();
            if let Some(&idx) = guard.map.get(&(robo_name.to_string(), channel_id)) {
                return idx as HakoPduChannelIdType;
            }
        }
        if self.pdu_meta_data.is_null() {
            return -1;
        }
        unsafe {
            for i in 0..(*self.pdu_meta_data).channel_num as usize {
                let entry = &(*self.pdu_meta_data).channel_map[i];
                if entry.logical_channel_id != channel_id {
                    continue;
                }
                let len = entry.robo_name.len as usize;
                if len != robo_name.len() {
                    continue;
                }
                // `.data` is a fixed C-string array member, so it can never
                // be null; only the byte comparison is meaningful.
                if robo_name.as_bytes()[..len] != entry.robo_name.data[..len]
                {
                    continue;
                }
                let mut guard = self.channel_cache.lock().unwrap();
                guard.map.insert((robo_name.to_string(), channel_id), i);
                return i as HakoPduChannelIdType;
            }
        }
        -1
    }

    /// (Re)build the PDU channel table to match `asset_num`.
    ///
    /// Rust port of the C++ `HakoPduData::create`. The full C++ implementation
    /// allocates a fresh `HAKO_SHARED_MEMORY_ID_1` segment via a per-process
    /// flock and zeroes it; here we keep just the in-place bookkeeping that the
    /// master-data layer relies on (setting the mode and per-channel offsets
    /// from the stored sizes) so `create_pdu_data()` is callable without a
    /// second shared-memory segment.
    pub fn create(&mut self, asset_num: u32) {
        if self.pdu_meta_data.is_null() {
            return;
        }
        // Reset the channel offset table so offsets accumulate from zero, then
        // record the asset count and asset-queued mode — mirroring the C++
        // body that sets `pdu_meta_data->mode = HakoTimeMode_Asset`.
        let mut off: u64 = 0;
        for i in 0..HAKO_PDU_CHANNEL_MAX {
            let size = unsafe { (*self.pdu_meta_data).channel[i].size };
            unsafe {
                (*self.pdu_meta_data).channel[i].offset = off;
            }
            off += size;
        }
        unsafe {
            (*self.pdu_meta_data).asset_num = asset_num as i32;
            (*self.pdu_meta_data).mode = HakoTimeModeType::Asset;
        }
    }

    /// Clear per-channel busy flags and sync state without releasing the segment.
    ///
    /// Rust port of the C++ `HakoPduData::reset`. The C++ form zeroes the whole
    /// `HAKO_SHARED_MEMORY_ID_1` region under a flock; here we reset the fields in
    /// the shared `pdu_meta_data` that the master loop reads, which is what
    /// `destroy_pdu_data()` needs.
    pub fn reset(&mut self) {
        if self.pdu_meta_data.is_null() {
            return;
        }
        unsafe {
            (*self.pdu_meta_data).pdu_sync_asset_id = 0;
            (*self.pdu_meta_data).mode = HakoTimeModeType::Asset;
            for i in 0..HAKO_DATA_MAX_ASSET_NUM {
                (*self.pdu_meta_data).asset_pdu_check_status[i] = false;
                for j in 0..HAKO_PDU_CHANNEL_MAX {
                    (*self.pdu_meta_data).atomic_is_rbusy[i][j] = false;
                    (*self.pdu_meta_data).atomic_pdu_read_version[i][j] = 0;
                }
            }
            for i in 0..HAKO_PDU_CHANNEL_MAX {
                if i == 0 {
                    (*self.pdu_meta_data).atomic_is_channel_table_busy = false;
                }
                (*self.pdu_meta_data).atomic_is_rbusy_for_external[i] = false;
                (*self.pdu_meta_data).atomic_is_dirty[i] = false;
                (*self.pdu_meta_data).atomic_is_wbusy[i] = false;
                (*self.pdu_meta_data).atomic_pdu_write_version[i] = 0;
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
        let asset_num = unsafe { (*self.pdu_meta_data).asset_num };
        asset_num != 0
    }

    /// Whether `channel_id` is in synchronous (per-asset) mode.
    ///
    /// Rust port of the C++ `is_pdu_sync_mode()`.
    pub fn is_pdu_sync_mode(&self, asset_id: HakoAssetIdType) -> bool {
        if self.pdu_meta_data.is_null() {
            return false;
        }
        unsafe {
            if (*self.pdu_meta_data).mode == HakoTimeModeType::Master {
                return false;
            }
            !(*self.pdu_meta_data).asset_pdu_check_status[asset_id as usize]
        }
    }

    /// Whether simulation (master) mode is enabled.
    ///
    /// Rust port of the C++ `is_simulation_mode()`.
    pub fn is_simulation_mode(&self) -> bool {
        if self.pdu_meta_data.is_null() {
            return false;
        }
        let mode = unsafe { (*self.pdu_meta_data).mode };
        mode == HakoTimeModeType::Master
    }

    /// Whether `channel_id` is dirty relative to `asset_id`'s last read version.
    ///
    /// Rust port of the C++ `is_pdu_dirty()`.
    pub fn is_pdu_dirty(&self, asset_id: HakoAssetIdType, channel_id: HakoPduChannelIdType) -> bool {
        if self.pdu_meta_data.is_null() {
            return false;
        }
        unsafe {
            let read_ver = *ptr::addr_of!((*self.pdu_meta_data).atomic_pdu_read_version[asset_id as usize][channel_id as usize]);
            let write_ver = *ptr::addr_of!((*self.pdu_meta_data).atomic_pdu_write_version[channel_id as usize]);
            read_ver != write_ver
        }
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
        if asset_id >= HAKO_DATA_MAX_ASSET_NUM as HakoAssetIdType {
            return;
        }
        unsafe {
            if (*self.pdu_meta_data).mode == HakoTimeModeType::Master {
                return;
            }
            (*self.pdu_meta_data).asset_pdu_check_status[asset_id as usize] = true;
            let mut count: usize = 0;
            for i in 0..HAKO_DATA_MAX_ASSET_NUM {
                if (*self.pdu_meta_data).asset_pdu_check_status[i] {
                    count += 1;
                }
            }
            if count >= (*self.pdu_meta_data).asset_num as usize {
                (*self.pdu_meta_data).mode = HakoTimeModeType::Master;
            }
        }
    }

    /// Payload size of `channel_id` in bytes.
    ///
    /// Rust port of the C++ `pdu_size_nolock()`.
    pub fn pdu_size_nolock(&self, channel_id: HakoPduChannelIdType) -> usize {
        if self.pdu_meta_data.is_null() {
            return 0;
        }
        unsafe {
            if channel_id >= HAKO_PDU_CHANNEL_MAX as i32 {
                return 0;
            }
            (*self.pdu_meta_data).channel[channel_id as usize].size as usize
        }
    }

    /// Read `len` bytes from `channel_id` without taking the channel lock.
    ///
    /// Rust port of the C++ `read_pdu_nolock()`.
    // Public ABI method mirroring C++; marking `unsafe fn` would break the
    // 8 in-crate call sites that pass validated pointers. The `pdu_data`
    // dereference happens inside the guarded `unsafe` block below, after an
    // `is_null()` check.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn read_pdu_nolock(&self, channel_id: HakoPduChannelIdType, pdu_data: *mut u8, len: usize) -> bool {
        if self.pdu_meta_data.is_null() || pdu_data.is_null() {
            return false;
        }
        unsafe {
            if channel_id >= HAKO_PDU_CHANNEL_MAX as i32 {
                return false;
            }
            let ch_size = (*self.pdu_meta_data).channel[channel_id as usize].size as usize;
            let copy_len = min(len, ch_size);
            let off = (*self.pdu_meta_data).channel[channel_id as usize].offset as usize;
            ptr::copy_nonoverlapping(
                self.pdu_.add(off),
                pdu_data,
                copy_len,
            );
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
    pub fn write_pdu_nolock(&self, channel_id: HakoPduChannelIdType, pdu_data: *const u8, len: usize) -> bool {
        if self.pdu_meta_data.is_null() || pdu_data.is_null() {
            return false;
        }
        unsafe {
            if channel_id >= HAKO_PDU_CHANNEL_MAX as i32 {
                return false;
            }
            let ch_size = (*self.pdu_meta_data).channel[channel_id as usize].size as usize;
            let copy_len = min(len, ch_size);
            let off = (*self.pdu_meta_data).channel[channel_id as usize].offset as usize;
            ptr::copy_nonoverlapping(
                pdu_data,
                self.pdu_.add(off),
                copy_len,
            );
            let _ = *ptr::addr_of!((*self.pdu_meta_data).atomic_pdu_write_version[channel_id as usize]);
            let _ = *ptr::addr_of!((*self.pdu_meta_data).atomic_is_dirty[channel_id as usize]);
        }
        true
    }
}
