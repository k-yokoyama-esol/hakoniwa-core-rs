//! Master data structures and shared memory management

use crate::data::hako_base_data::{
    HakoTimeSetType, HakoAssetEntryType, HakoAssetEntryEventType, HakoPduChannelType,
    HakoPduChannelMapType, HakoTimeModeType,
};
use crate::types::hako_types::{
    HakoAssetIdType, HakoPduChannelIdType, HakoSimulationStateType,
};
use crate::config::{HAKO_LOGGER_LOGNUM, HAKO_LOGGER_ENTRYSIZE, HAKO_PDU_CHANNEL_MAX};

/// Maximum number of assets, matching C++ `HAKO_DATA_MAX_ASSET_NUM` (= 16)
/// for binary compatibility with the master/asset process. The canonical
/// definition lives in `crate::config`; re-export it here so array sizes in
/// the shared-memory structs agree with everything else. Overridable at build
/// time via env var `HAKO_DATA_MAX_ASSET_NUM`.
pub use crate::config::HAKO_DATA_MAX_ASSET_NUM;
pub const HAKO_SHARED_MEMORY_ID_0: i32 = 0;
pub const HAKO_SHARED_MEMORY_ID_1: i32 = 1;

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
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HakoLogDataType {
    pub index: i32,
    pub data: [[u8; HAKO_LOGGER_ENTRYSIZE]; HAKO_LOGGER_LOGNUM],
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
            assets: unsafe { std::mem::zeroed() },
            assets_ev: unsafe { std::mem::zeroed() },
            // Both the PDU meta-data and log structs are very large
            // (multi-megabyte) shared-memory buffers; zero them out directly.
            pdu_meta_data: unsafe { std::mem::zeroed() },
            log: unsafe { std::mem::zeroed() },
        }
    }
}
