use std::collections::{BTreeMap, BTreeSet};

use crate::backend::android_rat::{
    compute_next_allowed_mask, family_enabled_in_mask, format_binary_bitmask, rat_families_match,
    CmdPhoneRatController, RatController,
};
use crate::backend::{
    build_diagnostics_report, collect_live_rf_from_dumpsys, BackendError, ModemBackend,
};
use crate::catalog::{make_band_entry, rat_label};
use crate::protocol::{
    emit_log, BandEntry, BandSelection, BandsSnapshot, DiagnosticsReport, ErrorCode, LiveRfResult,
    LogLevel, PersistenceKind, ProbeInfo, RatFamilyState,
};
#[cfg(unix)]
use crate::safety::classify_io_error;
use crate::safety::{read_selinux_context, validate_write, verify_roundtrip};

const MTK_GSM_BITS: &[(u8, &str)] = &[
    (0, "pgsm_900"),
    (1, "egsm_900"),
    (2, "gsm_450"),
    (3, "dcs_1800"),
    (4, "pcs_1900"),
    (5, "gsm_480"),
    (6, "gsm_750"),
    (7, "gsm_850"),
];

pub trait AtTransport: Send {
    fn transport_name(&self) -> &str;
    fn send_at(&mut self, cmd: &str) -> Result<Vec<String>, BackendError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpbsehMasks {
    pub gsm: String,
    pub umts: String,
    pub lte: String,
    pub nr: String,
}

impl EpbsehMasks {
    pub fn chunk_counts(&self) -> [usize; 4] {
        [
            (self.gsm.len() / 8).max(1),
            (self.umts.len() / 8).max(1),
            (self.lte.len() / 8).max(1),
            (self.nr.len() / 8).max(1),
        ]
    }

    pub fn format_set_command(&self) -> String {
        format!(
            "AT+EPBSEH=\"{}\",\"{}\",\"{}\",\"{}\"",
            self.gsm, self.umts, self.lte, self.nr
        )
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
const RILD_ATCI_MAX_CMD_BYTES: usize = 8192;
#[cfg_attr(not(unix), allow(dead_code))]
const AT_MAX_REPLY_BYTES: usize = 65_536;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpbseMasks {
    pub gsm: u32,
    pub umts: u32,
    pub lte_words: Vec<u32>,
}

impl EpbseMasks {
    pub fn lte_word_count(&self) -> usize {
        self.lte_words.len()
    }

    pub fn format_set_command(&self) -> String {
        let mut parts = Vec::with_capacity(2 + self.lte_words.len());
        parts.push(self.gsm.to_string());
        parts.push(self.umts.to_string());
        for word in &self.lte_words {
            parts.push(word.to_string());
        }
        format!("AT+EPBSE={}", parts.join(","))
    }
}

pub fn filter_urc_lines(lines: &[String]) -> Vec<String> {
    const URC_PREFIXES: &[&str] = &[
        "+CREG:", "+CEREG:", "+C5GREG:", "+EIND:", "+ECSQ:", "+EUSIM:", "+ERPRAT:", "+ESIMS:",
        "+EGREG:",
    ];
    lines
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .filter(|s| !URC_PREFIXES.iter().any(|p| s.starts_with(p)))
        .collect()
}

pub fn parse_epbseh_response(lines: &[String]) -> Result<EpbsehMasks, BackendError> {
    for line in filter_urc_lines(lines) {
        if let Some(rest) = line.strip_prefix("+EPBSEH:") {
            let parts: Vec<String> = rest
                .split(',')
                .map(|p| p.trim().trim_matches('"').to_ascii_uppercase())
                .collect();
            if parts.len() >= 4 {
                for (idx, p) in parts.iter().take(4).enumerate() {
                    if p.is_empty()
                        || !p.len().is_multiple_of(8)
                        || !p.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        return Err(BackendError::new(
                            ErrorCode::ProtocolError,
                            format!(
                                "Malformed AT+EPBSEH hex mask field #{idx}: '{p}' (expected non-empty multiple of 8 hex chars)."
                            ),
                        ));
                    }
                }
                return Ok(EpbsehMasks {
                    gsm: parts[0].clone(),
                    umts: parts[1].clone(),
                    lte: parts[2].clone(),
                    nr: parts[3].clone(),
                });
            }
        }
    }
    Err(BackendError::new(
        ErrorCode::ProtocolError,
        "Missing +EPBSEH: line in modem response.",
    ))
}

pub fn parse_epbse_response(lines: &[String]) -> Result<EpbseMasks, BackendError> {
    for line in filter_urc_lines(lines) {
        if let Some(rest) = line.strip_prefix("+EPBSE:") {
            let parts: Vec<&str> = rest.split(',').map(str::trim).collect();
            if !(4..=10).contains(&parts.len()) {
                return Err(BackendError::new(
                    ErrorCode::ProtocolError,
                    format!(
                        "Unsupported +EPBSE field count: expected 4..=10, got {}.",
                        parts.len()
                    ),
                ));
            }
            let parse_u32 = |s: &str| -> Result<u32, BackendError> {
                s.parse::<u32>().map_err(|_| {
                    BackendError::new(
                        ErrorCode::ProtocolError,
                        format!("Invalid decimal field in +EPBSE: '{s}'"),
                    )
                })
            };
            let gsm = parse_u32(parts[0])?;
            let umts = parse_u32(parts[1])?;
            let mut lte_words = Vec::with_capacity(parts.len() - 2);
            for part in &parts[2..] {
                lte_words.push(parse_u32(part)?);
            }
            return Ok(EpbseMasks {
                gsm,
                umts,
                lte_words,
            });
        }
    }
    Err(BackendError::new(
        ErrorCode::ProtocolError,
        "Missing +EPBSE: line in modem response.",
    ))
}

fn decode_gsm_words(words: &[u32]) -> Vec<String> {
    let mut keys = Vec::new();
    for (chunk_idx, &word) in words.iter().enumerate() {
        for bit in 0..32u32 {
            if (word & (1u32 << bit)) == 0 {
                continue;
            }
            let global_bit = chunk_idx * 32 + bit as usize;
            if let Some((_, canonical)) =
                MTK_GSM_BITS.iter().find(|(b, _)| *b as usize == global_bit)
            {
                keys.push((*canonical).to_string());
            } else {
                keys.push(format!("gsm_bit_{global_bit}"));
            }
        }
    }
    keys
}

fn encode_gsm_words(keys: &[String], chunk_count: usize) -> Result<Vec<u32>, BackendError> {
    let mut words = vec![0u32; chunk_count.max(1)];
    for key in keys {
        if let Some(&(bit, _)) = MTK_GSM_BITS.iter().find(|(_, k)| *k == key.as_str()) {
            words[0] |= 1u32 << bit;
            continue;
        }
        if let Some(bit_str) = key.strip_prefix("gsm_bit_") {
            let bit = bit_str.parse::<usize>().map_err(|_| {
                BackendError::new(
                    ErrorCode::UnsupportedBandRequested,
                    format!("Unknown MTK GSM band key '{key}'"),
                )
            })?;
            if bit < 8 {
                return Err(BackendError::new(
                    ErrorCode::UnsupportedBandRequested,
                    format!("Non-canonical MTK GSM band key '{key}'"),
                ));
            }
            let chunk_idx = bit / 32;
            let bit_in_word = (bit % 32) as u32;
            if chunk_idx >= words.len() {
                return Err(BackendError::new(
                    ErrorCode::UnsupportedBandRequested,
                    format!(
                        "GSM band '{key}' exceeds modem's mask width ({} chunks).",
                        words.len()
                    ),
                ));
            }
            words[chunk_idx] |= 1u32 << bit_in_word;
            continue;
        }
        return Err(BackendError::new(
            ErrorCode::UnsupportedBandRequested,
            format!("Unknown MTK GSM band key '{key}'"),
        ));
    }
    Ok(words)
}

fn merge_band_selections(base: &BandSelection, extra: &BandSelection) -> BandSelection {
    let mut merged = base.clone();
    for (rat, keys) in extra {
        let entry = merged.entry(rat.clone()).or_default();
        for key in keys {
            if !entry.iter().any(|existing| existing == key) {
                entry.push(key.clone());
            }
        }
    }
    merged
}

pub fn parse_epbseh_set_command(cmd: &str) -> Result<EpbsehMasks, BackendError> {
    let trimmed = cmd.trim();
    if trimmed.contains(['\r', '\n', ';']) {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            "Invalid AT+EPBSEH command: forbidden control or separator characters.",
        ));
    }
    let rest = trimmed.strip_prefix("AT+EPBSEH=").ok_or_else(|| {
        BackendError::new(
            ErrorCode::ProtocolError,
            "Invalid AT+EPBSEH command prefix.",
        )
    })?;
    let parts: Vec<&str> = rest.split(',').collect();
    if parts.len() != 4 {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            format!(
                "Invalid AT+EPBSEH field count: expected 4, got {}.",
                parts.len()
            ),
        ));
    }
    let mut fields = Vec::with_capacity(4);
    for (idx, part) in parts.iter().enumerate() {
        let inner = part
            .trim()
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::ProtocolError,
                    format!("AT+EPBSEH field #{idx} must be double-quoted."),
                )
            })?
            .to_ascii_uppercase();
        if inner.is_empty()
            || !inner.len().is_multiple_of(8)
            || !inner.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(BackendError::new(
                ErrorCode::ProtocolError,
                format!("Malformed AT+EPBSEH hex mask field #{idx}: '{inner}'."),
            ));
        }
        fields.push(inner);
    }
    Ok(EpbsehMasks {
        gsm: fields[0].clone(),
        umts: fields[1].clone(),
        lte: fields[2].clone(),
        nr: fields[3].clone(),
    })
}

pub fn parse_epbse_set_command(cmd: &str) -> Result<EpbseMasks, BackendError> {
    let trimmed = cmd.trim();
    if trimmed.contains(['\r', '\n', ';']) {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            "Invalid AT+EPBSE command: forbidden control or separator characters.",
        ));
    }
    let rest = trimmed.strip_prefix("AT+EPBSE=").ok_or_else(|| {
        BackendError::new(ErrorCode::ProtocolError, "Invalid AT+EPBSE command prefix.")
    })?;
    let parts: Vec<&str> = rest.split(',').collect();
    if !(4..=10).contains(&parts.len()) {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            format!(
                "Invalid AT+EPBSE field count: expected 4..=10, got {}.",
                parts.len()
            ),
        ));
    }
    let parse_u32 = |s: &str, idx: usize| -> Result<u32, BackendError> {
        let t = s.trim();
        if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
            return Err(BackendError::new(
                ErrorCode::ProtocolError,
                format!("Invalid decimal AT+EPBSE field #{idx}: '{t}'."),
            ));
        }
        t.parse::<u32>().map_err(|_| {
            BackendError::new(
                ErrorCode::ProtocolError,
                format!("Out-of-range AT+EPBSE field #{idx}: '{t}'."),
            )
        })
    };
    let gsm = parse_u32(parts[0], 0)?;
    let umts = parse_u32(parts[1], 1)?;
    let mut lte_words = Vec::with_capacity(parts.len() - 2);
    for (idx, part) in parts[2..].iter().enumerate() {
        lte_words.push(parse_u32(part, idx + 2)?);
    }
    Ok(EpbseMasks {
        gsm,
        umts,
        lte_words,
    })
}

pub fn decode_epbseh_selection(masks: &EpbsehMasks) -> Result<BandSelection, BackendError> {
    let mut sel = BandSelection::new();

    let gsm_words = parse_hex_chunks(&masks.gsm)?;
    let gsm_keys = decode_gsm_words(&gsm_words);
    if !gsm_keys.is_empty() {
        sel.insert("gsm".to_string(), gsm_keys);
    }

    let umts_words = parse_hex_chunks(&masks.umts)?;
    let umts_keys = decode_sequential_chunks(&umts_words, "b");
    if !umts_keys.is_empty() {
        sel.insert("umts".to_string(), umts_keys);
    }

    let lte_words = parse_hex_chunks(&masks.lte)?;
    let lte_keys = decode_sequential_chunks(&lte_words, "b");
    if !lte_keys.is_empty() {
        sel.insert("lte".to_string(), lte_keys);
    }

    let nr_words = parse_hex_chunks(&masks.nr)?;
    let nr_keys = decode_sequential_chunks(&nr_words, "n");
    if !nr_keys.is_empty() {
        sel.insert("nr".to_string(), nr_keys);
    }

    Ok(sel)
}

pub fn encode_epbseh_selection(
    selection: &BandSelection,
    chunk_counts: [usize; 4],
) -> Result<EpbsehMasks, BackendError> {
    let gsm_words = encode_gsm_words(
        selection.get("gsm").map(Vec::as_slice).unwrap_or(&[]),
        chunk_counts[0].max(1),
    )?;

    let umts_words = encode_sequential_chunks(
        selection.get("umts").map(Vec::as_slice).unwrap_or(&[]),
        "b",
        chunk_counts[1].max(1),
    )?;
    let lte_words = encode_sequential_chunks(
        selection.get("lte").map(Vec::as_slice).unwrap_or(&[]),
        "b",
        chunk_counts[2].max(1),
    )?;
    let nr_words = encode_sequential_chunks(
        selection.get("nr").map(Vec::as_slice).unwrap_or(&[]),
        "n",
        chunk_counts[3].max(1),
    )?;

    let masks = EpbsehMasks {
        gsm: format_hex_chunks(&gsm_words),
        umts: format_hex_chunks(&umts_words),
        lte: format_hex_chunks(&lte_words),
        nr: format_hex_chunks(&nr_words),
    };
    let decoded = decode_epbseh_selection(&masks)?;
    verify_roundtrip(selection, &decoded)?;
    Ok(masks)
}

pub fn decode_epbse_selection(masks: &EpbseMasks) -> BandSelection {
    let mut sel = BandSelection::new();
    let gsm_keys = decode_gsm_words(&[masks.gsm]);
    if !gsm_keys.is_empty() {
        sel.insert("gsm".to_string(), gsm_keys);
    }

    let umts = decode_sequential_chunks(&[masks.umts], "b");
    if !umts.is_empty() {
        sel.insert("umts".to_string(), umts);
    }

    let lte = decode_sequential_chunks(&masks.lte_words, "b");
    if !lte.is_empty() {
        sel.insert("lte".to_string(), lte);
    }
    sel
}

pub fn encode_epbse_selection(
    selection: &BandSelection,
    lte_word_count: usize,
) -> Result<EpbseMasks, BackendError> {
    if !(2..=8).contains(&lte_word_count) {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            format!("Unsupported AT+EPBSE LTE word count: {lte_word_count} (expected 2..=8)."),
        ));
    }
    let gsm_words = encode_gsm_words(selection.get("gsm").map(Vec::as_slice).unwrap_or(&[]), 1)?;
    let umts_words = encode_sequential_chunks(
        selection.get("umts").map(Vec::as_slice).unwrap_or(&[]),
        "b",
        1,
    )?;
    let lte_words = encode_sequential_chunks(
        selection.get("lte").map(Vec::as_slice).unwrap_or(&[]),
        "b",
        lte_word_count,
    )?;
    let masks = EpbseMasks {
        gsm: gsm_words[0],
        umts: umts_words[0],
        lte_words,
    };
    let decoded = decode_epbse_selection(&masks);
    verify_roundtrip(selection, &decoded)?;
    Ok(masks)
}

pub fn build_families_from_selections(
    supported: &BandSelection,
    enabled: &BandSelection,
) -> Vec<RatFamilyState> {
    let order = ["nr", "lte", "umts", "gsm"];
    let mut families = Vec::new();
    for rat in order {
        let Some(sup_keys) = supported.get(rat) else {
            continue;
        };
        if sup_keys.is_empty() {
            continue;
        }
        let enabled_set: BTreeSet<&str> = enabled
            .get(rat)
            .map(|v| v.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let bands: Vec<BandEntry> = sup_keys
            .iter()
            .map(|k| make_band_entry(rat, k, true, enabled_set.contains(k.as_str())))
            .collect();
        families.push(RatFamilyState {
            rat: rat.to_string(),
            label: rat_label(rat).to_string(),
            bands,
        });
    }
    families
}

fn parse_hex_chunks(hex: &str) -> Result<Vec<u32>, BackendError> {
    let (chunks, rem) = hex.as_bytes().as_chunks::<8>();
    if !rem.is_empty() {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            format!("Hex mask '{hex}' length is not a multiple of 8."),
        ));
    }
    let mut words = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let s = std::str::from_utf8(chunk)
            .map_err(|_| BackendError::new(ErrorCode::ProtocolError, "Non-UTF8 hex chunk."))?;
        let val = u32::from_str_radix(s, 16).map_err(|e| {
            BackendError::new(
                ErrorCode::ProtocolError,
                format!("Invalid hex word '{s}': {e}"),
            )
        })?;
        words.push(val);
    }
    Ok(words)
}

fn format_hex_chunks(words: &[u32]) -> String {
    let mut out = String::with_capacity(words.len() * 8);
    for w in words {
        out.push_str(&format!("{w:08X}"));
    }
    out
}

fn decode_sequential_chunks(words: &[u32], prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (chunk_idx, &word) in words.iter().enumerate() {
        for bit in 0..32u32 {
            if (word & (1u32 << bit)) != 0 {
                let band_num = (chunk_idx as u32) * 32 + bit + 1;
                out.push(format!("{prefix}{band_num}"));
            }
        }
    }
    out
}

fn encode_sequential_chunks(
    keys: &[String],
    prefix: &str,
    chunk_count: usize,
) -> Result<Vec<u32>, BackendError> {
    let mut words = vec![0u32; chunk_count];
    for key in keys {
        let num_str = key.strip_prefix(prefix).ok_or_else(|| {
            BackendError::new(
                ErrorCode::UnsupportedBandRequested,
                format!("Invalid band key '{key}' (expected prefix '{prefix}')."),
            )
        })?;
        let band_num = num_str.parse::<usize>().map_err(|_| {
            BackendError::new(
                ErrorCode::UnsupportedBandRequested,
                format!("Invalid band number in '{key}'."),
            )
        })?;
        if band_num == 0 {
            return Err(BackendError::new(
                ErrorCode::UnsupportedBandRequested,
                "Band number 0 is invalid.",
            ));
        }
        let bit_index = band_num - 1;
        let chunk_idx = bit_index / 32;
        let bit = (bit_index % 32) as u32;
        if chunk_idx >= words.len() {
            return Err(BackendError::new(
                ErrorCode::UnsupportedBandRequested,
                format!(
                    "Band '{key}' exceeds modem's AT+EPBSEH mask width ({} chunks).",
                    words.len()
                ),
            ));
        }
        words[chunk_idx] |= 1u32 << bit;
    }
    Ok(words)
}

pub fn parse_oem_epbseh_pair(
    slot: u8,
    capabilities_raw: &str,
    current_raw: &str,
) -> Result<BandsSnapshot, BackendError> {
    let cap_lines: Vec<String> = capabilities_raw.lines().map(ToString::to_string).collect();
    let cur_lines: Vec<String> = current_raw.lines().map(ToString::to_string).collect();
    let cap = parse_epbseh_response(&cap_lines)?;
    let cur = parse_epbseh_response(&cur_lines)?;
    let cap_sel = decode_epbseh_selection(&cap)?;
    let enabled_sel = decode_epbseh_selection(&cur)?;
    let supported_sel = merge_band_selections(&cap_sel, &enabled_sel);
    Ok(BandsSnapshot {
        backend: "mediatek_at_oem_bridge".to_string(),
        transport: "IMtkRadioExModem::sendAtciRequest".to_string(),
        persistence: PersistenceKind::NvramPersistent,
        slot,
        nr_split_supported: false,
        raw_restore_cmd: Some(cur.format_set_command()),
        allowed_network_types: None,
        dry_run_preview_cmd: None,
        families: build_families_from_selections(&supported_sel, &enabled_sel),
    })
}

pub fn build_oem_epbseh_set_command(
    capabilities_raw: &str,
    selection: &BandSelection,
    dry_run: bool,
    stock_snapshot_verified: bool,
    is_reset: bool,
) -> Result<String, BackendError> {
    let cap_lines: Vec<String> = capabilities_raw.lines().map(ToString::to_string).collect();
    let cap = parse_epbseh_response(&cap_lines)?;
    let supported_sel = decode_epbseh_selection(&cap)?;
    let supported_families = build_families_from_selections(&supported_sel, &supported_sel);
    let encoded = encode_epbseh_selection(selection, cap.chunk_counts())?;
    let cmd = encoded.format_set_command();
    if dry_run {
        return Err(BackendError::new(
            ErrorCode::ReadOnlyModeBlocked,
            "Read-Only / Dry-Run mode is enabled; modem writes are blocked.",
        )
        .with_details(serde_json::json!({ "dry_run_preview_cmd": cmd })));
    }
    validate_write(
        selection,
        &supported_families,
        false,
        stock_snapshot_verified,
        is_reset,
    )?;
    Ok(cmd)
}

struct RadioRestoreGuard<'a, T: AtTransport + ?Sized> {
    transport: &'a mut T,
    armed: bool,
}

impl<'a, T: AtTransport + ?Sized> Drop for RadioRestoreGuard<'a, T> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.transport.send_at("AT+CFUN=1");
        }
    }
}

#[cfg(test)]
type TransportOpener = Box<dyn FnMut(u8) -> Result<Box<dyn AtTransport>, BackendError> + Send>;

struct QueriedMtkState {
    snapshot: BandsSnapshot,
    raw_cur_sel: BandSelection,
    raw_cur_cmd: String,
    sup_sel: BandSelection,
    chunk_counts: [usize; 4],
    is_legacy: bool,
    current_rat_mask: Option<u64>,
    rat_query_err: Option<String>,
}

fn filter_selection_by_rat_mask(sel: &BandSelection, mask: u64) -> BandSelection {
    sel.iter()
        .filter(|(rat, keys)| !keys.is_empty() && family_enabled_in_mask(mask, rat))
        .map(|(rat, keys)| (rat.clone(), keys.clone()))
        .collect()
}

fn rat_unavailable_error(rat_query_err: Option<&str>) -> BackendError {
    let cause = rat_query_err.unwrap_or("cmd phone returned no allowed network types bitmask");
    BackendError::new(
        ErrorCode::TransportError,
        format!(
            "Cannot change enabled network family (RAT) without Android 12+ Telephony RAT control (active SIM required): {cause}"
        ),
    )
    .with_hint(
        "Disabling or re-enabling a RAT on MediaTek requires Android 12+ and an active SIM so 'cmd phone set-allowed-network-types-for-users' can run.",
    )
}

fn join_preview_commands(parts: &[String]) -> String {
    parts.join(" ; ")
}

#[cfg(test)]
struct UnavailableRatController;

#[cfg(test)]
impl RatController for UnavailableRatController {
    fn get_allowed_network_types(&mut self, _slot: u8) -> Result<u64, BackendError> {
        Err(BackendError::new(
            ErrorCode::TransportError,
            "cmd phone unavailable in test",
        ))
    }

    fn set_allowed_network_types(&mut self, _slot: u8, _bitmask: u64) -> Result<(), BackendError> {
        Err(BackendError::new(
            ErrorCode::TransportError,
            "cmd phone unavailable in test",
        ))
    }
}

pub struct MediaTekBackend {
    props: BTreeMap<String, String>,
    transport: Option<Box<dyn AtTransport>>,
    transport_slot: Option<u8>,
    rat_controller: Box<dyn RatController>,
    #[cfg(test)]
    transport_opener: Option<TransportOpener>,
    use_legacy_epbse: bool,
}

impl MediaTekBackend {
    pub fn new(props: BTreeMap<String, String>) -> Self {
        Self {
            props,
            transport: None,
            transport_slot: None,
            rat_controller: Box::new(CmdPhoneRatController::new()),
            #[cfg(test)]
            transport_opener: None,
            use_legacy_epbse: false,
        }
    }

    #[cfg(test)]
    pub fn with_transport(
        props: BTreeMap<String, String>,
        transport: Box<dyn AtTransport>,
    ) -> Self {
        Self::with_transport_and_rat(props, transport, Box::new(UnavailableRatController))
    }

    #[cfg(test)]
    pub fn with_transport_and_rat(
        props: BTreeMap<String, String>,
        transport: Box<dyn AtTransport>,
        rat_controller: Box<dyn RatController>,
    ) -> Self {
        Self {
            props,
            transport: Some(transport),
            transport_slot: Some(0),
            rat_controller,
            transport_opener: None,
            use_legacy_epbse: false,
        }
    }

    #[cfg(test)]
    pub fn with_transport_opener(props: BTreeMap<String, String>, opener: TransportOpener) -> Self {
        Self {
            props,
            transport: None,
            transport_slot: None,
            rat_controller: Box::new(UnavailableRatController),
            transport_opener: Some(opener),
            use_legacy_epbse: false,
        }
    }

    fn open_transport_for_slot(&mut self, slot: u8) -> Result<Box<dyn AtTransport>, BackendError> {
        #[cfg(test)]
        if let Some(opener) = self.transport_opener.as_mut() {
            return opener(slot);
        }
        open_mediatek_transport(slot, &self.props)
    }

    fn ensure_transport(&mut self, slot: u8) -> Result<&mut dyn AtTransport, BackendError> {
        if self.transport_slot != Some(slot) || self.transport.is_none() {
            self.transport = None;
            self.transport_slot = None;
            let opened = self.open_transport_for_slot(slot)?;
            self.transport = Some(opened);
            self.transport_slot = Some(slot);
        }
        Ok(self.transport.as_deref_mut().expect("transport just set"))
    }

    fn query_raw_state(&mut self, slot: u8) -> Result<QueriedMtkState, BackendError> {
        let (backend_name, tname, sup_sel, raw_cur_sel, raw_cur_cmd, chunk_counts, is_legacy) = {
            let transport = self.ensure_transport(slot)?;
            let tname = transport.transport_name().to_string();

            if let Ok(cap_lines) = transport.send_at("AT+EPBSEH=?") {
                if let Ok(cap_masks) = parse_epbseh_response(&cap_lines) {
                    let cur_lines = transport.send_at("AT+EPBSEH?")?;
                    let cur_masks = parse_epbseh_response(&cur_lines)?;
                    let cap_sel = decode_epbseh_selection(&cap_masks)?;
                    let cur_sel = decode_epbseh_selection(&cur_masks)?;
                    let sup_sel = merge_band_selections(&cap_sel, &cur_sel);
                    let cap_chunks = cap_masks.chunk_counts();
                    let cur_chunks = cur_masks.chunk_counts();
                    let chunk_counts = [
                        cap_chunks[0].max(cur_chunks[0]),
                        cap_chunks[1].max(cur_chunks[1]),
                        cap_chunks[2].max(cur_chunks[2]),
                        cap_chunks[3].max(cur_chunks[3]),
                    ];
                    let raw_cur_cmd = cur_masks.format_set_command();
                    let mut f = BTreeMap::new();
                    f.insert("slot".into(), slot.to_string());
                    f.insert("mode".into(), "AT+EPBSEH".into());
                    f.insert("transport".into(), tname.clone());
                    f.insert("chunks".into(), format!("{chunk_counts:?}"));
                    emit_log(
                        LogLevel::Debug,
                        "bandd.mtk",
                        "Queried MTK band state via hex AT+EPBSEH",
                        Some(f),
                    );
                    (
                        "mediatek_at",
                        tname,
                        sup_sel,
                        cur_sel,
                        raw_cur_cmd,
                        chunk_counts,
                        false,
                    )
                } else {
                    self.query_legacy_epbse(slot, tname)?
                }
            } else {
                self.query_legacy_epbse(slot, tname)?
            }
        };

        self.use_legacy_epbse = is_legacy;

        let (current_rat_mask, rat_query_err, effective_cur_sel) =
            match self.rat_controller.get_allowed_network_types(slot) {
                Ok(mask) => {
                    let filtered = filter_selection_by_rat_mask(&raw_cur_sel, mask);
                    (Some(mask), None, filtered)
                }
                Err(err) => {
                    let mut f = BTreeMap::new();
                    f.insert("slot".into(), slot.to_string());
                    f.insert("err".into(), err.message.clone());
                    emit_log(
                        LogLevel::Debug,
                        "bandd.rat",
                        "Allowed network types unavailable; exposing raw AT band state",
                        Some(f),
                    );
                    (None, Some(err.message), raw_cur_sel.clone())
                }
            };

        let snapshot = BandsSnapshot {
            backend: backend_name.to_string(),
            transport: tname,
            persistence: PersistenceKind::NvramPersistent,
            slot,
            nr_split_supported: false,
            raw_restore_cmd: Some(raw_cur_cmd.clone()),
            allowed_network_types: current_rat_mask,
            dry_run_preview_cmd: None,
            families: build_families_from_selections(&sup_sel, &effective_cur_sel),
        };

        Ok(QueriedMtkState {
            snapshot,
            raw_cur_sel,
            raw_cur_cmd,
            sup_sel,
            chunk_counts,
            is_legacy,
            current_rat_mask,
            rat_query_err,
        })
    }

    #[allow(clippy::type_complexity)]
    fn query_legacy_epbse(
        &mut self,
        slot: u8,
        tname: String,
    ) -> Result<
        (
            &'static str,
            String,
            BandSelection,
            BandSelection,
            String,
            [usize; 4],
            bool,
        ),
        BackendError,
    > {
        let transport = self.ensure_transport(slot)?;
        let cap_lines = transport.send_at("AT+EPBSE=?")?;
        let cap_masks = parse_epbse_response(&cap_lines)?;
        let cur_lines = transport.send_at("AT+EPBSE?")?;
        let cur_masks = parse_epbse_response(&cur_lines)?;
        let cap_sel = decode_epbse_selection(&cap_masks);
        let cur_sel = decode_epbse_selection(&cur_masks);
        let sup_sel = merge_band_selections(&cap_sel, &cur_sel);
        let lte_word_count = cap_masks.lte_word_count().max(cur_masks.lte_word_count());
        let raw_cur_cmd = cur_masks.format_set_command();
        let mut f = BTreeMap::new();
        f.insert("slot".into(), slot.to_string());
        f.insert("mode".into(), "AT+EPBSE".into());
        f.insert("transport".into(), tname.clone());
        f.insert("lte_words".into(), lte_word_count.to_string());
        emit_log(
            LogLevel::Debug,
            "bandd.mtk",
            "Queried MTK band state via legacy AT+EPBSE",
            Some(f),
        );
        Ok((
            "mediatek_at_legacy",
            tname,
            sup_sel,
            cur_sel,
            raw_cur_cmd,
            [1, 1, lte_word_count, 0],
            true,
        ))
    }

    fn apply_rat_mask_verified(
        &mut self,
        slot: u8,
        cur_mask: u64,
        target_mask: u64,
        supported_rats: &[&str],
        expected_enabled: &BTreeSet<&str>,
    ) -> Result<(), BackendError> {
        self.rat_controller
            .set_allowed_network_types(slot, target_mask)?;
        match self.rat_controller.get_allowed_network_types(slot) {
            Ok(readback) if rat_families_match(readback, supported_rats, expected_enabled) => {
                Ok(())
            }
            Ok(readback) => {
                let _ = self
                    .rat_controller
                    .set_allowed_network_types(slot, cur_mask);
                let mismatched: Vec<&str> = supported_rats
                    .iter()
                    .copied()
                    .filter(|r| family_enabled_in_mask(readback, r) != expected_enabled.contains(r))
                    .collect();
                Err(BackendError::new(
                    ErrorCode::ModemRejected,
                    format!(
                        "OS/carrier rejected or clamped requested RAT state for: {}. Rolled back allowed network types.",
                        mismatched.join(", ")
                    ),
                ))
            }
            Err(err) => {
                let _ = self
                    .rat_controller
                    .set_allowed_network_types(slot, cur_mask);
                Err(BackendError::new(
                    ErrorCode::ModemRejected,
                    format!(
                        "Failed verifying allowed network types after update ({}). Rolled back.",
                        err.message
                    ),
                ))
            }
        }
    }

    fn apply_at_command(
        &mut self,
        slot: u8,
        cmd: &str,
        verify_after: impl Fn(&BandsSnapshot) -> bool,
    ) -> Result<BandsSnapshot, BackendError> {
        let mut f = BTreeMap::new();
        f.insert("cmd".to_string(), cmd.to_string());
        emit_log(
            LogLevel::Debug,
            "bandd.mtk",
            "Applying MediaTek band mask (live first)",
            Some(f),
        );

        let transport = self.ensure_transport(slot)?;
        let live_ok = transport.send_at(cmd).is_ok();
        if live_ok {
            if let Ok(after_state) = self.query_raw_state(slot) {
                if verify_after(&after_state.snapshot) {
                    return Ok(after_state.snapshot);
                }
            }
        }

        // Live write was rejected or ignored: fallback to RF cycle with RAII CFUN=1 guard.
        emit_log(
            LogLevel::Warn,
            "bandd.mtk",
            "Live AT+EPBSEH write did not apply; falling back to AT+CFUN=4/1 cycle",
            None,
        );
        {
            let transport = self.ensure_transport(slot)?;
            let mut guard = RadioRestoreGuard {
                transport,
                armed: true,
            };
            guard.transport.send_at("AT+CFUN=4")?;
            guard.transport.send_at(cmd)?;
            guard.transport.send_at("AT+CFUN=1")?;
            guard.armed = false;
        }

        let after_state = self.query_raw_state(slot)?;
        if !verify_after(&after_state.snapshot) {
            return Err(BackendError::new(
                ErrorCode::ModemRejected,
                "Modem accepted AT write, but readback mask did not match requested bands.",
            ));
        }
        Ok(after_state.snapshot)
    }
}

impl ModemBackend for MediaTekBackend {
    fn probe(&self) -> ProbeInfo {
        ProbeInfo {
            backend: "mediatek_at".to_string(),
            soc_family: "MediaTek Dimensity / Helio".to_string(),
            tier: 1,
            transport: self
                .transport
                .as_ref()
                .map(|t| t.transport_name().to_string())
                .unwrap_or_else(|| "/dev/socket/rild-atci".to_string()),
            persistence: PersistenceKind::NvramPersistent,
            nr_split_supported: false,
            read_only_backend: false,
            selinux_context: read_selinux_context(),
            device_model: self.props.get("ro.product.model").cloned(),
            baseband_version: self.props.get("gsm.version.baseband").cloned(),
            fallback_target: Some("IMtkRadioExModem::sendAtciRequest".to_string()),
            sepolicy_hint: Some(
                "allow su rild_atci_socket sock_file write; allow su rild unix_stream_socket connectto"
                    .to_string(),
            ),
        }
    }

    fn get_bands(&mut self, slot: u8) -> Result<BandsSnapshot, BackendError> {
        Ok(self.query_raw_state(slot)?.snapshot)
    }

    fn set_bands(
        &mut self,
        slot: u8,
        selection: &BandSelection,
        _persistent: bool,
        dry_run: bool,
        stock_snapshot_verified: bool,
        is_reset: bool,
    ) -> Result<BandsSnapshot, BackendError> {
        let state = self.query_raw_state(slot)?;
        let supported_rats: Vec<&str> = state
            .snapshot
            .families
            .iter()
            .map(|f| f.rat.as_str())
            .collect();
        let wanted_rats: BTreeSet<&str> = supported_rats
            .iter()
            .copied()
            .filter(|rat| selection.get(*rat).is_some_and(|v| !v.is_empty()))
            .collect();
        let has_disabled_rat = wanted_rats.len() < supported_rats.len();
        let reenabling_disabled_rat = state.current_rat_mask.is_some_and(|mask| {
            supported_rats
                .iter()
                .any(|rat| !family_enabled_in_mask(mask, rat) && wanted_rats.contains(rat))
        });
        let needs_rat_control = has_disabled_rat || reenabling_disabled_rat;

        // Keep non-zero band masks for disabled RATs so baseband AT+EPBSE/EPBSEH never receives 0.
        let mut effective_at_selection = selection.clone();
        for &rat in &supported_rats {
            if !wanted_rats.contains(rat) {
                if let Some(keep) = state
                    .raw_cur_sel
                    .get(rat)
                    .filter(|v| !v.is_empty())
                    .or_else(|| state.sup_sel.get(rat).filter(|v| !v.is_empty()))
                {
                    effective_at_selection.insert(rat.to_string(), keep.clone());
                }
            }
        }

        let effective_at_cmd = if state.is_legacy {
            encode_epbse_selection(&effective_at_selection, state.chunk_counts[2])?
                .format_set_command()
        } else {
            encode_epbseh_selection(&effective_at_selection, state.chunk_counts)?
                .format_set_command()
        };
        let at_write_needed = effective_at_cmd != state.raw_cur_cmd;

        let rat_plan = if needs_rat_control {
            if let Some(cur_mask) = state.current_rat_mask {
                let next_mask = compute_next_allowed_mask(cur_mask, &supported_rats, &wanted_rats);
                Ok(Some((cur_mask, next_mask, next_mask != cur_mask)))
            } else {
                Err(rat_unavailable_error(state.rat_query_err.as_deref()))
            }
        } else {
            Ok(None)
        };

        if dry_run {
            let mut preview_parts = Vec::new();
            match &rat_plan {
                Ok(Some((_, next_mask, true))) => {
                    preview_parts.push(format!(
                        "cmd phone set-allowed-network-types-for-users -s {slot} {}",
                        format_binary_bitmask(*next_mask)
                    ));
                }
                Err(err) => {
                    preview_parts.push(format!("[RAT control unavailable: {}]", err.message));
                }
                _ => {}
            }
            if at_write_needed || preview_parts.is_empty() {
                preview_parts.push(effective_at_cmd);
            }
            let preview_cmd = join_preview_commands(&preview_parts);
            return Err(BackendError::new(
                ErrorCode::ReadOnlyModeBlocked,
                "Read-Only / Dry-Run mode is enabled; modem writes are blocked.",
            )
            .with_hint("Unlock write access in the UI to apply this change.")
            .with_details(serde_json::json!({ "dry_run_preview_cmd": preview_cmd })));
        }

        validate_write(
            selection,
            &state.snapshot.families,
            false,
            stock_snapshot_verified,
            is_reset,
        )?;

        let rat_change = rat_plan?;
        let mut rat_rollback: Option<u64> = None;
        if let Some((cur_mask, next_mask, true)) = rat_change {
            self.apply_rat_mask_verified(slot, cur_mask, next_mask, &supported_rats, &wanted_rats)?;
            rat_rollback = Some(cur_mask);
        }

        if at_write_needed {
            match self.apply_at_command(slot, &effective_at_cmd, |after| {
                selections_match(selection, after)
            }) {
                Ok(after) => return Ok(after),
                Err(err) => {
                    if let Some(prev_mask) = rat_rollback {
                        let _ = self
                            .rat_controller
                            .set_allowed_network_types(slot, prev_mask);
                    }
                    return Err(err);
                }
            }
        }

        let after_state = self.query_raw_state(slot)?;
        if !selections_match(selection, &after_state.snapshot) {
            if let Some(prev_mask) = rat_rollback {
                let _ = self
                    .rat_controller
                    .set_allowed_network_types(slot, prev_mask);
            }
            return Err(BackendError::new(
                ErrorCode::ModemRejected,
                "Modem readback did not match requested band and RAT selection.",
            ));
        }
        Ok(after_state.snapshot)
    }

    fn reset_stock(
        &mut self,
        slot: u8,
        snapshot: &BandSelection,
        raw_restore_cmd: Option<&str>,
        allowed_network_types: Option<u64>,
        persistent: bool,
        dry_run: bool,
    ) -> Result<BandsSnapshot, BackendError> {
        let Some(raw) = raw_restore_cmd else {
            return self.set_bands(slot, snapshot, persistent, dry_run, true, true);
        };

        let state = self.query_raw_state(slot)?;
        let (canonical_cmd, decoded) = if state.is_legacy {
            let parsed = parse_epbse_set_command(raw)?;
            if parsed.lte_word_count() != state.chunk_counts[2] {
                return Err(BackendError::new(
                    ErrorCode::ProtocolError,
                    format!(
                        "Stock restore command LTE word count {} does not match modem width {}.",
                        parsed.lte_word_count(),
                        state.chunk_counts[2]
                    ),
                ));
            }
            let decoded = decode_epbse_selection(&parsed);
            (parsed.format_set_command(), decoded)
        } else {
            let parsed = parse_epbseh_set_command(raw)?;
            if parsed.chunk_counts() != state.chunk_counts {
                return Err(BackendError::new(
                    ErrorCode::ProtocolError,
                    format!(
                        "Stock restore command mask width {:?} does not match modem width {:?}.",
                        parsed.chunk_counts(),
                        state.chunk_counts
                    ),
                ));
            }
            let decoded = decode_epbseh_selection(&parsed)?;
            (parsed.format_set_command(), decoded)
        };

        let verify_decoded = match allowed_network_types {
            Some(0) => {
                return Err(BackendError::new(
                    ErrorCode::ProtocolError,
                    "Stock allowed_network_types bitmask must not be 0.",
                ));
            }
            Some(stock_mask) => filter_selection_by_rat_mask(&decoded, stock_mask),
            None => decoded.clone(),
        };
        verify_roundtrip(snapshot, &verify_decoded)?;

        let supported_rats: Vec<&str> = state
            .snapshot
            .families
            .iter()
            .map(|f| f.rat.as_str())
            .collect();
        let rat_plan = match (allowed_network_types, state.current_rat_mask) {
            (Some(stock_mask), Some(cur_mask)) => {
                let expected: BTreeSet<&str> = supported_rats
                    .iter()
                    .copied()
                    .filter(|r| family_enabled_in_mask(stock_mask, r))
                    .collect();
                Ok(Some((
                    cur_mask,
                    stock_mask,
                    cur_mask != stock_mask,
                    expected,
                )))
            }
            (Some(_), None) => Err(rat_unavailable_error(state.rat_query_err.as_deref())),
            (None, Some(cur_mask)) => {
                let stock_rats: BTreeSet<&str> = supported_rats
                    .iter()
                    .copied()
                    .filter(|r| snapshot.get(*r).is_some_and(|v| !v.is_empty()))
                    .collect();
                let next_mask = compute_next_allowed_mask(cur_mask, &supported_rats, &stock_rats);
                Ok(Some((
                    cur_mask,
                    next_mask,
                    next_mask != cur_mask,
                    stock_rats,
                )))
            }
            (None, None) => Ok(None),
        };
        let at_write_needed = canonical_cmd != state.raw_cur_cmd;

        if dry_run {
            let mut preview_parts = Vec::new();
            match &rat_plan {
                Ok(Some((_, next_mask, true, _))) => {
                    preview_parts.push(format!(
                        "cmd phone set-allowed-network-types-for-users -s {slot} {}",
                        format_binary_bitmask(*next_mask)
                    ));
                }
                Err(err) => {
                    preview_parts.push(format!("[RAT control unavailable: {}]", err.message));
                }
                _ => {}
            }
            if at_write_needed || preview_parts.is_empty() {
                preview_parts.push(canonical_cmd);
            }
            let preview_cmd = join_preview_commands(&preview_parts);
            return Err(BackendError::new(
                ErrorCode::ReadOnlyModeBlocked,
                "Read-Only / Dry-Run mode is enabled; modem writes are blocked.",
            )
            .with_hint("Unlock write access in the UI to apply this AT command.")
            .with_details(serde_json::json!({ "dry_run_preview_cmd": preview_cmd })));
        }

        // Preserve firmware-omitted extended GSM bits from the verified restore command when resetting.
        let mut reset_families = state.snapshot.families.clone();
        if let Some(ext_gsm) = decoded.get("gsm") {
            let gsm_ext_keys: Vec<String> = ext_gsm
                .iter()
                .filter(|k| k.starts_with("gsm_bit_"))
                .cloned()
                .collect();
            if !gsm_ext_keys.is_empty() {
                if let Some(gsm_fam) = reset_families.iter_mut().find(|f| f.rat == "gsm") {
                    for key in gsm_ext_keys {
                        if !gsm_fam.bands.iter().any(|b| b.key == key) {
                            gsm_fam
                                .bands
                                .push(make_band_entry("gsm", &key, true, false));
                        }
                    }
                } else {
                    let bands = gsm_ext_keys
                        .iter()
                        .map(|k| make_band_entry("gsm", k, true, false))
                        .collect();
                    reset_families.push(RatFamilyState {
                        rat: "gsm".to_string(),
                        label: rat_label("gsm").to_string(),
                        bands,
                    });
                }
            }
        }

        validate_write(snapshot, &reset_families, false, true, true)?;

        let rat_change = rat_plan?;
        let mut rat_rollback: Option<u64> = None;
        if let Some((cur_mask, target_mask, true, expected_rats)) = rat_change {
            self.apply_rat_mask_verified(
                slot,
                cur_mask,
                target_mask,
                &supported_rats,
                &expected_rats,
            )?;
            rat_rollback = Some(cur_mask);
        }

        if at_write_needed {
            match self.apply_at_command(slot, &canonical_cmd, |after| {
                selections_match(snapshot, after)
                    && after.raw_restore_cmd.as_deref() == Some(canonical_cmd.as_str())
            }) {
                Ok(after) => return Ok(after),
                Err(err) => {
                    if let Some(prev_mask) = rat_rollback {
                        let _ = self
                            .rat_controller
                            .set_allowed_network_types(slot, prev_mask);
                    }
                    return Err(err);
                }
            }
        }

        let after_state = self.query_raw_state(slot)?;
        if !selections_match(snapshot, &after_state.snapshot)
            || after_state.snapshot.raw_restore_cmd.as_deref() != Some(canonical_cmd.as_str())
        {
            if let Some(prev_mask) = rat_rollback {
                let _ = self
                    .rat_controller
                    .set_allowed_network_types(slot, prev_mask);
            }
            return Err(BackendError::new(
                ErrorCode::ModemRejected,
                "Modem readback did not match stock band and RAT state.",
            ));
        }
        Ok(after_state.snapshot)
    }

    fn live_rf(&mut self, slot: u8) -> Result<LiveRfResult, BackendError> {
        collect_live_rf_from_dumpsys(slot)
    }

    fn diagnostics(&mut self) -> Result<DiagnosticsReport, BackendError> {
        Ok(build_diagnostics_report(self.probe(), &self.props))
    }
}

fn selections_match(expected: &BandSelection, snapshot: &BandsSnapshot) -> bool {
    let mut actual = BandSelection::new();
    for fam in &snapshot.families {
        let enabled: Vec<String> = fam
            .bands
            .iter()
            .filter(|b| b.enabled)
            .map(|b| b.key.clone())
            .collect();
        if !enabled.is_empty() {
            actual.insert(fam.rat.clone(), enabled);
        }
    }
    verify_roundtrip(expected, &actual).is_ok()
}

#[cfg_attr(not(unix), allow(dead_code))]
fn encode_rild_atci_frame(cmd: &str) -> Result<Vec<u8>, BackendError> {
    if cmd.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            "AT command contains forbidden CR, LF, or NUL byte.",
        ));
    }
    let payload_len = cmd.len() + 1;
    if payload_len > RILD_ATCI_MAX_CMD_BYTES {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            format!("AT command exceeds {RILD_ATCI_MAX_CMD_BYTES}-byte ATCI limit."),
        ));
    }
    let mut frame = Vec::with_capacity(4 + payload_len);
    frame.extend_from_slice(&(payload_len as u32).to_be_bytes());
    frame.extend_from_slice(cmd.as_bytes());
    frame.push(b'\r');
    Ok(frame)
}

#[cfg_attr(not(unix), allow(dead_code))]
const ATCI_SIM_PROP: &str = "persist.vendor.service.atci.sim";

#[cfg_attr(not(unix), allow(dead_code))]
trait AtciSimPropStore {
    fn get_atci_sim(&self) -> Result<Option<String>, BackendError>;
    fn set_atci_sim(&self, value: &str) -> Result<(), BackendError>;
}

#[cfg(unix)]
struct AndroidPropStore;

#[cfg(unix)]
impl AtciSimPropStore for AndroidPropStore {
    fn get_atci_sim(&self) -> Result<Option<String>, BackendError> {
        let output = std::process::Command::new("getprop")
            .arg(ATCI_SIM_PROP)
            .output()
            .map_err(|e| {
                BackendError::new(
                    ErrorCode::TransportError,
                    format!("Failed running getprop {ATCI_SIM_PROP}: {e}"),
                )
            })?;
        if !output.status.success() {
            return Err(BackendError::new(
                ErrorCode::TransportError,
                format!("getprop {ATCI_SIM_PROP} exited with {}", output.status),
            ));
        }
        let val = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if val.is_empty() {
            Ok(None)
        } else {
            Ok(Some(val))
        }
    }

    fn set_atci_sim(&self, value: &str) -> Result<(), BackendError> {
        let output = std::process::Command::new("setprop")
            .arg(ATCI_SIM_PROP)
            .arg(value)
            .output()
            .map_err(|e| {
                BackendError::new(
                    ErrorCode::TransportError,
                    format!("Failed running setprop {ATCI_SIM_PROP}: {e}"),
                )
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(BackendError::new(
                ErrorCode::TransportError,
                format!(
                    "setprop {ATCI_SIM_PROP} '{value}' failed ({}){}",
                    output.status,
                    if stderr.is_empty() {
                        String::new()
                    } else {
                        format!(": {stderr}")
                    }
                ),
            ));
        }
        Ok(())
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
struct AtciSimPropGuard<'a, S: AtciSimPropStore> {
    store: &'a S,
    restore_to: Option<Option<String>>,
}

#[cfg_attr(not(unix), allow(dead_code))]
impl<'a, S: AtciSimPropStore> AtciSimPropGuard<'a, S> {
    fn acquire(store: &'a S, slot: u8) -> Result<Self, BackendError> {
        if slot > 1 {
            return Err(BackendError::new(
                ErrorCode::ProtocolError,
                format!("Unsupported MediaTek SIM slot {slot} (expected 0 or 1)."),
            ));
        }
        let target = slot.to_string();
        let orig = store.get_atci_sim()?;
        let effective_orig = orig.as_deref().map(str::trim).filter(|s| !s.is_empty());
        // mtkfusionrild defaults unset/empty persist.vendor.service.atci.sim to slot 0.
        if effective_orig.unwrap_or("0") == target {
            return Ok(Self {
                store,
                restore_to: None,
            });
        }
        store.set_atci_sim(&target)?;
        // Arm restore before readback so partial/clamped writes still clean up.
        let guard = Self {
            store,
            restore_to: Some(orig),
        };
        let readback = store.get_atci_sim()?;
        let effective_rb = readback.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if effective_rb != Some(target.as_str()) {
            let mut f = BTreeMap::new();
            f.insert("target".into(), target.clone());
            f.insert("readback".into(), readback.unwrap_or_default());
            emit_log(
                LogLevel::Warn,
                "bandd.mtk",
                "ATCI slot routing property readback mismatch; aborting AT send",
                Some(f),
            );
            return Err(BackendError::new(
                ErrorCode::TransportError,
                format!("Failed to switch {ATCI_SIM_PROP} to '{target}': readback did not match."),
            ));
        }
        Ok(guard)
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
impl<S: AtciSimPropStore> Drop for AtciSimPropGuard<'_, S> {
    fn drop(&mut self) {
        let Some(orig) = self.restore_to.take() else {
            return;
        };
        let restore_val = orig.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let ok = match restore_val {
            Some(v) => self.store.set_atci_sim(v).is_ok(),
            None => self.store.set_atci_sim("").is_ok() || self.store.set_atci_sim("0").is_ok(),
        };
        if !ok {
            let mut f = BTreeMap::new();
            f.insert("restore_to".into(), restore_val.unwrap_or("0").to_string());
            emit_log(
                LogLevel::Warn,
                "bandd.mtk",
                "Failed restoring ATCI slot routing property",
                Some(f),
            );
        }
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct SlotChannelPlan {
    sockets: Vec<(&'static str, Option<u8>)>,
    pttys: Vec<&'static str>,
    allow_ttyc_scan: bool,
}

#[cfg_attr(not(unix), allow(dead_code))]
fn plan_mediatek_slot_channels(slot: u8) -> SlotChannelPlan {
    match slot {
        0 => SlotChannelPlan {
            sockets: vec![("/dev/socket/rild-atci", Some(0))],
            pttys: vec!["/dev/radio/atci1", "/dev/radio/pttycmd1"],
            allow_ttyc_scan: true,
        },
        1 => SlotChannelPlan {
            // Prefer dedicated slot-2 socket before routing via shared rild-atci.
            sockets: vec![
                ("/dev/socket/rild-atci2", None),
                ("/dev/socket/rild-atci", Some(1)),
            ],
            pttys: vec!["/dev/radio/atci2", "/dev/radio/ptty2cmd1"],
            allow_ttyc_scan: false,
        },
        _ => SlotChannelPlan {
            sockets: Vec::new(),
            pttys: Vec::new(),
            allow_ttyc_scan: false,
        },
    }
}

#[cfg(unix)]
fn probe_at_transport(transport: &mut UnixAtTransport) -> Result<(), BackendError> {
    use std::time::Duration;

    transport
        .send_at_with_timeout("AT", Duration::from_millis(1500))
        .map(|_| ())
}

#[cfg(unix)]
fn is_busy_device_path(path: &str, busy_ttys: &BTreeSet<String>) -> bool {
    if busy_ttys.contains(path) {
        return true;
    }
    std::fs::canonicalize(path)
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok())
        .is_some_and(|canon| busy_ttys.contains(&canon))
}

#[cfg(unix)]
fn open_mediatek_transport(
    slot: u8,
    props: &BTreeMap<String, String>,
) -> Result<Box<dyn AtTransport>, BackendError> {
    if let Some(atci_sim) = props.get(ATCI_SIM_PROP) {
        let mut f = BTreeMap::new();
        f.insert(ATCI_SIM_PROP.into(), atci_sim.clone());
        f.insert("requested_slot".into(), slot.to_string());
        emit_log(
            LogLevel::Debug,
            "bandd.mtk",
            "Observed startup MTK ATCI slot routing property",
            Some(f),
        );
    }

    let plan = plan_mediatek_slot_channels(slot);
    let mut errors = Vec::new();
    for (sock_path, routed_slot) in plan.sockets {
        if !std::path::Path::new(sock_path).exists() {
            errors.push(format!("{sock_path}: missing"));
            continue;
        }
        let mut transport = UnixAtTransport::Socket {
            path: sock_path.to_string(),
            routed_slot,
        };
        match probe_at_transport(&mut transport) {
            Ok(()) => {
                let mut f = BTreeMap::new();
                f.insert("slot".into(), slot.to_string());
                f.insert("channel".into(), sock_path.to_string());
                if let Some(rs) = routed_slot {
                    f.insert("routed_slot".into(), rs.to_string());
                }
                emit_log(
                    LogLevel::Debug,
                    "bandd.mtk",
                    "Opened MTK AT socket transport",
                    Some(f),
                );
                return Ok(Box::new(transport));
            }
            Err(e) => {
                errors.push(format!("{sock_path}: {}", e.message));
            }
        }
    }

    let busy_ttys = find_mtkfusionrild_tty_fds();
    for ptty in plan.pttys {
        if is_busy_device_path(ptty, &busy_ttys) {
            errors.push(format!("{ptty}: busy (held by mtkfusionrild)"));
            continue;
        }
        match open_serial_at(ptty).and_then(|mut t| {
            probe_at_transport(&mut t)?;
            Ok(t)
        }) {
            Ok(t) => {
                let mut f = BTreeMap::new();
                f.insert("slot".into(), slot.to_string());
                f.insert("channel".into(), ptty.to_string());
                emit_log(
                    LogLevel::Debug,
                    "bandd.mtk",
                    "Opened MTK AT ptty transport",
                    Some(f),
                );
                return Ok(Box::new(t));
            }
            Err(e) => errors.push(format!("{ptty}: {}", e.message)),
        }
    }

    if plan.allow_ttyc_scan {
        if let Ok(entries) = std::fs::read_dir("/dev") {
            let mut candidates: Vec<String> = entries
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| n.starts_with("ttyC"))
                .map(|n| format!("/dev/{n}"))
                .collect();
            candidates.sort();
            for cand in candidates {
                if is_busy_device_path(&cand, &busy_ttys) {
                    continue;
                }
                match open_serial_at(&cand).and_then(|mut t| {
                    probe_at_transport(&mut t)?;
                    Ok(t)
                }) {
                    Ok(t) => {
                        let mut f = BTreeMap::new();
                        f.insert("slot".into(), slot.to_string());
                        f.insert("channel".into(), cand);
                        emit_log(
                            LogLevel::Debug,
                            "bandd.mtk",
                            "Opened MTK ttyC AT transport",
                            Some(f),
                        );
                        return Ok(Box::new(t));
                    }
                    Err(e) => errors.push(format!("{cand}: {}", e.message)),
                }
            }
        }
    }

    let mut f = BTreeMap::new();
    f.insert("slot".into(), slot.to_string());
    f.insert("errors".into(), errors.join("; "));
    emit_log(
        LogLevel::Debug,
        "bandd.mtk",
        "All direct MTK AT channels failed",
        Some(f),
    );

    let detail = if errors.is_empty() {
        "no candidate channels configured for this slot".to_string()
    } else {
        errors.join("; ")
    };
    Err(BackendError::new(
        ErrorCode::TransportRequiresOemBridge,
        format!("No usable MediaTek AT channel for slot {slot}: {detail}"),
    )
    .with_hint(
        "Verify root/SELinux access to /dev/socket/rild-atci, dedicated slot sockets, and setprop access to persist.vendor.service.atci.sim.",
    )
    .with_details(serde_json::json!({
        "slot": slot,
        "selinux_context": read_selinux_context(),
        "probe_errors": errors,
    })))
}

#[cfg(not(unix))]
fn open_mediatek_transport(
    _slot: u8,
    _props: &BTreeMap<String, String>,
) -> Result<Box<dyn AtTransport>, BackendError> {
    Err(BackendError::new(
        ErrorCode::TransportRequiresOemBridge,
        "Raw MTK AT transports are only available on Android/Linux targets.",
    ))
}

#[cfg(unix)]
fn find_mtkfusionrild_tty_fds() -> BTreeSet<String> {
    let mut busy = BTreeSet::new();
    let Ok(proc_entries) = std::fs::read_dir("/proc") else {
        return busy;
    };
    for entry in proc_entries.flatten() {
        let name = entry.file_name();
        let pid_str = name.to_string_lossy();
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let comm_path = entry.path().join("comm");
        let Ok(comm) = std::fs::read_to_string(comm_path) else {
            continue;
        };
        if !comm.trim().contains("mtkfusionrild") {
            continue;
        }
        if let Ok(fds) = std::fs::read_dir(entry.path().join("fd")) {
            for fd in fds.flatten() {
                if let Ok(target) = std::fs::read_link(fd.path()) {
                    let s = target.to_string_lossy().to_string();
                    if s.starts_with("/dev/ttyC")
                        || s.starts_with("/dev/radio/")
                        || s.starts_with("/dev/pts/")
                    {
                        busy.insert(s);
                        if let Ok(canon) = std::fs::canonicalize(&target) {
                            if let Ok(canon_str) = canon.into_os_string().into_string() {
                                busy.insert(canon_str);
                            }
                        }
                    }
                }
            }
        }
    }
    busy
}

#[cfg(unix)]
fn open_serial_at(path: &str) -> Result<UnixAtTransport, BackendError> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .map_err(|e| classify_io_error(path, &e))?;
    Ok(UnixAtTransport::File {
        path: path.to_string(),
        file,
    })
}

#[cfg(unix)]
enum UnixAtTransport {
    Socket {
        path: String,
        routed_slot: Option<u8>,
    },
    File {
        path: String,
        file: std::fs::File,
    },
}

#[cfg(unix)]
impl UnixAtTransport {
    fn transport_name_str(&self) -> &str {
        match self {
            Self::Socket { path, .. } | Self::File { path, .. } => path,
        }
    }

    fn send_at_with_timeout(
        &mut self,
        cmd: &str,
        timeout: std::time::Duration,
    ) -> Result<Vec<String>, BackendError> {
        use std::io::Write;
        use std::os::unix::net::UnixStream;
        use std::time::{Duration, Instant};

        let path = self.transport_name_str().to_string();
        let deadline = Instant::now() + timeout;
        let res = match self {
            Self::Socket { routed_slot, .. } => {
                let frame = encode_rild_atci_frame(cmd)?;
                let store = AndroidPropStore;
                let _atci_guard = match *routed_slot {
                    Some(slot) => Some(AtciSimPropGuard::acquire(&store, slot)?),
                    None => None,
                };
                let mut stream =
                    UnixStream::connect(&path).map_err(|e| classify_io_error(&path, &e))?;
                let rem = deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1));
                let _ = stream.set_write_timeout(Some(rem));
                stream
                    .write_all(&frame)
                    .map_err(|e| classify_io_error(&path, &e))?;
                stream.flush().map_err(|e| classify_io_error(&path, &e))?;
                read_at_response(&mut stream, cmd, deadline)
            }
            Self::File { file, .. } => {
                let payload = format!("{cmd}\r");
                write_all_fd_with_deadline(file, &path, cmd, payload.as_bytes(), deadline)?;
                read_at_fd_with_deadline(file, &path, cmd, deadline)
            }
        };
        let mut f = BTreeMap::new();
        f.insert("channel".into(), path);
        f.insert("tx".into(), cmd.to_string());
        match &res {
            Ok(lines) => {
                f.insert("rx".into(), lines.join(" | "));
                emit_log(LogLevel::Debug, "bandd.at", "AT exchange OK", Some(f));
            }
            Err(err) => {
                f.insert("err".into(), err.message.clone());
                emit_log(LogLevel::Debug, "bandd.at", "AT exchange failed", Some(f));
            }
        }
        res
    }
}

#[cfg(unix)]
impl AtTransport for UnixAtTransport {
    fn transport_name(&self) -> &str {
        self.transport_name_str()
    }

    fn send_at(&mut self, cmd: &str) -> Result<Vec<String>, BackendError> {
        self.send_at_with_timeout(cmd, std::time::Duration::from_secs(3))
    }
}

#[cfg(unix)]
fn poll_at_fd(
    fd: libc::c_int,
    events: libc::c_short,
    deadline: std::time::Instant,
    path: &str,
) -> Result<Option<libc::c_short>, BackendError> {
    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        let rem_ms = deadline.duration_since(now).as_millis();
        let timeout_ms = rem_ms.clamp(1, i32::MAX as u128) as libc::c_int;
        let mut pfd = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        // SAFETY: pfd points to a valid single pollfd entry.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(classify_io_error(path, &err));
        }
        if rc == 0 {
            return Ok(None);
        }
        return Ok(Some(pfd.revents));
    }
}

#[cfg(unix)]
fn write_all_fd_with_deadline(
    file: &mut std::fs::File,
    path: &str,
    cmd: &str,
    data: &[u8],
    deadline: std::time::Instant,
) -> Result<(), BackendError> {
    use std::io::Write;
    use std::os::unix::io::AsRawFd;

    let fd = file.as_raw_fd();
    let mut written = 0usize;
    while written < data.len() {
        match file.write(&data[written..]) {
            Ok(0) => {
                return Err(BackendError::new(
                    ErrorCode::TransportError,
                    format!("Zero-byte AT write on {path} for '{cmd}'"),
                ));
            }
            Ok(n) => {
                written += n;
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::Interrupted =>
            {
                let Some(revents) = poll_at_fd(fd, libc::POLLOUT, deadline, path)? else {
                    return Err(BackendError::new(
                        ErrorCode::TransportError,
                        format!("Timed out writing AT command '{cmd}' to {path}"),
                    ));
                };
                if (revents & libc::POLLOUT) == 0
                    && (revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0
                {
                    return Err(BackendError::new(
                        ErrorCode::TransportError,
                        format!("AT device error/hangup writing '{cmd}' to {path}"),
                    ));
                }
            }
            Err(e) => return Err(classify_io_error(path, &e)),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn read_at_fd_with_deadline(
    file: &mut std::fs::File,
    path: &str,
    cmd: &str,
    deadline: std::time::Instant,
) -> Result<Vec<String>, BackendError> {
    use std::io::Read;
    use std::os::unix::io::AsRawFd;

    let fd = file.as_raw_fd();
    let mut raw = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if raw.len() + n > AT_MAX_REPLY_BYTES {
                    return Err(BackendError::new(
                        ErrorCode::TransportError,
                        format!("AT response exceeded {AT_MAX_REPLY_BYTES}-byte limit on '{cmd}'"),
                    ));
                }
                raw.extend_from_slice(&buf[..n]);
                if at_response_complete(&String::from_utf8_lossy(&raw)) {
                    break;
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::Interrupted =>
            {
                let Some(revents) = poll_at_fd(fd, libc::POLLIN, deadline, path)? else {
                    break;
                };
                if (revents & libc::POLLIN) == 0
                    && (revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0
                {
                    break;
                }
            }
            Err(e) => return Err(classify_io_error(path, &e)),
        }
    }
    finalize_at_lines(&String::from_utf8_lossy(&raw), cmd)
}

#[cfg(unix)]
fn read_at_response(
    stream: &mut std::os::unix::net::UnixStream,
    cmd: &str,
    deadline: std::time::Instant,
) -> Result<Vec<String>, BackendError> {
    use std::io::Read;
    use std::time::Duration;

    let mut raw = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        let rem = deadline.duration_since(now).max(Duration::from_millis(1));
        let _ = stream.set_read_timeout(Some(rem));
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if raw.len() + n > AT_MAX_REPLY_BYTES {
                    return Err(BackendError::new(
                        ErrorCode::TransportError,
                        format!("AT response exceeded {AT_MAX_REPLY_BYTES}-byte limit on '{cmd}'"),
                    ));
                }
                raw.extend_from_slice(&buf[..n]);
                if at_response_complete(&String::from_utf8_lossy(&raw)) {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e)
                if e.kind() == std::io::ErrorKind::TimedOut
                    || e.kind() == std::io::ErrorKind::WouldBlock =>
            {
                break;
            }
            Err(e) => {
                return Err(BackendError::new(
                    ErrorCode::TransportError,
                    format!("AT read failed for '{cmd}': {e}"),
                ))
            }
        }
    }
    finalize_at_lines(&String::from_utf8_lossy(&raw), cmd)
}

#[cfg_attr(not(unix), allow(dead_code))]
fn split_at_lines(acc: &str) -> impl Iterator<Item = &str> {
    acc.split(['\r', '\n'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
}

#[cfg_attr(not(unix), allow(dead_code))]
fn is_at_error_line(line: &str) -> bool {
    line == "ERROR" || line.starts_with("+CME ERROR:") || line.starts_with("+CMS ERROR:")
}

#[cfg_attr(not(unix), allow(dead_code))]
fn at_response_complete(acc: &str) -> bool {
    let Some(last_delim) = acc.rfind(['\r', '\n']) else {
        return false;
    };
    split_at_lines(&acc[..last_delim]).any(|t| t == "OK" || is_at_error_line(t))
}

#[cfg_attr(not(unix), allow(dead_code))]
fn sanitize_at_preview(acc: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (count, ch) in acc.chars().enumerate() {
        if count >= max_chars {
            out.push_str("...");
            break;
        }
        match ch {
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

#[cfg_attr(not(unix), allow(dead_code))]
fn finalize_at_lines(acc: &str, cmd: &str) -> Result<Vec<String>, BackendError> {
    let lines: Vec<String> = split_at_lines(acc).map(str::to_string).collect();
    if let Some(err_line) = lines.iter().find(|l| is_at_error_line(l)) {
        return Err(BackendError::new(
            ErrorCode::ModemRejected,
            format!("Modem rejected '{cmd}': {err_line}"),
        ));
    }
    if !lines.iter().any(|l| l == "OK") {
        if !acc.trim().is_empty() {
            let mut f = BTreeMap::new();
            f.insert("cmd".into(), cmd.to_string());
            f.insert("partial_rx".into(), sanitize_at_preview(acc, 160));
            emit_log(
                LogLevel::Debug,
                "bandd.at",
                "AT command timed out with partial response",
                Some(f),
            );
        }
        return Err(BackendError::new(
            ErrorCode::TransportError,
            format!("Timed out waiting for OK on '{cmd}'"),
        ));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct FakeAt {
        name: String,
        responses: VecDeque<Result<Vec<String>, BackendError>>,
        sent: Vec<String>,
    }

    impl FakeAt {
        fn new(responses: Vec<Result<Vec<String>, BackendError>>) -> Self {
            Self {
                name: "fake_rild_atci".to_string(),
                responses: responses.into(),
                sent: Vec::new(),
            }
        }
    }

    impl AtTransport for FakeAt {
        fn transport_name(&self) -> &str {
            &self.name
        }

        fn send_at(&mut self, cmd: &str) -> Result<Vec<String>, BackendError> {
            self.sent.push(cmd.to_string());
            self.responses
                .pop_front()
                .unwrap_or_else(|| Ok(vec!["OK".to_string()]))
        }
    }

    #[test]
    fn filters_urc_lines_and_decodes_multi_chunk_epbseh() {
        let raw = vec![
            "+CREG: 1,\"0001\",\"0000A1B2\",7".to_string(),
            "+ECSQ: 12,99,1".to_string(),
            "+EPBSEH: \"0000009A\",\"00000093\",\"000000C500000001\",\"000000000000200000000001\""
                .to_string(),
            "OK".to_string(),
        ];
        let masks = parse_epbseh_response(&raw).expect("valid epbseh");
        assert_eq!(masks.chunk_counts(), [1, 1, 2, 3]);
        let sel = decode_epbseh_selection(&masks).expect("decoded");

        assert_eq!(
            sel.get("gsm").unwrap(),
            &vec!["egsm_900", "dcs_1800", "pcs_1900", "gsm_850"]
        );
        assert_eq!(sel.get("umts").unwrap(), &vec!["b1", "b2", "b5", "b8"]);
        // Chunk 0 = 0x000000C5 (bits 0,2,6,7 => B1,B3,B7,B8), Chunk 1 = 0x00000001 (bit 0 => B33)
        assert_eq!(
            sel.get("lte").unwrap(),
            &vec!["b1", "b3", "b7", "b8", "b33"]
        );
        // NR: chunk 0 = 0 (1..32), chunk 1 = 0x00002000 (bit 13 => 32+13+1 = n46), chunk 2 = 0x00000001 (64+0+1 = n65)
        assert_eq!(sel.get("nr").unwrap(), &vec!["n46", "n65"]);

        let reencoded = encode_epbseh_selection(&sel, masks.chunk_counts()).expect("roundtrip");
        assert_eq!(reencoded, masks);
    }

    #[test]
    fn encodes_and_decodes_legacy_epbse_decimal() {
        let raw = vec!["+EPBSE: 154,147,197,2".to_string(), "OK".to_string()];
        let masks = parse_epbse_response(&raw).expect("valid epbse");
        let sel = decode_epbse_selection(&masks);
        assert_eq!(
            sel.get("lte").unwrap(),
            &vec!["b1", "b3", "b7", "b8", "b34"]
        );
        let reencoded = encode_epbse_selection(&sel, masks.lte_word_count()).expect("roundtrip");
        assert_eq!(reencoded, masks);
    }

    #[test]
    fn falls_back_to_cfun_cycle_and_restores_cfun_1_on_error() {
        // Test live write rejection -> CFUN=4 -> write fails -> Drop still sends AT+CFUN=1
        let fake = FakeAt::new(vec![
            // query_state before write: EPBSEH=? and EPBSEH?
            Ok(vec![
                "+EPBSEH: \"0000009A\",\"00000093\",\"00000005\",\"0000000000000000\"".to_string(),
                "OK".to_string(),
            ]),
            Ok(vec![
                "+EPBSEH: \"0000009A\",\"00000093\",\"00000005\",\"0000000000000000\"".to_string(),
                "OK".to_string(),
            ]),
            // live write rejected
            Err(BackendError::new(ErrorCode::ModemRejected, "ERROR")),
            // AT+CFUN=4 succeeds
            Ok(vec!["OK".to_string()]),
            // AT+EPBSEH= fails again -> Drop MUST issue AT+CFUN=1
            Err(BackendError::new(ErrorCode::ModemRejected, "ERROR")),
            Ok(vec!["OK".to_string()]),
        ]);
        let mut backend = MediaTekBackend::with_transport(BTreeMap::new(), Box::new(fake));
        let mut sel = BandSelection::new();
        sel.insert(
            "gsm".into(),
            vec![
                "egsm_900".into(),
                "dcs_1800".into(),
                "pcs_1900".into(),
                "gsm_850".into(),
            ],
        );
        sel.insert(
            "umts".into(),
            vec!["b1".into(), "b2".into(), "b5".into(), "b8".into()],
        );
        sel.insert("lte".into(), vec!["b1".into()]);
        let err = backend
            .set_bands(0, &sel, false, false, true, false)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ModemRejected);
    }

    #[test]
    fn slot_channel_plan_isolates_sim2_from_sim1_channels() {
        let p0 = plan_mediatek_slot_channels(0);
        assert_eq!(p0.sockets, vec![("/dev/socket/rild-atci", Some(0))]);
        assert_eq!(p0.pttys, vec!["/dev/radio/atci1", "/dev/radio/pttycmd1"]);
        assert!(p0.allow_ttyc_scan);

        let p1 = plan_mediatek_slot_channels(1);
        assert_eq!(
            p1.sockets,
            vec![
                ("/dev/socket/rild-atci2", None),
                ("/dev/socket/rild-atci", Some(1)),
            ]
        );
        assert_eq!(p1.pttys, vec!["/dev/radio/atci2", "/dev/radio/ptty2cmd1"]);
        assert!(!p1.allow_ttyc_scan);

        let p2 = plan_mediatek_slot_channels(2);
        assert!(p2.sockets.is_empty());
        assert!(p2.pttys.is_empty());
        assert!(!p2.allow_ttyc_scan);
    }

    #[test]
    fn atci_sim_prop_guard_switches_verifies_restores_and_fails_closed() {
        use std::cell::RefCell;

        struct FakePropStore {
            val: RefCell<Option<String>>,
            writes: RefCell<Vec<String>>,
            fail_set: bool,
            clamp_to: Option<Option<String>>,
        }

        impl FakePropStore {
            fn new(initial: Option<&str>) -> Self {
                Self {
                    val: RefCell::new(initial.map(str::to_string)),
                    writes: RefCell::new(Vec::new()),
                    fail_set: false,
                    clamp_to: None,
                }
            }
        }

        impl AtciSimPropStore for FakePropStore {
            fn get_atci_sim(&self) -> Result<Option<String>, BackendError> {
                Ok(self.val.borrow().clone())
            }

            fn set_atci_sim(&self, value: &str) -> Result<(), BackendError> {
                if self.fail_set {
                    return Err(BackendError::new(
                        ErrorCode::TransportError,
                        "setprop denied",
                    ));
                }
                self.writes.borrow_mut().push(value.to_string());
                let stored = match &self.clamp_to {
                    Some(clamped) => clamped.clone(),
                    None if value.is_empty() => None,
                    None => Some(value.to_string()),
                };
                *self.val.borrow_mut() = stored;
                Ok(())
            }
        }

        // Slot 0 is a no-op with zero writes when unset or "0".
        for init in [None, Some("0")] {
            let store = FakePropStore::new(init);
            {
                let _g = AtciSimPropGuard::acquire(&store, 0).expect("slot 0 noop");
                assert!(store.writes.borrow().is_empty());
            }
            assert!(store.writes.borrow().is_empty());
            assert_eq!(store.val.borrow().as_deref(), init);
        }

        // Slot 1 switches unset -> "1" and restores to unset on drop.
        let unset_store = FakePropStore::new(None);
        {
            let _g = AtciSimPropGuard::acquire(&unset_store, 1).expect("slot 1 switch");
            assert_eq!(unset_store.val.borrow().as_deref(), Some("1"));
        }
        assert_eq!(unset_store.val.borrow().as_deref(), None);
        assert_eq!(*unset_store.writes.borrow(), vec!["1", ""]);

        // Slot 0 switches "1" -> "0" and restores "1" on drop.
        let sim1_store = FakePropStore::new(Some("1"));
        {
            let _g = AtciSimPropGuard::acquire(&sim1_store, 0).expect("slot 0 switch");
            assert_eq!(sim1_store.val.borrow().as_deref(), Some("0"));
        }
        assert_eq!(sim1_store.val.borrow().as_deref(), Some("1"));
        assert_eq!(*sim1_store.writes.borrow(), vec!["0", "1"]);

        // Readback mismatch fails closed and still restores original value.
        let mut clamped_store = FakePropStore::new(Some("0"));
        clamped_store.clamp_to = Some(Some("9".to_string()));
        let err = AtciSimPropGuard::acquire(&clamped_store, 1)
            .err()
            .expect("mismatch error");
        assert_eq!(err.code, ErrorCode::TransportError);
        assert_eq!(*clamped_store.writes.borrow(), vec!["1", "0"]);

        // setprop failure fails closed with TransportError.
        let mut denied_store = FakePropStore::new(Some("0"));
        denied_store.fail_set = true;
        let err2 = AtciSimPropGuard::acquire(&denied_store, 1)
            .err()
            .expect("setprop error");
        assert_eq!(err2.code, ErrorCode::TransportError);
        assert!(denied_store.writes.borrow().is_empty());

        // Slot > 1 fails closed.
        let bad_slot_store = FakePropStore::new(None);
        let err3 = AtciSimPropGuard::acquire(&bad_slot_store, 2)
            .err()
            .expect("bad slot");
        assert_eq!(err3.code, ErrorCode::ProtocolError);
    }

    #[test]
    fn backend_reopens_transport_when_switching_slots() {
        use std::sync::{Arc, Mutex};

        let opened_slots = Arc::new(Mutex::new(Vec::<u8>::new()));
        let opened_clone = Arc::clone(&opened_slots);
        let mut backend = MediaTekBackend::with_transport_opener(
            BTreeMap::new(),
            Box::new(move |slot| {
                opened_clone.lock().unwrap().push(slot);
                let lte_hex = if slot == 0 { "00000005" } else { "00000040" };
                let epbseh =
                    format!("+EPBSEH: \"0000009A\",\"00000093\",\"{lte_hex}\",\"00000000\"");
                Ok(Box::new(FakeAt::new(vec![
                    Ok(vec![epbseh.clone(), "OK".to_string()]),
                    Ok(vec![epbseh, "OK".to_string()]),
                ])))
            }),
        );

        let s0 = backend.get_bands(0).expect("slot 0");
        assert_eq!(s0.slot, 0);
        let s1 = backend.get_bands(1).expect("slot 1");
        assert_eq!(s1.slot, 1);
        let s0_again = backend.get_bands(0).expect("slot 0 again");
        assert_eq!(s0_again.slot, 0);
        assert_eq!(*opened_slots.lock().unwrap(), vec![0, 1, 0]);
    }

    #[cfg(unix)]
    #[test]
    fn nonblocking_serial_read_times_out_cleanly_on_silent_pipe() {
        use std::os::unix::io::FromRawFd;
        use std::time::{Duration, Instant};

        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: fds is a 2-element c_int array.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: setting O_NONBLOCK on valid pipe read fd.
        unsafe {
            let flags = libc::fcntl(fds[0], libc::F_GETFL);
            libc::fcntl(fds[0], libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        // SAFETY: fds[0] and fds[1] are valid open pipe fds owned by these Files.
        let mut reader = unsafe { std::fs::File::from_raw_fd(fds[0]) };
        let _writer = unsafe { std::fs::File::from_raw_fd(fds[1]) };

        let deadline = Instant::now() + Duration::from_millis(80);
        let err = read_at_fd_with_deadline(&mut reader, "/dev/test_pipe", "AT+CFUN=4", deadline)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::TransportError);
        assert!(err.message.contains("Timed out"));
    }

    #[test]
    fn roundtrips_extended_and_multiword_gsm_bits_in_epbseh_and_epbse() {
        let masks = EpbsehMasks {
            gsm: "0001009A00000004".to_string(),
            umts: "00000001".to_string(),
            lte: "00000004".to_string(),
            nr: "00000000".to_string(),
        };
        let sel = decode_epbseh_selection(&masks).expect("decoded");
        assert_eq!(
            sel.get("gsm").unwrap(),
            &vec![
                "egsm_900",
                "dcs_1800",
                "pcs_1900",
                "gsm_850",
                "gsm_bit_16",
                "gsm_bit_34",
            ]
        );
        let reencoded = encode_epbseh_selection(&sel, masks.chunk_counts()).expect("roundtrip");
        assert_eq!(reencoded, masks);

        let legacy = EpbseMasks {
            gsm: (1u32 << 1) | (1u32 << 16),
            umts: 1,
            lte_words: vec![4, 0],
        };
        let legacy_sel = decode_epbse_selection(&legacy);
        assert_eq!(
            legacy_sel.get("gsm").unwrap(),
            &vec!["egsm_900", "gsm_bit_16"]
        );
        assert_eq!(
            encode_epbse_selection(&legacy_sel, legacy.lte_word_count()).unwrap(),
            legacy
        );

        let mut bad_alias = BandSelection::new();
        bad_alias.insert("gsm".into(), vec!["gsm_bit_3".into()]);
        assert_eq!(
            encode_epbseh_selection(&bad_alias, [1, 1, 1, 1])
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedBandRequested
        );

        let mut out_of_range = BandSelection::new();
        out_of_range.insert("gsm".into(), vec!["gsm_bit_35".into()]);
        assert_eq!(
            encode_epbseh_selection(&out_of_range, [1, 1, 1, 1])
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedBandRequested
        );
    }

    #[test]
    fn preserves_active_gsm_bits_omitted_from_capabilities_in_get_and_set() {
        let cap = "+EPBSEH: \"0000009A\",\"00000001\",\"00000005\",\"00000000\"".to_string();
        let cur = "+EPBSEH: \"0001009A\",\"00000001\",\"00000005\",\"00000000\"".to_string();
        let after_write =
            "+EPBSEH: \"0001009A\",\"00000001\",\"00000004\",\"00000000\"".to_string();
        let fake = FakeAt::new(vec![
            Ok(vec![cap.clone(), "OK".to_string()]),
            Ok(vec![cur.clone(), "OK".to_string()]),
            Ok(vec![cap.clone(), "OK".to_string()]),
            Ok(vec![cur, "OK".to_string()]),
            Ok(vec!["OK".to_string()]), // live write
            Ok(vec![cap, "OK".to_string()]),
            Ok(vec![after_write.clone(), "OK".to_string()]),
        ]);
        let mut backend = MediaTekBackend::with_transport(BTreeMap::new(), Box::new(fake));
        let snap = backend.get_bands(0).expect("get_bands");
        let gsm_fam = snap.families.iter().find(|f| f.rat == "gsm").unwrap();
        assert!(gsm_fam
            .bands
            .iter()
            .any(|b| b.key == "gsm_bit_16" && b.enabled));

        let mut next_sel = BandSelection::new();
        next_sel.insert(
            "gsm".into(),
            vec![
                "egsm_900".into(),
                "dcs_1800".into(),
                "pcs_1900".into(),
                "gsm_850".into(),
                "gsm_bit_16".into(),
            ],
        );
        next_sel.insert("umts".into(), vec!["b1".into()]);
        next_sel.insert("lte".into(), vec!["b3".into()]);
        let updated = backend
            .set_bands(0, &next_sel, false, false, true, false)
            .expect("set_bands preserves omitted gsm_bit_16");
        assert_eq!(
            updated.raw_restore_cmd.as_deref(),
            Some("AT+EPBSEH=\"0001009A\",\"00000001\",\"00000004\",\"00000000\"")
        );
    }

    #[test]
    fn reset_stock_uses_canonical_raw_restore_cmd_and_rejects_tampered_cmds() {
        let cap =
            "+EPBSEH: \"0000009A00000000\",\"00000001\",\"00000005\",\"00000000\"".to_string();
        let modified_cur =
            "+EPBSEH: \"0000009A00000000\",\"00000001\",\"00000004\",\"00000000\"".to_string();
        let stock_cmd = "AT+EPBSEH=\"0001009A00000004\",\"00000001\",\"00000005\",\"00000000\"";
        let stock_cur =
            "+EPBSEH: \"0001009A00000004\",\"00000001\",\"00000005\",\"00000000\"".to_string();

        let fake = FakeAt::new(vec![
            Ok(vec![cap.clone(), "OK".to_string()]),
            Ok(vec![modified_cur.clone(), "OK".to_string()]),
            Ok(vec!["OK".to_string()]),
            Ok(vec![cap.clone(), "OK".to_string()]),
            Ok(vec![stock_cur, "OK".to_string()]),
        ]);
        let mut backend = MediaTekBackend::with_transport(BTreeMap::new(), Box::new(fake));
        let mut stock_sel = BandSelection::new();
        stock_sel.insert(
            "gsm".into(),
            vec![
                "egsm_900".into(),
                "dcs_1800".into(),
                "pcs_1900".into(),
                "gsm_850".into(),
                "gsm_bit_16".into(),
                "gsm_bit_34".into(),
            ],
        );
        stock_sel.insert("umts".into(), vec!["b1".into()]);
        stock_sel.insert("lte".into(), vec!["b1".into(), "b3".into()]);

        let restored = backend
            .reset_stock(0, &stock_sel, Some(stock_cmd), None, false, false)
            .expect("reset_stock succeeds with raw_restore_cmd");
        assert_eq!(restored.raw_restore_cmd.as_deref(), Some(stock_cmd));

        // Reject injected, malformed, wrong-width, and snapshot-mismatched raw commands.
        for bad_cmd in [
            "AT+EPBSEH=\"0001009A00000004\",\"00000001\",\"00000005\",\"00000000\";AT+CFUN=0",
            "AT+EPBSEH=\"0001009A00000004\",\"00000001\",\"00000005\",\"00000000\"\r\nAT",
            "AT+EPBSEH=\"ZZZZ\",\"00000001\",\"00000005\",\"00000000\"",
            "AT+EPBSEH=\"0001009A\",\"00000001\",\"00000005\",\"00000000\"",
            "AT+EPBSEH=\"0000009A00000000\",\"00000001\",\"00000004\",\"00000000\"",
        ] {
            let fake_err = FakeAt::new(vec![
                Ok(vec![cap.clone(), "OK".to_string()]),
                Ok(vec![modified_cur.clone(), "OK".to_string()]),
            ]);
            let mut b = MediaTekBackend::with_transport(BTreeMap::new(), Box::new(fake_err));
            assert!(
                b.reset_stock(0, &stock_sel, Some(bad_cmd), None, false, false)
                    .is_err(),
                "expected error for bad_cmd={bad_cmd}"
            );
        }
    }

    #[test]
    fn encodes_rild_atci_frames_and_rejects_invalid_commands() {
        let frame = encode_rild_atci_frame("AT").expect("valid AT");
        assert_eq!(frame, vec![0, 0, 0, 3, b'A', b'T', b'\r']);

        let epbseh = encode_rild_atci_frame("AT+EPBSEH=?").expect("valid EPBSEH");
        assert_eq!(&epbseh[..4], &12u32.to_be_bytes());
        assert_eq!(&epbseh[4..], b"AT+EPBSEH=?\r");

        for bad in ["AT\r", "AT\n", "AT\0", "AT\r\nOK"] {
            let err = encode_rild_atci_frame(bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::ProtocolError);
        }

        let too_long = "A".repeat(RILD_ATCI_MAX_CMD_BYTES);
        let err = encode_rild_atci_frame(&too_long).unwrap_err();
        assert_eq!(err.code, ErrorCode::ProtocolError);
    }

    #[test]
    fn parses_bare_cr_and_partial_cme_error_at_responses() {
        assert!(!at_response_complete("+EPBSE: 154,147,197,2\rOK"));
        assert!(at_response_complete("+EPBSE: 154,147,197,2\rOK\r"));
        let lines =
            finalize_at_lines("+EPBSE: 154,147,197,2\rOK\r", "AT+EPBSE?").expect("bare CR lines");
        assert_eq!(lines, vec!["+EPBSE: 154,147,197,2", "OK"]);

        assert!(!at_response_complete("+CME ERROR:"));
        assert!(!at_response_complete("+CME ERROR: 4"));
        assert!(at_response_complete("+CME ERROR: 4\r\n"));
        let err = finalize_at_lines("+CME ERROR: 4\r\n", "AT").unwrap_err();
        assert_eq!(err.code, ErrorCode::ModemRejected);
        assert!(err.message.contains("+CME ERROR: 4"));

        let timeout_err = finalize_at_lines("+EPBSE: 154,147\r", "AT+EPBSE?").unwrap_err();
        assert_eq!(timeout_err.code, ErrorCode::TransportError);
    }

    #[test]
    fn roundtrips_and_resets_10_field_lr12a_epbse() {
        let cap_line = "+EPBSE: 154,147,197,2,2,0,0,0,0,0".to_string();
        let mod_line = "+EPBSE: 154,147,197,0,0,0,0,0,0,0".to_string();
        let stock_cmd = "AT+EPBSE=154,147,197,2,2,0,0,0,0,0";

        let masks = parse_epbse_response(&[cap_line.clone(), "OK".to_string()]).expect("10 fields");
        assert_eq!(masks.lte_word_count(), 8);
        assert_eq!(masks.format_set_command(), stock_cmd);

        let sel = decode_epbse_selection(&masks);
        assert_eq!(
            sel.get("lte").unwrap(),
            &vec!["b1", "b3", "b7", "b8", "b34", "b66"]
        );
        assert_eq!(
            encode_epbse_selection(&sel, masks.lte_word_count()).unwrap(),
            masks
        );

        let fake = FakeAt::new(vec![
            // query_state: EPBSEH=? unsupported -> EPBSE=? & EPBSE?
            Err(BackendError::new(ErrorCode::ModemRejected, "ERROR")),
            Ok(vec![cap_line.clone(), "OK".to_string()]),
            Ok(vec![mod_line.clone(), "OK".to_string()]),
            // live write AT+EPBSE=...
            Ok(vec!["OK".to_string()]),
            // verify_after: query_state
            Err(BackendError::new(ErrorCode::ModemRejected, "ERROR")),
            Ok(vec![cap_line.clone(), "OK".to_string()]),
            Ok(vec![cap_line.clone(), "OK".to_string()]),
        ]);
        let mut backend = MediaTekBackend::with_transport(BTreeMap::new(), Box::new(fake));
        let restored = backend
            .reset_stock(0, &sel, Some(stock_cmd), None, false, false)
            .expect("10-field reset_stock succeeds");
        assert_eq!(restored.raw_restore_cmd.as_deref(), Some(stock_cmd));

        let fake_wrong_width = FakeAt::new(vec![
            Err(BackendError::new(ErrorCode::ModemRejected, "ERROR")),
            Ok(vec![cap_line, "OK".to_string()]),
            Ok(vec![mod_line, "OK".to_string()]),
        ]);
        let mut backend_err =
            MediaTekBackend::with_transport(BTreeMap::new(), Box::new(fake_wrong_width));
        let err = backend_err
            .reset_stock(0, &sel, Some("AT+EPBSE=154,147,197,2"), None, false, false)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ProtocolError);
    }

    struct FakeRat {
        current: u64,
        set_history: std::sync::Arc<std::sync::Mutex<Vec<u64>>>,
        clamp_to: Option<u64>,
    }

    impl FakeRat {
        fn new(initial: u64) -> (Self, std::sync::Arc<std::sync::Mutex<Vec<u64>>>) {
            let hist = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            (
                Self {
                    current: initial,
                    set_history: std::sync::Arc::clone(&hist),
                    clamp_to: None,
                },
                hist,
            )
        }
    }

    impl RatController for FakeRat {
        fn get_allowed_network_types(&mut self, _slot: u8) -> Result<u64, BackendError> {
            Ok(self.current)
        }

        fn set_allowed_network_types(
            &mut self,
            _slot: u8,
            bitmask: u64,
        ) -> Result<(), BackendError> {
            self.set_history.lock().unwrap().push(bitmask);
            self.current = self.clamp_to.unwrap_or(bitmask);
            Ok(())
        }
    }

    #[test]
    fn disables_rat_via_cmd_phone_skipping_at_write_and_preserves_nonzero_mask() {
        use crate::backend::android_rat::{
            FAMILY_MASK_GSM, FAMILY_MASK_IWLAN, FAMILY_MASK_LTE, FAMILY_MASK_NR, FAMILY_MASK_UMTS,
        };
        let all_5g = FAMILY_MASK_GSM
            | FAMILY_MASK_UMTS
            | FAMILY_MASK_LTE
            | FAMILY_MASK_NR
            | FAMILY_MASK_IWLAN;
        let epbseh = "+EPBSEH: \"0000009A\",\"00000093\",\"00000005\",\"00000001\"".to_string();
        let fake_at = FakeAt::new(vec![
            // initial set_bands query
            Ok(vec![epbseh.clone(), "OK".to_string()]),
            Ok(vec![epbseh.clone(), "OK".to_string()]),
            // post-RAT-write verification query (no AT+EPBSEH= written!)
            Ok(vec![epbseh.clone(), "OK".to_string()]),
            Ok(vec![epbseh.clone(), "OK".to_string()]),
        ]);
        let (fake_rat, rat_hist) = FakeRat::new(all_5g);
        let mut backend = MediaTekBackend::with_transport_and_rat(
            BTreeMap::new(),
            Box::new(fake_at),
            Box::new(fake_rat),
        );

        let mut sel = BandSelection::new();
        sel.insert(
            "umts".into(),
            vec!["b1".into(), "b2".into(), "b5".into(), "b8".into()],
        );
        sel.insert("lte".into(), vec!["b1".into(), "b3".into()]);
        sel.insert("nr".into(), vec!["n1".into()]);

        let updated = backend
            .set_bands(0, &sel, false, false, true, false)
            .expect("disable gsm via RAT control only");
        let expected_mask = FAMILY_MASK_UMTS | FAMILY_MASK_LTE | FAMILY_MASK_NR | FAMILY_MASK_IWLAN;
        assert_eq!(*rat_hist.lock().unwrap(), vec![expected_mask]);
        assert_eq!(updated.allowed_network_types, Some(expected_mask));
        let gsm_fam = updated.families.iter().find(|f| f.rat == "gsm").unwrap();
        assert!(gsm_fam.bands.iter().all(|b| !b.enabled));
        // Raw modem restore command retains non-zero GSM mask.
        assert_eq!(
            updated.raw_restore_cmd.as_deref(),
            Some("AT+EPBSEH=\"0000009A\",\"00000093\",\"00000005\",\"00000001\"")
        );
    }

    #[test]
    fn rolls_back_rat_on_clamp_and_on_at_write_failure() {
        use crate::backend::android_rat::{FAMILY_MASK_GSM, FAMILY_MASK_LTE, FAMILY_MASK_UMTS};
        let initial = FAMILY_MASK_GSM | FAMILY_MASK_UMTS | FAMILY_MASK_LTE;
        let cap = "+EPBSE: 154,147,5,0".to_string();

        // 1. OS/carrier clamps GSM back ON -> readback mismatch -> roll back to initial, no AT write.
        let fake_at_clamp = FakeAt::new(vec![
            Err(BackendError::new(ErrorCode::ModemRejected, "ERROR")),
            Ok(vec![cap.clone(), "OK".to_string()]),
            Ok(vec![cap.clone(), "OK".to_string()]),
        ]);
        let (mut fake_rat_clamp, hist_clamp) = FakeRat::new(initial);
        fake_rat_clamp.clamp_to = Some(initial);
        let mut backend_clamp = MediaTekBackend::with_transport_and_rat(
            BTreeMap::new(),
            Box::new(fake_at_clamp),
            Box::new(fake_rat_clamp),
        );
        let mut sel = BandSelection::new();
        sel.insert(
            "umts".into(),
            vec!["b1".into(), "b2".into(), "b5".into(), "b8".into()],
        );
        sel.insert("lte".into(), vec!["b1".into()]);
        let err = backend_clamp
            .set_bands(0, &sel, false, false, true, false)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ModemRejected);
        assert!(err.message.contains("gsm"));
        assert_eq!(
            *hist_clamp.lock().unwrap(),
            vec![FAMILY_MASK_UMTS | FAMILY_MASK_LTE, initial]
        );

        // 2. RAT write succeeds, AT write fails (live + CFUN=4) -> roll back RAT to initial.
        let fake_at_fail = FakeAt::new(vec![
            Err(BackendError::new(ErrorCode::ModemRejected, "ERROR")),
            Ok(vec![cap.clone(), "OK".to_string()]),
            Ok(vec![cap.clone(), "OK".to_string()]),
            Err(BackendError::new(ErrorCode::ModemRejected, "ERROR")), // live write
            Ok(vec!["OK".to_string()]),                                // CFUN=4
            Err(BackendError::new(ErrorCode::ModemRejected, "ERROR")), // CFUN=4 write
            Ok(vec!["OK".to_string()]),                                // Drop CFUN=1
        ]);
        let (fake_rat_fail, hist_fail) = FakeRat::new(initial);
        let mut backend_fail = MediaTekBackend::with_transport_and_rat(
            BTreeMap::new(),
            Box::new(fake_at_fail),
            Box::new(fake_rat_fail),
        );
        let err2 = backend_fail
            .set_bands(0, &sel, false, false, true, false)
            .unwrap_err();
        assert_eq!(err2.code, ErrorCode::ModemRejected);
        assert_eq!(
            *hist_fail.lock().unwrap(),
            vec![FAMILY_MASK_UMTS | FAMILY_MASK_LTE, initial]
        );
    }

    #[test]
    fn dry_run_previews_cmd_phone_and_fails_closed_when_unavailable() {
        use crate::backend::android_rat::{
            format_binary_bitmask, FAMILY_MASK_GSM, FAMILY_MASK_LTE, FAMILY_MASK_UMTS,
        };
        let initial = FAMILY_MASK_GSM | FAMILY_MASK_UMTS | FAMILY_MASK_LTE;
        let cap = "+EPBSE: 154,147,5,0".to_string();

        // Dry run with RAT controller available previews cmd phone binary bitmask and AT command.
        let fake_at = FakeAt::new(vec![
            Err(BackendError::new(ErrorCode::ModemRejected, "ERROR")),
            Ok(vec![cap.clone(), "OK".to_string()]),
            Ok(vec![cap.clone(), "OK".to_string()]),
        ]);
        let (fake_rat, hist) = FakeRat::new(initial);
        let mut backend = MediaTekBackend::with_transport_and_rat(
            BTreeMap::new(),
            Box::new(fake_at),
            Box::new(fake_rat),
        );
        let mut sel = BandSelection::new();
        sel.insert(
            "umts".into(),
            vec!["b1".into(), "b2".into(), "b5".into(), "b8".into()],
        );
        sel.insert("lte".into(), vec!["b1".into()]);
        let err = backend
            .set_bands(0, &sel, false, true, true, false)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ReadOnlyModeBlocked);
        let preview = err
            .details
            .unwrap()
            .get("dry_run_preview_cmd")
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        assert!(preview.contains(&format!(
            "cmd phone set-allowed-network-types-for-users -s 0 {}",
            format_binary_bitmask(FAMILY_MASK_UMTS | FAMILY_MASK_LTE)
        )));
        assert!(preview.contains("AT+EPBSE=154,147,1,0"));
        assert!(hist.lock().unwrap().is_empty());

        // Live apply without cmd phone fails closed with TransportError.
        let fake_at_unavail = FakeAt::new(vec![
            Err(BackendError::new(ErrorCode::ModemRejected, "ERROR")),
            Ok(vec![cap.clone(), "OK".to_string()]),
            Ok(vec![cap, "OK".to_string()]),
        ]);
        let mut backend_unavail =
            MediaTekBackend::with_transport(BTreeMap::new(), Box::new(fake_at_unavail));
        let err2 = backend_unavail
            .set_bands(0, &sel, false, false, true, false)
            .unwrap_err();
        assert_eq!(err2.code, ErrorCode::TransportError);
        assert!(err2.message.contains("Android 12+"));
    }

    #[test]
    fn reset_stock_restores_explicit_and_legacy_rat_masks() {
        use crate::backend::android_rat::{
            FAMILY_MASK_GSM, FAMILY_MASK_IWLAN, FAMILY_MASK_LTE, FAMILY_MASK_UMTS,
        };
        let epbseh_stock =
            "+EPBSEH: \"0000009A\",\"00000093\",\"00000005\",\"00000000\"".to_string();
        let stock_cmd = "AT+EPBSEH=\"0000009A\",\"00000093\",\"00000005\",\"00000000\"";

        // 1. Stock snapshot captured with GSM already disabled (explicit allowed_network_types).
        let stock_mask = FAMILY_MASK_UMTS | FAMILY_MASK_LTE | FAMILY_MASK_IWLAN;
        let fake_at1 = FakeAt::new(vec![
            Ok(vec![epbseh_stock.clone(), "OK".to_string()]),
            Ok(vec![epbseh_stock.clone(), "OK".to_string()]),
            Ok(vec![epbseh_stock.clone(), "OK".to_string()]),
            Ok(vec![epbseh_stock.clone(), "OK".to_string()]),
        ]);
        let (fake_rat1, hist1) = FakeRat::new(FAMILY_MASK_LTE | FAMILY_MASK_IWLAN);
        let mut b1 = MediaTekBackend::with_transport_and_rat(
            BTreeMap::new(),
            Box::new(fake_at1),
            Box::new(fake_rat1),
        );
        let mut stock_sel_no_gsm = BandSelection::new();
        stock_sel_no_gsm.insert(
            "umts".into(),
            vec!["b1".into(), "b2".into(), "b5".into(), "b8".into()],
        );
        stock_sel_no_gsm.insert("lte".into(), vec!["b1".into(), "b3".into()]);
        let restored = b1
            .reset_stock(
                0,
                &stock_sel_no_gsm,
                Some(stock_cmd),
                Some(stock_mask),
                false,
                false,
            )
            .expect("reset with explicit disabled-GSM stock mask");
        assert_eq!(*hist1.lock().unwrap(), vec![stock_mask]);
        assert_eq!(restored.allowed_network_types, Some(stock_mask));

        // 2. Legacy v0.1.0 snapshot (allowed_network_types = None) re-enables RATs from snapshot selection.
        let fake_at2 = FakeAt::new(vec![
            Ok(vec![epbseh_stock.clone(), "OK".to_string()]),
            Ok(vec![epbseh_stock.clone(), "OK".to_string()]),
            Ok(vec![epbseh_stock.clone(), "OK".to_string()]),
            Ok(vec![epbseh_stock, "OK".to_string()]),
        ]);
        let (fake_rat2, hist2) = FakeRat::new(FAMILY_MASK_LTE | FAMILY_MASK_IWLAN);
        let mut b2 = MediaTekBackend::with_transport_and_rat(
            BTreeMap::new(),
            Box::new(fake_at2),
            Box::new(fake_rat2),
        );
        let mut full_stock = BandSelection::new();
        full_stock.insert(
            "gsm".into(),
            vec![
                "egsm_900".into(),
                "dcs_1800".into(),
                "pcs_1900".into(),
                "gsm_850".into(),
            ],
        );
        full_stock.insert(
            "umts".into(),
            vec!["b1".into(), "b2".into(), "b5".into(), "b8".into()],
        );
        full_stock.insert("lte".into(), vec!["b1".into(), "b3".into()]);
        let restored2 = b2
            .reset_stock(0, &full_stock, Some(stock_cmd), None, false, false)
            .expect("legacy reset re-enables gsm and umts");
        let expected_full =
            FAMILY_MASK_GSM | FAMILY_MASK_UMTS | FAMILY_MASK_LTE | FAMILY_MASK_IWLAN;
        assert_eq!(*hist2.lock().unwrap(), vec![expected_full]);
        assert_eq!(restored2.allowed_network_types, Some(expected_full));
    }
}
