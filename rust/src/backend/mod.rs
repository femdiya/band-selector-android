pub mod android_rat;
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
    emit_log, BandSelection, BandsSnapshot, DiagnosticsReport, ErrorCode, ErrorPayload,
    LiveChannelBand, LiveRfResult, LogLevel, ProbeInfo,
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
        allowed_network_types: Option<u64>,
        persistent: bool,
        dry_run: bool,
    ) -> Result<BandsSnapshot, BackendError> {
        let _ = (raw_restore_cmd, allowed_network_types);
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

    let selected: Box<dyn ModemBackend> = if hw.contains("qcom")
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
        Box::new(qualcomm::QualcommBackend::new(props))
    } else if hw.starts_with("mt")
        || platform.starts_with("mt")
        || soc_mfg.contains("mediatek")
        || soc_model.starts_with("mt")
        || soc_model.contains("dimensity")
        || soc_model.contains("helio")
    {
        Box::new(mediatek::MediaTekBackend::new(props))
    } else if hw.contains("slider")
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
        Box::new(tensor::TensorBackend::new(props))
    } else if hw.contains("ums")
        || hw.contains("sp98")
        || platform.contains("ums")
        || soc_mfg.contains("unisoc")
        || soc_mfg.contains("sprd")
    {
        Box::new(unisoc::UnisocBackend::new(props))
    } else {
        Box::new(fallback::FallbackBackend::new(props))
    };

    let probe = selected.probe();
    let mut fields = BTreeMap::new();
    fields.insert("hw".into(), hw);
    fields.insert("platform".into(), platform);
    fields.insert("soc_mfg".into(), soc_mfg);
    fields.insert("soc_model".into(), soc_model);
    fields.insert("selected".into(), probe.backend);
    fields.insert("soc_family".into(), probe.soc_family);
    emit_log(
        LogLevel::Debug,
        "bandd.probe",
        "Selected modem backend from device properties",
        Some(fields),
    );
    selected
}

pub fn build_diagnostics_report(
    probe: ProbeInfo,
    props: &BTreeMap<String, String>,
) -> DiagnosticsReport {
    DiagnosticsReport {
        probe,
        uid: current_uid(),
        gid: current_gid(),
        pid: current_pid(),
        selinux_enforce: read_selinux_enforce(),
        kernel_version: read_kernel_version(),
        props: props.clone(),
        nodes: probe_device_nodes(),
        modem_processes: probe_modem_processes(),
        radio_services: probe_radio_services(),
    }
}

pub fn read_android_props() -> BTreeMap<String, String> {
    #[cfg(unix)]
    {
        let mut map = BTreeMap::new();
        const KEYS: &[&str] = &[
            // OS & ROM
            "ro.build.version.release",
            "ro.build.version.sdk",
            "ro.build.version.security_patch",
            "ro.build.fingerprint",
            "ro.build.display.id",
            "ro.mi.os.version.name",
            "ro.mi.os.version.incremental",
            "ro.miui.ui.version.name",
            "ro.build.version.oneui",
            "ro.build.version.oplusrom",
            "ro.lineage.version",
            // Hardware & SoC
            "ro.product.manufacturer",
            "ro.product.brand",
            "ro.product.model",
            "ro.product.device",
            "ro.product.name",
            "ro.hardware",
            "ro.board.platform",
            "ro.soc.manufacturer",
            "ro.soc.model",
            "ro.boot.slot_suffix",
            "ro.boot.verifiedbootstate",
            "ro.boot.flash.locked",
            // Radio & Modem
            "gsm.version.baseband",
            "gsm.version.ril-impl",
            "gsm.network.type",
            "gsm.sim.state",
            "gsm.operator.numeric",
            "gsm.operator.alpha",
            "persist.radio.multisim.config",
            "ro.telephony.default_network",
            "persist.vendor.service.atci.sim",
            "persist.vendor.service.atci.autostart",
            "ro.vendor.radio.max.multisim",
            "ro.vendor.mtk_protocol1_rat_config",
            "vendor.ril.mtk",
            "ro.vendor.qti.va_aosp.support",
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

#[cfg(unix)]
fn format_unix_node(path: &str) -> String {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return format!("err({})", e.kind()),
    };
    let ft = meta.file_type();
    let kind = if ft.is_socket() {
        "sock"
    } else if ft.is_char_device() {
        "chr"
    } else if ft.is_block_device() {
        "blk"
    } else if ft.is_dir() {
        "dir"
    } else if ft.is_file() {
        "file"
    } else if ft.is_fifo() {
        "fifo"
    } else if ft.is_symlink() {
        "link"
    } else {
        "other"
    };
    let mode = meta.mode() & 0o7777;
    let uid = meta.uid();
    let gid = meta.gid();
    let ctx = read_selinux_xattr(path).unwrap_or_else(|| "none".to_string());
    format!("{kind} mode={mode:04o} owner={uid}:{gid} ctx={ctx}")
}

#[cfg(unix)]
fn read_selinux_xattr(path: &str) -> Option<String> {
    let c_path = std::ffi::CString::new(path).ok()?;
    let c_attr = std::ffi::CString::new("security.selinux").ok()?;
    let mut buf = [0u8; 256];
    // SAFETY: c_path and c_attr are valid C strings and buf is valid writable memory.
    let len = unsafe {
        libc::lgetxattr(
            c_path.as_ptr(),
            c_attr.as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if len <= 0 {
        return None;
    }
    let slice = &buf[..(len as usize).min(buf.len())];
    let text = String::from_utf8_lossy(slice)
        .trim_end_matches('\0')
        .trim()
        .to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

#[cfg(unix)]
fn scan_dir_nodes(
    dir: &str,
    limit: usize,
    predicate: impl Fn(&str) -> bool,
    map: &mut BTreeMap<String, String>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| predicate(n))
        .collect();
    names.sort();
    for name in names.into_iter().take(limit) {
        let full = format!("{dir}/{name}");
        map.entry(full.clone())
            .or_insert_with(|| format_unix_node(&full));
    }
}

pub fn probe_device_nodes() -> BTreeMap<String, String> {
    #[cfg(unix)]
    {
        let mut map = BTreeMap::new();
        const PATHS: &[&str] = &[
            "/dev/socket/rild",
            "/dev/socket/rild2",
            "/dev/socket/rild-atci",
            "/dev/socket/rild-atci2",
            "/dev/radio/pttycmd1",
            "/dev/radio/ptty2cmd1",
            "/dev/umts_router",
            "/dev/stty_lte0",
            "/dev/stty_lte1",
            "/dev/diag",
            "/mnt/vendor/efs/nv_normal.bin",
        ];
        for p in PATHS {
            map.insert((*p).to_string(), format_unix_node(p));
        }
        scan_dir_nodes(
            "/dev/socket",
            24,
            |n| n.contains("atci") || n.contains("ril"),
            &mut map,
        );
        scan_dir_nodes("/dev/radio", 24, |_| true, &mut map);
        scan_dir_nodes(
            "/dev",
            24,
            |n| n.starts_with("ttyC") || n.starts_with("smd") || n.starts_with("qrtr"),
            &mut map,
        );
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
        // SAFETY: geteuid() is a trivial thread-safe POSIX getter with no preconditions.
        unsafe { libc::geteuid() as u32 }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

pub fn current_gid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: getegid() is a trivial thread-safe POSIX getter with no preconditions.
        unsafe { libc::getegid() as u32 }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

pub fn current_pid() -> u32 {
    std::process::id()
}

pub fn read_selinux_enforce() -> String {
    #[cfg(unix)]
    {
        match std::fs::read_to_string("/sys/fs/selinux/enforce") {
            Ok(s) => match s.trim() {
                "1" => "enforcing".to_string(),
                "0" => "permissive".to_string(),
                other if !other.is_empty() => other.to_string(),
                _ => "unknown".to_string(),
            },
            Err(_) => "unknown".to_string(),
        }
    }
    #[cfg(not(unix))]
    {
        "windows_host".to_string()
    }
}

pub fn read_kernel_version() -> Option<String> {
    #[cfg(unix)]
    {
        let raw = std::fs::read_to_string("/proc/version").ok()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(trimmed.chars().take(240).collect())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

pub fn probe_modem_processes() -> BTreeMap<String, String> {
    #[cfg(unix)]
    {
        const NEEDLES: &[&str] = &[
            "atcid",
            "mtkfusionrild",
            "mtkrild",
            "rild",
            "qcrild",
            "cbd",
            "qrtr-ns",
            "radio",
            "modem",
        ];
        let mut out = BTreeMap::new();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return out;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let pid_str = name.to_string_lossy();
            if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(comm) = std::fs::read_to_string(entry.path().join("comm")) else {
                continue;
            };
            let comm_trimmed = comm.trim();
            let lower = comm_trimmed.to_ascii_lowercase();
            if NEEDLES.iter().any(|n| lower.contains(n)) {
                out.insert(pid_str.to_string(), comm_trimmed.to_string());
                if out.len() >= 32 {
                    break;
                }
            }
        }
        out
    }
    #[cfg(not(unix))]
    {
        BTreeMap::new()
    }
}

pub fn probe_radio_services() -> Vec<String> {
    #[cfg(unix)]
    {
        const NEEDLES: &[&str] = &[
            "radio",
            "modem",
            "mtk",
            "qti",
            "telephony",
            "atci",
            "ims",
            "ril",
        ];
        let Ok(output) = std::process::Command::new("service").arg("list").output() else {
            return Vec::new();
        };
        if !output.status.success() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut out = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            if NEEDLES.iter().any(|n| lower.contains(n)) {
                out.push(trimmed.chars().take(180).collect());
                if out.len() >= 40 {
                    break;
                }
            }
        }
        out
    }
    #[cfg(not(unix))]
    {
        Vec::new()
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
        let channels = parse_dumpsys_telephony_bands(&text, slot);
        let mut fields = BTreeMap::new();
        fields.insert("slot".into(), slot.to_string());
        fields.insert("source".into(), "dumpsys_telephony_registry".into());
        fields.insert("channels".into(), channels.len().to_string());
        emit_log(
            LogLevel::Debug,
            "bandd.rf",
            "Extracted live RF channels from dumpsys telephony.registry",
            Some(fields),
        );
        Ok(LiveRfResult {
            slot,
            source: "dumpsys_telephony_registry".to_string(),
            channels,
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

/// Parses serving & Carrier Aggregation bands and non-geolocating RF metrics
/// from `dumpsys telephony.registry` (strictly omitting cell/TAC/LAC IDs).
#[cfg_attr(not(unix), allow(dead_code))]
pub fn parse_dumpsys_telephony_bands(dump: &str, slot: u8) -> Vec<LiveChannelBand> {
    let mut channels: Vec<LiveChannelBand> = Vec::new();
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
                if !channels.iter().any(|existing| {
                    existing.rat == ch.rat
                        && existing.band_key == ch.band_key
                        && existing.role == ch.role
                }) {
                    channels.push(ch);
                }
            }
        } else if line.contains("CellIdentityLte") {
            let pci = extract_kv_u16(line, "mPci=")
                .or_else(|| extract_kv_u16(line, "pci="))
                .filter(|&p| p <= 503);
            let bandwidth_khz = extract_kv_u32(line, "mBandwidth=")
                .or_else(|| extract_kv_u32(line, "bandwidth="))
                .filter(|&bw| bw > 0 && bw < 1_000_000);
            for band_num in extract_bracket_numbers(line, "mBands=[") {
                upsert_channel_metrics(
                    &mut channels,
                    "lte",
                    &format!("b{band_num}"),
                    "serving",
                    None,
                    pci,
                    bandwidth_khz,
                );
            }
        } else if line.contains("CellIdentityNr") {
            let pci = extract_kv_u16(line, "mPci=")
                .or_else(|| extract_kv_u16(line, "pci="))
                .filter(|&p| p <= 1007);
            for band_num in extract_bracket_numbers(line, "mBands=[") {
                upsert_channel_metrics(
                    &mut channels,
                    "nr",
                    &format!("n{band_num}"),
                    "serving",
                    None,
                    pci,
                    None,
                );
            }
        } else if line.contains("CellSignalStrengthLte") {
            let rsrp = extract_kv_i32(line, "rsrp=")
                .or_else(|| extract_kv_i32(line, "mRsrp="))
                .filter(|v| (-160..=-20).contains(v));
            let rsrq = extract_kv_i32(line, "rsrq=")
                .or_else(|| extract_kv_i32(line, "mRsrq="))
                .filter(|v| (-40..=5).contains(v));
            let sinr = extract_kv_i32(line, "rssnr=")
                .or_else(|| extract_kv_i32(line, "mRssnr="))
                .or_else(|| extract_kv_i32(line, "sinr="))
                .filter(|v| (-30..=50).contains(v));
            apply_signal_metrics(&mut channels, "lte", rsrp, rsrq, sinr);
        } else if line.contains("CellSignalStrengthNr") {
            let rsrp = extract_kv_i32(line, "ssRsrp=")
                .or_else(|| extract_kv_i32(line, "mSsRsrp="))
                .or_else(|| extract_kv_i32(line, "rsrp="))
                .filter(|v| (-160..=-20).contains(v));
            let rsrq = extract_kv_i32(line, "ssRsrq=")
                .or_else(|| extract_kv_i32(line, "mSsRsrq="))
                .or_else(|| extract_kv_i32(line, "rsrq="))
                .filter(|v| (-40..=5).contains(v));
            let sinr = extract_kv_i32(line, "ssSinr=")
                .or_else(|| extract_kv_i32(line, "mSsSinr="))
                .or_else(|| extract_kv_i32(line, "sinr="))
                .filter(|v| (-30..=50).contains(v));
            apply_signal_metrics(&mut channels, "nr", rsrp, rsrq, sinr);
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
    let pci = extract_kv_u16(line, "mPci=")
        .or_else(|| extract_kv_u16(line, "pci="))
        .filter(|&p| p <= 1007);
    let bandwidth_khz = extract_kv_u32(line, "mCellBandwidthDownlinkKhz=")
        .or_else(|| extract_kv_u32(line, "cellBandwidthDownlinkKhz="))
        .filter(|&bw| bw > 0 && bw < 1_000_000);

    Some(LiveChannelBand {
        rat: rat.to_string(),
        band_key: key,
        code: entry.code,
        role: role.to_string(),
        arfcn,
        pci,
        bandwidth_khz,
        rsrp_dbm: None,
        rsrq_db: None,
        sinr_db: None,
    })
}

#[cfg_attr(not(unix), allow(dead_code))]
fn upsert_channel_metrics(
    channels: &mut Vec<LiveChannelBand>,
    rat: &str,
    key: &str,
    role: &str,
    arfcn: Option<u32>,
    pci: Option<u16>,
    bandwidth_khz: Option<u32>,
) {
    if let Some(existing) = channels
        .iter_mut()
        .find(|c| c.rat == rat && c.band_key == key)
    {
        if existing.pci.is_none() {
            existing.pci = pci;
        }
        if existing.bandwidth_khz.is_none() {
            existing.bandwidth_khz = bandwidth_khz;
        }
        return;
    }
    let entry = make_band_entry(rat, key, true, true);
    channels.push(LiveChannelBand {
        rat: rat.to_string(),
        band_key: key.to_string(),
        code: entry.code,
        role: role.to_string(),
        arfcn,
        pci,
        bandwidth_khz,
        rsrp_dbm: None,
        rsrq_db: None,
        sinr_db: None,
    });
}

#[cfg_attr(not(unix), allow(dead_code))]
fn apply_signal_metrics(
    channels: &mut [LiveChannelBand],
    rat: &str,
    rsrp: Option<i32>,
    rsrq: Option<i32>,
    sinr: Option<i32>,
) {
    if rsrp.is_none() && rsrq.is_none() && sinr.is_none() {
        return;
    }
    for ch in channels.iter_mut().filter(|c| c.rat == rat) {
        if ch.rsrp_dbm.is_none() {
            ch.rsrp_dbm = rsrp;
        }
        if ch.rsrq_db.is_none() {
            ch.rsrq_db = rsrq;
        }
        if ch.sinr_db.is_none() {
            ch.sinr_db = sinr;
        }
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
fn extract_kv_i32(line: &str, prefix: &str) -> Option<i32> {
    let mut search_from = 0usize;
    while let Some(rel) = line[search_from..].find(prefix) {
        let pos = search_from + rel;
        let prev_ok = pos == 0
            || !line.as_bytes()[pos - 1].is_ascii_alphanumeric()
                && line.as_bytes()[pos - 1] != b'_';
        let start = pos + prefix.len();
        if !prev_ok {
            search_from = start;
            continue;
        }
        let mut chars = line[start..].chars().peekable();
        let mut num = String::new();
        if chars.peek() == Some(&'-') {
            num.push('-');
            chars.next();
        }
        for c in chars {
            if c.is_ascii_digit() {
                num.push(c);
            } else {
                break;
            }
        }
        if let Ok(v) = num.parse::<i32>() {
            return Some(v);
        }
        search_from = start;
    }
    None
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
        assert_eq!(sim0[0].bandwidth_khz, Some(100000));
        assert_eq!(sim0[1].band_key, "b3");
        assert_eq!(sim0[1].role, "ca_secondary");
        assert_eq!(sim0[1].bandwidth_khz, Some(20000));

        let sim1 = parse_dumpsys_telephony_bands(sample, 1);
        assert_eq!(sim1.len(), 1);
        assert_eq!(sim1[0].band_key, "b7");
    }

    #[test]
    fn extracts_non_geolocating_pci_and_signal_metrics_without_cell_ids() {
        let sample = r#"
Phone Id=0
  mPhysicalChannelConfigs=[
    {mConnectionStatus=PrimaryServing,mCellBandwidthDownlinkKhz=100000,mRat=NR,mChannelNumber=633984,mBand=78,mPhysicalCellId=42},
    {mConnectionStatus=SecondaryServing,mCellBandwidthDownlinkKhz=20000,mRat=LTE,mChannelNumber=1300,mBand=3}
  ]
  CellIdentityLte:{ mCi=268435455 mPci=117 mTac=12345 mEarfcn=1300 mBands=[3] mBandwidth=20000 }
  CellIdentityNr:{ mNci=123456789012 mPci=42 mTac=54321 mNrArfcn=633984 mBands=[78] }
  CellSignalStrengthLte: rssi=-65 rsrp=-92 rsrq=-11 rssnr=14 cqi=10 ta=2
  CellSignalStrengthNr: csiRsrp=2147483647 ssRsrp=-86 ssRsrq=-9 ssSinr=19
"#;
        let sim0 = parse_dumpsys_telephony_bands(sample, 0);
        assert_eq!(sim0.len(), 2);
        let nr = &sim0[0];
        assert_eq!(nr.band_key, "n78");
        assert_eq!(nr.pci, Some(42));
        assert_eq!(nr.bandwidth_khz, Some(100000));
        assert_eq!(nr.rsrp_dbm, Some(-86));
        assert_eq!(nr.rsrq_db, Some(-9));
        assert_eq!(nr.sinr_db, Some(19));

        let lte = &sim0[1];
        assert_eq!(lte.band_key, "b3");
        assert_eq!(lte.pci, Some(117));
        assert_eq!(lte.bandwidth_khz, Some(20000));
        assert_eq!(lte.rsrp_dbm, Some(-92));
        assert_eq!(lte.rsrq_db, Some(-11));
        assert_eq!(lte.sinr_db, Some(14));

        let serialized = serde_json::to_string(&sim0).unwrap();
        assert!(!serialized.contains("268435455"));
        assert!(!serialized.contains("123456789012"));
        assert!(!serialized.contains("12345"));
        assert!(!serialized.contains("54321"));
    }
}
