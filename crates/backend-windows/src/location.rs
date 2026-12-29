//! Windows 11 and the location setting.
//!
//! In Windows 11 24H2 and later the Native Wifi calls that involve a BSSID count as requests for
//! the location: `WlanGetNetworkBssList`, `WlanGetAvailableNetworkList`, `WlanQueryInterface` for
//! the current connection and `WlanScan`. They fail with `ERROR_ACCESS_DENIED` while the person
//! has not given location access – and with location switched off by a policy of the
//! organisation, nobody can. Every such call is also a request that Windows answers with its own
//! notice ("location is off"), so a program that polls them once a second makes Windows show it
//! again and again.
//!
//! [`LocationGate`] remembers the first refusal; until the person presses "Try again" or selects
//! the adapter again the backend does not call these functions any more. What Windows still tells
//! without location access – whether the adapter is connected, the signal, the channel – makes
//! the connection of [`hidden_connection`]: no Wi-Fi name, the access point `unknown`.

use std::net::Ipv4Addr;

use wifi_wabbit_core::models::{Band, Bssid, ConnectionInfo, WifiStandard};

use crate::util;

/// What the cards say while Windows refuses (`ConnectionMonitor::hidden`).
pub const HIDDEN: &str = "Windows hides the Wi-Fi name, the access point and the list of networks while location \
access is off (Settings → Privacy & security → Location: \"Location services\" and \"Let desktop apps \
access your location\"; a policy of your organisation can block it). Signal, channel, IP details and \
the checks still work. The program does not ask again – each request makes Windows show its location \
notice – until you press \"Try again\" or select the adapter again.";

/// Whether Windows has refused the calls that need location access.
#[derive(Debug, Default)]
pub struct LocationGate {
    blocked: bool,
}

impl LocationGate {
    /// The calls are not made while this is true.
    pub fn blocked(&self) -> bool {
        self.blocked
    }

    /// Windows answered a call with "access denied".
    pub fn denied(&mut self) {
        self.blocked = true;
    }

    /// A call that needs location access went through.
    pub fn granted(&mut self) {
        self.blocked = false;
    }

    /// The person asked again (or selected the adapter again): the next call is made.
    pub fn reset(&mut self) {
        self.blocked = false;
    }
}

/// The connection as far as Windows tells it without location access. `channel` is the number
/// `wlan_intf_opcode_channel_number` gave; 6 GHz channels cannot be told from 5 GHz ones by their
/// number (`util::freq_of_channel`), so the band can be wrong there.
pub fn hidden_connection(
    rssi_dbm: i32,
    channel: Option<u32>,
    ipv4: Option<Ipv4Addr>,
) -> ConnectionInfo {
    let freq_mhz = channel.and_then(util::freq_of_channel).unwrap_or(0);
    let band = Band::from_freq_mhz(freq_mhz);
    ConnectionInfo {
        ssid: String::new(),
        bssid: Bssid::UNKNOWN,
        ipv4,
        rssi_dbm: rssi_dbm.clamp(-127, 0) as i16,
        // the linear mapping Microsoft documents for wlanSignalQuality
        signal_pct: ((rssi_dbm + 100) * 2).clamp(0, 100) as u8,
        channel: band.channel_of(freq_mhz),
        freq_mhz,
        band,
        standard: WifiStandard::Legacy, // not told: the card says "unknown" for a hidden AP
        rx_mbps: None,
        tx_mbps: None,
        link_width_mhz: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_stays_closed_after_a_refusal_until_it_is_reset_or_a_call_goes_through() {
        let mut g = LocationGate::default();
        assert!(!g.blocked(), "the first call is made");
        g.denied();
        assert!(g.blocked());
        g.denied();
        assert!(g.blocked());
        g.reset();
        assert!(!g.blocked(), "Try again");
        g.denied();
        g.granted();
        assert!(!g.blocked(), "a call went through");
    }

    #[test]
    fn the_connection_without_names_keeps_signal_channel_and_address_and_says_nothing_else() {
        let ip = Some(Ipv4Addr::new(10, 1, 2, 3));
        let c = hidden_connection(-61, Some(36), ip);
        assert!(c.ssid.is_empty());
        assert!(c.bssid.is_unknown());
        assert_eq!(c.rssi_dbm, -61);
        assert_eq!(c.signal_pct, 78);
        assert_eq!((c.channel, c.freq_mhz, c.band), (36, 5180, Band::Ghz5));
        assert_eq!(c.ipv4, ip);
        assert!(c.rx_mbps.is_none() && c.tx_mbps.is_none() && c.link_width_mhz.is_none());
        let c = hidden_connection(-48, Some(6), None);
        assert_eq!((c.channel, c.freq_mhz, c.band), (6, 2437, Band::Ghz2_4));
        assert_eq!(c.signal_pct, 100, "above -50 dBm is 100 %");
        let c = hidden_connection(-120, None, None);
        assert_eq!(c.signal_pct, 0);
        assert_eq!(c.rssi_dbm, -120);
        assert_eq!(c.freq_mhz, 0, "no channel number: no frequency");
    }

    #[test]
    fn the_text_names_the_settings_and_the_way_back() {
        assert!(HIDDEN.contains("Location services"));
        assert!(HIDDEN.contains("Let desktop apps access your location"));
        assert!(HIDDEN.contains("Try again"));
    }
}
