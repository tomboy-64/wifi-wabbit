//! Aggregation layer: a worker thread that queries sources, correlates events,
//! triggers probes and optionally writes CSV. The UI only reads the shared
//! `UiState` and only writes `Settings`.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::correlator::{Anomaly, Correlator, CorrelatorConfig, RoamingEvent};
use crate::dns_probe::{self, DnsCheck};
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
/// How long an AP of the connected SSID stays listed after it was last seen in a scan.
pub const OWN_AP_KEEP_MS: i64 = 30 * 60_000;
/// After a (re)connect: wait this long after an IPv4 address shows up before the online
/// check (routes/DNS need a moment) …
const CONNECT_PROBE_DELAY: Duration = Duration::from_secs(1);
/// … and at most this long for the address; then check anyway (a failing check is evidence).
const CONNECT_PROBE_MAX_WAIT: Duration = Duration::from_secs(20);
/// Below this, a gap in the connection is a roam transition, not a new connection.
const RECONNECT_AFTER: Duration = Duration::from_secs(3);
/// No second automatic check this soon after another one (roam + connect event of one change).
const AUTO_PROBE_COOLDOWN: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct Settings {
    pub adapter_id: Option<String>,
    pub poll_ms: u64,
    pub recording: bool,
    /// The HTTP check is one of the checks the online check runs (automatically after every
    /// AP change and every (re)connect, including the first connection at program start
    /// (NetHawk: "post-roaming HTTP check"), and on "Check").
    pub probe_enabled: bool,
    pub probe_url: String,
    /// The DNS check (`dns_probe`) is the other one; both run together as one run.
    pub dns_enabled: bool,
    /// Domain of the active DNS check.
    pub dns_domain: String,
    /// Run the selected checks now (UI sets, worker clears).
    pub check_now: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            adapter_id: None,
            poll_ms: 500,
            recording: false,
            probe_enabled: true,
            probe_url: "http://connectivitycheck.gstatic.com/generate_204".into(),
            dns_enabled: true,
            dns_domain: dns_probe::DEFAULT_DOMAIN.into(),
            check_now: false,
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
    /// The online check that belongs to this visit (roam, connect or start).
    pub probe_id: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeTrigger {
    /// AP change within the network.
    PostRoam,
    /// New connection (after a disconnect, or to another SSID).
    Connect,
    /// First connection seen after program start / adapter selection.
    Start,
    Manual,
}

impl ProbeTrigger {
    pub fn label(self) -> &'static str {
        match self {
            ProbeTrigger::PostRoam => "after roam",
            ProbeTrigger::Connect => "after connect",
            ProbeTrigger::Start => "at start",
            ProbeTrigger::Manual => "manual",
        }
    }
}

/// An access point of the connected SSID, remembered across scans: the OS cache
/// drops entries after ~30 s without a scan, but the alternatives are still
/// worth knowing – with the time they were last seen.
#[derive(Clone, Debug)]
pub struct OwnAp {
    pub ap: ApEntry,
    pub seen_at: TimestampMs,
}

/// Folds a fresh scan into the memory of the connected SSID's APs.
///
/// * A different (non-empty) SSID starts a new list; a short disconnect does not.
/// * Entries missing from the scan are kept (with their old `seen_at`), up to
///   [`OWN_AP_KEEP_MS`].
pub fn merge_own_aps(
    known: &mut HashMap<[u8; 6], OwnAp>,
    known_ssid: &mut Option<String>,
    conn_ssid: Option<&str>,
    fresh: &[ApEntry],
    now: TimestampMs,
) {
    if let Some(s) = conn_ssid.filter(|s| !s.is_empty())
        && known_ssid.as_deref() != Some(s)
    {
        known.clear();
        *known_ssid = Some(s.to_string());
    }
    let Some(ssid) = known_ssid.as_deref() else {
        return;
    };
    for ap in fresh.iter().filter(|a| a.ssid.as_deref() == Some(ssid)) {
        let seen_at = now - i64::from(ap.seen_ms_ago.unwrap_or(0));
        match known.get(&ap.bssid.0) {
            Some(old) if old.seen_at > seen_at => {} // never go back in time
            _ => {
                known.insert(
                    ap.bssid.0,
                    OwnAp {
                        ap: ap.clone(),
                        seen_at,
                    },
                );
            }
        }
    }
    known.retain(|_, k| now - k.seen_at <= OWN_AP_KEEP_MS);
}

#[derive(Clone, Debug)]
pub struct ProbeRecord {
    pub id: u64,
    /// The run it belongs to: checks started together share it (see [`check_runs`]).
    pub run: u64,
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

#[derive(Clone, Debug, PartialEq)]
pub enum DnsCheckState {
    Pending,
    Done(DnsCheck),
}

/// One run of the active DNS check (`dns_probe`).
#[derive(Clone, Debug)]
pub struct DnsCheckRecord {
    pub id: u64,
    /// The run it belongs to: checks started together share it (see [`check_runs`]).
    pub run: u64,
    pub ts: TimestampMs,
    pub bssid: Bssid,
    pub trigger: ProbeTrigger,
    pub domain: String,
    pub state: DnsCheckState,
}

/// One row of the online-check table: the checks that were started together.
#[derive(Clone, Copy, Debug)]
pub struct CheckRun<'a> {
    pub run: u64,
    /// When the run started (the earlier of its checks).
    pub ts: TimestampMs,
    pub bssid: Bssid,
    pub trigger: ProbeTrigger,
    /// `None` = that check was not part of the run (switched off).
    pub http: Option<&'a ProbeRecord>,
    pub dns: Option<&'a DnsCheckRecord>,
}

/// The HTTP and DNS checks grouped by run, newest first.
pub fn check_runs(st: &UiState) -> Vec<CheckRun<'_>> {
    let mut runs: Vec<CheckRun<'_>> = Vec::new();
    let mut at: HashMap<u64, usize> = HashMap::new();
    let mut slot = |run: u64, ts, bssid, trigger, runs: &mut Vec<CheckRun<'_>>| -> usize {
        *at.entry(run).or_insert_with(|| {
            runs.push(CheckRun {
                run,
                ts,
                bssid,
                trigger,
                http: None,
                dns: None,
            });
            runs.len() - 1
        })
    };
    for p in &st.probes {
        let i = slot(p.run, p.ts, p.bssid, p.trigger, &mut runs);
        runs[i].http = Some(p);
        runs[i].ts = runs[i].ts.min(p.ts);
    }
    for d in &st.dns_checks {
        let i = slot(d.run, d.ts, d.bssid, d.trigger, &mut runs);
        runs[i].dns = Some(d);
        runs[i].ts = runs[i].ts.min(d.ts);
    }
    runs.sort_by(|a, b| b.ts.cmp(&a.ts).then(b.run.cmp(&a.run)));
    runs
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
    /// APs of the connected SSID, remembered across scans (strongest first).
    pub own_aps: Vec<OwnAp>,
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
    /// The active HTTP checks, oldest first (separate axis, own CSV `active_probes_*.csv`).
    pub probes: VecDeque<ProbeRecord>,
    /// The active DNS checks, oldest first (separate axis, own CSV `active_dns_*.csv`).
    pub dns_checks: VecDeque<DnsCheckRecord>,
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
            session: now_ms(),
            probe_seq: Arc::new(AtomicU64::new(1)),
            correlator: Correlator::new(CorrelatorConfig::default()),
            rx: None,
            subscribed: None,
            last_scan: None,
            last_details: None,
            last_bytes: None,
            own_map: HashMap::new(),
            own_ssid: None,
            was_connected: false,
            connected_once: false,
            disconnected_since: None,
            last_conn_ssid: None,
            connect_pending: None,
            last_auto_probe: None,
        };
        thread::Builder::new()
            .name("wabbit-monitor".into())
            .spawn(move || w.run())
            .expect("could not start monitor thread");

        Monitor {
            settings,
            state,
            stop,
        }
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

/// Appends one row to a table (nothing happens while recording is off). A failed write goes to
/// `UiState::csv_error`, which the recording panel shows – for every table, the active ones too.
/// The sink lock is released before the state lock is taken.
fn append_row(
    sink: &SharedSink,
    state: &Mutex<UiState>,
    table: &'static str,
    header: &str,
    fields: &[String],
) {
    let written = lock(sink).as_mut().map(|s| s.append(table, header, fields));
    if let Some(Err(e)) = written {
        lock(state).csv_error = Some(format!("{table}: {e}"));
    }
}

/// What [`Worker::start_checks`] started: the run and, if the HTTP check was one of them, its id.
struct StartedRun {
    run: u64,
    http: Option<u64>,
}

struct Worker {
    src: Sources,
    settings: Arc<Mutex<Settings>>,
    state: Arc<Mutex<UiState>>,
    waker: Waker,
    log_dir: PathBuf,
    stop: Arc<AtomicBool>,
    sink: SharedSink,
    /// Program start (UTC ms): with `run` / `probe_id` / `check_id` – which restart at 1 with
    /// every start – the key of a check across all CSV files.
    session: TimestampMs,
    probe_seq: Arc<AtomicU64>,
    correlator: Correlator,
    rx: Option<Receiver<DiagEvent>>,
    subscribed: Option<String>,
    last_scan: Option<Instant>,
    last_details: Option<Instant>,
    last_bytes: Option<(Instant, u64, u64)>,
    /// Memory of the connected SSID's APs, see [`merge_own_aps`].
    own_map: HashMap<[u8; 6], OwnAp>,
    own_ssid: Option<String>,
    /// Connect/start detection for the automatic online check.
    was_connected: bool,
    connected_once: bool,
    disconnected_since: Option<Instant>,
    last_conn_ssid: Option<String>,
    connect_pending: Option<(Instant, ProbeTrigger)>,
    last_auto_probe: Option<Instant>,
}

impl Worker {
    fn log(&self, level: LogLevel, text: impl Into<String>) {
        push_capped(
            &mut lock(&self.state).log,
            LogLine {
                ts: now_ms(),
                level,
                text: text.into(),
            },
            MAX_LOG,
        );
    }

    fn rec(&self, table: &'static str, header: &str, fields: Vec<String>) {
        append_row(&self.sink, &self.state, table, header, &fields);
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
                    self.log(
                        LogLevel::Info,
                        format!("Recording started -> {}", self.log_dir.display()),
                    );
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
                    Err(e) => self.log(
                        LogLevel::Warn,
                        format!("Event source: {e} – polling fallback active"),
                    ),
                }
            }
            self.subscribed = Some(iface.to_string());
            self.last_scan = None;
            self.last_details = None;
            self.last_bytes = None;
            self.own_map.clear();
            self.own_ssid = None;
            self.was_connected = false;
            self.connected_once = false;
            self.disconnected_since = None;
            self.last_conn_ssid = None;
            self.connect_pending = None;
            self.last_auto_probe = None;
            self.correlator = Correlator::new(CorrelatorConfig::default());
            let mut st = lock(&self.state);
            st.own_aps.clear();
            st.visits.clear();
            st.rssi_history.clear();
            st.anomalies.clear();
            st.probes.clear();
            st.dns_checks.clear();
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

        // An error is a reason, not a blank: the counters show it as the tooltip of "not measurable".
        let perf = self
            .src
            .performance
            .sample(iface)
            .unwrap_or_else(|e| PerformanceSample {
                tcp_note: Some(e.to_string()),
                ..Default::default()
            });

        {
            let mut st = lock(&self.state);
            st.connection = conn.clone();
            st.stats = stats;
            st.stats_err = stats_err;
            st.throughput_bps = throughput;
            st.perf = perf;
            if let Some(r) = rssi {
                push_capped(&mut st.rssi_history, (now, r), RSSI_MAX_SAMPLES);
                while st
                    .rssi_history
                    .front()
                    .is_some_and(|(t, _)| now - *t > RSSI_WINDOW_MS)
                {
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
                    probe_id: None,
                });
            }
        }

        // 4) Passive scan results (cached) and network profile
        if self.last_scan.is_none_or(|t| t.elapsed() >= SCAN_EVERY) {
            self.last_scan = Some(Instant::now());
            match self.src.scanner.cached_results(iface) {
                Ok(aps) => {
                    {
                        let mut st = lock(&self.state);
                        st.aps = aps.clone();
                        st.scan_err = None;
                    }
                    merge_own_aps(
                        &mut self.own_map,
                        &mut self.own_ssid,
                        conn.as_ref().map(|c| c.ssid.as_str()),
                        &aps,
                        now,
                    );
                    let mut own: Vec<OwnAp> = self.own_map.values().cloned().collect();
                    own.sort_by_key(|k| std::cmp::Reverse(k.ap.rssi_dbm));
                    lock(&self.state).own_aps = own;
                }
                Err(e) => lock(&self.state).scan_err = Some(e.to_string()),
            }
        }
        if self
            .last_details
            .is_none_or(|t| t.elapsed() >= DETAILS_EVERY)
        {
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
                let last_ssid = lock(&self.state)
                    .visits
                    .last()
                    .map(|v| v.ssid.clone())
                    .unwrap_or_default();
                if !c.ssid.is_empty() && !last_ssid.is_empty() && c.ssid != last_ssid {
                    // Another network, not a roam
                    events.push(DiagEvent::Connect {
                        ts: now,
                        bssid: c.bssid,
                        ssid: c.ssid.clone(),
                    });
                } else {
                    // Fallback: roam reconstructed from the BSSID change only, without duration/reason
                    events.push(DiagEvent::Roam {
                        ts: now,
                        from,
                        to: c.bssid,
                        reason: None,
                        duration_ms: None,
                    });
                }
            }
        }
        for ev in events {
            self.handle_event(ev, iface, cfg, conn.as_ref());
        }

        // 5b) Online check on the first connection (program start) and on every new
        //     connection – not only after roams.
        self.connect_check(iface, cfg, conn.as_ref());

        // 6) Manual run of the selected checks
        if cfg.check_now {
            lock(&self.settings).check_now = false;
            if let Some(c) = &conn {
                self.start_checks(iface, cfg, c.bssid, ProbeTrigger::Manual);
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

    fn handle_event(
        &mut self,
        ev: DiagEvent,
        iface: &str,
        cfg: &Settings,
        conn: Option<&ConnectionInfo>,
    ) {
        let (level, text) = match &ev {
            DiagEvent::Roam {
                from,
                to,
                reason,
                duration_ms,
                ..
            } => (
                LogLevel::Info,
                format!(
                    "Roam {} -> {}{}{}",
                    from.short(),
                    to.short(),
                    duration_ms
                        .map(|d| format!(" ({d} ms)"))
                        .unwrap_or_default(),
                    reason
                        .map(|r| format!(", {}", r.describe()))
                        .unwrap_or_default()
                ),
            ),
            DiagEvent::Disconnect { reason, .. } => (
                LogLevel::Warn,
                format!(
                    "Disconnected{}",
                    reason
                        .map(|r| format!(": {}", r.describe()))
                        .unwrap_or_else(|| " (reason code not available)".into())
                ),
            ),
            DiagEvent::Connect { bssid, ssid, .. } => (
                LogLevel::Info,
                format!("Connected to {ssid} ({})", bssid.short()),
            ),
            DiagEvent::BeaconLoss { .. } => (LogLevel::Warn, "Beacon loss".into()),
            DiagEvent::DnsFailure { detail, .. } => {
                (LogLevel::Warn, format!("DNS failure: {detail}"))
            }
            DiagEvent::Dhcp { detail, .. } => (LogLevel::Info, format!("DHCP: {detail}")),
            DiagEvent::SupplicantState { state, .. } => {
                (LogLevel::Info, format!("Supplicant: {state}"))
            }
            DiagEvent::LinkState { up, .. } => (
                if *up { LogLevel::Info } else { LogLevel::Warn },
                format!("Link {}", if *up { "up" } else { "down" }),
            ),
        };
        self.log(level, text.clone());
        self.rec(
            "events",
            H_EVENTS,
            vec![ts_cell(ev.ts()), ev.kind().into(), text],
        );

        match ev {
            DiagEvent::Roam {
                ts,
                from,
                to,
                reason,
                duration_ms,
            } => {
                let (mut roam, anomalies) =
                    self.correlator.on_roam(ts, from, to, reason, duration_ms);
                let ssid = conn.map(|c| c.ssid.clone()).unwrap_or_default();

                let mut probe = ProbeState::Off;
                let mut run = None;
                if cfg.probe_enabled || cfg.dns_enabled {
                    let started = self.start_checks(iface, cfg, to, ProbeTrigger::PostRoam);
                    self.last_auto_probe = Some(Instant::now());
                    run = started.as_ref().map(|r| r.run);
                    if let Some(id) = started.and_then(|r| r.http) {
                        roam.probe_id = Some(id);
                        probe = ProbeState::Pending;
                    }
                }

                self.rec(
                    "roaming",
                    H_ROAMING,
                    vec![
                        ts_cell(roam.ts),
                        roam.from.to_string(),
                        roam.to.to_string(),
                        roam.reason
                            .map(|r| format!("{:?}", r.domain))
                            .unwrap_or_default(),
                        opt(roam.reason.map(|r| r.value)),
                        opt(roam.duration_ms),
                        opt(roam.retries_before),
                        opt(roam.rx_errors_before),
                        opt(roam.beacon_loss_before),
                        opt(roam.rssi_before),
                        opt(roam.inferred_ft),
                        self.session.to_string(),
                        opt(run),
                        opt(roam.probe_id),
                        roam.finding.clone(),
                    ],
                );
                for a in &anomalies {
                    self.log(LogLevel::Warn, format!("Anomalie: {}", a.text));
                    self.rec(
                        "anomalies",
                        H_ANOMALIES,
                        vec![
                            ts_cell(a.ts),
                            a.metric.into(),
                            a.value.to_string(),
                            a.baseline.to_string(),
                            a.text.clone(),
                        ],
                    );
                }

                let mut st = lock(&self.state);
                for a in anomalies {
                    push_capped(&mut st.anomalies, a, MAX_LIST);
                }
                let probe_id = roam.probe_id;
                st.visits.push(Visit {
                    bssid: to,
                    ssid,
                    since: ts,
                    roam: Some(roam),
                    probe,
                    probe_id,
                });
                if st.visits.len() > MAX_LIST {
                    st.visits.remove(0);
                }
            }
            DiagEvent::Connect { ts, bssid, ssid } => {
                {
                    let mut st = lock(&self.state);
                    if st.visits.last().is_none_or(|v| v.bssid != bssid) {
                        st.visits.push(Visit {
                            bssid,
                            ssid,
                            since: ts,
                            roam: None,
                            probe: ProbeState::Off,
                            probe_id: None,
                        });
                    }
                }
                self.request_connect_probe(ProbeTrigger::Connect);
            }
            _ => {}
        }
    }

    /// Notices the first connection and every new connection (after a real disconnect or to
    /// another SSID) and fires the automatic online check for it once the interface has an
    /// IPv4 address – checking before DHCP finished would only report a false failure.
    fn connect_check(&mut self, iface: &str, cfg: &Settings, conn: Option<&ConnectionInfo>) {
        match conn {
            Some(c) => {
                let reconnected = !self.was_connected
                    && self
                        .disconnected_since
                        .is_none_or(|t| t.elapsed() >= RECONNECT_AFTER);
                let ssid = Some(c.ssid.clone()).filter(|s| !s.is_empty());
                let ssid_changed =
                    self.last_conn_ssid.is_some() && ssid.is_some() && self.last_conn_ssid != ssid;
                if reconnected || ssid_changed {
                    self.request_connect_probe(if self.connected_once {
                        ProbeTrigger::Connect
                    } else {
                        ProbeTrigger::Start
                    });
                }
                self.connected_once = true;
                self.was_connected = true;
                self.disconnected_since = None;
                if ssid.is_some() {
                    self.last_conn_ssid = ssid;
                }
            }
            None => {
                if self.was_connected {
                    self.disconnected_since = Some(Instant::now());
                }
                self.was_connected = false;
            }
        }

        let Some((since, trigger)) = self.connect_pending else {
            return;
        };
        if !cfg.probe_enabled && !cfg.dns_enabled {
            self.connect_pending = None;
            return;
        }
        let waited = since.elapsed();
        match conn {
            Some(c)
                if (c.ipv4.is_some() && waited >= CONNECT_PROBE_DELAY)
                    || waited >= CONNECT_PROBE_MAX_WAIT =>
            {
                self.connect_pending = None;
                self.last_auto_probe = Some(Instant::now());
                if let Some(id) = self
                    .start_checks(iface, cfg, c.bssid, trigger)
                    .and_then(|r| r.http)
                {
                    let mut st = lock(&self.state);
                    if let Some(v) = st.visits.last_mut()
                        && v.bssid == c.bssid
                        && v.probe == ProbeState::Off
                    {
                        v.probe = ProbeState::Pending;
                        v.probe_id = Some(id);
                    }
                }
            }
            None if waited >= CONNECT_PROBE_MAX_WAIT => self.connect_pending = None, // gone again
            _ => {}
        }
    }

    /// Queues the online check for a (re)connect; one connection can announce itself
    /// several ways (state change, connect event, roam), so repeats are dropped.
    fn request_connect_probe(&mut self, trigger: ProbeTrigger) {
        if self.connect_pending.is_some()
            || self
                .last_auto_probe
                .is_some_and(|t| t.elapsed() < AUTO_PROBE_COOLDOWN)
        {
            return;
        }
        self.connect_pending = Some((Instant::now(), trigger));
    }

    /// Starts the selected checks (HTTP, DNS) together as **one run**, so the online-check pane
    /// can show what ran in parallel and the CSV rows of both carry the same `run`.
    /// `None` if no check is selected.
    fn start_checks(
        &self,
        iface: &str,
        cfg: &Settings,
        bssid: Bssid,
        trigger: ProbeTrigger,
    ) -> Option<StartedRun> {
        if !cfg.probe_enabled && !cfg.dns_enabled {
            return None;
        }
        let run = self.probe_seq.fetch_add(1, Ordering::Relaxed);
        let http = cfg
            .probe_enabled
            .then(|| self.spawn_probe(run, iface, &cfg.probe_url, bssid, trigger));
        if cfg.dns_enabled {
            self.spawn_dns_check(run, iface, &cfg.dns_domain, bssid, trigger);
        }
        Some(StartedRun { run, http })
    }

    /// The active DNS check on its own thread: it asks the DNS servers the adapter got
    /// (as shown in the network details), so it neither waits for nor delays the HTTP check.
    fn spawn_dns_check(
        &self,
        run: u64,
        iface: &str,
        domain: &str,
        bssid: Bssid,
        trigger: ProbeTrigger,
    ) {
        let id = self.probe_seq.fetch_add(1, Ordering::Relaxed);
        let ts = now_ms();
        push_capped(
            &mut lock(&self.state).dns_checks,
            DnsCheckRecord {
                id,
                run,
                ts,
                bssid,
                trigger,
                domain: domain.into(),
                state: DnsCheckState::Pending,
            },
            MAX_LIST,
        );
        let (probe, connection, state, sink, waker) = (
            self.src.probe.clone(),
            self.src.connection.clone(),
            self.state.clone(),
            self.sink.clone(),
            self.waker.clone(),
        );
        let session = self.session;
        let (iface, domain) = (iface.to_string(), domain.to_string());
        thread::spawn(move || {
            // Read the servers fresh: right after a connect the periodic network details can
            // still describe the previous network (they are refreshed every few seconds).
            let servers: Vec<std::net::IpAddr> = match connection.details(&iface) {
                Ok(d) => {
                    let s = d.dns.clone();
                    lock(&state).details = Some(d);
                    s
                }
                Err(_) => lock(&state)
                    .details
                    .as_ref()
                    .map(|d| d.dns.clone())
                    .unwrap_or_default(),
            };
            let check = probe.dns_check(&iface, &servers, &domain);
            {
                let mut st = lock(&state);
                if let Some(r) = st.dns_checks.iter_mut().find(|r| r.id == id) {
                    r.state = DnsCheckState::Done(check.clone());
                }
                let level = if check.servers.is_empty()
                    || check.servers.iter().any(|s| s.note().is_some())
                {
                    LogLevel::Warn
                } else {
                    LogLevel::Info
                };
                push_capped(
                    &mut st.log,
                    LogLine {
                        ts: now_ms(),
                        level,
                        text: format!(
                            "DNS check ({}) {}: {}",
                            trigger.label(),
                            bssid.short(),
                            check.summary()
                        ),
                    },
                    MAX_LOG,
                );
            }
            // Separate axis, separate file – one row per server.
            for r in &check.servers {
                append_row(
                    &sink,
                    &state,
                    "active_dns",
                    H_ACTIVE_DNS,
                    &[
                        session.to_string(),
                        run.to_string(),
                        id.to_string(),
                        ts_cell(ts),
                        bssid.to_string(),
                        trigger.label().into(),
                        check.domain.clone(),
                        r.server.to_string(),
                        opt(r.cached.rtt_ms().map(|v| format!("{v:.2}"))),
                        r.cached.code(),
                        opt(r.uncached.rtt_ms().map(|v| format!("{v:.2}"))),
                        r.uncached.code(),
                        r.csv_note(),
                    ],
                );
            }
            waker();
        });
    }

    fn spawn_probe(
        &self,
        run: u64,
        iface: &str,
        url: &str,
        bssid: Bssid,
        trigger: ProbeTrigger,
    ) -> u64 {
        let id = self.probe_seq.fetch_add(1, Ordering::Relaxed);
        let ts = now_ms();
        push_capped(
            &mut lock(&self.state).probes,
            ProbeRecord {
                id,
                run,
                ts,
                url: url.into(),
                bssid,
                trigger,
                state: ProbeState::Pending,
            },
            MAX_LIST,
        );

        let (probe, state, sink, waker) = (
            self.src.probe.clone(),
            self.state.clone(),
            self.sink.clone(),
            self.waker.clone(),
        );
        let session = self.session;
        let (iface, url) = (iface.to_string(), url.to_string());
        thread::spawn(move || {
            let report = probe.probe_report(&iface, &url);
            let outcome = report.outcome;
            {
                let mut st = lock(&state);
                if let Some(p) = st.probes.iter_mut().find(|p| p.id == id) {
                    p.state = ProbeState::Done(outcome.clone());
                }
                if let Some(v) = st.visits.iter_mut().rev().find(|v| v.probe_id == Some(id)) {
                    v.probe = ProbeState::Done(outcome.clone());
                }
                let level = if outcome.is_ok() {
                    LogLevel::Info
                } else {
                    LogLevel::Error
                };
                let who = trigger.label();
                push_capped(
                    &mut st.log,
                    LogLine {
                        ts: now_ms(),
                        level,
                        text: format!(
                            "Online check ({who}) {}: {}",
                            bssid.short(),
                            outcome.label()
                        ),
                    },
                    MAX_LOG,
                );
            }
            // Separate axis, separate file – never into the passive tables.
            append_row(
                &sink,
                &state,
                "active_probes",
                H_ACTIVE_PROBES,
                &[
                    session.to_string(),
                    run.to_string(),
                    id.to_string(),
                    ts_cell(ts),
                    url,
                    outcome.code().into(),
                    outcome.label(),
                    outcome.duration_ms().to_string(),
                    opt(outcome.http_status()),
                    opt(report.dns_ms),
                ],
            );
            waker();
        });
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ap(last: u8, ssid: Option<&str>, rssi: i16, seen_ms_ago: Option<u32>) -> ApEntry {
        ApEntry {
            bssid: Bssid([0, 0, 0, 0, 0, last]),
            ssid: ssid.map(String::from),
            rssi_dbm: rssi,
            channel: 36,
            freq_mhz: 5180,
            band: Band::Ghz5,
            standard: WifiStandard::Wifi6,
            caps: NetworkCapabilities::default(),
            seen_ms_ago,
        }
    }

    #[derive(Default)]
    struct Mem {
        known: HashMap<[u8; 6], OwnAp>,
        ssid: Option<String>,
    }

    impl Mem {
        fn merge(&mut self, conn: Option<&str>, fresh: &[ApEntry], now: TimestampMs) {
            merge_own_aps(&mut self.known, &mut self.ssid, conn, fresh, now);
        }
        fn seen(&self, last: u8) -> Option<TimestampMs> {
            self.known.get(&[0, 0, 0, 0, 0, last]).map(|k| k.seen_at)
        }
    }

    #[test]
    fn a_failed_row_write_is_reported_for_every_table_and_recording_off_is_silent() {
        let dir = std::env::temp_dir().join(format!("wabbit_append_row_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // limit 0: every row opens a new file – which cannot work once the directory is gone
        let sink: SharedSink = Arc::new(Mutex::new(Some(CsvSink::new(&dir, 0).unwrap())));
        let state = Mutex::new(UiState::default());
        std::fs::remove_dir_all(&dir).unwrap();
        append_row(&sink, &state, "active_dns", H_ACTIVE_DNS, &["1".into()]);
        let e = lock(&state)
            .csv_error
            .clone()
            .expect("the failure is shown");
        assert!(e.starts_with("active_dns: "), "{e}");
        // recording off: the row is dropped without a message
        *lock(&sink) = None;
        lock(&state).csv_error = None;
        append_row(&sink, &state, "active_dns", H_ACTIVE_DNS, &["1".into()]);
        assert_eq!(lock(&state).csv_error, None);
    }

    #[test]
    fn own_aps_survive_the_scan_cache_dropping_them() {
        let mut m = Mem::default();
        let scan = [
            ap(1, Some("Corp"), -50, Some(400)),
            ap(2, Some("Corp"), -60, Some(2_000)),
            ap(9, Some("Other"), -40, Some(0)),
        ];
        m.merge(Some("Corp"), &scan, 100_000);
        // only the same SSID is remembered, with the time the OS last saw it
        assert_eq!(
            (m.seen(1), m.seen(2), m.seen(9)),
            (Some(99_600), Some(98_000), None)
        );
        // The kernel cache expired everything (no scan for 30 s): the list must stay.
        m.merge(Some("Corp"), &[], 140_000);
        assert_eq!((m.seen(1), m.seen(2)), (Some(99_600), Some(98_000)));
        // A later scan sees one of them again: its age resets, the other keeps counting.
        m.merge(
            Some("Corp"),
            &[ap(2, Some("Corp"), -58, Some(100))],
            150_000,
        );
        assert_eq!((m.seen(1), m.seen(2)), (Some(99_600), Some(149_900)));
        assert_eq!(m.known[&[0, 0, 0, 0, 0, 2]].ap.rssi_dbm, -58);
    }

    #[test]
    fn an_older_sighting_never_overwrites_a_newer_one() {
        let mut m = Mem::default();
        m.merge(
            Some("Corp"),
            &[ap(1, Some("Corp"), -50, Some(100))],
            100_000,
        );
        m.merge(
            Some("Corp"),
            &[ap(1, Some("Corp"), -70, Some(25_000))],
            101_000,
        ); // stale cache entry
        assert_eq!(m.seen(1), Some(99_900));
        assert_eq!(m.known[&[0, 0, 0, 0, 0, 1]].ap.rssi_dbm, -50);
    }

    #[test]
    fn entries_without_age_count_as_seen_at_scan_time() {
        let mut m = Mem::default();
        m.merge(Some("Corp"), &[ap(1, Some("Corp"), -50, None)], 5_000);
        assert_eq!(m.seen(1), Some(5_000));
    }

    #[test]
    fn another_ssid_starts_a_new_list_but_a_short_disconnect_keeps_it() {
        let mut m = Mem::default();
        m.merge(Some("Corp"), &[ap(1, Some("Corp"), -50, Some(0))], 10_000);
        // disconnected (no connection, or SSID not known yet): list stays, nothing new is added
        m.merge(None, &[ap(7, Some("Home"), -40, Some(0))], 12_000);
        m.merge(Some(""), &[], 13_000);
        assert_eq!((m.seen(1), m.seen(7)), (Some(10_000), None));
        // connected to another network: the old list is void
        m.merge(
            Some("Home"),
            &[
                ap(7, Some("Home"), -40, Some(0)),
                ap(1, Some("Corp"), -50, Some(0)),
            ],
            20_000,
        );
        assert_eq!((m.seen(1), m.seen(7)), (None, Some(20_000)));
        assert_eq!(m.ssid.as_deref(), Some("Home"));
    }

    #[test]
    fn entries_expire_after_half_an_hour() {
        let mut m = Mem::default();
        m.merge(Some("Corp"), &[ap(1, Some("Corp"), -50, Some(0))], 0);
        m.merge(Some("Corp"), &[], OWN_AP_KEEP_MS);
        assert!(
            m.seen(1).is_some(),
            "exactly at the limit it is still listed"
        );
        m.merge(Some("Corp"), &[], OWN_AP_KEEP_MS + 1);
        assert!(m.seen(1).is_none());
    }

    #[test]
    fn checks_started_together_share_a_row_and_the_newest_run_comes_first() {
        let b = Bssid([0, 0, 0, 0, 0, 1]);
        let http = |id, run, ts| ProbeRecord {
            id,
            run,
            ts,
            url: "http://x".into(),
            bssid: b,
            trigger: ProbeTrigger::Start,
            state: ProbeState::Pending,
        };
        let dns = |id, run, ts| DnsCheckRecord {
            id,
            run,
            ts,
            bssid: b,
            trigger: ProbeTrigger::Start,
            domain: "example.org".into(),
            state: DnsCheckState::Pending,
        };
        let mut st = UiState::default();
        // run 1: both; run 4: only DNS (HTTP switched off); run 6: only HTTP
        st.probes.push_back(http(2, 1, 1_000));
        st.dns_checks.push_back(dns(3, 1, 1_005));
        st.dns_checks.push_back(dns(5, 4, 2_000));
        st.probes.push_back(http(7, 6, 3_000));
        let runs = check_runs(&st);
        let shape: Vec<_> = runs
            .iter()
            .map(|r| (r.run, r.http.is_some(), r.dns.is_some(), r.ts))
            .collect();
        assert_eq!(
            shape,
            vec![
                (6, true, false, 3_000),
                (4, false, true, 2_000),
                (1, true, true, 1_000)
            ]
        );
    }

    #[test]
    fn hidden_ssid_aps_are_not_mixed_into_a_named_network() {
        let mut m = Mem::default();
        m.merge(
            Some("Corp"),
            &[ap(1, None, -50, Some(0)), ap(2, Some("Corp"), -60, Some(0))],
            1_000,
        );
        assert_eq!((m.seen(1), m.seen(2)), (None, Some(1_000)));
    }

    #[test]
    fn trigger_labels_are_distinct_and_human() {
        let all = [
            ProbeTrigger::PostRoam,
            ProbeTrigger::Connect,
            ProbeTrigger::Start,
            ProbeTrigger::Manual,
        ];
        let labels: Vec<_> = all.iter().map(|t| t.label()).collect();
        assert_eq!(
            labels,
            ["after roam", "after connect", "at start", "manual"]
        );
    }
}
