use std::collections::BTreeMap;
use std::io::{self, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::redact::redact_text;

pub type BandSelection = BTreeMap<String, Vec<String>>;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub cmd: Command,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    Probe,
    GetBands {
        #[serde(default)]
        slot: u8,
    },
    SetBands {
        #[serde(default)]
        slot: u8,
        selection: BandSelection,
        #[serde(default)]
        persistent: bool,
        #[serde(default)]
        dry_run: bool,
        #[serde(default)]
        stock_snapshot_verified: bool,
    },
    ResetStock {
        #[serde(default)]
        slot: u8,
        snapshot: BandSelection,
        #[serde(default)]
        raw_restore_cmd: Option<String>,
        #[serde(default)]
        allowed_network_types: Option<u64>,
        #[serde(default)]
        persistent: bool,
        #[serde(default)]
        dry_run: bool,
    },
    LiveRf {
        #[serde(default)]
        slot: u8,
    },
    Diagnostics,
    ParseOemAt {
        #[serde(default)]
        slot: u8,
        capabilities_raw: String,
        current_raw: String,
    },
    BuildOemAtSet {
        #[serde(default)]
        slot: u8,
        capabilities_raw: String,
        selection: BandSelection,
        #[serde(default)]
        dry_run: bool,
        #[serde(default)]
        stock_snapshot_verified: bool,
        #[serde(default)]
        is_reset: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    EmptySelectionBlocked,
    NrNsaRequiresLte,
    UnsupportedBandRequested,
    ReadOnlyModeBlocked,
    StockSnapshotRequired,
    MaskRoundTripMismatch,
    TransportRequiresOemBridge,
    OemUiFallback,
    ReadOnlyTelemetryOnly,
    PermissionDenied,
    TransportError,
    ProtocolError,
    ModemRejected,
    UnsupportedDevice,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorPayload {
    pub code: ErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorPayload>,
}

impl Response {
    pub fn success(id: u64, value: impl Serialize) -> Self {
        let data = serde_json::to_value(value).ok();
        Self {
            id,
            ok: true,
            data,
            error: None,
        }
    }

    pub fn failure(id: u64, error: ErrorPayload) -> Self {
        Self {
            id,
            ok: false,
            data: None,
            error: Some(error),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersistenceKind {
    NvramPersistent,
    VolatileDefault,
    EfsPersistent,
    FirmwareDependent,
    OemManaged,
    ReadOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeInfo {
    pub backend: String,
    pub soc_family: String,
    pub tier: u8,
    pub transport: String,
    pub persistence: PersistenceKind,
    pub nr_split_supported: bool,
    pub read_only_backend: bool,
    pub selinux_context: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseband_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sepolicy_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BandEntry {
    pub key: String,
    pub number: u16,
    pub code: String,
    pub name: String,
    pub supported: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RatFamilyState {
    pub rat: String,
    pub label: String,
    pub bands: Vec<BandEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BandsSnapshot {
    pub backend: String,
    pub transport: String,
    pub persistence: PersistenceKind,
    pub slot: u8,
    pub nr_split_supported: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_restore_cmd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_network_types: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dry_run_preview_cmd: Option<String>,
    pub families: Vec<RatFamilyState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveChannelBand {
    pub rat: String,
    pub band_key: String,
    pub code: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arfcn: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pci: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bandwidth_khz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rsrp_dbm: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rsrq_db: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sinr_db: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveRfResult {
    pub slot: u8,
    pub source: String,
    pub channels: Vec<LiveChannelBand>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticsReport {
    pub probe: ProbeInfo,
    pub uid: u32,
    pub gid: u32,
    pub pid: u32,
    pub selinux_enforce: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kernel_version: Option<String>,
    pub props: BTreeMap<String, String>,
    pub nodes: BTreeMap<String, String>,
    pub modem_processes: BTreeMap<String, String>,
    pub radio_services: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
    Debug,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEvent {
    pub event: &'static str,
    pub ts: String,
    pub level: LogLevel,
    pub src: String,
    pub msg: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<BTreeMap<String, String>>,
}

pub fn emit_log_to(
    writer: &mut impl Write,
    level: LogLevel,
    src: &str,
    msg: &str,
    fields: Option<BTreeMap<String, String>>,
) {
    let redacted_fields = fields.map(|map| {
        map.into_iter()
            .map(|(k, v)| {
                let clean = redact_text(&format!("{k}={v}"));
                let val = clean
                    .split_once('=')
                    .map(|(_, r)| r.to_string())
                    .unwrap_or_else(|| redact_text(&v));
                (k, val)
            })
            .collect()
    });
    let ev = LogEvent {
        event: "log",
        ts: utc_now_iso8601(),
        level,
        src: src.to_string(),
        msg: redact_text(msg),
        fields: redacted_fields,
    };
    if let Ok(line) = serde_json::to_string(&ev) {
        let _ = writeln!(writer, "{line}");
        let _ = writer.flush();
    }
}

pub fn emit_log(level: LogLevel, src: &str, msg: &str, fields: Option<BTreeMap<String, String>>) {
    let stdout = io::stdout();
    let mut handle = stdout.lock();
    emit_log_to(&mut handle, level, src, msg, fields);
}

pub fn utc_now_iso8601() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format_unix_timestamp_iso8601(dur.as_secs(), dur.subsec_millis())
}

pub fn format_unix_timestamp_iso8601(secs: u64, millis: u32) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;

    // Howard Hinnant civil-from-days algorithm (UTC Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!(
        "{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z",
        millis = millis % 1_000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_utc_timestamps() {
        assert_eq!(
            format_unix_timestamp_iso8601(0, 0),
            "1970-01-01T00:00:00.000Z"
        );
        assert_eq!(
            format_unix_timestamp_iso8601(1_735_689_600, 42),
            "2025-01-01T00:00:00.042Z"
        );
    }

    #[test]
    fn deserializes_ndjson_commands() {
        let raw =
            r#"{"id":7,"op":"set_bands","slot":1,"selection":{"lte":["b3","b7"]},"dry_run":true}"#;
        let req: Request = serde_json::from_str(raw).expect("valid request");
        assert_eq!(req.id, 7);
        match req.cmd {
            Command::SetBands {
                slot,
                selection,
                persistent,
                dry_run,
                stock_snapshot_verified,
            } => {
                assert_eq!(slot, 1);
                assert!(!persistent);
                assert!(dry_run);
                assert!(!stock_snapshot_verified);
                assert_eq!(selection.get("lte").unwrap(), &vec!["b3", "b7"]);
            }
            _ => panic!("wrong command variant"),
        }
    }

    #[test]
    fn deserializes_reset_stock_with_and_without_raw_restore_cmd() {
        let without_raw = r#"{"id":8,"op":"reset_stock","slot":0,"snapshot":{"lte":["b3"]}}"#;
        let req1: Request = serde_json::from_str(without_raw).expect("valid reset_stock");
        match req1.cmd {
            Command::ResetStock {
                slot,
                snapshot,
                raw_restore_cmd,
                allowed_network_types,
                persistent,
                dry_run,
            } => {
                assert_eq!(slot, 0);
                assert_eq!(snapshot.get("lte").unwrap(), &vec!["b3"]);
                assert!(raw_restore_cmd.is_none());
                assert!(allowed_network_types.is_none());
                assert!(!persistent);
                assert!(!dry_run);
            }
            _ => panic!("wrong command variant"),
        }

        let with_raw = r#"{"id":9,"op":"reset_stock","slot":1,"snapshot":{"lte":["b3"]},"raw_restore_cmd":"AT+EPBSEH=\"0000009A\",\"00000093\",\"00000004\",\"00000000\"","allowed_network_types":836487,"persistent":true,"dry_run":false}"#;
        let req2: Request = serde_json::from_str(with_raw).expect("valid reset_stock with raw");
        match req2.cmd {
            Command::ResetStock {
                slot,
                raw_restore_cmd,
                allowed_network_types,
                persistent,
                dry_run,
                ..
            } => {
                assert_eq!(slot, 1);
                assert_eq!(
                    raw_restore_cmd.as_deref(),
                    Some(r#"AT+EPBSEH="0000009A","00000093","00000004","00000000""#)
                );
                assert_eq!(allowed_network_types, Some(836487));
                assert!(persistent);
                assert!(!dry_run);
            }
            _ => panic!("wrong command variant"),
        }
    }
}
