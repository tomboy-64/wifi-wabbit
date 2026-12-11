//! `WifiInfo` → what the connection is doing. Android reports the state as a *supplicant state*;
//! everything else (name, BSSID, signal) can be hidden from the app.

use std::net::Ipv4Addr;

use wifi_wabbit_core::models::{ApEntry, AssocFacts, Band, Bssid, ConnectionInfo, WifiStandard};

use crate::util::{
    clean_ssid, is_placeholder_bssid, mbps, parse_bssid, signal_pct, standard_from_android,
    valid_freq, valid_rssi,
};

/// The fields of one `android.net.wifi.WifiInfo` that are used.
#[derive(Clone, Debug, Default)]
pub struct RawWifi {
    /// `getSSID()` (quoted, or `<unknown ssid>`).
    pub ssid: String,
    /// `getBSSID()`; `None` when not associated.
    pub bssid: Option<String>,
    /// `getRssi()`, -127 = unknown.
    pub rssi: i32,
    /// `getLinkSpeed()` (Mbit/s, -1 unknown): the transmit speed on older versions.
    pub link_speed: i32,
    /// `getTxLinkSpeedMbps()` (API 29+), -1 if unknown or not available.
    pub tx_speed: i32,
    /// `getRxLinkSpeedMbps()` (API 29+).
    pub rx_speed: i32,
    /// `getFrequency()` in MHz, -1 unknown.
    pub freq_mhz: i32,
    /// `getWifiStandard()` (API 30+), 0 = unknown or not available.
    pub standard: i32,
    /// `getSupplicantState().name()`.
    pub supplicant: String,
    /// `getCurrentSecurityType()` (API 31+); `None` = not available.
    pub security: Option<i32>,
}

/// `WifiInfo.SECURITY_TYPE_*` (API 31+; `DPP` 33) as the key management suite, in the names of the
/// other platforms (IEEE, see `ie_parser::akm_name`). Android names the **type of the network**,
/// not the suite of the association: an FT variant shows as the plain suite (`PSK` for FT-PSK),
/// and the types for Passpoint and WPA3-Enterprise all stand for 802.1X. `None` = unknown (-1) or
/// a value this table does not know.
pub fn akm_of_security_type(t: i32) -> Option<&'static str> {
    Some(match t {
        0 => "none",              // OPEN
        1 => "WEP",               // WEP
        2 => "PSK",               // PSK
        3 => "802.1X",            // EAP
        4 => "SAE",               // SAE
        5 => "802.1X-SuiteB-192", // EAP_WPA3_ENTERPRISE_192_BIT
        6 => "OWE",               // OWE
        7 => "WAPI-PSK",          // WAPI_PSK
        8 => "WAPI-CERT",         // WAPI_CERT
        9 => "802.1X",            // EAP_WPA3_ENTERPRISE
        10 => "OSEN",             // OSEN
        11 | 12 => "802.1X",      // PASSPOINT_R1_R2, PASSPOINT_R3
        13 => "DPP",              // DPP
        _ => return None,
    })
}

/// What `WifiInfo` says about the association: the security type of the network. Cipher and PMF
/// are not reported; the platform does not show the exchange either.
pub fn security_facts(raw: &RawWifi) -> AssocFacts {
    if !raw.supplicant.trim().eq_ignore_ascii_case("COMPLETED") {
        return AssocFacts::default();
    }
    AssocFacts {
        akm: raw.security.and_then(akm_of_security_type).map(Into::into),
        ..AssocFacts::default()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub ssid: Option<String>,
    pub bssid: Bssid,
    pub rssi_dbm: Option<i16>,
    pub freq_mhz: Option<u32>,
    pub standard: Option<WifiStandard>,
    pub tx_mbps: Option<f32>,
    pub rx_mbps: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WifiState {
    Connected(Link),
    /// Connected, but Android hides the name and the BSSID from this app (no precise-location
    /// permission, or location services off). Only the signal is still given.
    Hidden {
        rssi_dbm: Option<i16>,
    },
    /// On the way: associating, authenticating, 4-way handshake …
    Connecting(String),
    /// Not connected; the supplicant state says why (DISCONNECTED, INACTIVE, SCANNING …).
    Disconnected(String),
}

impl WifiState {
    /// The supplicant state this was derived from, for the log.
    pub fn name(&self) -> &str {
        match self {
            WifiState::Connected(_) | WifiState::Hidden { .. } => "COMPLETED",
            WifiState::Connecting(s) | WifiState::Disconnected(s) => s,
        }
    }
}

pub fn interpret(raw: &RawWifi) -> WifiState {
    let state = raw.supplicant.trim().to_ascii_uppercase();
    match state.as_str() {
        "COMPLETED" => {
            let bssid = raw
                .bssid
                .as_deref()
                .and_then(parse_bssid)
                .filter(|b| !is_placeholder_bssid(b));
            let Some(bssid) = bssid else {
                return WifiState::Hidden {
                    rssi_dbm: valid_rssi(raw.rssi),
                };
            };
            WifiState::Connected(Link {
                ssid: clean_ssid(&raw.ssid),
                bssid,
                rssi_dbm: valid_rssi(raw.rssi),
                freq_mhz: valid_freq(raw.freq_mhz),
                standard: standard_from_android(raw.standard),
                // `getLinkSpeed()` is the transmit speed; the receive speed exists only from API 29
                tx_mbps: mbps(raw.tx_speed).or(mbps(raw.link_speed)),
                rx_mbps: mbps(raw.rx_speed),
            })
        }
        "ASSOCIATING" | "ASSOCIATED" | "AUTHENTICATING" | "FOUR_WAY_HANDSHAKE"
        | "GROUP_HANDSHAKE" => WifiState::Connecting(state),
        "" => WifiState::Disconnected("UNKNOWN".into()),
        _ => WifiState::Disconnected(state),
    }
}

impl Link {
    /// The connection card. Values Android did not give (signal, frequency, standard) are taken
    /// from the scan entry of the same access point if there is one; without either, `None` –
    /// nothing is guessed. The standard falls back to "a/b/g" only as the model's lowest value
    /// when neither Android nor the access point's IEs say anything.
    pub fn to_connection(
        &self,
        ipv4: Option<Ipv4Addr>,
        scan: Option<&ApEntry>,
    ) -> Option<ConnectionInfo> {
        let rssi = self.rssi_dbm.or(scan.map(|a| a.rssi_dbm))?;
        let freq_mhz = self.freq_mhz.or(scan.map(|a| a.freq_mhz))?;
        let band = Band::from_freq_mhz(freq_mhz);
        let standard = match (self.standard, scan.map(|a| a.standard)) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => WifiStandard::Legacy,
        };
        Some(ConnectionInfo {
            ssid: self
                .ssid
                .clone()
                .or_else(|| scan.and_then(|a| a.ssid.clone()))
                .unwrap_or_default(),
            bssid: self.bssid,
            ipv4,
            rssi_dbm: rssi,
            signal_pct: signal_pct(rssi),
            channel: band.channel_of(freq_mhz),
            freq_mhz,
            band,
            standard,
            rx_mbps: self.rx_mbps,
            tx_mbps: self.tx_mbps,
            link_width_mhz: None, // WifiInfo does not report it
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wifi_wabbit_core::models::NetworkCapabilities;

    fn connected() -> RawWifi {
        RawWifi {
            ssid: "\"Office\"".into(),
            bssid: Some("00:11:22:33:44:55".into()),
            rssi: -57,
            link_speed: 400,
            tx_speed: 866,
            rx_speed: 780,
            freq_mhz: 5180,
            standard: 5,
            supplicant: "COMPLETED".into(),
            security: Some(2),
        }
    }

    fn link(raw: &RawWifi) -> Link {
        match interpret(raw) {
            WifiState::Connected(l) => l,
            s => panic!("{s:?}"),
        }
    }

    #[test]
    fn a_complete_connection() {
        let c = link(&connected())
            .to_connection(Some(Ipv4Addr::new(10, 0, 0, 5)), None)
            .unwrap();
        assert_eq!(
            (c.ssid.as_str(), c.rssi_dbm, c.signal_pct, c.channel, c.band),
            ("Office", -57, 86, 36, Band::Ghz5)
        );
        assert_eq!(
            (c.tx_mbps, c.rx_mbps, c.standard),
            (Some(866.0), Some(780.0), WifiStandard::Wifi5)
        );
        assert_eq!(c.ipv4, Some(Ipv4Addr::new(10, 0, 0, 5)));
    }

    #[test]
    fn old_androids_have_only_one_link_speed_and_no_receive_speed() {
        let mut raw = connected();
        raw.tx_speed = -1;
        raw.rx_speed = -1;
        raw.standard = 0;
        let l = link(&raw);
        assert_eq!(
            (l.tx_mbps, l.rx_mbps, l.standard),
            (Some(400.0), None, None)
        );
    }

    #[test]
    fn hidden_name_and_bssid_mean_permission_missing() {
        let mut raw = connected();
        raw.ssid = "<unknown ssid>".into();
        raw.bssid = Some("02:00:00:00:00:00".into());
        assert_eq!(
            interpret(&raw),
            WifiState::Hidden {
                rssi_dbm: Some(-57)
            }
        );
        raw.bssid = None;
        assert_eq!(
            interpret(&raw),
            WifiState::Hidden {
                rssi_dbm: Some(-57)
            }
        );
    }

    #[test]
    fn an_unreadable_name_with_a_real_bssid_is_still_a_connection() {
        let mut raw = connected();
        raw.ssid = "<unknown ssid>".into();
        let l = link(&raw);
        assert_eq!(l.ssid, None);
        assert_eq!(l.to_connection(None, None).unwrap().ssid, "");
    }

    #[test]
    fn supplicant_states() {
        let mut raw = connected();
        for (name, connecting) in [
            ("ASSOCIATING", true),
            ("FOUR_WAY_HANDSHAKE", true),
            ("authenticating", true),
            ("DISCONNECTED", false),
            ("SCANNING", false),
            ("INACTIVE", false),
            ("INTERFACE_DISABLED", false),
        ] {
            raw.supplicant = name.into();
            let s = interpret(&raw);
            assert_eq!(matches!(s, WifiState::Connecting(_)), connecting, "{name}");
            assert!(matches!(
                s,
                WifiState::Connecting(_) | WifiState::Disconnected(_)
            ));
            assert_eq!(s.name(), name.to_ascii_uppercase());
        }
        raw.supplicant = String::new();
        assert_eq!(interpret(&raw), WifiState::Disconnected("UNKNOWN".into()));
    }

    #[test]
    fn missing_values_come_from_the_scan_entry_or_the_connection_is_refused() {
        let mut raw = connected();
        raw.rssi = -127;
        raw.freq_mhz = -1;
        raw.standard = 0;
        let l = link(&raw);
        assert!(
            l.to_connection(None, None).is_none(),
            "no signal and no frequency anywhere: nothing is invented"
        );
        let scan = ApEntry {
            bssid: l.bssid,
            ssid: Some("Office".into()),
            rssi_dbm: -61,
            channel: 36,
            freq_mhz: 5180,
            band: Band::Ghz5,
            standard: WifiStandard::Wifi6,
            caps: NetworkCapabilities::default(),
            radio: Default::default(),
            seen_ms_ago: Some(2000),
        };
        let c = l.to_connection(None, Some(&scan)).unwrap();
        assert_eq!(
            (c.rssi_dbm, c.freq_mhz, c.standard),
            (-61, 5180, WifiStandard::Wifi6)
        );
    }

    #[test]
    fn the_standard_is_a_g_only_when_nothing_says_otherwise() {
        let mut raw = connected();
        raw.standard = 0;
        assert_eq!(
            link(&raw).to_connection(None, None).unwrap().standard,
            WifiStandard::Legacy
        );
    }

    #[test]
    fn the_security_type_gives_the_suite_family_and_nothing_else() {
        let f = security_facts(&connected());
        assert_eq!(f.akm.as_deref(), Some("PSK"));
        assert_eq!((f.cipher, f.pmf, f.ft), (None, None, None));
        for (t, akm) in [
            (0, "none"),
            (1, "WEP"),
            (3, "802.1X"),
            (4, "SAE"),
            (5, "802.1X-SuiteB-192"),
            (6, "OWE"),
            (9, "802.1X"),
            (11, "802.1X"),
            (12, "802.1X"),
            (13, "DPP"),
        ] {
            assert_eq!(akm_of_security_type(t), Some(akm), "type {t}");
        }
        // unknown (-1), a value from a newer Android, and "not available" say nothing
        assert_eq!(akm_of_security_type(-1), None);
        assert_eq!(akm_of_security_type(99), None);
        let mut raw = connected();
        raw.security = None;
        assert!(security_facts(&raw).is_empty());
        // only while the link is up
        let mut raw = connected();
        raw.supplicant = "DISCONNECTED".into();
        assert!(security_facts(&raw).is_empty());
    }
}
