use std::collections::BTreeMap;

use crate::backend::{
    build_diagnostics_report, collect_live_rf_from_dumpsys, BackendError, ModemBackend,
};
use crate::protocol::{
    emit_log, BandSelection, BandsSnapshot, DiagnosticsReport, ErrorCode, LiveRfResult, LogLevel,
    PersistenceKind, ProbeInfo,
};
use crate::safety::read_selinux_context;

pub struct UnisocBackend {
    props: BTreeMap<String, String>,
}

impl UnisocBackend {
    pub fn new(props: BTreeMap<String, String>) -> Self {
        Self { props }
    }
}

impl ModemBackend for UnisocBackend {
    fn probe(&self) -> ProbeInfo {
        ProbeInfo {
            backend: "unisoc_experimental".to_string(),
            soc_family: "Unisoc / Spreadtrum".to_string(),
            tier: 2,
            transport: "/dev/stty_lte* (AT+SPBANDCTRL / AT+SPLOCKBAND)".to_string(),
            persistence: PersistenceKind::FirmwareDependent,
            nr_split_supported: false,
            read_only_backend: true,
            selinux_context: read_selinux_context(),
            device_model: self.props.get("ro.product.model").cloned(),
            baseband_version: self.props.get("gsm.version.baseband").cloned(),
            fallback_target: Some("com.sprd.engineermode (*#*#83781#*#*)".to_string()),
            sepolicy_hint: None,
        }
    }

    fn get_bands(&mut self, _slot: u8) -> Result<BandsSnapshot, BackendError> {
        emit_log(
            LogLevel::Debug,
            "bandd.unisoc",
            "Unisoc backend returning EngineerMode fallback",
            None,
        );
        Err(BackendError::new(
            ErrorCode::OemUiFallback,
            "Unisoc firmware exposes experimental EngineerMode band selection.",
        )
        .with_hint("Use EngineerMode fallback or probe /dev/stty_lte* on your specific firmware."))
    }

    fn set_bands(
        &mut self,
        _slot: u8,
        _selection: &BandSelection,
        _persistent: bool,
        _dry_run: bool,
        _stock_snapshot_verified: bool,
        _is_reset: bool,
    ) -> Result<BandsSnapshot, BackendError> {
        Err(BackendError::new(
            ErrorCode::OemUiFallback,
            "Direct Unisoc AT writes are disabled until firmware AT+SPBANDCTRL calibration is confirmed.",
        ))
    }

    fn live_rf(&mut self, slot: u8) -> Result<LiveRfResult, BackendError> {
        collect_live_rf_from_dumpsys(slot)
    }

    fn diagnostics(&mut self) -> Result<DiagnosticsReport, BackendError> {
        Ok(build_diagnostics_report(self.probe(), &self.props))
    }
}
