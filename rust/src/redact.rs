/// Context-aware PII redactor for IMEI, IMSI, ICCID, MSISDN, and serial numbers.
///
/// Preserves timestamps, Unix epochs, ARFCNs, 5-6 digit MCC/MNC codes,
/// Android versions, and kernel versions.
const PRESERVED_VERSION_KEYS: &[&str] = &[
    "ro.build.version.security_patch",
    "ro.build.version.incremental",
    "ro.build.version.release",
    "ro.build.version.sdk",
    "android_version",
    "kernel_version",
    "os_version",
    "android",
    "kernel",
];

pub fn redact_text(input: &str) -> String {
    let mut out_lines = Vec::new();
    for line in input.lines() {
        out_lines.push(redact_line(line));
    }
    let mut result = out_lines.join("\n");
    if input.ends_with('\n') {
        result.push('\n');
    }
    result
}

fn redact_line(line: &str) -> String {
    let upper = line.to_ascii_uppercase();
    for tag in ["+CGSN:", "+CIMI:", "+ICCID:", "+CNUM:"] {
        if let Some(pos) = upper.find(tag) {
            let prefix = &line[..pos + tag.len()];
            return format!("{prefix} [REDACTED_MODEM_ID]");
        }
    }

    let (shielded, saved) = shield_preserved_spans(line);
    let mut stage = redact_key_values(&shielded);
    stage = redact_standalone_tokens(&stage);
    restore_preserved_spans(stage, &saved)
}

fn shield_preserved_spans(line: &str) -> (String, Vec<String>) {
    let bytes = line.as_bytes();
    let lower = line.to_ascii_lowercase();
    let mut out = String::with_capacity(line.len());
    let mut saved = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let mut matched_end: Option<usize> = None;
        for key in PRESERVED_VERSION_KEYS {
            if lower[i..].starts_with(key) {
                let prev_ok =
                    i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_');
                let after_key = i + key.len();
                if prev_ok
                    && after_key < bytes.len()
                    && (bytes[after_key] == b'=' || bytes[after_key] == b':')
                {
                    let mut p = after_key + 1;
                    while p < bytes.len() && (bytes[p] == b' ' || bytes[p] == b'\t') {
                        p += 1;
                    }
                    if p < bytes.len() && (bytes[p] == b'"' || bytes[p] == b'\'') {
                        let quote = bytes[p];
                        p += 1;
                        while p < bytes.len() {
                            if bytes[p] == b'\\' && p + 1 < bytes.len() {
                                p += 2;
                                continue;
                            }
                            if bytes[p] == quote {
                                p += 1;
                                break;
                            }
                            p += 1;
                        }
                    } else {
                        while p < bytes.len() && !bytes[p].is_ascii_whitespace() {
                            p += 1;
                        }
                    }
                    matched_end = Some(p);
                    break;
                }
            }
        }
        if let Some(end) = matched_end {
            let idx = saved.len();
            saved.push(line[i..end].to_string());
            out.push_str(&format!("\x1EPRESERVED_{idx}\x1F"));
            i = end;
        } else {
            let ch = line[i..].chars().next().expect("valid char boundary");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    (out, saved)
}

fn restore_preserved_spans(mut text: String, saved: &[String]) -> String {
    for (idx, span) in saved.iter().enumerate() {
        let token = format!("\x1EPRESERVED_{idx}\x1F");
        text = text.replace(&token, span);
    }
    text
}

fn redact_key_values(line: &str) -> String {
    const SENSITIVE_KEYS: &[&str] = &[
        "ro.boot.serialno",
        "ro.serialno",
        "serialno",
        "subscriber_id",
        "line1number",
        "phonenumber",
        "android_id",
        "androidid",
        "device_id",
        "deviceid",
        "wifi_mac",
        "bt_mac",
        "cell_id",
        "cellid",
        "msisdn",
        "iccid",
        "serial",
        "bssid",
        "phone",
        "imei",
        "imsi",
        "meid",
        "ipv4",
        "ipv6",
        "inet",
        "esn",
        "mac",
        "tac",
        "lac",
        "cid",
        "eci",
        "nci",
        "cgi",
        "ip",
    ];
    let mut out = line.to_string();
    let lower = out.to_ascii_lowercase();

    for key in SENSITIVE_KEYS {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(key) {
            let idx = search_from + rel;
            let prev_ok = idx == 0
                || !out.as_bytes()[idx - 1].is_ascii_alphanumeric()
                    && out.as_bytes()[idx - 1] != b'_';
            let after_key = idx + key.len();
            if !prev_ok || after_key >= out.len() {
                search_from = after_key;
                continue;
            }
            let bytes = out.as_bytes();
            let mut p = after_key;
            while p < bytes.len() && (bytes[p] == b' ' || bytes[p] == b'\t') {
                p += 1;
            }
            if p >= bytes.len() || (bytes[p] != b'=' && bytes[p] != b':') {
                search_from = after_key;
                continue;
            }
            p += 1;
            while p < bytes.len()
                && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'"' || bytes[p] == b'\'')
            {
                p += 1;
            }
            let val_start = p;
            while p < bytes.len()
                && (bytes[p].is_ascii_alphanumeric()
                    || bytes[p] == b'+'
                    || bytes[p] == b'-'
                    || bytes[p] == b'.'
                    || bytes[p] == b':'
                    || bytes[p] == b'_')
            {
                p += 1;
            }
            while p > val_start && (bytes[p - 1] == b'.' || bytes[p - 1] == b':') {
                p -= 1;
            }
            if p > val_start && !out[val_start..p].starts_with("[REDACTED") {
                let tag_key = key.replace('.', "_").to_ascii_uppercase();
                let tag = format!("[REDACTED_{tag_key}]");
                out.replace_range(val_start..p, &tag);
                return redact_key_values(&out);
            }
            search_from = after_key;
        }
    }
    out
}

fn is_mac_at(bytes: &[u8], i: usize) -> bool {
    if i + 17 > bytes.len() {
        return false;
    }
    if i > 0
        && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b':')
    {
        return false;
    }
    if i + 17 < bytes.len()
        && (bytes[i + 17].is_ascii_alphanumeric() || bytes[i + 17] == b'_' || bytes[i + 17] == b':')
    {
        return false;
    }
    for pos in 0..17 {
        if pos % 3 == 2 {
            if bytes[i + pos] != b':' {
                return false;
            }
        } else if !bytes[i + pos].is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn redact_standalone_tokens(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if is_mac_at(bytes, i) {
            out.push_str("[REDACTED_MAC]");
            i += 17;
            continue;
        }
        if bytes[i].is_ascii_digit() {
            let prev_word = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let next_word =
                j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_');
            let token = &line[i..j];
            if !prev_word && !next_word {
                if token.starts_with("89") && (18..=22).contains(&token.len()) {
                    out.push_str("[REDACTED_ICCID]");
                    i = j;
                    continue;
                }
                if token.len() == 15 && luhn_valid(token) {
                    out.push_str("[REDACTED_IMEI]");
                    i = j;
                    continue;
                }
            }
            out.push_str(token);
            i = j;
        } else {
            let ch = line[i..].chars().next().expect("valid char boundary");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

pub fn luhn_valid(digits: &str) -> bool {
    if digits.len() < 2 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for b in digits.bytes().rev() {
        let mut d = (b - b'0') as u32;
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    sum.is_multiple_of(10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_luhn_imei_iccid_and_at_responses_preserving_timestamps_and_mccmnc() {
        let sample = concat!(
            "2026-12-17T15:30:01.124Z INFO mcc=262 mnc=01 arfcn=633984\n",
            "+CGSN: 490154203237518\n",
            "imei=490154203237518 imsi=\"262011234567890\" iccid: 89490200001234567890\n",
            "token 490154203237518 and epoch 1735689600123 and iccid2 89490200001234567890\n",
        );
        let redacted = redact_text(sample);
        assert!(redacted.contains("2026-12-17T15:30:01.124Z"));
        assert!(redacted.contains("mcc=262 mnc=01 arfcn=633984"));
        assert!(redacted.contains("1735689600123"));
        assert!(!redacted.contains("490154203237518"));
        assert!(!redacted.contains("262011234567890"));
        assert!(!redacted.contains("89490200001234567890"));
        assert!(redacted.contains("+CGSN: [REDACTED_MODEM_ID]"));
        assert!(redacted.contains("[REDACTED_IMEI]"));
        assert!(redacted.contains("[REDACTED_ICCID]"));
    }

    #[test]
    fn luhn_check_distinguishes_valid_vs_invalid_15_digit_numbers() {
        assert!(luhn_valid("490154203237518"));
        assert!(!luhn_valid("490154203237519"));
    }

    #[test]
    fn redacts_extended_identifiers_macs_and_geolocating_cell_ids_preserving_rf_and_versions() {
        let sample = concat!(
            "android_id=9f8e7d6c5b4a3210 ro.serialno=ABCD123456 ip=192.168.1.42 ",
            "bssid=aa:bb:cc:dd:ee:ff peer=12:34:56:78:9A:BC ",
            "tac=12345 cid=98765432 eci=268435455 nci=123456789012 ",
            "pci=42 rsrp=-89 rsrq=-11 sinr=18 bw=100000 mcc=262 mnc=01 ",
            "android=15 kernel=6.1.75-android14-11-g1a2b3c\n",
        );
        let redacted = redact_text(sample);
        assert!(!redacted.contains("9f8e7d6c5b4a3210"));
        assert!(!redacted.contains("ABCD123456"));
        assert!(!redacted.contains("192.168.1.42"));
        assert!(!redacted.contains("aa:bb:cc:dd:ee:ff"));
        assert!(!redacted.contains("12:34:56:78:9A:BC"));
        assert!(!redacted.contains("12345"));
        assert!(!redacted.contains("98765432"));
        assert!(!redacted.contains("268435455"));
        assert!(!redacted.contains("123456789012"));
        assert!(redacted.contains("[REDACTED_MAC]"));
        assert!(redacted.contains("[REDACTED_IP]"));
        assert!(redacted.contains("pci=42 rsrp=-89 rsrq=-11 sinr=18 bw=100000 mcc=262 mnc=01"));
        assert!(redacted.contains("android=15 kernel=6.1.75-android14-11-g1a2b3c"));
    }

    #[test]
    fn never_redacts_android_version_or_kernel_version() {
        let sample = concat!(
            "android=\"15 (API 35)\" android_version=15 ro.build.version.release=15 ",
            "kernel=\"Linux version 6.1.75-android14-11-g1a2b3c4d5e (build-user@build-host) ",
            "(Android (10087095, +pgo, +bolt, +lto) clang version 17.0.2) #1 SMP PREEMPT Thu Jan 1 00:00:00 UTC 2026\" ",
            "kernel_version=6.1.75-android14-11-g1a2b3c4d5e",
        );
        assert_eq!(redact_text(sample), sample);
    }
}
