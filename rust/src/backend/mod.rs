pub mod fallback;
pub mod mediatek;
pub mod mock;
pub mod qualcomm;
pub mod tensor;
pub mod unisoc;

use std::collections::BTreeMap;
use std::fmt;

use crate::catalog::make_band_entry;
use crate::protocol::{
    BandSelection, BandsSnapshot, DiagnosticsReport, ErrorCode, ErrorPayload, LiveChannelBand,
    LiveRfResult, ProbeInfo,
};

#[derive(Debug, Clone)]
pub struct BackendError {
    pub code: ErrorCode,
    pub message: String,
    pub hint: Option<String>,
    pub details: Option<serde_json::Value>,
}

impl BackendError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
            details: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn into_payload(self) -> ErrorPayload {
        ErrorPayload {
            code: self.code,
            message: self.message,
            hint: self.hint,
            details: self.details,
        }
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for BackendError {}

pub trait ModemBackend: Send {
    fn probe(&self) -> ProbeInfo;

    fn get_bands(&mut self, slot: u8) -> Result<BandsSnapshot, BackendError>;

    fn set_bands(
        &mut self,
        slot: u8,
        selection: &BandSelection,
        persistent: bool,
        dry_run: bool,
        stock_snapshot_verified: bool,
        is_reset: bool,
    ) -> Result<BandsSnapshot, BackendError>;

    fn reset_stock(
        &mut self,
        slot: u8,
        snapshot: &BandSelection,
        raw_restore_cmd: Option<&str>,
        persistent: bool,
        dry_run: bool,
    ) -> Result<BandsSnapshot, BackendError> {
        let _ = raw_restore_cmd;
        self.set_bands(slot, snapshot, persistent, dry_run, true, true)
    }

    fn live_rf(&mut self, slot: u8) -> Result<LiveRfResult, BackendError>;

    fn diagnostics(&mut self) -> Result<DiagnosticsReport, BackendError>;
}

pub fn create_backend(mock_profile: Option<&str>) -> Box<dyn ModemBackend> {
    if let Some(profile) = mock_profile {
        return Box::new(mock::MockBackend::from_profile(profile));
    }

    let props = read_android_props();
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
    let soc_mfg = props
        .get("ro.soc.manufacturer")
        .map(String::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let soc_model = props
        .get("ro.soc.model")
        .map(String::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();

    if hw.contains("qcom")
        || soc_mfg.contains("qualcomm")
        || soc_mfg.contains("qti")
        || platform.starts_with("sm")
        || platform.starts_with("sdm")
        || platform.starts_with("kalama")
        || platform.starts_with("pineapple")
        || platform.starts_with("lahaina")
        || platform.starts_with("taro")
        || platform.starts_with("sun")
    {
        return Box::new(qualcomm::QualcommBackend::new(props));
    }

    if hw.starts_with("mt")
        || platform.starts_with("mt")
        || soc_mfg.contains("mediatek")
        || soc_model.starts_with("mt")
        || soc_model.contains("dimensity")
        || soc_model.contains("helio")
    {
        return Box::new(mediatek::MediaTekBackend::new(props));
    }

    if hw.contains("slider")
        || hw.contains("oriole")
        || hw.contains("raven")
        || hw.contains("cheetah")
        || hw.contains("panther")
        || hw.contains("husky")
        || hw.contains("shiba")
        || hw.contains("tokay")
        || hw.contains("caiman")
        || hw.contains("komodo")
        || platform.starts_with("gs")
        || platform.contains("tensor")
        || path_exists("/dev/umts_router")
    {
        return Box::new(tensor::TensorBackend::new(props));
    }

    if hw.contains("ums")
        || hw.contains("sp98")
        || platform.contains("ums")
        || soc_mfg.contains("unisoc")
        || soc_mfg.contains("sprd")
    {
        return Box::new(unisoc::UnisocBackend::new(props));
    }

    Box::new(fallback::FallbackBackend::new(props))
}

pub fn read_android_props() -> BTreeMap<String, String> {
    #[cfg(unix)]
    {
        let mut map = BTreeMap::new();
        const KEYS: &[&str] = &[
            "ro.hardware",
            "ro.board.platform",
            "ro.soc.manufacturer",
            "ro.soc.model",
            "ro.product.manufacturer",
            "ro.product.model",
            "gsm.version.baseband",
            "persist.vendor.service.atci.sim",
        ];
        for key in KEYS {
            if let Ok(output) = std::process::Command::new("getprop").arg(key).output() {
                if output.status.success() {
                    let val = String::from_utf8_lossy(&output.stdout).trim().to_string();
                    if !val.is_empty() {
                        map.insert((*key).to_string(), val);
                    }
                }
            }
        }
        map
    }
    #[cfg(not(unix))]
    {
        BTreeMap::new()
    }
}

pub fn probe_device_nodes() -> BTreeMap<String, String> {
    #[cfg(unix)]
    {
        let mut map = BTreeMap::new();
        const PATHS: &[&str] = &[
            "/dev/socket/rild-atci",
            "/dev/radio/pttycmd1",
            "/dev/radio/ptty2cmd1",
            "/dev/umts_router",
            "/dev/stty_lte0",
            "/dev/stty_lte1",
            "/mnt/vendor/efs/nv_normal.bin",
        ];
        for p in PATHS {
            let status = match std::fs::metadata(p) {
                Ok(_) => "present".to_string(),
                Err(e) => format!("err({})", e.kind()),
            };
            map.insert((*p).to_string(), status);
        }
        map
    }
    #[cfg(not(unix))]
    {
        BTreeMap::new()
    }
}

pub fn path_exists(path: &str) -> bool {
    #[cfg(unix)]
    {
        std::path::Path::new(path).exists()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

pub fn current_uid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: getuid() is a trivial thread-safe POSIX getter with no preconditions.
        unsafe { libc::geteuid() as u32 }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

pub fn collect_live_rf_from_dumpsys(slot: u8) -> Result<LiveRfResult, BackendError> {
    #[cfg(unix)]
    {
        let output = std::process::Command::new("dumpsys")
            .arg("telephony.registry")
            .output()
            .map_err(|e| {
                BackendError::new(
                    ErrorCode::TransportError,
                    format!("Failed running dumpsys telephony.registry: {e}"),
                )
            })?;
        if !output.status.success() {
            return Err(BackendError::new(
                ErrorCode::TransportError,
                "dumpsys telephony.registry returned non-zero status.",
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(LiveRfResult {
            slot,
            source: "dumpsys_telephony_registry".to_string(),
            channels: parse_dumpsys_telephony_bands(&text, slot),
        })
    }
    #[cfg(not(unix))]
    {
        Ok(LiveRfResult {
            slot,
            source: "host_stub".to_string(),
            channels: Vec::new(),
        })
    }
}

/// Parses serving & Carrier Aggregation bands from `dumpsys telephony.registry`.
#[cfg_attr(not(unix), allow(dead_code))]
pub fn parse_dumpsys_telephony_bands(dump: &str, slot: u8) -> Vec<LiveChannelBand> {
    let mut channels = Vec::new();
    let mut current_phone: Option<u8> = None;

    for raw_line in dump.lines() {
        let line = raw_line.trim();
        if let Some(pid) = parse_phone_header(line) {
            current_phone = Some(pid);
            continue;
        }
        if let Some(pid) = current_phone {
            if pid != slot {
                continue;
            }
        }

        if line.contains("PhysicalChannelConfig") || line.contains("mBand=") {
            if let Some(ch) = parse_physical_channel_line(line) {
                if !channels.iter().any(|existing: &LiveChannelBand| {
                    existing.rat == ch.rat
                        && existing.band_key == ch.band_key
                        && existing.role == ch.role
                }) {
                    channels.push(ch);
                }
            }
        } else if line.contains("CellIdentityLte") {
            for band_num in extract_bracket_numbers(line, "mBands=[") {
                push_unique_channel(
                    &mut channels,
                    "lte",
                    &format!("b{band_num}"),
                    "serving",
                    None,
                );
            }
        } else if line.contains("CellIdentityNr") {
            for band_num in extract_bracket_numbers(line, "mBands=[") {
                push_unique_channel(
                    &mut channels,
                    "nr",
                    &format!("n{band_num}"),
                    "serving",
                    None,
                );
            }
        }
    }

    channels
}

#[cfg_attr(not(unix), allow(dead_code))]
fn parse_phone_header(line: &str) -> Option<u8> {
    for prefix in ["Phone Id=", "mPhoneId=", "phoneId="] {
        if let Some(pos) = line.find(prefix) {
            let rest = &line[pos + prefix.len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(id) = digits.parse::<u8>() {
                return Some(id);
            }
        }
    }
    None
}

#[cfg_attr(not(unix), allow(dead_code))]
fn parse_physical_channel_line(line: &str) -> Option<LiveChannelBand> {
    let lower = line.to_ascii_lowercase();
    let rat = if lower.contains("network=nr")
        || lower.contains("rat=nr")
        || lower.contains("rat=20")
    {
        "nr"
    } else if lower.contains("network=lte") || lower.contains("rat=lte") || lower.contains("rat=14")
    {
        "lte"
    } else if lower.contains("umts") || lower.contains("wcdma") || lower.contains("hspa") {
        "umts"
    } else if lower.contains("gsm") {
        "gsm"
    } else {
        return None;
    };

    let band_num = extract_kv_u16(line, "mBand=")
        .or_else(|| extract_kv_u16(line, "band="))
        .filter(|&b| b > 0)?;

    let role = if lower.contains("secondary") {
        "ca_secondary"
    } else {
        "primary"
    };

    let key = match rat {
        "nr" => format!("n{band_num}"),
        "lte" | "umts" => format!("b{band_num}"),
        "gsm" => match band_num {
            850 => "gsm_850".to_string(),
            900 => "egsm_900".to_string(),
            1800 => "dcs_1800".to_string(),
            1900 => "pcs_1900".to_string(),
            _ => format!("gsm_{band_num}"),
        },
        _ => return None,
    };

    let entry = make_band_entry(rat, &key, true, true);
    let arfcn =
        extract_kv_u32(line, "mChannelNumber=").or_else(|| extract_kv_u32(line, "channelNumber="));

    Some(LiveChannelBand {
        rat: rat.to_string(),
        band_key: key,
        code: entry.code,
        role: role.to_string(),
        arfcn,
    })
}

#[cfg_attr(not(unix), allow(dead_code))]
fn push_unique_channel(
    channels: &mut Vec<LiveChannelBand>,
    rat: &str,
    key: &str,
    role: &str,
    arfcn: Option<u32>,
) {
    if channels.iter().any(|c| c.rat == rat && c.band_key == key) {
        return;
    }
    let entry = make_band_entry(rat, key, true, true);
    channels.push(LiveChannelBand {
        rat: rat.to_string(),
        band_key: key.to_string(),
        code: entry.code,
        role: role.to_string(),
        arfcn,
    });
}

#[cfg_attr(not(unix), allow(dead_code))]
fn extract_kv_u16(line: &str, prefix: &str) -> Option<u16> {
    let pos = line.find(prefix)?;
    let digits: String = line[pos + prefix.len()..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u16>().ok()
}

#[cfg_attr(not(unix), allow(dead_code))]
fn extract_kv_u32(line: &str, prefix: &str) -> Option<u32> {
    let pos = line.find(prefix)?;
    let digits: String = line[pos + prefix.len()..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u32>().ok()
}

#[cfg_attr(not(unix), allow(dead_code))]
fn extract_bracket_numbers(line: &str, prefix: &str) -> Vec<u16> {
    let Some(pos) = line.find(prefix) else {
        return Vec::new();
    };
    let rest = &line[pos + prefix.len()..];
    let Some(end) = rest.find(']') else {
        return Vec::new();
    };
    rest[..end]
        .split(',')
        .filter_map(|s| s.trim().parse::<u16>().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dumpsys_physical_channel_configs_per_slot() {
        let sample = r#"
Phone Id=0
  mPhysicalChannelConfigs=[
    {mConnectionStatus=PrimaryServing,mCellBandwidthDownlinkKhz=100000,mRat=NR,mFrequencyRange=2,mChannelNumber=633984,mBand=78},
    {mConnectionStatus=SecondaryServing,mCellBandwidthDownlinkKhz=20000,mRat=LTE,mChannelNumber=1300,mBand=3}
  ]
  CellIdentityNr:{ mBands=[78] }
Phone Id=1
  mPhysicalChannelConfigs=[
    {mConnectionStatus=PrimaryServing,mRat=LTE,mChannelNumber=3050,mBand=7}
  ]
"#;
        let sim0 = parse_dumpsys_telephony_bands(sample, 0);
        assert_eq!(sim0.len(), 2);
        assert_eq!(sim0[0].band_key, "n78");
        assert_eq!(sim0[0].role, "primary");
        assert_eq!(sim0[0].arfcn, Some(633984));
        assert_eq!(sim0[1].band_key, "b3");
        assert_eq!(sim0[1].role, "ca_secondary");

        let sim1 = parse_dumpsys_telephony_bands(sample, 1);
        assert_eq!(sim1.len(), 1);
        assert_eq!(sim1[0].band_key, "b7");
    }
}
