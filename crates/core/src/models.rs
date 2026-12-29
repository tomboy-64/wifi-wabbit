//! Platform-neutral data models.
//!
//! Guiding rule: **What a platform cannot measure is `None` or
//! `Feature::NotMeasurable` – never `0` or `false`.** That way neither
//! the UI nor the CSV can fake a measurement that does not exist.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::localtime::LocalTime;

/// Unix time in milliseconds (UTC).
pub type TimestampMs = i64;

pub fn now_ms() -> TimestampMs {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Local time `HH:MM:SS` for display and log.
pub fn fmt_time(ts: TimestampMs) -> String {
    LocalTime::from_millis(ts)
        .map(|t| t.time())
        .unwrap_or_else(|| "--:--:--".into())
}

/// Like [`fmt_time`], plus the date when it is not today (a lease can be days old).
pub fn fmt_datetime(ts: TimestampMs) -> String {
    match LocalTime::from_millis(ts) {
        Some(t) if LocalTime::now().is_some_and(|now| now.same_day(&t)) => t.time(),
        Some(t) => t.date_time(),
        None => "--:--:--".into(),
    }
}

// ───────────────────────── Adapters ─────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterKind {
    Internal,
    UsbExternal,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterInfo {
    /// Stable ID: Linux = interface name, Windows = interface GUID, Android = "wlan0".
    pub id: String,
    pub name: String,
    pub kind: AdapterKind,
    pub mac: String,
}

// ───────────────────────── Radio basics ─────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Bssid(pub [u8; 6]);

impl fmt::Display for Bssid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_unknown() {
            return f.write_str("unknown");
        }
        let b = self.0;
        write!(
            f,
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            b[0], b[1], b[2], b[3], b[4], b[5]
        )
    }
}

impl Bssid {
    /// The access point of a connection that the platform does not name (Windows 11 while location
    /// access is off). No access point has the address 00:00:00:00:00:00, so it cannot be mixed up
    /// with one; it shows as "unknown" everywhere (UI, log, CSV).
    pub const UNKNOWN: Bssid = Bssid([0; 6]);

    pub fn is_unknown(&self) -> bool {
        self.0 == [0; 6]
    }

    /// Short form for narrow layouts: the last 3 octets.
    pub fn short(&self) -> String {
        if self.is_unknown() {
            return "unknown".into();
        }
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
    /// Channel number from the center frequency (IEEE 802.11 channel grid).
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
            Band::Ghz2_4 => "2.4 GHz",
            Band::Ghz5 => "5 GHz",
            Band::Ghz6 => "6 GHz",
        }
    }
}

/// PHY generation. NetHawk displays "up to Wi-Fi 7 / Wi-Fi 8".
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

/// Four states instead of `bool`: "not measurable" is a valid result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    /// Read directly from beacon IEs.
    Supported,
    /// IEs were read, feature not offered.
    NotSupported,
    /// Concluded from behavior (e.g. roam duration) – **not a measurement**.
    Inferred(bool),
    /// Not determinable on this platform/with this data.
    NotMeasurable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkCapabilities {
    pub k: Feature,
    pub v: Feature,
    pub r: Feature,
    /// 802.11k: Neighbor Report bit set (RM Enabled Capabilities, bit 1)?
    pub k_neighbor_report: Option<bool>,
    /// 802.11k: Beacon Report passive or active (RM Enabled Capabilities, bits 4 / 5)?
    pub k_beacon_report: Option<bool>,
    /// 802.11v: BSS Transition (Extended Capabilities, bit 19) – this is what `v` decides on.
    pub v_bss_transition: Option<bool>,
    /// 802.11v: WNM sleep mode (Ext. Cap. bit 17).
    pub v_wnm_sleep: Option<bool>,
    /// 802.11r: FT over DS (Mobility Domain IE, FT policy bit 0).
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
            k_beacon_report: None,
            v_bss_transition: None,
            v_wnm_sleep: None,
            r_over_ds: None,
            mdid: None,
        }
    }
}

// ───────────────────────── Radio side of a beacon ─────────────────────────

/// The Country element (802.11d) of a beacon: where the AP says it operates and
/// which channels it announces for that area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CountryInfo {
    /// ISO 3166 alpha-2 code as the AP announces it (`DE`; `XX` = not a country).
    pub code: String,
    /// Third octet of the element: `' '` indoors and outdoors, `'I'` indoor only,
    /// `'O'` outdoor only (anything else is shown as `' '`).
    pub environment: char,
    /// 20 MHz channel numbers of the sub-band triplets (2.4 and 5 GHz). Empty when the
    /// element carries none (6 GHz APs announce operating classes instead).
    pub channels: Vec<u16>,
}

/// The block of 20 MHz channels an AP occupies, read from its operation elements
/// (HT, VHT, HE 6 GHz, EHT).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelSpan {
    pub width_mhz: u16,
    /// First and last 20 MHz channel number inside the block (equal for 20 MHz).
    pub first: u16,
    pub last: u16,
    pub center_mhz: u32,
}

/// What a beacon says about the radio and the security, besides k/v/r. Each part is `None`
/// where the IEs are missing (e.g. Android before API 30) or do not carry it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RadioInfo {
    pub country: Option<CountryInfo>,
    pub span: Option<ChannelSpan>,
    /// The security the AP **offers** (RSN element). `None` = no RSN element: an open network,
    /// or the IEs are missing – the beacon alone cannot tell which.
    pub rsn: Option<RsnInfo>,
}

/// The RSN element (IEEE 802.11 9.4.2.24) of a beacon or of an association. Suites carry the
/// IEEE names (`PSK`, `SAE`, `FT-PSK`, `CCMP-128` …, see `ie_parser::akm_name`); a suite of
/// another vendor shows as `oui:type`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RsnInfo {
    /// Key management suites. A beacon lists all the AP accepts, an association request the one
    /// the client chose.
    pub akms: Vec<String>,
    /// Pairwise ciphers (same: offered, or chosen).
    pub pairwise: Vec<String>,
    /// Management frame protection: capable / required (RSN capabilities, bits 7 and 6).
    pub mfpc: bool,
    pub mfpr: bool,
}

/// What an association negotiated, as far as the platform shows it. `None` = not measurable on
/// this platform or with this driver – never "no".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssocFacts {
    /// The key management suite in use (`PSK`, `SAE`, `FT-PSK` …).
    pub akm: Option<String>,
    /// The pairwise cipher in use (`CCMP-128` …).
    pub cipher: Option<String>,
    /// Management frames are protected (PMF) on this link.
    pub pmf: Option<bool>,
    /// The association was a Fast Transition – **proven** by the exchange (an FT element with a
    /// non-zero MIC), not inferred from a duration. `Some(false)`: the exchange had none.
    pub ft: Option<bool>,
}

impl AssocFacts {
    /// Fills what is still empty here from `other`.
    pub fn fill_from(&mut self, other: &AssocFacts) {
        self.akm = self.akm.take().or_else(|| other.akm.clone());
        self.cipher = self.cipher.take().or_else(|| other.cipher.clone());
        self.pmf = self.pmf.or(other.pmf);
        self.ft = self.ft.or(other.ft);
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// What is known about the running association, for the connection card (`UiState::association`).
#[derive(Clone, Debug, PartialEq)]
pub struct AssocNow {
    /// The association counter of the CSV files (`assoc`).
    pub assoc: u64,
    pub bssid: Bssid,
    pub facts: AssocFacts,
}

// ───────────────────────── Connection / AP lists ─────────────────────────

#[derive(Clone, Debug)]
pub struct ConnectionInfo {
    pub ssid: String,
    pub bssid: Bssid,
    pub ipv4: Option<Ipv4Addr>,
    pub rssi_dbm: i16,
    /// 0–100, like Windows `wlanSignalQuality`, or derived from RSSI.
    pub signal_pct: u8,
    pub channel: u16,
    pub freq_mhz: u32,
    pub band: Band,
    pub standard: WifiStandard,
    pub rx_mbps: Option<f32>,
    pub tx_mbps: Option<f32>,
    /// Channel width of the link in MHz as the platform reports it for the rates in use (the
    /// wider of the last transmit and receive rate). Can be narrower than the channel the AP
    /// announces. `None` = the platform does not say.
    pub link_width_mhz: Option<u16>,
}

#[derive(Clone, Debug)]
pub struct ApEntry {
    pub bssid: Bssid,
    /// `None` = hidden SSID.
    pub ssid: Option<String>,
    pub rssi_dbm: i16,
    pub channel: u16,
    pub freq_mhz: u32,
    pub band: Band,
    pub standard: WifiStandard,
    pub caps: NetworkCapabilities,
    /// Country and occupied channel block from the beacon IEs.
    pub radio: RadioInfo,
    /// Age of the scan entry (when the OS last saw this AP). `None` = unknown
    /// (the entry is then treated as seen at scan time).
    pub seen_ms_ago: Option<u32>,
}

/// Content of the collapsible "network profile" (UI: "Network profile").
#[derive(Clone, Debug, Default)]
pub struct NetworkDetails {
    pub mac: String,
    /// Configured IPv4 / IPv6 addresses. Empty = none configured (shown as "none").
    pub ipv4: Vec<Ipv4Addr>,
    pub ipv6: Vec<Ipv6Addr>,
    pub subnet_mask: Option<Ipv4Addr>,
    pub dhcp_enabled: Option<bool>,
    pub dhcp_server: Option<IpAddr>,
    pub lease_obtained: Option<TimestampMs>,
    pub lease_expires: Option<TimestampMs>,
    pub gateways: Vec<IpAddr>,
    pub dns: Vec<IpAddr>,
    /// Outer `None` = not measurable on this platform; `Some(None)` = measured,
    /// none configured; `Some(Some(url))` = configured.
    pub proxy: Option<Option<String>>,
    /// Web Proxy Auto-Discovery (URL of the `wpad.dat` script announced via
    /// DHCP option 252). Same three-valued semantics as `proxy`.
    pub wpad: Option<Option<String>>,
    /// Where the DHCP values come from, or why they are missing (tooltip text).
    pub dhcp_note: Option<String>,
    /// Which places were checked for a proxy (tooltip text).
    pub proxy_note: Option<String>,
    /// The channels the adapter may use right now (regulatory domain applied).
    /// `None` = not measurable on this platform.
    pub adapter_channels: Option<AdapterChannels>,
    /// Bands the platform says the adapter does (`true`) or does not (`false`) support, for
    /// platforms that answer that but give no channel list (Android: `WifiManager`). A band
    /// that is not listed is unknown, not unsupported.
    pub adapter_bands: Vec<(Band, bool)>,
}

/// One channel as the adapter's driver lists it under the active regulatory domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdapterChannel {
    pub freq_mhz: u32,
    /// Switched off by the regulatory domain (or the driver).
    pub disabled: bool,
    /// "No initiating radiation": listening only, no probing, no AP.
    pub no_ir: bool,
    /// Radar detection (DFS) applies.
    pub radar: bool,
    pub indoor_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdapterChannels {
    /// Regulatory domain (`DE`, `00` = world) – `None` when the system did not say.
    pub regdomain: Option<String>,
    pub channels: Vec<AdapterChannel>,
}

// ───────────────────────── Counters & performance ─────────────────────────

/// Cumulative counters. `None` = not readable on this platform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkStats {
    pub rx_bytes: Option<u64>,
    pub tx_bytes: Option<u64>,
    /// Packets received / sent (all packets the interface counts, unicast and broadcast).
    pub rx_packets: Option<u64>,
    pub tx_packets: Option<u64>,
    pub rx_errors: Option<u64>,
    pub tx_errors: Option<u64>,
    pub rx_dropped: Option<u64>,
    pub tx_dropped: Option<u64>,
    pub retries: Option<u64>,
    pub beacon_loss: Option<u64>,
}

/// Passive performance values. `None` = not measurable; the counters say
/// *why* nothing is shown where that is a state rather than a failure.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PerformanceSample {
    pub tcp_rtt_ms: Option<f32>,
    pub tcp_retrans_pct: Option<f32>,
    /// TCP connections the TCP values are based on. `Some(0)` = measurable,
    /// but nothing is active right now.
    pub tcp_active: Option<u32>,
    /// How the values were obtained, or why they are missing (tooltip text).
    pub tcp_note: Option<String>,
}

// ───────────────────────── Reason codes ─────────────────────────

/// Important: the number spaces are **not** interchangeable.
/// Windows `WLAN_REASON_CODE` is a Microsoft-specific enum; the 802.11
/// reason code (e.g. 15 = 4-way handshake timeout) is something else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasonDomain {
    /// IEEE 802.11 reason code (Linux nl80211, wpa_supplicant).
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
                    1 => "unspecified",
                    2 => "previous authentication no longer valid",
                    3 => "station is leaving the BSS (deauth)",
                    4 => "inactivity",
                    5 => "AP overloaded",
                    8 => "station is leaving the BSS (disassoc)",
                    15 => "4-way handshake timeout",
                    23 => "802.1X authentication failed",
                    34 => "poor link quality / frame loss",
                    _ => "see IEEE 802.11 Table 9-49",
                };
                format!("802.11 #{} ({t})", self.value)
            }
            ReasonDomain::WindowsWlan => format!("WLAN reason 0x{:08X}", self.value),
            ReasonDomain::AndroidSupplicant => format!("Supplicant error {}", self.value),
        }
    }
}

// ───────────────────────── Active check ─────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum ProbeOutcome {
    /// The expected answer: `200`, or `204` for `…/generate_204`. The only result that ends a
    /// series after a connect early.
    Ok {
        rtt_ms: u32,
        status: u16,
    },
    /// Any other HTTP answer (`302`, `418`, `504`, a captive portal's `200` on `generate_204` …).
    /// The server – or a transparent proxy in the network – was reached; the code says more.
    Response {
        status: u16,
        rtt_ms: u32,
    },
    DnsError {
        duration_ms: u32,
    },
    TcpRefused {
        duration_ms: u32,
    },
    /// The TCP connection was made, but the TLS handshake was not accepted (an unknown issuer, a
    /// wrong name, an expired certificate or a clock that is off, an alert, a server that does not
    /// speak TLS). Something answered and the time is a result – the check just did not get the
    /// expected answer. `detail` is the reason.
    TlsError {
        duration_ms: u32,
        detail: String,
    },
    Timeout {
        after_ms: u32,
    },
    /// No usable answer: an invalid URL (`rtt_ms` 0) or an answer that was no HTTP status line.
    HttpError {
        status: u16,
        rtt_ms: u32,
    },
}

impl ProbeOutcome {
    /// The expected answer arrived.
    pub fn is_ok(&self) -> bool {
        matches!(self, ProbeOutcome::Ok { .. })
    }
    /// The server or a proxy answered with some HTTP status (expected or not).
    pub fn is_response(&self) -> bool {
        matches!(
            self,
            ProbeOutcome::Ok { .. } | ProbeOutcome::Response { .. }
        )
    }
    /// Something in the path answered, so the time is a result: an HTTP answer (expected or not)
    /// or a TLS handshake that was not accepted. Only the expected answer is green; the rest of
    /// these is yellow. A timeout, a failed name lookup, a refused connection and an unreadable
    /// answer are not an answer.
    pub fn is_answer(&self) -> bool {
        self.is_response() || matches!(self, ProbeOutcome::TlsError { .. })
    }
    /// Same result as `other` for the purpose of "has it changed": the kind and, for an
    /// HTTP answer, the status code – not the time it took.
    pub fn same_result(&self, other: &ProbeOutcome) -> bool {
        self.code() == other.code() && self.http_status() == other.http_status()
    }
    pub fn label(&self) -> String {
        match self {
            ProbeOutcome::Ok { rtt_ms, status } | ProbeOutcome::Response { status, rtt_ms } => {
                format!("{status} · {rtt_ms} ms")
            }
            ProbeOutcome::DnsError { duration_ms } => format!("DNS error after {duration_ms} ms"),
            ProbeOutcome::TcpRefused { duration_ms } => {
                format!("TCP refused after {duration_ms} ms")
            }
            ProbeOutcome::TlsError {
                duration_ms,
                detail,
            } => {
                format!("TLS error after {duration_ms} ms ({detail})")
            }
            ProbeOutcome::Timeout { after_ms } => format!("Timeout after {after_ms} ms"),
            ProbeOutcome::HttpError { rtt_ms: 0, .. } => "invalid URL".into(),
            ProbeOutcome::HttpError { rtt_ms, .. } => format!("no valid answer · {rtt_ms} ms"),
        }
    }
    /// For the table: the HTTP status with the time, or one word for what went wrong.
    pub fn short(&self) -> String {
        match self {
            ProbeOutcome::Ok { status, rtt_ms } | ProbeOutcome::Response { status, rtt_ms } => {
                format!("{status} · {rtt_ms} ms")
            }
            ProbeOutcome::DnsError { .. } => "DNS error".into(),
            ProbeOutcome::TcpRefused { .. } => "refused".into(),
            ProbeOutcome::TlsError { duration_ms, .. } => format!("TLS error · {duration_ms} ms"),
            ProbeOutcome::Timeout { .. } => "timeout".into(),
            ProbeOutcome::HttpError { rtt_ms: 0, .. } => "invalid URL".into(),
            ProbeOutcome::HttpError { .. } => "no valid answer".into(),
        }
    }
    /// Milliseconds from the start of the check until its result – whatever the result was
    /// (answer, error or timeout). For the CSV column `duration_ms`.
    pub fn duration_ms(&self) -> u32 {
        match self {
            ProbeOutcome::Ok { rtt_ms, .. }
            | ProbeOutcome::Response { rtt_ms, .. }
            | ProbeOutcome::HttpError { rtt_ms, .. } => *rtt_ms,
            ProbeOutcome::DnsError { duration_ms }
            | ProbeOutcome::TcpRefused { duration_ms }
            | ProbeOutcome::TlsError { duration_ms, .. } => *duration_ms,
            ProbeOutcome::Timeout { after_ms } => *after_ms,
        }
    }
    /// The HTTP status of the answer, if a valid status line arrived (`None` for network
    /// errors, an unreadable answer – the check reports `0` then – and an invalid URL).
    /// For the CSV column `status`.
    pub fn http_status(&self) -> Option<u16> {
        match self {
            ProbeOutcome::Ok { status, .. }
            | ProbeOutcome::Response { status, .. }
            | ProbeOutcome::HttpError { status, .. } => Some(*status).filter(|s| *s != 0),
            _ => None,
        }
    }
    /// Short code for the CSV column.
    pub fn code(&self) -> &'static str {
        match self {
            ProbeOutcome::Ok { .. } => "ok",
            ProbeOutcome::Response { .. } => "response",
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

    #[test]
    fn the_table_shows_the_code_of_every_answer_and_one_word_for_the_rest() {
        let ok = ProbeOutcome::Ok {
            rtt_ms: 24,
            status: 204,
        };
        let r504 = ProbeOutcome::Response {
            status: 504,
            rtt_ms: 80,
        };
        assert_eq!(ok.short(), "204 · 24 ms");
        assert_eq!(r504.short(), "504 · 80 ms");
        assert_eq!(ProbeOutcome::Timeout { after_ms: 1000 }.short(), "timeout");
        assert_eq!(
            ProbeOutcome::DnsError { duration_ms: 9 }.short(),
            "DNS error"
        );
        assert_eq!(
            ProbeOutcome::TcpRefused { duration_ms: 9 }.short(),
            "refused"
        );
        assert_eq!(
            ProbeOutcome::HttpError {
                status: 0,
                rtt_ms: 0
            }
            .short(),
            "invalid URL"
        );
        // a response is a result, but only the expected code is "ok"
        assert!(ok.is_ok() && !r504.is_ok());
        assert!(ok.is_response() && r504.is_response());
        assert!(!ProbeOutcome::Timeout { after_ms: 1 }.is_response());
        // a TLS handshake that was not accepted is an answer with a time, but no HTTP answer
        let tls = ProbeOutcome::TlsError {
            duration_ms: 31,
            detail: "invalid peer certificate: UnknownIssuer".into(),
        };
        assert!(tls.is_answer() && !tls.is_response() && !tls.is_ok());
        assert_eq!(tls.short(), "TLS error · 31 ms");
        assert!(r504.is_answer() && ok.is_answer());
        for no_answer in [
            ProbeOutcome::Timeout { after_ms: 1 },
            ProbeOutcome::DnsError { duration_ms: 1 },
            ProbeOutcome::TcpRefused { duration_ms: 1 },
            ProbeOutcome::HttpError {
                status: 0,
                rtt_ms: 1,
            },
        ] {
            assert!(!no_answer.is_answer(), "{no_answer:?}");
        }
        assert_eq!(r504.code(), "response");
        assert_eq!(r504.http_status(), Some(504));
    }
}
