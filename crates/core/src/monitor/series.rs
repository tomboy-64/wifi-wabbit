//! The online check as a **series on one clock**.
//!
//! After a connect or a roam the network is often not ready yet: no DNS server handed out, the
//! gateway not answering, a proxy returning `504`. A single check then reports a failure that
//! is gone a second later. So the checks of such a run retry – HTTP and DNS together on one
//! 1 s tick (`t = 0, 1 s, 2 s …`), each attempt limited to 1 s, nothing overlapping:
//!
//! * **HTTP** (one URL): every answer is a result and shows its code. Only the *expected* code
//!   (`204` for `…/generate_204`, else `200`) ends the series early. Anything else – another
//!   code, a timeout, a refused connection – is retried silently; when the result changes, the
//!   change is shown and the 10 s window starts again.
//! * **DNS**: each tick asks the *uncached* name of every server that has not answered yet
//!   (cached queries are of no interest here). The series ends when every server has given a
//!   usable answer; a newly answering server counts as a change.
//! * **Both** end 10 ticks after the last change (and after 60 ticks at the latest) – a broken
//!   link stays broken and is shown as such.
//!
//! Every attempt is a CSV row (`tick` = 1, 2, …). A manual check is a single attempt with the
//! normal time limits and all three DNS queries.

use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use super::*;

/// The clock of a series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    /// HTTP and DNS share one clock: attempt `n` starts `n - 1` ticks after the first.
    pub tick: Duration,
    /// How long one attempt may take (HTTP: the whole request; DNS: each query).
    pub attempt: Duration,
    /// The series goes on for this many ticks after the last change of the result.
    pub window_ticks: u32,
    /// Safety net for a result that keeps changing.
    pub cap_ticks: u32,
}

impl Timing {
    /// 1 s ticks, 1 s per attempt, 10 s after the last change, at most 60 s.
    pub const SETTLE: Timing = Timing {
        tick: Duration::from_secs(1),
        attempt: Duration::from_secs(1),
        window_ticks: 10,
        cap_ticks: 60,
    };

    /// Does the series go on after `tick`, given the tick of the last change of the result?
    pub fn go_on(&self, tick: u32, changed_tick: u32) -> bool {
        tick.saturating_sub(changed_tick) < self.window_ticks && tick < self.cap_ticks
    }

    /// How the DNS servers are asked in a series.
    pub fn dns_options(&self) -> DnsOptions {
        DnsOptions {
            timeout: self.attempt,
            uncached_only: true,
        }
    }

    /// Milliseconds from the start of the series to the start of attempt `tick`.
    pub fn offset_ms(&self, tick: u32) -> u32 {
        (tick.saturating_sub(1) as u128 * self.tick.as_millis()) as u32
    }
}

impl Default for Timing {
    fn default() -> Self {
        Self::SETTLE
    }
}

/// What a series thread needs from the worker.
#[derive(Clone)]
pub(super) struct CheckEnv {
    pub probe: Arc<dyn ActiveProbe>,
    pub connection: Arc<dyn ConnectionMonitor>,
    pub state: Arc<Mutex<UiState>>,
    pub sink: SharedSink,
    /// The folder of the recording that was open when the check started (see `append_row_in`).
    pub recording: Option<PathBuf>,
    /// Set when the adapter of the check is no longer the selected one.
    pub adapter_gone: Arc<AtomicBool>,
    pub waker: Waker,
    pub session: TimestampMs,
    pub timing: Timing,
    pub stop: Arc<AtomicBool>,
}

impl CheckEnv {
    /// One CSV row of this check: into the recording it started in, not into a later one.
    fn row(&self, table: &'static str, header: &str, fields: &[String]) {
        append_row_in(
            &self.sink,
            &self.state,
            self.recording.as_deref(),
            table,
            header,
            fields,
        );
    }
}

/// One check of a run: which, for what, how.
pub(super) struct Job {
    pub run: u64,
    pub id: u64,
    pub iface: String,
    pub bssid: Bssid,
    pub link: LinkCtx,
    pub trigger: ProbeTrigger,
    /// `false` = a single attempt (the manual check).
    pub series: bool,
    /// Set by the worker when a newer series starts (or the adapter changes).
    pub cancel: Arc<AtomicBool>,
}

/// Counts a running check thread; the count was raised before the thread was started.
pub(super) struct Busy(Arc<AtomicUsize>);

impl Busy {
    pub fn start(counter: &Arc<AtomicUsize>) -> Busy {
        counter.fetch_add(1, Ordering::SeqCst);
        Busy(counter.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Sleeps until `at`; `false` if the series was cancelled or the monitor stopped meanwhile.
fn wait_until(at: Instant, job: &Job, env: &CheckEnv) -> bool {
    loop {
        if job.cancel.load(Ordering::Relaxed) || env.stop.load(Ordering::Relaxed) {
            return false;
        }
        let now = Instant::now();
        if now >= at {
            return true;
        }
        thread::sleep((at - now).min(Duration::from_millis(50)));
    }
}

/// One HTTP attempt with a hard time limit. The probe itself knows only its normal limits
/// (5 s); a slower attempt is abandoned – it ends on its own and warms the resolver cache for
/// the next one – and counts as a timeout.
fn attempt_http(
    probe: &Arc<dyn ActiveProbe>,
    iface: &str,
    url: &str,
    limit: Duration,
) -> ProbeReport {
    let (tx, rx) = mpsc::channel();
    let (p, i, u) = (probe.clone(), iface.to_string(), url.to_string());
    thread::spawn(move || {
        let _ = tx.send(p.probe_report(&i, &u));
    });
    rx.recv_timeout(limit).unwrap_or(ProbeReport {
        outcome: ProbeOutcome::Timeout {
            after_ms: limit.as_millis() as u32,
        },
        dns_ms: None,
    })
}

/// The DNS servers of the adapter, read fresh: right after a connect the periodic network
/// details can still describe the previous network.
fn fresh_servers(env: &CheckEnv, iface: &str) -> Vec<IpAddr> {
    match env.connection.details(iface) {
        Ok(d) => {
            let s = d.dns.clone();
            // The adapter may have changed while this was read: the details of the old one
            // must not replace the new one's (the flag is set before the worker refreshes them).
            let mut st = lock(&env.state);
            if !env.adapter_gone.load(Ordering::Relaxed) {
                st.details = Some(d);
            }
            drop(st);
            s
        }
        Err(_) => lock(&env.state)
            .details
            .as_ref()
            .map(|d| d.dns.clone())
            .unwrap_or_default(),
    }
}

fn after(reached_ms: u32) -> String {
    if reached_ms >= 1000 {
        format!(" (+{} s)", reached_ms / 1000)
    } else {
        String::new()
    }
}

/// The HTTP check of a run: a series, or one attempt.
pub(super) fn run_http(env: CheckEnv, job: Job, url: String, _busy: Busy) {
    let t0 = Instant::now();
    let mut tick = 0u32;
    let mut changed_tick = 1u32;
    let mut reached_ms = 0u32;
    let mut last: Option<ProbeOutcome> = None;
    loop {
        tick += 1;
        if tick > 1 && !wait_until(t0 + env.timing.tick * (tick - 1), &job, &env) {
            break;
        }
        let ts = now_ms();
        let report = if job.series {
            attempt_http(&env.probe, &job.iface, &url, env.timing.attempt)
        } else {
            env.probe.probe_report(&job.iface, &url)
        };
        let outcome = report.outcome;

        let mut f = lead(ts, env.session, &job.link);
        f.extend([
            job.run.to_string(),
            job.id.to_string(),
            tick.to_string(),
            job.trigger.label().into(),
            url.clone(),
            outcome.code().into(),
            outcome.label(),
            outcome.duration_ms().to_string(),
            opt(outcome.http_status()),
            opt(report.dns_ms),
        ]);
        env.row("active_probes", H_ACTIVE_PROBES, &f);

        let changed = last.as_ref().is_none_or(|l| !l.same_result(&outcome));
        if changed {
            changed_tick = tick;
            reached_ms = env.timing.offset_ms(tick);
        }
        if let Some(p) = lock(&env.state).probes.iter_mut().find(|p| p.id == job.id) {
            p.tries = tick;
            p.shown = Some(outcome.clone());
            p.shown_at_ms = reached_ms;
        }
        (env.waker)();

        let go_on = job.series && !outcome.is_ok() && env.timing.go_on(tick, changed_tick);
        last = Some(outcome);
        if !go_on {
            break;
        }
    }
    finish_http(&env, &job, last, reached_ms);
}

fn finish_http(env: &CheckEnv, job: &Job, last: Option<ProbeOutcome>, reached_ms: u32) {
    let cancelled = job.cancel.load(Ordering::Relaxed) || env.stop.load(Ordering::Relaxed);
    let mut st = lock(&env.state);
    let Some(outcome) = last else {
        // replaced before the first attempt: nothing to show
        st.probes.retain(|p| p.id != job.id);
        if let Some(v) = st
            .visits
            .iter_mut()
            .rev()
            .find(|v| v.probe_id == Some(job.id))
        {
            v.probe = ProbeState::Off;
            v.probe_id = None;
        }
        drop(st);
        (env.waker)();
        return;
    };
    if let Some(p) = st.probes.iter_mut().find(|p| p.id == job.id) {
        p.state = ProbeState::Done(outcome.clone());
    }
    if let Some(v) = st
        .visits
        .iter_mut()
        .rev()
        .find(|v| v.probe_id == Some(job.id))
    {
        v.probe = ProbeState::Done(outcome.clone());
    }
    if !cancelled {
        let level = if outcome.is_ok() {
            LogLevel::Info
        } else if outcome.is_answer() {
            LogLevel::Warn
        } else {
            LogLevel::Error
        };
        push_capped(
            &mut st.log,
            LogLine {
                ts: now_ms(),
                level,
                text: format!(
                    "Online check ({}) {}: {}{}",
                    job.trigger.label(),
                    job.bssid.short(),
                    outcome.label(),
                    after(reached_ms)
                ),
            },
            MAX_LOG,
        );
    }
    drop(st);
    (env.waker)();
}

/// A row of `active_dns`: one server of one tick, or – `server` `None` – the reason why there
/// was nobody to ask.
#[allow(clippy::too_many_arguments)]
fn dns_row(
    ts: TimestampMs,
    env: &CheckEnv,
    job: &Job,
    tick: u32,
    domain: &str,
    server: Option<&ServerCheck>,
    note: &str,
) -> Vec<String> {
    let mut f = lead(ts, env.session, &job.link);
    f.extend([
        job.run.to_string(),
        job.id.to_string(),
        tick.to_string(),
        job.trigger.label().into(),
        domain.to_string(),
    ]);
    match server {
        Some(r) => f.extend([
            r.server.to_string(),
            opt(r.cached.rtt_ms().map(|v| format!("{v:.2}"))),
            r.cached.code(),
            opt(r.uncached.rtt_ms().map(|v| format!("{v:.2}"))),
            r.uncached.code(),
            r.csv_note(),
        ]),
        None => f.extend([
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            note.to_string(),
        ]),
    }
    f
}

/// The DNS check of a run: a series, or one full check.
pub(super) fn run_dns(env: CheckEnv, job: Job, domain: String, _busy: Busy) {
    let t0 = Instant::now();
    let mut tick = 0u32;
    let mut changed_tick = 1u32;
    let mut lines: Vec<DnsLine> = Vec::new();
    let mut answered: HashSet<IpAddr> = HashSet::new();
    let mut skipped: Vec<(IpAddr, &'static str)> = Vec::new();
    let mut note: Option<String> = None;
    let mut ran = false;
    loop {
        tick += 1;
        if tick > 1 && !wait_until(t0 + env.timing.tick * (tick - 1), &job, &env) {
            break;
        }
        ran = true;
        let ts = now_ms();
        let at_ms = env.timing.offset_ms(tick);
        let servers = fresh_servers(&env, &job.iface);
        let (wanted, skip) = dns_probe::plan(&servers);
        skipped = skip;

        let check = if job.series {
            let ask: Vec<IpAddr> = wanted
                .iter()
                .copied()
                .filter(|ip| !answered.contains(ip))
                .collect();
            if wanted.is_empty() {
                DnsCheck::nothing(&domain, dns_probe::NO_SERVER)
            } else if ask.is_empty() {
                break; // everything answered already
            } else {
                env.probe
                    .dns_check_with(&job.iface, &ask, &domain, env.timing.dns_options())
            }
        } else {
            env.probe.dns_check(&job.iface, &servers, &domain)
        };

        let mut changed = false;
        if check.servers.is_empty() {
            let why = check
                .note
                .clone()
                .unwrap_or_else(|| dns_probe::NO_SERVER.into());
            let row = dns_row(ts, &env, &job, tick, &domain, None, &why);
            env.row("active_dns", H_ACTIVE_DNS, &row);
            note = Some(why);
        } else {
            note = None;
            for sc in &check.servers {
                let row = dns_row(ts, &env, &job, tick, &domain, Some(sc), "");
                env.row("active_dns", H_ACTIVE_DNS, &row);
                match lines.iter_mut().find(|l| l.check.server == sc.server) {
                    Some(l) => {
                        if l.check.uncached.code() != sc.uncached.code() {
                            l.at_ms = at_ms;
                            changed = true;
                        }
                        l.check = sc.clone();
                    }
                    None => {
                        lines.push(DnsLine {
                            check: sc.clone(),
                            at_ms,
                        });
                        changed = true;
                    }
                }
                if sc.answered() && answered.insert(sc.server) {
                    changed = true;
                }
            }
        }
        if changed {
            changed_tick = tick;
        }
        let settled = !wanted.is_empty() && wanted.iter().all(|ip| answered.contains(ip));
        // a reason that will not go away (invalid domain, not available here) is not retried
        let permanent = check.servers.is_empty()
            && check
                .note
                .as_deref()
                .is_some_and(|n| n != dns_probe::NO_SERVER);
        if let Some(r) = lock(&env.state)
            .dns_checks
            .iter_mut()
            .find(|r| r.id == job.id)
        {
            r.tries = tick;
            r.lines = lines.clone();
            r.note = note.clone();
            r.skipped = skipped.clone();
        }
        (env.waker)();

        if !job.series || settled || permanent || !env.timing.go_on(tick, changed_tick) {
            break;
        }
    }
    finish_dns(&env, &job, &domain, lines, skipped, note, ran);
}

fn finish_dns(
    env: &CheckEnv,
    job: &Job,
    domain: &str,
    lines: Vec<DnsLine>,
    skipped: Vec<(IpAddr, &'static str)>,
    note: Option<String>,
    ran: bool,
) {
    let cancelled = job.cancel.load(Ordering::Relaxed) || env.stop.load(Ordering::Relaxed);
    let mut st = lock(&env.state);
    if !ran {
        st.dns_checks.retain(|r| r.id != job.id);
        drop(st);
        (env.waker)();
        return;
    }
    let reached_ms = lines.iter().map(|l| l.at_ms).max().unwrap_or(0);
    let check = DnsCheck {
        domain: domain.to_string(),
        servers: lines.iter().map(|l| l.check.clone()).collect(),
        skipped,
        note: if lines.is_empty() { note } else { None },
    };
    if let Some(r) = st.dns_checks.iter_mut().find(|r| r.id == job.id) {
        r.state = DnsCheckState::Done(check.clone());
    }
    if !cancelled {
        let level = if check.servers.is_empty()
            || check
                .servers
                .iter()
                .any(|s| !s.answered() || s.note().is_some())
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
                    "DNS check ({}) {}: {}{}",
                    job.trigger.label(),
                    job.bssid.short(),
                    check.summary(),
                    after(reached_ms)
                ),
            },
            MAX_LOG,
        );
    }
    drop(st);
    (env.waker)();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_restarts_with_every_change_and_has_a_cap() {
        let t = Timing::SETTLE;
        // nothing changes after tick 1: ticks 2 to 11 are the "10 more seconds"
        assert!(t.go_on(10, 1));
        assert!(!t.go_on(11, 1));
        // a change at tick 4 buys ticks up to 14
        assert!(t.go_on(13, 4));
        assert!(!t.go_on(14, 4));
        // however often it changes, the cap ends it
        assert!(t.go_on(59, 55));
        assert!(!t.go_on(60, 59));
        // a change tick that is ahead (cannot happen) does not wrap around into "far behind"
        assert!(t.go_on(3, 5));
    }

    struct OneNet;

    impl ConnectionMonitor for OneNet {
        fn current(&self, _iface: &str) -> BResult<Option<ConnectionInfo>> {
            Ok(None)
        }
        fn details(&self, _iface: &str) -> BResult<NetworkDetails> {
            Ok(NetworkDetails {
                dns: vec!["192.0.2.53".parse().unwrap()],
                ..NetworkDetails::default()
            })
        }
    }

    struct NoProbe;

    impl ActiveProbe for NoProbe {
        fn probe(&self, _iface: &str, _url: &str) -> ProbeOutcome {
            unreachable!("not used by this test")
        }
    }

    #[test]
    fn the_servers_of_an_adapter_that_is_gone_are_not_shown_as_the_details_of_the_new_one() {
        let env = CheckEnv {
            probe: Arc::new(NoProbe),
            connection: Arc::new(OneNet),
            state: Arc::new(Mutex::new(UiState::default())),
            sink: Arc::new(Mutex::new(None)),
            recording: None,
            adapter_gone: Arc::new(AtomicBool::new(false)),
            waker: Arc::new(|| {}),
            session: 0,
            timing: Timing::SETTLE,
            stop: Arc::new(AtomicBool::new(false)),
        };
        let dns: Vec<IpAddr> = vec!["192.0.2.53".parse().unwrap()];
        // the adapter is the selected one: the details are shown
        assert_eq!(fresh_servers(&env, "wlan0"), dns);
        assert!(lock(&env.state).details.is_some());
        // the adapter was changed meanwhile: the check still gets its servers, the screen keeps
        // what belongs to the new adapter
        lock(&env.state).details = None;
        env.adapter_gone.store(true, Ordering::Relaxed);
        assert_eq!(fresh_servers(&env, "wlan0"), dns);
        assert!(lock(&env.state).details.is_none());
    }

    #[test]
    fn ticks_are_one_second_apart_on_one_clock() {
        let t = Timing::SETTLE;
        assert_eq!(
            (t.offset_ms(1), t.offset_ms(2), t.offset_ms(4)),
            (0, 1000, 3000)
        );
        assert_eq!(after(0), "");
        assert_eq!(after(999), "");
        assert_eq!(after(3000), " (+3 s)");
    }
}
