//! Basic tests for hakoniwa-core-rs

#[cfg(test)]
mod tests {
    use crate::types::hako_types::{HakoFixedStringType, HakoSimulationStateType, HakoAssetIdType};
    use crate::data::hako_base_data::{HakoTimeSetType, HakoAssetType};
    use crate::data::hako_master_data::{HakoMasterDataType, HAKO_DATA_MAX_ASSET_NUM};

    #[test]
    fn test_fixed_string() {
        let s = HakoFixedStringType::from_str("test");
        assert_eq!(s.len, 4);
        assert_eq!(s.as_str(), "test");
    }

    #[test]
    fn test_simulation_state() {
        assert_eq!(HakoSimulationStateType::Stopped as i32, 0);
        assert_eq!(HakoSimulationStateType::Running as i32, 2);
    }

    #[test]
    fn test_asset_type() {
        assert_eq!(HakoAssetType::Unknown as i32, 0);
        assert_eq!(HakoAssetType::Inside as i32, 1);
    }

    #[test]
    fn test_time_set() {
        let time_set = HakoTimeSetType {
            max_delay: 1000,
            delta: 100,
            current: 500,
        };
        assert_eq!(time_set.max_delay, 1000);
        assert_eq!(time_set.delta, 100);
    }

    #[test]
    fn test_master_data_default() {
        // The master-data struct is several MB (PDU busy-flag tables live
        // inside it), so allocate a zeroed box directly on the heap to avoid
        // copying the whole struct through the stack.
        let master_data: Box<HakoMasterDataType> = unsafe {
            let layout = std::alloc::Layout::new::<HakoMasterDataType>();
            let ptr = std::alloc::alloc_zeroed(layout) as *mut HakoMasterDataType;
            assert!(!ptr.is_null());
            Box::from_raw(ptr)
        };
        assert_eq!(master_data.master_pid, 0);
        assert_eq!(master_data.asset_num, 0);
        assert_eq!(master_data.state as i32, 0);
    }

    #[test]
    fn test_max_asset_num() {
        // Must match C++ `HAKO_DATA_MAX_ASSET_NUM` = 16 for ABI.
        assert_eq!(HAKO_DATA_MAX_ASSET_NUM, 16);
    }
}
