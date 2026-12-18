use std::collections::{BTreeMap, BTreeSet};

use crate::backend::BackendError;
use crate::protocol::{emit_log, ErrorCode, LogLevel};

// AOSP TelephonyManager.NETWORK_TYPE_BITMASK_* (1u64 << (NETWORK_TYPE - 1))
pub const BITMASK_GPRS: u64 = 1 << 0;
pub const BITMASK_EDGE: u64 = 1 << 1;
pub const BITMASK_UMTS: u64 = 1 << 2;
pub const BITMASK_CDMA: u64 = 1 << 3;
pub const BITMASK_EVDO_0: u64 = 1 << 4;
pub const BITMASK_EVDO_A: u64 = 1 << 5;
pub const BITMASK_1XRTT: u64 = 1 << 6;
pub const BITMASK_HSDPA: u64 = 1 << 7;
pub const BITMASK_HSUPA: u64 = 1 << 8;
pub const BITMASK_HSPA: u64 = 1 << 9;
pub const BITMASK_IDEN: u64 = 1 << 10;
pub const BITMASK_EVDO_B: u64 = 1 << 11;
pub const BITMASK_LTE: u64 = 1 << 12;
pub const BITMASK_EHRPD: u64 = 1 << 13;
pub const BITMASK_HSPAP: u64 = 1 << 14;
pub const BITMASK_GSM: u64 = 1 << 15;
pub const BITMASK_TD_SCDMA: u64 = 1 << 16;
pub const BITMASK_IWLAN: u64 = 1 << 17;
pub const BITMASK_LTE_CA: u64 = 1 << 18;
pub const BITMASK_NR: u64 = 1 << 19;

pub const FAMILY_MASK_GSM: u64 = BITMASK_GPRS | BITMASK_EDGE | BITMASK_GSM;
pub const FAMILY_MASK_UMTS: u64 =
    BITMASK_UMTS | BITMASK_HSDPA | BITMASK_HSUPA | BITMASK_HSPA | BITMASK_HSPAP;
pub const FAMILY_MASK_LTE: u64 = BITMASK_LTE | BITMASK_LTE_CA;
pub const FAMILY_MASK_NR: u64 = BITMASK_NR;
pub const FAMILY_MASK_TDSCDMA: u64 = BITMASK_TD_SCDMA;
pub const FAMILY_MASK_CDMA: u64 =
    BITMASK_CDMA | BITMASK_1XRTT | BITMASK_EVDO_0 | BITMASK_EVDO_A | BITMASK_EVDO_B | BITMASK_EHRPD;
pub const FAMILY_MASK_IWLAN: u64 = BITMASK_IWLAN;

pub trait RatController: Send {
    fn get_allowed_network_types(&mut self, slot: u8) -> Result<u64, BackendError>;
    fn set_allowed_network_types(&mut self, slot: u8, bitmask: u64) -> Result<(), BackendError>;
}

pub fn family_bitmask(rat: &str) -> Option<u64> {
    match rat {
        "gsm" => Some(FAMILY_MASK_GSM),
        "umts" => Some(FAMILY_MASK_UMTS),
        "lte" => Some(FAMILY_MASK_LTE),
        "nr" => Some(FAMILY_MASK_NR),
        "tdscdma" => Some(FAMILY_MASK_TDSCDMA),
        "cdma" => Some(FAMILY_MASK_CDMA),
        "iwlan" => Some(FAMILY_MASK_IWLAN),
        _ => None,
    }
}

pub fn family_enabled_in_mask(mask: u64, rat: &str) -> bool {
    match family_bitmask(rat) {
        Some(bits) => (mask & bits) != 0,
        None => true,
    }
}

pub fn format_binary_bitmask(mask: u64) -> String {
    format!("{mask:020b}")
}

pub fn compute_next_allowed_mask(
    current_mask: u64,
    supported_rats: &[&str],
    enabled_rats: &BTreeSet<&str>,
) -> u64 {
    let mut next = current_mask;
    for &rat in supported_rats {
        let Some(bits) = family_bitmask(rat) else {
            continue;
        };
        if enabled_rats.contains(rat) {
            if (next & bits) == 0 {
                next |= bits;
            }
        } else {
            next &= !bits;
        }
    }
    next
}

pub fn rat_families_match(
    mask: u64,
    supported_rats: &[&str],
    expected_enabled: &BTreeSet<&str>,
) -> bool {
    supported_rats.iter().all(|&rat| {
        if family_bitmask(rat).is_none() {
            return true;
        }
        family_enabled_in_mask(mask, rat) == expected_enabled.contains(rat)
    })
}

pub fn parse_allowed_network_types_output(stdout: &str) -> Result<u64, BackendError> {
    let mut last_line = "";
    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            last_line = trimmed;
        }
    }
    if last_line.is_empty() {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            "cmd phone get-allowed-network-types-for-users returned empty output.",
        ));
    }

    let payload = last_line
        .rsplit_once(':')
        .map(|(_, after)| after.trim())
        .unwrap_or(last_line);
    let payload = payload
        .rsplit_once('=')
        .map(|(_, after)| after.trim())
        .unwrap_or(payload);

    if payload.is_empty() || payload.eq_ignore_ascii_case("UNKNOWN") {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            format!("Unrecognized allowed network types value: '{last_line}'."),
        ));
    }

    // Binary bitmask fallback (e.g. "11001011001110000111")
    if payload.bytes().all(|b| b == b'0' || b == b'1') {
        let mask = u64::from_str_radix(payload, 2).map_err(|e| {
            BackendError::new(
                ErrorCode::ProtocolError,
                format!("Invalid binary network type bitmask '{payload}': {e}"),
            )
        })?;
        if mask == 0 {
            return Err(BackendError::new(
                ErrorCode::ProtocolError,
                "Parsed allowed network types bitmask is 0.",
            ));
        }
        return Ok(mask);
    }

    let mut mask = 0u64;
    for raw_token in payload.split('|') {
        let token = raw_token.trim().to_ascii_uppercase();
        if token.is_empty() {
            continue;
        }
        let bit = match token.as_str() {
            "GPRS" => BITMASK_GPRS,
            "EDGE" => BITMASK_EDGE,
            "UMTS" => BITMASK_UMTS,
            "CDMA" => BITMASK_CDMA,
            "EVDO_0" | "EVDO-0" => BITMASK_EVDO_0,
            "EVDO_A" | "EVDO-A" => BITMASK_EVDO_A,
            "1XRTT" => BITMASK_1XRTT,
            "HSDPA" => BITMASK_HSDPA,
            "HSUPA" => BITMASK_HSUPA,
            "HSPA" => BITMASK_HSPA,
            "IDEN" => BITMASK_IDEN,
            "EVDO_B" | "EVDO-B" => BITMASK_EVDO_B,
            "LTE" => BITMASK_LTE,
            "EHRPD" => BITMASK_EHRPD,
            "HSPA+" | "HSPAP" => BITMASK_HSPAP,
            "GSM" => BITMASK_GSM,
            "TD_SCDMA" | "TD-SCDMA" | "TDSCDMA" => BITMASK_TD_SCDMA,
            "IWLAN" => BITMASK_IWLAN,
            "LTE_CA" | "LTE-CA" => BITMASK_LTE_CA,
            "NR" => BITMASK_NR,
            _ => continue,
        };
        mask |= bit;
    }

    if mask == 0 {
        return Err(BackendError::new(
            ErrorCode::ProtocolError,
            format!("No recognized network type bits in '{last_line}'."),
        ));
    }

    Ok(mask)
}

pub struct CmdPhoneRatController;

impl CmdPhoneRatController {
    pub fn new() -> Self {
        Self
    }

    fn validate_slot(slot: u8) -> Result<(), BackendError> {
        if slot > 1 {
            return Err(BackendError::new(
                ErrorCode::ProtocolError,
                format!("Invalid SIM slot {slot} for cmd phone RAT control (expected 0 or 1)."),
            ));
        }
        Ok(())
    }
}

impl Default for CmdPhoneRatController {
    fn default() -> Self {
        Self::new()
    }
}

impl RatController for CmdPhoneRatController {
    fn get_allowed_network_types(&mut self, slot: u8) -> Result<u64, BackendError> {
        Self::validate_slot(slot)?;
        let slot_arg = slot.to_string();
        let output = std::process::Command::new("cmd")
            .args([
                "phone",
                "get-allowed-network-types-for-users",
                "-s",
                &slot_arg,
            ])
            .output()
            .map_err(|e| {
                BackendError::new(
                    ErrorCode::TransportError,
                    format!("Failed running cmd phone get-allowed-network-types-for-users: {e}"),
                )
            })?;

        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let mut f = BTreeMap::new();
        f.insert(
            "cmd".into(),
            format!("cmd phone get-allowed-network-types-for-users -s {slot}"),
        );
        f.insert("status".into(), output.status.to_string());
        f.insert("stdout".into(), stdout.clone());
        if !stderr.is_empty() {
            f.insert("stderr".into(), stderr.clone());
        }
        emit_log(
            LogLevel::Debug,
            "bandd.rat",
            "Queried allowed network types via cmd phone",
            Some(f),
        );

        if !output.status.success() {
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(BackendError::new(
                ErrorCode::TransportError,
                format!(
                    "cmd phone get-allowed-network-types-for-users -s {slot} failed ({}): {detail}",
                    output.status
                ),
            ));
        }

        parse_allowed_network_types_output(&stdout)
    }

    fn set_allowed_network_types(&mut self, slot: u8, bitmask: u64) -> Result<(), BackendError> {
        Self::validate_slot(slot)?;
        if bitmask == 0 {
            return Err(BackendError::new(
                ErrorCode::EmptySelectionBlocked,
                "Refusing to set allowed network types bitmask to 0.",
            ));
        }
        let slot_arg = slot.to_string();
        let binary = format_binary_bitmask(bitmask);
        let output = std::process::Command::new("cmd")
            .args([
                "phone",
                "set-allowed-network-types-for-users",
                "-s",
                &slot_arg,
                &binary,
            ])
            .output()
            .map_err(|e| {
                BackendError::new(
                    ErrorCode::TransportError,
                    format!("Failed running cmd phone set-allowed-network-types-for-users: {e}"),
                )
            })?;

        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let mut f = BTreeMap::new();
        f.insert(
            "cmd".into(),
            format!("cmd phone set-allowed-network-types-for-users -s {slot} {binary}"),
        );
        f.insert("status".into(), output.status.to_string());
        if !stdout.is_empty() {
            f.insert("stdout".into(), stdout.clone());
        }
        if !stderr.is_empty() {
            f.insert("stderr".into(), stderr.clone());
        }
        emit_log(
            LogLevel::Debug,
            "bandd.rat",
            "Updated allowed network types via cmd phone",
            Some(f),
        );

        if !output.status.success() {
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(BackendError::new(
                ErrorCode::ModemRejected,
                format!(
                    "cmd phone set-allowed-network-types-for-users -s {slot} {binary} failed ({}): {detail}",
                    output.status
                ),
            ));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pipe_and_binary_outputs_and_rejects_invalid() {
        let all_5g = parse_allowed_network_types_output(
            "GPRS|EDGE|UMTS|HSDPA|HSUPA|HSPA|LTE|HSPA+|GSM|LTE_CA|NR",
        )
        .expect("pipe 5G");
        assert_eq!(
            all_5g,
            FAMILY_MASK_GSM | FAMILY_MASK_UMTS | FAMILY_MASK_LTE | FAMILY_MASK_NR
        );

        let labeled =
            parse_allowed_network_types_output("Allowed network types: GPRS|EDGE|LTE|LTE-CA|IWLAN")
                .expect("labeled with LTE-CA");
        assert_eq!(
            labeled,
            BITMASK_GPRS | BITMASK_EDGE | FAMILY_MASK_LTE | FAMILY_MASK_IWLAN
        );

        let binary = format_binary_bitmask(FAMILY_MASK_LTE | FAMILY_MASK_IWLAN);
        assert_eq!(binary.len(), 20);
        assert_eq!(
            parse_allowed_network_types_output(&binary).expect("binary roundtrip"),
            FAMILY_MASK_LTE | FAMILY_MASK_IWLAN
        );

        for bad in ["", "   ", "UNKNOWN", "allowed: UNKNOWN", "FOO|BAR", "00000"] {
            let err = parse_allowed_network_types_output(bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::ProtocolError, "input={bad}");
        }
    }

    #[test]
    fn computes_and_matches_family_masks_preserving_unrelated_bits() {
        let cur = BITMASK_GPRS | BITMASK_GSM | FAMILY_MASK_UMTS | BITMASK_LTE | FAMILY_MASK_IWLAN;
        let supported = ["nr", "lte", "umts", "gsm"];

        // Disabling gsm & umts preserves IWLAN and leaves already-enabled LTE bit exact (no forced LTE_CA).
        let wanted: BTreeSet<&str> = ["lte"].into_iter().collect();
        let next = compute_next_allowed_mask(cur, &supported, &wanted);
        assert_eq!(next, BITMASK_LTE | FAMILY_MASK_IWLAN);
        assert!(rat_families_match(next, &supported, &wanted));
        assert!(!rat_families_match(cur, &supported, &wanted));

        // No-op when enabled families match current state.
        let same_wanted: BTreeSet<&str> = ["gsm", "umts", "lte"].into_iter().collect();
        assert_eq!(
            compute_next_allowed_mask(cur, &supported, &same_wanted),
            cur
        );

        // Re-enabling gsm sets canonical GSM bits and keeps IWLAN.
        let reenable: BTreeSet<&str> = ["gsm", "lte"].into_iter().collect();
        let reenabled = compute_next_allowed_mask(next, &supported, &reenable);
        assert_eq!(reenabled, FAMILY_MASK_GSM | BITMASK_LTE | FAMILY_MASK_IWLAN);
        assert!(rat_families_match(reenabled, &supported, &reenable));
    }

    #[test]
    fn rejects_invalid_slot_and_zero_bitmask() {
        let mut ctrl = CmdPhoneRatController::new();
        assert_eq!(
            ctrl.get_allowed_network_types(2).unwrap_err().code,
            ErrorCode::ProtocolError
        );
        assert_eq!(
            ctrl.set_allowed_network_types(0, 0).unwrap_err().code,
            ErrorCode::EmptySelectionBlocked
        );
    }
}
