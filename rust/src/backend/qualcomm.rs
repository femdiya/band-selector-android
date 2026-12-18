use std::collections::{BTreeMap, BTreeSet};

use crate::backend::{
    build_diagnostics_report, collect_live_rf_from_dumpsys, BackendError, ModemBackend,
};
use crate::catalog::{make_band_entry, rat_label};
use crate::protocol::{
    emit_log, BandEntry, BandSelection, BandsSnapshot, DiagnosticsReport, ErrorCode,
    LiveChannelBand, LiveRfResult, LogLevel, PersistenceKind, ProbeInfo, RatFamilyState,
};
use crate::safety::{read_selinux_context, validate_write, verify_roundtrip};

const QMI_SVC_DMS: u32 = 2;
const QMI_SVC_NAS: u32 = 3;

const QMI_DMS_GET_BAND_CAP: u16 = 0x0045;
const QMI_DMS_BIND_SUB: u16 = 0x0054;
const QMI_NAS_GET_RF_BAND_INFO: u16 = 0x0031;
const QMI_NAS_SET_SYS_SEL_PREF: u16 = 0x0033;
const QMI_NAS_GET_SYS_SEL_PREF: u16 = 0x0034;
const QMI_NAS_BIND_SUB: u16 = 0x0045;

const MODE_CDMA_1X: u16 = 0x0001;
const MODE_CDMA_EVDO: u16 = 0x0002;
const MODE_GSM: u16 = 0x0004;
const MODE_UMTS: u16 = 0x0008;
const MODE_LTE: u16 = 0x0010;
const MODE_TDSCDMA: u16 = 0x0020;
const MODE_NR5G: u16 = 0x0040;

/// Non-contiguous `libqmi` `QmiDmsBandCapability` / `NAS 0x12` bit mapping.
const QMI_GW_CDMA_BITS: &[(u8, &str, &str)] = &[
    (0, "cdma", "bc0"),
    (1, "cdma", "bc1"),
    (2, "cdma", "bc2"),
    (3, "cdma", "bc3"),
    (4, "cdma", "bc4"),
    (5, "cdma", "bc5"),
    (6, "cdma", "bc6"),
    (7, "gsm", "dcs_1800"),
    (8, "gsm", "egsm_900"),
    (9, "gsm", "pgsm_900"),
    (10, "cdma", "bc7"),
    (11, "cdma", "bc8"),
    (12, "cdma", "bc9"),
    (13, "cdma", "bc10"),
    (14, "cdma", "bc11"),
    (15, "cdma", "bc12"),
    (16, "gsm", "gsm_450"),
    (17, "gsm", "gsm_480"),
    (18, "gsm", "gsm_750"),
    (19, "gsm", "gsm_850"),
    (21, "gsm", "pcs_1900"),
    (22, "umts", "b1"),
    (23, "umts", "b2"),
    (24, "umts", "b3"),
    (25, "umts", "b4"),
    (26, "umts", "b5"),
    (27, "umts", "b6"),
    (28, "cdma", "bc13"),
    (29, "cdma", "bc14"),
    (30, "cdma", "bc15"),
    (31, "cdma", "bc16"),
    (48, "umts", "b7"),
    (49, "umts", "b8"),
    (50, "umts", "b9"),
    (60, "umts", "b11"),
    (61, "umts", "b19"),
];

const QMI_TDSCDMA_BITS: &[(u8, &str)] = &[(0, "b34"), (1, "b39"), (2, "b40")];

pub type QmiTlv = (u8, Vec<u8>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedQmiSdu {
    pub ctrl_flags: u8,
    pub txn_id: u16,
    pub msg_id: u16,
    pub tlvs: Vec<QmiTlv>,
}

pub trait QmiTransport: Send {
    fn transport_name(&self) -> &str;
    fn transact(
        &mut self,
        service_id: u32,
        msg_id: u16,
        tlvs: &[QmiTlv],
    ) -> Result<Vec<QmiTlv>, BackendError>;
}

#[cfg_attr(not(unix), allow(dead_code))]
pub fn encode_qmi_sdu(txn_id: u16, msg_id: u16, tlvs: &[QmiTlv]) -> Vec<u8> {
    let mut body = Vec::new();
    for (tag, val) in tlvs {
        body.push(*tag);
        let len = val.len() as u16;
        body.extend_from_slice(&len.to_le_bytes());
        body.extend_from_slice(val);
    }
    let mut sdu = Vec::with_capacity(7 + body.len());
    sdu.push(0x00); // QMI Request control flag
    sdu.extend_from_slice(&txn_id.to_le_bytes());
    sdu.extend_from_slice(&msg_id.to_le_bytes());
    sdu.extend_from_slice(&(body.len() as u16).to_le_bytes());
    sdu.extend_from_slice(&body);
    sdu
}

#[cfg_attr(not(unix), allow(dead_code))]
pub fn decode_qmi_sdu(bytes: &[u8]) -> Result<DecodedQmiSdu, BackendError> {
    if bytes.len() < 7 {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            format!("Truncated QMI SDU ({} bytes)", bytes.len()),
        ));
    }
    let ctrl_flags = bytes[0];
    let txn_id = u16::from_le_bytes([bytes[1], bytes[2]]);
    let msg_id = u16::from_le_bytes([bytes[3], bytes[4]]);
    let msg_len = u16::from_le_bytes([bytes[5], bytes[6]]) as usize;
    if bytes.len() < 7 + msg_len {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            "QMI SDU payload shorter than header length",
        ));
    }
    let payload = &bytes[7..7 + msg_len];
    let mut tlvs = Vec::new();
    let mut pos = 0usize;
    while pos + 3 <= payload.len() {
        let tag = payload[pos];
        let len = u16::from_le_bytes([payload[pos + 1], payload[pos + 2]]) as usize;
        pos += 3;
        if pos + len > payload.len() {
            return Err(BackendError::new(
                ErrorCode::ProtocolError,
                format!("Truncated QMI TLV 0x{tag:02X}"),
            ));
        }
        tlvs.push((tag, payload[pos..pos + len].to_vec()));
        pos += len;
    }

    if let Some((_, res_bytes)) = tlvs.iter().find(|(t, _)| *t == 0x02) {
        if res_bytes.len() >= 4 {
            let result = u16::from_le_bytes([res_bytes[0], res_bytes[1]]);
            let qmi_err = u16::from_le_bytes([res_bytes[2], res_bytes[3]]);
            if result != 0 {
                return Err(BackendError::new(
                    ErrorCode::ModemRejected,
                    format!("QMI error 0x{qmi_err:04X} on msg 0x{msg_id:04X}"),
                )
                .with_details(serde_json::json!({ "qmi_error": qmi_err, "msg_id": msg_id })));
            }
        }
    }

    Ok(DecodedQmiSdu {
        ctrl_flags,
        txn_id,
        msg_id,
        tlvs,
    })
}

pub fn decode_dms_capabilities(tlvs: &[(u8, Vec<u8>)]) -> Result<BandSelection, BackendError> {
    let mut sel = BandSelection::new();
    for (tag, val) in tlvs {
        match *tag {
            0x01 if val.len() >= 8 => {
                let mask = u64::from_le_bytes(val[..8].try_into().expect("8 bytes"));
                decode_gw_cdma_mask(mask, &mut sel);
            }
            0x10 if val.len() >= 8 => {
                let mask = u64::from_le_bytes(val[..8].try_into().expect("8 bytes"));
                let mut lte = decode_u64_band_words(&[mask], "b");
                merge_keys(&mut sel, "lte", &mut lte);
            }
            0x11 if val.len() >= 8 => {
                let mask = u64::from_le_bytes(val[..8].try_into().expect("8 bytes"));
                let tds = decode_tdscdma_mask(mask);
                if !tds.is_empty() {
                    sel.insert("tdscdma".into(), tds);
                }
            }
            0x12 => {
                let mut ext_lte = decode_u16_band_array(val, "b")?;
                merge_keys(&mut sel, "lte", &mut ext_lte);
            }
            0x13 => {
                let nr_sa = decode_u16_band_array(val, "n")?;
                let nr_nsa = nr_sa.clone();
                if !nr_sa.is_empty() {
                    sel.insert("nr_sa".into(), nr_sa);
                    sel.insert("nr_nsa".into(), nr_nsa);
                }
            }
            _ => {}
        }
    }
    Ok(sel)
}

pub fn decode_nas_sys_sel_pref(tlvs: &[(u8, Vec<u8>)]) -> Result<BandSelection, BackendError> {
    let mut sel = BandSelection::new();
    let mut mode_pref: Option<u16> = None;
    let mut nr_mode: Option<u8> = None;
    let mut has_ext_lte = false;
    for (tag, val) in tlvs {
        match *tag {
            0x11 => {
                if val.len() < 2 {
                    return Err(BackendError::new(
                        ErrorCode::ProtocolError,
                        format!(
                            "Truncated QMI NAS Mode Preference TLV 0x11 ({} bytes).",
                            val.len()
                        ),
                    ));
                }
                mode_pref = Some(u16::from_le_bytes([val[0], val[1]]));
            }
            0x2B => {
                if val.is_empty() || (val[0] & !0x03) != 0 {
                    return Err(BackendError::new(
                        ErrorCode::ProtocolError,
                        "Malformed QMI NAS NR5G Mode Preference TLV 0x2B.",
                    ));
                }
                nr_mode = Some(val[0]);
            }
            0x24 if val.len() >= 32 => {
                has_ext_lte = true;
            }
            _ => {}
        }
    }
    let mode_pref = mode_pref.ok_or_else(|| {
        BackendError::new(
            ErrorCode::ProtocolError,
            "Missing QMI NAS Mode Preference TLV (0x11).",
        )
    })?;
    let allows = |mask: u16| (mode_pref & mask) != 0;
    let allow_nr_sa = allows(MODE_NR5G) && nr_mode.is_none_or(|m| (m & 0x01) == 0);
    let allow_nr_nsa = allows(MODE_NR5G) && nr_mode.is_none_or(|m| (m & 0x02) == 0);
    for (tag, val) in tlvs {
        match *tag {
            0x12 if val.len() >= 8 => {
                let mask = u64::from_le_bytes(val[..8].try_into().expect("8 bytes"));
                decode_gw_cdma_mask_filtered(
                    mask,
                    allows(MODE_GSM),
                    allows(MODE_UMTS),
                    allows(MODE_CDMA_1X | MODE_CDMA_EVDO),
                    &mut sel,
                );
            }
            0x15 if !has_ext_lte && val.len() >= 8 && allows(MODE_LTE) => {
                let mask = u64::from_le_bytes(val[..8].try_into().expect("8 bytes"));
                let mut lte = decode_u64_band_words(&[mask], "b");
                merge_keys(&mut sel, "lte", &mut lte);
            }
            0x19 if val.len() >= 8 && allows(MODE_TDSCDMA) => {
                let mask = u64::from_le_bytes(val[..8].try_into().expect("8 bytes"));
                let tds = decode_tdscdma_mask(mask);
                if !tds.is_empty() {
                    sel.insert("tdscdma".into(), tds);
                }
            }
            0x24 if val.len() >= 32 && allows(MODE_LTE) => {
                let words = read_u64_words(val, 4);
                let mut ext = decode_u64_band_words(&words, "b");
                merge_keys(&mut sel, "lte", &mut ext);
            }
            0x2C if val.len() >= 64 && allow_nr_sa => {
                let words = read_u64_words(val, 8);
                let nr_sa = decode_u64_band_words(&words, "n");
                if !nr_sa.is_empty() {
                    sel.insert("nr_sa".into(), nr_sa);
                }
            }
            0x2D if val.len() >= 64 && allow_nr_nsa => {
                let words = read_u64_words(val, 8);
                let nr_nsa = decode_u64_band_words(&words, "n");
                if !nr_nsa.is_empty() {
                    sel.insert("nr_nsa".into(), nr_nsa);
                }
            }
            _ => {}
        }
    }
    Ok(sel)
}

pub fn encode_nas_set_sys_sel_pref(
    selection: &BandSelection,
    persistent: bool,
) -> Result<Vec<(u8, Vec<u8>)>, BackendError> {
    let mut tlvs: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut mode_pref: u16 = 0;

    let mut gw_cdma_mask: u64 = 0;
    for rat in ["gsm", "umts", "cdma"] {
        if let Some(keys) = selection.get(rat) {
            if !keys.is_empty() {
                match rat {
                    "gsm" => mode_pref |= MODE_GSM,
                    "umts" => mode_pref |= MODE_UMTS,
                    "cdma" => mode_pref |= MODE_CDMA_1X | MODE_CDMA_EVDO,
                    _ => {}
                }
                for k in keys {
                    let bit = QMI_GW_CDMA_BITS
                        .iter()
                        .find(|(_, r, key)| *r == rat && *key == k.as_str())
                        .map(|(b, _, _)| *b)
                        .ok_or_else(|| {
                            BackendError::new(
                                ErrorCode::UnsupportedBandRequested,
                                format!("Unknown QMI band '{rat}:{k}'"),
                            )
                        })?;
                    gw_cdma_mask |= 1u64 << bit;
                }
            }
        }
    }

    if let Some(lte_keys) = selection.get("lte") {
        if !lte_keys.is_empty() {
            mode_pref |= MODE_LTE;
            let words = encode_u64_band_words(lte_keys, "b", 4)?;
            tlvs.push((0x15, words[0].to_le_bytes().to_vec()));
            tlvs.push((0x24, write_u64_words(&words)));
        }
    }

    if let Some(tds_keys) = selection.get("tdscdma") {
        if !tds_keys.is_empty() {
            mode_pref |= MODE_TDSCDMA;
            let mut mask = 0u64;
            for k in tds_keys {
                let bit = QMI_TDSCDMA_BITS
                    .iter()
                    .find(|(_, key)| *key == k.as_str())
                    .map(|(b, _)| *b)
                    .ok_or_else(|| {
                        BackendError::new(
                            ErrorCode::UnsupportedBandRequested,
                            format!("Unknown QMI TD-SCDMA band '{k}'"),
                        )
                    })?;
                mask |= 1u64 << bit;
            }
            tlvs.push((0x19, mask.to_le_bytes().to_vec()));
        }
    }

    let sa_keys = selection.get("nr_sa").map(Vec::as_slice).unwrap_or(&[]);
    let nsa_keys = selection.get("nr_nsa").map(Vec::as_slice).unwrap_or(&[]);
    let nr_legacy = selection.get("nr").map(Vec::as_slice).unwrap_or(&[]);
    let has_sa = !sa_keys.is_empty() || !nr_legacy.is_empty();
    let has_nsa = !nsa_keys.is_empty() || !nr_legacy.is_empty();

    if has_sa || has_nsa {
        mode_pref |= MODE_NR5G;
        let nr_mode: u8 = match (has_sa, has_nsa) {
            (true, true) => 0x00,  // SA + NSA
            (false, true) => 0x01, // NSA only
            (true, false) => 0x02, // SA only
            (false, false) => unreachable!(),
        };
        tlvs.push((0x2E, vec![nr_mode]));
        if has_sa {
            let keys = if sa_keys.is_empty() {
                nr_legacy
            } else {
                sa_keys
            };
            let words = encode_u64_band_words(keys, "n", 8)?;
            tlvs.push((0x2F, write_u64_words(&words)));
        }
        if has_nsa {
            let keys = if nsa_keys.is_empty() {
                nr_legacy
            } else {
                nsa_keys
            };
            let words = encode_u64_band_words(keys, "n", 8)?;
            tlvs.push((0x30, write_u64_words(&words)));
        }
    }

    if gw_cdma_mask != 0 {
        tlvs.push((0x12, gw_cdma_mask.to_le_bytes().to_vec()));
    }
    tlvs.push((0x11, mode_pref.to_le_bytes().to_vec()));
    // Volatile default (0x00) prevents reboot lockouts unless explicit persistence is requested.
    tlvs.push((0x17, vec![if persistent { 0x01 } else { 0x00 }]));

    // Round-trip sanity check on reconstructed NAS 0x0034 view.
    let mut sim_tlvs: Vec<(u8, Vec<u8>)> = Vec::new();
    for (t, v) in &tlvs {
        match *t {
            0x2E => sim_tlvs.push((0x2B, v.clone())),
            0x2F => sim_tlvs.push((0x2C, v.clone())),
            0x30 => sim_tlvs.push((0x2D, v.clone())),
            other => sim_tlvs.push((other, v.clone())),
        }
    }
    let decoded = decode_nas_sys_sel_pref(&sim_tlvs)?;
    verify_roundtrip(selection, &decoded)?;

    Ok(tlvs)
}

pub fn decode_nas_rf_band_info(tlvs: &[(u8, Vec<u8>)]) -> Vec<LiveChannelBand> {
    let mut out = Vec::new();
    for (tag, val) in tlvs {
        if *tag == 0x01 && !val.is_empty() {
            let count = val[0] as usize;
            for idx in 0..count {
                let off = 1 + idx * 5;
                if off + 5 > val.len() {
                    break;
                }
                let radio_if = val[off];
                let band_code = u16::from_le_bytes([val[off + 1], val[off + 2]]);
                let arfcn = u16::from_le_bytes([val[off + 3], val[off + 4]]) as u32;
                if let Some((rat, key)) = map_qmi_rf_band(radio_if, band_code) {
                    let entry = make_band_entry(rat, &key, true, true);
                    out.push(LiveChannelBand {
                        rat: rat.to_string(),
                        band_key: key,
                        code: entry.code,
                        role: if out.is_empty() {
                            "primary".to_string()
                        } else {
                            "ca_secondary".to_string()
                        },
                        arfcn: Some(arfcn),
                        pci: None,
                        bandwidth_khz: None,
                        rsrp_dbm: None,
                        rsrq_db: None,
                        sinr_db: None,
                    });
                }
            }
        }
    }
    out
}

fn map_qmi_rf_band(radio_if: u8, active_band: u16) -> Option<(&'static str, String)> {
    match radio_if {
        0x04 => {
            let key = match active_band {
                40..=45 => format!("gsm_{}", 450 + (active_band - 40)),
                80..=89 => "egsm_900".to_string(),
                _ => return None,
            };
            Some(("gsm", key))
        }
        0x05 => {
            let num = active_band.checked_sub(79)?;
            Some(("umts", format!("b{num}")))
        }
        0x08 => {
            let num = active_band.checked_sub(119)?;
            Some(("lte", format!("b{num}")))
        }
        0x0C => {
            let num = active_band.checked_sub(249)?;
            Some(("nr", format!("n{num}")))
        }
        _ => None,
    }
}

fn decode_gw_cdma_mask(mask: u64, sel: &mut BandSelection) {
    decode_gw_cdma_mask_filtered(mask, true, true, true, sel);
}

fn decode_gw_cdma_mask_filtered(
    mask: u64,
    allow_gsm: bool,
    allow_umts: bool,
    allow_cdma: bool,
    sel: &mut BandSelection,
) {
    for &(bit, rat, key) in QMI_GW_CDMA_BITS {
        let allowed = match rat {
            "gsm" => allow_gsm,
            "umts" => allow_umts,
            "cdma" => allow_cdma,
            _ => false,
        };
        if allowed && (mask & (1u64 << bit)) != 0 {
            let list = sel.entry(rat.to_string()).or_default();
            if !list.iter().any(|k| k == key) {
                list.push(key.to_string());
            }
        }
    }
}

fn decode_tdscdma_mask(mask: u64) -> Vec<String> {
    let mut out = Vec::new();
    for &(bit, key) in QMI_TDSCDMA_BITS {
        if (mask & (1u64 << bit)) != 0 {
            out.push(key.to_string());
        }
    }
    out
}

fn decode_u16_band_array(val: &[u8], prefix: &str) -> Result<Vec<String>, BackendError> {
    if val.len() < 2 {
        return Ok(Vec::new());
    }
    let count = u16::from_le_bytes([val[0], val[1]]) as usize;
    let (start, items) = if val.len() == 2 + count * 2 {
        (2usize, count)
    } else {
        let count_u8 = val[0] as usize;
        if val.len() == 1 + count_u8 * 2 {
            (1usize, count_u8)
        } else {
            return Err(BackendError::new(
                ErrorCode::ProtocolError,
                format!("Invalid QMI u16 band array length ({} bytes)", val.len()),
            ));
        }
    };
    let mut out = Vec::with_capacity(items);
    for i in 0..items {
        let off = start + i * 2;
        let band_num = u16::from_le_bytes([val[off], val[off + 1]]);
        if band_num > 0 {
            out.push(format!("{prefix}{band_num}"));
        }
    }
    Ok(out)
}

fn decode_u64_band_words(words: &[u64], prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (w_idx, &w) in words.iter().enumerate() {
        for bit in 0..64usize {
            if (w & (1u64 << bit)) != 0 {
                let band_num = w_idx * 64 + bit + 1;
                out.push(format!("{prefix}{band_num}"));
            }
        }
    }
    out
}

fn encode_u64_band_words(
    keys: &[String],
    prefix: &str,
    word_count: usize,
) -> Result<Vec<u64>, BackendError> {
    let mut words = vec![0u64; word_count];
    for key in keys {
        let num_str = key.strip_prefix(prefix).ok_or_else(|| {
            BackendError::new(
                ErrorCode::UnsupportedBandRequested,
                format!("Invalid QMI band key '{key}'"),
            )
        })?;
        let num = num_str.parse::<usize>().map_err(|_| {
            BackendError::new(
                ErrorCode::UnsupportedBandRequested,
                format!("Invalid QMI band number '{key}'"),
            )
        })?;
        if num == 0 {
            return Err(BackendError::new(
                ErrorCode::UnsupportedBandRequested,
                "Band number 0 is invalid.",
            ));
        }
        let bit_idx = num - 1;
        let word_idx = bit_idx / 64;
        let bit = bit_idx % 64;
        if word_idx >= words.len() {
            return Err(BackendError::new(
                ErrorCode::UnsupportedBandRequested,
                format!("QMI band '{key}' exceeds mask width"),
            ));
        }
        words[word_idx] |= 1u64 << bit;
    }
    Ok(words)
}

fn read_u64_words(bytes: &[u8], count: usize) -> Vec<u64> {
    let mut words = Vec::with_capacity(count);
    for i in 0..count {
        let off = i * 8;
        if off + 8 <= bytes.len() {
            words.push(u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap()));
        }
    }
    words
}

fn write_u64_words(words: &[u64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 8);
    for w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

fn merge_keys(sel: &mut BandSelection, rat: &str, incoming: &mut Vec<String>) {
    let entry = sel.entry(rat.to_string()).or_default();
    for k in incoming.drain(..) {
        if !entry.iter().any(|e| e == &k) {
            entry.push(k);
        }
    }
}

pub struct QualcommBackend {
    props: BTreeMap<String, String>,
    transport: Option<Box<dyn QmiTransport>>,
}

impl QualcommBackend {
    pub fn new(props: BTreeMap<String, String>) -> Self {
        Self {
            props,
            transport: None,
        }
    }

    #[cfg(test)]
    pub fn with_transport(
        props: BTreeMap<String, String>,
        transport: Box<dyn QmiTransport>,
    ) -> Self {
        Self {
            props,
            transport: Some(transport),
        }
    }

    fn ensure_transport(&mut self) -> Result<&mut dyn QmiTransport, BackendError> {
        if self.transport.is_none() {
            self.transport = Some(open_qrtr_transport()?);
        }
        Ok(self.transport.as_deref_mut().expect("transport set"))
    }

    fn bind_slot(&mut self, slot: u8) -> Result<(), BackendError> {
        let mut f = BTreeMap::new();
        f.insert("slot".into(), slot.to_string());
        emit_log(
            LogLevel::Debug,
            "bandd.qmi",
            "Binding QMI NAS/DMS subscription slot",
            Some(f),
        );
        let t = self.ensure_transport()?;
        t.transact(QMI_SVC_NAS, QMI_NAS_BIND_SUB, &[(0x01, vec![slot])])
            .map_err(|mut e| {
                e.message = format!("Failed binding QMI NAS to slot {slot}: {}", e.message);
                e
            })?;
        t.transact(QMI_SVC_DMS, QMI_DMS_BIND_SUB, &[(0x01, vec![slot])])
            .map_err(|mut e| {
                e.message = format!("Failed binding QMI DMS to slot {slot}: {}", e.message);
                e
            })?;
        Ok(())
    }

    fn build_snapshot(
        slot: u8,
        tname: &str,
        supported: &BandSelection,
        enabled: &BandSelection,
    ) -> BandsSnapshot {
        let order = ["nr_sa", "nr_nsa", "lte", "umts", "tdscdma", "cdma", "gsm"];
        let mut families = Vec::new();
        for rat in order {
            let Some(sup) = supported.get(rat) else {
                continue;
            };
            if sup.is_empty() {
                continue;
            }
            let en: BTreeSet<&str> = enabled
                .get(rat)
                .map(|v| v.iter().map(String::as_str).collect())
                .unwrap_or_default();
            let bands: Vec<BandEntry> = sup
                .iter()
                .map(|k| make_band_entry(rat, k, true, en.contains(k.as_str())))
                .collect();
            families.push(RatFamilyState {
                rat: rat.to_string(),
                label: rat_label(rat).to_string(),
                bands,
            });
        }
        BandsSnapshot {
            backend: "qualcomm_qmi".to_string(),
            transport: tname.to_string(),
            persistence: PersistenceKind::VolatileDefault,
            slot,
            nr_split_supported: true,
            raw_restore_cmd: None,
            allowed_network_types: None,
            dry_run_preview_cmd: None,
            families,
        }
    }
}

impl ModemBackend for QualcommBackend {
    fn probe(&self) -> ProbeInfo {
        ProbeInfo {
            backend: "qualcomm_qmi".to_string(),
            soc_family: "Qualcomm Snapdragon".to_string(),
            tier: 1,
            transport: self
                .transport
                .as_ref()
                .map(|t| t.transport_name().to_string())
                .unwrap_or_else(|| "AF_QIPCRTR (QRTR -> QMI DMS/NAS)".to_string()),
            persistence: PersistenceKind::VolatileDefault,
            nr_split_supported: true,
            read_only_backend: false,
            selinux_context: read_selinux_context(),
            device_model: self.props.get("ro.product.model").cloned(),
            baseband_version: self.props.get("gsm.version.baseband").cloned(),
            fallback_target: None,
            sepolicy_hint: Some("allow su self qipcrtr_socket create_socket_perms".to_string()),
        }
    }

    fn get_bands(&mut self, slot: u8) -> Result<BandsSnapshot, BackendError> {
        self.bind_slot(slot)?;
        let t = self.ensure_transport()?;
        let tname = t.transport_name().to_string();
        let cap_tlvs = t.transact(QMI_SVC_DMS, QMI_DMS_GET_BAND_CAP, &[])?;
        let cur_tlvs = t.transact(QMI_SVC_NAS, QMI_NAS_GET_SYS_SEL_PREF, &[])?;
        let supported = decode_dms_capabilities(&cap_tlvs)?;
        let enabled = decode_nas_sys_sel_pref(&cur_tlvs)?;
        Ok(Self::build_snapshot(slot, &tname, &supported, &enabled))
    }

    fn set_bands(
        &mut self,
        slot: u8,
        selection: &BandSelection,
        persistent: bool,
        dry_run: bool,
        stock_snapshot_verified: bool,
        is_reset: bool,
    ) -> Result<BandsSnapshot, BackendError> {
        let current = self.get_bands(slot)?;
        let tlvs = encode_nas_set_sys_sel_pref(selection, persistent)?;
        if dry_run {
            return Err(BackendError::new(
                ErrorCode::ReadOnlyModeBlocked,
                "Read-Only / Dry-Run mode is enabled; modem writes are blocked.",
            )
            .with_details(serde_json::json!({
                "qmi_msg": "NAS 0x0033",
                "persistent": persistent,
                "tlv_count": tlvs.len(),
            })));
        }
        validate_write(
            selection,
            &current.families,
            false,
            stock_snapshot_verified,
            is_reset,
        )?;
        self.bind_slot(slot)?;
        let t = self.ensure_transport()?;
        t.transact(QMI_SVC_NAS, QMI_NAS_SET_SYS_SEL_PREF, &tlvs)?;
        self.get_bands(slot)
    }

    fn live_rf(&mut self, slot: u8) -> Result<LiveRfResult, BackendError> {
        if self.bind_slot(slot).is_ok() {
            if let Ok(t) = self.ensure_transport() {
                if let Ok(tlvs) = t.transact(QMI_SVC_NAS, QMI_NAS_GET_RF_BAND_INFO, &[]) {
                    let channels = decode_nas_rf_band_info(&tlvs);
                    if !channels.is_empty() {
                        let mut f = BTreeMap::new();
                        f.insert("slot".into(), slot.to_string());
                        f.insert("source".into(), "qmi_nas_0x0031".into());
                        f.insert("channels".into(), channels.len().to_string());
                        emit_log(
                            LogLevel::Debug,
                            "bandd.qmi",
                            "Live RF read from QMI NAS 0x0031",
                            Some(f),
                        );
                        return Ok(LiveRfResult {
                            slot,
                            source: "qmi_nas_0x0031".to_string(),
                            channels,
                        });
                    }
                }
            }
        }
        emit_log(
            LogLevel::Debug,
            "bandd.qmi",
            "QMI NAS 0x0031 returned no channels; falling back to dumpsys",
            None,
        );
        collect_live_rf_from_dumpsys(slot)
    }

    fn diagnostics(&mut self) -> Result<DiagnosticsReport, BackendError> {
        Ok(build_diagnostics_report(self.probe(), &self.props))
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
const AF_QIPCRTR_U16: u16 = 42;
#[cfg_attr(not(unix), allow(dead_code))]
const QRTR_TYPE_NEW_SERVER: u32 = 4;

#[cfg_attr(not(unix), allow(dead_code))]
fn qrtr_sender_matches(
    family: u16,
    node: u32,
    port: u32,
    expected_node: u32,
    expected_port: u32,
) -> bool {
    family == AF_QIPCRTR_U16 && node == expected_node && port == expected_port
}

#[cfg_attr(not(unix), allow(dead_code))]
fn qmi_response_matches_header(bytes: &[u8], expected_txn: u16, expected_msg: u16) -> bool {
    if bytes.len() < 7 {
        return false;
    }
    if (bytes[0] & 0x06) != 0x02 {
        return false;
    }
    let txn_id = u16::from_le_bytes([bytes[1], bytes[2]]);
    let msg_id = u16::from_le_bytes([bytes[3], bytes[4]]);
    txn_id == expected_txn && msg_id == expected_msg
}

#[cfg_attr(not(unix), allow(dead_code))]
fn parse_qrtr_new_server(bytes: &[u8], expected_svc: u32) -> Option<Option<(u32, u32)>> {
    if bytes.len() < 20 {
        return None;
    }
    let cmd = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if cmd != QRTR_TYPE_NEW_SERVER {
        return None;
    }
    let service = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let node = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    let port = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    if service == 0 && node == 0 && port == 0 {
        return Some(None);
    }
    if service != expected_svc {
        return None;
    }
    if node == 0 && port == 0 {
        return Some(None);
    }
    Some(Some((node, port)))
}

#[cfg(unix)]
fn poll_qrtr_readable(
    fd: libc::c_int,
    deadline: std::time::Instant,
    context: &str,
) -> Result<(), BackendError> {
    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            return Err(BackendError::new(
                ErrorCode::TransportError,
                format!("Timed out waiting for QRTR response on {context}"),
            ));
        }
        let rem_ms = deadline.duration_since(now).as_millis();
        let timeout_ms = rem_ms.clamp(1, i32::MAX as u128) as libc::c_int;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: pfd points to a valid single pollfd entry.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(crate::safety::classify_io_error(context, &err));
        }
        if rc == 0 {
            return Err(BackendError::new(
                ErrorCode::TransportError,
                format!("Timed out waiting for QRTR response on {context}"),
            ));
        }
        if (pfd.revents & libc::POLLIN) != 0 {
            return Ok(());
        }
        if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
            return Err(BackendError::new(
                ErrorCode::TransportError,
                format!(
                    "QRTR socket error/hangup on {context} (revents=0x{:x})",
                    pfd.revents
                ),
            ));
        }
    }
}

#[cfg(unix)]
fn open_qrtr_transport() -> Result<Box<dyn QmiTransport>, BackendError> {
    Ok(Box::new(QrtrSocketTransport::open()?))
}

#[cfg(not(unix))]
fn open_qrtr_transport() -> Result<Box<dyn QmiTransport>, BackendError> {
    Err(BackendError::new(
        ErrorCode::TransportError,
        "AF_QIPCRTR sockets are only available on Linux/Android.",
    ))
}

#[cfg(unix)]
struct QrtrSocketTransport {
    fd: libc::c_int,
    next_txn: u16,
    services: BTreeMap<u32, (u32, u32)>,
}

#[cfg(unix)]
#[repr(C)]
#[derive(Clone, Copy)]
struct SockaddrQrtr {
    sq_family: u16,
    sq_node: u32,
    sq_port: u32,
}

#[cfg(unix)]
impl QrtrSocketTransport {
    fn open() -> Result<Self, BackendError> {
        const AF_QIPCRTR: libc::c_int = AF_QIPCRTR_U16 as libc::c_int;
        const QRTR_PORT_CTRL: u32 = 0xfffffffe;
        const QRTR_TYPE_NEW_LOOKUP: u32 = 10;

        // SAFETY: creating a datagram socket and configuring a receive timeout via libc.
        let fd = unsafe { libc::socket(AF_QIPCRTR, libc::SOCK_DGRAM, 0) };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            return Err(crate::safety::classify_io_error("AF_QIPCRTR", &err));
        }

        let tv = libc::timeval {
            tv_sec: 3,
            tv_usec: 0,
        };
        // SAFETY: tv is valid stack memory matching timeval size.
        unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                (&tv as *const libc::timeval).cast(),
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            );
        }

        let mut transport = Self {
            fd,
            next_txn: 1,
            services: BTreeMap::new(),
        };

        let mut local_addr = SockaddrQrtr {
            sq_family: 0,
            sq_node: 0,
            sq_port: 0,
        };
        let mut local_len = std::mem::size_of::<SockaddrQrtr>() as libc::socklen_t;
        // SAFETY: local_addr is valid stack storage with matching local_len.
        if unsafe {
            libc::getsockname(
                fd,
                (&mut local_addr as *mut SockaddrQrtr).cast(),
                &mut local_len,
            )
        } < 0
            || (local_len as usize) < std::mem::size_of::<SockaddrQrtr>()
        {
            let err = std::io::Error::last_os_error();
            return Err(crate::safety::classify_io_error("AF_QIPCRTR", &err));
        }
        let local_node = local_addr.sq_node;

        for svc in [QMI_SVC_DMS, QMI_SVC_NAS] {
            let mut pkt = [0u8; 20];
            pkt[0..4].copy_from_slice(&QRTR_TYPE_NEW_LOOKUP.to_le_bytes());
            pkt[4..8].copy_from_slice(&svc.to_le_bytes());
            let ctrl = SockaddrQrtr {
                sq_family: AF_QIPCRTR_U16,
                sq_node: local_node,
                sq_port: QRTR_PORT_CTRL,
            };
            // SAFETY: ctrl points to a 12-byte SockaddrQrtr struct and pkt has 20 bytes.
            let sent = unsafe {
                libc::sendto(
                    fd,
                    pkt.as_ptr().cast(),
                    pkt.len(),
                    0,
                    (&ctrl as *const SockaddrQrtr).cast(),
                    std::mem::size_of::<SockaddrQrtr>() as libc::socklen_t,
                )
            };
            if sent < 0 {
                let err = std::io::Error::last_os_error();
                return Err(crate::safety::classify_io_error("QRTR_PORT_CTRL", &err));
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            let mut buf = [0u8; 64];
            loop {
                if poll_qrtr_readable(fd, deadline, "QRTR_PORT_CTRL").is_err() {
                    break;
                }
                let mut src = SockaddrQrtr {
                    sq_family: 0,
                    sq_node: 0,
                    sq_port: 0,
                };
                let mut src_len = std::mem::size_of::<SockaddrQrtr>() as libc::socklen_t;
                // SAFETY: buf and src are valid stack allocations matching their lengths.
                let n = unsafe {
                    libc::recvfrom(
                        fd,
                        buf.as_mut_ptr().cast(),
                        buf.len(),
                        0,
                        (&mut src as *mut SockaddrQrtr).cast(),
                        &mut src_len,
                    )
                };
                if n < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                if (src_len as usize) < std::mem::size_of::<SockaddrQrtr>()
                    || !qrtr_sender_matches(
                        src.sq_family,
                        src.sq_node,
                        src.sq_port,
                        local_node,
                        QRTR_PORT_CTRL,
                    )
                {
                    continue;
                }
                match parse_qrtr_new_server(&buf[..n as usize], svc) {
                    Some(Some((node, port))) => {
                        transport.services.insert(svc, (node, port));
                    }
                    Some(None) => break,
                    None => continue,
                }
            }
        }

        if !transport.services.contains_key(&QMI_SVC_NAS) {
            return Err(BackendError::new(
                ErrorCode::TransportError,
                "QRTR control port lookup found no QMI NAS service.",
            ));
        }
        let mut f = BTreeMap::new();
        f.insert("local_node".into(), local_node.to_string());
        if let Some((n, p)) = transport.services.get(&QMI_SVC_DMS) {
            f.insert("dms".into(), format!("{n}:{p}"));
        }
        if let Some((n, p)) = transport.services.get(&QMI_SVC_NAS) {
            f.insert("nas".into(), format!("{n}:{p}"));
        }
        emit_log(
            LogLevel::Debug,
            "bandd.qmi",
            "Opened QRTR socket and discovered QMI services",
            Some(f),
        );
        Ok(transport)
    }
}

#[cfg(unix)]
impl Drop for QrtrSocketTransport {
    fn drop(&mut self) {
        // SAFETY: fd was returned by libc::socket and is closed once on Drop.
        unsafe {
            libc::close(self.fd);
        }
    }
}

#[cfg(unix)]
impl QmiTransport for QrtrSocketTransport {
    fn transport_name(&self) -> &str {
        "AF_QIPCRTR (QRTR)"
    }

    fn transact(
        &mut self,
        service_id: u32,
        msg_id: u16,
        tlvs: &[(u8, Vec<u8>)],
    ) -> Result<Vec<(u8, Vec<u8>)>, BackendError> {
        let &(node, port) = self.services.get(&service_id).ok_or_else(|| {
            BackendError::new(
                ErrorCode::TransportError,
                format!("QMI service {service_id} not registered on QRTR"),
            )
        })?;
        let txn = self.next_txn;
        self.next_txn = self.next_txn.wrapping_add(1).max(1);
        let sdu = encode_qmi_sdu(txn, msg_id, tlvs);
        let addr = SockaddrQrtr {
            sq_family: 42,
            sq_node: node,
            sq_port: port,
        };
        // SAFETY: addr and sdu pointers are valid for the duration of sendto.
        let sent = unsafe {
            libc::sendto(
                self.fd,
                sdu.as_ptr().cast(),
                sdu.len(),
                0,
                (&addr as *const SockaddrQrtr).cast(),
                std::mem::size_of::<SockaddrQrtr>() as libc::socklen_t,
            )
        };
        if sent < 0 {
            let err = std::io::Error::last_os_error();
            return Err(crate::safety::classify_io_error("AF_QIPCRTR", &err));
        }

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut buf = [0u8; 4096];
        loop {
            poll_qrtr_readable(self.fd, deadline, "AF_QIPCRTR")?;
            let mut src = SockaddrQrtr {
                sq_family: 0,
                sq_node: 0,
                sq_port: 0,
            };
            let mut src_len = std::mem::size_of::<SockaddrQrtr>() as libc::socklen_t;
            // SAFETY: buf and src are valid stack allocations matching their lengths.
            let n = unsafe {
                libc::recvfrom(
                    self.fd,
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    0,
                    (&mut src as *mut SockaddrQrtr).cast(),
                    &mut src_len,
                )
            };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(crate::safety::classify_io_error("AF_QIPCRTR", &err));
            }
            if (src_len as usize) < std::mem::size_of::<SockaddrQrtr>()
                || !qrtr_sender_matches(src.sq_family, src.sq_node, src.sq_port, node, port)
            {
                continue;
            }
            let packet = &buf[..n as usize];
            if !qmi_response_matches_header(packet, txn, msg_id) {
                continue;
            }
            let decoded = decode_qmi_sdu(packet)?;
            let mut f = BTreeMap::new();
            f.insert("svc".into(), service_id.to_string());
            f.insert("msg_id".into(), format!("0x{msg_id:04X}"));
            f.insert("tx_tlvs".into(), tlvs.len().to_string());
            f.insert("rx_tlvs".into(), decoded.tlvs.len().to_string());
            emit_log(
                LogLevel::Debug,
                "bandd.qmi",
                "QMI transaction completed",
                Some(f),
            );
            return Ok(decoded.tlvs);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_dms_capabilities_with_non_contiguous_gw_and_u16_nr_arrays() {
        // GW mask: bit 7 (DCS1800), bit 8 (EGSM900), bit 9 (PGSM900), bit 22 (UMTS B1), bit 49 (UMTS B8), bit 0 (CDMA BC0)
        let gw_mask: u64 =
            (1u64 << 0) | (1u64 << 7) | (1u64 << 8) | (1u64 << 9) | (1u64 << 22) | (1u64 << 49);
        // Ext LTE u16 array: count=2, B66, B71
        let mut ext_lte = Vec::new();
        ext_lte.extend_from_slice(&2u16.to_le_bytes());
        ext_lte.extend_from_slice(&66u16.to_le_bytes());
        ext_lte.extend_from_slice(&71u16.to_le_bytes());
        // NR5G u16 array: count=2, n1, n78
        let mut nr = Vec::new();
        nr.extend_from_slice(&2u16.to_le_bytes());
        nr.extend_from_slice(&1u16.to_le_bytes());
        nr.extend_from_slice(&78u16.to_le_bytes());

        let tlvs = vec![
            (0x01, gw_mask.to_le_bytes().to_vec()),
            (0x10, ((1u64 << 2) | (1u64 << 6)).to_le_bytes().to_vec()), // LTE B3, B7
            (0x12, ext_lte),
            (0x13, nr),
        ];

        let decoded = decode_dms_capabilities(&tlvs).expect("valid capabilities");
        assert_eq!(
            decoded.get("gsm").unwrap(),
            &vec!["dcs_1800", "egsm_900", "pgsm_900"]
        );
        assert_eq!(decoded.get("umts").unwrap(), &vec!["b1", "b8"]);
        assert_eq!(decoded.get("cdma").unwrap(), &vec!["bc0"]);
        assert_eq!(decoded.get("lte").unwrap(), &vec!["b3", "b7", "b66", "b71"]);
        assert_eq!(decoded.get("nr_sa").unwrap(), &vec!["n1", "n78"]);
        assert_eq!(decoded.get("nr_nsa").unwrap(), &vec!["n1", "n78"]);
    }

    #[test]
    fn encodes_nas_0x0033_omitting_deselected_rats_and_volatile_default() {
        let mut sel = BandSelection::new();
        sel.insert("lte".into(), vec!["b3".into(), "b71".into()]);
        sel.insert("nr_sa".into(), vec!["n78".into()]);

        let tlvs = encode_nas_set_sys_sel_pref(&sel, false).expect("valid nas encode");
        // GSM/UMTS/CDMA/TD-SCDMA/NR-NSA omitted; only LTE, NR-SA, mode_pref, NR mode, change_duration
        assert!(!tlvs.iter().any(|(t, _)| *t == 0x12));
        assert!(!tlvs.iter().any(|(t, _)| *t == 0x19));
        assert!(!tlvs.iter().any(|(t, _)| *t == 0x30));

        let (_, dur) = tlvs.iter().find(|(t, _)| *t == 0x17).unwrap();
        assert_eq!(dur, &vec![0x00]); // volatile default

        let (_, nr_mode) = tlvs.iter().find(|(t, _)| *t == 0x2E).unwrap();
        assert_eq!(nr_mode, &vec![0x02]); // SA only

        let (_, mode_pref) = tlvs.iter().find(|(t, _)| *t == 0x11).unwrap();
        let mode_val = u16::from_le_bytes([mode_pref[0], mode_pref[1]]);
        assert_eq!(mode_val, MODE_LTE | MODE_NR5G);
    }

    struct FakeQmi;

    impl QmiTransport for FakeQmi {
        fn transport_name(&self) -> &str {
            "fake_qrtr"
        }

        fn transact(
            &mut self,
            service_id: u32,
            msg_id: u16,
            _tlvs: &[QmiTlv],
        ) -> Result<Vec<QmiTlv>, BackendError> {
            match (service_id, msg_id) {
                (QMI_SVC_DMS, QMI_DMS_GET_BAND_CAP) => Ok(vec![
                    (0x01, (1u64 << 22).to_le_bytes().to_vec()),
                    (0x10, (1u64 << 2).to_le_bytes().to_vec()),
                ]),
                (QMI_SVC_NAS, QMI_NAS_GET_SYS_SEL_PREF) => Ok(vec![
                    (0x11, (MODE_UMTS | MODE_LTE).to_le_bytes().to_vec()),
                    (0x12, (1u64 << 22).to_le_bytes().to_vec()),
                    (0x15, (1u64 << 2).to_le_bytes().to_vec()),
                ]),
                (QMI_SVC_NAS, QMI_NAS_GET_RF_BAND_INFO) => {
                    let mut rf = vec![1u8, 0x08];
                    rf.extend_from_slice(&122u16.to_le_bytes()); // LTE B3
                    rf.extend_from_slice(&1300u16.to_le_bytes());
                    Ok(vec![(0x01, rf)])
                }
                _ => Ok(vec![(0x02, vec![0, 0, 0, 0])]),
            }
        }
    }

    #[test]
    fn qmi_sdu_roundtrip_and_backend_queries() {
        let sdu = encode_qmi_sdu(9, QMI_NAS_SET_SYS_SEL_PREF, &[(0x17, vec![0x00])]);
        let decoded = decode_qmi_sdu(&sdu).expect("valid sdu");
        assert_eq!(decoded.txn_id, 9);
        assert_eq!(decoded.msg_id, QMI_NAS_SET_SYS_SEL_PREF);
        assert_eq!(decoded.tlvs, vec![(0x17, vec![0x00])]);

        let mut qcom = QualcommBackend::with_transport(BTreeMap::new(), Box::new(FakeQmi));
        let snap = qcom.get_bands(0).expect("bands");
        assert_eq!(snap.families.len(), 2);
        let rf = qcom.live_rf(0).expect("live rf");
        assert_eq!(rf.channels[0].band_key, "b3");
    }

    #[test]
    fn decode_nas_respects_mode_pref_and_nr_mode_bitmask() {
        // GW mask has GSM DCS1800 (bit 7), UMTS B1 (bit 22), CDMA BC0 (bit 0)
        let gw_mask: u64 = (1u64 << 0) | (1u64 << 7) | (1u64 << 22);
        let nr_words = write_u64_words(&[1u64, 0, 0, 0, 0, 0, 0, 0]);
        let tlvs = vec![
            (0x11, (MODE_UMTS | MODE_LTE).to_le_bytes().to_vec()),
            (0x12, gw_mask.to_le_bytes().to_vec()),
            (0x15, (1u64 << 2).to_le_bytes().to_vec()),
            (0x19, 1u64.to_le_bytes().to_vec()),
            (0x2B, vec![0x03]),
            (0x2C, nr_words.clone()),
            (0x2D, nr_words),
        ];
        let decoded = decode_nas_sys_sel_pref(&tlvs).expect("valid nas tlvs");
        assert!(!decoded.contains_key("gsm"));
        assert!(!decoded.contains_key("cdma"));
        assert!(!decoded.contains_key("tdscdma"));
        assert!(!decoded.contains_key("nr_sa"));
        assert!(!decoded.contains_key("nr_nsa"));
        assert_eq!(decoded.get("umts").unwrap(), &vec!["b1"]);
        assert_eq!(decoded.get("lte").unwrap(), &vec!["b3"]);

        // Missing or truncated TLV 0x11 must fail closed instead of enabling stale band masks.
        let missing_mode_pref = vec![
            (0x12, (1u64 << 7).to_le_bytes().to_vec()),
            (0x15, (1u64 << 2).to_le_bytes().to_vec()),
        ];
        assert_eq!(
            decode_nas_sys_sel_pref(&missing_mode_pref)
                .unwrap_err()
                .code,
            ErrorCode::ProtocolError
        );
        let truncated_mode_pref = vec![
            (0x11, vec![0x10]),
            (0x15, (1u64 << 2).to_le_bytes().to_vec()),
        ];
        assert_eq!(
            decode_nas_sys_sel_pref(&truncated_mode_pref)
                .unwrap_err()
                .code,
            ErrorCode::ProtocolError
        );

        // Malformed or unknown bits in TLV 0x2B must fail closed.
        for bad_nr_mode in [vec![], vec![0x04]] {
            let bad_tlvs = vec![(0x11, MODE_LTE.to_le_bytes().to_vec()), (0x2B, bad_nr_mode)];
            assert_eq!(
                decode_nas_sys_sel_pref(&bad_tlvs).unwrap_err().code,
                ErrorCode::ProtocolError
            );
        }
    }

    #[test]
    fn disabled_gsm_stays_disabled_across_decode_and_lte_reencode() {
        let tlvs = vec![
            (0x11, MODE_LTE.to_le_bytes().to_vec()),
            (0x12, ((1u64 << 7) | (1u64 << 8)).to_le_bytes().to_vec()),
            (0x15, (1u64 << 2).to_le_bytes().to_vec()),
        ];
        let decoded = decode_nas_sys_sel_pref(&tlvs).expect("decoded");
        assert!(!decoded.contains_key("gsm"));
        assert_eq!(decoded.get("lte").unwrap(), &vec!["b3"]);

        let encoded = encode_nas_set_sys_sel_pref(&decoded, false).expect("encoded");
        let (_, mode_pref) = encoded.iter().find(|(t, _)| *t == 0x11).unwrap();
        let mode_val = u16::from_le_bytes([mode_pref[0], mode_pref[1]]);
        assert_eq!(mode_val & MODE_GSM, 0);
        assert!(!encoded.iter().any(|(t, _)| *t == 0x12));
    }

    #[test]
    fn extended_lte_0x24_overrides_stale_legacy_0x15_regardless_of_order() {
        let ext_words = write_u64_words(&[1u64 << 2, 0, 0, 0]); // only B3
        let legacy_mask = ((1u64 << 0) | (1u64 << 2)).to_le_bytes().to_vec(); // stale B1 + B3
        let mode = (0x11, MODE_LTE.to_le_bytes().to_vec());

        let order_a = vec![
            mode.clone(),
            (0x15, legacy_mask.clone()),
            (0x24, ext_words.clone()),
        ];
        let order_b = vec![mode, (0x24, ext_words), (0x15, legacy_mask)];

        for tlvs in [order_a, order_b] {
            let decoded = decode_nas_sys_sel_pref(&tlvs).expect("decoded");
            assert_eq!(decoded.get("lte").unwrap(), &vec!["b3"]);
        }
    }

    struct FailingBindQmi {
        fail_svc: u32,
    }

    impl QmiTransport for FailingBindQmi {
        fn transport_name(&self) -> &str {
            "failing_bind_qrtr"
        }

        fn transact(
            &mut self,
            service_id: u32,
            msg_id: u16,
            _tlvs: &[QmiTlv],
        ) -> Result<Vec<QmiTlv>, BackendError> {
            if ((service_id == QMI_SVC_NAS && msg_id == QMI_NAS_BIND_SUB)
                || (service_id == QMI_SVC_DMS && msg_id == QMI_DMS_BIND_SUB))
                && service_id == self.fail_svc
            {
                return Err(BackendError::new(
                    ErrorCode::ModemRejected,
                    "QMI error 0x0047",
                ));
            }
            Ok(vec![(0x02, vec![0, 0, 0, 0])])
        }
    }

    #[test]
    fn bind_slot_propagates_nas_and_dms_errors_including_slot_0() {
        for fail_svc in [QMI_SVC_NAS, QMI_SVC_DMS] {
            let mut qcom = QualcommBackend::with_transport(
                BTreeMap::new(),
                Box::new(FailingBindQmi { fail_svc }),
            );
            let err = qcom.get_bands(0).unwrap_err();
            assert_eq!(err.code, ErrorCode::ModemRejected);
            assert!(err.message.contains("slot 0"));

            let mut sel = BandSelection::new();
            sel.insert("lte".into(), vec!["b3".into()]);
            let write_err = qcom
                .set_bands(0, &sel, false, false, true, false)
                .unwrap_err();
            assert_eq!(write_err.code, ErrorCode::ModemRejected);
        }
    }

    #[test]
    fn qrtr_validation_helpers_reject_spoofed_senders_and_non_response_sdus() {
        assert!(qrtr_sender_matches(42, 1, 100, 1, 100));
        assert!(!qrtr_sender_matches(2, 1, 100, 1, 100));
        assert!(!qrtr_sender_matches(42, 2, 100, 1, 100));
        assert!(!qrtr_sender_matches(42, 1, 101, 1, 100));

        let mut resp = encode_qmi_sdu(7, QMI_NAS_GET_SYS_SEL_PREF, &[]);
        resp[0] = 0x02; // QMI Response
        assert!(qmi_response_matches_header(
            &resp,
            7,
            QMI_NAS_GET_SYS_SEL_PREF
        ));
        assert!(!qmi_response_matches_header(
            &resp,
            8,
            QMI_NAS_GET_SYS_SEL_PREF
        ));
        assert!(!qmi_response_matches_header(&resp, 7, QMI_DMS_GET_BAND_CAP));
        assert!(!qmi_response_matches_header(
            &resp[..6],
            7,
            QMI_NAS_GET_SYS_SEL_PREF
        ));

        resp[0] = 0x00; // Request
        assert!(!qmi_response_matches_header(
            &resp,
            7,
            QMI_NAS_GET_SYS_SEL_PREF
        ));
        resp[0] = 0x04; // Indication
        assert!(!qmi_response_matches_header(
            &resp,
            7,
            QMI_NAS_GET_SYS_SEL_PREF
        ));

        let mut pkt = [0u8; 20];
        pkt[0..4].copy_from_slice(&4u32.to_le_bytes());
        pkt[4..8].copy_from_slice(&QMI_SVC_NAS.to_le_bytes());
        pkt[12..16].copy_from_slice(&1u32.to_le_bytes());
        pkt[16..20].copy_from_slice(&500u32.to_le_bytes());
        assert_eq!(
            parse_qrtr_new_server(&pkt, QMI_SVC_NAS),
            Some(Some((1, 500)))
        );
        assert_eq!(parse_qrtr_new_server(&pkt, QMI_SVC_DMS), None);

        pkt[0..4].copy_from_slice(&5u32.to_le_bytes()); // DEL_SERVER
        assert_eq!(parse_qrtr_new_server(&pkt, QMI_SVC_NAS), None);

        let mut term = [0u8; 20];
        term[0..4].copy_from_slice(&4u32.to_le_bytes());
        assert_eq!(parse_qrtr_new_server(&term, QMI_SVC_NAS), Some(None));
    }
}
