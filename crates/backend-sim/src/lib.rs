//! Simulation backend: delivers a scripted roaming scenario through the same
//! traits as the real backends. Purpose: UI development, demo, tests and
//! presentation of platform gaps ("nicht messbar") without hardware.
//!
//! Two profiles:
//! * `Desktop`     – Linux/Windows-like: all counters, reason codes, k/v/r.
//! * `AndroidLike` – byte counters only (TrafficStats), no error counters,
//!   no RTT/DNS, no reason codes; k/v/r from ScanResult IEs
//!   (API 30+), empty for some APs → "not measurable".

#![forbid(unsafe_code)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use wifi_wabbit_core::channel_plan;
use wifi_wabbit_core::dns_probe::{DnsCheck, DnsOptions, DnsReply, Rcode, ServerCheck};
use wifi_wabbit_core::events::DiagEvent;
use wifi_wabbit_core::ie_parser::{parse_capabilities, parse_radio};
use wifi_wabbit_core::models::*;
use wifi_wabbit_core::traits::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Desktop,
    AndroidLike,
}

struct SimAp {
    bssid: Bssid,
    ssid: Option<&'static str>,
    channel: u16,
    freq: u32,
    standard: WifiStandard,
    base_rssi: i16,
    ies: Vec<u8>,
    /// Device delivers no IEs for this AP (Android vendor dependence).
    android_ies_empty: bool,
    /// AP without a working VLAN/gateway ("black-hole AP").
    black_hole: bool,
    ft: bool,
}

struct World {
    start: Instant,
    last: Instant,
    rng: u64,
    cur: usize,
    connected: bool,
    rssi_penalty: i16,
    retries: u64,
    rx_err: u64,
    tx_err: u64,
    rx_drop: u64,
    tx_drop: u64,
    beacon_loss: u64,
    rx_bytes: u64,
    tx_bytes: u64,
    rx_packets: u64,
    tx_packets: u64,
}

impl World {
    fn rnd(&mut self, lo: u64, hi: u64) -> u64 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        let v = self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D);
        lo + v % (hi - lo).max(1)
    }

    fn advance(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        if !self.connected || dt <= 0.0 {
            return;
        }
        let (rx_rate, tx_rate) = (self.rnd(300_000, 1_500_000), self.rnd(80_000, 400_000));
        let (rx, tx) = ((rx_rate as f64 * dt) as u64, (tx_rate as f64 * dt) as u64);
        self.rx_bytes += rx;
        self.tx_bytes += tx;
        // Downloads come in large frames, uploads are mostly small ones and acknowledgements.
        let (rx_size, tx_size) = (self.rnd(700, 1400), self.rnd(150, 700));
        self.rx_packets += rx / rx_size;
        self.tx_packets += tx / tx_size;
        self.retries += self.rnd(0, 3);
        if self.rnd(0, 40) == 0 {
            self.rx_err += 1;
        }
        if self.rnd(0, 60) == 0 {
            self.rx_drop += 1;
        }
        if self.rnd(0, 90) == 0 {
            self.tx_drop += 1;
        }
    }
}

#[doc(hidden)]
pub struct Inner {
    profile: Profile,
    aps: Vec<SimAp>,
    home_count: usize,
    w: Mutex<World>,
    /// How often a scan was asked for ("Scan now!").
    scan_requests: AtomicU32,
    /// How the simulated platform limits scans (read once when the monitor starts).
    scan_limit: Mutex<ScanLimit>,
    /// Why the simulated platform hides the Wi-Fi name and the access point (`None` = it does
    /// not): a connection without SSID and BSSID, no scan list, until "Try again".
    hidden: Mutex<Option<String>>,
    /// How often "Try again" asked the platform again.
    tries: AtomicU32,
}

/// Cheaply cloneable handle to the shared simulation.
#[derive(Clone)]
pub struct SimBackend(Arc<Inner>);

impl std::ops::Deref for SimBackend {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

// ───────────── IE building blocks (real bytes, so the parser takes part) ─────────────

fn tlv(id: u8, body: &[u8]) -> Vec<u8> {
    let mut v = vec![id, body.len() as u8];
    v.extend_from_slice(body);
    v
}

/// What a desktop adapter in Germany lists: channel 144 off, 36–48 indoors, DFS from 52, and
/// the lower 6 GHz band (to channel 93) indoors without active scanning.
fn sim_channels() -> AdapterChannels {
    let mut channels = Vec::new();
    let mut ch = |freq_mhz: u32, f: fn(&mut AdapterChannel)| {
        let mut c = AdapterChannel {
            freq_mhz,
            disabled: false,
            no_ir: false,
            radar: false,
            indoor_only: false,
        };
        f(&mut c);
        channels.push(c);
    };
    for n in 1..=13u32 {
        ch(2407 + 5 * n, |_| {});
    }
    for n in (36..=48u32).step_by(4) {
        ch(5000 + 5 * n, |c| c.indoor_only = true);
    }
    for n in (52..=64u32).step_by(4).chain((100..=140).step_by(4)) {
        ch(5000 + 5 * n, |c| c.radar = true);
    }
    ch(5000 + 5 * 144, |c| c.disabled = true);
    for n in (149..=165u32).step_by(4) {
        ch(5000 + 5 * n, |_| {});
    }
    for n in (1..=93u32).step_by(4) {
        ch(5950 + 5 * n, |c| {
            c.indoor_only = true;
            c.no_ir = true;
        });
    }
    AdapterChannels {
        regdomain: Some("DE".into()),
        channels,
    }
}

/// Operation elements and Country element of a simulated AP: Wi-Fi 4 bonds 40 MHz,
/// Wi-Fi 5/6 on 5 GHz 80 MHz, a 6 GHz AP 160 MHz; 2.4 GHz stays at 20 MHz.
fn radio_ies(freq: u32, standard: WifiStandard) -> Vec<u8> {
    let band = Band::from_freq_mhz(freq);
    let primary = band.channel_of(freq);
    let centre = |w: u16| {
        channel_plan::span(band, primary, w, None, &[])
            .map(|s| ((s.first + s.last) / 2) as u8)
            .unwrap_or(0)
    };
    let mut out = Vec::new();
    // Country element: the AP announces the channels of its own band (Germany).
    out.extend(match band {
        Band::Ghz2_4 => tlv(7, &[b'D', b'E', b' ', 1, 13, 20]),
        Band::Ghz5 => tlv(7, &[b'D', b'E', b' ', 36, 4, 23, 52, 4, 23, 100, 11, 30, 0]),
        Band::Ghz6 => tlv(7, &[b'D', b'E', b' ', 201, 131, 0]),
    });
    let p = primary as u8;
    match (band, standard) {
        (Band::Ghz2_4, _) => out.extend(tlv(61, &[p, 0, 0, 0, 0])),
        (Band::Ghz5, WifiStandard::Wifi4) => {
            let above = primary % 8 == 4; // 36, 44 … have their partner above
            out.extend(tlv(61, &[p, if above { 0b101 } else { 0b111 }, 0, 0, 0]));
        }
        (Band::Ghz5, _) => {
            out.extend(tlv(61, &[p, 0b101, 0, 0, 0]));
            out.extend(tlv(192, &[1, centre(80), 0, 0, 0]));
        }
        (Band::Ghz6, _) => {
            // HE Operation with 6 GHz Operation Information (bit 17): 160 MHz
            out.extend(tlv(
                255,
                &[36, 0, 0, 0b10, 0, 0, 0, p, 3, centre(80), centre(160), 0],
            ));
        }
    }
    out
}

fn build_ies(k: bool, v: bool, r: bool, freq: u32, standard: WifiStandard) -> Vec<u8> {
    let mut out = tlv(0, b""); // SSID IE (content irrelevant)
    let mut rsn = vec![1, 0, 0x00, 0x0F, 0xAC, 4, 1, 0, 0x00, 0x0F, 0xAC, 4];
    let akms: &[u8] = if r { &[2, 4] } else { &[2] }; // PSK (+ FT-PSK)
    rsn.extend([akms.len() as u8, 0]);
    for a in akms {
        rsn.extend([0x00, 0x0F, 0xAC, *a]);
    }
    rsn.extend([0x80, 0]); // RSN capabilities: PMF capable
    out.extend(tlv(48, &rsn));
    if k {
        out.extend(tlv(70, &[0b0011_0010, 0, 0, 0, 0])); // NR + Beacon passive/active
    }
    out.extend(tlv(127, &[0x04, 0, if v { 0b0000_1000 } else { 0 }])); // Bit 19 BSS Transition
    if r {
        out.extend(tlv(54, &[0x42, 0x01, 0x01])); // MDID 0x0142, FT-over-DS
    }
    out.extend(radio_ies(freq, standard));
    out
}

fn ap(
    last: u8,
    ssid: Option<&'static str>,
    channel: u16,
    freq: u32,
    standard: WifiStandard,
    base_rssi: i16,
    kvr: (bool, bool, bool),
) -> SimAp {
    SimAp {
        bssid: Bssid([0x3c, 0xa6, 0x2f, 0x11, 0x22, last]),
        ssid,
        channel,
        freq,
        standard,
        base_rssi,
        ies: build_ies(kvr.0, kvr.1, kvr.2, freq, standard),
        android_ies_empty: false,
        black_hole: false,
        ft: kvr.2,
    }
}

impl SimBackend {
    pub fn new(profile: Profile) -> Self {
        let corp = Some("Corp-WiFi");
        let mut aps = vec![
            ap(
                0x01,
                corp,
                36,
                5180,
                WifiStandard::Wifi6,
                -52,
                (true, true, true),
            ),
            ap(
                0x02,
                corp,
                100,
                5500,
                WifiStandard::Wifi6,
                -61,
                (true, true, true),
            ),
            // Misconfigured: good signal strength, but no gateway/VLAN, no 11r
            ap(
                0x03,
                corp,
                6,
                2437,
                WifiStandard::Wifi4,
                -57,
                (true, true, false),
            ),
            ap(
                0x04,
                corp,
                37,
                6135,
                WifiStandard::Wifi7,
                -66,
                (true, true, true),
            ),
        ];
        aps[2].black_hole = true;
        let home_count = aps.len();

        let mut n =
            |last, ssid, ch, f, std, rssi, kvr| aps.push(ap(last, ssid, ch, f, std, rssi, kvr));
        n(
            0x10,
            Some("Corp-Guest"),
            36,
            5180,
            WifiStandard::Wifi6,
            -63,
            (true, true, false),
        );
        n(
            0x11,
            Some("Neighbor-5G"),
            44,
            5220,
            WifiStandard::Wifi5,
            -71,
            (true, false, false),
        );
        n(
            0x12,
            Some("Guest-Cafe"),
            1,
            2412,
            WifiStandard::Wifi4,
            -74,
            (false, true, false),
        );
        n(
            0x13,
            None,
            6,
            2437,
            WifiStandard::Wifi4,
            -79,
            (false, false, false),
        );
        n(
            0x14,
            Some("IoT-Net"),
            11,
            2462,
            WifiStandard::Wifi4,
            -68,
            (false, false, false),
        );
        n(
            0x15,
            Some("Lab-6E"),
            69,
            6295,
            WifiStandard::Wifi6,
            -77,
            (true, true, true),
        );
        // Android-typical: some devices deliver no IEs for individual APs
        aps[home_count + 1].android_ies_empty = true;
        aps[home_count + 5].android_ies_empty = true;

        SimBackend(Arc::new(Inner {
            profile,
            aps,
            home_count,
            w: Mutex::new(World {
                start: Instant::now(),
                last: Instant::now(),
                rng: 0x9E37_79B9_7F4A_7C15,
                cur: 0,
                connected: true,
                rssi_penalty: 0,
                retries: 1200,
                rx_err: 3,
                tx_err: 0,
                rx_drop: 11,
                tx_drop: 4,
                beacon_loss: 0,
                rx_bytes: 4_200_000_000,
                tx_bytes: 640_000_000,
                rx_packets: 3_400_000,
                tx_packets: 2_100_000,
            }),
            scan_requests: AtomicU32::new(0),
            scan_limit: Mutex::new(ScanLimit::Pause(std::time::Duration::from_secs(10))),
            hidden: Mutex::new(None),
            tries: AtomicU32::new(0),
        }))
    }

    /// How often a scan was asked for through `WifiScanner::request_scan`.
    pub fn scan_requests(&self) -> u32 {
        self.scan_requests.load(Ordering::Relaxed)
    }

    /// The simulated platform hides the Wi-Fi name and the access point from now on, for the
    /// reason given (like Windows 11 with location access off); [`SimBackend::allow_identity`]
    /// or "Try again" ends it.
    pub fn hide_identity(&self, why: &str) {
        *self.hidden.lock().unwrap_or_else(|e| e.into_inner()) = Some(why.to_string());
    }

    /// The simulated platform tells the Wi-Fi name and the access point again.
    pub fn allow_identity(&self) {
        *self.hidden.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// How often "Try again" asked the platform again.
    pub fn tries(&self) -> u32 {
        self.tries.load(Ordering::Relaxed)
    }

    /// Changes the limit the simulated platform declares (a pause of 10 s by default, like the
    /// Linux one); the monitor reads it when it starts.
    pub fn set_scan_limit(&self, limit: ScanLimit) {
        *self.scan_limit.lock().unwrap_or_else(|e| e.into_inner()) = limit;
    }

    /// Bundles everything into `Sources` – one object, many trait roles.
    pub fn sources(&self) -> Sources {
        let me = Arc::new(self.clone());
        Sources {
            label: match self.profile {
                Profile::Desktop => "Simulation (desktop profile)".into(),
                Profile::AndroidLike => "Simulation (Android profile)".into(),
            },
            simulated: true,
            adapters: me.clone(),
            connection: me.clone(),
            scanner: me.clone(),
            events: Some(me.clone()),
            link_stats: me.clone(),
            performance: me.clone(),
            probe: me,
        }
    }
}

impl Inner {
    /// What the simulated exchange negotiated, as far as the platform would show it. The
    /// desktop profile behaves like Linux with mac80211: it sees the response frame, so it
    /// knows whether a Fast Transition happened, and the suite only for one (the RSN element
    /// is in the response of a Fast Transition alone). The phone profile shows nothing yet.
    fn facts_of(&self, ft: bool) -> AssocFacts {
        if self.profile != Profile::Desktop {
            return AssocFacts::default();
        }
        AssocFacts {
            akm: ft.then(|| "FT-PSK".to_string()),
            cipher: ft.then(|| "CCMP-128".to_string()),
            pmf: None,
            ft: Some(ft),
        }
    }

    fn w(&self) -> MutexGuard<'_, World> {
        self.w.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn caps_of(&self, a: &SimAp) -> NetworkCapabilities {
        if self.profile == Profile::AndroidLike && a.android_ies_empty {
            NetworkCapabilities::default() // → NotMeasurable
        } else {
            parse_capabilities(&a.ies)
        }
    }

    fn radio_of(&self, a: &SimAp) -> RadioInfo {
        if self.profile == Profile::AndroidLike && a.android_ies_empty {
            RadioInfo::default()
        } else {
            parse_radio(&a.ies, a.freq)
        }
    }

    fn rssi_of(&self, a: &SimAp, w: &World) -> i16 {
        let t = w.start.elapsed().as_secs_f64();
        let wobble = (3.0 * (t * 0.7 + a.bssid.0[5] as f64).sin()) as i16;
        a.base_rssi + wobble - w.rssi_penalty
    }

    /// Script: degradation → roam (every ~20 s), every 4th cycle a disconnect.
    /// Ends as soon as the receiver is dropped.
    fn script(&self, tx: Sender<DiagEvent>) {
        let mut next = Instant::now() + Duration::from_secs(8);
        let mut cycle = 0u32;
        loop {
            thread::sleep(Duration::from_millis(200));
            if Instant::now() < next {
                continue;
            }
            cycle += 1;
            let n = self.home_count;

            // 1) Degradation before the switch (counters + RSSI), so that the
            //    correlator can see the "state before".
            {
                let mut w = self.w();
                if !w.connected {
                    next = Instant::now() + Duration::from_secs(2);
                    continue;
                }
                let (re, rx, bl) = (w.rnd(3, 10), w.rnd(0, 3), w.rnd(0, 4));
                w.retries += re;
                w.rx_err += rx;
                if bl == 0 {
                    w.beacon_loss += 1;
                }
                w.rssi_penalty = 14;
            }
            thread::sleep(Duration::from_millis(1100));

            // 2) Disconnect/reconnect (every 4th cycle) or normal roam
            if cycle.is_multiple_of(4) {
                let (from, code) = {
                    let mut w = self.w();
                    w.connected = false;
                    w.rssi_penalty = 0;
                    let codes = [15u32, 34, 4, 3];
                    let c = codes[w.rnd(0, codes.len() as u64) as usize];
                    (w.cur, c)
                };
                let desktop = self.profile == Profile::Desktop;
                let reason = desktop.then_some(ReasonCode {
                    domain: ReasonDomain::Ieee80211,
                    value: code,
                });
                if tx
                    .send(DiagEvent::Disconnect {
                        ts: now_ms(),
                        bssid: Some(self.aps[from].bssid),
                        reason,
                        locally_generated: desktop.then_some(false),
                    })
                    .is_err()
                {
                    return;
                }
                let wait = self.w().rnd(1500, 2600);
                thread::sleep(Duration::from_millis(wait));
                let to = {
                    let mut w = self.w();
                    let to = (from + 1 + w.rnd(0, (n - 1) as u64) as usize) % n;
                    w.cur = to;
                    w.connected = true;
                    to
                };
                let a = &self.aps[to];
                // a fresh connection: full handshake, no Fast Transition; the association and the
                // connect are one moment, so they carry one time
                let ts = now_ms();
                if tx
                    .send(DiagEvent::Association {
                        ts,
                        bssid: a.bssid,
                        facts: self.facts_of(false),
                    })
                    .is_err()
                {
                    return;
                }
                if tx
                    .send(DiagEvent::Connect {
                        ts,
                        bssid: a.bssid,
                        ssid: a.ssid.unwrap_or("").into(),
                    })
                    .is_err()
                {
                    return;
                }
            } else {
                let (from, to, dur) = {
                    let mut w = self.w();
                    let from = w.cur;
                    let to = (from + 1 + w.rnd(0, (n - 1) as u64) as usize) % n;
                    let fast = self.aps[from].ft && self.aps[to].ft;
                    let dur = (if w.rnd(0, 8) == 0 {
                        w.rnd(1400, 2200) // occasional outlier
                    } else if fast {
                        w.rnd(35, 95)
                    } else {
                        w.rnd(260, 900)
                    }) as u32;
                    w.cur = to;
                    w.rssi_penalty = 0;
                    (from, to, dur)
                };
                // a roam between two FT APs that was fast is a Fast Transition; the slow ones
                // (and the outliers) were full handshakes – the simulation knows what it did
                let was_ft = self.aps[from].ft && self.aps[to].ft && dur < 100;
                // one moment, one time: two clock readings could differ by a millisecond
                let ts = now_ms();
                if tx
                    .send(DiagEvent::Association {
                        ts,
                        bssid: self.aps[to].bssid,
                        facts: self.facts_of(was_ft),
                    })
                    .is_err()
                {
                    return;
                }
                if tx
                    .send(DiagEvent::Roam {
                        ts,
                        from: self.aps[from].bssid,
                        to: self.aps[to].bssid,
                        reason: None,
                        duration_ms: Some(dur),
                    })
                    .is_err()
                {
                    return;
                }
            }
            let jitter = self.w().rnd(0, 8);
            next = Instant::now() + Duration::from_secs(16 + jitter);
        }
    }
}

impl AdapterSource for SimBackend {
    fn list(&self) -> BResult<Vec<AdapterInfo>> {
        let mut v = vec![AdapterInfo {
            id: "wlan0".into(),
            name: "Simulated Wi-Fi adapter (internal)".into(),
            kind: AdapterKind::Internal,
            mac: "02:00:5e:10:00:01".into(),
        }];
        if self.profile == Profile::Desktop {
            v.push(AdapterInfo {
                id: "wlan1".into(),
                name: "Simulated USB diagnostic adapter".into(),
                kind: AdapterKind::UsbExternal,
                mac: "02:00:5e:10:00:02".into(),
            });
        }
        Ok(v)
    }
}

impl ConnectionMonitor for SimBackend {
    /// The phone profile gives the suite family like Android's security type (`PSK`, also for an
    /// FT-PSK network) and nothing else; the desktop one the PMF flag.
    fn association(&self, _iface: &str) -> BResult<AssocFacts> {
        Ok(match self.profile {
            Profile::Desktop => AssocFacts {
                pmf: Some(true),
                ..AssocFacts::default()
            },
            Profile::AndroidLike => AssocFacts {
                akm: Some("PSK".into()),
                ..AssocFacts::default()
            },
        })
    }

    fn hidden(&self) -> Option<String> {
        self.hidden
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The simulated person "switches location on": what was hidden is told again.
    fn try_again(&self) {
        self.tries.fetch_add(1, Ordering::Relaxed);
        self.allow_identity();
    }

    fn current(&self, _iface: &str) -> BResult<Option<ConnectionInfo>> {
        let mut w = self.w();
        w.advance();
        if !w.connected {
            return Ok(None);
        }
        let hidden = self.hidden().is_some();
        let a = &self.aps[w.cur];
        let rssi = self.rssi_of(a, &w);
        let pct = ((rssi + 100) * 2).clamp(0, 100) as u8;
        let max = match a.standard {
            WifiStandard::Wifi7 => 2400.0,
            WifiStandard::Wifi6 => 1200.0,
            WifiStandard::Wifi5 => 866.0,
            _ => 144.0,
        };
        Ok(Some(ConnectionInfo {
            ssid: if hidden {
                String::new()
            } else {
                a.ssid.unwrap_or("").into()
            },
            bssid: if hidden { Bssid::UNKNOWN } else { a.bssid },
            ipv4: Some(Ipv4Addr::new(10, 20, 4, 87)),
            rssi_dbm: rssi,
            signal_pct: pct,
            channel: a.channel,
            freq_mhz: a.freq,
            band: Band::from_freq_mhz(a.freq),
            standard: if hidden {
                WifiStandard::Legacy
            } else {
                a.standard
            },
            rx_mbps: (!hidden).then(|| (max * pct as f32 / 100.0).round()),
            tx_mbps: (!hidden).then(|| (max * pct as f32 / 100.0 * 0.85).round()),
            // The desktop reads the width of the rates like Linux does: the AP's width, halved
            // where the signal is weak (rate control falls back to narrower channels). The phone
            // profile gets none, like Android.
            link_width_mhz: (self.profile == Profile::Desktop)
                .then(|| wifi_wabbit_core::ie_parser::parse_radio(&a.ies, a.freq).span)
                .flatten()
                .map(|s| {
                    if rssi < -72 {
                        (s.width_mhz / 2).max(20)
                    } else {
                        s.width_mhz
                    }
                }),
        }))
    }

    fn details(&self, _iface: &str) -> BResult<NetworkDetails> {
        let now = now_ms();
        Ok(NetworkDetails {
            mac: "02:00:5e:10:00:01".into(),
            ipv4: vec![Ipv4Addr::new(10, 20, 4, 87)],
            ipv6: vec!["fe80::5e:10ff:fe00:1".parse::<Ipv6Addr>().unwrap()],
            subnet_mask: Some(Ipv4Addr::new(255, 255, 254, 0)),
            dhcp_enabled: Some(true),
            dhcp_server: Some(IpAddr::V4(Ipv4Addr::new(10, 20, 4, 2))),
            lease_obtained: Some(now - 42 * 60_000),
            lease_expires: Some(now + 78 * 60_000),
            gateways: vec![IpAddr::V4(Ipv4Addr::new(10, 20, 4, 1))],
            dns: vec![
                IpAddr::V4(Ipv4Addr::new(10, 20, 0, 53)),
                IpAddr::V4(Ipv4Addr::new(10, 20, 0, 54)),
            ],
            proxy: Some(None),
            wpad: Some(Some("http://wpad.corp.example/wpad.dat".into())),
            dhcp_note: Some(
                "Source: simulation.\n• No real lease is read; the values are made up.".into(),
            ),
            proxy_note: Some("Checked:\n• simulation – no real settings are read".into()),
            adapter_channels: (self.profile == Profile::Desktop).then(sim_channels),
            // The Android profile is a phone without 6 GHz, like many 5 GHz-only devices.
            adapter_bands: if self.profile == Profile::AndroidLike {
                vec![(Band::Ghz5, true), (Band::Ghz6, false)]
            } else {
                Vec::new()
            },
        })
    }
}

impl WifiScanner for SimBackend {
    /// Takes the request and counts it; the simulated list is always fresh.
    fn request_scan(&self, _iface: &str) -> BResult<()> {
        self.scan_requests.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn scan_limit(&self) -> ScanLimit {
        *self.scan_limit.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn cached_results(&self, _iface: &str) -> BResult<Vec<ApEntry>> {
        if let Some(why) = self.hidden() {
            return Err(BackendError::PermissionDenied(why));
        }
        let w = self.w();
        Ok(self
            .aps
            .iter()
            .map(|a| ApEntry {
                bssid: a.bssid,
                ssid: a.ssid.map(str::to_string),
                rssi_dbm: self.rssi_of(a, &w),
                channel: a.channel,
                freq_mhz: a.freq,
                band: Band::from_freq_mhz(a.freq),
                standard: a.standard,
                caps: self.caps_of(a),
                radio: self.radio_of(a),
                seen_ms_ago: None,
            })
            .collect())
    }
}

impl LinkStatsSource for SimBackend {
    fn read(&self, _iface: &str) -> BResult<LinkStats> {
        let mut w = self.w();
        w.advance();
        Ok(match self.profile {
            Profile::Desktop => LinkStats {
                rx_bytes: Some(w.rx_bytes),
                tx_bytes: Some(w.tx_bytes),
                rx_packets: Some(w.rx_packets),
                tx_packets: Some(w.tx_packets),
                rx_errors: Some(w.rx_err),
                tx_errors: Some(w.tx_err),
                rx_dropped: Some(w.rx_drop),
                tx_dropped: Some(w.tx_drop),
                retries: Some(w.retries),
                beacon_loss: Some(w.beacon_loss),
            },
            // TrafficStats: byte and packet counters only, no interface errors
            Profile::AndroidLike => LinkStats {
                rx_bytes: Some(w.rx_bytes),
                tx_bytes: Some(w.tx_bytes),
                rx_packets: Some(w.rx_packets),
                tx_packets: Some(w.tx_packets),
                ..Default::default()
            },
        })
    }
}

impl PerformanceSource for SimBackend {
    fn sample(&self, _iface: &str) -> BResult<PerformanceSample> {
        if self.profile == Profile::AndroidLike {
            return Err(BackendError::Unsupported(
                "no public access to tcp_info statistics",
            ));
        }
        let mut w = self.w();
        Ok(PerformanceSample {
            tcp_rtt_ms: Some(w.rnd(80, 260) as f32 / 10.0),
            tcp_retrans_pct: Some(w.rnd(1, 18) as f32 / 10.0),
            tcp_active: Some(7),
            tcp_note: Some("Simulated values.".into()),
        })
    }
}

impl ActiveProbe for SimBackend {
    fn probe(&self, _iface: &str, _url: &str) -> ProbeOutcome {
        let (black_hole, r) = {
            let mut w = self.w();
            (self.aps[w.cur].black_hole, w.rnd(0, 100))
        };
        if black_hole {
            thread::sleep(Duration::from_millis(1800));
            return ProbeOutcome::Timeout { after_ms: 3000 };
        }
        thread::sleep(Duration::from_millis(120 + r * 3));
        match r {
            0..=2 => ProbeOutcome::DnsError { duration_ms: 1200 },
            3..=4 => ProbeOutcome::Response {
                status: 503,
                rtt_ms: 80,
            },
            _ => ProbeOutcome::Ok {
                rtt_ms: 14 + r as u32 / 2,
                status: 204,
            },
        }
    }
    fn probe_report(&self, iface: &str, url: &str) -> ProbeReport {
        let outcome = self.probe(iface, url);
        // A lookup that failed or timed out has no time to report.
        let dns_ms = match outcome {
            ProbeOutcome::DnsError { .. } | ProbeOutcome::Timeout { .. } => None,
            _ => Some(9 + self.w().rnd(0, 30) as u32),
        };
        ProbeReport { outcome, dns_ms }
    }

    fn dns_check_with(
        &self,
        _iface: &str,
        servers: &[IpAddr],
        domain: &str,
        opts: DnsOptions,
    ) -> DnsCheck {
        let black_hole = self.aps[self.w().cur].black_hole;
        let busy = match (black_hole, opts.uncached_only) {
            (true, _) => Duration::from_millis(1500).min(opts.timeout),
            (false, true) => Duration::from_millis(120),
            (false, false) => Duration::from_millis(350),
        };
        thread::sleep(busy);
        let asked: Vec<IpAddr> = servers
            .iter()
            .copied()
            .filter(|ip| !ip.is_loopback())
            .take(3)
            .collect();
        if asked.is_empty() {
            return DnsCheck::nothing(
                domain,
                "no DNS server of this adapter can be asked directly",
            );
        }
        let mut w = self.w();
        let results = asked
            .into_iter()
            .map(|server| {
                // Cached: the resolver is a few ms away; uncached: it has to recurse.
                let near = 2.0 + w.rnd(0, 40) as f32 / 10.0;
                let (cached, uncached) = if black_hole {
                    let first = if opts.uncached_only {
                        DnsReply::NotAsked
                    } else {
                        DnsReply::Timeout
                    };
                    (first, DnsReply::Timeout)
                } else {
                    (
                        if opts.uncached_only {
                            DnsReply::NotAsked
                        } else {
                            DnsReply::Answer {
                                rtt_ms: near,
                                rcode: Rcode::NoError,
                                answers: 1,
                            }
                        },
                        DnsReply::Answer {
                            rtt_ms: near + 20.0 + w.rnd(0, 700) as f32 / 10.0,
                            rcode: Rcode::NxDomain,
                            answers: 0,
                        },
                    )
                };
                ServerCheck {
                    server,
                    cached,
                    uncached,
                }
            })
            .collect();
        DnsCheck {
            domain: domain.into(),
            servers: results,
            skipped: Vec::new(),
            note: None,
        }
    }
}

impl EventSource for SimBackend {
    fn subscribe(&self, _iface: &str) -> BResult<Receiver<DiagEvent>> {
        let (tx, rx) = channel();
        let inner = self.0.clone();
        thread::Builder::new()
            .name("sim-events".into())
            .spawn(move || inner.script(tx))
            .map_err(|e| BackendError::Io(e.to_string()))?;
        Ok(rx)
    }
}
