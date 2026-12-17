use std::collections::{BTreeMap, BTreeSet};
use std::io;

use crate::backend::BackendError;
use crate::protocol::{BandSelection, ErrorCode, RatFamilyState};

pub fn validate_write(
    selection: &BandSelection,
    supported_families: &[RatFamilyState],
    dry_run: bool,
    stock_snapshot_verified: bool,
    is_reset: bool,
) -> Result<(), BackendError> {
    if dry_run {
        return Err(BackendError::new(
            ErrorCode::ReadOnlyModeBlocked,
            "Read-Only / Dry-Run mode is enabled; modem writes are blocked.",
        )
        .with_hint("Unlock write access in the UI to apply band changes to the modem."));
    }

    if !is_reset && !stock_snapshot_verified {
        return Err(BackendError::new(
            ErrorCode::StockSnapshotRequired,
            "Verified pre-write stock snapshot is required before applying band changes.",
        )
        .with_hint("Save and verify the stock band snapshot first for 1-tap Reset to Stock."));
    }

    let total_selected: usize = selection.values().map(Vec::len).sum();
    if total_selected == 0 {
        return Err(BackendError::new(
            ErrorCode::EmptySelectionBlocked,
            "Refusing to apply an empty band selection (0 bands enabled).",
        )
        .with_hint("Keep at least one supported band enabled."));
    }

    let has_nr_nsa = selection
        .get("nr_nsa")
        .is_some_and(|bands| !bands.is_empty());
    let has_lte = selection.get("lte").is_some_and(|bands| !bands.is_empty());
    if has_nr_nsa && !has_lte {
        return Err(BackendError::new(
            ErrorCode::NrNsaRequiresLte,
            "5G NR NSA (EN-DC) requires at least one LTE anchor band.",
        )
        .with_hint("Enable at least one LTE band or disable 5G NR NSA bands."));
    }

    let mut supported_map: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for fam in supported_families {
        let entry = supported_map.entry(fam.rat.as_str()).or_default();
        for b in &fam.bands {
            if b.supported {
                entry.insert(b.key.as_str());
            }
        }
    }

    for (rat, bands) in selection {
        if bands.is_empty() {
            continue;
        }
        let Some(allowed) = supported_map.get(rat.as_str()) else {
            return Err(BackendError::new(
                ErrorCode::UnsupportedBandRequested,
                format!("RAT family '{rat}' is not supported by this modem."),
            ));
        };
        for key in bands {
            if !allowed.contains(key.as_str()) {
                return Err(BackendError::new(
                    ErrorCode::UnsupportedBandRequested,
                    format!("Band '{rat}:{key}' is not supported by this device hardware."),
                ));
            }
        }
    }

    Ok(())
}

pub fn verify_roundtrip(
    expected: &BandSelection,
    decoded: &BandSelection,
) -> Result<(), BackendError> {
    let norm = |sel: &BandSelection| -> BTreeMap<String, BTreeSet<String>> {
        sel.iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| (k.clone(), v.iter().cloned().collect()))
            .collect()
    };
    let e = norm(expected);
    let d = norm(decoded);
    if e != d {
        return Err(BackendError::new(
            ErrorCode::MaskRoundTripMismatch,
            "Encoded modem band mask failed round-trip verification before transmission.",
        )
        .with_details(serde_json::json!({
            "expected": e,
            "decoded": d,
        })));
    }
    Ok(())
}

pub fn read_selinux_context() -> String {
    #[cfg(unix)]
    {
        std::fs::read_to_string("/proc/self/attr/current")
            .map(|s| s.trim_end_matches('\0').trim().to_string())
            .unwrap_or_else(|_| "unknown".to_string())
    }
    #[cfg(not(unix))]
    {
        "windows_host".to_string()
    }
}

pub fn classify_io_error(path: &str, err: &io::Error) -> BackendError {
    let ctx = read_selinux_context();
    if err.kind() == io::ErrorKind::PermissionDenied {
        BackendError::new(
            ErrorCode::PermissionDenied,
            format!("Permission denied accessing '{path}' ({err})."),
        )
        .with_hint(format!(
            "Current SELinux context: {ctx}. Use OEM AIDL RootService fallback or Magisk/KernelSU sepolicy.rule (never setenforce 0)."
        ))
        .with_details(serde_json::json!({
            "path": path,
            "errno": err.raw_os_error(),
            "selinux_context": ctx,
        }))
    } else {
        BackendError::new(
            ErrorCode::TransportError,
            format!("Failed accessing '{path}': {err}"),
        )
        .with_details(serde_json::json!({
            "path": path,
            "errno": err.raw_os_error(),
            "selinux_context": ctx,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::make_band_entry;

    fn sample_supported() -> Vec<RatFamilyState> {
        vec![
            RatFamilyState {
                rat: "lte".to_string(),
                label: "LTE (4G)".to_string(),
                bands: vec![
                    make_band_entry("lte", "b3", true, true),
                    make_band_entry("lte", "b7", true, true),
                ],
            },
            RatFamilyState {
                rat: "nr_nsa".to_string(),
                label: "5G NR NSA".to_string(),
                bands: vec![make_band_entry("nr_nsa", "n78", true, true)],
            },
        ]
    }

    #[test]
    fn blocks_dry_run_and_missing_snapshot() {
        let mut sel = BandSelection::new();
        sel.insert("lte".into(), vec!["b3".into()]);
        let err = validate_write(&sel, &sample_supported(), true, true, false).unwrap_err();
        assert_eq!(err.code, ErrorCode::ReadOnlyModeBlocked);

        let err2 = validate_write(&sel, &sample_supported(), false, false, false).unwrap_err();
        assert_eq!(err2.code, ErrorCode::StockSnapshotRequired);
    }

    #[test]
    fn blocks_empty_selection_and_nr_nsa_without_lte_and_unsupported_bands() {
        let empty = BandSelection::new();
        let err = validate_write(&empty, &sample_supported(), false, true, false).unwrap_err();
        assert_eq!(err.code, ErrorCode::EmptySelectionBlocked);

        let mut nsa_only = BandSelection::new();
        nsa_only.insert("nr_nsa".into(), vec!["n78".into()]);
        let err2 = validate_write(&nsa_only, &sample_supported(), false, true, false).unwrap_err();
        assert_eq!(err2.code, ErrorCode::NrNsaRequiresLte);

        let mut unsupported = BandSelection::new();
        unsupported.insert("lte".into(), vec!["b99".into()]);
        let err3 =
            validate_write(&unsupported, &sample_supported(), false, true, false).unwrap_err();
        assert_eq!(err3.code, ErrorCode::UnsupportedBandRequested);
    }

    #[test]
    fn allows_reset_without_prior_snapshot_flag() {
        let mut sel = BandSelection::new();
        sel.insert("lte".into(), vec!["b3".into(), "b7".into()]);
        assert!(validate_write(&sel, &sample_supported(), false, false, true).is_ok());
    }
}
