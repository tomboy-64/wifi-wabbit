//! Aggregation layer: a worker thread that queries sources, correlates events,
//! triggers probes and optionally writes CSV. The UI only reads the shared
//! `UiState` and only writes `Settings`.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::correlator::{Anomaly, Correlator, CorrelatorConfig, RoamingEvent};
use crate::dns_probe::{self, DnsCheck, DnsOptions, ServerCheck};
use crate::events::DiagEvent;
use crate::localtime::LocalTime;
use crate::models::*;
use crate::scan_guard::ScanGuard;
use crate::sink::*;
use crate::tcp_helper::TcpHelperStatus;
use crate::traits::*;

mod series;
pub use series::Timing;
use series::{Busy, CheckEnv, Job};

/// RSSI graph window; samples are timestamped, so the time axis does not depend on the poll interval.
pub const RSSI_WINDOW_MS: i64 = 120_000;
/// The throughput graph shows the same stretch of time as the RSSI graph above it.
pub const RATE_WINDOW_MS: i64 = RSSI_WINDOW_MS;
/// So does the graph of retries, beacon losses, errors and drops.
pub const FAULT_WINDOW_MS: i64 = RSSI_WINDOW_MS;
/// And the graph of the TCP round-trip time and retransmissions.
pub const TCP_WINDOW_MS: i64 = RSSI_WINDOW_MS;
const RSSI_MAX_SAMPLES: usize = 2400; // 2 min at the fastest poll (100 ms) is 1200
const MAX_LOG: usize = 500;
const MAX_LIST: usize = 200;
const SCAN_EVERY: Duration = Duration::from_secs(2);
const DETAILS_EVERY: Duration = Duration::from_secs(5);
/// How long an AP of the connected network stays listed after the first scan that did not contain it.
pub const OWN_AP_KEEP_MS: i64 = 30 * 60_000;
/// The same for the APs of all other networks.
pub const OTHER_AP_KEEP_MS: i64 = 10 * 60_000;
/// The APs of one scan were last seen at most this far apart (a scan visits the channels one after
/// the other, and while connected it keeps returning to the operating channel).
pub const SCAN_SPAN_MS: i64 = 15_000;
/// A scan counts as finished when no AP has been sighted for this long – until then the APs it has
/// not reached yet are not judged.
pub const SCAN_SETTLE_MS: i64 = 3_000;
/// After a (re)connect the online check starts when the interface has an IPv4 address (the
/// series retries while routes and DNS come up) …
/// … and at most this long for the address; then check anyway (a failing check is evidence).
const CONNECT_PROBE_MAX_WAIT: Duration = Duration::from_secs(20);
/// After a Stop the files stay open at most this long for checks that are still running.
const CLOSE_WAIT: Duration = Duration::from_secs(10);
/// Two breaks (disconnect, roam) this close are one for the red line in the check table.
const BREAK_MERGE_MS: i64 = 5_000;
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
    /// Ask the platform for a scan now: the "Scan now!" button (UI sets, worker clears). The one
    /// **active** call on the scanner – the program otherwise only reads what the OS has collected.
    pub scan_now: bool,
    /// Ask the platform again for what it hides: the "Try again" button (UI sets, worker clears).
    pub try_again: bool,
    /// Start (`Some(true)`) or stop (`Some(false)`) the helper that measures TCP statistics with
    /// administrator rights (UI sets, worker clears).
    pub tcp_helper_request: Option<bool>,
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
            scan_now: false,
            try_again: false,
            tcp_helper_request: None,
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

/// An access point, remembered across scans: the OS cache drops entries after ~30 s without a
/// scan, but the networks around are worth knowing for longer.
#[derive(Clone, Debug)]
pub struct KnownAp {
    pub ap: ApEntry,
    /// When the OS last saw it (a scan, or – for the connected AP – a beacon).
    pub seen_at: TimestampMs,
    /// `None`: it was in the latest scan (it stays "present" until the next scan has finished).
    /// `Some(t)`: the first scan that did not contain it was at `t`; the retention counts from there.
    pub missed_since: Option<TimestampMs>,
}

impl KnownAp {
    /// In the latest scan (or the connected AP).
    pub fn present(&self) -> bool {
        self.missed_since.is_none()
    }
}

/// When the latest scan was: the newest sighting of an AP we are not connected to (the beacons of
/// the connected AP refresh its entry all the time and say nothing about scans).
pub fn last_scan_at<'a>(
    known: impl IntoIterator<Item = &'a KnownAp>,
    connected: Option<Bssid>,
) -> Option<TimestampMs> {
    known
        .into_iter()
        .filter(|k| Some(k.ap.bssid) != connected)
        .map(|k| k.seen_at)
        .max()
}

/// Folds what the OS has cached into the memory of all APs.
///
/// * An AP is **present** as long as it was in the latest scan, however long ago that was: nothing
///   is dropped because time passes (the kernel's cache forgets after ~30 s, this does not).
/// * When a scan has **finished** ([`SCAN_SETTLE_MS`] without a new sighting) the APs it did not
///   reach (last seen more than [`SCAN_SPAN_MS`] before its newest sighting) are marked
///   missed, from that scan's time. A later scan that contains one again makes it present.
/// * Missed APs are forgotten [`OWN_AP_KEEP_MS`] (`own_ssid`'s network) or [`OTHER_AP_KEEP_MS`]
///   (the rest) after that scan.
/// * A backend that cannot say when an AP was seen (no ages at all) gives complete scans: what
///   is in the list is present, the rest has been missed since now.
pub fn merge_known_aps(
    known: &mut HashMap<[u8; 6], KnownAp>,
    own_ssid: Option<&str>,
    connected: Option<Bssid>,
    fresh: &[ApEntry],
    now: TimestampMs,
) {
    let complete_scan = !fresh.is_empty() && fresh.iter().all(|a| a.seen_ms_ago.is_none());
    for ap in fresh {
        let seen_at = now - i64::from(ap.seen_ms_ago.unwrap_or(0));
        match known.get_mut(&ap.bssid.0) {
            Some(old) if old.seen_at > seen_at => {} // never go back in time
            Some(old) if old.seen_at == seen_at => old.ap = ap.clone(), // the same sighting again
            _ => {
                known.insert(
                    ap.bssid.0,
                    KnownAp {
                        ap: ap.clone(),
                        seen_at,
                        missed_since: None,
                    },
                );
            }
        }
    }
    if complete_scan {
        let listed: std::collections::HashSet<[u8; 6]> = fresh.iter().map(|a| a.bssid.0).collect();
        for k in known.values_mut() {
            if listed.contains(&k.ap.bssid.0) || connected == Some(k.ap.bssid) {
                k.missed_since = None;
            } else if k.missed_since.is_none() {
                k.missed_since = Some(now);
            }
        }
    } else if let Some(scan) = last_scan_at(known.values(), connected)
        && now - scan >= SCAN_SETTLE_MS
    {
        for k in known.values_mut() {
            if connected == Some(k.ap.bssid) || k.seen_at + SCAN_SPAN_MS >= scan {
                k.missed_since = None;
            } else if k.missed_since.is_none() {
                k.missed_since = Some(scan);
            }
        }
    }
    let own = own_ssid.filter(|s| !s.is_empty());
    known.retain(|_, k| {
        let keep = if own.is_some() && k.ap.ssid.as_deref() == own {
            OWN_AP_KEEP_MS
        } else {
            OTHER_AP_KEEP_MS
        };
        k.missed_since.is_none_or(|t| now - t <= keep)
    });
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
    /// `Pending` while the series runs, then `Done` with the last result.
    pub state: ProbeState,
    /// The latest result of the series, also while it still runs (`None` before the first).
    pub shown: Option<ProbeOutcome>,
    /// How many ms after the start of the series that result first appeared (0 = right away).
    pub shown_at_ms: u32,
    /// Attempts so far.
    pub tries: u32,
}

/// What came of the last press on "Scan now!" – the card shows it for a while.
#[derive(Clone, Debug, PartialEq)]
pub struct ScanNote {
    pub at: TimestampMs,
    /// The platform took the request (the scan itself runs on its own from here).
    pub ok: bool,
    pub text: String,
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

/// The latest result for one DNS server and when it first looked like that.
#[derive(Clone, Debug, PartialEq)]
pub struct DnsLine {
    pub check: ServerCheck,
    /// Ms after the start of the series; 0 = right away.
    pub at_ms: u32,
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
    /// `Pending` while the series runs, then `Done` with the last result of every server.
    pub state: DnsCheckState,
    /// The latest result per server, also while the series runs.
    pub lines: Vec<DnsLine>,
    /// Why there is nobody to ask, while that is so.
    pub note: Option<String>,
    pub skipped: Vec<(IpAddr, &'static str)>,
    /// Attempts so far.
    pub tries: u32,
}

/// A break in the connection – a disconnect or a roam – for the red line in the check table.
#[derive(Clone, Debug)]
pub struct Break {
    pub ts: TimestampMs,
    pub text: String,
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

/// One recording: when it began, when it ended (`None` = still running) and the directory its
/// files are in. Kept after the stop, so the bottom of the window can say where the last one is.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordingSpan {
    pub from: TimestampMs,
    pub to: Option<TimestampMs>,
    /// The folder of the recording.
    pub dir: PathBuf,
}

impl RecordingSpan {
    /// Local time: `since 2026-12-10 11:52:04` while it runs, `from 2026-12-10 11:52:04 to
    /// 11:55:36` when it ended (the end carries its date only if it is another day).
    pub fn timeframe(&self) -> String {
        let local = LocalTime::from_millis;
        let full = |ms: TimestampMs| {
            local(ms)
                .map(|t| t.date_time())
                .unwrap_or_else(|| "--:--:--".into())
        };
        match self.to {
            None => format!("since {}", full(self.from)),
            Some(to) => {
                let same_day = matches!(
                    (local(self.from), local(to)),
                    (Some(a), Some(b)) if a.same_day(&b)
                );
                let end = if same_day { fmt_time(to) } else { full(to) };
                format!("from {} to {end}", full(self.from))
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct LogLine {
    pub ts: TimestampMs,
    pub level: LogLevel,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct UiState {
    /// Where the recordings go: one folder per recording (see [`crate::sink`]).
    pub log_dir: PathBuf,
    pub source_label: String,
    pub simulated: bool,
    pub adapters: Vec<AdapterInfo>,
    pub connection: Option<ConnectionInfo>,
    pub connection_err: Option<String>,
    /// The running (or last) association with what the platform and the exchange said about it
    /// (key suite, cipher, PMF, FT) – the same facts as its `associations` row, from its start on.
    pub association: Option<AssocNow>,
    pub details: Option<NetworkDetails>,
    pub aps: Vec<ApEntry>,
    /// All APs seen, remembered across scans (strongest first); see [`merge_known_aps`].
    pub known_aps: Vec<KnownAp>,
    pub scan_err: Option<String>,
    /// The last "Scan now!" and what came of it.
    pub scan_request: Option<ScanNote>,
    /// Why the platform hides the Wi-Fi name and the access point (`ConnectionMonitor::hidden`);
    /// the cards name it and offer "Try again".
    pub hidden: Option<String>,
    /// "Scan now!" is greyed out until then, by the limit of the platform (`scan_guard`); the
    /// card compares with its clock, so the value may lie in the past.
    pub scan_blocked_until: Option<TimestampMs>,
    pub stats: LinkStats,
    pub stats_err: Option<String>,
    /// (rx, tx) in bit/s – from byte counters, no traffic of our own (C1).
    pub throughput_bps: Option<(f64, f64)>,
    pub perf: PerformanceSample,
    /// The helper for TCP statistics (Windows without administrator rights); `NotNeeded` elsewhere.
    pub tcp_helper: TcpHelperStatus,
    /// (timestamp, dBm) of the last [`RSSI_WINDOW_MS`].
    pub rssi_history: VecDeque<(TimestampMs, i16)>,
    /// The data rate of every tick of the last [`RATE_WINDOW_MS`] (graph under the RSSI graph).
    pub rate_history: VecDeque<RateSample>,
    /// Retries, beacon losses, errors and drops per second of every tick of the last
    /// [`FAULT_WINDOW_MS`].
    pub fault_history: VecDeque<FaultRate>,
    /// The TCP values of every tick of the last [`TCP_WINDOW_MS`], also the ticks without a value
    /// (they are what ends a line).
    pub tcp_history: VecDeque<TcpSample>,
    pub visits: Vec<Visit>,
    pub anomalies: VecDeque<Anomaly>,
    pub log: VecDeque<LogLine>,
    /// The active HTTP checks, oldest first (separate axis, own CSV `*_active_probes.csv`).
    pub probes: VecDeque<ProbeRecord>,
    /// The active DNS checks, oldest first (separate axis, own CSV `*_active_dns.csv`).
    pub dns_checks: VecDeque<DnsCheckRecord>,
    /// Disconnects and roams, oldest first.
    pub breaks: VecDeque<Break>,
    pub csv_files: Vec<PathBuf>,
    /// The running recording or, after the stop, the last one.
    pub recording_span: Option<RecordingSpan>,
    pub csv_error: Option<String>,
}

pub struct Monitor {
    pub settings: Arc<Mutex<Settings>>,
    pub state: Arc<Mutex<UiState>>,
    stop: Arc<AtomicBool>,
}

impl Monitor {
    pub fn spawn(src: Sources, log_dir: PathBuf, waker: Waker) -> Monitor {
        Self::spawn_with(src, log_dir, waker, Timing::SETTLE)
    }

    /// [`Monitor::spawn`] with another clock for the series after a connect or roam (tests).
    pub fn spawn_with(src: Sources, log_dir: PathBuf, waker: Waker, timing: Timing) -> Monitor {
        let settings = Arc::new(Mutex::new(Settings::default()));
        let state = Arc::new(Mutex::new(UiState {
            log_dir: log_dir.clone(),
            source_label: src.label.clone(),
            simulated: src.simulated,
            tcp_helper: helper_status(&src),
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));

        let scan_guard = ScanGuard::new(src.scanner.scan_limit());
        let w = Worker {
            src,
            settings: settings.clone(),
            state: state.clone(),
            waker,
            log_dir,
            stop: stop.clone(),
            sink: Arc::new(Mutex::new(None)),
            session: now_ms(),
            assoc: AssocTracker::default(),
            assoc_row: None,
            facts_stash: None,
            sessions_due: false,
            probe_seq: Arc::new(AtomicU64::new(1)),
            correlator: Correlator::new(CorrelatorConfig::default()),
            rx: None,
            subscribed: None,
            last_scan: None,
            scan_guard,
            last_details: None,
            last_counts: None,
            faults: FaultWindow::default(),
            known_map: HashMap::new(),
            own_ssid: None,
            was_connected: false,
            connected_once: false,
            disconnected_since: None,
            last_conn_ssid: None,
            connect_pending: None,
            last_auto_probe: None,
            timing,
            series_cancel: Arc::new(AtomicBool::new(false)),
            adapter_gone: Arc::new(AtomicBool::new(false)),
            pending: Arc::new(AtomicUsize::new(0)),
            closing_since: None,
            closing: Arc::new(AtomicBool::new(false)),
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

/// The data rate over one tick, from two readings of the interface counters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RateSample {
    pub ts: TimestampMs,
    /// Bit/s received / sent.
    pub rx_bps: f64,
    pub tx_bps: f64,
    /// Packets/s received / sent; `None` where the platform has no packet counter.
    pub rx_pps: Option<f64>,
    pub tx_pps: Option<f64>,
}

/// One reading of the byte and packet counters.
#[derive(Clone, Copy, Debug)]
struct Counts {
    at: Instant,
    rx_bytes: u64,
    tx_bytes: u64,
    rx_packets: Option<u64>,
    tx_packets: Option<u64>,
}

impl Counts {
    /// `None` without byte counters: there is no rate then.
    fn of(s: &LinkStats, at: Instant) -> Option<Self> {
        Some(Self {
            at,
            rx_bytes: s.rx_bytes?,
            tx_bytes: s.tx_bytes?,
            rx_packets: s.rx_packets,
            tx_packets: s.tx_packets,
        })
    }
}

/// The rates between two readings, stamped `ts`. `None` if no time passed. A counter that went
/// back (the interface was re-created) counts as no traffic for that tick.
fn rate_between(before: &Counts, now: &Counts, ts: TimestampMs) -> Option<RateSample> {
    let dt = now.at.checked_duration_since(before.at)?.as_secs_f64();
    if dt <= 0.0 {
        return None;
    }
    let per_s = |a: u64, b: u64| a.saturating_sub(b) as f64 / dt;
    let packets = |a: Option<u64>, b: Option<u64>| Some(per_s(a?, b?));
    Some(RateSample {
        ts,
        rx_bps: per_s(now.rx_bytes, before.rx_bytes) * 8.0,
        tx_bps: per_s(now.tx_bytes, before.tx_bytes) * 8.0,
        rx_pps: packets(now.rx_packets, before.rx_packets),
        tx_pps: packets(now.tx_packets, before.tx_packets),
    })
}

/// The TCP values of one tick, for the graph. `None` = not measurable at that moment (no TCP
/// traffic, too few segments for a percentage, or the platform cannot).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TcpSample {
    pub ts: TimestampMs,
    pub rtt_ms: Option<f64>,
    pub retrans_pct: Option<f64>,
    /// How many connections the values rest on (`Some(0)` = measurable, nothing active).
    pub connections: Option<u32>,
}

impl TcpSample {
    fn of(p: &PerformanceSample, ts: TimestampMs) -> Self {
        Self {
            ts,
            rtt_ms: p.tcp_rtt_ms.map(f64::from),
            retrans_pct: p.tcp_retrans_pct.map(f64::from),
            connections: p.tcp_active,
        }
    }
}

/// How often per second the link had trouble over one tick: frames the adapter had to send again,
/// beacons it missed, packets with errors and packets dropped (receive and transmit together).
/// `None` = the platform has no such counter, or it went back during the tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaultRate {
    pub ts: TimestampMs,
    pub retries: Option<f64>,
    pub beacon_loss: Option<f64>,
    pub errors: Option<f64>,
    pub drops: Option<f64>,
}

/// One reading of the counters behind [`FaultRate`].
#[derive(Clone, Copy, Debug)]
struct Faults {
    at: Instant,
    retries: Option<u64>,
    beacon_loss: Option<u64>,
    errors: Option<u64>,
    drops: Option<u64>,
}

impl Faults {
    fn of(s: &LinkStats, at: Instant) -> Self {
        // receive and transmit are one figure; with only one of them there is none
        let both = |a: Option<u64>, b: Option<u64>| Some(a?.saturating_add(b?));
        Self {
            at,
            retries: s.retries,
            beacon_loss: s.beacon_loss,
            errors: both(s.rx_errors, s.tx_errors),
            drops: both(s.rx_dropped, s.tx_dropped),
        }
    }

    fn any(&self) -> bool {
        self.retries.is_some()
            || self.beacon_loss.is_some()
            || self.errors.is_some()
            || self.drops.is_some()
    }
}

/// The rates between two readings, stamped `ts`; `None` without time between them or without any
/// of the counters ([`FaultWindow`] chooses the two). A counter that went back (Linux: the
/// station counters start again at every association; the interface was re-created) gives no
/// value for that tick – it is not "0".
fn fault_rates_between(before: &Faults, now: &Faults, ts: TimestampMs) -> Option<FaultRate> {
    let dt = now.at.checked_duration_since(before.at)?.as_secs_f64();
    if dt <= 0.0 || !now.any() {
        return None;
    }
    let per_s = |a: Option<u64>, b: Option<u64>| {
        let (a, b) = (a?, b?);
        (a >= b).then(|| (a - b) as f64 / dt)
    };
    Some(FaultRate {
        ts,
        retries: per_s(now.retries, before.retries),
        beacon_loss: per_s(now.beacon_loss, before.beacon_loss),
        errors: per_s(now.errors, before.errors),
        drops: per_s(now.drops, before.drops),
    })
}

/// How much of the past one point of the Errors graph covers: "per second" is a whole second.
/// Read over one 500 ms tick, a single event would stand for 2 per second, and a driver that
/// updates its counters only every second would draw 0, 2n, 0, 2n.
const FAULT_WINDOW: Duration = Duration::from_secs(1);
/// More readings than a window can need (ticks are 500 ms).
const FAULT_KEEP: usize = 16;

/// The recent readings of the counters, for the rates over [`FAULT_WINDOW`].
#[derive(Default)]
struct FaultWindow {
    readings: VecDeque<Faults>,
}

impl FaultWindow {
    /// Forgets everything (another interface; the counters mean something else now).
    fn clear(&mut self) {
        self.readings.clear();
    }

    /// Adds the newest reading and returns the rates between it and the newest reading that is at
    /// least one window older – in the first second of a run, the oldest there is. A counter that
    /// went back anywhere inside that time gives no value, even if it has climbed above the old
    /// reading again since.
    fn push(&mut self, now: Faults, ts: TimestampMs) -> Option<FaultRate> {
        self.readings.push_back(now);
        // the front is the newest reading that is one window old (or the oldest there is)
        while self.readings.len() > FAULT_KEEP
            || (self.readings.len() > 1
                && now
                    .at
                    .checked_duration_since(self.readings[1].at)
                    .is_some_and(|age| age >= FAULT_WINDOW))
        {
            self.readings.pop_front();
        }
        let mut rates = fault_rates_between(self.readings.front()?, &now, ts)?;
        let went_back = |get: fn(&Faults) -> Option<u64>| {
            self.readings
                .iter()
                .zip(self.readings.iter().skip(1))
                .any(|(a, b)| matches!((get(a), get(b)), (Some(x), Some(y)) if y < x))
        };
        if went_back(|f| f.retries) {
            rates.retries = None;
        }
        if went_back(|f| f.beacon_loss) {
            rates.beacon_loss = None;
        }
        if went_back(|f| f.errors) {
            rates.errors = None;
        }
        if went_back(|f| f.drops) {
            rates.drops = None;
        }
        Some(rates)
    }
}

fn push_capped<T>(q: &mut VecDeque<T>, v: T, cap: usize) {
    q.push_back(v);
    while q.len() > cap {
        q.pop_front();
    }
}

type SharedSink = Arc<Mutex<Option<CsvSink>>>;

/// The settings for one round of the worker, with the one-shot requests of the UI (a manual
/// check, a scan, the TCP helper's start or stop) taken out of the shared copy **in the same step**: a
/// request that the UI makes while the round runs is then still there for the next one instead
/// of being cleared unseen. Without an adapter the round does nothing with them, so they stay.
fn take_requests(settings: &Mutex<Settings>) -> Settings {
    let mut s = lock(settings);
    let cfg = s.clone();
    if s.adapter_id.is_some() {
        s.check_now = false;
        s.scan_now = false;
        s.try_again = false;
        s.tcp_helper_request = None;
    }
    cfg
}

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
    append_row_in(sink, state, None, table, header, fields);
}

/// [`append_row`] for a check thread: `only_in` is the folder of the recording the check started
/// in. A row of a check that outlived its recording (Stop, then Start within the wait for running
/// checks) is dropped instead of landing in the next recording, whose files know nothing of its
/// run, association or session. `None` = any recording, and a check that started with recording
/// off has none to be loyal to.
fn append_row_in(
    sink: &SharedSink,
    state: &Mutex<UiState>,
    only_in: Option<&Path>,
    table: &'static str,
    header: &str,
    fields: &[String],
) {
    let (written, removed) = {
        let mut guard = lock(sink);
        match guard.as_mut() {
            Some(s) if only_in.is_some_and(|dir| s.dir() != dir) => (None, 0),
            Some(s) => {
                let w = s.append(table, header, fields);
                (Some(w), s.take_removed())
            }
            None => (None, 0),
        }
    };
    let mut st = lock(state);
    match written {
        Some(Err(e)) => st.csv_error = Some(format!("{table}: {e}")),
        // the next good write of the table that failed clears its message
        Some(Ok(()))
            if st
                .csv_error
                .as_deref()
                .is_some_and(|m| m.starts_with(&format!("{table}: "))) =>
        {
            st.csv_error = None;
        }
        Some(Ok(())) => {}
        None => {}
    }
    if removed > 0 {
        push_capped(&mut st.log, removed_line(removed), MAX_LOG);
    }
}

/// The log line for files that the retention or the size cap deleted.
fn removed_line(n: usize) -> LogLine {
    LogLine {
        ts: now_ms(),
        level: LogLevel::Info,
        text: format!("Deleted {n} old CSV file(s): older than 90 days or over the 2 GiB limit"),
    }
}

/// What [`Worker::start_checks`] started: the run and, if the HTTP check was one of them, its id.
struct StartedRun {
    run: u64,
    http: Option<u64>,
}

/// The link a row belongs to: the association counter, SSID and BSSID. Empty = not associated.
#[derive(Clone, Debug, Default, PartialEq)]
struct LinkCtx {
    assoc: Option<u64>,
    ssid: String,
    bssid: Option<Bssid>,
}

/// `ts_ms,session,assoc,ssid,bssid` – the first cells of every row (docs/ARCHITECTURE.md G1, `docs/CSV.md`).
/// The `anomaly` cell of `roaming`: what the correlator flagged, joined by `+`; empty = nothing.
fn anomaly_cell(a: &[Anomaly]) -> String {
    a.iter().map(|a| a.metric).collect::<Vec<_>>().join("+")
}

/// A median that is compared with whole numbers (ms, dBm): rounded.
fn baseline_cell(v: Option<f64>) -> String {
    opt(v.map(|v| v.round() as i64))
}

/// The log line for a deviation the correlator flagged at a roam.
fn anomaly_line(a: &Anomaly) -> String {
    format!("Anomaly: {}", a.text)
}

/// `reason_domain` and `reason_value` of `roaming` and `events` (empty without a reason).
fn reason_cells(r: Option<ReasonCode>) -> [String; 2] {
    [
        r.map(|r| format!("{:?}", r.domain)).unwrap_or_default(),
        opt(r.map(|r| r.value)),
    ]
}

/// The cells of a `link` row between the link columns and the counters: `rssi_dbm` … `ipv4`.
const LINK_CELLS: usize = 9;

fn lead(ts: TimestampMs, session: TimestampMs, c: &LinkCtx) -> Vec<String> {
    vec![
        ts_cell(ts),
        session.to_string(),
        opt(c.assoc),
        c.ssid.clone(),
        opt(c.bssid),
    ]
}

/// A roam/connect event and the sample that shows it can be a tick apart, and the kernel's
/// station counters can fall in a different tick than the BSSID changes. What happens within
/// this time of an association's start belongs to that association.
const ASSOC_SETTLE_MS: i64 = 2_000;
/// How long a number promised by an event waits for the sample that shows the new AP.
const ASSOC_RESERVE_MS: i64 = 5_000;

#[derive(Clone, Debug, PartialEq)]
struct Assoc {
    n: u64,
    ssid: String,
    bssid: Bssid,
    since: TimestampMs,
}

/// A number promised by a roam or connect event to the sample that will show its AP.
#[derive(Clone, Debug, PartialEq)]
struct Reserved {
    n: u64,
    ssid: String,
    bssid: Bssid,
    at: TimestampMs,
}

/// How an association started (column `how` of the `associations` table).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    /// No association before (first one, or after the link was gone).
    Connect,
    /// Another AP while associated.
    Roam,
    /// The same AP again (the kernel started a new association).
    Reassoc,
}

impl How {
    fn label(self) -> &'static str {
        match self {
            How::Connect => "connect",
            How::Roam => "roam",
            How::Reassoc => "reassoc",
        }
    }
}

/// An association the tracker gave a number to – taken by the worker for the `associations` table.
#[derive(Clone, Debug, PartialEq)]
struct Started {
    n: u64,
    ssid: String,
    bssid: Bssid,
    /// The event's time, or the sample's if no event said it first.
    ts: TimestampMs,
    how: How,
    /// The AP a roam left.
    from: Option<Bssid>,
}

/// The row of the `associations` table of the running (or last) association, from its start
/// until it is written: a roam event, the samples that show the new AP and the platform's answer
/// come at slightly different times and are put together here.
#[derive(Debug)]
struct AssocRow {
    s: Started,
    facts: AssocFacts,
    /// Everything that can arrive has (or the time is up): the platform was asked.
    settled: bool,
    written: bool,
}

/// The cells of an `associations` row after the five leading ones (`H_ASSOCIATIONS`). `ap` = the
/// AP's entry in the last scan: its beacon says what it offers, the facts what was negotiated.
fn associations_cells(
    s: &Started,
    session: TimestampMs,
    facts: &AssocFacts,
    ap: Option<&ApEntry>,
) -> Vec<String> {
    let link = LinkCtx {
        assoc: Some(s.n),
        ssid: s.ssid.clone(),
        bssid: Some(s.bssid),
    };
    let rsn = ap.and_then(|a| a.radio.rsn.as_ref());
    // IEs were read (k and v are decided from them) but carry no RSN element: nothing is offered
    let ies_read = ap.is_some_and(|a| a.caps.k != Feature::NotMeasurable);
    let feature = |f: fn(&NetworkCapabilities) -> Feature| match ap.map(|a| f(&a.caps)) {
        Some(Feature::Supported) => "true",
        Some(Feature::NotSupported) => "false",
        _ => "",
    };
    let mut f = lead(s.ts, session, &link);
    f.extend([
        s.how.label().into(),
        opt(s.from),
        match rsn {
            Some(r) => r.akms.join("+"),
            None if ies_read => "none".into(),
            None => String::new(),
        },
        rsn.map(|r| match (r.mfpr, r.mfpc) {
            (true, _) => "required",
            (false, true) => "capable",
            _ => "off",
        })
        .unwrap_or_default()
        .into(),
        opt(facts.akm.as_deref()),
        opt(facts.cipher.as_deref()),
        opt(facts.pmf),
        opt(facts.ft),
        opt(ap.and_then(|a| a.caps.mdid).map(|m| format!("{m:04x}"))),
        feature(|c| c.k).into(),
        feature(|c| c.v).into(),
        feature(|c| c.r).into(),
        opt(ap.and_then(|a| a.radio.span).map(|sp| sp.width_mhz)),
    ]);
    f
}

/// Counts the associations the program sees, so that a counter that restarts with an
/// association (Linux `retries` and `beacon_loss` are kept per station) can be told apart from one
/// that does not. A new association starts when
///
/// * the sampled BSSID differs from the one before, or there was no link in the sample before,
/// * a roam or connect event names an access point the samples have not shown yet (the number is
///   reserved and taken by the first sample that shows it), or
/// * `retries` or `beacon_loss` fall although the link looks unchanged (the same AP again).
///
/// The number is unique within one program start, rises, and may skip values.
#[derive(Debug, Default)]
struct AssocTracker {
    /// Last number given out.
    n: u64,
    now: TimestampMs,
    cur: Option<Assoc>,
    /// The association that ended last (for the row of a disconnect).
    ended: Option<Assoc>,
    /// When `ended` ended.
    ended_at: TimestampMs,
    /// The association an event promised, see [`Self::on_event`].
    reserved: Option<Reserved>,
    /// `retries` and `beacon_loss` of the sample before.
    last: (Option<u64>, Option<u64>),
    /// Numbers given out and not yet taken by [`Self::take_started`].
    started: Vec<Started>,
}

impl AssocTracker {
    /// Forgets the link (another adapter); numbers keep rising.
    fn forget(&mut self) {
        *self = Self {
            n: self.n,
            ..Self::default()
        };
    }

    /// The associations that got a number since the last call, oldest first.
    fn take_started(&mut self) -> Vec<Started> {
        std::mem::take(&mut self.started)
    }

    /// The connection could not be read this tick: nothing is known, nothing changes.
    fn tick(&mut self, now: TimestampMs) {
        self.now = now;
    }

    fn on_sample(&mut self, now: TimestampMs, conn: Option<&ConnectionInfo>, stats: &LinkStats) {
        self.now = now;
        let Some(c) = conn else {
            if let Some(a) = self.cur.take() {
                self.ended = Some(a);
                self.ended_at = now;
            }
            self.last = (None, None);
            return;
        };
        let fell =
            |was: Option<u64>, is: Option<u64>| matches!((was, is), (Some(w), Some(i)) if i < w);
        let same_ap = self.cur.as_ref().is_some_and(|a| a.bssid == c.bssid);
        let settling = self
            .cur
            .as_ref()
            .is_some_and(|a| now - a.since < ASSOC_SETTLE_MS);
        let counters_fell =
            fell(self.last.0, stats.retries) || fell(self.last.1, stats.beacon_loss);
        if !same_ap || (counters_fell && !settling) {
            let prev = self.cur.as_ref().map(|a| a.bssid);
            let promised = match self.reserved.take() {
                Some(r) if r.bssid == c.bssid && now - r.at <= ASSOC_RESERVE_MS => Some(r.n),
                _ => None,
            };
            let n = promised.unwrap_or_else(|| {
                self.n += 1;
                self.n
            });
            // an event already started the one that was promised
            if promised.is_none() {
                let (how, from) = match prev {
                    None => (How::Connect, None),
                    // the platform starts or stops naming the AP: no roam, a new association
                    Some(b) if b.is_unknown() || c.bssid.is_unknown() => (How::Connect, None),
                    Some(b) if b != c.bssid => (How::Roam, Some(b)),
                    Some(_) => (How::Reassoc, None),
                };
                self.started.push(Started {
                    n,
                    ssid: c.ssid.clone(),
                    bssid: c.bssid,
                    ts: now,
                    how,
                    from,
                });
            }
            if let Some(a) = self.cur.take() {
                self.ended = Some(a);
                self.ended_at = now;
            }
            self.cur = Some(Assoc {
                n,
                ssid: c.ssid.clone(),
                bssid: c.bssid,
                since: now,
            });
        } else if let Some(a) = &mut self.cur
            && a.ssid.is_empty()
        {
            a.ssid = c.ssid.clone();
        }
        if stats.retries.is_some() {
            self.last.0 = stats.retries;
        }
        if stats.beacon_loss.is_some() {
            self.last.1 = stats.beacon_loss;
        }
    }

    /// The link of a roam or connect event: the current association if the samples already show
    /// that AP, otherwise a number reserved for the sample that will.
    ///
    /// An event without an SSID of its own gets the one of the association it roamed away from
    /// (`roamed_from`, only for a roam: it stays in the same ESS) – the one running, or the one
    /// that just ended when the link was already gone in the samples. A connect names its SSID
    /// itself or has none: after a gap it can be another network.
    fn on_event(&mut self, to: Bssid, ssid: &str, roamed_from: Option<Bssid>) -> LinkCtx {
        if self.cur.as_ref().is_some_and(|a| a.bssid == to) {
            return self.current();
        }
        self.n += 1;
        let ssid = if ssid.is_empty() {
            roamed_from
                .and_then(|from| {
                    self.cur
                        .as_ref()
                        .or(self.ended.as_ref())
                        .filter(|a| a.bssid == from)
                })
                .map(|a| a.ssid.clone())
                .unwrap_or_default()
        } else {
            ssid.to_string()
        };
        self.reserved = Some(Reserved {
            n: self.n,
            ssid: ssid.clone(),
            bssid: to,
            at: self.now,
        });
        self.started.push(Started {
            n: self.n,
            ssid: ssid.clone(),
            bssid: to,
            ts: self.now,
            how: if roamed_from.is_some() {
                How::Roam
            } else {
                How::Connect
            },
            from: roamed_from,
        });
        LinkCtx {
            assoc: Some(self.n),
            ssid,
            bssid: Some(to),
        }
    }

    fn ctx_of(a: Option<&Assoc>) -> LinkCtx {
        a.map(|a| LinkCtx {
            assoc: Some(a.n),
            ssid: a.ssid.clone(),
            bssid: Some(a.bssid),
        })
        .unwrap_or_default()
    }

    /// The link of the samples taken now.
    fn current(&self) -> LinkCtx {
        Self::ctx_of(self.cur.as_ref())
    }

    /// The link of any other event (beacon loss, supplicant, DHCP …). It belongs to the one a
    /// roam or connect event just promised, else to the current one, else – when the samples
    /// already miss the link – to the one that ended a moment ago. After that moment there is no
    /// association to name.
    fn during(&self) -> LinkCtx {
        if let Some(r) = self
            .reserved
            .as_ref()
            .filter(|r| self.now - r.at <= ASSOC_RESERVE_MS)
        {
            return LinkCtx {
                assoc: Some(r.n),
                ssid: r.ssid.clone(),
                bssid: Some(r.bssid),
            };
        }
        if self.cur.is_some() {
            return self.current();
        }
        Self::ctx_of(
            self.ended
                .as_ref()
                .filter(|_| self.now - self.ended_at <= ASSOC_RESERVE_MS),
        )
    }

    /// The link a disconnect ended: the current one if the samples have not noticed yet.
    fn ended(&self) -> LinkCtx {
        Self::ctx_of(self.cur.as_ref().or(self.ended.as_ref()))
    }
}

/// What the helper for TCP statistics is doing (`NotNeeded` where the platform has none).
fn helper_status(src: &Sources) -> TcpHelperStatus {
    src.performance
        .helper()
        .map_or(TcpHelperStatus::NotNeeded, |h| h.status())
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
    assoc: AssocTracker,
    /// The `associations` row that waits for its facts or for the recording.
    assoc_row: Option<AssocRow>,
    /// What an `Association` event said, until the association it belongs to has a row.
    facts_stash: Option<(TimestampMs, Bssid, AssocFacts)>,
    /// A recording has started and its `sessions` row is not written yet.
    sessions_due: bool,
    probe_seq: Arc<AtomicU64>,
    correlator: Correlator,
    rx: Option<Receiver<DiagEvent>>,
    subscribed: Option<String>,
    last_scan: Option<Instant>,
    /// The "Scan now!" requests made, against the limit of the platform.
    scan_guard: ScanGuard,
    last_details: Option<Instant>,
    last_counts: Option<Counts>,
    faults: FaultWindow,
    /// Memory of all APs, see [`merge_known_aps`].
    known_map: HashMap<[u8; 6], KnownAp>,
    /// The network we were connected to last (a short disconnect keeps it): its APs are kept longer.
    own_ssid: Option<String>,
    /// Connect/start detection for the automatic online check.
    was_connected: bool,
    connected_once: bool,
    disconnected_since: Option<Instant>,
    last_conn_ssid: Option<String>,
    connect_pending: Option<(Instant, ProbeTrigger)>,
    last_auto_probe: Option<Instant>,
    /// The clock of the series after a connect or roam.
    timing: Timing,
    /// Stops the running series when a newer one starts: one clock, one series.
    series_cancel: Arc<AtomicBool>,
    /// Set when the adapter changes (a new flag for the new adapter): what a check that is still
    /// running for the old one learns afterwards is not shown as the new adapter's.
    adapter_gone: Arc<AtomicBool>,
    /// Check threads that are running; the recording is not closed while there are some.
    pending: Arc<AtomicUsize>,
    /// Since when the recording is waiting for running checks to end (after Stop).
    closing_since: Option<Instant>,
    /// Set from Stop until the files are closed: passive rows are no longer written.
    closing: Arc<AtomicBool>,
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

    /// The "Scan now!" button: asks the platform for a scan. It returns at once; what the scan
    /// finds arrives through the cached results a few seconds later (the card's timer starts over).
    /// The press is a line of the log and the card shows what came of it. While recording, a
    /// request the platform took is a row of `events` too: an active scan can take the adapter off
    /// its channel for a moment, and a reader of the passive tables has to be able to see when.
    fn scan_now(&mut self, iface: &str, now: TimestampMs) {
        // the button is greyed out meanwhile; a press that still arrives (two frames, an old
        // request) is not passed on
        if self.scan_guard.blocked_until(now).is_some() {
            return;
        }
        let (ok, text) = match self.src.scanner.request_scan(iface) {
            Ok(()) => (true, "Scan requested (Scan now! button)".to_string()),
            Err(e) => (false, format!("Scan not started: {e}")),
        };
        let level = if ok { LogLevel::Info } else { LogLevel::Warn };
        self.log(level, text.clone());
        if ok {
            self.scan_guard.taken(now);
        } else {
            self.scan_guard.refused(now);
        }
        {
            let mut st = lock(&self.state);
            st.scan_request = Some(ScanNote {
                at: now,
                ok,
                text: text.clone(),
            });
            st.scan_blocked_until = self.scan_guard.blocked_until(now);
        }
        if ok {
            let link = self.assoc.current();
            let mut f = lead(now, self.session, &link);
            f.push("scan_request".into());
            f.extend(reason_cells(None));
            f.push(text);
            self.rec("events", H_EVENTS, f);
        }
    }

    fn rec(&self, table: &'static str, header: &str, fields: Vec<String>) {
        // after Stop only the checks that are still running write (their rows are the point
        // of waiting)
        if self.closing.load(Ordering::Relaxed) {
            return;
        }
        append_row(&self.sink, &self.state, table, header, &fields);
    }

    fn run(mut self) {
        // the first line of the log names the build: version and, where known, the short commit
        self.log(LogLevel::Info, format!("wifi-wabbit {}", crate::VERSION_ID));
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
            let cfg = take_requests(&self.settings);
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

    fn handle_recording(&mut self, want: bool) {
        let mut guard = lock(&self.sink);
        match (want, guard.is_some()) {
            (true, false) => match CsvSink::new(&self.log_dir, DEFAULT_MAX_BYTES) {
                Ok(s) => {
                    let mut s = s.with_limits(DEFAULT_RETENTION, DEFAULT_MAX_TOTAL_BYTES);
                    s.maintain();
                    let removed = s.take_removed();
                    let rec_dir = s.dir().to_path_buf();
                    *guard = Some(s);
                    drop(guard);
                    self.closing_since = None;
                    self.closing.store(false, Ordering::Relaxed);
                    // the association that is running has a row in the new files too
                    if let Some(r) = &mut self.assoc_row {
                        r.written = false;
                    }
                    self.sessions_due = true;
                    let mut st = lock(&self.state);
                    st.csv_error = None;
                    st.recording_span = Some(RecordingSpan {
                        from: now_ms(),
                        to: None,
                        dir: rec_dir.clone(),
                    });
                    drop(st);
                    if removed > 0 {
                        push_capped(&mut lock(&self.state).log, removed_line(removed), MAX_LOG);
                    }
                    self.log(
                        LogLevel::Info,
                        format!("Recording started, files in {}", rec_dir.display()),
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
                if self.closing_since.is_none() {
                    // Stop: passive rows end now, the files stay open for checks that are
                    // still running (at most CLOSE_WAIT) – the roam just tested is the one
                    // whose check is likely still on its way
                    self.closing_since = Some(Instant::now());
                    self.closing.store(true, Ordering::Relaxed);
                    if let Some(s) = guard.as_mut() {
                        s.flush();
                    }
                    drop(guard);
                    // The end of the span and its log line appear together: whoever sees the
                    // one finds the other (the sink lock is already released, see `append_row`).
                    let mut st = lock(&self.state);
                    let text = match st.recording_span.as_mut() {
                        Some(span) => {
                            span.to = Some(now_ms());
                            format!(
                                "Recording stopped, files in {}, {}",
                                span.dir.display(),
                                span.timeframe()
                            )
                        }
                        None => "Recording stopped".to_string(),
                    };
                    push_capped(
                        &mut st.log,
                        LogLine {
                            ts: now_ms(),
                            level: LogLevel::Info,
                            text,
                        },
                        MAX_LOG,
                    );
                    drop(st);
                    return;
                }
                let waited = self
                    .closing_since
                    .is_some_and(|t| t.elapsed() >= CLOSE_WAIT);
                if self.pending.load(Ordering::SeqCst) == 0 || waited {
                    if let Some(s) = guard.as_mut() {
                        s.flush();
                    }
                    *guard = None;
                    self.closing_since = None;
                    self.closing.store(false, Ordering::Relaxed);
                }
            }
            (true, true) => {
                if self.closing_since.is_some() {
                    // Record again before the files were closed: close the old recording now,
                    // the new one starts with the next tick
                    if let Some(s) = guard.as_mut() {
                        s.flush();
                    }
                    *guard = None;
                    self.closing_since = None;
                    self.closing.store(false, Ordering::Relaxed);
                } else if let Some(s) = guard.as_mut() {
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
            self.last_counts = None;
            self.faults.clear();
            self.known_map.clear();
            self.own_ssid = None;
            self.was_connected = false;
            self.connected_once = false;
            self.disconnected_since = None;
            self.last_conn_ssid = None;
            self.connect_pending = None;
            self.last_auto_probe = None;
            self.series_cancel.store(true, Ordering::Relaxed);
            let old = std::mem::replace(&mut self.adapter_gone, Arc::new(AtomicBool::new(false)));
            old.store(true, Ordering::Relaxed);
            self.correlator = Correlator::new(CorrelatorConfig::default());
            self.assoc.forget();
            self.assoc_row = None;
            self.facts_stash = None;
            let mut st = lock(&self.state);
            st.known_aps.clear();
            st.visits.clear();
            st.rssi_history.clear();
            st.rate_history.clear();
            st.fault_history.clear();
            st.tcp_history.clear();
            st.anomalies.clear();
            st.probes.clear();
            st.dns_checks.clear();
            drop(st);
            self.log(LogLevel::Info, format!("Adapter selected: {iface}"));
        }

        // "Try again": what the platform hid is asked for again before the round reads it
        if cfg.try_again {
            self.src.connection.try_again();
            self.last_scan = None; // the scan list is read in this round too
            self.log(
                LogLevel::Info,
                "Asking the platform again for the Wi-Fi name and the access point (Try again button)",
            );
        }

        // 1) Connection
        let mut conn_read = true;
        let conn = match self.src.connection.current(iface) {
            Ok(c) => {
                lock(&self.state).connection_err = None;
                c
            }
            Err(e) => {
                lock(&self.state).connection_err = Some(e.to_string());
                conn_read = false;
                None
            }
        };
        lock(&self.state).hidden = self.src.connection.hidden();
        let rssi = conn.as_ref().map(|c| c.rssi_dbm);

        // 2) Counters (Option -> "not measurable")
        let (stats, stats_err) = match self.src.link_stats.read(iface) {
            Ok(s) => (s, None),
            Err(e) => (LinkStats::default(), Some(e.to_string())),
        };
        self.correlator.on_sample(now, rssi, stats);
        // Which association the rows of this tick belong to. A connection that could not be
        // read says nothing about the link, so it does not end the association.
        if conn_read {
            self.assoc.on_sample(now, conn.as_ref(), &stats);
        } else {
            self.assoc.tick(now);
        }
        self.open_assoc_rows(iface, now, None);
        if conn_read && conn.is_none() {
            self.settle_assoc_row(iface, now, true); // the link is gone: nothing more will come
        }

        // 3) Data rates from the byte and packet counters (C1) – differencing only
        let counts = Counts::of(&stats, Instant::now());
        let rate = match (&self.last_counts, &counts) {
            (Some(before), Some(now_)) => rate_between(before, now_, now),
            _ => None,
        };
        let throughput = rate.map(|r| (r.rx_bps, r.tx_bps));
        self.last_counts = counts;
        let fault_rate = self.faults.push(Faults::of(&stats, Instant::now()), now);

        // The helper for TCP statistics: the UI's request, then what it is doing now.
        if let Some(on) = cfg.tcp_helper_request
            && let Some(h) = self.src.performance.helper()
        {
            if on {
                h.start();
            } else {
                h.stop();
            }
        }
        let tcp_helper = helper_status(&self.src);

        // An error is a reason, not a blank: the counters show it as the tooltip of "not measurable".
        let perf = self
            .src
            .performance
            .sample(iface)
            .unwrap_or_else(|e| PerformanceSample {
                tcp_note: Some(e.to_string()),
                ..Default::default()
            });

        let tcp_cells = [
            perf.tcp_rtt_ms
                .map(|v| format!("{v:.1}"))
                .unwrap_or_default(),
            perf.tcp_retrans_pct
                .map(|v| format!("{v:.2}"))
                .unwrap_or_default(),
            opt(perf.tcp_active),
        ];

        {
            let mut st = lock(&self.state);
            st.connection = conn.clone();
            st.tcp_helper = tcp_helper;
            st.stats = stats;
            st.stats_err = stats_err;
            st.throughput_bps = throughput;
            if let Some(r) = rate {
                push_capped(&mut st.rate_history, r, RSSI_MAX_SAMPLES);
                while st
                    .rate_history
                    .front()
                    .is_some_and(|s| now - s.ts > RATE_WINDOW_MS)
                {
                    st.rate_history.pop_front();
                }
            }
            if let Some(r) = fault_rate {
                push_capped(&mut st.fault_history, r, RSSI_MAX_SAMPLES);
                while st
                    .fault_history
                    .front()
                    .is_some_and(|s| now - s.ts > FAULT_WINDOW_MS)
                {
                    st.fault_history.pop_front();
                }
            }
            push_capped(
                &mut st.tcp_history,
                TcpSample::of(&perf, now),
                RSSI_MAX_SAMPLES,
            );
            while st
                .tcp_history
                .front()
                .is_some_and(|s| now - s.ts > TCP_WINDOW_MS)
            {
                st.tcp_history.pop_front();
            }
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
                    if let Some(c) = conn.as_ref().filter(|c| !c.ssid.is_empty())
                        && self.own_ssid.as_deref() != Some(c.ssid.as_str())
                    {
                        self.own_ssid = Some(c.ssid.clone());
                    }
                    merge_known_aps(
                        &mut self.known_map,
                        self.own_ssid.as_deref(),
                        conn.as_ref().map(|c| c.bssid),
                        &aps,
                        now,
                    );
                    let mut known: Vec<KnownAp> = self.known_map.values().cloned().collect();
                    known.sort_by_key(|k| std::cmp::Reverse(k.ap.rssi_dbm));
                    lock(&self.state).known_aps = known;
                }
                Err(e) => lock(&self.state).scan_err = Some(e.to_string()),
            }
        }
        // 4b) "Scan now!": the one active call on the scanner
        if cfg.scan_now {
            self.scan_now(iface, now);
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
        if cfg.check_now
            && let Some(c) = &conn
        {
            let link = self.assoc.current();
            self.start_checks(iface, cfg, c.bssid, &link, ProbeTrigger::Manual);
        }

        // 7) Recording of the periodic tables
        self.settle_assoc_row(iface, now, false);
        self.write_assoc_row();
        self.publish_assoc();
        if cfg.recording {
            self.write_sessions_row(iface, cfg);
            let link = self.assoc.current();
            let mut f = lead(now, self.session, &link);
            match &conn {
                Some(c) => {
                    // the sample itself, not the association's first reading of SSID/BSSID
                    f[3] = c.ssid.clone();
                    f[4] = c.bssid.to_string();
                    f.extend([
                        c.rssi_dbm.to_string(),
                        c.signal_pct.to_string(),
                        c.channel.to_string(),
                        c.freq_mhz.to_string(),
                        // a connection whose AP the platform hides has no standard either
                        if c.bssid.is_unknown() {
                            String::new()
                        } else {
                            c.standard.label().into()
                        },
                        opt(c.rx_mbps),
                        opt(c.tx_mbps),
                        opt(c.link_width_mhz),
                        opt(c.ipv4),
                    ]);
                }
                // not connected: the radio link and the address are empty, the counters go on
                None => f.extend(std::iter::repeat_n(String::new(), LINK_CELLS)),
            }
            f.extend([
                opt(stats.rx_bytes),
                opt(stats.tx_bytes),
                opt(stats.rx_packets),
                opt(stats.tx_packets),
                opt(stats.rx_errors),
                opt(stats.tx_errors),
                opt(stats.rx_dropped),
                opt(stats.tx_dropped),
                opt(stats.retries),
                opt(stats.beacon_loss),
            ]);
            f.extend(tcp_cells);
            self.rec("link", H_LINK, f);
        }
    }

    /// The `sessions` row of a recording that has just started: which program wrote the files and
    /// with which settings.
    fn write_sessions_row(&mut self, iface: &str, cfg: &Settings) {
        if !std::mem::take(&mut self.sessions_due) {
            return;
        }
        let adapter = lock(&self.state)
            .adapters
            .iter()
            .find(|a| a.id == iface)
            .map(|a| a.name.clone())
            .unwrap_or_default();
        self.rec(
            "sessions",
            H_SESSIONS,
            vec![
                ts_cell(now_ms()),
                self.session.to_string(),
                crate::VERSION_ID.into(),
                self.src.label.clone(),
                adapter,
                iface.into(),
                cfg.poll_ms.to_string(),
                cfg.probe_url.clone(),
                cfg.dns_domain.clone(),
            ],
        );
    }

    /// The AP's entry: every AP seen is remembered, the last result is the fallback.
    fn ap_of(&self, b: Bssid) -> Option<ApEntry> {
        if let Some(o) = self.known_map.get(&b.0) {
            return Some(o.ap.clone());
        }
        lock(&self.state).aps.iter().find(|a| a.bssid == b).cloned()
    }

    /// Starts the rows of the associations the tracker numbered since the last call (`ev_ts`: the
    /// time of the event that started them; `None`: the sample did). The row before is complete
    /// by then: nothing more will arrive for it.
    fn open_assoc_rows(&mut self, iface: &str, now: TimestampMs, ev_ts: Option<TimestampMs>) {
        for mut s in self.assoc.take_started() {
            if let Some(t) = ev_ts {
                s.ts = t;
            }
            self.settle_assoc_row(iface, now, true);
            self.write_assoc_row();
            let stashed = self
                .facts_stash
                .take_if(|(t, b, _)| *b == s.bssid && now - *t <= ASSOC_RESERVE_MS);
            self.assoc_row = Some(AssocRow {
                s,
                facts: stashed.map(|(_, _, f)| f).unwrap_or_default(),
                settled: false,
                written: false,
            });
        }
    }

    /// What an `Association` event said: into the row of that association if it has one (the
    /// sample came first), and kept for the row the next roam or connect event starts.
    fn file_facts(&mut self, ts: TimestampMs, bssid: Bssid, facts: AssocFacts) {
        if let Some(r) = self
            .assoc_row
            .as_mut()
            .filter(|r| r.s.bssid == bssid && !r.settled && ts - r.s.ts <= ASSOC_RESERVE_MS)
        {
            let mut f = facts.clone();
            f.fill_from(&r.facts);
            r.facts = f;
            // the exchange is the start, a tick earlier than the sample that showed the new AP
            r.s.ts = r.s.ts.min(ts);
        }
        self.facts_stash = Some((ts, bssid, facts));
    }

    /// Once the row is old enough (and its AP is in a scan, or the wait is over) the platform is
    /// asked what it knows about the association – only while it is still the running one.
    /// `force`: nothing more will arrive (another association starts, or the link is gone).
    fn settle_assoc_row(&mut self, iface: &str, now: TimestampMs, force: bool) {
        let Some(mut row) = self.assoc_row.take() else {
            return;
        };
        if !row.settled {
            let age = now - row.s.ts;
            let due = age >= ASSOC_SETTLE_MS
                && (age >= ASSOC_RESERVE_MS || self.ap_of(row.s.bssid).is_some());
            // not when forced: the platform then already describes the next association
            if due
                && !force
                && self.assoc.current().assoc == Some(row.s.n)
                && let Ok(asked) = self.src.connection.association(iface)
            {
                row.facts.fill_from(&asked);
            }
            row.settled = due || force;
        }
        self.assoc_row = Some(row);
    }

    /// Hands the facts of the running association to the UI (the connection card's Security row).
    fn publish_assoc(&self) {
        let now = self.assoc_row.as_ref().map(|r| AssocNow {
            assoc: r.s.n,
            bssid: r.s.bssid,
            facts: r.facts.clone(),
        });
        let mut st = lock(&self.state);
        if st.association != now {
            st.association = now;
        }
    }

    /// Writes the row once it is settled and a recording is open (once per recording).
    fn write_assoc_row(&mut self) {
        let Some(row) = &self.assoc_row else {
            return;
        };
        if !row.settled
            || row.written
            || self.closing.load(Ordering::Relaxed)
            || lock(&self.sink).is_none()
        {
            return;
        }
        let ap = self.ap_of(row.s.bssid);
        let cells = associations_cells(&row.s, self.session, &row.facts, ap.as_ref());
        self.rec("associations", H_ASSOCIATIONS, cells);
        if let Some(r) = &mut self.assoc_row {
            r.written = true;
        }
    }

    fn handle_event(
        &mut self,
        ev: DiagEvent,
        iface: &str,
        cfg: &Settings,
        conn: Option<&ConnectionInfo>,
    ) {
        // What the exchange negotiated is no event of its own: it goes to the association's row
        if let DiagEvent::Association { ts, bssid, facts } = ev {
            self.file_facts(ts, bssid, facts);
            return;
        }
        let (level, text) = match &ev {
            DiagEvent::Association { .. } => return,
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
        if matches!(ev, DiagEvent::Disconnect { .. } | DiagEvent::Roam { .. }) {
            self.note_break(ev.ts(), &text);
        }
        if matches!(ev, DiagEvent::BeaconLoss { .. }) {
            self.correlator.on_beacon_loss(ev.ts());
        }
        // The link this event belongs to: a roam or connect creates the association it names, a
        // disconnect ends the current one, everything else happens on the current one (or on the
        // one an event just promised, or the one that ended a moment ago, see
        // `AssocTracker::during`). Asked exactly once per event – asking for a roam or connect
        // twice would count it twice.
        let link = match &ev {
            DiagEvent::Roam { from, to, .. } => {
                let ssid = conn.map(|c| c.ssid.as_str()).unwrap_or_default();
                self.assoc.on_event(*to, ssid, Some(*from))
            }
            DiagEvent::Connect { bssid, ssid, .. } => self.assoc.on_event(*bssid, ssid, None),
            DiagEvent::Disconnect { bssid, .. } => {
                let mut l = self.assoc.ended();
                l.bssid = l.bssid.or(*bssid);
                l
            }
            _ => self.assoc.during(),
        };
        // a roam or connect event may have started an association: its row starts here
        self.open_assoc_rows(iface, ev.ts(), Some(ev.ts()));
        let mut f = lead(ev.ts(), self.session, &link);
        f.push(ev.kind().into());
        f.extend(reason_cells(match &ev {
            DiagEvent::Roam { reason, .. } | DiagEvent::Disconnect { reason, .. } => *reason,
            _ => None,
        }));
        f.push(text);
        self.rec("events", H_EVENTS, f);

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
                roam.ft = self
                    .assoc_row
                    .as_ref()
                    .filter(|r| r.s.bssid == to)
                    .and_then(|r| r.facts.ft);
                let ssid = conn.map(|c| c.ssid.clone()).unwrap_or_default();

                let mut probe = ProbeState::Off;
                let mut run = None;
                if cfg.probe_enabled || cfg.dns_enabled {
                    let started = self.start_checks(iface, cfg, to, &link, ProbeTrigger::PostRoam);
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
                        self.session.to_string(),
                        opt(link.assoc),
                        link.ssid.clone(),
                        roam.from.to_string(),
                        roam.to.to_string(),
                    ]
                    .into_iter()
                    .chain(reason_cells(roam.reason))
                    .chain([
                        opt(roam.duration_ms),
                        baseline_cell(roam.duration_baseline_ms),
                        opt(roam.retries_before),
                        opt(roam.rx_errors_before),
                        opt(roam.beacon_loss_before),
                        opt(roam.rssi_before),
                        baseline_cell(roam.rssi_baseline_dbm),
                        opt(roam.inferred_ft),
                        anomaly_cell(&anomalies),
                        opt(run),
                        opt(roam.probe_id),
                        roam.finding.clone(),
                    ])
                    .collect(),
                );
                for a in &anomalies {
                    self.log(LogLevel::Warn, anomaly_line(a));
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
            Some(c) if c.ipv4.is_some() || waited >= CONNECT_PROBE_MAX_WAIT => {
                self.connect_pending = None;
                self.last_auto_probe = Some(Instant::now());
                let link = self.assoc.current();
                if let Some(id) = self
                    .start_checks(iface, cfg, c.bssid, &link, trigger)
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
    /// After a connect, a roam or at the start they run as a series on one clock (see
    /// [`series`]); a newer series replaces the one still running. The manual check is a single
    /// attempt. `None` if no check is selected.
    fn start_checks(
        &mut self,
        iface: &str,
        cfg: &Settings,
        bssid: Bssid,
        link: &LinkCtx,
        trigger: ProbeTrigger,
    ) -> Option<StartedRun> {
        if !cfg.probe_enabled && !cfg.dns_enabled {
            return None;
        }
        let run = self.probe_seq.fetch_add(1, Ordering::Relaxed);
        let series = trigger != ProbeTrigger::Manual;
        let cancel = if series {
            // one clock, one series: the series that is still running ends here
            let fresh = Arc::new(AtomicBool::new(false));
            let old = std::mem::replace(&mut self.series_cancel, fresh.clone());
            old.store(true, Ordering::Relaxed);
            fresh
        } else {
            Arc::new(AtomicBool::new(false))
        };
        // the link the checks are about is the AP they were started for
        let link = LinkCtx {
            bssid: Some(bssid),
            ..link.clone()
        };
        let job = |id: u64| Job {
            run,
            id,
            iface: iface.to_string(),
            bssid,
            link: link.clone(),
            trigger,
            series,
            cancel: cancel.clone(),
        };
        let http = cfg.probe_enabled.then(|| {
            let id = self.probe_seq.fetch_add(1, Ordering::Relaxed);
            let url = cfg.probe_url.clone();
            push_capped(
                &mut lock(&self.state).probes,
                ProbeRecord {
                    id,
                    run,
                    ts: now_ms(),
                    url: url.clone(),
                    bssid,
                    trigger,
                    state: ProbeState::Pending,
                    shown: None,
                    shown_at_ms: 0,
                    tries: 0,
                },
                MAX_LIST,
            );
            let (env, job, busy) = (self.env(), job(id), Busy::start(&self.pending));
            thread::spawn(move || series::run_http(env, job, url, busy));
            id
        });
        if cfg.dns_enabled {
            let id = self.probe_seq.fetch_add(1, Ordering::Relaxed);
            let domain = cfg.dns_domain.clone();
            push_capped(
                &mut lock(&self.state).dns_checks,
                DnsCheckRecord {
                    id,
                    run,
                    ts: now_ms(),
                    bssid,
                    trigger,
                    domain: domain.clone(),
                    state: DnsCheckState::Pending,
                    lines: Vec::new(),
                    note: None,
                    skipped: Vec::new(),
                    tries: 0,
                },
                MAX_LIST,
            );
            let (env, job, busy) = (self.env(), job(id), Busy::start(&self.pending));
            thread::spawn(move || series::run_dns(env, job, domain, busy));
        }
        Some(StartedRun { run, http })
    }

    /// What a check thread needs.
    fn env(&self) -> CheckEnv {
        CheckEnv {
            probe: self.src.probe.clone(),
            connection: self.src.connection.clone(),
            state: self.state.clone(),
            sink: self.sink.clone(),
            recording: lock(&self.sink).as_ref().map(|s| s.dir().to_path_buf()),
            adapter_gone: self.adapter_gone.clone(),
            waker: self.waker.clone(),
            session: self.session,
            timing: self.timing,
            stop: self.stop.clone(),
        }
    }

    /// Remembers a disconnect or roam for the red line in the check table.
    fn note_break(&self, ts: TimestampMs, text: &str) {
        push_break(&mut lock(&self.state).breaks, ts, text);
    }
}

/// A disconnect and the reconnect that follows it within a few seconds are one break.
fn push_break(breaks: &mut VecDeque<Break>, ts: TimestampMs, text: &str) {
    if breaks
        .back()
        .is_some_and(|b| (ts - b.ts).abs() <= BREAK_MERGE_MS)
    {
        return;
    }
    push_capped(
        breaks,
        Break {
            ts,
            text: text.to_string(),
        },
        MAX_LIST,
    );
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
            radio: RadioInfo::default(),
            seen_ms_ago,
        }
    }

    #[derive(Default)]
    struct Mem {
        known: HashMap<[u8; 6], KnownAp>,
        connected: Option<Bssid>,
    }

    impl Mem {
        fn merge(&mut self, own_ssid: Option<&str>, fresh: &[ApEntry], now: TimestampMs) {
            merge_known_aps(&mut self.known, own_ssid, self.connected, fresh, now);
        }
        fn seen(&self, last: u8) -> Option<TimestampMs> {
            self.known.get(&[0, 0, 0, 0, 0, last]).map(|k| k.seen_at)
        }
        /// `None`: not remembered; `Some(None)`: in the latest scan; `Some(Some(t))`: missed since `t`.
        fn missed(&self, last: u8) -> Option<Option<TimestampMs>> {
            self.known
                .get(&[0, 0, 0, 0, 0, last])
                .map(|k| k.missed_since)
        }
    }

    fn conn(last: u8) -> ConnectionInfo {
        ConnectionInfo {
            ssid: "Corp".into(),
            bssid: Bssid([0, 0, 0, 0, 0, last]),
            ipv4: None,
            rssi_dbm: -50,
            signal_pct: 100,
            channel: 36,
            freq_mhz: 5180,
            band: Band::Ghz5,
            standard: WifiStandard::Wifi6,
            rx_mbps: None,
            tx_mbps: None,
            link_width_mhz: None,
        }
    }

    fn counters(retries: u64, beacon_loss: u64) -> LinkStats {
        LinkStats {
            retries: Some(retries),
            beacon_loss: Some(beacon_loss),
            ..Default::default()
        }
    }

    const MS: i64 = 500;

    #[test]
    fn the_association_counter_follows_the_samples() {
        let mut t = AssocTracker::default();
        assert_eq!(
            t.current(),
            LinkCtx::default(),
            "nothing before the first sample"
        );
        t.on_sample(1_000, Some(&conn(1)), &counters(5, 0));
        assert_eq!(t.current().assoc, Some(1));
        assert_eq!(t.current().ssid, "Corp");
        t.on_sample(1_000 + MS, Some(&conn(1)), &counters(9, 0));
        assert_eq!(t.current().assoc, Some(1), "steady link, counters rising");
        // another AP in the samples, no event: a new association
        t.on_sample(1_000 + 2 * MS, Some(&conn(2)), &counters(0, 0));
        assert_eq!(t.current().assoc, Some(2));
        assert_eq!(t.current().bssid, Some(Bssid([0, 0, 0, 0, 0, 2])));
        // no link in a sample ends it; the next one is a new association, also to the same AP
        t.on_sample(1_000 + 3 * MS, None, &LinkStats::default());
        assert_eq!(t.current(), LinkCtx::default());
        assert_eq!(
            t.ended().assoc,
            Some(2),
            "a disconnect row names what ended"
        );
        t.on_sample(1_000 + 4 * MS, Some(&conn(2)), &counters(0, 0));
        assert_eq!(t.current().assoc, Some(3));
    }

    #[test]
    fn a_roam_event_and_its_sample_are_one_association() {
        let mut t = AssocTracker::default();
        t.on_sample(0, Some(&conn(1)), &counters(0, 0));
        // sample first (it already shows the new AP), event in the same tick or a tick later
        t.on_sample(MS, Some(&conn(2)), &counters(0, 0));
        assert_eq!(
            t.on_event(
                Bssid([0, 0, 0, 0, 0, 2]),
                "",
                Some(Bssid([0, 0, 0, 0, 0, 1]))
            )
            .assoc,
            Some(2)
        );
        t.on_sample(2 * MS, Some(&conn(2)), &counters(1, 0));
        assert_eq!(
            t.on_event(
                Bssid([0, 0, 0, 0, 0, 2]),
                "",
                Some(Bssid([0, 0, 0, 0, 0, 1]))
            )
            .assoc,
            Some(2)
        );
        assert_eq!(t.current().assoc, Some(2));
        assert_eq!(t.n, 2, "nothing was counted twice");
    }

    #[test]
    fn an_event_ahead_of_its_sample_reserves_the_number_the_sample_takes() {
        let mut t = AssocTracker::default();
        t.on_sample(0, Some(&conn(1)), &counters(40, 2));
        // the event is handled first, the sample of this tick still shows the old AP
        t.tick(MS);
        let l = t.on_event(
            Bssid([0, 0, 0, 0, 0, 2]),
            "",
            Some(Bssid([0, 0, 0, 0, 0, 1])),
        );
        assert_eq!(
            (l.assoc, l.bssid, l.ssid.as_str()),
            (Some(2), Some(Bssid([0, 0, 0, 0, 0, 2])), "Corp")
        );
        t.on_sample(MS, Some(&conn(1)), &counters(41, 2));
        assert_eq!(
            t.current().assoc,
            Some(1),
            "this sample still belongs to the old one"
        );
        t.on_sample(2 * MS, Some(&conn(2)), &counters(0, 0));
        assert_eq!(
            t.current().assoc,
            Some(2),
            "the roam row and the samples agree"
        );
        t.on_sample(3 * MS, Some(&conn(3)), &counters(0, 0));
        assert_eq!(t.current().assoc, Some(3), "numbers stay unique");
    }

    #[test]
    fn a_reservation_nobody_takes_up_expires() {
        let mut t = AssocTracker::default();
        t.on_sample(0, Some(&conn(1)), &counters(0, 0));
        t.tick(MS);
        assert_eq!(
            t.on_event(
                Bssid([0, 0, 0, 0, 0, 2]),
                "",
                Some(Bssid([0, 0, 0, 0, 0, 1]))
            )
            .assoc,
            Some(2)
        );
        // the AP shows up long after: its own number, not the stale one
        t.on_sample(MS + ASSOC_RESERVE_MS + 1, Some(&conn(2)), &counters(0, 0));
        assert_eq!(t.current().assoc, Some(3));
    }

    #[test]
    fn a_recording_says_from_when_to_when() {
        let at = |d: i8, h: i8, m: i8, s: i8| crate::localtime::millis_of(2026, 12, d, h, m, s);
        let mut r = RecordingSpan {
            from: at(10, 11, 52, 4),
            to: None,
            dir: "/logs".into(),
        };
        assert_eq!(r.timeframe(), "since 2026-12-10 11:52:04");
        r.to = Some(at(10, 11, 55, 36));
        assert_eq!(r.timeframe(), "from 2026-12-10 11:52:04 to 11:55:36");
        // another day: the end says its date too
        r.to = Some(at(11, 9, 0, 1));
        assert_eq!(
            r.timeframe(),
            "from 2026-12-10 11:52:04 to 2026-12-11 09:00:01"
        );
    }

    const AP1: Bssid = Bssid([0, 0, 0, 0, 0, 1]);
    const AP2: Bssid = Bssid([0, 0, 0, 0, 0, 2]);

    #[test]
    fn a_roam_after_a_link_gap_keeps_the_ssid_it_roamed_away_from() {
        // The samples already miss the link when the roam event is handled (seen on a real
        // adapter: roam rows without SSID), so the running association is gone.
        let gap = || {
            let mut t = AssocTracker::default();
            t.on_sample(0, Some(&conn(1)), &counters(10, 0));
            t.on_sample(MS, None, &LinkStats::default());
            t.tick(2 * MS);
            t
        };
        let l = gap().on_event(AP2, "", Some(AP1));
        assert_eq!(
            (l.assoc, l.bssid, l.ssid.as_str()),
            (Some(2), Some(AP2), "Corp")
        );
        // an SSID the event brings is taken as it is
        assert_eq!(gap().on_event(AP2, "Other", Some(AP1)).ssid, "Other");
        // it is not the association the roam left: nothing to carry
        assert_eq!(gap().on_event(AP2, "", Some(Bssid([0; 6]))).ssid, "");
        // a connect is no roam: after a gap it can be another network
        assert_eq!(gap().on_event(AP2, "", None).ssid, "");
        // and the sample that shows the AP takes the number
        let mut t = gap();
        t.on_event(AP2, "", Some(AP1));
        t.on_sample(3 * MS, Some(&conn(2)), &counters(0, 0));
        assert_eq!(
            (t.current().assoc, t.current().ssid.as_str()),
            (Some(2), "Corp")
        );
    }

    #[test]
    fn other_events_after_a_roam_event_belong_to_the_association_it_promised() {
        let mut t = AssocTracker::default();
        t.on_sample(0, Some(&conn(1)), &counters(10, 0));
        t.tick(MS);
        t.on_event(AP2, "", Some(AP1));
        // the supplicant line of the same roam, before any sample shows the new AP
        let l = t.during();
        assert_eq!(
            (l.assoc, l.bssid, l.ssid.as_str()),
            (Some(2), Some(AP2), "Corp")
        );
        // the sample takes the number; from then on it is the current association
        t.on_sample(2 * MS, Some(&conn(2)), &counters(0, 0));
        assert_eq!(t.during(), t.current());
        assert_eq!(t.during().assoc, Some(2));
        // a promise nobody took up does not claim events for ever
        let mut t = AssocTracker::default();
        t.on_sample(0, Some(&conn(1)), &counters(10, 0));
        t.tick(MS);
        t.on_event(AP2, "", Some(AP1));
        t.tick(MS + ASSOC_RESERVE_MS + 1);
        assert_eq!(t.during().assoc, Some(1));
    }

    #[test]
    fn other_events_after_the_link_vanished_belong_to_what_just_ended_but_not_for_long() {
        let mut t = AssocTracker::default();
        assert_eq!(t.during(), LinkCtx::default(), "nothing seen yet");
        t.on_sample(0, Some(&conn(1)), &counters(10, 0));
        // a beacon-loss event handled in the tick whose sample found no link
        t.on_sample(MS, None, &LinkStats::default());
        let l = t.during();
        assert_eq!(
            (l.assoc, l.bssid, l.ssid.as_str()),
            (Some(1), Some(AP1), "Corp")
        );
        assert_eq!(
            t.current(),
            LinkCtx::default(),
            "the samples are still unassociated"
        );
        // later there is no association to name
        t.tick(MS + ASSOC_RESERVE_MS + 1);
        assert_eq!(t.during(), LinkCtx::default());
        // a disconnect still names what ended, however late
        assert_eq!(t.ended().assoc, Some(1));
    }

    #[test]
    fn falling_station_counters_start_an_association_unless_it_is_just_starting() {
        let mut t = AssocTracker::default();
        t.on_sample(0, Some(&conn(1)), &counters(300, 4));
        // same AP, counters fell: the kernel started a new association
        t.on_sample(10_000, Some(&conn(1)), &counters(2, 0));
        assert_eq!(t.current().assoc, Some(2));
        // the other counter falling a tick later belongs to the same one
        t.on_sample(10_000 + MS, Some(&conn(1)), &counters(3, 0));
        t.on_sample(10_000 + 2 * MS, Some(&conn(1)), &counters(0, 0));
        assert_eq!(t.current().assoc, Some(2));
        // later it counts again
        t.on_sample(20_000, Some(&conn(1)), &counters(9, 3));
        t.on_sample(20_000 + MS, Some(&conn(1)), &counters(1, 3));
        assert_eq!(t.current().assoc, Some(3));
    }

    #[test]
    fn a_connection_that_could_not_be_read_ends_nothing() {
        let mut t = AssocTracker::default();
        t.on_sample(0, Some(&conn(1)), &counters(0, 0));
        t.tick(MS); // read error: no on_sample
        t.on_sample(2 * MS, Some(&conn(1)), &counters(1, 0));
        assert_eq!(t.current().assoc, Some(1));
    }

    #[test]
    fn another_adapter_forgets_the_link_but_not_the_numbers() {
        let mut t = AssocTracker::default();
        t.on_sample(0, Some(&conn(1)), &counters(0, 0));
        t.forget();
        assert_eq!(t.current(), LinkCtx::default());
        t.on_sample(MS, Some(&conn(1)), &counters(0, 0));
        assert_eq!(t.current().assoc, Some(2));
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
    fn a_check_that_outlived_its_recording_writes_nothing_into_the_next_one() {
        let base = std::env::temp_dir().join(format!("wabbit_late_rows_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let csv_files = |dir: &Path| -> usize {
            std::fs::read_dir(dir)
                .map(|d| d.filter_map(|e| e.ok()).count())
                .unwrap_or(0)
        };
        let first = CsvSink::new(&base, DEFAULT_MAX_BYTES).unwrap();
        let dir_a = first.dir().to_path_buf();
        let sink: SharedSink = Arc::new(Mutex::new(Some(first)));
        let state = Mutex::new(UiState::default());
        let row: Vec<String> = vec!["1".into()];
        // in the recording it started in, a check's row is written
        append_row_in(
            &sink,
            &state,
            Some(&dir_a),
            "active_dns",
            H_ACTIVE_DNS,
            &row,
        );
        assert_eq!(csv_files(&dir_a), 1);
        // Stop, then Start while the check still runs: the new recording has another folder
        let second = CsvSink::new(&base, DEFAULT_MAX_BYTES).unwrap();
        let dir_b = second.dir().to_path_buf();
        assert_ne!(dir_a, dir_b);
        *lock(&sink) = Some(second);
        append_row_in(
            &sink,
            &state,
            Some(&dir_a),
            "active_dns",
            H_ACTIVE_DNS,
            &row,
        );
        assert_eq!(
            csv_files(&dir_b),
            0,
            "the late row must not land in the new recording"
        );
        assert_eq!(csv_files(&dir_a), 1);
        assert_eq!(lock(&state).csv_error, None);
        // a check of the new recording, and one that started with recording off, write there
        append_row_in(
            &sink,
            &state,
            Some(&dir_b),
            "active_dns",
            H_ACTIVE_DNS,
            &row,
        );
        assert_eq!(csv_files(&dir_b), 1);
        append_row_in(&sink, &state, None, "active_probes", H_ACTIVE_PROBES, &row);
        assert_eq!(csv_files(&dir_b), 2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn requests_of_the_ui_are_taken_with_the_settings_and_stay_without_an_adapter() {
        let settings = Mutex::new(Settings {
            adapter_id: Some("wlan0".into()),
            check_now: true,
            scan_now: true,
            try_again: true,
            tcp_helper_request: Some(true),
            ..Settings::default()
        });
        let round = take_requests(&settings);
        assert!(round.check_now && round.scan_now && round.try_again);
        assert_eq!(round.tcp_helper_request, Some(true));
        {
            let left = lock(&settings);
            assert!(!left.check_now && !left.scan_now && !left.try_again);
            assert_eq!(left.tcp_helper_request, None);
        }
        // a request made after that is for the next round
        lock(&settings).check_now = true;
        lock(&settings).scan_now = true;
        lock(&settings).try_again = true;
        let round = take_requests(&settings);
        assert!(round.check_now && round.scan_now && round.try_again);
        let round = take_requests(&settings);
        assert!(!round.check_now && !round.scan_now && !round.try_again);
        // nothing to run them on: they wait for an adapter
        let settings = Mutex::new(Settings {
            adapter_id: None,
            check_now: true,
            scan_now: true,
            try_again: true,
            tcp_helper_request: Some(false),
            ..Settings::default()
        });
        let round = take_requests(&settings);
        assert!(round.check_now && round.scan_now && round.try_again);
        let left = lock(&settings);
        assert!(left.check_now && left.scan_now && left.try_again);
        assert_eq!(left.tcp_helper_request, Some(false));
    }

    #[test]
    fn the_next_good_write_of_the_same_table_clears_its_error_message() {
        let dir = std::env::temp_dir().join(format!("wabbit_csv_error_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sink: SharedSink = Arc::new(Mutex::new(Some(
            CsvSink::new(&dir, DEFAULT_MAX_BYTES).unwrap(),
        )));
        let state = Mutex::new(UiState::default());
        lock(&state).csv_error = Some("active_dns: disk full".into());
        // another table writing fine says nothing about this one
        let row: Vec<String> = vec!["1".into()];
        append_row(&sink, &state, "active_probes", H_ACTIVE_PROBES, &row);
        assert_eq!(
            lock(&state).csv_error.as_deref(),
            Some("active_dns: disk full")
        );
        // the table that failed writes again: the message goes
        append_row(&sink, &state, "active_dns", H_ACTIVE_DNS, &row);
        assert_eq!(lock(&state).csv_error, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_disconnect_and_its_reconnect_are_one_break_a_later_roam_is_another() {
        let mut b = VecDeque::new();
        push_break(&mut b, 100_000, "Disconnected");
        push_break(&mut b, 102_500, "Roamed"); // 2.5 s later: the same break
        assert_eq!(b.len(), 1);
        assert_eq!((b[0].ts, b[0].text.as_str()), (100_000, "Disconnected"));
        push_break(&mut b, 140_000, "Roamed");
        assert_eq!(
            b.iter().map(|x| x.ts).collect::<Vec<_>>(),
            [100_000, 140_000]
        );
    }

    #[test]
    fn aps_stay_present_until_the_next_scan_however_long_that_takes() {
        let mut m = Mem::default();
        let scan = [
            ap(1, Some("Corp"), -50, Some(400)),
            ap(2, Some("Corp"), -60, Some(2_000)),
            ap(9, Some("Other"), -40, Some(0)),
        ];
        m.merge(Some("Corp"), &scan, 100_000);
        // every network is remembered, with the time the OS last saw it
        assert_eq!(
            (m.seen(1), m.seen(2), m.seen(9)),
            (Some(99_600), Some(98_000), Some(100_000))
        );
        // the scan has finished: all of them were in it
        m.merge(Some("Corp"), &[], 104_000);
        assert_eq!(
            (m.missed(1), m.missed(2), m.missed(9)),
            (Some(None), Some(None), Some(None))
        );
        // The kernel cache expired everything (no scan for 30 s, or for hours): nothing is judged.
        for now in [140_000, 3_600_000, 86_400_000] {
            m.merge(Some("Corp"), &[], now);
            assert_eq!(
                (m.missed(1), m.missed(2), m.missed(9)),
                (Some(None), Some(None), Some(None)),
                "at {now}"
            );
        }
        assert_eq!(m.seen(9), Some(100_000));
    }

    #[test]
    fn the_first_finished_scan_without_an_ap_starts_its_timer_and_a_stale_entry_does_not_end_it() {
        let mut m = Mem::default();
        m.merge(
            Some("Corp"),
            &[
                ap(1, Some("Corp"), -50, Some(0)),
                ap(2, Some("Corp"), -60, Some(0)),
                ap(9, Some("Other"), -40, Some(0)),
            ],
            0,
        );
        m.merge(Some("Corp"), &[], 10_000);
        // a scan at 60 s that sees only AP 1 – while it is still running nothing is judged
        let later = [ap(1, Some("Corp"), -52, Some(0))];
        m.merge(Some("Corp"), &later, 60_000);
        assert_eq!((m.missed(2), m.missed(9)), (Some(None), Some(None)));
        // 3 s after the last sighting the scan counts as finished: 2 and 9 missed it, at 60 s
        m.merge(Some("Corp"), &[], 63_000);
        assert_eq!(m.missed(1), Some(None));
        assert_eq!(
            (m.missed(2), m.missed(9)),
            (Some(Some(60_000)), Some(Some(60_000)))
        );
        // the kernel still lists AP 9 with its old sighting: that is no new sighting, the timer stays
        let old9 = [ap(9, Some("Other"), -40, Some(70_000))];
        m.merge(Some("Corp"), &old9, 70_000);
        assert_eq!(m.missed(9), Some(Some(60_000)));
        // retention counts from the scan without it: 10 min for another network, 30 for ours
        m.merge(Some("Corp"), &later, 60_000 + OTHER_AP_KEEP_MS);
        assert!(
            m.missed(9).is_some(),
            "exactly at the limit it is still listed"
        );
        m.merge(Some("Corp"), &later, 60_000 + OTHER_AP_KEEP_MS + 1);
        assert_eq!((m.missed(9), m.missed(2)), (None, Some(Some(60_000))));
        m.merge(Some("Corp"), &later, 60_000 + OWN_AP_KEEP_MS);
        assert!(
            m.missed(2).is_some(),
            "exactly at the limit it is still listed"
        );
        m.merge(Some("Corp"), &later, 60_000 + OWN_AP_KEEP_MS + 1);
        assert_eq!(m.missed(2), None);
    }

    #[test]
    fn a_later_scan_with_the_ap_in_it_makes_it_present_again() {
        let mut m = Mem::default();
        let a = ap(1, Some("Corp"), -50, Some(0));
        let b = ap(2, Some("Corp"), -60, Some(0));
        m.merge(Some("Corp"), &[a.clone(), b.clone()], 0);
        m.merge(Some("Corp"), std::slice::from_ref(&a), 60_000);
        m.merge(Some("Corp"), &[], 64_000);
        assert_eq!(m.missed(2), Some(Some(60_000)));
        // it comes back
        let b2 = ap(2, Some("Corp"), -58, Some(100));
        m.merge(Some("Corp"), &[a, b2], 120_000);
        assert_eq!(m.missed(2), Some(None));
        assert_eq!(m.seen(2), Some(119_900));
        assert_eq!(m.known[&[0, 0, 0, 0, 0, 2]].ap.rssi_dbm, -58);
    }

    #[test]
    fn nothing_is_judged_while_a_scan_is_still_reaching_its_channels() {
        let mut m = Mem::default();
        m.merge(
            Some("Corp"),
            &[
                ap(1, Some("Corp"), -50, Some(0)),
                ap(2, Some("Corp"), -60, Some(0)),
            ],
            0,
        );
        // a new scan has reached AP 1 and is going on; AP 2 is sighted 1.5 s later
        m.merge(Some("Corp"), &[ap(1, Some("Corp"), -50, Some(500))], 60_500);
        assert_eq!(m.missed(2), Some(None));
        m.merge(Some("Corp"), &[ap(2, Some("Corp"), -60, Some(0))], 62_000);
        m.merge(Some("Corp"), &[], 66_000);
        assert_eq!((m.missed(1), m.missed(2)), (Some(None), Some(None)));
    }

    #[test]
    fn the_connected_ap_is_never_missed_and_its_beacons_are_no_scan() {
        let mut m = Mem {
            connected: Some(Bssid([0, 0, 0, 0, 0, 1])),
            ..Default::default()
        };
        m.merge(
            Some("Corp"),
            &[
                ap(1, Some("Corp"), -50, Some(0)),
                ap(2, Some("Corp"), -60, Some(0)),
            ],
            0,
        );
        // minutes later: only the connected AP is in the cache (its beacons keep it fresh)
        for now in [60_000, 120_000, 180_000] {
            m.merge(Some("Corp"), &[ap(1, Some("Corp"), -50, Some(0))], now);
        }
        assert_eq!((m.missed(1), m.missed(2)), (Some(None), Some(None)));
        // the latest scan was at 0, not at 180 s
        assert_eq!(last_scan_at(m.known.values(), m.connected), Some(0));
        // after a roam to AP 2 the other one is the alternative
        m.connected = Some(Bssid([0, 0, 0, 0, 0, 2]));
        assert_eq!(last_scan_at(m.known.values(), m.connected), Some(180_000));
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
    fn a_backend_without_ages_gives_complete_scans() {
        let mut m = Mem::default();
        m.merge(
            Some("Corp"),
            &[
                ap(1, Some("Corp"), -50, None),
                ap(2, Some("Corp"), -60, None),
            ],
            5_000,
        );
        assert_eq!(m.seen(1), Some(5_000));
        assert_eq!((m.missed(1), m.missed(2)), (Some(None), Some(None)));
        // the next list lacks AP 2: that scan had no AP 2
        m.merge(Some("Corp"), &[ap(1, Some("Corp"), -50, None)], 7_000);
        assert_eq!((m.missed(1), m.missed(2)), (Some(None), Some(Some(7_000))));
        // an empty list is no scan
        m.merge(Some("Corp"), &[], 9_000);
        assert_eq!(m.missed(1), Some(None));
    }

    #[test]
    fn the_network_we_were_on_keeps_its_longer_retention_through_a_disconnect() {
        let mut m = Mem::default();
        m.merge(Some("Corp"), &[ap(1, Some("Corp"), -50, Some(0))], 0);
        m.merge(Some("Corp"), &[ap(7, Some("Home"), -40, Some(0))], 60_000);
        m.merge(Some("Corp"), &[], 64_000);
        assert_eq!(m.missed(1), Some(Some(60_000)));
        // disconnected: the caller keeps passing the SSID we were on
        m.merge(Some("Corp"), &[], 60_000 + OTHER_AP_KEEP_MS + 5);
        assert!(m.missed(1).is_some());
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
            shown: None,
            shown_at_ms: 0,
            tries: 0,
        };
        let dns = |id, run, ts| DnsCheckRecord {
            id,
            run,
            ts,
            bssid: b,
            trigger: ProbeTrigger::Start,
            domain: "example.org".into(),
            state: DnsCheckState::Pending,
            lines: Vec::new(),
            note: None,
            skipped: Vec::new(),
            tries: 0,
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
    fn hidden_ssid_aps_are_remembered_like_the_others() {
        let mut m = Mem::default();
        m.merge(
            Some("Corp"),
            &[ap(1, None, -50, Some(0)), ap(2, Some("Corp"), -60, Some(0))],
            1_000,
        );
        assert_eq!((m.seen(1), m.seen(2)), (Some(1_000), Some(1_000)));
        // a hidden network is not "ours" – it gets the shorter retention
        m.merge(Some("Corp"), &[ap(2, Some("Corp"), -60, Some(0))], 61_000);
        m.merge(Some("Corp"), &[], 65_000);
        assert_eq!(m.missed(1), Some(Some(61_000)));
        m.merge(Some("Corp"), &[], 61_000 + OTHER_AP_KEEP_MS + 1);
        assert_eq!((m.missed(1), m.missed(2)), (None, Some(None)));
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

    fn b(last: u8) -> Bssid {
        Bssid([0, 0, 0, 0, 0, last])
    }

    #[test]
    fn every_number_given_out_is_started_once_and_says_how() {
        let mut t = AssocTracker::default();
        t.on_sample(0, Some(&conn(1)), &counters(0, 0));
        // the samples show another AP, no event: a roam from the one before
        t.on_sample(MS, Some(&conn(2)), &counters(0, 0));
        // the same AP again with falling counters: the kernel started a new association
        t.on_sample(10_000, Some(&conn(2)), &counters(9, 0));
        t.on_sample(10_000 + MS, Some(&conn(2)), &counters(0, 0));
        // the link is gone, then an AP: a connect
        t.on_sample(20_000, None, &LinkStats::default());
        t.on_sample(21_000, Some(&conn(3)), &counters(0, 0));
        let v: Vec<_> = t
            .take_started()
            .into_iter()
            .map(|s| (s.n, s.bssid, s.how, s.from, s.ts))
            .collect();
        assert_eq!(
            v,
            [
                (1, b(1), How::Connect, None, 0),
                (2, b(2), How::Roam, Some(b(1)), MS),
                (3, b(2), How::Reassoc, None, 10_000 + MS),
                (4, b(3), How::Connect, None, 21_000),
            ]
        );
        assert!(t.take_started().is_empty(), "taken once");
    }

    #[test]
    fn an_event_and_its_sample_start_one_association_whichever_comes_first() {
        // event first: the number is promised, the sample takes it
        let mut t = AssocTracker::default();
        t.on_sample(0, Some(&conn(1)), &counters(0, 0));
        t.take_started();
        t.on_event(b(2), "", Some(b(1)));
        t.on_sample(MS, Some(&conn(2)), &counters(0, 0));
        let v = t.take_started();
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].n, v[0].how, v[0].from), (2, How::Roam, Some(b(1))));
        assert_eq!(v[0].ssid, "Corp", "a roam stays in its network");
        // sample first: the event finds the association already there
        let mut t = AssocTracker::default();
        t.on_sample(0, Some(&conn(1)), &counters(0, 0));
        t.take_started();
        t.on_sample(MS, Some(&conn(2)), &counters(0, 0));
        t.on_event(b(2), "", Some(b(1)));
        let v = t.take_started();
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].n, v[0].how), (2, How::Roam));
        // a connect event is a connect
        let mut t = AssocTracker::default();
        t.on_event(b(5), "Guest", None);
        let v = t.take_started();
        assert_eq!(
            (v[0].how, v[0].from, v[0].ssid.as_str()),
            (How::Connect, None, "Guest")
        );
    }

    #[test]
    fn the_row_of_an_association_puts_the_beacon_and_the_negotiation_side_by_side() {
        let s = Started {
            n: 4,
            ssid: "Corp".into(),
            bssid: b(2),
            ts: 1_700_000_000_000,
            how: How::Roam,
            from: Some(b(1)),
        };
        let facts = AssocFacts {
            akm: Some("FT-PSK".into()),
            cipher: Some("CCMP-128".into()),
            pmf: Some(true),
            ft: Some(true),
        };
        let mut a = ap(2, Some("Corp"), -50, None);
        a.caps = NetworkCapabilities {
            k: Feature::Supported,
            v: Feature::NotSupported,
            r: Feature::Supported,
            mdid: Some(0x0a1b),
            ..NetworkCapabilities::default()
        };
        a.radio = RadioInfo {
            span: crate::channel_plan::span(Band::Ghz5, 36, 80, None, &[]),
            rsn: Some(RsnInfo {
                akms: vec!["PSK".into(), "FT-PSK".into()],
                pairwise: vec!["CCMP-128".into()],
                mfpc: true,
                mfpr: false,
            }),
            ..RadioInfo::default()
        };
        let cells = associations_cells(&s, 1_699_999_000_000, &facts, Some(&a));
        let header: Vec<&str> = H_ASSOCIATIONS.split(',').collect();
        assert_eq!(cells.len(), header.len(), "one cell per column");
        let get = |name: &str| cells[header.iter().position(|h| *h == name).unwrap()].as_str();
        for (col, want) in [
            ("ts_ms", "1700000000000"),
            ("session", "1699999000000"),
            ("assoc", "4"),
            ("bssid", "00:00:00:00:00:02"),
            ("how", "roam"),
            ("from_bssid", "00:00:00:00:00:01"),
            ("ap_akm", "PSK+FT-PSK"),
            ("ap_pmf", "capable"),
            ("akm", "FT-PSK"),
            ("cipher", "CCMP-128"),
            ("pmf", "true"),
            ("ft", "true"),
            ("mdid", "0a1b"),
            ("ap_k", "true"),
            ("ap_v", "false"),
            ("ap_r", "true"),
            ("ap_width_mhz", "80"),
        ] {
            assert_eq!(get(col), want, "{col}");
        }
    }

    #[test]
    fn what_is_not_known_stays_an_empty_cell_and_none_is_only_said_for_read_ies() {
        let s = Started {
            n: 1,
            ssid: String::new(),
            bssid: b(1),
            ts: 5,
            how: How::Connect,
            from: None,
        };
        let header: Vec<&str> = H_ASSOCIATIONS.split(',').collect();
        let get = |cells: &[String], name: &str| {
            cells[header.iter().position(|h| *h == name).unwrap()].clone()
        };
        // AP not in any scan, platform says nothing: everything after `how` is empty
        let c = associations_cells(&s, 1, &AssocFacts::default(), None);
        assert_eq!(get(&c, "how"), "connect");
        for col in &header[6..] {
            assert_eq!(get(&c, col), "", "{col}");
        }
        // IEs were read (k is decided from them) but there is no RSN element: `none`
        let mut open = ap(1, Some("Guest"), -50, None);
        open.caps.k = Feature::NotSupported;
        let c = associations_cells(&s, 1, &AssocFacts::default(), Some(&open));
        assert_eq!(
            (get(&c, "ap_akm").as_str(), get(&c, "ap_pmf").as_str()),
            ("none", "")
        );
        // an AP the OS gave no IEs for (k not measurable): nothing, not `none`
        let c = associations_cells(&s, 1, &AssocFacts::default(), Some(&ap(1, None, -50, None)));
        assert_eq!(get(&c, "ap_akm"), "");
        // a false is a measurement, not an empty cell
        let c = associations_cells(
            &s,
            1,
            &AssocFacts {
                ft: Some(false),
                pmf: Some(false),
                ..AssocFacts::default()
            },
            None,
        );
        assert_eq!(
            (get(&c, "ft").as_str(), get(&c, "pmf").as_str()),
            ("false", "false")
        );
    }

    fn counts(at: Instant, bytes: (u64, u64), packets: Option<(u64, u64)>) -> Counts {
        Counts {
            at,
            rx_bytes: bytes.0,
            tx_bytes: bytes.1,
            rx_packets: packets.map(|p| p.0),
            tx_packets: packets.map(|p| p.1),
        }
    }

    #[test]
    fn the_rates_are_the_difference_of_two_readings_per_second() {
        let t0 = Instant::now();
        let a = counts(t0, (1_000_000, 500_000), Some((1_000, 800)));
        let b = counts(
            t0 + Duration::from_millis(500),
            (1_250_000, 525_000),
            Some((1_300, 850)),
        );
        let r = rate_between(&a, &b, 42).unwrap();
        assert_eq!(r.ts, 42);
        assert_eq!(r.rx_bps, 250_000.0 * 8.0 * 2.0); // 4 Mbit/s
        assert_eq!(r.tx_bps, 25_000.0 * 8.0 * 2.0);
        assert_eq!(r.rx_pps, Some(600.0));
        assert_eq!(r.tx_pps, Some(100.0));
    }

    #[test]
    fn without_a_packet_counter_the_bytes_still_give_a_rate() {
        let t0 = Instant::now();
        let a = counts(t0, (0, 0), None);
        let b = counts(t0 + Duration::from_secs(1), (125_000, 0), None);
        let r = rate_between(&a, &b, 1).unwrap();
        assert_eq!(r.rx_bps, 1_000_000.0);
        assert_eq!((r.rx_pps, r.tx_pps), (None, None));
        // one reading with packets, the other without: no packet rate, no guess
        let c = counts(t0 + Duration::from_secs(2), (250_000, 0), Some((10, 10)));
        assert_eq!(rate_between(&b, &c, 2).unwrap().rx_pps, None);
    }

    #[test]
    fn no_time_between_two_readings_gives_no_rate_and_a_counter_that_went_back_gives_zero() {
        let t0 = Instant::now();
        let a = counts(t0, (100, 100), Some((10, 10)));
        assert!(rate_between(&a, &a, 1).is_none());
        let b = counts(t0 + Duration::from_secs(1), (50, 100), Some((5, 10)));
        let r = rate_between(&a, &b, 1).unwrap();
        assert_eq!((r.rx_bps, r.rx_pps), (0.0, Some(0.0)));
    }

    #[test]
    fn readings_need_the_byte_counters() {
        let t = Instant::now();
        assert!(Counts::of(&LinkStats::default(), t).is_none());
        let s = LinkStats {
            rx_bytes: Some(1),
            tx_bytes: Some(2),
            rx_packets: Some(3),
            ..Default::default()
        };
        let c = Counts::of(&s, t).unwrap();
        assert_eq!((c.rx_packets, c.tx_packets), (Some(3), None));
    }

    fn faults(at: Instant, retries: Option<u64>, errs: (u64, u64), drops: (u64, u64)) -> Faults {
        Faults::of(
            &LinkStats {
                retries,
                beacon_loss: retries.map(|r| r / 10),
                rx_errors: Some(errs.0),
                tx_errors: Some(errs.1),
                rx_dropped: Some(drops.0),
                tx_dropped: Some(drops.1),
                ..Default::default()
            },
            at,
        )
    }

    #[test]
    fn the_fault_rates_are_counts_per_second_with_receive_and_transmit_together() {
        let t0 = Instant::now();
        let a = faults(t0, Some(100), (1, 2), (10, 20));
        let b = faults(t0 + Duration::from_millis(500), Some(150), (2, 4), (10, 21));
        let r = fault_rates_between(&a, &b, 7).unwrap();
        assert_eq!(r.ts, 7);
        assert_eq!(r.retries, Some(100.0)); // 50 in half a second
        assert_eq!(r.beacon_loss, Some(10.0)); // 15 − 10 = 5
        assert_eq!(r.errors, Some(6.0)); // 3 + 6 − (1 + 2) = 3 in 0.5 s
        assert_eq!(r.drops, Some(2.0)); // 1 in 0.5 s
    }

    /// The window of the Errors graph, fed with one reading per 500 ms tick.
    fn fed(ticks: &[(u64, Option<u64>, u64)]) -> Vec<Option<FaultRate>> {
        // (ms since start, retries, drops of receive; transmit stays 0)
        let t0 = Instant::now();
        let mut w = FaultWindow::default();
        ticks
            .iter()
            .map(|&(ms, retries, drops)| {
                let f = faults(t0 + Duration::from_millis(ms), retries, (0, 0), (drops, 0));
                w.push(f, i64::try_from(ms).unwrap())
            })
            .collect()
    }

    #[test]
    fn one_event_is_one_per_second_on_two_neighbouring_ticks_not_two_per_second_on_one() {
        // a single dropped packet between 0.5 s and 1.0 s
        let r = fed(&[
            (0, Some(0), 0),
            (500, Some(0), 0),
            (1000, Some(0), 1),
            (1500, Some(0), 1),
            (2000, Some(0), 1),
        ]);
        let drops: Vec<Option<f64>> = r.iter().map(|r| r.as_ref().and_then(|r| r.drops)).collect();
        // the first tick has nothing to compare with; the first half second is a shorter window
        assert_eq!(
            drops,
            vec![None, Some(0.0), Some(1.0), Some(1.0), Some(0.0)]
        );
        // a driver that updates its counters only every second: 2 events per 2 ticks are a steady
        // 2 per second, not 0, 4, 0, 4
        let r = fed(&[
            (0, Some(0), 0),
            (500, Some(0), 0),
            (1000, Some(0), 2),
            (1500, Some(0), 2),
            (2000, Some(0), 4),
            (2500, Some(0), 4),
            (3000, Some(0), 6),
        ]);
        let drops: Vec<f64> = r[2..]
            .iter()
            .map(|r| r.as_ref().unwrap().drops.unwrap())
            .collect();
        assert_eq!(drops, vec![2.0, 2.0, 2.0, 2.0, 2.0]);
    }

    #[test]
    fn the_first_second_and_slow_ticks_use_the_readings_there_are() {
        // 0.5 s of history: the rate over those 0.5 s
        let r = fed(&[(0, Some(0), 0), (500, Some(10), 0)]);
        assert_eq!(r[1].as_ref().unwrap().retries, Some(20.0));
        // ticks two seconds apart: each rate is over the two seconds between them
        let r = fed(&[(0, Some(0), 0), (2000, Some(10), 0), (4000, Some(50), 0)]);
        assert_eq!(r[1].as_ref().unwrap().retries, Some(5.0));
        assert_eq!(r[2].as_ref().unwrap().retries, Some(20.0));
    }

    #[test]
    fn a_counter_that_restarted_inside_the_window_gives_no_value_even_after_it_climbed_back() {
        // Linux: the retries start again at the association; here they pass the old value within
        // the second – a plain difference would say 1000 in a second
        let r = fed(&[
            (0, Some(5_000), 0),
            (500, Some(12), 0),
            (1000, Some(6_000), 0),
            (1500, Some(6_100), 0),
            (2000, Some(6_200), 0),
        ]);
        assert_eq!(
            r[2].as_ref().unwrap().retries,
            None,
            "the restart is in the window"
        );
        // 0.5 s to 1.5 s starts after the restart: its increase is real
        assert_eq!(r[3].as_ref().unwrap().retries, Some(6_088.0));
        // 1.0 s to 2.0 s is clean again
        assert_eq!(r[4].as_ref().unwrap().retries, Some(200.0));
    }

    #[test]
    fn a_new_interface_starts_the_window_again() {
        let t0 = Instant::now();
        let mut w = FaultWindow::default();
        assert!(w.push(faults(t0, Some(0), (0, 0), (0, 0)), 0).is_none());
        assert!(
            w.push(
                faults(t0 + Duration::from_millis(500), Some(5), (0, 0), (0, 0)),
                1
            )
            .is_some()
        );
        w.clear();
        assert!(
            w.push(
                faults(t0 + Duration::from_millis(1000), Some(9), (0, 0), (0, 0)),
                2
            )
            .is_none(),
            "one reading alone has no rate"
        );
    }

    #[test]
    fn a_counter_that_went_back_gives_no_value_not_zero() {
        // Linux: retries start again at every association
        let t0 = Instant::now();
        let a = faults(t0, Some(5_000), (0, 0), (0, 0));
        let b = faults(t0 + Duration::from_secs(1), Some(12), (0, 0), (0, 0));
        let r = fault_rates_between(&a, &b, 1).unwrap();
        assert_eq!(r.retries, None);
        assert_eq!(r.beacon_loss, None);
        // the interface counters did not go back: they still give their 0
        assert_eq!((r.errors, r.drops), (Some(0.0), Some(0.0)));
    }

    #[test]
    fn missing_counters_stay_missing_and_one_half_of_a_pair_is_not_enough() {
        let t0 = Instant::now();
        // Windows: no retries, no beacon loss
        let a = faults(t0, None, (0, 0), (0, 0));
        let b = faults(t0 + Duration::from_secs(1), None, (3, 0), (0, 0));
        let r = fault_rates_between(&a, &b, 1).unwrap();
        assert_eq!((r.retries, r.beacon_loss), (None, None));
        assert_eq!(r.errors, Some(3.0));
        // Android: nothing at all
        let none = Faults::of(&LinkStats::default(), t0 + Duration::from_secs(2));
        assert!(fault_rates_between(&b, &none, 2).is_none());
        // only the receive side of the errors
        let half = Faults::of(
            &LinkStats {
                rx_errors: Some(4),
                ..Default::default()
            },
            t0 + Duration::from_secs(3),
        );
        assert!(!half.any());
        // no time between two readings: no rate
        assert!(fault_rates_between(&a, &a, 1).is_none());
    }

    #[test]
    fn a_tcp_sample_keeps_what_the_platform_measured() {
        let p = PerformanceSample {
            tcp_rtt_ms: Some(23.5),
            tcp_retrans_pct: None,
            tcp_active: Some(4),
            tcp_note: Some("ignored".into()),
        };
        let s = TcpSample::of(&p, 9);
        assert_eq!(
            s,
            TcpSample {
                ts: 9,
                rtt_ms: Some(23.5),
                retrans_pct: None,
                connections: Some(4)
            }
        );
        let none = TcpSample::of(&PerformanceSample::default(), 10);
        assert_eq!(
            (none.rtt_ms, none.retrans_pct, none.connections),
            (None, None, None)
        );
    }

    #[test]
    fn the_log_line_of_an_anomaly_is_english() {
        let a = Anomaly {
            ts: 1,
            metric: "roam_duration_ms",
            value: 900.0,
            baseline: 80.0,
            text: "Roam took 900 ms (median 80 ms)".into(),
        };
        assert_eq!(anomaly_line(&a), "Anomaly: Roam took 900 ms (median 80 ms)");
    }

    #[test]
    fn the_cells_of_a_reason_a_baseline_and_the_flags_of_a_roam() {
        let r = |domain, value| Some(ReasonCode { domain, value });
        assert_eq!(
            reason_cells(r(ReasonDomain::Ieee80211, 15)),
            ["Ieee80211", "15"]
        );
        assert_eq!(
            reason_cells(r(ReasonDomain::WindowsWlan, 0)),
            ["WindowsWlan", "0"],
            "a reason code of 0 is a value, not a blank"
        );
        assert_eq!(reason_cells(None), ["", ""]);
        // medians of whole numbers can end in .5: rounded
        assert_eq!(baseline_cell(Some(80.0)), "80");
        assert_eq!(baseline_cell(Some(-59.5)), "-60");
        assert_eq!(baseline_cell(Some(84.4)), "84");
        assert_eq!(baseline_cell(None), "");
        let an = |metric| Anomaly {
            ts: 0,
            metric,
            value: 0.0,
            baseline: 0.0,
            text: String::new(),
        };
        assert_eq!(anomaly_cell(&[]), "");
        assert_eq!(anomaly_cell(&[an("rssi_dbm")]), "rssi_dbm");
        assert_eq!(
            anomaly_cell(&[an("roam_duration_ms"), an("rssi_dbm")]),
            "roam_duration_ms+rssi_dbm"
        );
    }
}
