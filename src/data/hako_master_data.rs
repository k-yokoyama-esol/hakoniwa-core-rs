//! Master data structures and shared memory management

use crate::data::hako_base_data::{HakoTimeSetType, HakoAssetEntryType, HakoAssetEntryEventType};
use crate::types::hako_types::HakoSimulationStateType;

pub const HAKO_DATA_MAX_ASSET_NUM: usize = 64;
pub const HAKO_SHARED_MEMORY_ID_0: i32 = 0;
pub const HAKO_SHARED_MEMORY_ID_1: i32 = 1;

/// PDU metadata for shared memory
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HakoPduMetaDataType {
    pub channel_num: u32,
    pub pdu_size: u32,
    pub _padding: [u8; 4],
}

/// Log data for debugging
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HakoLogDataType {
    pub log_buffer: [u8; 4096],
    pub log_pos: u32,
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
            pdu_meta_data: HakoPduMetaDataType {
                channel_num: 0,
                pdu_size: 0,
                _padding: [0; 4],
            },
            log: HakoLogDataType {
                log_buffer: [0; 4096],
                log_pos: 0,
            },
        }
    }
}
