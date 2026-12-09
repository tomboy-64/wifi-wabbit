#![cfg(target_os = "linux")]
//! Linux-Backend: nl80211 (Generic Netlink) + sysfs/proc.
//!
//! * **Passiv**: `GET_SCAN` liest nur die im Kernel gecachte BSS-Liste und
//!   löst *keinen* Scan aus (kein `TRIGGER_SCAN`).
//! * **Ereignisse**: Multicast-Gruppe `mlme` (CONNECT/ROAM/DISCONNECT/
//!   AUTHENTICATE/ASSOCIATE/DEAUTH/DISASSOC/CQM).
//! * **Rechte**: Die `GET_*`-Abfragen laufen ohne Root. Ob das Abonnieren
//!   von `mlme` Rechte braucht, hängt von Kernel/Distribution ab; schlägt es
//!   fehl, meldet `subscribe` `PermissionDenied` und der Monitor fällt auf
//!   Polling zurück (Roam ohne Dauer/Grund).
//! * **Nicht implementiert (liefert „nicht messbar“)**: TCP-RTT/Retransmits
//!   (`PerformanceSource`), DHCP-Lease-Daten, Proxy/WPAD.
//!
//! Hinweis zur Prüfung: Dieses Backend wurde ohne WLAN-Hardware entwickelt.
//! Byte-Parser, Zustandsautomat und Socket-Plumbing (gegen `nlctrl`) sind
//! getestet; ein Lauf gegen echte nl80211-Treiber steht noch aus.

pub mod netlink;
pub mod nl80211;
pub mod probe;
pub mod sysnet;

use std::io;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use wifi_wabbit_core::events::DiagEvent;
use wifi_wabbit_core::models::*;
use wifi_wabbit_core::traits::*;

use netlink::{Family, GenlSocket, NLM_F_DUMP, messages, put_u32};
use nl80211::*;

/// BSS-Dump höchstens alle 800 ms neu holen (`current` und `cached_results`
/// fragen innerhalb eines Ticks dasselbe ab).
const BSS_TTL: Duration = Duration::from_millis(800);

#[derive(Default)]
struct Cache {
    family: Option<Family>,
    bss: Option<(Instant, u32, Vec<Bss>)>,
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
            io::ErrorKind::NotFound => BackendError::Unsupported("nl80211 nicht verfügbar (Kernel ohne cfg80211?)"),
            _ => map_err(e),
        })?;
        lock(&self.cache).family = Some(f.clone());
        Ok(f)
    }

    /// Eine Anfrage über einen frischen Socket (billig, vermeidet Zustand).
    fn request(&self, cmd: u8, flags: u16, attrs: &[u8]) -> BResult<Vec<(u8, Vec<u8>)>> {
        let fam = self.family()?;
        GenlSocket::open().map_err(map_err)?.request(fam.id, flags, cmd, attrs).map_err(map_err)
    }

    fn ifindex(iface: &str) -> BResult<u32> {
        sysnet::ifindex(iface).ok_or_else(|| BackendError::Io(format!("Interface '{iface}' nicht gefunden")))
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

    fn stations(&self, ifindex: u32) -> BResult<Vec<Station>> {
        let mut a = Vec::new();
        put_u32(&mut a, ATTR_IFINDEX, ifindex);
        let m = self.request(CMD_GET_STATION, NLM_F_DUMP, &a)?;
        Ok(m.iter().filter_map(|(_, at)| parse_station(at)).collect())
    }

    /// Station-Info des aktuell assoziierten AP (im Managed-Modus genau einer).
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
        // RSSI-Kette: letzter Frame → gleitender Mittelwert → Scan-Eintrag.
        // Gibt es keine dBm-Angabe, wird nichts erfunden.
        let rssi = st
            .as_ref()
            .and_then(|s| s.signal_dbm.or(s.signal_avg_dbm))
            .or(cur.signal_dbm)
            .ok_or(BackendError::Unsupported("Treiber meldet kein Signal in dBm"))?;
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
            // Wie NetworkManager: -100 dBm = 0 %, -50 dBm = 100 % (linear).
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
            return Err(BackendError::Io(format!("ungültiger Interface-Name '{iface}'")));
        }
        Ok(NetworkDetails {
            mac: sysnet::mac(iface).unwrap_or_default(),
            ipv6: sysnet::ipv6_addrs(iface),
            subnet_mask: sysnet::ipv4_of(iface).map(|(_, m)| m),
            gateways: sysnet::gateways(iface),
            dns: sysnet::dns_servers(),
            // DHCP-Lease, Proxy, WPAD: hängen von Netzwerkmanager/Distribution
            // ab und werden hier nicht geraten.
            ..Default::default()
        })
    }
}

impl WifiScanner for Nl80211 {
    /// Passiv: Kernel-Cache. Einträge ohne dBm-Angabe werden ausgelassen.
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
            // Pro-Station-Zähler des Kernels, **kumulativ seit der Assoziation**
            // (fallen beim Roamen auf 0 zurück).
            retries: st.as_ref().and_then(|s| s.tx_retries),
            beacon_loss: st.as_ref().and_then(|s| s.beacon_loss),
        })
    }
}

impl PerformanceSource for Nl80211 {
    fn sample(&self, _iface: &str) -> BResult<PerformanceSample> {
        Err(BackendError::Unsupported("TCP-RTT/Retransmits unter Linux noch nicht implementiert (geplant: sock_diag)"))
    }
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted)
}

impl EventSource for Nl80211 {
    fn subscribe(&self, iface: &str) -> BResult<Receiver<DiagEvent>> {
        let ifindex = Self::ifindex(iface)?;
        let fam = self.family()?;
        let group = fam.group(GROUP_MLME).ok_or(BackendError::Unsupported("nl80211-Gruppe 'mlme' fehlt"))?;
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

/// Endet, wenn der Empfänger weg ist (spätestens beim nächsten Ereignis)
/// oder der Socket fehlerhaft wird.
fn event_loop(sock: GenlSocket, family: u16, ifindex: u32, mut dec: EventDecoder, tx: mpsc::Sender<DiagEvent>) {
    let lookup = Nl80211::new(); // nur für SSID-Nachschlagen bei Connect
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
                // Der Kernel hat Nachrichten verworfen: das sichtbar machen.
                let ev = DiagEvent::SupplicantState { ts: now_ms(), state: "Netlink-Puffer übergelaufen – Ereignisse können fehlen".into() };
                if tx.send(ev).is_err() {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

/// Fertig verdrahtete Quellen für den `Monitor`.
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
        // In Containern/VMs ohne cfg80211: Unsupported; mit cfg80211 aber ohne
        // Adapter: leere Liste. Beides ist korrekt – nur kein Panic, kein Io-Rätsel.
        match nl.list() {
            Ok(v) => eprintln!("Adapter: {v:?}"),
            Err(BackendError::Unsupported(w)) => eprintln!("nicht unterstützt: {w}"),
            Err(e) => panic!("unerwarteter Fehler: {e}"),
        }
        assert!(matches!(nl.current("gibt-es-nicht"), Err(BackendError::Io(_))));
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
        // lo ist kein WLAN: Zähler aus sysfs lesbar, Station-Zähler leer.
        let st = Nl80211::new();
        if let Ok(s) = st.read("lo") {
            assert!(s.rx_bytes.is_some());
            assert_eq!((s.retries, s.beacon_loss), (None, None));
        }
    }
}
