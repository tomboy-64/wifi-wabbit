//! The TCP statistics helper: a small process that runs with administrator rights where the
//! platform asks for them (Windows), and hands the values to the normal, unelevated program over a
//! loopback connection. Everything else – the window, the recording, the log files – stays
//! unelevated, so the files belong to the user and not to an administrator.
//!
//! * [`TcpHelper`] is the program's side: the state the UI shows ([`TcpHelperStatus`]), the
//!   loopback listener, the launch (a platform function, [`LaunchError`] tells *declined* from
//!   *failed*), the authentication of the helper, and the latest values.
//! * [`serve`] is the helper's side: connect, prove who started it, then send one reading a
//!   second for the adapter the program names.
//! * The protocol is one text line per message (see [`Request`] / [`Report`]).
//!
//! Why it is safe to run elevated:
//! * the **unelevated program listens** (on `127.0.0.1` only); the elevated helper only connects
//!   out, so no privileged process accepts anything from anybody;
//! * the helper knows where to connect and how to prove it from its command line, which only the
//!   program that started it controls (a random one-time token – connections without it are
//!   closed, so a process that got there first cannot pose as the helper);
//! * the helper takes **two commands**: an adapter id (the sampler checks it) and *quit*; lines
//!   are capped; it ends as soon as the connection does.
//!
//! Only the launch itself – asking Windows for administrator rights – is platform code; all of
//! this runs and is tested on every host.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::models::PerformanceSample;
use crate::traits::PerformanceSource;

/// The first argument of the helper process: `--tcp-helper <port> <token>`.
pub const ARG: &str = "--tcp-helper";

/// Added to the note of every value the helper delivers.
pub const HELPER_NOTE: &str = "Measured by the helper process with administrator rights.";

/// A line is never longer than this (bytes, with the newline).
const MAX_LINE: usize = 512;
/// A reading older than this is no reading: the helper hangs or is gone.
const STALE: Duration = Duration::from_secs(5);
/// How long the program waits for the helper to report back after Windows let it start.
pub const ACCEPT_TIMEOUT: Duration = Duration::from_secs(20);
/// The helper takes one reading per this.
pub const INTERVAL: Duration = Duration::from_secs(1);

// ───────────────────────── What the UI sees ─────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TcpHelperStatus {
    /// This platform needs no helper (Linux reads TCP statistics without privileges, Android has
    /// none) or the program already runs as administrator: the UI shows nothing about it.
    #[default]
    NotNeeded,
    /// Available, not running: the UI offers to enable it.
    Idle,
    /// Asked Windows for administrator rights, waiting for the answer and for the helper.
    Starting,
    Active,
    /// The user answered "No" to Windows' prompt.
    Declined,
    /// The helper could not be started or stopped unexpectedly (the reason).
    Failed(String),
}

/// Why the launch of the helper did not work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchError {
    /// The user said no to the prompt.
    Cancelled,
    Failed(String),
}

type Launcher = dyn Fn(&str) -> Result<(), LaunchError> + Send + Sync;

// ───────────────────────── The line protocol ─────────────────────────

/// What the program tells the helper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Measure this adapter from now on.
    Iface(String),
    Quit,
}

/// What the helper tells the program.
#[derive(Clone, Debug, PartialEq)]
pub enum Report {
    Sample(PerformanceSample),
    /// The helper could not measure (the reason).
    Error(String),
}

pub fn encode_request(r: &Request) -> String {
    match r {
        Request::Iface(id) => format!("IFACE {id}\n"),
        Request::Quit => "QUIT\n".into(),
    }
}

/// `None` for anything that is not exactly one of the two requests – including an adapter id with
/// control characters or an absurd length.
pub fn decode_request(line: &str) -> Option<Request> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line == "QUIT" {
        return Some(Request::Quit);
    }
    let id = line.strip_prefix("IFACE ")?;
    (!id.is_empty() && id.len() <= 200 && !id.chars().any(char::is_control))
        .then(|| Request::Iface(id.into()))
}

/// Text that can stand in a field of a line: no tab, no line break, not too long.
fn field_text(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(300)
        .collect()
}

pub fn encode_report(r: &Report) -> String {
    match r {
        Report::Sample(s) => format!(
            "S\t{}\t{}\t{}\t{}\n",
            s.tcp_rtt_ms.map(|v| format!("{v:.1}")).unwrap_or_default(),
            s.tcp_retrans_pct
                .map(|v| format!("{v:.2}"))
                .unwrap_or_default(),
            s.tcp_active.map(|v| v.to_string()).unwrap_or_default(),
            field_text(s.tcp_note.as_deref().unwrap_or_default()),
        ),
        Report::Error(m) => format!("E\t{}\n", field_text(m)),
    }
}

pub fn decode_report(line: &str) -> Option<Report> {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(m) = line.strip_prefix("E\t") {
        return Some(Report::Error(m.into()));
    }
    let mut f = line.strip_prefix("S\t")?.splitn(4, '\t');
    let (rtt, retrans, active, note) = (f.next()?, f.next()?, f.next()?, f.next()?);
    // an empty field is "not measurable", a field that is not a number is a broken line
    let num = |s: &str| -> Option<Option<f32>> {
        if s.is_empty() {
            Some(None)
        } else {
            s.parse().ok().map(Some)
        }
    };
    Some(Report::Sample(PerformanceSample {
        tcp_rtt_ms: num(rtt)?,
        tcp_retrans_pct: num(retrans)?,
        tcp_active: if active.is_empty() {
            None
        } else {
            Some(active.parse().ok()?)
        },
        tcp_note: (!note.is_empty()).then(|| note.to_string()),
    }))
}

// ───────────────────────── Command line and token ─────────────────────────

/// A fresh one-time token: 32 hex digits, from the operating system's random keys of the standard
/// library's hasher, the time and the process.
pub fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    (0..2)
        .map(|i| {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(nanos);
            h.write_u32(std::process::id());
            h.write_u8(i);
            format!("{:016x}", h.finish())
        })
        .collect()
}

fn valid_token(t: &str) -> bool {
    t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The arguments the helper process is started with.
pub fn launch_args(port: u16, token: &str) -> String {
    format!("{ARG} {port} {token}")
}

/// `Some((port, token))` if `args` ask for the helper (`--tcp-helper <port> <token>`).
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Option<(u16, String)> {
    let mut it = args.into_iter().skip_while(|a| a != ARG);
    it.next()?;
    let port: u16 = it.next()?.parse().ok()?;
    let token = it.next()?;
    (port != 0 && valid_token(&token)).then_some((port, token))
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

// ───────────────────────── Reading lines with a cap ─────────────────────────

enum Line {
    Complete,
    Eof,
    /// The read timed out; what arrived so far is kept for the next call.
    Waiting,
}

/// Appends to `pending` up to the end of the line; at most [`MAX_LINE`] bytes in all.
fn fill_line<R: BufRead>(r: &mut R, pending: &mut Vec<u8>) -> io::Result<Line> {
    loop {
        let room = MAX_LINE - pending.len();
        if room == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
        }
        let buf = match r.fill_buf() {
            Ok(b) => b,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(Line::Waiting);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if buf.is_empty() {
            return Ok(Line::Eof);
        }
        let take = buf.len().min(room);
        match buf[..take].iter().position(|b| *b == b'\n') {
            Some(i) => {
                pending.extend_from_slice(&buf[..=i]);
                r.consume(i + 1);
                return Ok(Line::Complete);
            }
            None => {
                pending.extend_from_slice(&buf[..take]);
                r.consume(take);
            }
        }
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

// ───────────────────────── The program's side ─────────────────────────

struct Inner {
    status: TcpHelperStatus,
    /// Counts the sessions: events of an older one (a helper that came after the user had
    /// stopped it) are ignored.
    run: u64,
    writer: Option<TcpStream>,
    iface: Option<String>,
    latest: Option<(Instant, PerformanceSample)>,
}

pub struct TcpHelper {
    launcher: Arc<Launcher>,
    inner: Arc<Mutex<Inner>>,
    accept_timeout: Duration,
}

fn lock(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl TcpHelper {
    /// `launcher` starts the helper process with the given arguments, with administrator rights.
    /// It may block while the user answers the prompt.
    pub fn new(launcher: impl Fn(&str) -> Result<(), LaunchError> + Send + Sync + 'static) -> Self {
        Self::with_timeout(launcher, ACCEPT_TIMEOUT)
    }

    pub fn with_timeout(
        launcher: impl Fn(&str) -> Result<(), LaunchError> + Send + Sync + 'static,
        accept_timeout: Duration,
    ) -> Self {
        Self {
            launcher: Arc::new(launcher),
            inner: Arc::new(Mutex::new(Inner {
                status: TcpHelperStatus::Idle,
                run: 0,
                writer: None,
                iface: None,
                latest: None,
            })),
            accept_timeout,
        }
    }

    pub fn status(&self) -> TcpHelperStatus {
        lock(&self.inner).status.clone()
    }

    /// Asks for the helper. Does nothing while one is starting or running.
    pub fn start(&self) {
        let run = {
            let mut i = lock(&self.inner);
            if matches!(
                i.status,
                TcpHelperStatus::Starting | TcpHelperStatus::Active
            ) {
                return;
            }
            i.run += 1;
            i.status = TcpHelperStatus::Starting;
            i.latest = None;
            i.iface = None;
            i.run
        };
        let (inner, launcher, timeout) = (
            self.inner.clone(),
            self.launcher.clone(),
            self.accept_timeout,
        );
        thread::spawn(move || session(&inner, &*launcher, run, timeout));
    }

    /// Ends the helper (or the wait for it). The prompt of Windows cannot be taken back: a helper
    /// that still starts afterwards finds nobody listening and ends.
    pub fn stop(&self) {
        let mut i = lock(&self.inner);
        i.run += 1;
        if let Some(w) = i.writer.take() {
            let _ = (&w).write_all(encode_request(&Request::Quit).as_bytes());
            let _ = w.shutdown(std::net::Shutdown::Both);
        }
        i.status = TcpHelperStatus::Idle;
        i.latest = None;
        i.iface = None;
    }

    /// The latest reading for `iface`, if the helper runs and has one that is fresh. Tells the
    /// helper which adapter to measure when that changed (the first reading follows in a second).
    pub fn sample(&self, iface: &str) -> Option<PerformanceSample> {
        let mut i = lock(&self.inner);
        if i.status != TcpHelperStatus::Active {
            return None;
        }
        if i.iface.as_deref() != Some(iface) {
            let line = encode_request(&Request::Iface(iface.into()));
            decode_request(&line)?; // an id the helper would refuse is not sent
            let sent = i
                .writer
                .as_ref()
                .is_some_and(|w| (&*w).write_all(line.as_bytes()).is_ok());
            if !sent {
                i.writer = None;
                i.status = TcpHelperStatus::Failed("the helper does not answer".into());
                return None;
            }
            i.iface = Some(iface.into());
            i.latest = None;
            return None;
        }
        i.latest
            .as_ref()
            .filter(|(at, _)| at.elapsed() <= STALE)
            .map(|(_, s)| s.clone())
    }
}

impl Drop for TcpHelper {
    fn drop(&mut self) {
        self.stop();
    }
}

fn set_status(inner: &Mutex<Inner>, run: u64, status: TcpHelperStatus) {
    let mut i = lock(inner);
    if i.run == run {
        i.status = status;
    }
}

fn current(inner: &Mutex<Inner>, run: u64) -> bool {
    lock(inner).run == run
}

/// Listen, launch, wait for the helper, then read what it reports until the connection ends.
fn session(inner: &Arc<Mutex<Inner>>, launcher: &Launcher, run: u64, timeout: Duration) {
    let fail = |m: String| set_status(inner, run, TcpHelperStatus::Failed(m));
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) {
        Ok(l) => l,
        Err(e) => return fail(format!("no local port to listen on ({e})")),
    };
    let port = match listener.local_addr() {
        Ok(a) => a.port(),
        Err(e) => return fail(format!("no local port to listen on ({e})")),
    };
    if let Err(e) = listener.set_nonblocking(true) {
        return fail(format!("no local port to listen on ({e})"));
    }
    let token = new_token();
    match launcher(&launch_args(port, &token)) {
        Ok(()) => {}
        Err(LaunchError::Cancelled) => return set_status(inner, run, TcpHelperStatus::Declined),
        Err(LaunchError::Failed(m)) => return fail(m),
    }
    // The helper has been started; it now connects. Others that connect first are shown the door.
    let deadline = Instant::now() + timeout;
    let stream = loop {
        if !current(inner, run) {
            return; // stopped meanwhile: whoever connects later finds nobody
        }
        match listener.accept() {
            Ok((s, _)) => {
                if let Some(s) = accept_helper(s, &token) {
                    break s;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return fail("the helper did not report back".into());
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return fail(format!("the helper could not connect ({e})")),
        }
    };
    drop(listener);
    let (reader, writer) = match (stream.try_clone(), stream.try_clone()) {
        (Ok(r), Ok(w)) => (r, w),
        _ => return fail("the connection to the helper broke".into()),
    };
    let _ = writer.set_write_timeout(Some(Duration::from_secs(2)));
    {
        let mut i = lock(inner);
        if i.run != run {
            let _ = (&stream).write_all(encode_request(&Request::Quit).as_bytes());
            return;
        }
        i.writer = Some(writer);
        i.status = TcpHelperStatus::Active;
    }
    // Reports until the connection ends. `stop` has moved `run` on by then and nothing is changed.
    let mut r = BufReader::new(reader);
    let mut pending = Vec::new();
    loop {
        match fill_line(&mut r, &mut pending) {
            Ok(Line::Complete) => {
                let report = decode_report(&text(&pending));
                pending.clear();
                let mut i = lock(inner);
                if i.run != run {
                    return;
                }
                match report {
                    Some(Report::Sample(mut s)) => {
                        s.tcp_note = Some(match s.tcp_note.take() {
                            Some(n) => format!("{n} {HELPER_NOTE}"),
                            None => HELPER_NOTE.into(),
                        });
                        i.latest = Some((Instant::now(), s));
                    }
                    Some(Report::Error(m)) => {
                        i.latest = Some((
                            Instant::now(),
                            PerformanceSample {
                                tcp_note: Some(format!("{m} {HELPER_NOTE}")),
                                ..Default::default()
                            },
                        ));
                    }
                    None => {} // a line of a newer helper: ignored
                }
            }
            Ok(Line::Waiting) => {}
            Ok(Line::Eof) | Err(_) => {
                let mut i = lock(inner);
                if i.run == run {
                    i.writer = None;
                    i.latest = None;
                    i.status = TcpHelperStatus::Failed("the helper stopped".into());
                }
                return;
            }
        }
    }
}

/// Is this connection the helper we started? It says `HELLO <token>` first; the answer is `OK`.
fn accept_helper(stream: TcpStream, token: &str) -> Option<TcpStream> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut r = BufReader::new(stream.try_clone().ok()?);
    let mut pending = Vec::new();
    // a first line that does not come in time or is too long is not the helper
    match fill_line(&mut r, &mut pending) {
        Ok(Line::Complete) => {}
        _ => return None,
    }
    let hello = text(&pending);
    let said = hello.trim_end().strip_prefix("HELLO ")?;
    if !same(said, token) {
        return None;
    }
    (&stream).write_all(b"OK\n").ok()?;
    stream.set_read_timeout(None).ok()?;
    Some(stream)
}

// ───────────────────────── The helper's side ─────────────────────────

/// Runs in the helper process: says `HELLO <token>`, waits for `OK`, then reads requests and sends
/// one reading per `interval` for the adapter it was told. Returns when the program says *quit*
/// or the connection ends (`Ok`), or when the connection does not work (`Err`).
pub fn serve(
    stream: TcpStream,
    token: &str,
    sampler: &dyn PerformanceSource,
    interval: Duration,
) -> Result<(), String> {
    let io = |e: io::Error| e.to_string();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(io)?;
    (&stream)
        .write_all(format!("HELLO {token}\n").as_bytes())
        .map_err(io)?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(io)?;
    let mut r = BufReader::new(&stream);
    let mut pending = Vec::new();
    match fill_line(&mut r, &mut pending).map_err(io)? {
        Line::Complete if text(&pending).trim_end() == "OK" => {}
        _ => return Err("the program did not accept the helper".into()),
    }
    pending.clear();

    let mut iface: Option<String> = None;
    let mut next = Instant::now();
    loop {
        // Requests, until the next reading is due.
        let wait = next
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        stream.set_read_timeout(Some(wait)).map_err(io)?;
        match fill_line(&mut r, &mut pending).map_err(io)? {
            Line::Eof => return Ok(()),
            Line::Complete => {
                let req = decode_request(&text(&pending));
                pending.clear();
                match req {
                    Some(Request::Quit) => return Ok(()),
                    Some(Request::Iface(id)) => {
                        iface = Some(id);
                        next = Instant::now(); // the first reading for it now
                    }
                    None => {} // anything else is ignored
                }
            }
            Line::Waiting => {}
        }
        if Instant::now() >= next {
            next = Instant::now() + interval;
            if let Some(id) = &iface {
                let report = match sampler.sample(id) {
                    Ok(s) => Report::Sample(s),
                    Err(e) => Report::Error(e.to_string()),
                };
                (&stream)
                    .write_all(encode_report(&report).as_bytes())
                    .map_err(io)?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::{BResult, BackendError};

    fn sample() -> PerformanceSample {
        PerformanceSample {
            tcp_rtt_ms: Some(23.46),
            tcp_retrans_pct: Some(0.504),
            tcp_active: Some(7),
            tcp_note: Some("7 connections".into()),
        }
    }

    #[test]
    fn a_reading_survives_the_line_and_loses_only_its_extra_digits() {
        let line = encode_report(&Report::Sample(sample()));
        assert_eq!(line, "S\t23.5\t0.50\t7\t7 connections\n");
        let Some(Report::Sample(back)) = decode_report(&line) else {
            panic!("{line}")
        };
        assert_eq!(back.tcp_rtt_ms, Some(23.5));
        assert_eq!(back.tcp_retrans_pct, Some(0.5));
        assert_eq!(back.tcp_active, Some(7));
        assert_eq!(back.tcp_note.as_deref(), Some("7 connections"));
        // nothing measurable stays nothing, also in the middle of the line
        let none = encode_report(&Report::Sample(PerformanceSample::default()));
        assert_eq!(none, "S\t\t\t\t\n");
        assert_eq!(
            decode_report(&none),
            Some(Report::Sample(PerformanceSample::default()))
        );
        let idle = PerformanceSample {
            tcp_active: Some(0),
            ..Default::default()
        };
        assert_eq!(
            decode_report(&encode_report(&Report::Sample(idle.clone()))),
            Some(Report::Sample(idle))
        );
    }

    #[test]
    fn text_in_a_line_cannot_break_the_line() {
        let s = PerformanceSample {
            tcp_note: Some("a\tb\nc\r\n".repeat(200)),
            ..Default::default()
        };
        let line = encode_report(&Report::Sample(s));
        assert_eq!(line.matches('\n').count(), 1, "{line:?}");
        assert!(line.len() <= MAX_LINE, "{}", line.len());
        assert_eq!(line.matches('\t').count(), 4, "{line:?}");
        let e = encode_report(&Report::Error("x\ny".into()));
        assert_eq!(e, "E\tx y\n");
        assert_eq!(decode_report(&e), Some(Report::Error("x y".into())));
    }

    #[test]
    fn a_broken_report_is_nothing() {
        for bad in [
            "",
            "S",
            "S\t1.0",
            "S\t1.0\t2.0\t3",
            "S\tx\t\t\t",
            "S\t\t\tx\t",
            "Z\t1",
            "garbage",
        ] {
            assert_eq!(decode_report(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_quit_and_a_sane_adapter_id_are_requests() {
        assert_eq!(decode_request("QUIT\n"), Some(Request::Quit));
        assert_eq!(
            decode_request("IFACE {A1B2-C3}\r\n"),
            Some(Request::Iface("{A1B2-C3}".into()))
        );
        for bad in [
            "",
            "IFACE ",
            "IFACE\n",
            "iface x",
            "QUIT now",
            "EXEC calc.exe",
            "IFACE a\u{7}b",
        ] {
            assert_eq!(decode_request(bad), None, "{bad:?}");
        }
        assert_eq!(decode_request(&format!("IFACE {}", "x".repeat(201))), None);
        // the round trip
        let r = Request::Iface("wlan0".into());
        assert_eq!(decode_request(&encode_request(&r)), Some(r));
    }

    #[test]
    fn the_arguments_of_the_helper_round_trip_and_nothing_else_is_accepted() {
        let t = new_token();
        assert_eq!(t.len(), 32);
        assert!(valid_token(&t), "{t}");
        assert_ne!(t, new_token());
        let args = launch_args(40123, &t);
        let v: Vec<String> = std::iter::once("wifi-wabbit.exe".to_string())
            .chain(args.split(' ').map(String::from))
            .collect();
        assert_eq!(parse_args(v), Some((40123, t.clone())));
        let a = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(parse_args(a("wifi-wabbit.exe --sim")), None);
        assert_eq!(parse_args(a("x --tcp-helper")), None);
        assert_eq!(parse_args(a(&format!("x --tcp-helper 0 {t}"))), None);
        assert_eq!(parse_args(a(&format!("x --tcp-helper 70000 {t}"))), None);
        assert_eq!(parse_args(a("x --tcp-helper 4000 short")), None);
        assert_eq!(
            parse_args(a(&format!("x --tcp-helper 4000 {}", "g".repeat(32)))),
            None
        );
    }

    #[test]
    fn a_long_line_is_refused_not_buffered() {
        let data = vec![b'a'; MAX_LINE * 3];
        let mut r = BufReader::with_capacity(16, &data[..]);
        let mut pending = Vec::new();
        assert!(fill_line(&mut r, &mut pending).is_err());
        assert!(pending.len() <= MAX_LINE);
        // the longest line that fits (with its newline) is fine
        let mut ok = vec![b'a'; MAX_LINE - 1];
        ok.push(b'\n');
        let mut r = BufReader::new(&ok[..]);
        let mut pending = Vec::new();
        assert!(matches!(
            fill_line(&mut r, &mut pending),
            Ok(Line::Complete)
        ));
    }

    // ── end to end over a real loopback connection ──

    /// Measures nothing but says which adapter it was asked about (the RTT is its length).
    struct Fake;
    impl PerformanceSource for Fake {
        fn sample(&self, iface: &str) -> BResult<PerformanceSample> {
            if iface == "broken" {
                return Err(BackendError::Io("no luck".into()));
            }
            Ok(PerformanceSample {
                tcp_rtt_ms: Some(iface.len() as f32),
                tcp_retrans_pct: None,
                tcp_active: Some(2),
                tcp_note: None,
            })
        }
    }

    fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(v) = f() {
                return v;
            }
            assert!(Instant::now() < end, "timed out: {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// How the thread that plays the helper process ended.
    type Ended = std::sync::mpsc::Receiver<Result<(), String>>;

    /// A launcher that "starts the helper": a thread that connects to the port in the arguments
    /// and serves `Fake`. The thread's result arrives on the channel.
    fn launching_thread() -> (
        impl Fn(&str) -> Result<(), LaunchError> + Send + Sync + 'static,
        Ended,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let launcher = move |args: &str| {
            let (port, token) = parse_args(args.split(' ').map(String::from))
                .ok_or_else(|| LaunchError::Failed(format!("bad arguments: {args}")))?;
            let tx = tx.lock().unwrap().clone();
            thread::spawn(move || {
                let r = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                    .map_err(|e| e.to_string())
                    .and_then(|s| serve(s, &token, &Fake, Duration::from_millis(30)));
                let _ = tx.send(r);
            });
            Ok(())
        };
        (launcher, rx)
    }

    #[test]
    fn the_helper_starts_reports_for_the_adapter_follows_a_change_and_stops() {
        let (launcher, ended) = launching_thread();
        let h = TcpHelper::new(launcher);
        assert_eq!(h.status(), TcpHelperStatus::Idle);
        assert_eq!(h.sample("wlan0"), None, "nothing before it runs");
        h.start();
        wait_for("active", || {
            (h.status() == TcpHelperStatus::Active).then_some(())
        });
        // the first call names the adapter, the readings follow
        let s = wait_for("a reading for wlan0", || h.sample("wlan0"));
        assert_eq!(s.tcp_rtt_ms, Some(5.0));
        assert_eq!(s.tcp_active, Some(2));
        assert_eq!(s.tcp_note.as_deref(), Some(HELPER_NOTE));
        // another adapter: no reading of the old one is passed on
        assert_eq!(h.sample("wlan10"), None);
        let s = wait_for("a reading for wlan10", || h.sample("wlan10"));
        assert_eq!(s.tcp_rtt_ms, Some(6.0));
        // a helper that cannot measure says why
        h.sample("broken");
        let s = wait_for("the reason", || h.sample("broken"));
        assert_eq!(s.tcp_rtt_ms, None);
        assert!(s.tcp_note.unwrap().contains("no luck"), "reason passed on");
        h.stop();
        assert_eq!(h.status(), TcpHelperStatus::Idle);
        assert_eq!(h.sample("wlan0"), None);
        // the helper process ends cleanly
        let r = ended
            .recv_timeout(Duration::from_secs(10))
            .expect("helper ended");
        assert_eq!(r, Ok(()));
    }

    #[test]
    fn a_no_to_the_prompt_is_declined_and_a_failure_says_why_and_both_can_be_retried() {
        let answers = Arc::new(Mutex::new(vec![
            Err(LaunchError::Failed("could not start it".into())),
            Err(LaunchError::Cancelled),
        ]));
        let a = answers.clone();
        let h = TcpHelper::new(move |_| a.lock().unwrap().pop().unwrap());
        h.start();
        wait_for("declined", || {
            (h.status() == TcpHelperStatus::Declined).then_some(())
        });
        h.start();
        wait_for("failed", || {
            matches!(h.status(), TcpHelperStatus::Failed(m) if m == "could not start it")
                .then_some(())
        });
        assert_eq!(h.sample("wlan0"), None);
    }

    #[test]
    fn a_helper_that_never_reports_back_ends_the_wait() {
        let h = TcpHelper::with_timeout(|_| Ok(()), Duration::from_millis(200));
        h.start();
        assert_eq!(h.status(), TcpHelperStatus::Starting);
        wait_for("failed", || {
            matches!(h.status(), TcpHelperStatus::Failed(m) if m.contains("did not report back"))
                .then_some(())
        });
    }

    #[test]
    fn a_process_that_does_not_know_the_token_is_not_let_in_and_the_real_helper_still_is() {
        let (real, ended) = launching_thread();
        let real = Arc::new(real);
        let (verdict, imposter) = std::sync::mpsc::channel();
        let verdict = Mutex::new(verdict);
        let launcher = move |args: &str| {
            let (port, _) = parse_args(args.split(' ').map(String::from)).unwrap();
            let args = args.to_string();
            let verdict = verdict.lock().unwrap().clone();
            let real = real.clone();
            // The launch returns at once, like the real one; the others are quicker than the helper.
            thread::spawn(move || {
                // somebody else got there first: wrong token, then not even a hello
                let mut wrong = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
                wrong
                    .write_all(format!("HELLO {}\n", "0".repeat(32)).as_bytes())
                    .unwrap();
                let mut answer = Vec::new();
                let _ = io::Read::read_to_end(&mut wrong, &mut answer);
                let _silent = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
                let _ = verdict.send(answer);
                let _ = real(&args);
                thread::sleep(Duration::from_secs(3));
            });
            Ok(())
        };
        let h = TcpHelper::new(launcher);
        h.start();
        wait_for("active", || {
            (h.status() == TcpHelperStatus::Active).then_some(())
        });
        let answer = imposter.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(answer.is_empty(), "no OK for a wrong token: {answer:?}");
        wait_for("a reading", || h.sample("wlan0"));
        h.stop();
        assert_eq!(ended.recv_timeout(Duration::from_secs(10)).unwrap(), Ok(()));
    }

    #[test]
    fn a_helper_that_vanishes_is_reported_and_can_be_started_again() {
        // a "helper" that says hello properly and then closes the connection
        let launcher = |args: &str| {
            let (port, token) = parse_args(args.split(' ').map(String::from)).unwrap();
            thread::spawn(move || {
                let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
                s.write_all(format!("HELLO {token}\n").as_bytes()).unwrap();
                let mut ok = [0u8; 3];
                io::Read::read_exact(&mut s, &mut ok).unwrap();
                thread::sleep(Duration::from_millis(100));
            });
            Ok(())
        };
        let h = TcpHelper::new(launcher);
        h.start();
        wait_for("failed", || {
            matches!(h.status(), TcpHelperStatus::Failed(m) if m == "the helper stopped")
                .then_some(())
        });
        h.start();
        assert_eq!(h.status(), TcpHelperStatus::Starting);
    }

    #[test]
    fn stopping_while_windows_asks_leaves_nobody_listening_for_a_late_helper() {
        let (late, ended) = launching_thread();
        let release = Arc::new(Mutex::new(false));
        let r = release.clone();
        let launcher = move |args: &str| {
            // the user takes his time over the prompt
            wait_for("release", || (*r.lock().unwrap()).then_some(()));
            late(args)
        };
        let h = TcpHelper::new(launcher);
        h.start();
        h.stop();
        assert_eq!(h.status(), TcpHelperStatus::Idle);
        *release.lock().unwrap() = true;
        // the late helper finds no one who says OK and ends with an error
        let r = ended
            .recv_timeout(Duration::from_secs(10))
            .expect("late helper ended");
        assert!(r.is_err(), "{r:?}");
        assert_eq!(h.status(), TcpHelperStatus::Idle);
    }

    #[test]
    fn a_program_that_does_not_say_ok_is_not_served() {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let t = thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut hello = [0u8; 6];
            io::Read::read_exact(&mut s, &mut hello).unwrap();
            s.write_all(b"NO\n").unwrap();
        });
        let s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let r = serve(s, "x", &Fake, Duration::from_millis(30));
        assert!(r.is_err(), "{r:?}");
        t.join().unwrap();
    }
}
