/// Context-aware PII redactor for IMEI, IMSI, ICCID, MSISDN, and serial numbers.
///
/// Preserves timestamps, Unix epochs, ARFCNs, and 5-6 digit MCC/MNC codes.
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

    let mut stage = redact_key_values(line);
    stage = redact_standalone_tokens(&stage);
    stage
}

fn redact_key_values(line: &str) -> String {
    const SENSITIVE_KEYS: &[&str] = &["imei", "imsi", "iccid", "msisdn", "serial", "meid", "esn"];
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
                && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'+' || bytes[p] == b'-')
            {
                p += 1;
            }
            if p > val_start && !out[val_start..p].starts_with("[REDACTED") {
                let tag = format!("[REDACTED_{}]", key.to_ascii_uppercase());
                out.replace_range(val_start..p, &tag);
                return redact_key_values(&out);
            }
            search_from = after_key;
        }
    }
    out
}

fn redact_standalone_tokens(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < bytes.len() {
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
}
