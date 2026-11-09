//! PDU data structures and management

use crate::data::hako_master_data::HakoPduMetaDataType;
use crate::types::hako_types::HakoPduChannelIdType;
use crate::config::HAKO_PDU_CHANNEL_MAX;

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
    channel_index: Vec<usize>,
}

impl HakoPduData {
    pub fn new(pdu_meta_data: *mut HakoPduMetaDataType) -> Self {
        Self {
            pdu_meta_data,
            channel_index: Vec::new(),
        }
    }

    pub fn create_channel(&self, channel_id: HakoPduChannelIdType, size: usize) -> bool {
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
}
