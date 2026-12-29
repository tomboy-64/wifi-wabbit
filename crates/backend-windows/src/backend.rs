//! The Windows implementation of the `core` traits on top of Native Wifi and IP Helper.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE, ERROR_SERVICE_NOT_ACTIVE,
};
use windows_sys::core::GUID;

use wifi_wabbit_core::events::DiagEvent;
use wifi_wabbit_core::ie_parser::parse_standard;
use wifi_wabbit_core::models::*;
use wifi_wabbit_core::traits::*;

use crate::location::{self, LocationGate};
use crate::netinfo::{AdapterNet, prefix_to_mask};
use crate::notif::{self, Decoder};
use crate::util::{self, guid_from_str, ssid_to_string};
use crate::{bss, iphlp, proxy, wlan};

/// How long the IP configuration is reused (the monitor asks every second).
const NET_TTL: Duration = Duration::from_secs(2);

pub struct Windows {
    wlan: Mutex<Option<wlan::Handle>>,
    net: Mutex<Option<(Instant, Vec<AdapterNet>)>>,
    /// Whether Windows refused the calls that need location access (see `location`). Shared with
    /// the instance of the event thread.
    gate: Arc<Mutex<LocationGate>>,
}

impl Default for Windows {
    fn default() -> Self {
        Self::new()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn win_err(code: u32) -> BackendError {
    match code {
        ERROR_SERVICE_NOT_ACTIVE => BackendError::Unsupported(
            "the Windows WLAN AutoConfig service is not running (no Wi-Fi adapter, or the service is stopped)",
        ),
        ERROR_ACCESS_DENIED => BackendError::PermissionDenied("access denied by Windows".into()),
        c => BackendError::Io(format!("Windows error {c}")),
    }
}

fn parse_guid(iface: &str) -> BResult<GUID> {
    guid_from_str(iface).ok_or_else(|| {
        BackendError::Io(format!(
            "invalid adapter id '{iface}' (expected an interface GUID)"
        ))
    })
}

impl Windows {
    pub fn new() -> Self {
        Self {
            wlan: Mutex::new(None),
            net: Mutex::new(None),
            gate: Arc::new(Mutex::new(LocationGate::default())),
        }
    }

    /// A second instance with its own handle that shares the location gate.
    fn sharing(&self) -> Self {
        Self {
            wlan: Mutex::new(None),
            net: Mutex::new(None),
            gate: self.gate.clone(),
        }
    }

    /// Runs `f` on the shared Native Wifi handle (opened on first use, reopened once if the
    /// service was restarted meanwhile).
    fn with_wlan<R>(&self, f: impl Fn(&wlan::Handle) -> Result<R, u32>) -> BResult<R> {
        let mut g = lock(&self.wlan);
        let mut last = 0;
        for _ in 0..2 {
            if g.is_none() {
                *g = Some(wlan::Handle::open().map_err(win_err)?);
            }
            match g.as_ref().map(&f) {
                Some(Err(ERROR_INVALID_HANDLE)) => {
                    *g = None;
                    last = ERROR_INVALID_HANDLE;
                }
                Some(r) => return r.map_err(win_err),
                None => {}
            }
        }
        Err(win_err(last))
    }

    /// [`Windows::with_wlan`] for the calls that Windows 11 counts as requests for the location
    /// (`WlanGetNetworkBssList`, `WlanQueryInterface` for the current connection, `WlanScan`):
    /// once Windows has refused one, none is made until `try_again` or a new `subscribe`.
    fn with_location<R>(&self, f: impl Fn(&wlan::Handle) -> Result<R, u32>) -> BResult<R> {
        if lock(&self.gate).blocked() {
            return Err(BackendError::PermissionDenied(location::HIDDEN.into()));
        }
        self.probe_location(f)
    }

    /// Makes the call whatever the gate says and records what Windows answers.
    fn probe_location<R>(&self, f: impl Fn(&wlan::Handle) -> Result<R, u32>) -> BResult<R> {
        match self.with_wlan(f) {
            Err(BackendError::PermissionDenied(_)) => {
                lock(&self.gate).denied();
                Err(BackendError::PermissionDenied(location::HIDDEN.into()))
            }
            Ok(v) => {
                lock(&self.gate).granted();
                Ok(v)
            }
            Err(e) => Err(e),
        }
    }

    fn nets(&self) -> BResult<Vec<AdapterNet>> {
        let mut g = lock(&self.net);
        if let Some((t, v)) = g.as_ref()
            && t.elapsed() < NET_TTL
        {
            return Ok(v.clone());
        }
        let v = iphlp::adapters().map_err(win_err)?;
        *g = Some((Instant::now(), v.clone()));
        Ok(v)
    }

    fn net_of(&self, iface: &str) -> Option<AdapterNet> {
        self.nets().ok()?.into_iter().find(|n| n.matches(iface))
    }

    /// BSSID and SSID of the AP the adapter is connected to right now.
    fn ap_now(&self, guid: &GUID) -> Option<(Bssid, String)> {
        let a = self
            .with_location(|h| wlan::current_connection(h, guid))
            .ok()??;
        let assoc = a.wlanAssociationAttributes;
        Some((
            Bssid(assoc.dot11Bssid),
            ssid_to_string(&assoc.dot11Ssid).unwrap_or_default(),
        ))
    }

    /// Like [`Windows::ap_now`], but Windows may need a moment after a notification.
    fn ap_after_notification(&self, guid: &GUID) -> Option<(Bssid, String)> {
        for attempt in 0..3 {
            if let Some(ap) = self.ap_now(guid) {
                return Some(ap);
            }
            if lock(&self.gate).blocked() {
                return None; // Windows refuses: waiting does not change that
            }
            if attempt < 2 {
                thread::sleep(Duration::from_millis(200));
            }
        }
        None
    }
}

impl AdapterSource for Windows {
    fn list(&self) -> BResult<Vec<AdapterInfo>> {
        let ifs = self.with_wlan(wlan::interfaces)?;
        let nets = self.nets().unwrap_or_default(); // friendly names and MAC are a bonus
        Ok(ifs
            .into_iter()
            .map(|i| {
                let net = nets.iter().find(|n| n.matches(&i.id));
                let name = match net
                    .map(|n| n.friendly_name.as_str())
                    .filter(|f| !f.is_empty())
                {
                    Some(f) if !i.description.is_empty() => format!("{f} ({})", i.description),
                    Some(f) => f.to_string(),
                    None => i.description.clone(),
                };
                AdapterInfo {
                    kind: if i.description.to_ascii_lowercase().contains("usb") {
                        AdapterKind::UsbExternal
                    } else {
                        AdapterKind::Unknown
                    },
                    mac: net.map(|n| n.mac.clone()).unwrap_or_default(),
                    id: i.id,
                    name,
                }
            })
            .collect())
    }
}

impl Windows {
    /// The connection as far as Windows tells it while location access is off: whether the
    /// adapter is connected, the signal and the channel – none of them is a call that needs the
    /// location. No Wi-Fi name, no access point (`location::hidden_connection`).
    fn current_without_names(&self, iface: &str, guid: &GUID) -> BResult<Option<ConnectionInfo>> {
        if !self.with_wlan(|h| wlan::is_connected(h, guid))? {
            return Ok(None);
        }
        let rssi = self
            .with_wlan(|h| Ok(wlan::rssi(h, guid)))
            .ok()
            .flatten()
            .ok_or(BackendError::Unsupported("driver reports no signal in dBm"))?;
        let channel = self
            .with_wlan(|h| Ok(wlan::channel_number(h, guid)))
            .ok()
            .flatten();
        let ipv4 = self.net_of(iface).and_then(|n| iphlp::first_ipv4(&n));
        Ok(Some(location::hidden_connection(rssi, channel, ipv4)))
    }
}

impl ConnectionMonitor for Windows {
    fn hidden(&self) -> Option<String> {
        lock(&self.gate)
            .blocked()
            .then(|| location::HIDDEN.to_string())
    }

    /// The "Try again" button: the next round makes the calls again (Windows may show its own
    /// notice for that).
    fn try_again(&self) {
        lock(&self.gate).reset();
    }

    fn current(&self, iface: &str) -> BResult<Option<ConnectionInfo>> {
        let guid = parse_guid(iface)?;
        let attrs = match self.with_location(|h| wlan::current_connection(h, &guid)) {
            Ok(Some(a)) => a,
            Ok(None) => return Ok(None),
            Err(BackendError::PermissionDenied(_)) => {
                return self.current_without_names(iface, &guid);
            }
            Err(e) => return Err(e),
        };
        let assoc = attrs.wlanAssociationAttributes;
        let bssid = Bssid(assoc.dot11Bssid);

        // The BSS cache entry of the current AP: frequency, advertised standard, fallback RSSI.
        let entry = self
            .with_location(|h| wlan::bss_block(h, &guid))
            .ok()
            .and_then(|blk| bss::split(&blk).into_iter().find(|b| b.bssid() == bssid));

        // RSSI: dedicated query → cache entry. Nothing is derived from the percentage.
        let rssi = self
            .with_wlan(|h| Ok(wlan::rssi(h, &guid)))
            .ok()
            .flatten()
            .or_else(|| entry.as_ref().map(|b| b.entry.lRssi).filter(|v| *v < 0))
            .ok_or(BackendError::Unsupported("driver reports no signal in dBm"))?;

        let freq_mhz = entry
            .as_ref()
            .map(|b| b.freq_mhz())
            .filter(|f| *f > 0)
            .or_else(|| {
                self.with_wlan(|h| Ok(wlan::channel_number(h, &guid)))
                    .ok()
                    .flatten()
                    .and_then(util::freq_of_channel)
            })
            .unwrap_or(0);
        let band = Band::from_freq_mhz(freq_mhz);
        let standard = util::phy_standard(assoc.dot11PhyType)
            .or_else(|| entry.as_ref().map(|b| parse_standard(&b.ies)))
            .unwrap_or(WifiStandard::Legacy);
        let kbps = |v: u32| (v > 0).then_some(v as f32 / 1000.0);

        Ok(Some(ConnectionInfo {
            ssid: ssid_to_string(&assoc.dot11Ssid).unwrap_or_default(),
            bssid,
            ipv4: self.net_of(iface).and_then(|n| iphlp::first_ipv4(&n)),
            rssi_dbm: rssi.clamp(-127, 0) as i16,
            signal_pct: assoc.wlanSignalQuality.min(100) as u8,
            channel: band.channel_of(freq_mhz),
            freq_mhz,
            band,
            standard,
            rx_mbps: kbps(assoc.ulRxRate),
            tx_mbps: kbps(assoc.ulTxRate),
            link_width_mhz: None, // the WLAN API does not report it
        }))
    }

    /// The authentication and cipher algorithm of the connection (`util::security_facts`). The
    /// WLAN API tells nothing else about the association.
    fn association(&self, iface: &str) -> BResult<AssocFacts> {
        let guid = parse_guid(iface)?;
        let Some(attrs) = self.with_location(|h| wlan::current_connection(h, &guid))? else {
            return Ok(AssocFacts::default());
        };
        let sec = attrs.wlanSecurityAttributes;
        Ok(util::security_facts(
            sec.dot11AuthAlgorithm,
            sec.dot11CipherAlgorithm,
        ))
    }

    fn details(&self, iface: &str) -> BResult<NetworkDetails> {
        let guid = parse_guid(iface)?;
        let net = self
            .nets()?
            .into_iter()
            .find(|n| n.matches(iface))
            .ok_or_else(|| BackendError::Io(format!("adapter {iface} not found")))?;
        let lease = iphlp::lease(&util::guid_to_string(&guid)).ok().flatten();
        let p = proxy::summarize(iphlp::ie_proxy(), iphlp::winhttp_default_proxy());

        // DHCP is known for certain here: either the DHCP client owns the address or it is static.
        let dhcp_enabled = lease
            .as_ref()
            .map(|l| l.dhcp_enabled)
            .unwrap_or(net.dhcp_enabled);
        let dhcp_note = match (&lease, dhcp_enabled) {
            (Some(l), true) if l.obtained.is_some() => {
                "DHCP values from the Windows IP Helper (GetAdaptersInfo / GetAdaptersAddresses).".to_string()
            }
            (_, true) => "The adapter uses DHCP, but Windows reports no lease times (lease not obtained yet?). Values from the Windows IP Helper.".to_string(),
            (_, false) => "The adapter has a static IPv4 configuration (no DHCP client) – there is no lease.".to_string(),
        };
        let dhcp_note = format!(
            "{dhcp_note}\nWPAD (DHCP option 252) is not shown: Windows hands it only to its DHCP client service; reading it would need an active DHCPINFORM request."
        );

        Ok(NetworkDetails {
            mac: net.mac.clone(),
            ipv4: net.ipv4.iter().map(|(a, _)| *a).collect(),
            ipv6: net.ipv6.clone(),
            subnet_mask: net.ipv4.first().map(|(_, p)| prefix_to_mask(*p)),
            dhcp_enabled: Some(dhcp_enabled),
            dhcp_server: if dhcp_enabled {
                lease.as_ref().and_then(|l| l.server).or(net.dhcp_server)
            } else {
                None
            },
            lease_obtained: lease.as_ref().and_then(|l| l.obtained),
            lease_expires: lease.as_ref().and_then(|l| l.expires),
            gateways: net.gateways.clone(),
            dns: net.dns.clone(),
            proxy: p.proxy,
            wpad: None,
            dhcp_note: Some(dhcp_note),
            proxy_note: Some(p.note),
            adapter_channels: None, // Windows has no call for the channels the adapter may use
            adapter_bands: Vec::new(),
        })
    }
}

impl WifiScanner for Windows {
    /// `WlanScan` has no documented limit; Microsoft requires a driver that meets the logo
    /// requirements to complete a scan within 4 s, and a request during a scan is of no use.
    fn scan_limit(&self) -> ScanLimit {
        ScanLimit::Pause(Duration::from_secs(4))
    }

    /// **Active**, only for the "Scan now!" button: `WlanScan`.
    fn request_scan(&self, iface: &str) -> BResult<()> {
        let guid = parse_guid(iface)?;
        // a press is the person asking: Windows is asked even if it refused before
        self.probe_location(|h| wlan::scan(h, &guid))
    }

    /// Passive: what Windows has collected on its own. `WlanScan` is called by the button only.
    fn cached_results(&self, iface: &str) -> BResult<Vec<ApEntry>> {
        let guid = parse_guid(iface)?;
        let blk = self.with_location(|h| wlan::bss_block(h, &guid))?;
        Ok(bss::to_ap_entries(&blk, now_ms()))
    }
}

impl LinkStatsSource for Windows {
    fn read(&self, iface: &str) -> BResult<LinkStats> {
        let c = iphlp::if_counters(&parse_guid(iface)?).map_err(win_err)?;
        Ok(LinkStats {
            rx_bytes: Some(c.in_octets),
            tx_bytes: Some(c.out_octets),
            rx_packets: Some(c.in_packets),
            tx_packets: Some(c.out_packets),
            rx_errors: Some(c.in_errors),
            tx_errors: Some(c.out_errors),
            rx_dropped: Some(c.in_discards),
            tx_dropped: Some(c.out_discards),
            // Windows exposes neither MAC retries nor beacon loss as counters: not measurable.
            retries: None,
            beacon_loss: None,
        })
    }
}

impl EventSource for Windows {
    fn subscribe(&self, iface: &str) -> BResult<Receiver<DiagEvent>> {
        let guid = parse_guid(iface)?;
        // a new adapter selection asks Windows once more what it refused before
        lock(&self.gate).reset();
        let (raw_tx, raw_rx) = mpsc::channel();
        let sub = wlan::Subscription::start(guid, raw_tx).map_err(win_err)?;

        let lookup = self.sharing(); // its own handle: the callback thread never touches ours
        let mut dec = Decoder::default();
        if let Some((bssid, ssid)) = lookup.ap_now(&guid) {
            dec.seed(bssid, ssid);
        }

        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("wlan-events".into())
            .spawn(move || {
                let _sub = sub; // unregisters when this thread ends
                loop {
                    let events = match raw_rx.recv_timeout(Duration::from_secs(1)) {
                        Ok(raw) => {
                            let ts = now_ms();
                            match notif::decode(raw.source, raw.code, &raw.data) {
                                Some(n) => {
                                    dec.feed(ts, n, &mut || lookup.ap_after_notification(&guid))
                                }
                                None => dec.tick(ts),
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => dec.tick(now_ms()),
                        Err(RecvTimeoutError::Disconnected) => return,
                    };
                    for ev in events {
                        if tx.send(ev).is_err() {
                            return; // nobody listens any more
                        }
                    }
                }
            })
            .map_err(|e| BackendError::Io(e.to_string()))?;
        Ok(rx)
    }
}
