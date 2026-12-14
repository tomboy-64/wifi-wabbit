//! Shared by the CSV tests: read a recorded table by column *name*, never by position.

#![allow(dead_code)] // every test file uses a part of it

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::dns_probe::{DnsCheck, DnsOptions, DnsReply, Rcode, ServerCheck};
use wifi_wabbit_core::models::{NetworkDetails, ProbeOutcome};
use wifi_wabbit_core::monitor::{Monitor, Timing};
use wifi_wabbit_core::traits::{ActiveProbe, BResult, ConnectionMonitor, Sources};

pub type Row = HashMap<String, String>;

pub fn wait_for<T>(timeout: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let t0 = Instant::now();
    while t0.elapsed() < timeout {
        if let Some(v) = f() {
            return Some(v);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Minimal RFC 4180 reader: quoted fields, doubled quotes, LF line ends.
fn parse(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field) = (Vec::new(), Vec::new(), String::new());
    let (mut quoted, mut chars) = (false, text.chars().peekable());
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => quoted = false,
            (true, _) => field.push(c),
            (false, '"') => quoted = true,
            (false, ',') => row.push(std::mem::take(&mut field)),
            (false, '\n') => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            (false, _) => field.push(c),
        }
    }
    rows
}

/// Every file of the log directory: each recording has a folder of its own in it.
pub fn csv_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut v = Vec::new();
    for p in std::fs::read_dir(dir)
        .map(|d| {
            d.filter_map(Result::ok)
                .map(|e| e.path())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
    {
        if p.is_dir() {
            v.extend(
                std::fs::read_dir(&p)
                    .map(|d| {
                        d.filter_map(Result::ok)
                            .map(|e| e.path())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
            );
        } else {
            v.push(p);
        }
    }
    v
}

/// All rows of all files `*_<table>.csv` in `dir` (oldest file first), each by column name.
/// Returns the header of the first file as well. Only complete lines are read, so a file that
/// is being written to can be read at any time. Every row must have as many fields as its header.
pub fn read_table(dir: &Path, table: &str) -> (Vec<String>, Vec<Row>) {
    let mut files = csv_files(dir);
    files.retain(|p| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(&format!("_{table}.csv")))
    });
    files.sort();
    let (mut first_header, mut out) = (Vec::new(), Vec::new());
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        let complete = &text[..text.rfind('\n').map_or(0, |i| i + 1)];
        let mut rows = parse(complete).into_iter();
        let Some(header) = rows.next() else { continue };
        for r in rows {
            assert_eq!(r.len(), header.len(), "{}: {r:?}", f.display());
            out.push(header.iter().cloned().zip(r).collect());
        }
        if first_header.is_empty() {
            first_header = header;
        }
    }
    (first_header, out)
}

// ── a probe that answers as told, for the series after a connect ─────────────────────────────

pub const DNS1: &str = "10.20.0.53";
pub const DNS2: &str = "10.20.0.54";

pub fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// A usable (NXDOMAIN) answer of the uncached name after `ms`.
pub fn answer(ms: f32) -> DnsReply {
    DnsReply::Answer {
        rtt_ms: ms,
        rcode: Rcode::NxDomain,
        answers: 0,
    }
}

pub fn ok204() -> ProbeOutcome {
    ProbeOutcome::Ok {
        rtt_ms: 20,
        status: 204,
    }
}

pub fn code(status: u16) -> ProbeOutcome {
    ProbeOutcome::Response { status, rtt_ms: 30 }
}

pub fn timeout() -> ProbeOutcome {
    ProbeOutcome::Timeout { after_ms: 1000 }
}

/// Plays the given HTTP outcomes and DNS replies in order; the last of each list repeats.
/// Remembers what it was asked.
pub struct Scripted {
    http: Mutex<VecDeque<ProbeOutcome>>,
    /// How long the n-th HTTP call takes before it answers (milliseconds; none = at once).
    http_delays_ms: Mutex<Vec<u64>>,
    dns: Mutex<HashMap<IpAddr, VecDeque<DnsReply>>>,
    pub http_calls: AtomicUsize,
    /// The servers of every DNS call, with the options it came with.
    pub dns_calls: Mutex<Vec<(Vec<IpAddr>, DnsOptions)>>,
}

impl Scripted {
    pub fn new(http: Vec<ProbeOutcome>, dns: Vec<(&str, Vec<DnsReply>)>) -> Arc<Scripted> {
        Arc::new(Scripted {
            http: Mutex::new(http.into()),
            http_delays_ms: Mutex::new(Vec::new()),
            dns: Mutex::new(dns.into_iter().map(|(s, r)| (ip(s), r.into())).collect()),
            http_calls: AtomicUsize::new(0),
            dns_calls: Mutex::new(Vec::new()),
        })
    }

    /// Another script from now on.
    pub fn set_http(&self, http: Vec<ProbeOutcome>) {
        *self.http.lock().unwrap() = http.into();
    }

    /// The n-th HTTP call (counted from the start of the test) waits this long before it answers.
    pub fn set_http_delays_ms(&self, delays: Vec<u64>) {
        *self.http_delays_ms.lock().unwrap() = delays;
    }

    pub fn http_calls(&self) -> usize {
        self.http_calls.load(Ordering::SeqCst)
    }
}

fn next<T: Clone>(q: &mut VecDeque<T>) -> Option<T> {
    if q.len() > 1 {
        q.pop_front()
    } else {
        q.front().cloned()
    }
}

impl ActiveProbe for Scripted {
    fn probe(&self, _iface: &str, _url: &str) -> ProbeOutcome {
        let n = self.http_calls.fetch_add(1, Ordering::SeqCst);
        let outcome = next(&mut self.http.lock().unwrap()).unwrap_or_else(ok204);
        let delay = self.http_delays_ms.lock().unwrap().get(n).copied();
        if let Some(ms) = delay {
            std::thread::sleep(Duration::from_millis(ms));
        }
        outcome
    }

    fn dns_check_with(
        &self,
        _iface: &str,
        servers: &[IpAddr],
        domain: &str,
        opts: DnsOptions,
    ) -> DnsCheck {
        self.dns_calls
            .lock()
            .unwrap()
            .push((servers.to_vec(), opts));
        let mut script = self.dns.lock().unwrap();
        let servers = servers
            .iter()
            .map(|s| {
                let uncached = script
                    .get_mut(s)
                    .and_then(next)
                    .unwrap_or_else(|| answer(25.0));
                ServerCheck {
                    server: *s,
                    cached: if opts.uncached_only {
                        DnsReply::NotAsked
                    } else {
                        DnsReply::Answer {
                            rtt_ms: 3.0,
                            rcode: Rcode::NoError,
                            answers: 1,
                        }
                    },
                    uncached,
                }
            })
            .collect();
        DnsCheck {
            domain: domain.into(),
            servers,
            skipped: Vec::new(),
            note: None,
        }
    }
}

/// The simulated connection, behind a gate: it reports "not connected" until the test opens the
/// gate. The first check of a program start begins with the first sample that shows the
/// connection, so a test that records from the start opens the gate only once the recording
/// is running – otherwise the first try can fall before the files exist.
struct Lease {
    inner: Arc<dyn ConnectionMonitor>,
    no_dns: bool,
    gate: Arc<AtomicBool>,
}

impl ConnectionMonitor for Lease {
    fn current(&self, iface: &str) -> BResult<Option<wifi_wabbit_core::models::ConnectionInfo>> {
        if !self.gate.load(Ordering::SeqCst) {
            return Ok(None);
        }
        self.inner.current(iface)
    }
    fn details(&self, iface: &str) -> BResult<NetworkDetails> {
        let mut d = self.inner.details(iface)?;
        if self.no_dns {
            d.dns.clear();
        }
        Ok(d)
    }
}

/// The sources of the simulation with the connection behind a gate (closed) and, optionally,
/// another probe and no DNS servers.
pub fn gated(probe: Option<Arc<Scripted>>, no_dns: bool) -> (Sources, Arc<AtomicBool>) {
    let mut src: Sources = SimBackend::new(Profile::Desktop).sources();
    if let Some(p) = probe {
        src.probe = p;
    }
    let gate = Arc::new(AtomicBool::new(false));
    src.connection = Arc::new(Lease {
        inner: src.connection.clone(),
        no_dns,
        gate: gate.clone(),
    });
    (src, gate)
}

/// Starts recording, waits until the worker has opened the files, then lets the connection
/// appear: the series of the first connection is recorded from its first try.
pub fn record_then_connect(mon: &Monitor, gate: &AtomicBool) {
    mon.settings.lock().unwrap().recording = true;
    wait_for(Duration::from_secs(10), || {
        mon.state
            .lock()
            .unwrap()
            .recording_span
            .as_ref()
            .map(|_| ())
    })
    .expect("the recording did not start");
    gate.store(true, Ordering::SeqCst);
}

/// Short ticks for tests: 5 attempts after the last change, 12 at most.
pub fn quick(tick_ms: u64) -> Timing {
    Timing {
        tick: Duration::from_millis(tick_ms),
        attempt: Duration::from_millis(tick_ms * 4),
        first_attempt: Duration::from_millis(tick_ms * 4),
        window_ticks: 4,
        cap_ticks: 12,
    }
}

pub struct Rig {
    pub mon: Monitor,
    pub dir: PathBuf,
    pub probe: Arc<Scripted>,
}

/// The simulation with a scripted probe and a fast clock, recording from the start.
pub fn rig(tag: &str, probe: Arc<Scripted>, timing: Timing, no_dns: bool) -> Rig {
    let dir = std::env::temp_dir().join(format!("wabbit-series-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (src, gate) = gated(Some(probe.clone()), no_dns);
    let mon = Monitor::spawn_with(src, dir.clone(), Arc::new(|| {}), timing);
    record_then_connect(&mon, &gate);
    Rig { mon, dir, probe }
}

impl Rig {
    /// Rows of a table that belong to the automatic run at program start.
    pub fn rows(&self, table: &str, trigger: &str) -> Vec<Row> {
        read_table(&self.dir, table)
            .1
            .into_iter()
            .filter(|r| r["trigger"] == trigger)
            .collect()
    }

    /// Stops recording and waits until the files are closed (the worker closes them once no
    /// check is running any more).
    pub fn stop(&self) {
        self.mon.settings.lock().unwrap().recording = false;
        std::thread::sleep(Duration::from_millis(1200));
    }
}
