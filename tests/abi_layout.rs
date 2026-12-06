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
    assert_eq!(
        offset_of!(HakoPduMetaDataType, atomic_pdu_read_version),
        286760
    );
    assert_eq!(
        offset_of!(HakoPduMetaDataType, atomic_pdu_write_version),
        811048
    );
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

#[test]
fn shared_memory_meta_header_layout() {
    // C++ `hako::utils::SharedMemoryMetaDataType` (read directly by hako-cmd's
    // dump_meta / runtime_probe): magic u32@0, version u32@4, shm_id i32@8,
    // sem_id i32@12, data_size u64@16, char data[4]@24, sizeof 32 (align 8).
    // The live Rust struct mirrors the meaningful prefix (no `data[4]`); the
    // payload starts at C++ `data[0]` == offset 24, and the backing file
    // reserves the full 32-byte header.
    use hakoniwa_core::share::hako_shared_memory::{
        SharedMemoryMetaDataType, SHARED_MEMORY_META_HEADER_SIZE, SHARED_MEMORY_PAYLOAD_OFFSET,
    };
    assert_eq!(size_of::<SharedMemoryMetaDataType>(), 24);
    assert_eq!(offset_of!(SharedMemoryMetaDataType, magic), 0);
    assert_eq!(offset_of!(SharedMemoryMetaDataType, version), 4);
    assert_eq!(offset_of!(SharedMemoryMetaDataType, shm_id), 8);
    assert_eq!(offset_of!(SharedMemoryMetaDataType, sem_id), 12);
    assert_eq!(offset_of!(SharedMemoryMetaDataType, data_size), 16);
    assert_eq!(SHARED_MEMORY_META_HEADER_SIZE, 32);
    assert_eq!(SHARED_MEMORY_PAYLOAD_OFFSET, 24);
}

#[test]
fn master_lock_metadata_layout() {
    // On-disk flock master-lock metadata (48 bytes, shared with the C++
    // `master_lock_metadata` on-disk format): magic u32@0, version u16@4,
    // size u16@6, state u32@8, reserved u32@12, owner_pid i64@16,
    // owner_start_token u64@24, generation u64@32, checksum u64@40.
    use hakoniwa_core::hako::utils::hako_share::r#impl::hako_sem_flock::master_lock_metadata;
    assert_eq!(size_of::<master_lock_metadata>(), 48);
    assert_eq!(offset_of!(master_lock_metadata, magic), 0);
    assert_eq!(offset_of!(master_lock_metadata, version), 4);
    assert_eq!(offset_of!(master_lock_metadata, size), 6);
    assert_eq!(offset_of!(master_lock_metadata, state), 8);
    assert_eq!(offset_of!(master_lock_metadata, reserved), 12);
    assert_eq!(offset_of!(master_lock_metadata, owner_pid), 16);
    assert_eq!(offset_of!(master_lock_metadata, owner_start_token), 24);
    assert_eq!(offset_of!(master_lock_metadata, generation), 32);
    assert_eq!(offset_of!(master_lock_metadata, checksum), 40);
}

#[test]
fn master_lock_inspection_layout() {
    // Flat C ABI struct exchanged with `hako_master_lock_inspection` in
    // `hako_core.h` (cbindgen-generated from this struct; field order +
    // types define the ABI): health i32@0, state i32@4, counter i32@8,
    // owner_pid i64@16,
    // owner_start_token u64@24, generation u64@32, unknown_cause i32@40,
    // reason char[256]@44, sizeof 304 (align 8).
    use hakoniwa_core::api::hako_core_ffi::HakoMasterLockInspection;
    assert_eq!(size_of::<HakoMasterLockInspection>(), 304);
    assert_eq!(offset_of!(HakoMasterLockInspection, health), 0);
    assert_eq!(offset_of!(HakoMasterLockInspection, state), 4);
    assert_eq!(offset_of!(HakoMasterLockInspection, counter), 8);
    assert_eq!(offset_of!(HakoMasterLockInspection, owner_pid), 16);
    assert_eq!(offset_of!(HakoMasterLockInspection, owner_start_token), 24);
    assert_eq!(offset_of!(HakoMasterLockInspection, generation), 32);
    assert_eq!(offset_of!(HakoMasterLockInspection, unknown_cause), 40);
    assert_eq!(offset_of!(HakoMasterLockInspection, reason), 44);
}
