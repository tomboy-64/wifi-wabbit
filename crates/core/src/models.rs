//! Plattformneutrale Datenmodelle.
//!
//! Leitregel: **Was eine Plattform nicht messen kann, ist `None` bzw.
//! `Feature::NotMeasurable` – niemals `0` oder `false`.** Damit kann weder
//! die UI noch das CSV eine Messung vortäuschen, die es nicht gibt.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Unix-Zeit in Millisekunden (UTC).
pub type TimestampMs = i64;

pub fn now_ms() -> TimestampMs {
    chrono::Utc::now().timestamp_millis()
}

/// Lokale Uhrzeit `HH:MM:SS` für Anzeige und Log.
pub fn fmt_time(ts: TimestampMs) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_millis_opt(ts)
        .single()
        .map(|t| t.format("%H:%M:%S").to_string())
        .unwrap_or_else(|| "--:--:--".into())
}

// ───────────────────────── Adapter ─────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterKind {
    Internal,
    UsbExternal,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterInfo {
    /// Stabile ID: Linux = Interface-Name, Windows = Interface-GUID, Android = "wlan0".
    pub id: String,
    pub name: String,
    pub kind: AdapterKind,
    pub mac: String,
}

// ───────────────────────── Funk-Basics ─────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Bssid(pub [u8; 6]);

impl fmt::Display for Bssid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = self.0;
        write!(
            f,
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            b[0], b[1], b[2], b[3], b[4], b[5]
        )
    }
}

impl Bssid {
    /// Kurzform für enge Layouts: die letzten 3 Oktette.
    pub fn short(&self) -> String {
        let b = self.0;
        format!("…{:02x}:{:02x}:{:02x}", b[3], b[4], b[5])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    Ghz2_4,
    Ghz5,
    Ghz6,
}

impl Band {
    pub fn from_freq_mhz(f: u32) -> Band {
        match f {
            0..=3000 => Band::Ghz2_4,
            3001..=5924 => Band::Ghz5,
            _ => Band::Ghz6,
        }
    }
    /// Kanalnummer aus der Mittenfrequenz (IEEE 802.11-Kanalraster).
    pub fn channel_of(&self, freq_mhz: u32) -> u16 {
        let ch = match self {
            Band::Ghz2_4 if freq_mhz == 2484 => 14,
            Band::Ghz2_4 => freq_mhz.saturating_sub(2407) / 5,
            Band::Ghz5 => freq_mhz.saturating_sub(5000) / 5,
            Band::Ghz6 if freq_mhz == 5935 => 2,
            Band::Ghz6 => freq_mhz.saturating_sub(5950) / 5,
        };
        ch as u16
    }

    pub fn label(&self) -> &'static str {
        match self {
            Band::Ghz2_4 => "2,4 GHz",
            Band::Ghz5 => "5 GHz",
            Band::Ghz6 => "6 GHz",
        }
    }
}

/// PHY-Generation. NetHawk zeigt „bis Wi-Fi 7 / Wi-Fi 8“ an.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WifiStandard {
    Legacy,
    Wifi4,
    Wifi5,
    Wifi6,
    Wifi7,
    Wifi8,
}

impl WifiStandard {
    pub fn label(&self) -> &'static str {
        match self {
            WifiStandard::Legacy => "a/b/g",
            WifiStandard::Wifi4 => "Wi-Fi 4",
            WifiStandard::Wifi5 => "Wi-Fi 5",
            WifiStandard::Wifi6 => "Wi-Fi 6",
            WifiStandard::Wifi7 => "Wi-Fi 7",
            WifiStandard::Wifi8 => "Wi-Fi 8",
        }
    }
}

// ───────────────────────── Capabilities (k/v/r) ─────────────────────────

/// Vier Zustände statt `bool`: „nicht messbar“ ist ein gültiges Ergebnis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    /// Direkt aus Beacon-IEs gelesen.
    Supported,
    /// IEs gelesen, Feature nicht angeboten.
    NotSupported,
    /// Aus Verhalten geschlossen (z. B. Roam-Dauer) – **keine Messung**.
    Inferred(bool),
    /// Auf dieser Plattform/mit diesen Daten nicht bestimmbar.
    NotMeasurable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkCapabilities {
    pub k: Feature,
    pub v: Feature,
    pub r: Feature,
    /// 802.11k: Neighbor-Report-Bit gesetzt?
    pub k_neighbor_report: Option<bool>,
    /// 802.11v: WNM-Sleep-Mode (Ext.-Cap.-Bit 17).
    pub v_wnm_sleep: Option<bool>,
    /// 802.11r: FT-over-DS (Mobility-Domain-IE, FT-Policy-Bit 0).
    pub r_over_ds: Option<bool>,
    pub mdid: Option<u16>,
}

impl Default for NetworkCapabilities {
    fn default() -> Self {
        Self {
            k: Feature::NotMeasurable,
            v: Feature::NotMeasurable,
            r: Feature::NotMeasurable,
            k_neighbor_report: None,
            v_wnm_sleep: None,
            r_over_ds: None,
            mdid: None,
        }
    }
}

// ───────────────────────── Verbindung / AP-Listen ─────────────────────────

#[derive(Clone, Debug)]
pub struct ConnectionInfo {
    pub ssid: String,
    pub bssid: Bssid,
    pub ipv4: Option<Ipv4Addr>,
    pub rssi_dbm: i16,
    /// 0–100, wie Windows `wlanSignalQuality` bzw. aus RSSI abgeleitet.
    pub signal_pct: u8,
    pub channel: u16,
    pub freq_mhz: u32,
    pub band: Band,
    pub standard: WifiStandard,
    pub rx_mbps: Option<f32>,
    pub tx_mbps: Option<f32>,
}

#[derive(Clone, Debug)]
pub struct ApEntry {
    pub bssid: Bssid,
    /// `None` = versteckte SSID.
    pub ssid: Option<String>,
    pub rssi_dbm: i16,
    pub channel: u16,
    pub freq_mhz: u32,
    pub band: Band,
    pub standard: WifiStandard,
    pub caps: NetworkCapabilities,
}

/// Inhalt des ausklappbaren „Netzwerk-Steckbriefs“.
#[derive(Clone, Debug, Default)]
pub struct NetworkDetails {
    pub mac: String,
    pub ipv6: Vec<Ipv6Addr>,
    pub subnet_mask: Option<Ipv4Addr>,
    pub dhcp_enabled: Option<bool>,
    pub dhcp_server: Option<IpAddr>,
    pub lease_obtained: Option<TimestampMs>,
    pub lease_expires: Option<TimestampMs>,
    pub gateways: Vec<IpAddr>,
    pub dns: Vec<IpAddr>,
    pub proxy: Option<String>,
    pub wpad: Option<String>,
}

// ───────────────────────── Zähler & Performance ─────────────────────────

/// Kumulative Zähler. `None` = auf dieser Plattform nicht lesbar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkStats {
    pub rx_bytes: Option<u64>,
    pub tx_bytes: Option<u64>,
    pub rx_errors: Option<u64>,
    pub tx_errors: Option<u64>,
    pub rx_dropped: Option<u64>,
    pub tx_dropped: Option<u64>,
    pub retries: Option<u64>,
    pub beacon_loss: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PerformanceSample {
    pub tcp_rtt_ms: Option<f32>,
    pub tcp_retrans_pct: Option<f32>,
    pub dns_latency_ms: Option<f32>,
}

// ───────────────────────── ReasonCodes ─────────────────────────

/// Wichtig: Die Zahlenräume sind **nicht** austauschbar.
/// Windows `WLAN_REASON_CODE` ist ein Microsoft-eigener Enum; der 802.11-
/// Reason-Code (z. B. 15 = 4-Way-Handshake-Timeout) ist etwas anderes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasonDomain {
    /// IEEE 802.11 Reason Code (Linux nl80211, wpa_supplicant).
    Ieee80211,
    /// Windows `WLAN_REASON_CODE`.
    WindowsWlan,
    /// Android `WifiManager.EXTRA_SUPPLICANT_ERROR`.
    AndroidSupplicant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReasonCode {
    pub domain: ReasonDomain,
    pub value: u32,
}

impl ReasonCode {
    pub fn describe(&self) -> String {
        match self.domain {
            ReasonDomain::Ieee80211 => {
                let t = match self.value {
                    1 => "unspezifiziert",
                    2 => "vorherige Authentifizierung ungültig",
                    3 => "Station verlässt BSS (Deauth)",
                    4 => "Inaktivität",
                    5 => "AP überlastet",
                    8 => "Station verlässt BSS (Disassoc)",
                    15 => "4-Way-Handshake-Timeout",
                    23 => "802.1X-Authentifizierung fehlgeschlagen",
                    34 => "schlechte Verbindungsqualität / Frame-Loss",
                    _ => "siehe IEEE 802.11 Tab. 9-49",
                };
                format!("802.11 #{} ({t})", self.value)
            }
            ReasonDomain::WindowsWlan => format!("WLAN-Reason 0x{:08X}", self.value),
            ReasonDomain::AndroidSupplicant => format!("Supplicant-Error {}", self.value),
        }
    }
}

// ───────────────────────── Aktive Prüfung ─────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum ProbeOutcome {
    Ok { rtt_ms: u32 },
    DnsError { duration_ms: u32 },
    TcpRefused { duration_ms: u32 },
    TlsError { duration_ms: u32, detail: String },
    Timeout { after_ms: u32 },
    HttpError { status: u16, rtt_ms: u32 },
}

impl ProbeOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, ProbeOutcome::Ok { .. })
    }
    pub fn label(&self) -> String {
        match self {
            ProbeOutcome::Ok { rtt_ms } => format!("OK · {rtt_ms} ms"),
            ProbeOutcome::DnsError { duration_ms } => format!("DNS-Fehler nach {duration_ms} ms"),
            ProbeOutcome::TcpRefused { duration_ms } => {
                format!("TCP abgelehnt nach {duration_ms} ms")
            }
            ProbeOutcome::TlsError { duration_ms, detail } => {
                format!("TLS-Fehler nach {duration_ms} ms ({detail})")
            }
            ProbeOutcome::Timeout { after_ms } => format!("Timeout nach {after_ms} ms"),
            ProbeOutcome::HttpError { status, rtt_ms } => format!("HTTP {status} · {rtt_ms} ms"),
        }
    }
    /// Kurzcode für CSV-Spalte.
    pub fn code(&self) -> &'static str {
        match self {
            ProbeOutcome::Ok { .. } => "ok",
            ProbeOutcome::DnsError { .. } => "dns_error",
            ProbeOutcome::TcpRefused { .. } => "tcp_refused",
            ProbeOutcome::TlsError { .. } => "tls_error",
            ProbeOutcome::Timeout { .. } => "timeout",
            ProbeOutcome::HttpError { .. } => "http_error",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kanal_aus_frequenz() {
        let ch = |f| Band::from_freq_mhz(f).channel_of(f);
        assert_eq!(ch(2412), 1);
        assert_eq!(ch(2437), 6);
        assert_eq!(ch(2484), 14);
        assert_eq!(ch(5180), 36);
        assert_eq!(ch(5500), 100);
        assert_eq!(ch(5955), 1);
        assert_eq!(ch(5935), 2);
        assert_eq!(ch(6135), 37);
    }
}
