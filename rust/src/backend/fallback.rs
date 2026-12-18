use std::collections::BTreeMap;

use crate::backend::{
    build_diagnostics_report, collect_live_rf_from_dumpsys, BackendError, ModemBackend,
};
use crate::protocol::{
    emit_log, BandSelection, BandsSnapshot, DiagnosticsReport, ErrorCode, LiveRfResult, LogLevel,
    PersistenceKind, ProbeInfo,
};
use crate::safety::read_selinux_context;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FallbackKind {
    SamsungExynos,
    HiSiliconKirin,
    Unknown,
}

pub struct FallbackBackend {
    props: BTreeMap<String, String>,
    kind: FallbackKind,
}

impl FallbackBackend {
    pub fn new(props: BTreeMap<String, String>) -> Self {
        let hw = props
            .get("ro.hardware")
            .map(String::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let platform = props
            .get("ro.board.platform")
            .map(String::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let mfg = props
            .get("ro.product.manufacturer")
            .map(String::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();

        let kind = if hw.contains("exynos")
            || platform.contains("exynos")
            || platform.starts_with("s5e")
        {
            FallbackKind::SamsungExynos
        } else if hw.contains("kirin")
            || platform.contains("kirin")
            || platform.starts_with("hi")
            || mfg.contains("huawei")
        {
            FallbackKind::HiSiliconKirin
        } else {
            FallbackKind::Unknown
        };

        Self { props, kind }
    }
}

impl ModemBackend for FallbackBackend {
    fn probe(&self) -> ProbeInfo {
        match self.kind {
            FallbackKind::SamsungExynos => ProbeInfo {
                backend: "oem_ui_fallback".to_string(),
                soc_family: "Samsung Exynos".to_string(),
                tier: 3,
                transport: "Samsung ServiceMode (*#2263#)".to_string(),
                persistence: PersistenceKind::OemManaged,
                nr_split_supported: false,
                read_only_backend: true,
                selinux_context: read_selinux_context(),
                device_model: self.props.get("ro.product.model").cloned(),
                baseband_version: self.props.get("gsm.version.baseband").cloned(),
                fallback_target: Some(
                    "com.samsung.android.app.telephonyui/.hiddennetworksetting.MainActivity"
                        .to_string(),
                ),
                sepolicy_hint: None,
            },
            FallbackKind::HiSiliconKirin => ProbeInfo {
                backend: "read_only_telemetry".to_string(),
                soc_family: "HiSilicon Kirin".to_string(),
                tier: 3,
                transport: "Live Active-Band Telemetry (hw_rild sealed)".to_string(),
                persistence: PersistenceKind::ReadOnly,
                nr_split_supported: false,
                read_only_backend: true,
                selinux_context: read_selinux_context(),
                device_model: self.props.get("ro.product.model").cloned(),
                baseband_version: self.props.get("gsm.version.baseband").cloned(),
                fallback_target: None,
                sepolicy_hint: None,
            },
            FallbackKind::Unknown => ProbeInfo {
                backend: "read_only_telemetry".to_string(),
                soc_family: "Unknown / Unrecognized SoC".to_string(),
                tier: 3,
                transport: "Live Active-Band Telemetry".to_string(),
                persistence: PersistenceKind::ReadOnly,
                nr_split_supported: false,
                read_only_backend: true,
                selinux_context: read_selinux_context(),
                device_model: self.props.get("ro.product.model").cloned(),
                baseband_version: self.props.get("gsm.version.baseband").cloned(),
                fallback_target: None,
                sepolicy_hint: None,
            },
        }
    }

    fn get_bands(&mut self, _slot: u8) -> Result<BandsSnapshot, BackendError> {
        let mut f = BTreeMap::new();
        f.insert("fallback_kind".into(), format!("{:?}", self.kind));
        emit_log(
            LogLevel::Debug,
            "bandd.fallback",
            "Fallback backend get_bands invoked",
            Some(f),
        );
        match self.kind {
            FallbackKind::SamsungExynos => Err(BackendError::new(
                ErrorCode::OemUiFallback,
                "Samsung Exynos modems use proprietary ISehRadioNetwork IPC; use Samsung Band Selection UI.",
            )
            .with_hint("Tap 'Open ServiceMode (*#2263#)' in the app header.")),
            FallbackKind::HiSiliconKirin => Err(BackendError::new(
                ErrorCode::ReadOnlyTelemetryOnly,
                "HiSilicon Kirin modems (hw_rild) seal band locking behind encrypted firmware; live band telemetry remains active.",
            )),
            FallbackKind::Unknown => Err(BackendError::new(
                ErrorCode::UnsupportedDevice,
                "Unsupported SoC/modem; live active-band telemetry remains available.",
            )),
        }
    }

    fn set_bands(
        &mut self,
        slot: u8,
        _selection: &BandSelection,
        _persistent: bool,
        _dry_run: bool,
        _stock_snapshot_verified: bool,
        _is_reset: bool,
    ) -> Result<BandsSnapshot, BackendError> {
        self.get_bands(slot)
    }

    fn live_rf(&mut self, slot: u8) -> Result<LiveRfResult, BackendError> {
        collect_live_rf_from_dumpsys(slot)
    }

    fn diagnostics(&mut self) -> Result<DiagnosticsReport, BackendError> {
        Ok(build_diagnostics_report(self.probe(), &self.props))
    }
}
