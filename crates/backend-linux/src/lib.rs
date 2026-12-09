#![cfg(target_os = "linux")]
//! Linux backend: nl80211 (Generic Netlink) + sysfs/proc.
//!
//! * **Passive**: `GET_SCAN` only reads the BSS list cached in the kernel and
//!   triggers *no* scan (no `TRIGGER_SCAN`).
//! * **Events**: multicast group `mlme` (CONNECT/ROAM/DISCONNECT/
//!   AUTHENTICATE/ASSOCIATE/DEAUTH/DISASSOC/CQM).
//! * **Permissions**: the `GET_*` queries run without root. Whether subscribing
//!   to `mlme` needs privileges depends on kernel/distribution; if it fails,
//!   `subscribe` reports `PermissionDenied` and the monitor falls back to
//!   polling (roam without duration/reason).
//! * **DHCP lease** (server, obtained/expires, WPAD option 252): read from
//!   systemd-networkd, NetworkManager (`nmcli`) or ISC dhclient files, see
//!   [`dhcp`]; "not measurable" if none of them knows the interface.
//! * **Not implemented (reports "not measurable")**: TCP RTT/retransmits
//!   (`PerformanceSource`), proxy.
//!
//! Verification note: this backend was developed without Wi-Fi hardware.
//! Byte parsers, state machine and socket plumbing (against `nlctrl`) are
//! tested; a run against real nl80211 drivers is still pending.

pub mod dhcp;
pub mod netlink;
pub mod nl80211;
pub mod probe;
pub mod sysnet;

use std::io;
use std::net::Ipv4Addr;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use wifi_wabbit_core::events::DiagEvent;
use wifi_wabbit_core::models::*;
use wifi_wabbit_core::traits::*;

use netlink::{Family, GenlSocket, NLM_F_DUMP, messages, put_u32};
use nl80211::*;

/// Fetch the BSS dump at most every 800 ms (`current` and `cached_results`
/// query the same data within one tick).
const BSS_TTL: Duration = Duration::from_millis(800);

/// Looking up the DHCP lease can spawn `nmcli`; the monitor asks every 5 s.
const DHCP_TTL: Duration = Duration::from_secs(20);

/// (when, interface, IPv4 it was looked up for, result)
type DhcpEntry = (Instant, String, Ipv4Addr, Option<dhcp::Lease>);

#[derive(Default)]
struct Cache {
    family: Option<Family>,
    bss: Option<(Instant, u32, Vec<Bss>)>,
    dhcp: Option<DhcpEntry>,
}

#[derive(Default)]
pub struct Nl80211 {
    cache: Mutex<Cache>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn map_err(e: io::Error) -> BackendError {
    match e.kind() {
        io::ErrorKind::PermissionDenied => BackendError::PermissionDenied(format!("nl80211: {e}")),
        _ => BackendError::Io(format!("nl80211: {e}")),
    }
}

fn fmt_mac(m: [u8; 6]) -> String {
    Bssid(m).to_string()
}

impl Nl80211 {
    pub fn new() -> Self {
        Self::default()
    }

    fn family(&self) -> BResult<Family> {
        if let Some(f) = lock(&self.cache).family.clone() {
            return Ok(f);
        }
        let s = GenlSocket::open().map_err(map_err)?;
        let f = s.resolve_family(FAMILY).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => BackendError::Unsupported("nl80211 not available (kernel without cfg80211?)"),
            _ => map_err(e),
        })?;
        lock(&self.cache).family = Some(f.clone());
        Ok(f)
    }

    /// One request over a fresh socket (cheap, avoids state).
    fn request(&self, cmd: u8, flags: u16, attrs: &[u8]) -> BResult<Vec<(u8, Vec<u8>)>> {
        let fam = self.family()?;
        GenlSocket::open().map_err(map_err)?.request(fam.id, flags, cmd, attrs).map_err(map_err)
    }

    fn ifindex(iface: &str) -> BResult<u32> {
        sysnet::ifindex(iface).ok_or_else(|| BackendError::Io(format!("Interface '{iface}' not found")))
    }

    fn interfaces(&self) -> BResult<Vec<Iface>> {
        let m = self.request(CMD_GET_INTERFACE, NLM_F_DUMP, &[])?;
        Ok(m.iter().filter_map(|(_, a)| parse_iface(a)).collect())
    }

    fn bss_list(&self, ifindex: u32) -> BResult<Vec<Bss>> {
        if let Some((t, i, v)) = &lock(&self.cache).bss
            && *i == ifindex
            && t.elapsed() < BSS_TTL
        {
            return Ok(v.clone());
        }
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_IFINDEX, ifindex);
        let m = self.request(CMD_GET_SCAN, NLM_F_DUMP, &a)?;
        let v: Vec<Bss> = m.iter().filter_map(|(_, at)| parse_bss(at)).collect();
        lock(&self.cache).bss = Some((Instant::now(), ifindex, v.clone()));
        Ok(v)
    }

    /// DHCP lease of the interface (cached; `None` = unknown/static/unsupported client).
    fn lease(&self, iface: &str, ipv4: Ipv4Addr) -> Option<dhcp::Lease> {
        if let Some((t, i, ip, l)) = &lock(&self.cache).dhcp
            && i == iface
            && *ip == ipv4
            && t.elapsed() < DHCP_TTL
        {
            return l.clone();
        }
        let found = sysnet::ifindex(iface).and_then(|ix| dhcp::find(iface, ix, ipv4, now_ms()));
        lock(&self.cache).dhcp = Some((Instant::now(), iface.to_string(), ipv4, found.clone()));
        found
    }

    fn stations(&self, ifindex: u32) -> BResult<Vec<Station>> {
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_IFINDEX, ifindex);
        let m = self.request(CMD_GET_STATION, NLM_F_DUMP, &a)?;
        Ok(m.iter().filter_map(|(_, at)| parse_station(at)).collect())
    }

    /// Station info of the currently associated AP (exactly one in managed mode).
    fn current_station(&self, ifindex: u32, bssid: [u8; 6]) -> Option<Station> {
        self.stations(ifindex).ok()?.into_iter().find(|s| s.mac == bssid)
    }
}

impl AdapterSource for Nl80211 {
    fn list(&self) -> BResult<Vec<AdapterInfo>> {
        Ok(self
            .interfaces()?
            .into_iter()
            .filter(|i| i.iftype == IFTYPE_STATION)
            .map(|i| AdapterInfo {
                name: match sysnet::driver(&i.name) {
                    Some(d) => format!("{} ({d})", i.name),
                    None => i.name.clone(),
                },
                kind: sysnet::adapter_kind(&i.name),
                mac: i.mac.map(fmt_mac).unwrap_or_default(),
                id: i.name,
            })
            .collect())
    }
}

impl ConnectionMonitor for Nl80211 {
    fn current(&self, iface: &str) -> BResult<Option<ConnectionInfo>> {
        let ifindex = Self::ifindex(iface)?;
        let bss = self.bss_list(ifindex)?;
        let Some(cur) = bss.iter().find(|b| b.is_associated()) else {
            return Ok(None);
        };
        let st = self.current_station(ifindex, cur.bssid);
        // RSSI chain: last frame → moving average → scan entry.
        // If there is no dBm value, nothing is invented.
        let rssi = st
            .as_ref()
            .and_then(|s| s.signal_dbm.or(s.signal_avg_dbm))
            .or(cur.signal_dbm)
            .ok_or(BackendError::Unsupported("driver reports no signal in dBm"))?;
        let ssid = cur
            .ssid()
            .or_else(|| self.interfaces().ok()?.into_iter().find(|i| i.ifindex == ifindex)?.ssid)
            .unwrap_or_default();
        let band = Band::from_freq_mhz(cur.freq_mhz);
        Ok(Some(ConnectionInfo {
            ssid,
            bssid: Bssid(cur.bssid),
            ipv4: sysnet::ipv4_of(iface).map(|(ip, _)| ip),
            rssi_dbm: rssi,
            // Like NetworkManager: -100 dBm = 0 %, -50 dBm = 100 % (linear).
            signal_pct: ((rssi + 100) * 2).clamp(0, 100) as u8,
            channel: band.channel_of(cur.freq_mhz),
            freq_mhz: cur.freq_mhz,
            band,
            standard: wifi_wabbit_core::ie_parser::parse_standard(cur.best_ies()),
            rx_mbps: st.as_ref().and_then(|s| s.rx_mbps),
            tx_mbps: st.as_ref().and_then(|s| s.tx_mbps),
        }))
    }

    fn details(&self, iface: &str) -> BResult<NetworkDetails> {
        if !sysnet::valid_iface(iface) {
            return Err(BackendError::Io(format!("invalid interface name '{iface}'")));
        }
        let addrs = sysnet::ipv4_addrs(iface);
        let ipv4 = addrs.first().copied();
        // A lease is only claimed if its address equals the configured one.
        // No lease found ⇒ static, unsupported client or unreadable: *unknown*,
        // not "static" (that is why `dhcp_enabled` stays `None`).
        let lease = ipv4.and_then(|(ip, _)| self.lease(iface, ip));
        Ok(NetworkDetails {
            mac: sysnet::mac(iface).unwrap_or_default(),
            ipv4: addrs.iter().map(|(ip, _)| *ip).collect(),
            ipv6: sysnet::ipv6_addrs(iface),
            subnet_mask: ipv4.map(|(_, m)| m),
            dhcp_enabled: lease.as_ref().map(|_| true),
            dhcp_server: lease.as_ref().and_then(|l| l.server),
            lease_obtained: lease.as_ref().and_then(|l| l.obtained),
            lease_expires: lease.as_ref().and_then(|l| l.expires),
            gateways: sysnet::gateways(iface),
            dns: sysnet::dns_servers(),
            // Proxy: not measurable. WPAD: only DHCP option 252 is visible, so
            // "not offered" cannot be told from "not readable" ⇒ no `Some(None)`.
            wpad: lease.and_then(|l| l.wpad).map(Some),
            ..Default::default()
        })
    }
}

impl WifiScanner for Nl80211 {
    /// Passive: kernel cache. Entries without a dBm value are omitted.
    fn cached_results(&self, iface: &str) -> BResult<Vec<ApEntry>> {
        let ifindex = Self::ifindex(iface)?;
        Ok(self.bss_list(ifindex)?.iter().filter_map(Bss::to_ap_entry).collect())
    }
}

impl LinkStatsSource for Nl80211 {
    fn read(&self, iface: &str) -> BResult<LinkStats> {
        let ifindex = Self::ifindex(iface)?;
        let st = self
            .bss_list(ifindex)
            .ok()
            .and_then(|v| v.into_iter().find(|b| b.is_associated()))
            .and_then(|b| self.current_station(ifindex, b.bssid));
        Ok(LinkStats {
            rx_bytes: sysnet::stat(iface, "rx_bytes"),
            tx_bytes: sysnet::stat(iface, "tx_bytes"),
            rx_errors: sysnet::stat(iface, "rx_errors"),
            tx_errors: sysnet::stat(iface, "tx_errors"),
            rx_dropped: sysnet::stat(iface, "rx_dropped"),
            tx_dropped: sysnet::stat(iface, "tx_dropped"),
            // Per-station counters of the kernel, **cumulative since association**
            // (they drop back to 0 on roam).
            retries: st.as_ref().and_then(|s| s.tx_retries),
            beacon_loss: st.as_ref().and_then(|s| s.beacon_loss),
        })
    }
}

impl PerformanceSource for Nl80211 {
    fn sample(&self, _iface: &str) -> BResult<PerformanceSample> {
        Err(BackendError::Unsupported("TCP RTT/retransmits not yet implemented on Linux (planned: sock_diag)"))
    }
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted)
}

impl EventSource for Nl80211 {
    fn subscribe(&self, iface: &str) -> BResult<Receiver<DiagEvent>> {
        let ifindex = Self::ifindex(iface)?;
        let fam = self.family()?;
        let group = fam.group(GROUP_MLME).ok_or(BackendError::Unsupported("nl80211 group 'mlme' missing"))?;
        let sock = GenlSocket::open().map_err(map_err)?;
        sock.add_membership(group).map_err(map_err)?;
        sock.set_timeout(Duration::from_secs(1)).map_err(map_err)?;

        let mut dec = EventDecoder::new(ifindex);
        if let Ok(v) = self.bss_list(ifindex)
            && let Some(b) = v.iter().find(|b| b.is_associated())
        {
            dec.seed(Bssid(b.bssid), b.ssid().unwrap_or_default());
        }

        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("nl80211-events".into())
            .spawn(move || event_loop(sock, fam.id, ifindex, dec, tx))
            .map_err(|e| BackendError::Io(e.to_string()))?;
        Ok(rx)
    }
}

/// Ends when the receiver is gone (at the latest at the next event)
/// or the socket becomes faulty.
fn event_loop(sock: GenlSocket, family: u16, ifindex: u32, mut dec: EventDecoder, tx: mpsc::Sender<DiagEvent>) {
    let lookup = Nl80211::new(); // only for SSID lookup on connect
    let mut buf = Vec::new();
    loop {
        match sock.recv(&mut buf) {
            Ok(()) => {
                for m in messages(&buf) {
                    if m.ty != family {
                        continue;
                    }
                    let Some(g) = netlink::genl(m.payload) else { continue };
                    for mut ev in dec.feed(now_ms(), g.cmd, g.attrs) {
                        if let DiagEvent::Connect { bssid, ssid, .. } = &mut ev
                            && ssid.is_empty()
                            && let Ok(v) = lookup.bss_list(ifindex)
                            && let Some(b) = v.iter().find(|b| Bssid(b.bssid) == *bssid)
                        {
                            *ssid = b.ssid().unwrap_or_default();
                        }
                        if tx.send(ev).is_err() {
                            return;
                        }
                    }
                }
            }
            Err(e) if is_timeout(&e) => {}
            Err(e) if e.raw_os_error() == Some(libc::ENOBUFS) => {
                // The kernel dropped messages: make that visible.
                let ev = DiagEvent::SupplicantState { ts: now_ms(), state: "Netlink buffer overflow – events may be missing".into() };
                if tx.send(ev).is_err() {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

/// Ready-wired sources for the `Monitor`.
pub fn sources() -> Sources {
    let nl = Arc::new(Nl80211::new());
    Sources {
        label: "Linux (nl80211)".into(),
        simulated: false,
        adapters: nl.clone(),
        connection: nl.clone(),
        scanner: nl.clone(),
        events: Some(nl.clone()),
        link_stats: nl.clone(),
        performance: nl,
        probe: Arc::new(probe::HttpProbe),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ohne_wlan_hardware_klare_fehler_statt_panik() {
        let nl = Nl80211::new();
        // In containers/VMs without cfg80211: Unsupported; with cfg80211 but no
        // adapter: empty list. Both are correct – just no panic, no cryptic Io error.
        match nl.list() {
            Ok(v) => eprintln!("Adapter: {v:?}"),
            Err(BackendError::Unsupported(w)) => eprintln!("unsupported: {w}"),
            Err(e) => panic!("unexpected error: {e}"),
        }
        assert!(matches!(nl.current("no-such-iface"), Err(BackendError::Io(_))));
        assert!(matches!(nl.details("../etc"), Err(BackendError::Io(_))));
    }

    #[test]
    fn quellen_sind_nicht_simuliert_und_ehrlich_bei_performance() {
        let s = sources();
        assert!(!s.simulated);
        assert!(matches!(s.performance.sample("wlan0"), Err(BackendError::Unsupported(_))));
    }

    #[test]
    fn link_stats_von_loopback_kommen_aus_sysfs() {
        // lo is not Wi-Fi: counters readable from sysfs, station counters empty.
        let st = Nl80211::new();
        if let Ok(s) = st.read("lo") {
            assert!(s.rx_bytes.is_some());
            assert_eq!((s.retries, s.beacon_loss), (None, None));
        }
    }
}
