use std::collections::BTreeMap;

use crate::backend::{
    build_diagnostics_report, collect_live_rf_from_dumpsys, BackendError, ModemBackend,
};
use crate::protocol::{
    emit_log, BandSelection, BandsSnapshot, DiagnosticsReport, ErrorCode, LiveRfResult, LogLevel,
    PersistenceKind, ProbeInfo,
};
use crate::safety::{classify_io_error, read_selinux_context};

const ALLOWLISTED_SHANNON_PREFIXES: &[&str] = &["5123", "5300", "5400"];
const EFS_BACKUP_SOURCE: &str = "/mnt/vendor/efs/nv_normal.bin";

pub struct TensorBackend {
    props: BTreeMap<String, String>,
}

impl TensorBackend {
    pub fn new(props: BTreeMap<String, String>) -> Self {
        Self { props }
    }

    pub fn is_allowlisted_baseband(&self) -> bool {
        let Some(bb) = self.props.get("gsm.version.baseband") else {
            return false;
        };
        ALLOWLISTED_SHANNON_PREFIXES.iter().any(|p| bb.contains(p))
    }

    fn verify_umts_router(&self) -> Result<(), BackendError> {
        #[cfg(unix)]
        {
            if let Err(e) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/umts_router")
            {
                return Err(classify_io_error("/dev/umts_router", &e));
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = classify_io_error;
            Err(BackendError::new(
                ErrorCode::TransportError,
                "/dev/umts_router is only available on Pixel Android hardware.",
            ))
        }
    }
}

impl ModemBackend for TensorBackend {
    fn probe(&self) -> ProbeInfo {
        let allowlisted = self.is_allowlisted_baseband();
        ProbeInfo {
            backend: "tensor_shannon_experimental".to_string(),
            soc_family: "Google Tensor (Samsung Shannon)".to_string(),
            tier: 2,
            transport: "/dev/umts_router (AT+GOOGGETNV / AT+GOOGSETNV)".to_string(),
            persistence: PersistenceKind::EfsPersistent,
            nr_split_supported: false,
            read_only_backend: !allowlisted,
            selinux_context: read_selinux_context(),
            device_model: self.props.get("ro.product.model").cloned(),
            baseband_version: self.props.get("gsm.version.baseband").cloned(),
            fallback_target: None,
            sepolicy_hint: Some("allow su radio_device chr_file rw_file_perms".to_string()),
        }
    }

    fn get_bands(&mut self, _slot: u8) -> Result<BandsSnapshot, BackendError> {
        let mut f = BTreeMap::new();
        f.insert(
            "allowlisted_baseband".into(),
            self.is_allowlisted_baseband().to_string(),
        );
        if let Some(bb) = self.props.get("gsm.version.baseband") {
            f.insert("baseband".into(), bb.clone());
        }
        emit_log(
            LogLevel::Debug,
            "bandd.tensor",
            "Checking Tensor /dev/umts_router and baseband allowlist",
            Some(f),
        );
        self.verify_umts_router()?;
        Err(BackendError::new(
            ErrorCode::ReadOnlyTelemetryOnly,
            "Experimental Tensor AT+GOOGGETNV schema mapping requires verified baseband NV index calibration.",
        )
        .with_hint(format!(
            "Detected baseband '{}'. Backup {EFS_BACKUP_SOURCE} before experimental writes.",
            self.props
                .get("gsm.version.baseband")
                .map(String::as_str)
                .unwrap_or("unknown")
        )))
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
        if !self.is_allowlisted_baseband() {
            return Err(BackendError::new(
                ErrorCode::ReadOnlyModeBlocked,
                "Shannon baseband revision is outside the verified allowlist (5123/5300/5400); writes disabled.",
            ));
        }
        Err(BackendError::new(
            ErrorCode::UnsupportedDevice,
            format!(
                "Experimental AT+GOOGSETNV writes require confirmed device NV table & {EFS_BACKUP_SOURCE} backup."
            ),
        ))
    }

    fn live_rf(&mut self, slot: u8) -> Result<LiveRfResult, BackendError> {
        collect_live_rf_from_dumpsys(slot)
    }

    fn diagnostics(&mut self) -> Result<DiagnosticsReport, BackendError> {
        Ok(build_diagnostics_report(self.probe(), &self.props))
    }
}
