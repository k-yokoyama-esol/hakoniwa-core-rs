//! Core types for hakoniwa simulation

use serde::{Deserialize, Serialize};

/// Microseconds since epoch
pub type HakoTimeType = i64;

pub type HakoAssetIdType = i32;
pub type HakoPduChannelIdType = i32;

/// Fixed-length string for shared memory compatibility
#[repr(C)]
#[derive(Debug, Clone)]
pub struct HakoFixedStringType {
    pub len: u32,
    pub data: [u8; 256],
}

impl Default for HakoFixedStringType {
    fn default() -> Self {
        Self {
            len: 0,
            data: [0; 256],
        }
    }
}

impl HakoFixedStringType {
    pub fn from_str(s: &str) -> Self {
        let mut data = [0u8; 256];
        let bytes = s.as_bytes();
        let len = bytes.len().min(255);
        data[..len].copy_from_slice(&bytes[..len]);
        Self {
            len: len as u32,
            data,
        }
    }

    pub fn as_str(&self) -> &str {
        let len = self.len as usize;
        if len == 0 {
            return "";
        }
        std::str::from_utf8(&self.data[..len]).unwrap_or("")
    }
}

/// Asset lifecycle callbacks
#[derive(Debug, Clone, Default)]
pub struct AssetCallbackType {
    pub start: Option<fn()>,
    pub stop: Option<fn()>,
    pub reset: Option<fn()>,
}

/// Simulation state enumeration
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HakoSimulationStateType {
    Stopped = 0,
    Runnable = 1,
    Running = 2,
    Stopping = 3,
    Resetting = 4,
    Error = 5,
    Terminated = 6,
    Any = 7,
    Count = 8,
}

/// Simulation asset event enumeration
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HakoSimulationAssetEventType {
    None = 0,
    Start = 1,
    Stop = 2,
    Reset = 3,
    Error = 4,
    Count = 5,
}

pub const HAKO_FIXED_STRLEN_MAX: usize = 255;
