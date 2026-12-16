#![cfg(target_os = "linux")]
//! Linux backend: nl80211 (Generic Netlink) + sysfs/proc.
//!
//! * **Passive**: `GET_SCAN` only reads the BSS list cached in the kernel and
//!   triggers *no* scan. The one exception is the "Scan now!" button
//!   (`WifiScanner::request_scan`, [`scan`]): `TRIGGER_SCAN`, or NetworkManager's rescan.
//! * **Events**: multicast group `mlme` (CONNECT/ROAM/DISCONNECT/
//!   AUTHENTICATE/ASSOCIATE/DEAUTH/DISASSOC/CQM).
//! * **Permissions**: the `GET_*` queries run without root. Whether subscribing
//!   to `mlme` needs privileges depends on kernel/distribution; if it fails,
//!   `subscribe` reports `PermissionDenied` and the monitor falls back to
//!   polling (roam without duration/reason).
//! * **DHCP lease**: expiry/obtained from the kernel's address lifetime
//!   ([`rtnl`], client-independent); server and WPAD option 252 from
//!   systemd-networkd, NetworkManager (`nmcli`), dhcpcd or ISC dhclient, see
//!   [`dhcp`]. A tooltip lists what each source said.
//! * **Proxy**: environment, GNOME and KDE settings, see [`proxy`].
//! * **TCP RTT/retransmits**: kernel `tcp_info` via sock_diag ([`sockdiag`]), no
//!   privileges needed.
//!
//! Verification note: this backend was developed without Wi-Fi hardware.
//! Byte parsers, state machine and socket plumbing (against `nlctrl`) are
//! tested; a run against real nl80211 drivers is still pending.

pub mod dhcp;
pub mod exec;
pub mod netlink;
pub mod nl80211;
pub mod perf;
pub mod probe;
pub mod proxy;
pub mod rtnl;
pub mod scan;
pub mod sockdiag;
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

use netlink::{Family, GenlSocket, NLM_F_ACK, NLM_F_DUMP, messages, put_attr, put_u32};
use nl80211::*;

/// Fetch the BSS dump at most every 800 ms (`current` and `cached_results`
/// query the same data within one tick).
const BSS_TTL: Duration = Duration::from_millis(800);

/// Looking up the DHCP lease can spawn `nmcli`; the monitor asks every 5 s.
const DHCP_TTL: Duration = Duration::from_secs(20);
/// Proxy settings rarely change and the lookup can spawn `gsettings`.
const PROXY_TTL: Duration = Duration::from_secs(30);
/// The regulatory domain can change while connected (the kernel follows the country of
/// the AP), but not often: the channel list is read again after this time.
const CHANNELS_TTL: Duration = Duration::from_secs(30);

/// (when, interface, IPv4 addresses it was looked up for, result)
type DhcpEntry = (Instant, String, Vec<Ipv4Addr>, dhcp::Found);

#[derive(Default)]
struct Cache {
    family: Option<Family>,
    bss: Option<(Instant, u32, Vec<Bss>)>,
    dhcp: Option<DhcpEntry>,
    proxy: Option<(Instant, proxy::ProxyInfo)>,
    /// (when, interface, result – `None` = could not be read)
    channels: Option<(Instant, String, Option<AdapterChannels>)>,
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
            io::ErrorKind::NotFound => {
                BackendError::Unsupported("nl80211 not available (kernel without cfg80211?)")
            }
            _ => map_err(e),
        })?;
        lock(&self.cache).family = Some(f.clone());
        Ok(f)
    }

    /// One request over a fresh socket (cheap, avoids state).
    fn request(&self, cmd: u8, flags: u16, attrs: &[u8]) -> BResult<Vec<(u8, Vec<u8>)>> {
        let fam = self.family()?;
        GenlSocket::open()
            .map_err(map_err)?
            .request(fam.id, flags, cmd, attrs)
            .map_err(map_err)
    }

    fn ifindex(iface: &str) -> BResult<u32> {
        sysnet::ifindex(iface)
            .ok_or_else(|| BackendError::Io(format!("Interface '{iface}' not found")))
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

    /// DHCP lease of the interface plus the account of what was tried (cached).
    fn lease(&self, iface: &str, ipv4: &[Ipv4Addr]) -> dhcp::Found {
        if let Some((t, i, ips, f)) = &lock(&self.cache).dhcp
            && i == iface
            && ips == ipv4
            && t.elapsed() < DHCP_TTL
        {
            return f.clone();
        }
        let found = match sysnet::ifindex(iface) {
            Some(ix) => dhcp::find(iface, ix, ipv4, now_ms()),
            None => dhcp::Found {
                lease: None,
                note: format!("Interface '{iface}' not found"),
            },
        };
        lock(&self.cache).dhcp = Some((
            Instant::now(),
            iface.to_string(),
            ipv4.to_vec(),
            found.clone(),
        ));
        found
    }

    fn proxy_info(&self) -> proxy::ProxyInfo {
        if let Some((t, p)) = &lock(&self.cache).proxy
            && t.elapsed() < PROXY_TTL
        {
            return p.clone();
        }
        let p = proxy::detect();
        lock(&self.cache).proxy = Some((Instant::now(), p.clone()));
        p
    }

    /// The channels the adapter may use under the active regulatory domain (cached).
    /// `None` = not readable here (no nl80211, no wiphy for the interface).
    fn adapter_channels(&self, iface: &str) -> Option<AdapterChannels> {
        if let Some((t, i, c)) = &lock(&self.cache).channels
            && i == iface
            && t.elapsed() < CHANNELS_TTL
        {
            return c.clone();
        }
        let found = Self::ifindex(iface)
            .and_then(|ix| self.read_channels(ix))
            .ok()
            .filter(|c| !c.channels.is_empty());
        lock(&self.cache).channels = Some((Instant::now(), iface.to_string(), found.clone()));
        found
    }

    fn read_channels(&self, ifindex: u32) -> BResult<AdapterChannels> {
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_IFINDEX, ifindex);
        put_attr(&mut a, ATTR_SPLIT_WIPHY_DUMP, &[]);
        let m = self.request(CMD_GET_WIPHY, NLM_F_DUMP, &a)?;
        let phy = m.iter().find_map(|(_, at)| wiphy_index(at));
        let channels = merge_channels(m.iter().flat_map(|(_, at)| parse_wiphy_channels(at)));
        Ok(AdapterChannels {
            regdomain: self.regdomain(phy),
            channels,
        })
    }

    /// Country code of the wiphy's regulatory domain (its own one if it manages it itself,
    /// else the global one).
    fn regdomain(&self, phy: Option<u32>) -> Option<String> {
        let ask = |attrs: &[u8]| {
            self.request(CMD_GET_REG, NLM_F_ACK, attrs)
                .ok()?
                .iter()
                .find_map(|(_, a)| parse_reg_alpha2(a))
        };
        phy.and_then(|p| {
            let mut a = Vec::new();
            put_u32(&mut a, ATTR_WIPHY, p);
            ask(&a)
        })
        .or_else(|| ask(&[]))
    }

    fn stations(&self, ifindex: u32) -> BResult<Vec<Station>> {
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_IFINDEX, ifindex);
        let m = self.request(CMD_GET_STATION, NLM_F_DUMP, &a)?;
        Ok(m.iter().filter_map(|(_, at)| parse_station(at)).collect())
    }

    /// Station info of the currently associated AP (exactly one in managed mode).
    fn current_station(&self, ifindex: u32, bssid: [u8; 6]) -> Option<Station> {
        self.stations(ifindex)
            .ok()?
            .into_iter()
            .find(|s| s.mac == bssid)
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
            .or_else(|| {
                self.interfaces()
                    .ok()?
                    .into_iter()
                    .find(|i| i.ifindex == ifindex)?
                    .ssid
            })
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
            link_width_mhz: st.as_ref().and_then(|s| s.width_mhz),
        }))
    }

    /// Protected management frames, from the kernel's station flag of the access point (mac80211
    /// sets it when the association uses PMF). The key suite and the cipher are not readable
    /// here: the kernel interface does not tell them; the events do where the driver reports the
    /// request.
    fn association(&self, iface: &str) -> BResult<AssocFacts> {
        let ifindex = Self::ifindex(iface)?;
        let bss = self.bss_list(ifindex)?;
        let Some(cur) = bss.iter().find(|b| b.is_associated()) else {
            return Ok(AssocFacts::default());
        };
        Ok(AssocFacts {
            pmf: self.current_station(ifindex, cur.bssid).and_then(|s| s.pmf),
            ..AssocFacts::default()
        })
    }

    fn details(&self, iface: &str) -> BResult<NetworkDetails> {
        if !sysnet::valid_iface(iface) {
            return Err(BackendError::Io(format!(
                "invalid interface name '{iface}'"
            )));
        }
        let addrs = sysnet::ipv4_addrs(iface);
        let ipv4 = addrs.first().copied();
        // A client's lease is only claimed if its address is one of the configured
        // ones. Nothing found ⇒ static, unsupported client or unreadable: *unknown*,
        // not "static" (that is why `dhcp_enabled` stays `None`).
        let local: Vec<Ipv4Addr> = addrs.iter().map(|(ip, _)| *ip).collect();
        let found = self.lease(iface, &local);
        let lease = found.lease;
        let proxy = self.proxy_info();
        // WPAD: only DHCP option 252 is visible. "None" is claimed only where the
        // source says it asked for the option (NetworkManager); otherwise unknown.
        let wpad = lease
            .as_ref()
            .and_then(|l| match (&l.wpad, l.wpad_checked) {
                (Some(url), _) => Some(Some(url.clone())),
                (None, true) => Some(None),
                (None, false) => None,
            });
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
            proxy: proxy.proxy,
            wpad,
            dhcp_note: Some(found.note),
            proxy_note: Some(proxy.note),
            adapter_channels: self.adapter_channels(iface),
            adapter_bands: Vec::new(), // the channel list says it
        })
    }
}

impl WifiScanner for Nl80211 {
    fn scan_limit(&self) -> ScanLimit {
        ScanLimit::Pause(scan::PAUSE)
    }

    /// **Active**, only for the "Scan now!" button: see [`scan`].
    fn request_scan(&self, iface: &str) -> BResult<()> {
        let ifindex = Self::ifindex(iface)?;
        let fam = self.family()?;
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_IFINDEX, ifindex);
        let sent =
            GenlSocket::open().and_then(|s| s.request(fam.id, NLM_F_ACK, CMD_TRIGGER_SCAN, &a));
        match sent {
            Ok(_) => Ok(()),
            Err(e) => match scan::outcome(&e) {
                scan::Trigger::Taken => Ok(()),
                scan::Trigger::NeedsRights => scan::rescan_with_nmcli(iface)
                    .map_err(|why| BackendError::PermissionDenied(scan::refusal(&why))),
                scan::Trigger::Failed(w) => Err(BackendError::Io(format!("nl80211: {w}"))),
            },
        }
    }

    /// Passive: kernel cache. Entries without a dBm value are omitted.
    fn cached_results(&self, iface: &str) -> BResult<Vec<ApEntry>> {
        let ifindex = Self::ifindex(iface)?;
        Ok(self
            .bss_list(ifindex)?
            .iter()
            .filter_map(Bss::to_ap_entry)
            .collect())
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
            rx_packets: sysnet::stat(iface, "rx_packets"),
            tx_packets: sysnet::stat(iface, "tx_packets"),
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

fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

impl EventSource for Nl80211 {
    fn subscribe(&self, iface: &str) -> BResult<Receiver<DiagEvent>> {
        let ifindex = Self::ifindex(iface)?;
        let fam = self.family()?;
        let group = fam
            .group(GROUP_MLME)
            .ok_or(BackendError::Unsupported("nl80211 group 'mlme' missing"))?;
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
fn event_loop(
    sock: GenlSocket,
    family: u16,
    ifindex: u32,
    mut dec: EventDecoder,
    tx: mpsc::Sender<DiagEvent>,
) {
    let lookup = Nl80211::new(); // only for SSID lookup on connect
    let mut buf = Vec::new();
    loop {
        match sock.recv(&mut buf) {
            Ok(()) => {
                for m in messages(&buf) {
                    if m.ty != family {
                        continue;
                    }
                    let Some(g) = netlink::genl(m.payload) else {
                        continue;
                    };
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
                let ev = DiagEvent::SupplicantState {
                    ts: now_ms(),
                    state: "Netlink buffer overflow – events may be missing".into(),
                };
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
        performance: Arc::new(perf::Perf::new()),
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
        assert!(matches!(
            nl.current("no-such-iface"),
            Err(BackendError::Io(_))
        ));
        assert!(matches!(nl.details("../etc"), Err(BackendError::Io(_))));
    }

    #[test]
    fn quellen_sind_nicht_simuliert_und_performance_ist_echt() {
        let s = sources();
        assert!(!s.simulated);
        // Real kernel data, never invented: loopback answers (with notes), a bad name is an error.
        let p = s.performance.sample("lo").unwrap();
        assert!(p.tcp_note.is_some(), "{p:?}");
        assert_ne!(p.tcp_note.as_deref(), Some("Simulated values."));
        assert!(matches!(
            s.performance.sample("../etc"),
            Err(BackendError::Io(_))
        ));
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

    #[test]
    fn details_always_explain_missing_dhcp_and_proxy_values() {
        // lo: static 127.0.0.1 ⇒ DHCP unknown (never "static"), but the tooltip says what was tried;
        // proxy is always answered (environment is readable) and always documented.
        let d = Nl80211::new().details("lo").unwrap();
        assert!(d.ipv4.contains(&Ipv4Addr::LOCALHOST));
        assert_eq!(d.dhcp_enabled, None);
        assert_eq!(
            (d.dhcp_server, d.lease_obtained, d.lease_expires, d.wpad),
            (None, None, None, None)
        );
        let note = d.dhcp_note.unwrap();
        assert!(
            note.starts_with("No DHCP information could be read."),
            "{note}"
        );
        assert!(note.contains("kernel address lifetime: none"), "{note}");
        assert!(d.proxy.is_some());
        assert!(d.proxy_note.unwrap().contains("not visible here"));
    }
}
