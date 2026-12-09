//! Aggregation layer: a worker thread that queries sources, correlates events,
//! triggers probes and optionally writes CSV. The UI only reads the shared
//! `UiState` and only writes `Settings`.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::correlator::{Anomaly, Correlator, CorrelatorConfig, RoamingEvent};
use crate::events::DiagEvent;
use crate::models::*;
use crate::sink::*;
use crate::traits::*;

/// RSSI graph window; samples are timestamped, so the time axis does not depend on the poll interval.
pub const RSSI_WINDOW_MS: i64 = 120_000;
const RSSI_MAX_SAMPLES: usize = 2400; // 2 min at the fastest poll (100 ms) is 1200
const MAX_LOG: usize = 500;
const MAX_LIST: usize = 200;
const SCAN_EVERY: Duration = Duration::from_secs(2);
const DETAILS_EVERY: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct Settings {
    pub adapter_id: Option<String>,
    pub poll_ms: u64,
    pub recording: bool,
    /// Active check after every AP change (NetHawk: "post-roaming HTTP check").
    pub probe_enabled: bool,
    pub probe_url: String,
    /// Trigger a one-off check (UI sets, worker clears).
    pub probe_now: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            adapter_id: None,
            poll_ms: 500,
            recording: false,
            probe_enabled: true,
            probe_url: "http://connectivitycheck.gstatic.com/generate_204".into(),
            probe_now: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProbeState {
    /// Active check was off.
    Off,
    Pending,
    Done(ProbeOutcome),
}

/// One entry of the roaming timeline: "client was at this AP".
#[derive(Clone, Debug)]
pub struct Visit {
    pub bssid: Bssid,
    pub ssid: String,
    pub since: TimestampMs,
    pub roam: Option<RoamingEvent>,
    pub probe: ProbeState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeTrigger {
    PostRoam,
    Manual,
}

#[derive(Clone, Debug)]
pub struct ProbeRecord {
    pub id: u64,
    pub ts: TimestampMs,
    pub url: String,
    pub bssid: Bssid,
    pub trigger: ProbeTrigger,
    pub state: ProbeState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug)]
pub struct LogLine {
    pub ts: TimestampMs,
    pub level: LogLevel,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct UiState {
    pub source_label: String,
    pub simulated: bool,
    pub adapters: Vec<AdapterInfo>,
    pub connection: Option<ConnectionInfo>,
    pub connection_err: Option<String>,
    pub details: Option<NetworkDetails>,
    pub aps: Vec<ApEntry>,
    pub scan_err: Option<String>,
    pub stats: LinkStats,
    pub stats_err: Option<String>,
    /// (rx, tx) in bit/s – from byte counters, no traffic of our own (C1).
    pub throughput_bps: Option<(f64, f64)>,
    pub perf: PerformanceSample,
    /// (timestamp, dBm) of the last [`RSSI_WINDOW_MS`].
    pub rssi_history: VecDeque<(TimestampMs, i16)>,
    pub visits: Vec<Visit>,
    pub anomalies: VecDeque<Anomaly>,
    pub log: VecDeque<LogLine>,
    pub probes: VecDeque<ProbeRecord>,
    pub csv_files: Vec<PathBuf>,
    pub csv_error: Option<String>,
}

pub struct Monitor {
    pub settings: Arc<Mutex<Settings>>,
    pub state: Arc<Mutex<UiState>>,
    stop: Arc<AtomicBool>,
}

impl Monitor {
    pub fn spawn(src: Sources, log_dir: PathBuf, waker: Waker) -> Monitor {
        let settings = Arc::new(Mutex::new(Settings::default()));
        let state = Arc::new(Mutex::new(UiState {
            source_label: src.label.clone(),
            simulated: src.simulated,
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));

        let w = Worker {
            src,
            settings: settings.clone(),
            state: state.clone(),
            waker,
            log_dir,
            stop: stop.clone(),
            sink: Arc::new(Mutex::new(None)),
            probe_seq: Arc::new(AtomicU64::new(1)),
            correlator: Correlator::new(CorrelatorConfig::default()),
            rx: None,
            subscribed: None,
            last_scan: None,
            last_details: None,
            last_bytes: None,
        };
        thread::Builder::new()
            .name("wabbit-monitor".into())
            .spawn(move || w.run())
            .expect("could not start monitor thread");

        Monitor { settings, state, stop }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner()) // ignore poisoning: the UI must never crash
}

fn push_capped<T>(q: &mut VecDeque<T>, v: T, cap: usize) {
    q.push_back(v);
    while q.len() > cap {
        q.pop_front();
    }
}

type SharedSink = Arc<Mutex<Option<CsvSink>>>;

struct Worker {
    src: Sources,
    settings: Arc<Mutex<Settings>>,
    state: Arc<Mutex<UiState>>,
    waker: Waker,
    log_dir: PathBuf,
    stop: Arc<AtomicBool>,
    sink: SharedSink,
    probe_seq: Arc<AtomicU64>,
    correlator: Correlator,
    rx: Option<Receiver<DiagEvent>>,
    subscribed: Option<String>,
    last_scan: Option<Instant>,
    last_details: Option<Instant>,
    last_bytes: Option<(Instant, u64, u64)>,
}

impl Worker {
    fn log(&self, level: LogLevel, text: impl Into<String>) {
        push_capped(&mut lock(&self.state).log, LogLine { ts: now_ms(), level, text: text.into() }, MAX_LOG);
    }

    fn rec(&self, table: &'static str, header: &str, fields: Vec<String>) {
        if let Some(s) = lock(&self.sink).as_mut()
            && let Err(e) = s.append(table, header, &fields)
        {
            lock(&self.state).csv_error = Some(e.to_string());
        }
    }

    fn run(mut self) {
        match self.src.adapters.list() {
            Ok(list) => {
                self.log(LogLevel::Info, format!("{} adapter(s) found", list.len()));
                let mut s = lock(&self.settings);
                if s.adapter_id.is_none() {
                    s.adapter_id = list.first().map(|a| a.id.clone());
                }
                drop(s);
                lock(&self.state).adapters = list;
            }
            Err(e) => self.log(LogLevel::Error, format!("Adapter list: {e}")),
        }

        while !self.stop.load(Ordering::Relaxed) {
            let cfg = lock(&self.settings).clone();
            if let Some(iface) = cfg.adapter_id.clone() {
                self.tick(&iface, &cfg);
            }
            self.handle_recording(cfg.recording);
            (self.waker)();
            thread::sleep(Duration::from_millis(cfg.poll_ms.clamp(100, 5000)));
        }
        if let Some(s) = lock(&self.sink).as_mut() {
            s.flush();
        }
    }

    fn handle_recording(&self, want: bool) {
        let mut guard = lock(&self.sink);
        match (want, guard.is_some()) {
            (true, false) => match CsvSink::new(&self.log_dir, DEFAULT_MAX_BYTES) {
                Ok(s) => {
                    let _ = s.prune(DEFAULT_RETENTION);
                    let _ = s.enforce_total_cap(DEFAULT_MAX_TOTAL_BYTES);
                    *guard = Some(s);
                    drop(guard);
                    self.log(LogLevel::Info, format!("Recording started -> {}", self.log_dir.display()));
                }
                Err(e) => {
                    drop(guard);
                    lock(&self.settings).recording = false;
                    self.log(LogLevel::Error, format!("Cannot record: {e}"));
                    lock(&self.state).csv_error = Some(e.to_string());
                }
            },
            (false, true) => {
                if let Some(s) = guard.as_mut() {
                    s.flush();
                }
                *guard = None;
                drop(guard);
                self.log(LogLevel::Info, "Recording stopped");
            }
            (true, true) => {
                if let Some(s) = guard.as_mut() {
                    s.flush();
                    let files = s.current_files();
                    drop(guard);
                    lock(&self.state).csv_files = files;
                }
            }
            _ => {}
        }
    }

    fn tick(&mut self, iface: &str, cfg: &Settings) {
        let now = now_ms();

        // Adapter change -> reset everything, re-subscribe to the event source
        if self.subscribed.as_deref() != Some(iface) {
            self.rx = None;
            if let Some(ev) = &self.src.events {
                match ev.subscribe(iface) {
                    Ok(rx) => self.rx = Some(rx),
                    Err(e) => self.log(LogLevel::Warn, format!("Event source: {e} – polling fallback active")),
                }
            }
            self.subscribed = Some(iface.to_string());
            self.last_scan = None;
            self.last_details = None;
            self.last_bytes = None;
            self.correlator = Correlator::new(CorrelatorConfig::default());
            let mut st = lock(&self.state);
            st.visits.clear();
            st.rssi_history.clear();
            st.anomalies.clear();
            st.probes.clear();
            drop(st);
            self.log(LogLevel::Info, format!("Adapter selected: {iface}"));
        }

        // 1) Connection
        let conn = match self.src.connection.current(iface) {
            Ok(c) => {
                lock(&self.state).connection_err = None;
                c
            }
            Err(e) => {
                lock(&self.state).connection_err = Some(e.to_string());
                None
            }
        };
        let rssi = conn.as_ref().map(|c| c.rssi_dbm);

        // 2) Counters (Option -> "not measurable")
        let (stats, stats_err) = match self.src.link_stats.read(iface) {
            Ok(s) => (s, None),
            Err(e) => (LinkStats::default(), Some(e.to_string())),
        };
        self.correlator.on_sample(now, rssi, stats);

        // 3) Throughput from byte counters (C1) – differencing only
        let throughput = match (stats.rx_bytes, stats.tx_bytes, self.last_bytes) {
            (Some(rx), Some(tx), Some((t0, rx0, tx0))) => {
                let dt = t0.elapsed().as_secs_f64();
                (dt > 0.0).then(|| {
                    (
                        rx.saturating_sub(rx0) as f64 * 8.0 / dt,
                        tx.saturating_sub(tx0) as f64 * 8.0 / dt,
                    )
                })
            }
            _ => None,
        };
        self.last_bytes = match (stats.rx_bytes, stats.tx_bytes) {
            (Some(rx), Some(tx)) => Some((Instant::now(), rx, tx)),
            _ => None,
        };

        let perf = self.src.performance.sample(iface).unwrap_or_default();

        {
            let mut st = lock(&self.state);
            st.connection = conn.clone();
            st.stats = stats;
            st.stats_err = stats_err;
            st.throughput_bps = throughput;
            st.perf = perf;
            if let Some(r) = rssi {
                push_capped(&mut st.rssi_history, (now, r), RSSI_MAX_SAMPLES);
                while st.rssi_history.front().is_some_and(|(t, _)| now - *t > RSSI_WINDOW_MS) {
                    st.rssi_history.pop_front();
                }
            }
            if st.visits.is_empty()
                && let Some(c) = &conn
            {
                st.visits.push(Visit {
                    bssid: c.bssid,
                    ssid: c.ssid.clone(),
                    since: now,
                    roam: None,
                    probe: ProbeState::Off,
                });
            }
        }

        // 4) Passive scan results (cached) and network profile
        if self.last_scan.is_none_or(|t| t.elapsed() >= SCAN_EVERY) {
            self.last_scan = Some(Instant::now());
            match self.src.scanner.cached_results(iface) {
                Ok(aps) => {
                    let mut st = lock(&self.state);
                    st.aps = aps;
                    st.scan_err = None;
                }
                Err(e) => lock(&self.state).scan_err = Some(e.to_string()),
            }
        }
        if self.last_details.is_none_or(|t| t.elapsed() >= DETAILS_EVERY) {
            self.last_details = Some(Instant::now());
            if let Ok(d) = self.src.connection.details(iface) {
                lock(&self.state).details = Some(d);
            }
        }

        // 5) Events (push) or polling fallback
        let mut events = Vec::new();
        if let Some(rx) = &self.rx {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        } else if let Some(c) = &conn {
            let last = lock(&self.state).visits.last().map(|v| v.bssid);
            if let Some(from) = last
                && from != c.bssid
            {
                // Fallback: roam reconstructed from the BSSID change only, without duration/reason
                events.push(DiagEvent::Roam { ts: now, from, to: c.bssid, reason: None, duration_ms: None });
            }
        }
        for ev in events {
            self.handle_event(ev, iface, cfg, conn.as_ref());
        }

        // 6) Manual check
        if cfg.probe_now {
            lock(&self.settings).probe_now = false;
            if let Some(c) = &conn {
                self.spawn_probe(iface, &cfg.probe_url, c.bssid, ProbeTrigger::Manual);
            }
        }

        // 7) Recording of the periodic tables
        if cfg.recording {
            if let Some(c) = &conn {
                self.rec(
                    "connection",
                    H_CONNECTION,
                    vec![
                        ts_cell(now),
                        c.ssid.clone(),
                        c.bssid.to_string(),
                        c.rssi_dbm.to_string(),
                        c.signal_pct.to_string(),
                        c.channel.to_string(),
                        c.freq_mhz.to_string(),
                        c.standard.label().into(),
                        opt(c.rx_mbps),
                        opt(c.tx_mbps),
                    ],
                );
            }
            self.rec(
                "link_stats",
                H_LINK_STATS,
                vec![
                    ts_cell(now),
                    opt(stats.rx_bytes),
                    opt(stats.tx_bytes),
                    opt(stats.rx_errors),
                    opt(stats.tx_errors),
                    opt(stats.rx_dropped),
                    opt(stats.tx_dropped),
                    opt(stats.retries),
                    opt(stats.beacon_loss),
                ],
            );
        }
    }

    fn handle_event(&mut self, ev: DiagEvent, iface: &str, cfg: &Settings, conn: Option<&ConnectionInfo>) {
        let (level, text) = match &ev {
            DiagEvent::Roam { from, to, reason, duration_ms, .. } => (
                LogLevel::Info,
                format!(
                    "Roam {} -> {}{}{}",
                    from.short(),
                    to.short(),
                    duration_ms.map(|d| format!(" ({d} ms)")).unwrap_or_default(),
                    reason.map(|r| format!(", {}", r.describe())).unwrap_or_default()
                ),
            ),
            DiagEvent::Disconnect { reason, .. } => (
                LogLevel::Warn,
                format!(
                    "Disconnected{}",
                    reason.map(|r| format!(": {}", r.describe())).unwrap_or_else(|| " (reason code not available)".into())
                ),
            ),
            DiagEvent::Connect { bssid, ssid, .. } => (LogLevel::Info, format!("Connected to {ssid} ({})", bssid.short())),
            DiagEvent::BeaconLoss { .. } => (LogLevel::Warn, "Beacon loss".into()),
            DiagEvent::DnsFailure { detail, .. } => (LogLevel::Warn, format!("DNS failure: {detail}")),
            DiagEvent::Dhcp { detail, .. } => (LogLevel::Info, format!("DHCP: {detail}")),
            DiagEvent::SupplicantState { state, .. } => (LogLevel::Info, format!("Supplicant: {state}")),
            DiagEvent::LinkState { up, .. } => (if *up { LogLevel::Info } else { LogLevel::Warn }, format!("Link {}", if *up { "up" } else { "down" })),
        };
        self.log(level, text.clone());
        self.rec("events", H_EVENTS, vec![ts_cell(ev.ts()), ev.kind().into(), text]);

        match ev {
            DiagEvent::Roam { ts, from, to, reason, duration_ms } => {
                let (mut roam, anomalies) = self.correlator.on_roam(ts, from, to, reason, duration_ms);
                let ssid = conn.map(|c| c.ssid.clone()).unwrap_or_default();

                let mut probe = ProbeState::Off;
                if cfg.probe_enabled {
                    let id = self.spawn_probe(iface, &cfg.probe_url, to, ProbeTrigger::PostRoam);
                    roam.probe_id = Some(id);
                    probe = ProbeState::Pending;
                }

                self.rec(
                    "roaming",
                    H_ROAMING,
                    vec![
                        ts_cell(roam.ts),
                        roam.from.to_string(),
                        roam.to.to_string(),
                        roam.reason.map(|r| format!("{:?}", r.domain)).unwrap_or_default(),
                        opt(roam.reason.map(|r| r.value)),
                        opt(roam.duration_ms),
                        opt(roam.retries_before),
                        opt(roam.rx_errors_before),
                        opt(roam.beacon_loss_before),
                        opt(roam.rssi_before),
                        opt(roam.inferred_ft),
                        opt(roam.probe_id),
                        roam.finding.clone(),
                    ],
                );
                for a in &anomalies {
                    self.log(LogLevel::Warn, format!("Anomalie: {}", a.text));
                    self.rec(
                        "anomalies",
                        H_ANOMALIES,
                        vec![ts_cell(a.ts), a.metric.into(), a.value.to_string(), a.baseline.to_string(), a.text.clone()],
                    );
                }

                let mut st = lock(&self.state);
                for a in anomalies {
                    push_capped(&mut st.anomalies, a, MAX_LIST);
                }
                st.visits.push(Visit { bssid: to, ssid, since: ts, roam: Some(roam), probe });
                if st.visits.len() > MAX_LIST {
                    st.visits.remove(0);
                }
            }
            DiagEvent::Connect { ts, bssid, ssid } => {
                let mut st = lock(&self.state);
                if st.visits.last().is_none_or(|v| v.bssid != bssid) {
                    st.visits.push(Visit { bssid, ssid, since: ts, roam: None, probe: ProbeState::Off });
                }
            }
            _ => {}
        }
    }

    fn spawn_probe(&self, iface: &str, url: &str, bssid: Bssid, trigger: ProbeTrigger) -> u64 {
        let id = self.probe_seq.fetch_add(1, Ordering::Relaxed);
        let ts = now_ms();
        push_capped(
            &mut lock(&self.state).probes,
            ProbeRecord { id, ts, url: url.into(), bssid, trigger, state: ProbeState::Pending },
            MAX_LIST,
        );

        let (probe, state, sink, waker) = (self.src.probe.clone(), self.state.clone(), self.sink.clone(), self.waker.clone());
        let (iface, url) = (iface.to_string(), url.to_string());
        thread::spawn(move || {
            let outcome = probe.probe(&iface, &url);
            {
                let mut st = lock(&state);
                if let Some(p) = st.probes.iter_mut().find(|p| p.id == id) {
                    p.state = ProbeState::Done(outcome.clone());
                }
                if trigger == ProbeTrigger::PostRoam
                    && let Some(v) = st.visits.iter_mut().rev().find(|v| v.roam.as_ref().and_then(|r| r.probe_id) == Some(id))
                {
                    v.probe = ProbeState::Done(outcome.clone());
                }
                let level = if outcome.is_ok() { LogLevel::Info } else { LogLevel::Error };
                let who = if trigger == ProbeTrigger::PostRoam { "after roam" } else { "manual" };
                push_capped(
                    &mut st.log,
                    LogLine { ts: now_ms(), level, text: format!("Online check ({who}) {}: {}", bssid.short(), outcome.label()) },
                    MAX_LOG,
                );
            }
            // Separate axis, separate file – never into the passive tables.
            if let Some(s) = lock(&sink).as_mut() {
                let _ = s.append(
                    "active_probes",
                    H_ACTIVE_PROBES,
                    &[id.to_string(), ts_cell(ts), url, outcome.code().into(), outcome.label()],
                );
            }
            waker();
        });
        id
    }
}
