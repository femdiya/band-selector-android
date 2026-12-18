use std::collections::{BTreeMap, BTreeSet};

use crate::backend::mediatek::encode_epbseh_selection;
use crate::backend::{current_pid, BackendError, ModemBackend};
use crate::catalog::{make_band_entry, rat_label};
use crate::protocol::{
    emit_log, BandEntry, BandSelection, BandsSnapshot, DiagnosticsReport, ErrorCode,
    LiveChannelBand, LiveRfResult, LogLevel, PersistenceKind, ProbeInfo, RatFamilyState,
};
use crate::safety::validate_write;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockProfile {
    Dimensity9300,
    Snapdragon,
}

pub struct MockBackend {
    profile: MockProfile,
    supported_by_slot: [BandSelection; 2],
    enabled_by_slot: [BandSelection; 2],
}

impl MockBackend {
    pub fn from_profile(name: &str) -> Self {
        let profile = if name.eq_ignore_ascii_case("snapdragon") {
            MockProfile::Snapdragon
        } else {
            MockProfile::Dimensity9300
        };

        let slot0 = match profile {
            MockProfile::Dimensity9300 => dimensity_bands(),
            MockProfile::Snapdragon => snapdragon_bands(),
        };
        let slot1 = slot0.clone();

        Self {
            profile,
            supported_by_slot: [slot0.clone(), slot1.clone()],
            enabled_by_slot: [slot0, slot1],
        }
    }

    fn build_snapshot(&self, slot: u8) -> BandsSnapshot {
        let idx = (slot as usize).min(1);
        let sup = &self.supported_by_slot[idx];
        let en = &self.enabled_by_slot[idx];
        let order: &[&str] = match self.profile {
            MockProfile::Dimensity9300 => &["nr", "lte", "umts", "gsm"],
            MockProfile::Snapdragon => &["nr_sa", "nr_nsa", "lte", "umts", "gsm"],
        };
        let mut families = Vec::new();
        for &rat in order {
            let Some(sup_keys) = sup.get(rat) else {
                continue;
            };
            let en_set: BTreeSet<&str> = en
                .get(rat)
                .map(|v| v.iter().map(String::as_str).collect())
                .unwrap_or_default();
            let bands: Vec<BandEntry> = sup_keys
                .iter()
                .map(|k| make_band_entry(rat, k, true, en_set.contains(k.as_str())))
                .collect();
            families.push(RatFamilyState {
                rat: rat.to_string(),
                label: rat_label(rat).to_string(),
                bands,
            });
        }

        let raw_restore = match self.profile {
            MockProfile::Dimensity9300 => encode_epbseh_selection(en, [1, 1, 3, 3])
                .ok()
                .map(|m| m.format_set_command()),
            MockProfile::Snapdragon => None,
        };

        BandsSnapshot {
            backend: match self.profile {
                MockProfile::Dimensity9300 => "mock_dimensity9300".to_string(),
                MockProfile::Snapdragon => "mock_snapdragon".to_string(),
            },
            transport: "mock_fixture".to_string(),
            persistence: match self.profile {
                MockProfile::Dimensity9300 => PersistenceKind::NvramPersistent,
                MockProfile::Snapdragon => PersistenceKind::VolatileDefault,
            },
            slot,
            nr_split_supported: self.profile == MockProfile::Snapdragon,
            raw_restore_cmd: raw_restore,
            allowed_network_types: None,
            dry_run_preview_cmd: None,
            families,
        }
    }
}

impl ModemBackend for MockBackend {
    fn probe(&self) -> ProbeInfo {
        match self.profile {
            MockProfile::Dimensity9300 => ProbeInfo {
                backend: "mock_dimensity9300".to_string(),
                soc_family: "MediaTek Dimensity 9300+ (Mock)".to_string(),
                tier: 1,
                transport: "mock:/dev/socket/rild-atci".to_string(),
                persistence: PersistenceKind::NvramPersistent,
                nr_split_supported: false,
                read_only_backend: false,
                selinux_context: "u:r:su:s0".to_string(),
                device_model: Some("Xiaomi 14T Pro (Mock)".to_string()),
                baseband_version: Some("MOLY.NR16.R1.MP5".to_string()),
                fallback_target: None,
                sepolicy_hint: None,
            },
            MockProfile::Snapdragon => ProbeInfo {
                backend: "mock_snapdragon".to_string(),
                soc_family: "Qualcomm Snapdragon (Mock)".to_string(),
                tier: 1,
                transport: "mock:AF_QIPCRTR".to_string(),
                persistence: PersistenceKind::VolatileDefault,
                nr_split_supported: true,
                read_only_backend: false,
                selinux_context: "u:r:su:s0".to_string(),
                device_model: Some("Snapdragon Reference (Mock)".to_string()),
                baseband_version: Some("MPSS.DE.5.0".to_string()),
                fallback_target: None,
                sepolicy_hint: None,
            },
        }
    }

    fn get_bands(&mut self, slot: u8) -> Result<BandsSnapshot, BackendError> {
        Ok(self.build_snapshot(slot))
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
        let current = self.build_snapshot(slot);
        let preview = if self.profile == MockProfile::Dimensity9300 {
            encode_epbseh_selection(selection, [1, 1, 3, 3])
                .ok()
                .map(|m| m.format_set_command())
        } else {
            Some("QMI NAS 0x0033 (mock)".to_string())
        };

        if dry_run {
            return Err(BackendError::new(
                ErrorCode::ReadOnlyModeBlocked,
                "Read-Only / Dry-Run mode is enabled; modem writes are blocked.",
            )
            .with_details(serde_json::json!({ "dry_run_preview_cmd": preview })));
        }

        validate_write(
            selection,
            &current.families,
            false,
            stock_snapshot_verified,
            is_reset,
        )?;

        let idx = (slot as usize).min(1);
        let mut next = BTreeMap::new();
        for (rat, sup_keys) in &self.supported_by_slot[idx] {
            let wanted: BTreeSet<&str> = selection
                .get(rat)
                .map(|v| v.iter().map(String::as_str).collect())
                .unwrap_or_default();
            let filtered: Vec<String> = sup_keys
                .iter()
                .filter(|k| wanted.contains(k.as_str()))
                .cloned()
                .collect();
            if !filtered.is_empty() {
                next.insert(rat.clone(), filtered);
            }
        }
        let mut f = BTreeMap::new();
        f.insert("slot".into(), slot.to_string());
        f.insert("dry_run".into(), dry_run.to_string());
        f.insert("is_reset".into(), is_reset.to_string());
        emit_log(
            LogLevel::Debug,
            "bandd.mock",
            "Mock backend applying band selection",
            Some(f),
        );
        self.enabled_by_slot[idx] = next;
        Ok(self.build_snapshot(slot))
    }

    fn live_rf(&mut self, slot: u8) -> Result<LiveRfResult, BackendError> {
        let channels = match (self.profile, slot) {
            (MockProfile::Dimensity9300, 0) => vec![
                LiveChannelBand {
                    rat: "nr".into(),
                    band_key: "n78".into(),
                    code: "n78".into(),
                    role: "primary".into(),
                    arfcn: Some(633984),
                    pci: Some(42),
                    bandwidth_khz: Some(100000),
                    rsrp_dbm: Some(-86),
                    rsrq_db: Some(-9),
                    sinr_db: Some(19),
                },
                LiveChannelBand {
                    rat: "lte".into(),
                    band_key: "b3".into(),
                    code: "B3".into(),
                    role: "primary".into(),
                    arfcn: Some(1300),
                    pci: Some(117),
                    bandwidth_khz: Some(20000),
                    rsrp_dbm: Some(-92),
                    rsrq_db: Some(-11),
                    sinr_db: Some(14),
                },
                LiveChannelBand {
                    rat: "lte".into(),
                    band_key: "b7".into(),
                    code: "B7".into(),
                    role: "ca_secondary".into(),
                    arfcn: Some(3050),
                    pci: Some(117),
                    bandwidth_khz: Some(20000),
                    rsrp_dbm: Some(-95),
                    rsrq_db: Some(-12),
                    sinr_db: Some(11),
                },
            ],
            _ => vec![
                LiveChannelBand {
                    rat: "lte".into(),
                    band_key: "b1".into(),
                    code: "B1".into(),
                    role: "primary".into(),
                    arfcn: Some(100),
                    pci: Some(204),
                    bandwidth_khz: Some(15000),
                    rsrp_dbm: Some(-97),
                    rsrq_db: Some(-10),
                    sinr_db: Some(12),
                },
                LiveChannelBand {
                    rat: "lte".into(),
                    band_key: "b20".into(),
                    code: "B20".into(),
                    role: "ca_secondary".into(),
                    arfcn: Some(6300),
                    pci: Some(204),
                    bandwidth_khz: Some(10000),
                    rsrp_dbm: Some(-94),
                    rsrq_db: Some(-11),
                    sinr_db: Some(9),
                },
            ],
        };
        Ok(LiveRfResult {
            slot,
            source: "mock_live_rf".into(),
            channels,
        })
    }

    fn diagnostics(&mut self) -> Result<DiagnosticsReport, BackendError> {
        let mut props = BTreeMap::new();
        props.insert("ro.product.model".into(), "Mock Device".into());
        props.insert("ro.build.version.release".into(), "15".into());
        let mut nodes = BTreeMap::new();
        nodes.insert(
            "/dev/socket/rild-atci".into(),
            "sock mode=0660 owner=1001:1001 ctx=u:object_r:rild_atci_socket:s0".into(),
        );
        let mut modem_processes = BTreeMap::new();
        modem_processes.insert("1234".into(), "mtkfusionrild".into());
        Ok(DiagnosticsReport {
            probe: self.probe(),
            uid: 0,
            gid: 0,
            pid: current_pid(),
            selinux_enforce: "enforcing".into(),
            kernel_version: Some("Linux mock 6.1.75 #1 SMP PREEMPT".into()),
            props,
            nodes,
            modem_processes,
            radio_services: vec!["android.hardware.radio.network.IRadioNetwork/slot1".into()],
        })
    }
}

fn dimensity_bands() -> BandSelection {
    let mut m = BandSelection::new();
    m.insert(
        "gsm".into(),
        vec!["gsm_850", "egsm_900", "dcs_1800", "pcs_1900"]
            .into_iter()
            .map(str::to_string)
            .collect(),
    );
    m.insert(
        "umts".into(),
        vec!["b1", "b2", "b4", "b5", "b8", "b19"]
            .into_iter()
            .map(str::to_string)
            .collect(),
    );
    m.insert(
        "lte".into(),
        vec![
            "b1", "b2", "b3", "b4", "b5", "b7", "b8", "b12", "b13", "b17", "b18", "b19", "b20",
            "b26", "b28", "b32", "b38", "b39", "b40", "b41", "b42", "b66",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
    );
    m.insert(
        "nr".into(),
        vec![
            "n1", "n2", "n3", "n5", "n7", "n8", "n20", "n28", "n38", "n40", "n41", "n77", "n78",
            "n79",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
    );
    m
}

fn snapdragon_bands() -> BandSelection {
    let mut m = dimensity_bands();
    let nr = m.remove("nr").unwrap();
    m.insert("nr_sa".into(), nr.clone());
    m.insert("nr_nsa".into(), nr);
    m
}
