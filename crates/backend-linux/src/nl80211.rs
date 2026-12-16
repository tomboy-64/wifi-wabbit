//! nl80211 constants, parsers and event decoder (pure functions on
//! bytes – testable without a socket).
//!
//! All numbers are verified against `linux/nl80211.h` (kernel 6.18).

use wifi_wabbit_core::events::DiagEvent;
use wifi_wabbit_core::ie_parser::{
    parse_assoc_ies, parse_capabilities, parse_radio, parse_ssid, parse_standard,
};
use wifi_wabbit_core::models::*;

use crate::netlink::{Attr, attrs, find};

pub const FAMILY: &str = "nl80211";
/// Multicast group for CONNECT/ROAM/DISCONNECT/AUTHENTICATE/ASSOCIATE/CQM.
pub const GROUP_MLME: &str = "mlme";

// Commands
pub const CMD_GET_INTERFACE: u8 = 5;
pub const CMD_GET_STATION: u8 = 17;
pub const CMD_GET_SCAN: u8 = 32;
pub const CMD_TRIGGER_SCAN: u8 = 33;
pub const CMD_AUTHENTICATE: u8 = 37;
pub const CMD_ASSOCIATE: u8 = 38;
pub const CMD_DEAUTHENTICATE: u8 = 39;
pub const CMD_DISASSOCIATE: u8 = 40;
pub const CMD_CONNECT: u8 = 46;
pub const CMD_ROAM: u8 = 47;
pub const CMD_DISCONNECT: u8 = 48;
pub const CMD_NOTIFY_CQM: u8 = 64;
pub const CMD_PORT_AUTHORIZED: u8 = 125;

// Attributes (top level)
pub const ATTR_WIPHY: u16 = 1;
pub const ATTR_IFINDEX: u16 = 3;
pub const ATTR_IFNAME: u16 = 4;
pub const ATTR_IFTYPE: u16 = 5;
pub const ATTR_MAC: u16 = 6;
pub const ATTR_STA_INFO: u16 = 21;
pub const ATTR_WIPHY_FREQ: u16 = 38;
pub const ATTR_BSS: u16 = 47;
pub const ATTR_FRAME: u16 = 51;
pub const ATTR_SSID: u16 = 52;
pub const ATTR_REASON_CODE: u16 = 54;
pub const ATTR_DISCONNECTED_BY_AP: u16 = 71;
pub const ATTR_STATUS_CODE: u16 = 72;
pub const ATTR_REQ_IE: u16 = 77;
pub const ATTR_RESP_IE: u16 = 78;
pub const ATTR_CQM: u16 = 94;

pub const IFTYPE_STATION: u32 = 2;

// NL80211_ATTR_CQM (nested)
pub const CQM_BEACON_LOSS_EVENT: u16 = 8;

// NL80211_ATTR_BSS (nested)
const BSS_BSSID: u16 = 1;
const BSS_FREQUENCY: u16 = 2;
const BSS_INFORMATION_ELEMENTS: u16 = 6;
const BSS_SIGNAL_MBM: u16 = 7;
const BSS_SIGNAL_UNSPEC: u16 = 8;
const BSS_STATUS: u16 = 9;
const BSS_SEEN_MS_AGO: u16 = 10;
const BSS_BEACON_IES: u16 = 11;
pub const BSS_STATUS_ASSOCIATED: u32 = 1;

// NL80211_ATTR_STA_INFO (nested)
const STA_RX_BYTES: u16 = 2;
const STA_TX_BYTES: u16 = 3;
const STA_SIGNAL: u16 = 7;
const STA_TX_BITRATE: u16 = 8;
const STA_TX_RETRIES: u16 = 11;
const STA_SIGNAL_AVG: u16 = 13;
const STA_RX_BITRATE: u16 = 14;
const STA_STA_FLAGS: u16 = 17;
const STA_BEACON_LOSS: u16 = 18;
const STA_RX_BYTES64: u16 = 23;
const STA_TX_BYTES64: u16 = 24;
// NL80211_STA_INFO_TX_RETRIES etc. are cumulative since association.

// enum nl80211_sta_flags: bit numbers in the `mask` / `set` of NL80211_STA_INFO_STA_FLAGS
const STA_FLAG_MFP: u32 = 4;

// NL80211_RATE_INFO_*
const RATE_BITRATE: u16 = 1;
const RATE_40_MHZ_WIDTH: u16 = 3;
const RATE_BITRATE32: u16 = 5;
const RATE_80_MHZ_WIDTH: u16 = 8;
const RATE_80P80_MHZ_WIDTH: u16 = 9;
const RATE_160_MHZ_WIDTH: u16 = 10;
const RATE_10_MHZ_WIDTH: u16 = 11;
const RATE_5_MHZ_WIDTH: u16 = 12;
const RATE_320_MHZ_WIDTH: u16 = 18;

// ───────────────────────── Interfaces ─────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Iface {
    pub ifindex: u32,
    pub name: String,
    pub iftype: u32,
    pub mac: Option<[u8; 6]>,
    /// SSID according to the kernel (only when connected).
    pub ssid: Option<String>,
}

pub fn parse_iface(a: &[u8]) -> Option<Iface> {
    Some(Iface {
        ifindex: find(a, ATTR_IFINDEX)?.u32()?,
        name: find(a, ATTR_IFNAME)?.cstr()?,
        iftype: find(a, ATTR_IFTYPE).and_then(|x| x.u32()).unwrap_or(0),
        mac: find(a, ATTR_MAC).and_then(|x| x.mac()),
        ssid: find(a, ATTR_SSID)
            .map(|x| String::from_utf8_lossy(x.data).into_owned())
            .filter(|s| !s.is_empty()),
    })
}

// ───────────────────────── BSS / Scan ─────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bss {
    pub bssid: [u8; 6],
    pub freq_mhz: u32,
    /// `SIGNAL_MBM` / 100. `None` if the driver delivers only the
    /// unit-less 0–100 scale (see `signal_unspec`).
    pub signal_dbm: Option<i16>,
    pub signal_unspec: Option<u8>,
    pub status: Option<u32>,
    pub seen_ms_ago: Option<u32>,
    pub ies: Vec<u8>,
    pub beacon_ies: Vec<u8>,
}

impl Bss {
    pub fn is_associated(&self) -> bool {
        self.status == Some(BSS_STATUS_ASSOCIATED)
    }

    /// IEs for the parser. `INFORMATION_ELEMENTS` comes from the most recently
    /// received frame (beacon **or** probe response); `BEACON_IES` only
    /// if both exist and differ. Capability IEs (RRM,
    /// Ext. Caps, MDE, RSN) are contained in both – we take what is there.
    pub fn best_ies(&self) -> &[u8] {
        if self.ies.is_empty() {
            &self.beacon_ies
        } else {
            &self.ies
        }
    }

    pub fn ssid(&self) -> Option<String> {
        parse_ssid(self.best_ies())
    }

    /// `None` if no dBm value exists. A 0–100 scale is **not**
    /// converted to dBm – that would be an invented measurement.
    pub fn to_ap_entry(&self) -> Option<ApEntry> {
        let rssi = self.signal_dbm?;
        let band = Band::from_freq_mhz(self.freq_mhz);
        let ies = self.best_ies();
        Some(ApEntry {
            bssid: Bssid(self.bssid),
            ssid: parse_ssid(ies),
            rssi_dbm: rssi,
            channel: band.channel_of(self.freq_mhz),
            freq_mhz: self.freq_mhz,
            band,
            standard: parse_standard(ies),
            caps: parse_capabilities(ies),
            radio: parse_radio(ies, self.freq_mhz),
            seen_ms_ago: self.seen_ms_ago,
        })
    }
}

/// One reply message of `GET_SCAN` (one BSS per message).
pub fn parse_bss(a: &[u8]) -> Option<Bss> {
    let nested = find(a, ATTR_BSS)?;
    let n = nested.data;
    let mbm = find(n, BSS_SIGNAL_MBM).and_then(|x| x.i32());
    Some(Bss {
        bssid: find(n, BSS_BSSID)?.mac()?,
        freq_mhz: find(n, BSS_FREQUENCY)?.u32()?,
        signal_dbm: mbm.map(|m| (m as f32 / 100.0).round() as i16),
        signal_unspec: find(n, BSS_SIGNAL_UNSPEC).and_then(|x| x.u8()),
        status: find(n, BSS_STATUS).and_then(|x| x.u32()),
        seen_ms_ago: find(n, BSS_SEEN_MS_AGO).and_then(|x| x.u32()),
        ies: find(n, BSS_INFORMATION_ELEMENTS)
            .map(|x| x.data.to_vec())
            .unwrap_or_default(),
        beacon_ies: find(n, BSS_BEACON_IES)
            .map(|x| x.data.to_vec())
            .unwrap_or_default(),
    })
}

// ───────────────────────── Station ─────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Station {
    pub mac: [u8; 6],
    pub signal_dbm: Option<i16>,
    pub signal_avg_dbm: Option<i16>,
    pub tx_mbps: Option<f32>,
    pub rx_mbps: Option<f32>,
    pub rx_bytes: Option<u64>,
    pub tx_bytes: Option<u64>,
    pub tx_retries: Option<u64>,
    pub beacon_loss: Option<u64>,
    /// Management frame protection in use on this link. `None` = the driver gives no flags
    /// (the mask does not name the bit).
    pub pmf: Option<bool>,
    /// Channel width of the last rates in MHz (the wider of transmit and receive), see
    /// [`rate_width_mhz`].
    pub width_mhz: Option<u16>,
}

fn rate_mbps(a: Attr<'_>) -> Option<f32> {
    let r = a.nested().collect::<Vec<_>>();
    // BITRATE32 (unit 100 kbit/s) is more precise than the 16-bit BITRATE.
    let v = r
        .iter()
        .find(|x| x.ty == RATE_BITRATE32)
        .and_then(|x| x.u32())
        .or_else(|| {
            r.iter()
                .find(|x| x.ty == RATE_BITRATE)
                .and_then(|x| x.u16())
                .map(u32::from)
        })?;
    Some(v as f32 / 10.0)
}

/// Channel width of the rate in `a`: the width flag that is set; no flag means 20 MHz (the kernel
/// sets none for legacy and 20 MHz HT/VHT/HE rates). `None` if the rate itself is missing – an
/// empty rate says nothing about the width. (80+80 MHz counts as 160, like the kernel does.)
fn rate_width_mhz(a: Attr<'_>) -> Option<u16> {
    let r = a.nested().collect::<Vec<_>>();
    r.iter()
        .any(|x| x.ty == RATE_BITRATE32 || x.ty == RATE_BITRATE)
        .then(|| {
            r.iter()
                .find_map(|x| match x.ty {
                    RATE_40_MHZ_WIDTH => Some(40),
                    RATE_80_MHZ_WIDTH => Some(80),
                    RATE_80P80_MHZ_WIDTH | RATE_160_MHZ_WIDTH => Some(160),
                    RATE_320_MHZ_WIDTH => Some(320),
                    RATE_10_MHZ_WIDTH => Some(10),
                    RATE_5_MHZ_WIDTH => Some(5),
                    _ => None,
                })
                .unwrap_or(20)
        })
}

/// A flag of `struct nl80211_sta_flag_update`: `None` where the mask does not name it.
fn sta_flag(d: &[u8], bit: u32) -> Option<bool> {
    let mask = u32::from_ne_bytes(d.get(0..4)?.try_into().ok()?);
    let set = u32::from_ne_bytes(d.get(4..8)?.try_into().ok()?);
    (mask & (1 << bit) != 0).then_some(set & (1 << bit) != 0)
}

pub fn parse_station(a: &[u8]) -> Option<Station> {
    let mac = find(a, ATTR_MAC)?.mac()?;
    let info = find(a, ATTR_STA_INFO)?;
    let mut s = Station {
        mac,
        ..Default::default()
    };
    let (mut tx_width, mut rx_width) = (None, None);
    for x in info.nested() {
        match x.ty {
            STA_SIGNAL => s.signal_dbm = x.i8().map(i16::from),
            STA_SIGNAL_AVG => s.signal_avg_dbm = x.i8().map(i16::from),
            STA_TX_BITRATE => {
                s.tx_mbps = rate_mbps(x);
                tx_width = rate_width_mhz(x);
            }
            STA_RX_BITRATE => {
                s.rx_mbps = rate_mbps(x);
                rx_width = rate_width_mhz(x);
            }
            STA_RX_BYTES64 => s.rx_bytes = x.u64(),
            STA_TX_BYTES64 => s.tx_bytes = x.u64(),
            STA_RX_BYTES if s.rx_bytes.is_none() => s.rx_bytes = x.u32().map(u64::from),
            STA_TX_BYTES if s.tx_bytes.is_none() => s.tx_bytes = x.u32().map(u64::from),
            STA_TX_RETRIES => s.tx_retries = x.u32().map(u64::from),
            STA_BEACON_LOSS => s.beacon_loss = x.u32().map(u64::from),
            // struct nl80211_sta_flag_update { u32 mask; u32 set; }: only a flag the mask names
            // is known
            STA_STA_FLAGS => s.pmf = sta_flag(x.data, STA_FLAG_MFP),
            _ => {}
        }
    }
    // an idle link can show a narrow rate in one direction: the wider one is the link's
    s.width_mhz = tx_width.max(rx_width);
    Some(s)
}

// ───────────────────────── 802.11-Frames (Little-Endian!) ─────────────────────────

/// Management-Frame: fc(2) dur(2) addr1(6) addr2(6) addr3(6) seq(2) …
/// Returns `(addr2 = sender, addr3 = BSSID)`.
pub fn frame_sa_bssid(f: &[u8]) -> Option<([u8; 6], [u8; 6])> {
    if f.len() < 24 {
        return None;
    }
    Some((f[10..16].try_into().ok()?, f[16..22].try_into().ok()?))
}

/// Deauth/disassoc body starts with the reason code (LE) at byte 24.
pub fn frame_reason(f: &[u8]) -> Option<u16> {
    Some(u16::from_le_bytes(f.get(24..26)?.try_into().ok()?))
}

/// (Re-)association response: Capability(2) Status(2) AID(2) – status at 26.
pub fn assoc_resp_status(f: &[u8]) -> Option<u16> {
    Some(u16::from_le_bytes(f.get(26..28)?.try_into().ok()?))
}

/// Where the IEs of a (re-)association response frame start: the 24-byte header, then
/// Capability(2) Status(2) AID(2).
const ASSOC_RESP_IES: usize = 30;

/// What the IEs of the request and of the response show, see `ie_parser::parse_assoc_ies`.
/// The request names the client's choice (key suite, cipher); both may carry the FT elements.
/// A mac80211 interface that wpa_supplicant drives reports only the response frame, and only
/// a Fast Transition puts an RSN element into it – then the suites are empty.
fn ies_facts(req: Option<&[u8]>, resp: Option<&[u8]>) -> AssocFacts {
    let mut f = req.map(parse_assoc_ies).unwrap_or_default();
    if let Some(r) = resp {
        let r = parse_assoc_ies(r);
        // a Fast Transition shows in the request or in the response
        f.ft = match (f.ft, r.ft) {
            (Some(a), Some(b)) => Some(a || b),
            (a, b) => a.or(b),
        };
        f.fill_from(&r);
    }
    f
}

// ───────────────────────── Ereignis-Decoder ─────────────────────────

/// Time window in which reconnecting to a *different* AP after leaving
/// counts as a roam (instead of a fresh connection).
const ROAM_GAP_MS: i64 = 5_000;

/// State machine: nl80211 MLME messages ⇒ `DiagEvent`.
///
/// **Roam duration deliberately stays `None`.** Kernel events end with
/// ASSOCIATE/CONNECT/ROAM; the 4-way handshake follows over the
/// control-port frames and does not appear as a multicast event (except on
/// handshake-offload drivers, `PORT_AUTHORIZED`). A "duration" measured this
/// way would be only the association phase and would mislead the correlator's
/// FT heuristic (<100 ms = FT). The association phase is instead
/// emitted as `SupplicantState` text.
pub struct EventDecoder {
    ifindex: u32,
    assoc: Option<Bssid>,
    assoc_ts: Option<i64>,
    ssid: String,
    leave: Option<(i64, Bssid, Option<ReasonCode>)>,
    auth: Option<(i64, Bssid)>,
}

fn ieee_reason(v: u16) -> ReasonCode {
    ReasonCode {
        domain: ReasonDomain::Ieee80211,
        value: v as u32,
    }
}

impl EventDecoder {
    pub fn new(ifindex: u32) -> Self {
        Self {
            ifindex,
            assoc: None,
            assoc_ts: None,
            ssid: String::new(),
            leave: None,
            auth: None,
        }
    }

    /// Initial state on subscribing (currently associated AP, if any).
    pub fn seed(&mut self, bssid: Bssid, ssid: String) {
        self.assoc = Some(bssid);
        self.ssid = ssid;
    }

    /// `facts`: what the exchange itself showed (IEs of the request / response), sent just
    /// before the `Connect` or `Roam` it belongs to.
    fn on_associated(
        &mut self,
        ts: i64,
        new: Bssid,
        ssid: Option<String>,
        facts: AssocFacts,
        out: &mut Vec<DiagEvent>,
    ) {
        let phase = self
            .auth
            .take()
            .filter(|(_, b)| *b == new)
            .map(|(t, _)| (ts - t).max(0));
        if let Some(s) = ssid.filter(|s| !s.is_empty()) {
            self.ssid = s;
        }
        if self.assoc == Some(new) {
            return; // re-association at the same AP: no roam
        }
        let recent = self.leave.filter(|(t, _, _)| ts - *t <= ROAM_GAP_MS);
        let from = self.assoc.or(recent.map(|(_, b, _)| b));
        if !facts.is_empty() {
            out.push(DiagEvent::Association {
                ts,
                bssid: new,
                facts,
            });
        }
        match from {
            Some(f) if f != new => out.push(DiagEvent::Roam {
                ts,
                from: f,
                to: new,
                reason: recent.and_then(|(_, _, r)| r),
                duration_ms: None,
            }),
            _ => out.push(DiagEvent::Connect {
                ts,
                bssid: new,
                ssid: self.ssid.clone(),
            }),
        }
        if let Some(p) = phase {
            out.push(DiagEvent::SupplicantState {
                ts,
                state: format!("Association phase {p} ms (without 4-way handshake)"),
            });
        }
        self.assoc = Some(new);
        self.assoc_ts = Some(ts);
        self.leave = None;
    }

    fn on_leave(
        &mut self,
        ts: i64,
        reason: Option<u16>,
        locally: Option<bool>,
        out: &mut Vec<DiagEvent>,
    ) {
        let Some(b) = self.assoc.take() else { return };
        let reason = reason.map(ieee_reason);
        out.push(DiagEvent::Disconnect {
            ts,
            bssid: Some(b),
            reason,
            locally_generated: locally,
        });
        self.leave = Some((ts, b, reason));
        self.assoc_ts = None;
    }

    /// Processes a message of the MLME group. `ts` = receive time.
    pub fn feed(&mut self, ts: i64, cmd: u8, a: &[u8]) -> Vec<DiagEvent> {
        let mut out = Vec::new();
        if find(a, ATTR_IFINDEX).and_then(|x| x.u32()) != Some(self.ifindex) {
            return out; // other interface (the group is system-wide)
        }
        let mac = || find(a, ATTR_MAC).and_then(|x| x.mac()).map(Bssid);
        let frame = || find(a, ATTR_FRAME).map(|x| x.data);
        match cmd {
            CMD_CONNECT => {
                let status = find(a, ATTR_STATUS_CODE).and_then(|x| x.u16()).unwrap_or(0);
                if status != 0 {
                    out.push(DiagEvent::SupplicantState {
                        ts,
                        state: format!("Connection attempt rejected (802.11 status {status})"),
                    });
                } else if let Some(b) = mac() {
                    let req = find(a, ATTR_REQ_IE).map(|x| x.data);
                    let ssid = req.and_then(parse_ssid);
                    let facts = ies_facts(req, find(a, ATTR_RESP_IE).map(|x| x.data));
                    self.on_associated(ts, b, ssid, facts, &mut out);
                }
            }
            CMD_ROAM => {
                if let Some(b) = mac() {
                    let facts = ies_facts(
                        find(a, ATTR_REQ_IE).map(|x| x.data),
                        find(a, ATTR_RESP_IE).map(|x| x.data),
                    );
                    self.on_associated(ts, b, None, facts, &mut out);
                }
            }
            CMD_AUTHENTICATE => {
                if let Some((_, b)) = frame().and_then(frame_sa_bssid) {
                    let b = Bssid(b);
                    if self.assoc != Some(b) && self.auth.map(|(_, x)| x) != Some(b) {
                        self.auth = Some((ts, b));
                    }
                }
            }
            CMD_ASSOCIATE => {
                if let Some(f) = frame()
                    && let Some((_, b)) = frame_sa_bssid(f)
                    && let Some(status) = assoc_resp_status(f)
                {
                    if status != 0 {
                        self.auth = None;
                        out.push(DiagEvent::SupplicantState {
                            ts,
                            state: format!("Association rejected (802.11 status {status})"),
                        });
                    } else {
                        let facts = ies_facts(None, f.get(ASSOC_RESP_IES..));
                        self.on_associated(ts, Bssid(b), None, facts, &mut out);
                    }
                }
            }
            CMD_DISCONNECT => {
                let reason = find(a, ATTR_REASON_CODE).and_then(|x| x.u16());
                let by_ap = find(a, ATTR_DISCONNECTED_BY_AP).is_some();
                self.on_leave(ts, reason, Some(!by_ap), &mut out);
            }
            CMD_DEAUTHENTICATE | CMD_DISASSOCIATE => {
                if let Some(f) = frame()
                    && let Some((sa, bssid)) = frame_sa_bssid(f)
                    && self.assoc == Some(Bssid(bssid))
                {
                    self.on_leave(ts, frame_reason(f), Some(sa != bssid), &mut out);
                }
            }
            CMD_PORT_AUTHORIZED => {
                if mac().is_some() && mac() == self.assoc {
                    let since = self
                        .assoc_ts
                        .map(|t| format!(" ({} ms after association)", (ts - t).max(0)));
                    out.push(DiagEvent::SupplicantState {
                        ts,
                        state: format!("Port authorized{}", since.unwrap_or_default()),
                    });
                }
            }
            CMD_NOTIFY_CQM => {
                // Nested: ATTR_CQM { CQM_BEACON_LOSS_EVENT (flag) }
                if let Some(c) = find(a, ATTR_CQM)
                    && attrs(c.data).any(|x| x.ty == CQM_BEACON_LOSS_EVENT)
                {
                    out.push(DiagEvent::BeaconLoss { ts });
                }
            }
            _ => {}
        }
        out
    }
}

// ───────────────────────── Channels of the adapter (wiphy) ─────────────────────────

pub const CMD_GET_WIPHY: u8 = 1;
pub const CMD_GET_REG: u8 = 31;
const ATTR_WIPHY_BANDS: u16 = 22;
pub const ATTR_REG_ALPHA2: u16 = 33;
/// Flag attribute: the kernel splits the (large) wiphy description over several messages.
pub const ATTR_SPLIT_WIPHY_DUMP: u16 = 174;
const BAND_ATTR_FREQS: u16 = 1;
const FREQ_ATTR_FREQ: u16 = 1;
const FREQ_ATTR_DISABLED: u16 = 2;
const FREQ_ATTR_NO_IR: u16 = 3;
const FREQ_ATTR_RADAR: u16 = 5;
const FREQ_ATTR_INDOOR_ONLY: u16 = 14;

/// Index of the wiphy a `GET_WIPHY` message describes.
pub fn wiphy_index(a: &[u8]) -> Option<u32> {
    find(a, ATTR_WIPHY)?.u32()
}

/// The channels listed in one `GET_WIPHY` message, with the flags the active regulatory
/// domain put on them. Bands and frequencies are nested lists (indexed, not typed).
pub fn parse_wiphy_channels(a: &[u8]) -> Vec<AdapterChannel> {
    let Some(bands) = find(a, ATTR_WIPHY_BANDS) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for band in bands.nested() {
        let Some(freqs) = find(band.data, BAND_ATTR_FREQS) else {
            continue;
        };
        for f in freqs.nested() {
            let Some(freq_mhz) = find(f.data, FREQ_ATTR_FREQ).and_then(|x| x.u32()) else {
                continue;
            };
            let flag = |ty| find(f.data, ty).is_some();
            out.push(AdapterChannel {
                freq_mhz,
                disabled: flag(FREQ_ATTR_DISABLED),
                no_ir: flag(FREQ_ATTR_NO_IR),
                radar: flag(FREQ_ATTR_RADAR),
                indoor_only: flag(FREQ_ATTR_INDOOR_ONLY),
            });
        }
    }
    out
}

/// Joins the parts of a split dump: one entry per frequency (flags added up), sorted.
pub fn merge_channels(parts: impl IntoIterator<Item = AdapterChannel>) -> Vec<AdapterChannel> {
    let mut by_freq: std::collections::BTreeMap<u32, AdapterChannel> = Default::default();
    for c in parts {
        by_freq
            .entry(c.freq_mhz)
            .and_modify(|e| {
                e.disabled |= c.disabled;
                e.no_ir |= c.no_ir;
                e.radar |= c.radar;
                e.indoor_only |= c.indoor_only;
            })
            .or_insert(c);
    }
    by_freq.into_values().collect()
}

/// Country code of a `GET_REG` reply (`00` = world domain, `99` = driver-specific).
pub fn parse_reg_alpha2(a: &[u8]) -> Option<String> {
    let s = find(a, ATTR_REG_ALPHA2)?.cstr()?;
    (s.len() == 2).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netlink::{put_attr, put_cstr, put_nested, put_u32};

    const AP1: [u8; 6] = [0x02, 0, 0, 0, 0, 0x01];
    const AP2: [u8; 6] = [0x02, 0, 0, 0, 0, 0x02];
    const IFX: u32 = 4;

    fn tlv(id: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![id, body.len() as u8];
        v.extend_from_slice(body);
        v
    }

    fn bss_msg(
        bssid: [u8; 6],
        freq: u32,
        mbm: Option<i32>,
        status: Option<u32>,
        ies: &[u8],
    ) -> Vec<u8> {
        let mut n = Vec::new();
        put_attr(&mut n, BSS_BSSID, &bssid);
        put_u32(&mut n, BSS_FREQUENCY, freq);
        if let Some(m) = mbm {
            put_attr(&mut n, BSS_SIGNAL_MBM, &m.to_ne_bytes());
        }
        if let Some(s) = status {
            put_u32(&mut n, BSS_STATUS, s);
        }
        put_attr(&mut n, BSS_INFORMATION_ELEMENTS, ies);
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_IFINDEX, IFX);
        put_nested(&mut a, ATTR_BSS, &n);
        a
    }

    #[test]
    fn bss_wird_zu_apentry_mit_caps_und_standard() {
        let mut ies = tlv(0, b"Corp");
        ies.extend(tlv(45, &[0; 26])); // HT
        ies.extend(tlv(191, &[0; 12])); // VHT
        ies.extend(tlv(70, &[0b10, 0, 0, 0, 0])); // RRM: Neighbor Report
        ies.extend(tlv(127, &[0, 0, 0b0000_1000])); // Ext Caps: bit 19 = BSS Transition
        let b = parse_bss(&bss_msg(AP1, 5500, Some(-6350), Some(1), &ies)).unwrap();
        assert!(b.is_associated());
        let e = b.to_ap_entry().unwrap();
        assert_eq!(e.ssid.as_deref(), Some("Corp"));
        assert_eq!(e.rssi_dbm, -64); // -63.5 dBm rounded (away from 0)
        assert_eq!((e.channel, e.band), (100, Band::Ghz5));
        assert_eq!(e.standard, WifiStandard::Wifi5);
        assert_eq!(e.caps.k, Feature::Supported);
        assert_eq!(e.caps.v, Feature::Supported);
        // 802.11r: neither MDE nor FT AKM in the IEs ⇒ "not offered", not "not measurable"
        assert_eq!(e.caps.r, Feature::NotSupported);
    }

    #[test]
    fn bss_ohne_ies_ist_nicht_messbar_statt_nicht_unterstuetzt() {
        let b = parse_bss(&bss_msg(AP2, 2437, Some(-5000), None, &[])).unwrap();
        let e = b.to_ap_entry().unwrap();
        assert_eq!(e.ssid, None);
        assert_eq!(e.caps.k, Feature::NotMeasurable);
        assert_eq!(e.caps.v, Feature::NotMeasurable);
        assert_eq!(e.caps.r, Feature::NotMeasurable);
        assert_eq!((e.channel, e.band), (6, Band::Ghz2_4));
    }

    #[test]
    fn bss_ohne_dbm_wird_nicht_erfunden() {
        let b = parse_bss(&bss_msg(AP1, 2412, None, None, &[])).unwrap();
        assert!(b.signal_dbm.is_none());
        assert!(b.to_ap_entry().is_none());
        assert!(parse_bss(&[]).is_none());
    }

    #[test]
    fn beacon_ies_als_rueckfall() {
        let mut n = Vec::new();
        put_attr(&mut n, BSS_BSSID, &AP1);
        put_u32(&mut n, BSS_FREQUENCY, 2412);
        put_attr(&mut n, BSS_BEACON_IES, &tlv(0, b"B"));
        let mut a = Vec::new();
        put_nested(&mut a, ATTR_BSS, &n);
        assert_eq!(parse_bss(&a).unwrap().ssid().as_deref(), Some("B"));
    }

    fn rate(v32: u32) -> Vec<u8> {
        let mut r = Vec::new();
        put_attr(&mut r, RATE_BITRATE, &(v32 as u16).to_ne_bytes());
        put_u32(&mut r, RATE_BITRATE32, v32);
        r
    }

    #[test]
    fn station_zaehler_und_raten() {
        let mut info = Vec::new();
        put_attr(&mut info, STA_SIGNAL, &[(-61i8) as u8]);
        put_attr(&mut info, STA_SIGNAL_AVG, &[(-63i8) as u8]);
        put_nested(&mut info, STA_TX_BITRATE, &rate(8667)); // 866.7 Mbit/s
        put_nested(&mut info, STA_RX_BITRATE, &rate(1300));
        put_attr(&mut info, STA_RX_BYTES, &7u32.to_ne_bytes()); // 32-bit
        put_attr(&mut info, STA_RX_BYTES64, &5_000_000_000u64.to_ne_bytes()); // wins
        put_attr(&mut info, STA_TX_BYTES64, &42u64.to_ne_bytes());
        put_u32(&mut info, STA_TX_RETRIES, 12);
        put_u32(&mut info, STA_BEACON_LOSS, 1);
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_IFINDEX, IFX);
        put_attr(&mut a, ATTR_MAC, &AP1);
        put_nested(&mut a, ATTR_STA_INFO, &info);
        let s = parse_station(&a).unwrap();
        assert_eq!(s.mac, AP1);
        assert_eq!((s.signal_dbm, s.signal_avg_dbm), (Some(-61), Some(-63)));
        assert_eq!(s.tx_mbps, Some(866.7));
        assert_eq!(s.rx_mbps, Some(130.0));
        assert_eq!(s.rx_bytes, Some(5_000_000_000));
        assert_eq!(s.tx_bytes, Some(42));
        assert_eq!((s.tx_retries, s.beacon_loss), (Some(12), Some(1)));
    }

    #[test]
    fn station_ohne_zaehler_laesst_felder_leer() {
        let mut info = Vec::new();
        put_attr(&mut info, STA_SIGNAL, &[(-70i8) as u8]);
        let mut a = Vec::new();
        put_attr(&mut a, ATTR_MAC, &AP1);
        put_nested(&mut a, ATTR_STA_INFO, &info);
        let s = parse_station(&a).unwrap();
        assert_eq!(s.tx_retries, None);
        assert_eq!(s.beacon_loss, None);
        assert_eq!(s.rx_bytes, None);
    }

    #[test]
    fn interface_mit_ssid() {
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_IFINDEX, 3);
        put_cstr(&mut a, ATTR_IFNAME, "wlan0");
        put_u32(&mut a, ATTR_IFTYPE, IFTYPE_STATION);
        put_attr(&mut a, ATTR_MAC, &AP2);
        put_attr(&mut a, ATTR_SSID, b"Corp");
        let i = parse_iface(&a).unwrap();
        assert_eq!((i.name.as_str(), i.ifindex, i.iftype), ("wlan0", 3, 2));
        assert_eq!(i.ssid.as_deref(), Some("Corp"));
        assert!(parse_iface(&[]).is_none());
    }

    // ── Frames & Decoder ──

    fn mgmt(sa: [u8; 6], bssid: [u8; 6], body: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8; 24];
        f[10..16].copy_from_slice(&sa);
        f[16..22].copy_from_slice(&bssid);
        f.extend_from_slice(body);
        f
    }

    fn ev(cmd_attrs: Vec<(u16, Vec<u8>)>) -> Vec<u8> {
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_IFINDEX, IFX);
        for (t, d) in cmd_attrs {
            put_attr(&mut a, t, &d);
        }
        a
    }

    fn assoc_resp(status: u16) -> Vec<u8> {
        let mut b = vec![0x11, 0x04]; // Capability
        b.extend_from_slice(&status.to_le_bytes());
        b.extend_from_slice(&[1, 0xC0]); // AID
        mgmt(AP2, AP2, &b)
    }

    #[test]
    fn frame_felder_sind_little_endian() {
        let f = mgmt(AP1, AP1, &15u16.to_le_bytes());
        assert_eq!(frame_reason(&f), Some(15));
        let (sa, b) = frame_sa_bssid(&f).unwrap();
        assert_eq!((sa, b), (AP1, AP1));
        assert_eq!(frame_reason(&f[..25]), None);
        assert_eq!(frame_sa_bssid(&f[..20]), None);
        assert_eq!(assoc_resp_status(&assoc_resp(17)), Some(17));
    }

    #[test]
    fn roam_ueber_auth_assoc_ohne_dauer_aber_mit_assoziationsphase() {
        let mut d = EventDecoder::new(IFX);
        d.seed(Bssid(AP1), "Corp".into());
        let auth = ev(vec![(ATTR_FRAME, mgmt(AP2, AP2, &[0; 6]))]);
        assert!(d.feed(1_000, CMD_AUTHENTICATE, &auth).is_empty());
        let assoc = ev(vec![(ATTR_FRAME, assoc_resp(0))]);
        let out = d.feed(1_030, CMD_ASSOCIATE, &assoc);
        assert_eq!(
            out[0],
            DiagEvent::Roam {
                ts: 1_030,
                from: Bssid(AP1),
                to: Bssid(AP2),
                reason: None,
                duration_ms: None
            }
        );
        match &out[1] {
            DiagEvent::SupplicantState { state, .. } => assert!(state.contains("30 ms"), "{state}"),
            e => panic!("{e:?}"),
        }
        // Deauth of the *old* AP after the roam must trigger nothing
        let da = ev(vec![(ATTR_FRAME, mgmt(AP1, AP1, &3u16.to_le_bytes()))]);
        assert!(d.feed(1_040, CMD_DEAUTHENTICATE, &da).is_empty());
    }

    #[test]
    fn deauth_vom_ap_dann_neuer_ap_ist_roam_mit_grund() {
        let mut d = EventDecoder::new(IFX);
        d.seed(Bssid(AP1), "Corp".into());
        let da = ev(vec![(ATTR_FRAME, mgmt(AP1, AP1, &34u16.to_le_bytes()))]);
        let out = d.feed(5_000, CMD_DEAUTHENTICATE, &da);
        assert_eq!(
            out,
            vec![DiagEvent::Disconnect {
                ts: 5_000,
                bssid: Some(Bssid(AP1)),
                reason: Some(ieee_reason(34)),
                locally_generated: Some(false),
            }]
        );
        // duplicate DISASSOC for the same AP is not reported again
        let dis = ev(vec![(ATTR_FRAME, mgmt(AP1, AP1, &8u16.to_le_bytes()))]);
        assert!(d.feed(5_001, CMD_DISASSOCIATE, &dis).is_empty());
        let out = d.feed(5_400, CMD_ASSOCIATE, &ev(vec![(ATTR_FRAME, assoc_resp(0))]));
        assert_eq!(
            out[0],
            DiagEvent::Roam {
                ts: 5_400,
                from: Bssid(AP1),
                to: Bssid(AP2),
                reason: Some(ieee_reason(34)),
                duration_ms: None
            }
        );
    }

    #[test]
    fn lokales_deauth_wird_als_lokal_markiert() {
        let mut d = EventDecoder::new(IFX);
        d.seed(Bssid(AP1), String::new());
        // sender ≠ BSSID ⇒ sent by the client
        let f = mgmt([0x0a; 6], AP1, &3u16.to_le_bytes());
        let out = d.feed(1, CMD_DEAUTHENTICATE, &ev(vec![(ATTR_FRAME, f)]));
        assert!(matches!(
            out[0],
            DiagEvent::Disconnect {
                locally_generated: Some(true),
                ..
            }
        ));
    }

    #[test]
    fn spaeter_neuer_ap_ist_frische_verbindung() {
        let mut d = EventDecoder::new(IFX);
        d.seed(Bssid(AP1), "Corp".into());
        let dc = ev(vec![(ATTR_REASON_CODE, 3u16.to_ne_bytes().to_vec())]); // local: no BY_AP flag
        let out = d.feed(0, CMD_DISCONNECT, &dc);
        assert!(matches!(
            out[0],
            DiagEvent::Disconnect {
                locally_generated: Some(true),
                ..
            }
        ));
        let mut req = Vec::new();
        req.extend(tlv(0, b"Corp"));
        let c = ev(vec![
            (ATTR_MAC, AP2.to_vec()),
            (ATTR_STATUS_CODE, 0u16.to_ne_bytes().to_vec()),
            (ATTR_REQ_IE, req),
        ]);
        let out = d.feed(60_000, CMD_CONNECT, &c);
        assert_eq!(
            out,
            vec![
                // the request has IEs and none is a Fast Transition element: proven "no FT"
                DiagEvent::Association {
                    ts: 60_000,
                    bssid: Bssid(AP2),
                    facts: AssocFacts {
                        ft: Some(false),
                        ..AssocFacts::default()
                    }
                },
                DiagEvent::Connect {
                    ts: 60_000,
                    bssid: Bssid(AP2),
                    ssid: "Corp".into()
                }
            ]
        );
    }

    #[test]
    fn disconnect_durch_ap_flag() {
        let mut d = EventDecoder::new(IFX);
        d.seed(Bssid(AP1), String::new());
        let mut a = ev(vec![(ATTR_REASON_CODE, 15u16.to_ne_bytes().to_vec())]);
        put_attr(&mut a, ATTR_DISCONNECTED_BY_AP, &[]);
        let out = d.feed(9, CMD_DISCONNECT, &a);
        assert_eq!(
            out[0],
            DiagEvent::Disconnect {
                ts: 9,
                bssid: Some(Bssid(AP1)),
                reason: Some(ieee_reason(15)),
                locally_generated: Some(false)
            }
        );
        // Disconnect without a known connection: invent nothing
        assert!(d.feed(10, CMD_DISCONNECT, &a).is_empty());
    }

    #[test]
    fn cmd_roam_vom_treiber_und_abgelehnte_assoziation() {
        let mut d = EventDecoder::new(IFX);
        d.seed(Bssid(AP1), "Corp".into());
        let out = d.feed(7, CMD_ROAM, &ev(vec![(ATTR_MAC, AP2.to_vec())]));
        assert!(matches!(
            out[0],
            DiagEvent::Roam {
                duration_ms: None,
                ..
            }
        ));
        let out = d.feed(8, CMD_ASSOCIATE, &ev(vec![(ATTR_FRAME, assoc_resp(17))]));
        match &out[0] {
            DiagEvent::SupplicantState { state, .. } => assert!(state.contains("17")),
            e => panic!("{e:?}"),
        }
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn beacon_loss_nur_ueber_verschachteltes_cqm_flag() {
        let mut d = EventDecoder::new(IFX);
        let mut cqm = Vec::new();
        put_attr(&mut cqm, CQM_BEACON_LOSS_EVENT, &[]);
        let mut a = ev(vec![]);
        put_nested(&mut a, ATTR_CQM, &cqm);
        assert_eq!(
            d.feed(3, CMD_NOTIFY_CQM, &a),
            vec![DiagEvent::BeaconLoss { ts: 3 }]
        );
        // RSSI threshold event (attribute 3) is not a beacon loss
        let mut other = Vec::new();
        put_u32(&mut other, 3, 1);
        let mut b = ev(vec![]);
        put_nested(&mut b, ATTR_CQM, &other);
        assert!(d.feed(4, CMD_NOTIFY_CQM, &b).is_empty());
    }

    #[test]
    fn fremdes_interface_wird_ignoriert() {
        let mut d = EventDecoder::new(IFX);
        d.seed(Bssid(AP1), String::new());
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_IFINDEX, IFX + 1);
        put_attr(&mut a, ATTR_REASON_CODE, &3u16.to_ne_bytes());
        assert!(d.feed(1, CMD_DISCONNECT, &a).is_empty());
    }

    #[test]
    fn port_authorized_meldet_zeit_seit_assoziation() {
        let mut d = EventDecoder::new(IFX);
        d.seed(Bssid(AP1), "Corp".into());
        d.feed(100, CMD_ROAM, &ev(vec![(ATTR_MAC, AP2.to_vec())]));
        let out = d.feed(
            160,
            CMD_PORT_AUTHORIZED,
            &ev(vec![(ATTR_MAC, AP2.to_vec())]),
        );
        match &out[0] {
            DiagEvent::SupplicantState { state, .. } => assert!(state.contains("60 ms"), "{state}"),
            e => panic!("{e:?}"),
        }
    }

    fn freq_entry(index: u16, freq: u32, flags: &[u16]) -> Vec<u8> {
        let mut f = Vec::new();
        put_u32(&mut f, FREQ_ATTR_FREQ, freq);
        for fl in flags {
            put_attr(&mut f, *fl, &[]);
        }
        let mut out = Vec::new();
        put_nested(&mut out, index, &f);
        out
    }

    fn wiphy_msg(phy: u32, freqs: &[Vec<u8>]) -> Vec<u8> {
        let mut list = Vec::new();
        for f in freqs {
            list.extend_from_slice(f);
        }
        let mut band = Vec::new();
        put_nested(&mut band, BAND_ATTR_FREQS, &list);
        let mut bands = Vec::new();
        put_nested(&mut bands, 0, &band);
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_WIPHY, phy);
        put_nested(&mut a, ATTR_WIPHY_BANDS, &bands);
        a
    }

    #[test]
    fn wiphy_channels_carry_the_flags_of_the_regulatory_domain() {
        let m = wiphy_msg(
            2,
            &[
                freq_entry(0, 2412, &[]),
                freq_entry(1, 5180, &[FREQ_ATTR_INDOOR_ONLY]),
                freq_entry(2, 5260, &[FREQ_ATTR_RADAR, FREQ_ATTR_NO_IR]),
                freq_entry(3, 5720, &[FREQ_ATTR_DISABLED]),
            ],
        );
        assert_eq!(wiphy_index(&m), Some(2));
        let c = parse_wiphy_channels(&m);
        assert_eq!(c.len(), 4);
        assert!(!c[0].disabled && !c[0].no_ir && !c[0].radar && !c[0].indoor_only);
        assert!(c[1].indoor_only && !c[1].radar);
        assert!(c[2].radar && c[2].no_ir);
        assert!(c[3].disabled);
    }

    #[test]
    fn a_split_dump_is_merged_per_frequency() {
        let a = wiphy_msg(1, &[freq_entry(0, 5180, &[]), freq_entry(1, 5260, &[])]);
        let b = wiphy_msg(
            1,
            &[
                freq_entry(1, 5260, &[FREQ_ATTR_RADAR]),
                freq_entry(2, 2412, &[]),
            ],
        );
        let all = merge_channels([a, b].iter().flat_map(|m| parse_wiphy_channels(m)));
        let f: Vec<u32> = all.iter().map(|c| c.freq_mhz).collect();
        assert_eq!(f, vec![2412, 5180, 5260]);
        assert!(all[2].radar && !all[1].radar);
    }

    #[test]
    fn wiphy_without_bands_or_with_junk_gives_nothing() {
        assert!(parse_wiphy_channels(&[]).is_empty());
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_WIPHY, 0);
        assert!(parse_wiphy_channels(&a).is_empty());
        assert!(parse_wiphy_channels(&[9, 9, 9]).is_empty());
    }

    #[test]
    fn regulatory_country_from_get_reg() {
        let mut a = Vec::new();
        put_cstr(&mut a, ATTR_REG_ALPHA2, "DE");
        assert_eq!(parse_reg_alpha2(&a).as_deref(), Some("DE"));
        let mut a = Vec::new();
        put_cstr(&mut a, ATTR_REG_ALPHA2, "00");
        assert_eq!(parse_reg_alpha2(&a).as_deref(), Some("00"));
        let mut a = Vec::new();
        put_cstr(&mut a, ATTR_REG_ALPHA2, "DEU");
        assert_eq!(parse_reg_alpha2(&a), None);
        assert_eq!(parse_reg_alpha2(&[]), None);
    }

    #[test]
    fn bss_entry_carries_country_and_block() {
        let mut ies = tlv(0, b"Corp");
        ies.extend(tlv(7, &[b'D', b'E', b' ', 36, 4, 23, 0]));
        ies.extend(tlv(61, &[44, 0b101, 0, 0, 0]));
        ies.extend(tlv(192, &[1, 42, 0, 0, 0]));
        let b = parse_bss(&bss_msg(AP1, 5220, Some(-5000), None, &ies)).unwrap();
        let e = b.to_ap_entry().unwrap();
        assert_eq!(
            e.radio.country.as_ref().map(|c| c.code.as_str()),
            Some("DE")
        );
        let s = e.radio.span.unwrap();
        assert_eq!((s.width_mhz, s.first, s.last), (80, 36, 48));
    }

    // ── What the exchange shows (Association events) ──

    /// An RSN element with one pairwise cipher and one key suite (OUI 00-0F-AC).
    fn rsn_ie(akm: u8) -> Vec<u8> {
        let mut b = vec![1, 0, 0x00, 0x0F, 0xAC, 4, 1, 0, 0x00, 0x0F, 0xAC, 4];
        b.extend([1, 0, 0x00, 0x0F, 0xAC, akm, 0x80, 0]);
        tlv(48, &b)
    }

    /// A Fast BSS Transition element with a MIC of the given byte.
    fn ft_ie(mic: u8) -> Vec<u8> {
        let mut b = vec![0, 3];
        b.extend([mic; 16]);
        b.extend([5; 64]);
        tlv(55, &b)
    }

    fn assoc_resp_with(ies: &[u8]) -> Vec<u8> {
        let mut f = assoc_resp(0);
        f.extend_from_slice(ies);
        f
    }

    #[test]
    fn a_connect_event_names_the_clients_choice_before_the_connect() {
        let mut d = EventDecoder::new(IFX);
        let mut req = tlv(0, b"Corp");
        req.extend(rsn_ie(8)); // SAE
        let c = ev(vec![
            (ATTR_MAC, AP2.to_vec()),
            (ATTR_STATUS_CODE, 0u16.to_ne_bytes().to_vec()),
            (ATTR_REQ_IE, req),
            (ATTR_RESP_IE, tlv(1, &[0x82])), // supported rates only
        ]);
        let out = d.feed(5, CMD_CONNECT, &c);
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(
            out[0],
            DiagEvent::Association {
                ts: 5,
                bssid: Bssid(AP2),
                facts: AssocFacts {
                    akm: Some("SAE".into()),
                    cipher: Some("CCMP-128".into()),
                    pmf: None, // the kernel's station flag says that, not the frame
                    ft: Some(false),
                }
            }
        );
        assert!(matches!(out[1], DiagEvent::Connect { .. }));
    }

    #[test]
    fn a_driver_roam_with_a_fast_transition_element_is_proven_ft() {
        let mut d = EventDecoder::new(IFX);
        d.seed(Bssid(AP1), "Corp".into());
        let mut req = rsn_ie(4); // FT-PSK
        req.extend(ft_ie(0x5A));
        let out = d.feed(
            7,
            CMD_ROAM,
            &ev(vec![(ATTR_MAC, AP2.to_vec()), (ATTR_REQ_IE, req)]),
        );
        match &out[0] {
            DiagEvent::Association { bssid, facts, .. } => {
                assert_eq!(*bssid, Bssid(AP2));
                assert_eq!(
                    (facts.ft, facts.akm.as_deref()),
                    (Some(true), Some("FT-PSK"))
                );
            }
            e => panic!("{e:?}"),
        }
        assert!(matches!(out[1], DiagEvent::Roam { .. }));
    }

    #[test]
    fn mac80211_shows_only_the_response_and_that_proves_ft_or_not() {
        // Fast Transition: the response has the RSN element and an FT element with a MIC
        let mut d = EventDecoder::new(IFX);
        d.seed(Bssid(AP1), "Corp".into());
        let mut ies = rsn_ie(4);
        ies.extend(ft_ie(0xC3));
        let out = d.feed(
            1,
            CMD_ASSOCIATE,
            &ev(vec![(ATTR_FRAME, assoc_resp_with(&ies))]),
        );
        let DiagEvent::Association { facts, .. } = &out[0] else {
            panic!("{out:?}")
        };
        assert_eq!(
            (facts.ft, facts.akm.as_deref(), facts.cipher.as_deref()),
            (Some(true), Some("FT-PSK"), Some("CCMP-128"))
        );
        // an ordinary roam: no RSN element, no FT element – proven "no FT", suite unknown
        let mut d = EventDecoder::new(IFX);
        d.seed(Bssid(AP1), "Corp".into());
        let out = d.feed(
            2,
            CMD_ASSOCIATE,
            &ev(vec![(ATTR_FRAME, assoc_resp_with(&tlv(1, &[0x82, 0x84])))]),
        );
        let DiagEvent::Association { facts, .. } = &out[0] else {
            panic!("{out:?}")
        };
        assert_eq!((facts.ft, facts.akm.as_deref()), (Some(false), None));
        // the association phase text follows, as before
        assert!(matches!(out.last(), Some(DiagEvent::Roam { .. })));
    }

    #[test]
    fn the_station_flag_says_pmf_only_when_the_driver_names_it() {
        let flags = |mask: u32, set: u32| {
            let mut v = mask.to_ne_bytes().to_vec();
            v.extend(set.to_ne_bytes());
            v
        };
        let station = |d: Vec<u8>| {
            let mut info = Vec::new();
            put_attr(&mut info, STA_STA_FLAGS, &d);
            let mut a = Vec::new();
            put_attr(&mut a, ATTR_MAC, &AP1);
            put_nested(&mut a, ATTR_STA_INFO, &info);
            parse_station(&a).unwrap().pmf
        };
        let (mfp, authorized) = (1 << STA_FLAG_MFP, 1);
        assert_eq!(
            station(flags(mfp | authorized, mfp | authorized)),
            Some(true)
        );
        assert_eq!(station(flags(mfp | authorized, authorized)), Some(false));
        // the mask does not name the bit: the driver does not know, not "off"
        assert_eq!(station(flags(authorized, authorized)), None);
        assert_eq!(station(vec![1, 2, 3]), None);
    }

    #[test]
    fn the_link_width_is_the_flag_of_the_rate_and_the_wider_direction_wins() {
        let station = |tx: Vec<u8>, rx: Vec<u8>| {
            let mut info = Vec::new();
            if !tx.is_empty() {
                put_nested(&mut info, STA_TX_BITRATE, &tx);
            }
            if !rx.is_empty() {
                put_nested(&mut info, STA_RX_BITRATE, &rx);
            }
            let mut a = Vec::new();
            put_attr(&mut a, ATTR_MAC, &AP1);
            put_nested(&mut a, ATTR_STA_INFO, &info);
            parse_station(&a).unwrap().width_mhz
        };
        let with = |flag: Option<u16>| {
            let mut r = rate(8640);
            if let Some(f) = flag {
                put_attr(&mut r, f, &[]); // a flag attribute has no payload
            }
            r
        };
        // no flag: 20 MHz (legacy and 20 MHz rates carry none)
        assert_eq!(station(with(None), vec![]), Some(20));
        for (flag, mhz) in [
            (RATE_40_MHZ_WIDTH, 40),
            (RATE_80_MHZ_WIDTH, 80),
            (RATE_160_MHZ_WIDTH, 160),
            (RATE_80P80_MHZ_WIDTH, 160),
            (RATE_320_MHZ_WIDTH, 320),
            (RATE_10_MHZ_WIDTH, 10),
            (RATE_5_MHZ_WIDTH, 5),
        ] {
            assert_eq!(station(with(Some(flag)), vec![]), Some(mhz), "flag {flag}");
        }
        // an idle link may show a narrow rate one way: the wider direction is the link's
        assert_eq!(station(with(None), with(Some(RATE_80_MHZ_WIDTH))), Some(80));
        assert_eq!(
            station(with(Some(RATE_40_MHZ_WIDTH)), with(Some(RATE_80_MHZ_WIDTH))),
            Some(80)
        );
        assert_eq!(station(vec![], with(Some(RATE_40_MHZ_WIDTH))), Some(40));
        // no rate at all, or a rate record without a bitrate: nothing is known – not 20
        assert_eq!(station(vec![], vec![]), None);
        let mut flag_only = Vec::new();
        put_attr(&mut flag_only, RATE_80_MHZ_WIDTH, &[]);
        assert_eq!(station(flag_only, vec![]), None);
    }
}
