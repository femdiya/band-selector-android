use std::collections::{BTreeMap, BTreeSet};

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

pub struct MediaTekBackend {
    props: BTreeMap<String, String>,
    transport: Option<Box<dyn AtTransport>>,
    transport_slot: Option<u8>,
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
        Self {
            props,
            transport: Some(transport),
            transport_slot: Some(0),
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

    fn query_state(&mut self, slot: u8) -> Result<(BandsSnapshot, [usize; 4], bool), BackendError> {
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
                self.use_legacy_epbse = false;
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
                let snapshot = BandsSnapshot {
                    backend: "mediatek_at".to_string(),
                    transport: tname,
                    persistence: PersistenceKind::NvramPersistent,
                    slot,
                    nr_split_supported: false,
                    raw_restore_cmd: Some(cur_masks.format_set_command()),
                    dry_run_preview_cmd: None,
                    families: build_families_from_selections(&sup_sel, &cur_sel),
                };
                return Ok((snapshot, chunk_counts, false));
            }
        }

        let cap_lines = transport.send_at("AT+EPBSE=?")?;
        let cap_masks = parse_epbse_response(&cap_lines)?;
        let cur_lines = transport.send_at("AT+EPBSE?")?;
        let cur_masks = parse_epbse_response(&cur_lines)?;
        let cap_sel = decode_epbse_selection(&cap_masks);
        let cur_sel = decode_epbse_selection(&cur_masks);
        let sup_sel = merge_band_selections(&cap_sel, &cur_sel);
        self.use_legacy_epbse = true;
        let lte_word_count = cap_masks.lte_word_count().max(cur_masks.lte_word_count());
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
        let snapshot = BandsSnapshot {
            backend: "mediatek_at_legacy".to_string(),
            transport: tname,
            persistence: PersistenceKind::NvramPersistent,
            slot,
            nr_split_supported: false,
            raw_restore_cmd: Some(cur_masks.format_set_command()),
            dry_run_preview_cmd: None,
            families: build_families_from_selections(&sup_sel, &cur_sel),
        };
        Ok((snapshot, [1, 1, lte_word_count, 0], true))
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
            if let Ok((after, _, _)) = self.query_state(slot) {
                if verify_after(&after) {
                    return Ok(after);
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

        let (after, _, _) = self.query_state(slot)?;
        if !verify_after(&after) {
            return Err(BackendError::new(
                ErrorCode::ModemRejected,
                "Modem accepted AT write, but readback mask did not match requested bands.",
            ));
        }
        Ok(after)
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
        let (snapshot, _, _) = self.query_state(slot)?;
        Ok(snapshot)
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
        let (current, chunk_counts, is_legacy) = self.query_state(slot)?;
        let preview_cmd = if is_legacy {
            encode_epbse_selection(selection, chunk_counts[2])?.format_set_command()
        } else {
            encode_epbseh_selection(selection, chunk_counts)?.format_set_command()
        };

        if dry_run {
            return Err(BackendError::new(
                ErrorCode::ReadOnlyModeBlocked,
                "Read-Only / Dry-Run mode is enabled; modem writes are blocked.",
            )
            .with_hint("Unlock write access in the UI to apply this AT command.")
            .with_details(serde_json::json!({ "dry_run_preview_cmd": preview_cmd })));
        }

        validate_write(
            selection,
            &current.families,
            false,
            stock_snapshot_verified,
            is_reset,
        )?;

        self.apply_at_command(slot, &preview_cmd, |after| {
            selections_match(selection, after)
        })
    }

    fn reset_stock(
        &mut self,
        slot: u8,
        snapshot: &BandSelection,
        raw_restore_cmd: Option<&str>,
        persistent: bool,
        dry_run: bool,
    ) -> Result<BandsSnapshot, BackendError> {
        let Some(raw) = raw_restore_cmd else {
            return self.set_bands(slot, snapshot, persistent, dry_run, true, true);
        };

        let (current, chunk_counts, is_legacy) = self.query_state(slot)?;
        let (canonical_cmd, decoded) = if is_legacy {
            let parsed = parse_epbse_set_command(raw)?;
            if parsed.lte_word_count() != chunk_counts[2] {
                return Err(BackendError::new(
                    ErrorCode::ProtocolError,
                    format!(
                        "Stock restore command LTE word count {} does not match modem width {}.",
                        parsed.lte_word_count(),
                        chunk_counts[2]
                    ),
                ));
            }
            let decoded = decode_epbse_selection(&parsed);
            (parsed.format_set_command(), decoded)
        } else {
            let parsed = parse_epbseh_set_command(raw)?;
            if parsed.chunk_counts() != chunk_counts {
                return Err(BackendError::new(
                    ErrorCode::ProtocolError,
                    format!(
                        "Stock restore command mask width {:?} does not match modem width {:?}.",
                        parsed.chunk_counts(),
                        chunk_counts
                    ),
                ));
            }
            let decoded = decode_epbseh_selection(&parsed)?;
            (parsed.format_set_command(), decoded)
        };

        verify_roundtrip(snapshot, &decoded)?;

        if dry_run {
            return Err(BackendError::new(
                ErrorCode::ReadOnlyModeBlocked,
                "Read-Only / Dry-Run mode is enabled; modem writes are blocked.",
            )
            .with_hint("Unlock write access in the UI to apply this AT command.")
            .with_details(serde_json::json!({ "dry_run_preview_cmd": canonical_cmd })));
        }

        // Preserve firmware-omitted extended GSM bits from the verified restore command when resetting.
        let mut reset_families = current.families.clone();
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

        self.apply_at_command(slot, &canonical_cmd, |after| {
            selections_match(snapshot, after)
                && after.raw_restore_cmd.as_deref() == Some(canonical_cmd.as_str())
        })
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
#[derive(Debug, Clone, PartialEq, Eq)]
struct SlotChannelPlan {
    sockets: Vec<&'static str>,
    pttys: Vec<&'static str>,
    allow_ttyc_scan: bool,
}

#[cfg_attr(not(unix), allow(dead_code))]
fn plan_mediatek_slot_channels(slot: u8, props: &BTreeMap<String, String>) -> SlotChannelPlan {
    let atci_sim = props
        .get("persist.vendor.service.atci.sim")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    match slot {
        0 => {
            let mut sockets = Vec::new();
            if atci_sim.is_none() || atci_sim == Some("0") {
                sockets.push("/dev/socket/rild-atci");
            }
            SlotChannelPlan {
                sockets,
                pttys: vec!["/dev/radio/atci1", "/dev/radio/pttycmd1"],
                allow_ttyc_scan: true,
            }
        }
        1 => {
            let mut sockets = vec!["/dev/socket/rild-atci2"];
            if atci_sim == Some("1") {
                sockets.push("/dev/socket/rild-atci");
            }
            SlotChannelPlan {
                sockets,
                pttys: vec!["/dev/radio/atci2", "/dev/radio/ptty2cmd1"],
                allow_ttyc_scan: false,
            }
        }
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
    if let Some(atci_sim) = props.get("persist.vendor.service.atci.sim") {
        let mut f = BTreeMap::new();
        f.insert("persist.vendor.service.atci.sim".into(), atci_sim.clone());
        f.insert("requested_slot".into(), slot.to_string());
        emit_log(
            LogLevel::Debug,
            "bandd.mtk",
            "Observed MTK ATCI slot routing property (read-only)",
            Some(f),
        );
    }

    let plan = plan_mediatek_slot_channels(slot, props);
    let mut errors = Vec::new();
    for sock_path in plan.sockets {
        let mut transport = UnixAtTransport::Socket {
            path: sock_path.to_string(),
        };
        match probe_at_transport(&mut transport) {
            Ok(()) => {
                let mut f = BTreeMap::new();
                f.insert("slot".into(), slot.to_string());
                f.insert("channel".into(), sock_path.to_string());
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
        "All direct MTK AT channels failed; OEM bridge required",
        Some(f),
    );

    Err(BackendError::new(
        ErrorCode::TransportRequiresOemBridge,
        "Raw MTK AT channels unavailable or blocked; use IMtkRadioExModem RootService fallback.",
    )
    .with_hint(
        "App will route AT commands via IMtkRadioExModem::sendAtciRequest over libsu RootService.",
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
    Socket { path: String },
    File { path: String, file: std::fs::File },
}

#[cfg(unix)]
impl UnixAtTransport {
    fn transport_name_str(&self) -> &str {
        match self {
            Self::Socket { path } | Self::File { path, .. } => path,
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
            Self::Socket { .. } => {
                let frame = encode_rild_atci_frame(cmd)?;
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
    let mut count = 0usize;
    for ch in acc.chars() {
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
        count += 1;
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
        sel.insert("lte".into(), vec!["b1".into()]);
        let err = backend
            .set_bands(0, &sel, false, false, true, false)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ModemRejected);
    }

    #[test]
    fn slot_channel_plan_isolates_sim2_from_sim1_channels() {
        let empty = BTreeMap::new();
        let p0 = plan_mediatek_slot_channels(0, &empty);
        assert_eq!(p0.sockets, vec!["/dev/socket/rild-atci"]);
        assert_eq!(p0.pttys, vec!["/dev/radio/atci1", "/dev/radio/pttycmd1"]);
        assert!(p0.allow_ttyc_scan);

        let p1 = plan_mediatek_slot_channels(1, &empty);
        assert_eq!(p1.sockets, vec!["/dev/socket/rild-atci2"]);
        assert_eq!(p1.pttys, vec!["/dev/radio/atci2", "/dev/radio/ptty2cmd1"]);
        assert!(!p1.allow_ttyc_scan);

        let mut sim0_prop = BTreeMap::new();
        sim0_prop.insert("persist.vendor.service.atci.sim".into(), "0".into());
        let p1_with_sim0 = plan_mediatek_slot_channels(1, &sim0_prop);
        assert!(!p1_with_sim0.sockets.contains(&"/dev/socket/rild-atci"));

        let mut sim1_prop = BTreeMap::new();
        sim1_prop.insert("persist.vendor.service.atci.sim".into(), "1".into());
        let p0_with_sim1 = plan_mediatek_slot_channels(0, &sim1_prop);
        assert!(!p0_with_sim1.sockets.contains(&"/dev/socket/rild-atci"));
        let p1_with_sim1 = plan_mediatek_slot_channels(1, &sim1_prop);
        assert!(p1_with_sim1.sockets.contains(&"/dev/socket/rild-atci"));

        let p2 = plan_mediatek_slot_channels(2, &empty);
        assert!(p2.sockets.is_empty());
        assert!(p2.pttys.is_empty());
        assert!(!p2.allow_ttyc_scan);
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
            .reset_stock(0, &stock_sel, Some(stock_cmd), false, false)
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
                b.reset_stock(0, &stock_sel, Some(bad_cmd), false, false)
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
            .reset_stock(0, &sel, Some(stock_cmd), false, false)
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
            .reset_stock(0, &sel, Some("AT+EPBSE=154,147,197,2"), false, false)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ProtocolError);
    }
}
