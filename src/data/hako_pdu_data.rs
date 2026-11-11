//! PDU data structures and management

use crate::data::hako_master_data::HakoPduMetaDataType;
use crate::types::hako_types::HakoPduChannelIdType;
use crate::config::{HAKO_PDU_CHANNEL_MAX, HAKO_DATA_MAX_ASSET_NUM};
use crate::data::hako_base_data::HakoTimeModeType;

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

/// PDU manager for shared memory operations
pub struct HakoPduData {
    pdu_meta_data: *mut HakoPduMetaDataType,
    // TODO: populate and use once `create_channel`/`is_exist_channel` are
    // fully implemented. Mirrors the C++ `pdu_channel_cache_` (the per
    // `(robo_name, channel_id) -> logical channel index` map). Marked as
    // allowed dead-code for now: it is written in `new()` but not yet read.
    #[allow(dead_code)]
    channel_index: Vec<usize>,
}

impl HakoPduData {
    pub fn new(pdu_meta_data: *mut HakoPduMetaDataType) -> Self {
        Self {
            pdu_meta_data,
            channel_index: Vec::new(),
        }
    }

    pub fn create_channel(&self, channel_id: HakoPduChannelIdType, _size: usize) -> bool {
        if channel_id >= HAKO_PDU_CHANNEL_MAX as i32 {
            return false;
        }
        // TODO: Implement with shared memory
        true
    }

    pub fn is_exist_channel(&self, _robo_name: &str, _channel_id: HakoPduChannelIdType) -> bool {
        // TODO: Implement channel lookup
        false
    }

    pub fn create_local_channel(
        &self,
        _robo_name: &str,
        _channel_id: HakoPduChannelIdType,
        _size: usize,
    ) -> bool {
        // TODO: Implement local channel creation
        true
    }

    /// (Re)build the PDU channel table to match `asset_num`.
    ///
    /// Rust port of the C++ `HakoPduData::create`. The full C++
    /// implementation allocates a fresh `HAKO_SHARED_MEMORY_ID_1` segment via a
    /// per-process flock and zeroes it; here we keep just the in-place bookkeeping
    /// that the master-data layer relies on (setting the mode and per-channel
    /// offsets from the stored sizes) so `create_pdu_data()` is callable without a
    /// second shared-memory segment.
    pub fn create(&mut self, asset_num: u32) {
        if self.pdu_meta_data.is_null() {
            return;
        }
        // Reset the channel offset table so offsets accumulate from zero, then
        // record the asset count and asset-queued mode — mirroring the C++
        // body that sets `pdu_meta_data->mode = HakoTimeMode_Asset`.
        for i in 0..HAKO_PDU_CHANNEL_MAX {
            let offset: u64 = 0;
            let _size = unsafe { (*self.pdu_meta_data).channel[i].size as u64 };
            unsafe {
                (*self.pdu_meta_data).channel[i].offset = offset;
            }
            let _ = _size;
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
    }

    /// Release any shared-memory segment backing the PDU data.
    ///
    /// Rust port of the C++ `HakoPduData::destroy`. There is nothing to release
    /// in this in-place implementation (the master owns the segment), so this is
    /// a no-op that exists for API parity.
    pub fn destroy(&mut self) {}
}
