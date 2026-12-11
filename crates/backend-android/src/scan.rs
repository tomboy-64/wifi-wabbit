//! `WifiManager.getScanResults()` → `ApEntry`.

use wifi_wabbit_core::ie_parser::{parse_capabilities, parse_radio, parse_ssid, parse_standard};
use wifi_wabbit_core::models::{ApEntry, Band, NetworkCapabilities, WifiStandard};

use crate::ie::{RawIe, assemble};
use crate::util::{age_ms, parse_bssid, standard_from_android};

/// The fields of one `android.net.wifi.ScanResult` that are used.
#[derive(Clone, Debug, Default)]
pub struct RawScan {
    pub bssid: String,
    /// `ScanResult.SSID`: plain text, empty for a hidden network.
    pub ssid: String,
    /// dBm.
    pub level: i32,
    pub freq_mhz: i32,
    /// Microseconds since boot of the last frame.
    pub timestamp_us: i64,
    /// `getWifiStandard()` (API 30+), 0 if not available.
    pub standard: i32,
    /// `getInformationElements()` (API 30+), empty if not available.
    pub ies: Vec<RawIe>,
}

/// At most this many entries are kept (a crowded place shows a few hundred).
pub const MAX_ENTRIES: usize = 512;

impl RawScan {
    /// `None` = no usable BSSID, signal or frequency: the entry is skipped, nothing is invented.
    pub fn to_ap_entry(&self, now_us: i64) -> Option<ApEntry> {
        let bssid = parse_bssid(&self.bssid)?;
        if !(-126..0).contains(&self.level) || self.freq_mhz < 1000 {
            return None;
        }
        let freq_mhz = self.freq_mhz as u32;
        let band = Band::from_freq_mhz(freq_mhz);
        let blob = assemble(&self.ies);
        let ssid = Some(self.ssid.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| parse_ssid(&blob));
        // What the AP advertises in its IEs; Android's own classification fills in when the IEs
        // are missing (then k/v/r stay "not measurable" – see `parse_capabilities`).
        let from_ies = parse_standard(&blob);
        let standard = match (from_ies, standard_from_android(self.standard)) {
            (WifiStandard::Legacy, Some(a)) => a,
            (s, Some(a)) => s.max(a),
            (s, None) => s,
        };
        let caps = if blob.is_empty() {
            NetworkCapabilities::default()
        } else {
            parse_capabilities(&blob)
        };
        Some(ApEntry {
            bssid,
            ssid,
            rssi_dbm: self.level as i16,
            channel: band.channel_of(freq_mhz),
            freq_mhz,
            band,
            standard,
            caps,
            radio: parse_radio(&blob, freq_mhz),
            seen_ms_ago: age_ms(self.timestamp_us, now_us),
        })
    }
}

pub fn to_ap_entries(raw: &[RawScan], now_us: i64) -> Vec<ApEntry> {
    raw.iter()
        .take(MAX_ENTRIES)
        .filter_map(|r| r.to_ap_entry(now_us))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wifi_wabbit_core::models::{Bssid, Feature};

    fn ie(id: i32, id_ext: i32, bytes: &[u8]) -> RawIe {
        RawIe {
            id,
            id_ext,
            bytes: bytes.to_vec(),
        }
    }

    fn scan() -> RawScan {
        RawScan {
            bssid: "00:11:22:33:44:55".into(),
            ssid: "Office".into(),
            level: -58,
            freq_mhz: 5180,
            timestamp_us: 99_000_000,
            standard: 0,
            ies: vec![],
        }
    }

    #[test]
    fn plain_entry() {
        let a = scan().to_ap_entry(100_500_000).unwrap();
        assert_eq!(a.bssid, Bssid([0, 0x11, 0x22, 0x33, 0x44, 0x55]));
        assert_eq!(
            (a.ssid.as_deref(), a.rssi_dbm, a.channel, a.band),
            (Some("Office"), -58, 36, Band::Ghz5)
        );
        assert_eq!(a.seen_ms_ago, Some(1500));
        assert_eq!(a.standard, WifiStandard::Legacy, "nothing says otherwise");
    }

    #[test]
    fn no_ies_means_capabilities_are_not_measurable() {
        let a = scan().to_ap_entry(100_000_000).unwrap();
        assert_eq!(
            (a.caps.k, a.caps.v, a.caps.r),
            (
                Feature::NotMeasurable,
                Feature::NotMeasurable,
                Feature::NotMeasurable
            )
        );
    }

    #[test]
    fn capabilities_come_from_the_assembled_ies() {
        let mut s = scan();
        // RM Enabled Capabilities (70): neighbor-report bit; Extended Capabilities (127): BSS transition bit (19)
        let mut ext = vec![0u8; 3];
        ext[2] = 0b0000_1000;
        s.ies = vec![
            ie(0, 0, b"Office"),
            ie(70, 0, &[0b0000_0010, 0, 0, 0, 0]),
            ie(127, 0, &ext),
            ie(45, 0, &[0; 26]),
        ];
        let a = s.to_ap_entry(100_000_000).unwrap();
        assert_eq!(a.caps.k, Feature::Supported);
        assert_eq!(a.caps.v, Feature::Supported);
        assert_eq!(a.standard, WifiStandard::Wifi4);
    }

    #[test]
    fn hidden_network_takes_its_name_from_the_ies_or_stays_nameless() {
        let mut s = scan();
        s.ssid = String::new();
        assert_eq!(s.to_ap_entry(100_000_000).unwrap().ssid, None);
        s.ies = vec![ie(0, 0, b"Revealed")];
        assert_eq!(
            s.to_ap_entry(100_000_000).unwrap().ssid.as_deref(),
            Some("Revealed")
        );
    }

    #[test]
    fn androids_standard_fills_in_only_when_the_ies_say_less() {
        let mut s = scan();
        s.standard = 6;
        assert_eq!(
            s.to_ap_entry(100_000_000).unwrap().standard,
            WifiStandard::Wifi6
        );
        s.ies = vec![ie(191, 0, &[0; 12])];
        s.standard = 4;
        assert_eq!(
            s.to_ap_entry(100_000_000).unwrap().standard,
            WifiStandard::Wifi5,
            "the higher of the two"
        );
    }

    #[test]
    fn entries_without_usable_values_are_skipped() {
        let mut s = scan();
        s.level = 0;
        assert!(s.to_ap_entry(1).is_none());
        let mut s = scan();
        s.freq_mhz = -1;
        assert!(s.to_ap_entry(1).is_none());
        let mut s = scan();
        s.bssid = "garbage".into();
        assert!(s.to_ap_entry(1).is_none());
        assert_eq!(to_ap_entries(&[scan(), s], 100_000_000).len(), 1);
    }

    #[test]
    fn six_ghz_channels() {
        let mut s = scan();
        s.freq_mhz = 5955;
        let a = s.to_ap_entry(100_000_000).unwrap();
        assert_eq!((a.band, a.channel), (Band::Ghz6, 1));
    }

    #[test]
    fn the_list_is_capped() {
        let many = vec![scan(); MAX_ENTRIES + 50];
        assert_eq!(to_ap_entries(&many, 100_000_000).len(), MAX_ENTRIES);
    }
}
