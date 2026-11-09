//! ABI compatibility regression tests.
//!
//! The entire purpose of this Rust port is binary compatibility with the C++
//! `hakoniwa-core` process that owns the shared-memory layout. These tests
//! assert that our Rust structs have the exact same `sizeof` and field
//! offsets as the C++ reference (captured in `/tmp/abi_offsets.txt` via a C++
//! ABI probe). If anyone changes a struct definition, these tests fail fast.
//!
//! The expected values below were captured from the real C++ headers in
//! `hakoniwa-core-cpp` and are the ground truth for this port.

use std::mem::{offset_of, size_of};

use hakoniwa_core::data::hako_base_data::{
    HakoAssetEntryEventType, HakoAssetEntryType, HakoPduChannelMapType, HakoPduChannelType,
    HakoTimeModeType,
};
use hakoniwa_core::data::hako_master_data::{
    HakoLogDataType, HakoMasterDataType, HakoPduMetaDataType,
};
use hakoniwa_core::types::hako_types::HakoFixedStringType;

#[test]
fn fixed_string_size() {
    // C++ `char data[HAKO_FIXED_STRLEN_MAX + 1]` => 256 + 1 = 257 bytes + u32
    // len. The u32 `len` sits at offset 0; the struct pads to a 4-byte
    // alignment boundary so the total is 264 bytes.
    assert_eq!(size_of::<HakoFixedStringType>(), 264);
    assert_eq!(offset_of!(HakoFixedStringType, len), 0);
}

#[test]
fn log_data_size() {
    // C++ `HakoLogDataType` sizeof == 1_048_580, align 4.
    assert_eq!(size_of::<HakoLogDataType>(), 1_048_580);
    assert_eq!(offset_of!(HakoLogDataType, index), 0);
    assert_eq!(offset_of!(HakoLogDataType, data), 4);
}

#[test]
fn pdu_channel_type_size() {
    // C++ `uint64_t offset; uint64_t size;` => 16 bytes, align 8.
    assert_eq!(size_of::<HakoPduChannelType>(), 16);
    assert_eq!(offset_of!(HakoPduChannelType, offset), 0);
    assert_eq!(offset_of!(HakoPduChannelType, size), 8);
}

#[test]
fn pdu_channel_map_size() {
    // C++ `HakoPduChannelMapType` sizeof == 268, align 4.
    assert_eq!(size_of::<HakoPduChannelMapType>(), 268);
}

#[test]
fn asset_entry_type_layout() {
    // Captured offsets from the C++ ABI probe.
    assert_eq!(offset_of!(HakoAssetEntryType, id), 0);
    assert_eq!(offset_of!(HakoAssetEntryType, name), 4);
    assert_eq!(offset_of!(HakoAssetEntryType, asset_type), 268);
    assert_eq!(offset_of!(HakoAssetEntryType, callback), 272);
}

#[test]
fn asset_entry_event_type_layout() {
    assert_eq!(offset_of!(HakoAssetEntryEventType, pid), 0);
    assert_eq!(offset_of!(HakoAssetEntryEventType, ctime), 8);
    assert_eq!(offset_of!(HakoAssetEntryEventType, update_time), 16);
    assert_eq!(offset_of!(HakoAssetEntryEventType, event), 24);
    assert_eq!(offset_of!(HakoAssetEntryEventType, event_feedback), 28);
    assert_eq!(offset_of!(HakoAssetEntryEventType, semid), 32);
}

#[test]
fn pdu_meta_data_layout() {
    // These offsets pin the field order and are required for ABI compatibility.
    assert_eq!(offset_of!(HakoPduMetaDataType, mode), 0);
    assert_eq!(offset_of!(HakoPduMetaDataType, asset_num), 4);
    assert_eq!(offset_of!(HakoPduMetaDataType, pdu_sync_asset_id), 8);
    assert_eq!(offset_of!(HakoPduMetaDataType, asset_pdu_check_status), 12);
    assert_eq!(offset_of!(HakoPduMetaDataType, channel_num), 28);
    assert_eq!(offset_of!(HakoPduMetaDataType, atomic_is_dirty), 32);
    assert_eq!(offset_of!(HakoPduMetaDataType, atomic_is_rbusy), 8224);
    assert_eq!(
        offset_of!(HakoPduMetaDataType, atomic_is_rbusy_for_external),
        139296
    );
    assert_eq!(offset_of!(HakoPduMetaDataType, atomic_is_wbusy), 147488);
    assert_eq!(
        offset_of!(HakoPduMetaDataType, atomic_is_channel_table_busy),
        155680
    );
    assert_eq!(offset_of!(HakoPduMetaDataType, channel), 155688);
    assert_eq!(offset_of!(HakoPduMetaDataType, atomic_pdu_read_version), 286760);
    assert_eq!(offset_of!(HakoPduMetaDataType, atomic_pdu_write_version), 811048);
    assert_eq!(offset_of!(HakoPduMetaDataType, channel_map), 843816);
}

#[test]
fn master_data_size() {
    // C++ `HakoMasterDataType` sizeof == 4_093_272, align 8. This is the
    // aggregate that everything above must sum to.
    assert_eq!(size_of::<HakoMasterDataType>(), 4_093_272);
    assert_eq!(offset_of!(HakoMasterDataType, master_pid), 0);
    assert_eq!(offset_of!(HakoMasterDataType, state), 4);
    assert_eq!(offset_of!(HakoMasterDataType, time_usec), 8);
    assert_eq!(offset_of!(HakoMasterDataType, asset_num), 32);
    assert_eq!(offset_of!(HakoMasterDataType, assets), 40);
    assert_eq!(offset_of!(HakoMasterDataType, assets_ev), 4776);
    assert_eq!(offset_of!(HakoMasterDataType, pdu_meta_data), 5416);
    assert_eq!(offset_of!(HakoMasterDataType, log), 3_044_688);
}

#[test]
fn time_mode_enum_values() {
    // Pin the simulation-clock-mode enum values.
    assert_eq!(HakoTimeModeType::Master as i32, 0);
    assert_eq!(HakoTimeModeType::Asset as i32, 1);
    assert_eq!(HakoTimeModeType::Num as i32, 2);
}
