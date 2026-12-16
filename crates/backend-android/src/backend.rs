//! `Android`: the trait implementations over the JNI calls.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use wifi_wabbit_core::events::DiagEvent;
use wifi_wabbit_core::models::*;
use wifi_wabbit_core::traits::*;

use crate::conn_api::{WifiNet, wifi_network};
use crate::events::Decoder;
use crate::jni_util::{JErr, with_activity, with_env};
use crate::net::{self, ipv4_list};
use crate::wifi::{WifiState, interpret};
use crate::{notes, perm, wifi_api};

/// Snapshots for the event decoder.
const POLL: Duration = Duration::from_millis(250);
/// The monitor asks for the link properties more often than they change.
const CACHE: Duration = Duration::from_millis(1500);
/// Reading a scan list with all information elements takes many JNI calls; the system updates it
/// only every few minutes. Entries returned from the cache have their age advanced accordingly.
const SCAN_CACHE: Duration = Duration::from_secs(5);
/// How often the permission dialog is shown at most (Android stops showing it after two refusals).
const MAX_REQUESTS: u32 = 3;
const REQUEST_EVERY: Duration = Duration::from_secs(45);

fn to_error(e: JErr) -> BackendError {
    match e {
        JErr::Security(s) => BackendError::PermissionDenied(s),
        JErr::Java(s) | JErr::Jni(s) => BackendError::Io(s),
    }
}

/// Number of the newest event subscription; an older polling thread sees it moved on and ends
/// (the receiver of a dropped subscription would otherwise only be noticed with the next event).
static GENERATION: AtomicU32 = AtomicU32::new(0);

#[derive(Default)]
struct Cache {
    scan: Option<(Instant, Vec<ApEntry>)>,
    net: Option<(Instant, Option<WifiNet>)>,
}

pub struct Android {
    cache: Mutex<Cache>,
    requests: AtomicU32,
    last_request: Mutex<Option<Instant>>,
}

impl Default for Android {
    fn default() -> Self {
        Self::new()
    }
}

impl Android {
    pub fn new() -> Self {
        let a = Android {
            cache: Mutex::new(Cache::default()),
            requests: AtomicU32::new(0),
            last_request: Mutex::new(None),
        };
        a.ask_for_permission();
        a
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Shows the permission dialog if it is still missing – at start, and again from time to time
    /// while the Wi-Fi name stays hidden, but never more than [`MAX_REQUESTS`] times.
    fn ask_for_permission(&self) {
        if self.requests.load(Ordering::Relaxed) >= MAX_REQUESTS {
            return;
        }
        {
            let mut last = self.last_request.lock().unwrap_or_else(|e| e.into_inner());
            if last.is_some_and(|t| t.elapsed() < REQUEST_EVERY) {
                return;
            }
            *last = Some(Instant::now());
        }
        if let Ok(false) = with_env(perm::granted) {
            self.requests.fetch_add(1, Ordering::Relaxed);
            // the dialog needs the activity (an error: it is gone, the app is closing)
            let _ = with_activity(perm::request);
        }
    }

    /// `WifiInfo` as a state (plus the SDK level it was read at).
    fn state(&self) -> Result<WifiState, JErr> {
        with_env(|env, ctx| {
            let sdk = wifi_api::sdk_int(env)?;
            let wifi = wifi_api::wifi_manager(env, ctx)?;
            Ok(interpret(&wifi_api::read_wifi(env, &wifi, sdk)?))
        })
    }

    fn wifi_net(&self) -> Result<Option<WifiNet>, JErr> {
        if let Some((t, n)) = &self.cache().net
            && t.elapsed() < CACHE
        {
            return Ok(n.clone());
        }
        let n = with_env(|env, ctx| {
            let sdk = wifi_api::sdk_int(env)?;
            wifi_network(env, ctx, sdk, true)
        })?;
        self.cache().net = Some((Instant::now(), n.clone()));
        Ok(n)
    }

    fn scan_list(&self) -> Result<Vec<ApEntry>, JErr> {
        if let Some((t, v)) = &self.cache().scan
            && t.elapsed() < SCAN_CACHE
        {
            let aged = t.elapsed().as_millis().min(u32::MAX as u128) as u32;
            return Ok(v
                .iter()
                .cloned()
                .map(|mut a| {
                    a.seen_ms_ago = a.seen_ms_ago.map(|s| s.saturating_add(aged));
                    a
                })
                .collect());
        }
        let v = with_env(|env, ctx| {
            let sdk = wifi_api::sdk_int(env)?;
            let wifi = wifi_api::wifi_manager(env, ctx)?;
            wifi_api::read_scan(env, &wifi, sdk)
        })?;
        self.cache().scan = Some((Instant::now(), v.clone()));
        Ok(v)
    }

    fn hidden_reason(&self) -> String {
        let (granted, on) =
            with_env(|env, ctx| Ok((perm::granted(env, ctx)?, perm::location_on(env, ctx)?)))
                .unwrap_or((false, true));
        notes::hidden(granted, on)
    }
}

impl AdapterSource for Android {
    fn list(&self) -> BResult<Vec<AdapterInfo>> {
        let iface = self
            .wifi_net()
            .map_err(to_error)?
            .and_then(|n| n.link.iface)
            .unwrap_or_else(|| "wlan0".into());
        Ok(vec![AdapterInfo {
            id: iface,
            name: "Wi-Fi (Android)".into(),
            kind: AdapterKind::Internal,
            mac: notes::MAC_HIDDEN.into(),
        }])
    }
}

impl ConnectionMonitor for Android {
    fn current(&self, _iface: &str) -> BResult<Option<ConnectionInfo>> {
        match self.state().map_err(to_error)? {
            WifiState::Disconnected(_) | WifiState::Connecting(_) => Ok(None),
            WifiState::Hidden { .. } => {
                self.ask_for_permission();
                Err(BackendError::PermissionDenied(self.hidden_reason()))
            }
            WifiState::Connected(link) => {
                let ipv4 = self
                    .wifi_net()
                    .ok()
                    .flatten()
                    .and_then(|n| ipv4_list(&n.link).first().copied());
                // Android leaves signal, frequency or standard out on some versions: the scan
                // entry of the same access point fills in (never a guess).
                let scan = if link.rssi_dbm.is_none()
                    || link.freq_mhz.is_none()
                    || link.standard.is_none()
                {
                    self.scan_list()
                        .ok()
                        .and_then(|l| l.into_iter().find(|a| a.bssid == link.bssid))
                } else {
                    None
                };
                link.to_connection(ipv4, scan.as_ref())
                    .map(Some)
                    .ok_or_else(|| BackendError::Io("Android reported neither signal strength nor frequency for this connection".into()))
            }
        }
    }

    /// The security type `WifiInfo` gives (API 31+), as the key management suite.
    fn association(&self, _iface: &str) -> BResult<AssocFacts> {
        let raw = with_env(|env, ctx| {
            let sdk = wifi_api::sdk_int(env)?;
            let wifi = wifi_api::wifi_manager(env, ctx)?;
            wifi_api::read_wifi(env, &wifi, sdk)
        })
        .map_err(to_error)?;
        Ok(crate::wifi::security_facts(&raw))
    }

    fn details(&self, _iface: &str) -> BResult<NetworkDetails> {
        let link = self.wifi_net().ok().flatten().map(|n| n.link);
        let dhcp = with_env(|env, ctx| {
            let wifi = wifi_api::wifi_manager(env, ctx)?;
            wifi_api::read_dhcp(env, &wifi)
        })
        .ok()
        .flatten();
        let mut d = net::details(link.as_ref(), dhcp);
        d.adapter_bands = with_env(|env, ctx| {
            let sdk = wifi_api::sdk_int(env)?;
            let wifi = wifi_api::wifi_manager(env, ctx)?;
            Ok(wifi_api::read_bands(env, &wifi, sdk))
        })
        .unwrap_or_default();
        Ok(d)
    }
}

impl WifiScanner for Android {
    /// Android 9 and later: four scans per app in 2 minutes while it is in the foreground (the
    /// Developer option "Wi-Fi scan throttling" switches that off; the app cannot see it).
    fn scan_limit(&self) -> ScanLimit {
        ScanLimit::Window {
            count: 4,
            span: Duration::from_secs(120),
        }
    }

    /// **Active**, only for the "Scan now!" button: `WifiManager.startScan()`. Android limits it
    /// and says `false`; that is reported, not worked around.
    fn request_scan(&self, _iface: &str) -> BResult<()> {
        let started = with_env(|env, ctx| {
            let wifi = wifi_api::wifi_manager(env, ctx)?;
            wifi_api::start_scan(env, &wifi)
        })
        .map_err(to_error)?;
        if started {
            // what the scan finds is read again at once, not after the cache time
            self.cache().scan = None;
            Ok(())
        } else {
            Err(BackendError::Io(notes::scan_refused().into()))
        }
    }

    fn cached_results(&self, _iface: &str) -> BResult<Vec<ApEntry>> {
        match self.scan_list() {
            Ok(v) => Ok(v),
            Err(JErr::Security(_)) => {
                self.ask_for_permission();
                Err(BackendError::PermissionDenied(self.hidden_reason()))
            }
            Err(e) => Err(to_error(e)),
        }
    }
}

impl LinkStatsSource for Android {
    fn read(&self, _iface: &str) -> BResult<LinkStats> {
        let t = with_env(|env, _| wifi_api::read_traffic(env)).map_err(to_error)?;
        if t.rx_bytes.is_none() && t.tx_bytes.is_none() {
            return Err(BackendError::Unsupported(
                "this device does not count traffic (TrafficStats)",
            ));
        }
        // No error counters, retries or beacon loss exist for apps: they stay `None`.
        Ok(LinkStats {
            rx_bytes: t.rx_bytes,
            tx_bytes: t.tx_bytes,
            rx_packets: t.rx_packets,
            tx_packets: t.tx_packets,
            ..Default::default()
        })
    }
}

impl PerformanceSource for Android {
    fn sample(&self, _iface: &str) -> BResult<PerformanceSample> {
        Err(BackendError::Unsupported(notes::NO_TCP))
    }
}

impl EventSource for Android {
    fn subscribe(&self, _iface: &str) -> BResult<Receiver<DiagEvent>> {
        // Fails early if the JVM cannot be reached at all.
        let first = self.state().map_err(to_error)?;
        let (tx, rx) = mpsc::channel();
        let generation = GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        let mut dec = Decoder::default();
        if let WifiState::Connected(l) = &first {
            dec.seed(l.bssid, l.ssid.clone().unwrap_or_default());
        }
        thread::Builder::new()
            .name("android-wifi-poll".into())
            .spawn(move || {
                let me = Android::new_quiet();
                let mut fails = 0u32;
                while GENERATION.load(Ordering::Acquire) == generation {
                    thread::sleep(POLL);
                    match me.state() {
                        Ok(s) => {
                            fails = 0;
                            for e in dec.observe(now_ms(), &s) {
                                if tx.send(e).is_err() {
                                    return; // the receiver is gone: the monitor stopped
                                }
                            }
                        }
                        Err(_) => {
                            fails += 1;
                            thread::sleep(Duration::from_millis(250 * u64::from(fails.min(8))));
                        }
                    }
                }
            })
            .map_err(|e| BackendError::Io(e.to_string()))?;
        Ok(rx)
    }
}

impl Android {
    /// Like [`Android::new`], without the permission dialog (for the polling thread).
    fn new_quiet() -> Self {
        Android {
            cache: Mutex::new(Cache::default()),
            requests: AtomicU32::new(MAX_REQUESTS),
            last_request: Mutex::new(None),
        }
    }
}
