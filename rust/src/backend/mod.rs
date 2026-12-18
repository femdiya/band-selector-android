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

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Default)]
struct SignalMetrics {
    rsrp: Option<i32>,
    rsrq: Option<i32>,
    sinr: Option<i32>,
}

#[cfg_attr(not(unix), allow(dead_code))]
impl SignalMetrics {
    fn merge_missing(&mut self, rsrp: Option<i32>, rsrq: Option<i32>, sinr: Option<i32>) {
        if self.rsrp.is_none() {
            self.rsrp = rsrp;
        }
        if self.rsrq.is_none() {
            self.rsrq = rsrq;
        }
        if self.sinr.is_none() {
            self.sinr = sinr;
        }
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Default)]
struct ServiceStateCamped {
    in_service: bool,
    rat: Option<&'static str>,
    channel_number: Option<u32>,
    bandwidth_khz: Option<u32>,
    pci: Option<u16>,
}

/// Parses serving & Carrier Aggregation bands and non-geolocating RF metrics
/// from `dumpsys telephony.registry` (strictly omitting cell/TAC/LAC IDs).
#[cfg_attr(not(unix), allow(dead_code))]
pub fn parse_dumpsys_telephony_bands(dump: &str, slot: u8) -> Vec<LiveChannelBand> {
    let mut channels: Vec<LiveChannelBand> = Vec::new();
    let mut signal_by_rat: BTreeMap<&'static str, SignalMetrics> = BTreeMap::new();
    let mut camped = ServiceStateCamped::default();
    let mut current_phone: Option<u8> = None;
    let mut in_physical_configs = false;
    let mut in_cell_info = false;
    let mut cell_info_depth = 0usize;
    let mut skip_unregistered_cell = false;

    for raw_line in dump.lines() {
        let line = raw_line.trim();
        if is_post_state_section(line) {
            break;
        }
        if let Some(pid) = parse_phone_header(line) {
            current_phone = Some(pid);
            in_physical_configs = false;
            in_cell_info = false;
            cell_info_depth = 0;
            skip_unregistered_cell = false;
            continue;
        }
        if current_phone.is_some_and(|pid| pid != slot) {
            continue;
        }
        if line.contains("mBarringInfo") {
            continue;
        }

        if line.contains("mPhysicalChannelConfigs=") {
            in_cell_info = false;
            cell_info_depth = 0;
            skip_unregistered_cell = false;
            in_physical_configs = !line.contains(']');
            parse_physical_channel_entries(line, &mut channels);
            continue;
        }
        if in_physical_configs {
            parse_physical_channel_entries(line, &mut channels);
            if line.contains(']') {
                in_physical_configs = false;
            }
            continue;
        }
        if line.contains("PhysicalChannelConfig")
            || (line.contains("mBand=") && !line.contains("mServiceState="))
        {
            parse_physical_channel_entries(line, &mut channels);
            continue;
        }

        if line.contains("mServiceState=") {
            in_cell_info = false;
            cell_info_depth = 0;
            skip_unregistered_cell = false;
            update_camped_from_service_state(line, &mut camped);
            parse_cell_identity_and_signal(line, &mut channels, &mut signal_by_rat, &mut camped);
            continue;
        }

        if line.contains("mSignalStrength=") {
            in_cell_info = false;
            cell_info_depth = 0;
            skip_unregistered_cell = false;
            parse_cell_identity_and_signal(line, &mut channels, &mut signal_by_rat, &mut camped);
            continue;
        }

        if let Some((_, after_eq)) = line.split_once("mCellInfo=") {
            cell_info_depth = update_bracket_depth(0, after_eq);
            in_cell_info = cell_info_depth > 0;
            parse_cell_info_segments(
                after_eq,
                &mut skip_unregistered_cell,
                &mut channels,
                &mut signal_by_rat,
                &mut camped,
            );
            if !in_cell_info {
                skip_unregistered_cell = false;
            }
            continue;
        }

        if in_cell_info {
            if line.contains("CellInfo") {
                parse_cell_info_segments(
                    line,
                    &mut skip_unregistered_cell,
                    &mut channels,
                    &mut signal_by_rat,
                    &mut camped,
                );
            } else {
                if line.contains("mRegistered=NO") {
                    skip_unregistered_cell = true;
                } else if line.contains("mRegistered=YES") {
                    skip_unregistered_cell = false;
                }
                if !skip_unregistered_cell {
                    parse_cell_identity_and_signal(
                        line,
                        &mut channels,
                        &mut signal_by_rat,
                        &mut camped,
                    );
                }
            }
            cell_info_depth = update_bracket_depth(cell_info_depth, line);
            if cell_info_depth == 0 {
                in_cell_info = false;
                skip_unregistered_cell = false;
            }
            continue;
        }

        if line.contains("CellInfo") {
            parse_cell_info_segments(
                line,
                &mut skip_unregistered_cell,
                &mut channels,
                &mut signal_by_rat,
                &mut camped,
            );
            continue;
        }

        parse_cell_identity_and_signal(line, &mut channels, &mut signal_by_rat, &mut camped);
    }

    if channels.is_empty() && camped.in_service {
        if let (Some(rat), Some(arfcn)) = (camped.rat, camped.channel_number) {
            if let Some(band_key) = band_key_from_arfcn(rat, arfcn) {
                let entry = make_band_entry(rat, &band_key, true, true);
                channels.push(LiveChannelBand {
                    rat: rat.to_string(),
                    band_key,
                    code: entry.code,
                    role: "camped".to_string(),
                    arfcn: Some(arfcn),
                    pci: camped.pci,
                    bandwidth_khz: camped.bandwidth_khz,
                    rsrp_dbm: None,
                    rsrq_db: None,
                    sinr_db: None,
                });
            }
        }
    }

    for (rat, metrics) in signal_by_rat {
        apply_signal_metrics(&mut channels, rat, metrics.rsrp, metrics.rsrq, metrics.sinr);
    }

    channels
}

#[cfg_attr(not(unix), allow(dead_code))]
fn is_post_state_section(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.starts_with("local logs:")
        || lower.starts_with("registrations:")
        || lower.starts_with("mrecords:")
        || lower.starts_with("mphonecapability=")
        || starts_with_iso_timestamp(line)
}

#[cfg_attr(not(unix), allow(dead_code))]
fn starts_with_iso_timestamp(line: &str) -> bool {
    let b = line.as_bytes();
    b.len() >= 11
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[10] == b'T'
}

#[cfg_attr(not(unix), allow(dead_code))]
fn update_bracket_depth(mut depth: usize, s: &str) -> usize {
    for ch in s.chars() {
        match ch {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth
}

#[cfg_attr(not(unix), allow(dead_code))]
fn parse_cell_info_segments(
    line: &str,
    skip_unregistered: &mut bool,
    channels: &mut Vec<LiveChannelBand>,
    signal_by_rat: &mut BTreeMap<&'static str, SignalMetrics>,
    camped: &mut ServiceStateCamped,
) {
    let mut saw_cell_info = false;
    for seg in line.split("CellInfo") {
        if !saw_cell_info {
            saw_cell_info = true;
            if !seg.contains("CellIdentity") && !seg.contains("CellSignalStrength") {
                continue;
            }
        }
        if seg.contains("mRegistered=NO") {
            *skip_unregistered = true;
            continue;
        }
        if seg.contains("mRegistered=YES") {
            *skip_unregistered = false;
        }
        if *skip_unregistered {
            continue;
        }
        parse_cell_identity_and_signal(seg, channels, signal_by_rat, camped);
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
fn parse_cell_identity_and_signal(
    line: &str,
    channels: &mut Vec<LiveChannelBand>,
    signal_by_rat: &mut BTreeMap<&'static str, SignalMetrics>,
    camped: &mut ServiceStateCamped,
) {
    if line.contains("CellIdentityLte") {
        let pci = extract_kv_u16(line, "mPci")
            .or_else(|| extract_kv_u16(line, "pci"))
            .filter(|&p| p <= 503);
        let bandwidth_khz = extract_kv_u32(line, "mBandwidth")
            .or_else(|| extract_kv_u32(line, "bandwidth"))
            .filter(|&bw| bw > 0 && bw < 1_000_000);
        if camped.rat == Some("lte") {
            if camped.pci.is_none() {
                camped.pci = pci;
            }
            if camped.bandwidth_khz.is_none() {
                camped.bandwidth_khz = bandwidth_khz;
            }
        }
        for band_num in extract_bracket_numbers(line, "mBands=[") {
            upsert_channel_metrics(
                channels,
                "lte",
                &format!("b{band_num}"),
                "serving",
                None,
                pci,
                bandwidth_khz,
            );
        }
    }
    if line.contains("CellIdentityNr") {
        let pci = extract_kv_u16(line, "mPci")
            .or_else(|| extract_kv_u16(line, "pci"))
            .filter(|&p| p <= 1007);
        if camped.rat == Some("nr") && camped.pci.is_none() {
            camped.pci = pci;
        }
        for band_num in extract_bracket_numbers(line, "mBands=[") {
            upsert_channel_metrics(
                channels,
                "nr",
                &format!("n{band_num}"),
                "serving",
                None,
                pci,
                None,
            );
        }
    }
    if let Some(seg) = slice_signal_segment(line, "CellSignalStrengthLte") {
        let rsrp = extract_kv_i32(seg, "rsrp")
            .or_else(|| extract_kv_i32(seg, "mRsrp"))
            .filter(|v| (-160..=-20).contains(v));
        let rsrq = extract_kv_i32(seg, "rsrq")
            .or_else(|| extract_kv_i32(seg, "mRsrq"))
            .filter(|v| (-40..=5).contains(v));
        let sinr = extract_kv_i32(seg, "rssnr")
            .or_else(|| extract_kv_i32(seg, "mRssnr"))
            .or_else(|| extract_kv_i32(seg, "sinr"))
            .filter(|v| (-30..=50).contains(v));
        if rsrp.is_some() || rsrq.is_some() || sinr.is_some() {
            signal_by_rat
                .entry("lte")
                .or_default()
                .merge_missing(rsrp, rsrq, sinr);
        }
    }
    if let Some(seg) = slice_signal_segment(line, "CellSignalStrengthNr") {
        let rsrp = extract_kv_i32(seg, "ssRsrp")
            .or_else(|| extract_kv_i32(seg, "mSsRsrp"))
            .or_else(|| extract_kv_i32(seg, "rsrp"))
            .filter(|v| (-160..=-20).contains(v));
        let rsrq = extract_kv_i32(seg, "ssRsrq")
            .or_else(|| extract_kv_i32(seg, "mSsRsrq"))
            .or_else(|| extract_kv_i32(seg, "rsrq"))
            .filter(|v| (-40..=5).contains(v));
        let sinr = extract_kv_i32(seg, "ssSinr")
            .or_else(|| extract_kv_i32(seg, "mSsSinr"))
            .or_else(|| extract_kv_i32(seg, "sinr"))
            .filter(|v| (-30..=50).contains(v));
        if rsrp.is_some() || rsrq.is_some() || sinr.is_some() {
            signal_by_rat
                .entry("nr")
                .or_default()
                .merge_missing(rsrp, rsrq, sinr);
        }
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
fn slice_signal_segment<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    let start = line.find(marker)?;
    let rest = &line[start + marker.len()..];
    let end = rest
        .find("CellSignalStrength")
        .map_or(line.len(), |rel| start + marker.len() + rel);
    Some(&line[start..end])
}

#[cfg_attr(not(unix), allow(dead_code))]
fn update_camped_from_service_state(line: &str, camped: &mut ServiceStateCamped) {
    let voice_in_service = extract_kv_u32(line, "mVoiceRegState") == Some(0);
    let data_in_service = extract_kv_u32(line, "mDataRegState") == Some(0);
    if !voice_in_service && !data_in_service {
        return;
    }
    camped.in_service = true;
    camped.rat = extract_ril_rat(line, "getRilDataRadioTechnology")
        .or_else(|| extract_ril_rat(line, "mRilDataRadioTechnology"))
        .or_else(|| extract_ril_rat(line, "getRilVoiceRadioTechnology"))
        .or_else(|| extract_ril_rat(line, "mRilVoiceRadioTechnology"))
        .or_else(|| cell_identity_rat(line))
        .or(camped.rat);
    camped.channel_number = extract_kv_u32(line, "mChannelNumber")
        .or_else(|| extract_kv_u32(line, "mEarfcn"))
        .or_else(|| extract_kv_u32(line, "mNrArfcn"))
        .or_else(|| extract_kv_u32(line, "mUarfcn"))
        .or_else(|| extract_kv_u32(line, "mArfcn"))
        .filter(|&c| c < i32::MAX as u32)
        .or(camped.channel_number);
    camped.bandwidth_khz = extract_bracket_numbers_u32(line, "mCellBandwidths=[")
        .into_iter()
        .find(|&bw| bw > 0 && bw < 1_000_000)
        .or_else(|| {
            extract_kv_u32(line, "mBandwidth")
                .or_else(|| extract_kv_u32(line, "bandwidth"))
                .filter(|&bw| bw > 0 && bw < 1_000_000)
        })
        .or(camped.bandwidth_khz);
    let max_pci = if camped.rat == Some("lte") { 503 } else { 1007 };
    camped.pci = extract_kv_u16(line, "mPci")
        .or_else(|| extract_kv_u16(line, "pci"))
        .filter(|&p| p <= max_pci)
        .or(camped.pci);
}

#[cfg_attr(not(unix), allow(dead_code))]
fn extract_ril_rat(line: &str, key: &str) -> Option<&'static str> {
    let start = find_kv_value_start(line, key)?;
    let rest = &line[start..];
    let end = rest.find([',', ' ', '}', ']']).unwrap_or(rest.len());
    normalize_rat_token(&rest[..end])
}

#[cfg_attr(not(unix), allow(dead_code))]
fn cell_identity_rat(line: &str) -> Option<&'static str> {
    if line.contains("CellIdentityNr") {
        Some("nr")
    } else if line.contains("CellIdentityLte") {
        Some("lte")
    } else if line.contains("CellIdentityWcdma") {
        Some("umts")
    } else if line.contains("CellIdentityGsm") {
        Some("gsm")
    } else {
        None
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
fn normalize_rat_token(raw: &str) -> Option<&'static str> {
    let upper = raw.trim().to_ascii_uppercase();
    let code = upper.split('(').next().unwrap_or("").trim();
    if upper.is_empty()
        || upper == "UNKNOWN"
        || code == "0"
        || upper.contains("IWLAN")
        || code == "18"
    {
        return None;
    }
    if upper.contains("NR") || code == "20" {
        Some("nr")
    } else if upper.contains("LTE") || code == "14" || code == "19" {
        Some("lte")
    } else if upper.contains("UMTS")
        || upper.contains("WCDMA")
        || upper.contains("HSPA")
        || upper.contains("HSDPA")
        || upper.contains("HSUPA")
        || matches!(code, "3" | "9" | "10" | "11" | "15")
    {
        Some("umts")
    } else if upper.contains("GSM")
        || upper.contains("GPRS")
        || upper.contains("EDGE")
        || matches!(code, "1" | "2" | "16")
    {
        Some("gsm")
    } else {
        None
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
fn band_key_from_arfcn(rat: &str, arfcn: u32) -> Option<String> {
    match rat {
        "lte" => lte_band_from_earfcn(arfcn).map(|b| format!("b{b}")),
        "nr" => nr_band_from_nrarfcn(arfcn).map(|b| format!("n{b}")),
        "umts" => umts_band_from_uarfcn(arfcn).map(|b| format!("b{b}")),
        "gsm" => gsm_band_from_arfcn(arfcn).map(str::to_string),
        _ => None,
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
fn lookup_band_range(table: &[(u32, u32, u16)], arfcn: u32) -> Option<u16> {
    table
        .iter()
        .find(|&&(lo, hi, _)| (lo..=hi).contains(&arfcn))
        .map(|&(_, _, band)| band)
}

#[cfg_attr(not(unix), allow(dead_code))]
fn lte_band_from_earfcn(earfcn: u32) -> Option<u16> {
    // 3GPP TS 36.101 DL EARFCN ranges.
    const LTE_RANGES: &[(u32, u32, u16)] = &[
        (0, 599, 1),
        (600, 1199, 2),
        (1200, 1949, 3),
        (1950, 2399, 4),
        (2400, 2649, 5),
        (2750, 3449, 7),
        (3450, 3799, 8),
        (5010, 5179, 12),
        (5180, 5279, 13),
        (5730, 5849, 17),
        (5850, 5999, 18),
        (6000, 6149, 19),
        (6150, 6449, 20),
        (8040, 8689, 25),
        (8690, 9039, 26),
        (9210, 9659, 28),
        (9770, 9869, 30),
        (9920, 10359, 32),
        (36200, 36349, 34),
        (37750, 38249, 38),
        (38250, 38649, 39),
        (38650, 39649, 40),
        (39650, 41589, 41),
        (41590, 43589, 42),
        (43590, 45589, 43),
        (46790, 54539, 46),
        (55240, 56739, 48),
        (66436, 67335, 66),
        (68586, 68935, 71),
    ];
    lookup_band_range(LTE_RANGES, earfcn)
}

#[cfg_attr(not(unix), allow(dead_code))]
fn umts_band_from_uarfcn(uarfcn: u32) -> Option<u16> {
    // 3GPP TS 25.101 DL UARFCN ranges.
    const UMTS_RANGES: &[(u32, u32, u16)] = &[
        (10562, 10838, 1),
        (9662, 9938, 2),
        (1537, 1738, 4),
        (4357, 4458, 5),
        (2937, 3088, 8),
    ];
    lookup_band_range(UMTS_RANGES, uarfcn)
}

#[cfg_attr(not(unix), allow(dead_code))]
fn nr_band_from_nrarfcn(nrarfcn: u32) -> Option<u16> {
    // 3GPP TS 38.104 DL NR-ARFCN ranges.
    // shortcut: overlapping NR-ARFCN ranges prefer the primary global band when mBand= is absent; upgrade if regional disambiguation is needed.
    const NR_RANGES: &[(u32, u32, u16)] = &[
        (620000, 653333, 78),
        (653334, 680000, 77),
        (693334, 733333, 79),
        (422000, 434000, 1),
        (386000, 398000, 2),
        (361000, 376000, 3),
        (173800, 178800, 5),
        (524000, 538000, 7),
        (185000, 192000, 8),
        (158200, 164200, 20),
        (151600, 160600, 28),
        (514000, 524000, 38),
        (460000, 480000, 40),
        (499200, 537999, 41),
        (422000, 440000, 66),
        (123400, 130400, 71),
    ];
    lookup_band_range(NR_RANGES, nrarfcn)
}

#[cfg_attr(not(unix), allow(dead_code))]
fn gsm_band_from_arfcn(arfcn: u32) -> Option<&'static str> {
    // 3GPP TS 45.005 ARFCN ranges.
    // shortcut: ARFCN 512..=810 overlaps PCS 1900 and DCS 1800; defaults to dcs_1800 when mBand= is absent.
    match arfcn {
        0..=124 | 975..=1023 => Some("egsm_900"),
        128..=251 => Some("gsm_850"),
        512..=885 => Some("dcs_1800"),
        _ => None,
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
fn parse_phone_header(line: &str) -> Option<u8> {
    for prefix in ["Phone Id=", "Phone Id = ", "mPhoneId=", "phoneId="] {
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
fn extract_brace_objects(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = None;
    for (idx, ch) in line.char_indices() {
        match ch {
            '{' => {
                if depth == 0 {
                    start = Some(idx);
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if let Some(s) = start.take() {
                        out.push(&line[s..=idx]);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg_attr(not(unix), allow(dead_code))]
fn parse_physical_channel_entries(line: &str, channels: &mut Vec<LiveChannelBand>) {
    let objects = extract_brace_objects(line);
    let entries: Vec<&str> = if objects.is_empty() {
        vec![line]
    } else {
        objects
    };
    for entry in entries {
        if let Some(ch) = parse_physical_channel_line(entry) {
            if !channels.iter().any(|existing| {
                existing.rat == ch.rat
                    && existing.band_key == ch.band_key
                    && existing.role == ch.role
            }) {
                channels.push(ch);
            }
        }
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
fn parse_physical_channel_line(line: &str) -> Option<LiveChannelBand> {
    let lower = line.to_ascii_lowercase();
    let rat = extract_ril_rat(line, "mNetworkType")
        .or_else(|| extract_ril_rat(line, "networkType"))
        .or_else(|| extract_ril_rat(line, "mRat"))
        .or_else(|| extract_ril_rat(line, "rat"))
        .or_else(|| extract_ril_rat(line, "network"))
        .or_else(|| {
            if lower.contains("umts") || lower.contains("wcdma") || lower.contains("hspa") {
                Some("umts")
            } else if lower.contains("gsm") {
                Some("gsm")
            } else {
                None
            }
        })?;

    let arfcn = extract_kv_u32(line, "mDownlinkChannelNumber")
        .or_else(|| extract_kv_u32(line, "downlinkChannelNumber"))
        .or_else(|| extract_kv_u32(line, "mChannelNumber"))
        .or_else(|| extract_kv_u32(line, "channelNumber"))
        .filter(|&a| a < i32::MAX as u32);

    let band_num = extract_kv_u16(line, "mBand")
        .or_else(|| extract_kv_u16(line, "band"))
        .filter(|&b| b > 0);

    let key = match band_num {
        Some(num) => match rat {
            "nr" => format!("n{num}"),
            "lte" | "umts" => format!("b{num}"),
            "gsm" => match num {
                850 => "gsm_850".to_string(),
                900 => "egsm_900".to_string(),
                1800 => "dcs_1800".to_string(),
                1900 => "pcs_1900".to_string(),
                _ => format!("gsm_{num}"),
            },
            _ => return None,
        },
        None => band_key_from_arfcn(rat, arfcn?)?,
    };

    let role = if lower.contains("secondary") {
        "ca_secondary"
    } else {
        "primary"
    };

    let entry = make_band_entry(rat, &key, true, true);
    let max_pci = if rat == "lte" { 503 } else { 1007 };
    let pci = extract_kv_u16(line, "mPhysicalCellId")
        .or_else(|| extract_kv_u16(line, "physicalCellId"))
        .or_else(|| extract_kv_u16(line, "mPci"))
        .or_else(|| extract_kv_u16(line, "pci"))
        .filter(|&p| p <= max_pci);
    let bandwidth_khz = extract_kv_u32(line, "mCellBandwidthDownlinkKhz")
        .or_else(|| extract_kv_u32(line, "cellBandwidthDownlinkKhz"))
        .or_else(|| extract_kv_u32(line, "mBandwidth"))
        .or_else(|| extract_kv_u32(line, "bandwidth"))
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
fn find_kv_value_start(line: &str, key: &str) -> Option<usize> {
    let key = key.trim_end_matches('=');
    let bytes = line.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = line[search_from..].find(key) {
        let pos = search_from + rel;
        let prev_ok =
            pos == 0 || (!bytes[pos - 1].is_ascii_alphanumeric() && bytes[pos - 1] != b'_');
        let mut cursor = pos + key.len();
        if !prev_ok {
            search_from = cursor;
            continue;
        }
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'=' {
            cursor += 1;
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            return Some(cursor);
        }
        search_from = pos + key.len();
    }
    None
}

#[cfg_attr(not(unix), allow(dead_code))]
fn extract_kv_i32(line: &str, prefix: &str) -> Option<i32> {
    let mut offset = 0usize;
    while let Some(rel_start) = find_kv_value_start(&line[offset..], prefix) {
        let start = offset + rel_start;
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
        offset = start;
    }
    None
}

#[cfg_attr(not(unix), allow(dead_code))]
fn extract_kv_u16(line: &str, prefix: &str) -> Option<u16> {
    let start = find_kv_value_start(line, prefix)?;
    let digits: String = line[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u16>().ok()
}

#[cfg_attr(not(unix), allow(dead_code))]
fn extract_kv_u32(line: &str, prefix: &str) -> Option<u32> {
    let start = find_kv_value_start(line, prefix)?;
    let digits: String = line[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u32>().ok()
}

#[cfg_attr(not(unix), allow(dead_code))]
fn extract_bracket_numbers(line: &str, prefix: &str) -> Vec<u16> {
    extract_bracket_numbers_u32(line, prefix)
        .into_iter()
        .filter_map(|v| u16::try_from(v).ok())
        .collect()
}

#[cfg_attr(not(unix), allow(dead_code))]
fn extract_bracket_numbers_u32(line: &str, prefix: &str) -> Vec<u32> {
    let Some(pos) = line.find(prefix) else {
        return Vec::new();
    };
    let rest = &line[pos + prefix.len()..];
    let Some(end) = rest.find(']') else {
        return Vec::new();
    };
    rest[..end]
        .split(',')
        .filter_map(|s| s.trim().parse::<u32>().ok())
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

    #[test]
    fn parses_android_16_single_line_ca_standby_camped_and_ignores_stale_sections() {
        let sample = r#"
last known state:
  Phone Id=0
    mServiceState={mVoiceRegState=0(IN_SERVICE), mDataRegState=0(IN_SERVICE), getRilVoiceRadioTechnology=14(LTE), getRilDataRadioTechnology=19(LTE_CA), mChannelNumber=1800, mCellBandwidths=[20000, 20000, 15000], mCellIdentity=CellIdentityLte:{ mCi=9990001 mPci=407 mTac=77701 mEarfcn=1800 mBands=[] mBandwidth=20000 }}
    mSignalStrength=SignalStrength:{mLte=CellSignalStrengthLte: rssi=-69 rsrp=-100 rsrq=-10 rssnr=16 level=3,mNr=CellSignalStrengthNr:{ csiRsrp = 2147483647 ssRsrp = 2147483647 ssRsrq = 2147483647 ssSinr = 2147483647 }}
    mBarringInfo=BarringInfo {mCellIdentity=CellIdentityWcdma:{ mLac=11111 mCid=22222 mPsc=5 mUarfcn=10662 }}
    mPhysicalChannelConfigs=[{mConnectionStatus=PrimaryServing,mCellBandwidthDownlinkKhz=20000,mNetworkType=LTE,mDownlinkChannelNumber=1800,mPhysicalCellId=407,mBand=3}, {mConnectionStatus=SecondaryServing,mCellBandwidthDownlinkKhz=20000,mNetworkType=LTE,mDownlinkChannelNumber=3348,mPhysicalCellId=407,mBand=7}, {mConnectionStatus=SecondaryServing,mCellBandwidthDownlinkKhz=15000,mNetworkType=LTE,mDownlinkChannelNumber=100,mPhysicalCellId=407,mBand=1}]
    mCellInfo=[CellInfoLte:{mRegistered=NO mCellIdentity=CellIdentityLte:{ mCi=8880001 mPci=99 mTac=66601 mBands=[20] }}]
  Phone Id = 1
    mServiceState={mVoiceRegState=0(IN_SERVICE), mDataRegState=0(IN_SERVICE), getRilVoiceRadioTechnology=14(LTE), getRilDataRadioTechnology=18(IWLAN), mChannelNumber=3348, mCellBandwidths=[20000], mCellIdentity=CellIdentityLte:{ mCi=9990002 mPci=215 mTac=77702 mEarfcn=3348 mBands=[] mBandwidth=20000 }}
    mSignalStrength=SignalStrength:{mLte=CellSignalStrengthLte: rssi=-67 rsrp=-98 rsrq=-14 rssnr=14 level=3,mNr=CellSignalStrengthNr:{ ssRsrp = 2147483647 ssRsrq = 2147483647 ssSinr = 2147483647 }}
    mPhysicalChannelConfigs=[]
    mCellInfo=[CellInfoLte:{mRegistered=NO mCellIdentity=CellIdentityLte:{ mCi=8880002 mPci=55 mTac=66602 mBands=[28] } CellSignalStrengthLte: rsrp=-120 rsrq=-19 rssnr=-5}]
  mPhoneCapability=maxActiveVoiceSubscriptions=2
local logs:
  2026-12-18T12:00:00.000 - Phone Id=1 mPhysicalChannelConfigs=[{mConnectionStatus=PrimaryServing,mNetworkType=NR,mDownlinkChannelNumber=633984,mBand=78}]
"#;

        let sim0 = parse_dumpsys_telephony_bands(sample, 0);
        assert_eq!(sim0.len(), 3);
        assert_eq!(sim0[0].band_key, "b3");
        assert_eq!(sim0[0].role, "primary");
        assert_eq!(sim0[0].arfcn, Some(1800));
        assert_eq!(sim0[0].pci, Some(407));
        assert_eq!(sim0[0].bandwidth_khz, Some(20000));
        assert_eq!(sim0[1].band_key, "b7");
        assert_eq!(sim0[1].role, "ca_secondary");
        assert_eq!(sim0[2].band_key, "b1");
        assert_eq!(sim0[2].role, "ca_secondary");
        for ch in &sim0 {
            assert_eq!(ch.rsrp_dbm, Some(-100));
            assert_eq!(ch.rsrq_db, Some(-10));
            assert_eq!(ch.sinr_db, Some(16));
        }
        let s0_json = serde_json::to_string(&sim0).unwrap();
        assert!(!s0_json.contains("9990001"));
        assert!(!s0_json.contains("77701"));
        assert!(!s0_json.contains("8880001"));

        let sim1 = parse_dumpsys_telephony_bands(sample, 1);
        assert_eq!(sim1.len(), 1);
        assert_eq!(sim1[0].band_key, "b7");
        assert_eq!(sim1[0].role, "camped");
        assert_eq!(sim1[0].arfcn, Some(3348));
        assert_eq!(sim1[0].pci, Some(215));
        assert_eq!(sim1[0].bandwidth_khz, Some(20000));
        assert_eq!(sim1[0].rsrp_dbm, Some(-98));
        assert_eq!(sim1[0].rsrq_db, Some(-14));
        assert_eq!(sim1[0].sinr_db, Some(14));
        let s1_json = serde_json::to_string(&sim1).unwrap();
        assert!(!s1_json.contains("9990002"));
        assert!(!s1_json.contains("77702"));
        assert!(!s1_json.contains("8880002"));
        assert!(!s1_json.contains("66602"));
    }

    #[test]
    fn handles_out_of_service_and_3gpp_channel_fallback_mappings() {
        let oos = r#"
Phone Id=0
  mServiceState={mVoiceRegState=1(OUT_OF_SERVICE), mDataRegState=1(OUT_OF_SERVICE), getRilVoiceRadioTechnology=14(LTE), mChannelNumber=3348, mCellIdentity=CellIdentityLte:{ mBands=[] }}
  mPhysicalChannelConfigs=[]
"#;
        assert!(parse_dumpsys_telephony_bands(oos, 0).is_empty());

        let umts_b8 = r#"
Phone Id=0
  mServiceState={mVoiceRegState=0(IN_SERVICE), mDataRegState=1(OUT_OF_SERVICE), getRilVoiceRadioTechnology=3(UMTS), mChannelNumber=2963, mCellIdentity=CellIdentityWcdma:{ mLac=1234 mCid=5678 }}
  mPhysicalChannelConfigs=[]
"#;
        let b8 = parse_dumpsys_telephony_bands(umts_b8, 0);
        assert_eq!(b8.len(), 1);
        assert_eq!(b8[0].rat, "umts");
        assert_eq!(b8[0].band_key, "b8");
        assert_eq!(b8[0].role, "camped");
        let b8_json = serde_json::to_string(&b8).unwrap();
        assert!(!b8_json.contains("1234"));
        assert!(!b8_json.contains("5678"));

        assert_eq!(umts_band_from_uarfcn(2963), Some(8));
        assert_eq!(umts_band_from_uarfcn(10662), Some(1));
        assert_eq!(nr_band_from_nrarfcn(633984), Some(78));
        assert_eq!(lte_band_from_earfcn(1800), Some(3));
        assert_eq!(lte_band_from_earfcn(3348), Some(7));
    }
}
