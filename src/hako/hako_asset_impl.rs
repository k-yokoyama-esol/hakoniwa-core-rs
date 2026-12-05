//! Asset controller implementation.
//!
//! Rust port of the C++ `hako_asset_impl.cpp` / `hako_asset_impl.hpp`
//! (`hako::HakoAssetControllerImpl`). The asset process owns exactly one of
//! these; it registers itself into the master-data segment, installs a
//! [`HakoInternalRpc`] proxy for in-process lifecycle delivery, and exposes the
//! PDU/feedback surface the conductor consumes.

use crate::api::hako_asset::{AssetCallbacks, AssetController};
use crate::config::HAKO_DATA_MAX_ASSET_NUM;
use crate::data::hako_base_data::{HakoAssetEventType, HakoAssetType};
use crate::data::hako_master_data::HakoMasterData;
use crate::hako::core::rpc::HakoInternalRpc;
use crate::hako::log::add as hako_log;
use crate::hako::utils::hako_clock::hako_get_clock;
use crate::types::hako_types::{
    HakoPduChannelIdType, HakoSimulationAssetEventType, HakoSimulationStateType, HakoTimeType,
};

/// Asset controller (mirrors `hako::HakoAssetControllerImpl`).
pub struct HakoAssetControllerImpl {
    /// Raw view into the process-lifetime master-data segment.
    master_data: *mut HakoMasterData,
    /// Per-asset RPC proxy; `None` for polling assets.
    rpc: Option<Box<HakoInternalRpc>>,
}

// SAFETY: the master-data segment lives for process lifetime.
unsafe impl Send for HakoAssetControllerImpl {}
unsafe impl Sync for HakoAssetControllerImpl {}

impl HakoAssetControllerImpl {
    /// Construct the controller, attaching to the master-data segment.
    pub fn new(master_data: *mut HakoMasterData) -> Self {
        Self {
            master_data,
            rpc: None,
        }
    }

    #[inline]
    #[allow(clippy::mut_from_ref)]
    fn master(&self) -> &mut HakoMasterData {
        // SAFETY: segment lives for process lifetime; the asset controller is
        // the sole owner of its own segment view.
        unsafe { &mut *self.master_data }
    }

    /// Lazily attach the PDU payload region before a PDU access.
    ///
    /// Mirrors the C++ reference, where `HakoPduData::is_pdu_created()` and the
    /// `read/write_pdu*()` accessors call `load()` when `pdu_` is still null but
    /// the master has already created the segment (`asset_num > 0`). An asset
    /// process runs no conductor thread, so nothing else attaches `pdu_`; without
    /// this the first PDU write dereferences a null pointer (segfault).
    #[inline]
    fn ensure_pdu_loaded(&self) {
        self.master().get_pdu_data_mut().ensure_loaded();
    }

    /// Shared feedback logic for start/stop/reset.
    ///
    /// Not part of the `AssetController` trait; it is a private helper.
    fn feedback(&self, asset_name: &str, is_ok: bool, exp_state: HakoSimulationStateType) -> bool {
        let mut ret = true;
        self.master().lock();
        {
            let state = *self.master().ref_state_nolock();
            if let Some(entry) = self.master().get_asset_nolock(asset_name) {
                if let Some(entry_ev) = self.master().mut_get_asset_event_nolock(entry.id) {
                    entry_ev.update_time = hako_get_clock();
                    if state == exp_state {
                        entry_ev.event_feedback = is_ok;
                    } else {
                        entry_ev.event_feedback = false;
                        ret = false;
                    }
                    entry_ev.event = HakoAssetEventType::None;
                }
            } else {
                ret = false;
            }
        }
        self.master().unlock();
        ret
    }
}

impl AssetController for HakoAssetControllerImpl {
    fn asset_register(&mut self, name: &str, callbacks: AssetCallbacks) -> bool {
        let id = self
            .master()
            .alloc_asset(name, HakoAssetType::Inside, Some(&callbacks.into()));
        if id < 0 {
            hako_log(
                "ERROR",
                file!(),
                line!(),
                "Asset",
                &format!("can not registered: asset: {name}"),
            );
            return false;
        } else {
            hako_log(
                "INFO",
                file!(),
                line!(),
                "Asset",
                &format!("registered: asset: {name}"),
            );
        }
        self.rpc = Some(Box::new(HakoInternalRpc::new(id, self.master_data)));
        self.rpc
            .as_mut()
            .unwrap()
            .register_callback(HakoAssetEventType::Start, callbacks.start);
        self.rpc
            .as_mut()
            .unwrap()
            .register_callback(HakoAssetEventType::Stop, callbacks.stop);
        self.rpc
            .as_mut()
            .unwrap()
            .register_callback(HakoAssetEventType::Reset, callbacks.reset);
        self.rpc.as_mut().unwrap().start();
        true
    }

    fn asset_register_polling(&mut self, name: &str) -> bool {
        let id = self.master().alloc_asset(name, HakoAssetType::Inside, None);
        if id < 0 {
            hako_log(
                "ERROR",
                file!(),
                line!(),
                "Asset",
                &format!("can not registered: asset: {name}"),
            );
            return false;
        } else {
            hako_log(
                "INFO",
                file!(),
                line!(),
                "Asset",
                &format!("registered: asset: {name}"),
            );
        }
        true
    }

    fn asset_get_event(&self, name: &str) -> HakoSimulationAssetEventType {
        let Some(asset) = self.master().get_asset_nolock(name) else {
            return HakoSimulationAssetEventType::Error;
        };
        let Some(asset_event) = self.master().get_asset_event_nolock(asset.id) else {
            return HakoSimulationAssetEventType::Error;
        };
        asset_event.event.into()
    }

    fn asset_unregister(&mut self, name: &str) -> bool {
        let ret = self.master().free_asset(name);
        if !ret {
            hako_log(
                "ERROR",
                file!(),
                line!(),
                "Asset",
                &format!("can not unregistered: asset: {name}"),
            );
        } else {
            hako_log(
                "INFO",
                file!(),
                line!(),
                "Asset",
                &format!("unregistered: asset: {name}"),
            );
        }
        if let Some(rpc) = self.rpc.as_mut() {
            rpc.stop();
        }
        ret
    }

    fn notify_simtime(&mut self, name: &str, simtime: HakoTimeType) {
        let Some(asset) = self.master().get_asset_nolock(name) else {
            return;
        };
        if let Some(ev) = self.master().mut_get_asset_event_nolock(asset.id) {
            ev.ctime = simtime;
            ev.update_time = hako_get_clock();
        }
    }

    fn get_worldtime(&self) -> HakoTimeType {
        self.master().ref_time_nolock().current
    }

    fn get_min_asset_time(&self) -> HakoTimeType {
        let mut asset_times = Vec::new();
        self.master().get_asset_times(&mut asset_times);
        if asset_times.is_empty() {
            return 0;
        }
        let mut min_time = i64::MAX;
        for t in asset_times {
            if t < min_time {
                min_time = t;
            }
        }
        min_time
    }

    fn start_feedback(&mut self, asset_name: &str, is_ok: bool) -> bool {
        hako_log(
            "INFO",
            file!(),
            line!(),
            "Asset",
            &format!("start feedbak: asset: {asset_name} {is_ok}"),
        );
        self.feedback(asset_name, is_ok, HakoSimulationStateType::Runnable)
    }

    fn stop_feedback(&mut self, asset_name: &str, is_ok: bool) -> bool {
        hako_log(
            "INFO",
            file!(),
            line!(),
            "Asset",
            &format!("stop feedbak: asset: {asset_name} {is_ok}"),
        );
        self.feedback(asset_name, is_ok, HakoSimulationStateType::Stopping)
    }

    fn reset_feedback(&mut self, asset_name: &str, is_ok: bool) -> bool {
        hako_log(
            "INFO",
            file!(),
            line!(),
            "Asset",
            &format!("reset feedbak: asset: {asset_name} {is_ok}"),
        );
        self.feedback(asset_name, is_ok, HakoSimulationStateType::Resetting)
    }

    fn create_pdu_channel(&mut self, channel_id: HakoPduChannelIdType, pdu_size: usize) -> bool {
        hako_log(
            "INFO",
            file!(),
            line!(),
            "Asset",
            &format!("create pdu channel: channel_id= {channel_id} pdu_size={pdu_size}"),
        );
        self.master()
            .get_pdu_data()
            .create_channel(channel_id, pdu_size)
    }

    fn create_pdu_lchannel(
        &mut self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_size: usize,
    ) -> bool {
        hako_log("INFO", file!(), line!(), "Asset",
            &format!(
                "create pdu lchannel: robo_name={robo_name} channel_id= {channel_id} pdu_size={pdu_size}"
            ));
        // `create_pdu_data()` requires a mutable view; route through a
        // `&mut` so `create_local_channel(&mut self)` can attach its channel.
        let master = self.master();
        master
            .get_pdu_data_mut()
            .create_local_channel(robo_name, channel_id, pdu_size)
    }

    fn get_pdu_channel(
        &self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
    ) -> HakoPduChannelIdType {
        self.master()
            .get_pdu_data()
            .get_pdu_channel(robo_name, channel_id)
    }

    fn is_pdu_dirty(
        &self,
        asset_name: &str,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
    ) -> bool {
        let Some(asset) = self.master().get_asset_nolock(asset_name) else {
            return false;
        };
        let real_id = self
            .master()
            .get_pdu_data()
            .get_pdu_channel(robo_name, channel_id);
        if real_id >= 0 {
            self.master().get_pdu_data().is_pdu_dirty(asset.id, real_id)
        } else {
            hako_log("ERROR", file!(), line!(), "Asset",
                &format!("is_pdu_dirty: can not find pdu channel: robo_name={robo_name} channel_id={channel_id}"));
            false
        }
    }

    fn write_pdu(
        &self,
        asset_name: &str,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_data: *const u8,
        len: usize,
    ) -> bool {
        self.ensure_pdu_loaded();
        let Some(_asset) = self.master().get_asset_nolock(asset_name) else {
            return false;
        };
        let real_id = self
            .master()
            .get_pdu_data()
            .get_pdu_channel(robo_name, channel_id);
        if real_id >= 0 {
            self.master()
                .get_pdu_data()
                .write_pdu(real_id, pdu_data, len)
        } else {
            hako_log("ERROR", file!(), line!(), "Asset",
                &format!("write_pdu: can not find pdu channel: robo_name={robo_name} channel_id={channel_id}"));
            false
        }
    }

    fn write_pdu_for_external(
        &self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_data: *const u8,
        len: usize,
    ) -> bool {
        self.ensure_pdu_loaded();
        let real_id = self
            .master()
            .get_pdu_data()
            .get_pdu_channel(robo_name, channel_id);
        if real_id >= 0 {
            self.master()
                .get_pdu_data()
                .write_pdu(real_id, pdu_data, len)
        } else {
            hako_log("ERROR", file!(), line!(), "Asset",
                &format!("write_pdu_for_external: can not find pdu channel: robo_name={robo_name} channel_id={channel_id}"));
            false
        }
    }

    fn read_pdu(
        &self,
        asset_name: &str,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_data: *mut u8,
        len: usize,
    ) -> bool {
        self.ensure_pdu_loaded();
        let Some(asset) = self.master().get_asset_nolock(asset_name) else {
            return false;
        };
        let real_id = self
            .master()
            .get_pdu_data()
            .get_pdu_channel(robo_name, channel_id);
        if real_id >= 0 {
            self.master()
                .get_pdu_data()
                .read_pdu(asset.id, real_id, pdu_data, len)
        } else {
            hako_log("ERROR", file!(), line!(), "Asset",
                &format!("read_pdu: can not find pdu channel: robo_name={robo_name} channel_id={channel_id}"));
            false
        }
    }

    fn read_pdu_for_external(
        &self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_data: *mut u8,
        len: usize,
    ) -> bool {
        self.ensure_pdu_loaded();
        let real_id = self
            .master()
            .get_pdu_data()
            .get_pdu_channel(robo_name, channel_id);
        if real_id >= 0 {
            self.master()
                .get_pdu_data()
                .read_pdu_for_external(real_id, pdu_data, len)
        } else {
            hako_log("ERROR", file!(), line!(), "Asset",
                &format!("read_pdu_for_external: can not find pdu channel: robo_name={robo_name} channel_id={channel_id}"));
            false
        }
    }

    fn notify_read_pdu_done(&self, asset_name: &str) {
        let Some(asset) = self.master().get_asset_nolock(asset_name) else {
            return;
        };
        self.master().get_pdu_data().notify_read_pdu_done(asset.id);
    }

    fn notify_write_pdu_done(&self, asset_name: &str) {
        let Some(asset) = self.master().get_asset_nolock(asset_name) else {
            return;
        };
        self.master().get_pdu_data().notify_write_pdu_done(asset.id);
    }

    fn is_pdu_sync_mode(&self, asset_name: &str) -> bool {
        let Some(asset) = self.master().get_asset_nolock(asset_name) else {
            return false;
        };
        self.master().get_pdu_data().is_pdu_sync_mode(asset.id)
    }

    fn is_simulation_mode(&self) -> bool {
        self.master().get_pdu_data().is_simulation_mode()
    }

    fn is_pdu_created(&self) -> bool {
        self.ensure_pdu_loaded();
        self.master().get_pdu_data().is_pdu_created()
    }

    fn write_pdu_nolock(
        &self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_data: *const u8,
        len: usize,
    ) -> bool {
        self.ensure_pdu_loaded();
        let real_id = self
            .master()
            .get_pdu_data()
            .get_pdu_channel(robo_name, channel_id);
        if real_id >= 0 {
            self.master()
                .get_pdu_data()
                .write_pdu_nolock(real_id, pdu_data, len)
        } else {
            false
        }
    }

    fn read_pdu_nolock(
        &self,
        robo_name: &str,
        channel_id: HakoPduChannelIdType,
        pdu_data: *mut u8,
        len: usize,
    ) -> bool {
        self.ensure_pdu_loaded();
        let real_id = self
            .master()
            .get_pdu_data()
            .get_pdu_channel(robo_name, channel_id);
        if real_id >= 0 {
            self.master()
                .get_pdu_data()
                .read_pdu_nolock(real_id, pdu_data, len)
        } else {
            false
        }
    }
}

// Silence unused constant warning; retained for parity with the C++ header.
const _HAKO_DATA_MAX_ASSET_NUM: usize = HAKO_DATA_MAX_ASSET_NUM;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_callbacks_default_is_null() {
        let cb = AssetCallbacks::default();
        assert_eq!(cb.start as usize, 0);
        assert_eq!(cb.stop as usize, 0);
        assert_eq!(cb.reset as usize, 0);
    }

    #[test]
    fn event_into_mapping() {
        // Verify the Into mapping stays aligned with the C++ enum.
        let a: HakoSimulationAssetEventType = HakoAssetEventType::None.into();
        assert_eq!(a, HakoSimulationAssetEventType::None);
        let b: HakoSimulationAssetEventType = HakoAssetEventType::Start.into();
        assert_eq!(b, HakoSimulationAssetEventType::Start);
        let c: HakoSimulationAssetEventType = HakoAssetEventType::Stop.into();
        assert_eq!(c, HakoSimulationAssetEventType::Stop);
        let d: HakoSimulationAssetEventType = HakoAssetEventType::Reset.into();
        assert_eq!(d, HakoSimulationAssetEventType::Reset);
        let e: HakoSimulationAssetEventType = HakoAssetEventType::Error.into();
        assert_eq!(e, HakoSimulationAssetEventType::Error);
    }
}
