//! Base data structures for hakoniwa simulation

use crate::types::hako_types::{
    AssetCallbackType, HakoAssetIdType, HakoFixedStringType, HakoPduChannelIdType, HakoTimeType,
};

/// Time configuration for simulation
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HakoTimeSetType {
    pub max_delay: HakoTimeType,
    pub delta: HakoTimeType,
    pub current: HakoTimeType,
}

/// Asset location type
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HakoAssetType {
    Unknown = 0,
    Inside = 1,
    Outside = 2,
    Count = 3,
}

/// Asset entry in simulation registry
#[repr(C)]
#[derive(Debug, Clone)]
pub struct HakoAssetEntryType {
    pub id: HakoAssetIdType,
    pub name: HakoFixedStringType,
    pub asset_type: HakoAssetType,
    pub callback: AssetCallbackType,
}

/// Asset event types
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HakoAssetEventType {
    None = 0,
    Start = 1,
    Stop = 2,
    Reset = 3,
    Error = 4,
    Count = 5,
}

impl From<HakoAssetEventType> for crate::types::hako_types::HakoSimulationAssetEventType {
    fn from(event: HakoAssetEventType) -> Self {
        match event {
            HakoAssetEventType::None => {
                crate::types::hako_types::HakoSimulationAssetEventType::None
            }
            HakoAssetEventType::Start => {
                crate::types::hako_types::HakoSimulationAssetEventType::Start
            }
            HakoAssetEventType::Stop => {
                crate::types::hako_types::HakoSimulationAssetEventType::Stop
            }
            HakoAssetEventType::Reset => {
                crate::types::hako_types::HakoSimulationAssetEventType::Reset
            }
            HakoAssetEventType::Error => {
                crate::types::hako_types::HakoSimulationAssetEventType::Error
            }
            HakoAssetEventType::Count => {
                crate::types::hako_types::HakoSimulationAssetEventType::Count
            }
        }
    }
}

impl From<crate::api::hako_asset::AssetCallbacks> for crate::types::hako_types::AssetCallbackType {
    fn from(cb: crate::api::hako_asset::AssetCallbacks) -> Self {
        Self {
            start: cb.start,
            stop: cb.stop,
            reset: cb.reset,
        }
    }
}

/// Asset event entry for simulation state tracking
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HakoAssetEntryEventType {
    pub pid: u32,
    pub ctime: HakoTimeType,
    pub update_time: HakoTimeType,
    pub event: HakoAssetEventType,
    pub event_feedback: bool,
    pub semid: i32,
}

// --- PDU channel structures (shared-memory layouts) -------------------------
//
// These mirror the C++ `HakoPduChannelType`, `HakoPduChannelMapType` and
// `HakoTimeModeType` definitions so the PDU meta-data struct stays ABI-compatible.

/// Logical PDU channel descriptor: offset + size within the PDU data segment.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HakoPduChannelType {
    pub offset: u64,
    pub size: u64,
}

/// Logical PDU channel map entry: robot name and its logical channel id.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HakoPduChannelMapType {
    pub robo_name: HakoFixedStringType,
    pub logical_channel_id: HakoPduChannelIdType,
}

/// Time control mode for the simulation clock.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HakoTimeModeType {
    Master = 0,
    Asset = 1,
    Num = 2,
}

/// Atomic operations for shared memory
pub mod atomic_ops {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    #[inline]
    pub fn atomic_load_bool(p: &AtomicBool) -> bool {
        p.load(Ordering::Acquire)
    }

    #[inline]
    pub fn atomic_store_bool(p: &AtomicBool, v: bool) {
        p.store(v, Ordering::Release)
    }

    #[inline]
    pub fn atomic_exchange_bool(p: &AtomicBool, v: bool) -> bool {
        p.swap(v, Ordering::AcqRel)
    }

    #[inline]
    pub fn atomic_load_u32(p: &AtomicU32) -> u32 {
        p.load(Ordering::Acquire)
    }

    #[inline]
    pub fn atomic_store_u32(p: &AtomicU32, v: u32) {
        p.store(v, Ordering::Release)
    }

    #[inline]
    pub fn atomic_fetch_add_u32(p: &AtomicU32, inc: u32) -> u32 {
        p.fetch_add(inc, Ordering::Release)
    }

    #[inline]
    pub fn cpu_relax() {
        #[cfg(target_arch = "x86_64")]
        {
            std::arch::x86_64::_mm_pause();
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            std::thread::yield_now();
        }
    }
}

/// Spinlock for shared memory access
pub mod spinlock {
    use crate::data::hako_base_data::atomic_ops;

    pub fn spin_lock_bool(lock: &std::sync::atomic::AtomicBool) {
        let mut spins = 0u32;
        while atomic_ops::atomic_exchange_bool(lock, true) {
            if spins >= 64 {
                spins = 0;
                std::thread::yield_now();
            } else {
                atomic_ops::cpu_relax();
                spins += 1;
            }
        }
    }

    pub fn spin_unlock_bool(lock: &std::sync::atomic::AtomicBool) {
        atomic_ops::atomic_store_bool(lock, false);
    }
}
