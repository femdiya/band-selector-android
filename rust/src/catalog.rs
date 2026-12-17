use crate::protocol::BandEntry;

pub struct BandMeta {
    pub number: u16,
    pub code: String,
    pub name: String,
}

pub fn make_band_entry(rat: &str, key: &str, supported: bool, enabled: bool) -> BandEntry {
    let meta = lookup_band(rat, key);
    BandEntry {
        key: key.to_string(),
        number: meta.number,
        code: meta.code,
        name: meta.name,
        supported,
        enabled,
    }
}

pub fn rat_label(rat: &str) -> &'static str {
    match rat {
        "nr_sa" => "5G NR SA",
        "nr_nsa" => "5G NR NSA",
        "nr" => "5G NR",
        "lte" => "LTE (4G)",
        "umts" => "UMTS / WCDMA (3G)",
        "tdscdma" => "TD-SCDMA (3G)",
        "cdma" => "CDMA / EVDO",
        "gsm" => "GSM (2G)",
        _ => "Other",
    }
}

pub fn lookup_band(rat: &str, key: &str) -> BandMeta {
    match rat {
        "gsm" => match key {
            "gsm_450" => meta(450, "GSM-450", "450 MHz"),
            "gsm_480" => meta(480, "GSM-480", "480 MHz"),
            "gsm_750" => meta(750, "GSM-750", "750 MHz"),
            "gsm_850" => meta(850, "GSM-850", "850 MHz"),
            "egsm_900" => meta(900, "E-GSM-900", "900 MHz (Extended)"),
            "pgsm_900" => meta(900, "P-GSM-900", "900 MHz (Primary)"),
            "dcs_1800" => meta(1800, "DCS-1800", "1800 MHz"),
            "pcs_1900" => meta(1900, "PCS-1900", "1900 MHz"),
            _ => {
                if let Some(bit) = key
                    .strip_prefix("gsm_bit_")
                    .and_then(|s| s.parse::<u16>().ok())
                {
                    meta(bit, &format!("GSM-BIT{bit}"), "Extended GSM Firmware Bit")
                } else {
                    fallback_meta(key)
                }
            }
        },
        "umts" => {
            let num = parse_prefixed_num(key, "b");
            let name = match num {
                Some(1) => "2100 MHz (IMT)",
                Some(2) => "1900 MHz (PCS)",
                Some(3) => "1800 MHz (DCS)",
                Some(4) => "1700/2100 MHz (AWS)",
                Some(5) => "850 MHz (CLR)",
                Some(6) => "800 MHz (UMTS-800)",
                Some(7) => "2600 MHz",
                Some(8) => "900 MHz (E-GSM)",
                Some(9) => "1700 MHz (Japan)",
                Some(10) => "1700/2100 MHz (E-AWS)",
                Some(11) => "1500 MHz (Lower)",
                Some(19) => "850 MHz (Japan)",
                _ => "3GPP UMTS Band",
            };
            match num {
                Some(n) => meta(n, &format!("B{n}"), name),
                None => fallback_meta(key),
            }
        }
        "cdma" => {
            let num = parse_prefixed_num(key, "bc");
            let name = match num {
                Some(0) => "800 MHz (Cellular)",
                Some(1) => "1900 MHz (PCS)",
                Some(4) => "1700/2100 MHz (Korean PCS)",
                Some(6) => "2100 MHz (IMT-2000)",
                Some(10) => "800 MHz (Secondary)",
                Some(14) => "1900 MHz (US PCS 1.9)",
                Some(15) => "1700/2100 MHz (AWS)",
                _ => "3GPP2 CDMA Band Class",
            };
            match num {
                Some(n) => meta(n, &format!("BC{n}"), name),
                None => fallback_meta(key),
            }
        }
        "tdscdma" => {
            let num = parse_prefixed_num(key, "b");
            let name = match num {
                Some(34) => "2000 MHz (Band A)",
                Some(39) => "1900 MHz (Band F)",
                Some(40) => "2300 MHz (Band E)",
                _ => "TD-SCDMA Band",
            };
            match num {
                Some(n) => meta(n, &format!("B{n}"), name),
                None => fallback_meta(key),
            }
        }
        "lte" => {
            let num = parse_prefixed_num(key, "b");
            let name = match num {
                Some(1) => "2100 MHz (FDD)",
                Some(2) => "1900 MHz (FDD)",
                Some(3) => "1800 MHz (FDD)",
                Some(4) => "1700/2100 MHz (AWS-1 FDD)",
                Some(5) => "850 MHz (FDD)",
                Some(7) => "2600 MHz (FDD)",
                Some(8) => "900 MHz (FDD)",
                Some(12) => "700 MHz Lower (FDD)",
                Some(13) => "700 MHz Upper (FDD)",
                Some(14) => "700 MHz FirstNet (FDD)",
                Some(17) => "700 MHz Lower B/C (FDD)",
                Some(18) => "850 MHz Lower (FDD)",
                Some(19) => "850 MHz Upper (FDD)",
                Some(20) => "800 MHz Digital Dividend (FDD)",
                Some(25) => "1900 MHz Extended (FDD)",
                Some(26) => "850 MHz Extended (FDD)",
                Some(28) => "700 MHz APT (FDD)",
                Some(29) => "700 MHz (SDL)",
                Some(30) => "2300 MHz WCS (FDD)",
                Some(32) => "1500 MHz L-Band (SDL)",
                Some(34) => "2000 MHz (TDD)",
                Some(38) => "2600 MHz (TDD)",
                Some(39) => "1900 MHz (TDD)",
                Some(40) => "2300 MHz (TDD)",
                Some(41) => "2500 MHz (TDD)",
                Some(42) => "3500 MHz (TDD)",
                Some(43) => "3700 MHz (TDD)",
                Some(46) => "5200 MHz LAA (TDD)",
                Some(48) => "3500 MHz CBRS (TDD)",
                Some(66) => "1700/2100 MHz AWS-3 (FDD)",
                Some(71) => "600 MHz (FDD)",
                Some(n) if (33..=53).contains(&n) => "3GPP LTE (TDD)",
                Some(_) => "3GPP LTE Band",
                None => "3GPP LTE Band",
            };
            match num {
                Some(n) => meta(n, &format!("B{n}"), name),
                None => fallback_meta(key),
            }
        }
        "nr" | "nr_sa" | "nr_nsa" => {
            let num = parse_prefixed_num(key, "n");
            let name = match num {
                Some(1) => "2100 MHz (FDD)",
                Some(2) => "1900 MHz (FDD)",
                Some(3) => "1800 MHz (FDD)",
                Some(5) => "850 MHz (FDD)",
                Some(7) => "2600 MHz (FDD)",
                Some(8) => "900 MHz (FDD)",
                Some(12) => "700 MHz (FDD)",
                Some(20) => "800 MHz (FDD)",
                Some(25) => "1900 MHz Extended (FDD)",
                Some(28) => "700 MHz APT (FDD)",
                Some(38) => "2600 MHz (TDD)",
                Some(40) => "2300 MHz (TDD)",
                Some(41) => "2500 MHz (TDD)",
                Some(48) => "3500 MHz CBRS (TDD)",
                Some(66) => "1700/2100 MHz AWS (FDD)",
                Some(70) => "2000 MHz (FDD)",
                Some(71) => "600 MHz (FDD)",
                Some(75) => "1500 MHz (SDL)",
                Some(77) => "3700 MHz C-Band (TDD)",
                Some(78) => "3500 MHz C-Band (TDD)",
                Some(79) => "4700 MHz (TDD)",
                Some(257) => "28 GHz mmWave",
                Some(258) => "26 GHz mmWave",
                Some(260) => "39 GHz mmWave",
                Some(261) => "28 GHz mmWave",
                Some(n) if n >= 257 => "5G NR FR2 mmWave",
                Some(_) => "3GPP 5G NR FR1",
                None => "3GPP 5G NR Band",
            };
            match num {
                Some(n) => meta(n, &format!("n{n}"), name),
                None => fallback_meta(key),
            }
        }
        _ => fallback_meta(key),
    }
}

fn meta(number: u16, code: &str, name: &str) -> BandMeta {
    BandMeta {
        number,
        code: code.to_string(),
        name: name.to_string(),
    }
}

fn fallback_meta(key: &str) -> BandMeta {
    let digits: String = key.chars().filter(|c| c.is_ascii_digit()).collect();
    let number = digits.parse::<u16>().unwrap_or(0);
    BandMeta {
        number,
        code: key.to_ascii_uppercase(),
        name: "Hardware Band".to_string(),
    }
}

fn parse_prefixed_num(key: &str, prefix: &str) -> Option<u16> {
    key.strip_prefix(prefix)?.parse::<u16>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_egsm_900_and_pgsm_900() {
        let egsm = lookup_band("gsm", "egsm_900");
        let pgsm = lookup_band("gsm", "pgsm_900");
        assert_ne!(egsm.code, pgsm.code);
        assert_eq!(egsm.code, "E-GSM-900");
        assert_eq!(pgsm.code, "P-GSM-900");
    }

    #[test]
    fn dynamic_fallback_preserves_unknown_hardware_band() {
        let m = lookup_band("lte", "b99");
        assert_eq!(m.code, "B99");
        assert_eq!(m.number, 99);
    }
}
