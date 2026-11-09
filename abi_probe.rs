// Standalone ABI probe: prints sizeof/offsetof for key structs so we can
// compare against the C++ ground truth captured by /tmp/abi_probe / /tmp/abi_off.
// Build with: rustc --edition 2021 abi_probe.rs -L target/debug/deps \
//   --extern hakoniwa_core=$(ls target/debug/libhakoniwa_core.rlib) -o /tmp/abi_probe_rs
//
// (The rlib path must point at the freshly built crate.)

use std::mem::{offset_of, size_of, align_of};
use hakoniwa_core::types::hako_types::{HakoFixedStringType, AssetCallbackType};
use hakoniwa_core::data::hako_master_data::{HakoMasterDataType, HakoPduMetaDataType, HakoLogDataType};
use hakoniwa_core::data::hako_base_data::{HakoAssetEntryType, HakoAssetEntryEventType};

fn main() {
    println!("=== Rust ABI probe ===");
    println!("HakoFixedStringType  sizeof={}", size_of::<HakoFixedStringType>());
    println!("AssetCallbackType    sizeof={}", size_of::<AssetCallbackType>());
    println!("HakoAssetEntryType   sizeof={}", size_of::<HakoAssetEntryType>());
    println!("HakoAssetEntryEventType sizeof={}", size_of::<HakoAssetEntryEventType>());
    println!("HakoPduMetaDataType  sizeof={}", size_of::<HakoPduMetaDataType>());
    println!("HakoLogDataType      sizeof={}", size_of::<HakoLogDataType>());
    println!("HakoMasterDataType   sizeof={}", size_of::<HakoMasterDataType>());

    println!("-- HakoAssetEntryType offsets --");
    println!("id       = {}", offset_of!(HakoAssetEntryType, id));
    println!("name     = {}", offset_of!(HakoAssetEntryType, name));
    println!("asset_type = {}", offset_of!(HakoAssetEntryType, asset_type));
    println!("callback = {}", offset_of!(HakoAssetEntryType, callback));

    println!("-- HakoAssetEntryEventType offsets --");
    println!("pid          = {}", offset_of!(HakoAssetEntryEventType, pid));
    println!("ctime        = {}", offset_of!(HakoAssetEntryEventType, ctime));
    println!("update_time  = {}", offset_of!(HakoAssetEntryEventType, update_time));
    println!("event        = {}", offset_of!(HakoAssetEntryEventType, event));
    println!("event_feedback = {}", offset_of!(HakoAssetEntryEventType, event_feedback));
    println!("semid        = {}", offset_of!(HakoAssetEntryEventType, semid));

    println!("-- HakoMasterDataType offsets --");
    println!("master_pid  = {}", offset_of!(HakoMasterDataType, master_pid));
    println!("state       = {}", offset_of!(HakoMasterDataType, state));
    println!("time_usec   = {}", offset_of!(HakoMasterDataType, time_usec));
    println!("asset_num   = {}", offset_of!(HakoMasterDataType, asset_num));
    println!("assets      = {}", offset_of!(HakoMasterDataType, assets));
    println!("assets_ev   = {}", offset_of!(HakoMasterDataType, assets_ev));
    println!("pdu_meta_data = {}", offset_of!(HakoMasterDataType, pdu_meta_data));
    println!("log         = {}", offset_of!(HakoMasterDataType, log));

    println!("-- HakoPduMetaDataType offsets --");
    println!("channel_num = {}", offset_of!(HakoPduMetaDataType, channel_num));
    println!("pdu_size    = {}", offset_of!(HakoPduMetaDataType, pdu_size));
    println!("_padding    = {}", offset_of!(HakoPduMetaDataType, _padding));

    println!("-- HakoLogDataType offsets --");
    println!("log_buffer  = {}", offset_of!(HakoLogDataType, log_buffer));
    println!("log_pos     = {}", offset_of!(HakoLogDataType, log_pos));
}
