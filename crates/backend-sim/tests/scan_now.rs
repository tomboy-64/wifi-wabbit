//! "Scan now!": the one request that makes the program ask the platform for a scan. The monitor
//! takes it once, the platform's answer is shown (log line and a note for the card), and a scan
//! the platform took is marked in the recording's `events` table – an active scan can disturb what
//! the passive tables show, and a reader has to be able to see when it happened.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::models::ApEntry;
use wifi_wabbit_core::models::now_ms;
use wifi_wabbit_core::monitor::{LogLevel, Monitor};
use wifi_wabbit_core::scan_guard::GRACE_MS;
use wifi_wabbit_core::traits::{BResult, BackendError, ScanLimit, WifiScanner};

mod common;
use common::{read_table, wait_for};

fn spawn(tag: &str, sim: &SimBackend) -> (Monitor, PathBuf) {
    let dir = std::env::temp_dir().join(format!("wabbit-scan-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mon = Monitor::spawn(sim.sources(), dir.clone(), Arc::new(|| {}));
    wait_for(Duration::from_secs(10), || {
        mon.state.lock().unwrap().connection.is_some().then_some(())
    })
    .expect("not connected");
    (mon, dir)
}

fn record(mon: &Monitor) {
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
}

fn press(mon: &Monitor) {
    mon.settings.lock().unwrap().scan_now = true;
    wait_for(Duration::from_secs(5), || {
        (!mon.settings.lock().unwrap().scan_now).then_some(())
    })
    .expect("the worker did not take the request");
}

#[test]
fn the_button_asks_the_platform_once_and_a_recording_marks_it_in_events() {
    let sim = SimBackend::new(Profile::Desktop);
    let (mon, dir) = spawn("once", &sim);
    record(&mon);
    press(&mon);
    let note = wait_for(Duration::from_secs(5), || {
        mon.state.lock().unwrap().scan_request.clone()
    })
    .expect("no note for the card");
    assert!(note.ok, "{note:?}");
    // the request is taken and cleared, not repeated by the next rounds
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(sim.scan_requests(), 1);

    let st = mon.state.lock().unwrap();
    assert!(
        st.log
            .iter()
            .any(|l| l.level == LogLevel::Info && l.text.contains("Scan requested")),
        "{:?}",
        st.log
    );
    drop(st);

    let (_, events) = wait_for(Duration::from_secs(5), || {
        let t = read_table(&dir, "events");
        t.1.iter().any(|r| r["kind"] == "scan_request").then_some(t)
    })
    .expect("no scan_request row in events");
    let rows: Vec<_> = events
        .iter()
        .filter(|r| r["kind"] == "scan_request")
        .collect();
    assert_eq!(rows.len(), 1);
    let r = rows[0];
    assert!(r["detail"].contains("Scan now!"), "{r:?}");
    // a row of the link it happened on: session and association are filled like for any event
    assert!(!r["session"].is_empty() && !r["ts_ms"].is_empty(), "{r:?}");
    assert!(r["reason_domain"].is_empty() && r["reason_value"].is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_press_without_a_recording_is_in_the_log_and_the_note_only() {
    let sim = SimBackend::new(Profile::Desktop);
    let (mon, dir) = spawn("no-rec", &sim);
    press(&mon);
    assert!(
        wait_for(Duration::from_secs(5), || {
            mon.state.lock().unwrap().scan_request.clone()
        })
        .expect("no note")
        .ok
    );
    assert_eq!(sim.scan_requests(), 1);
    assert!(read_table(&dir, "events").1.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A scanner that refuses every scan with the given error.
struct Refusing {
    inner: Arc<dyn WifiScanner>,
    error: BackendError,
    limit: ScanLimit,
}

impl WifiScanner for Refusing {
    fn cached_results(&self, iface: &str) -> BResult<Vec<ApEntry>> {
        self.inner.cached_results(iface)
    }
    fn request_scan(&self, _iface: &str) -> BResult<()> {
        Err(self.error.clone())
    }
    fn scan_limit(&self) -> ScanLimit {
        self.limit
    }
}

/// A scanner that does not override `request_scan` at all.
struct Passive(Arc<dyn WifiScanner>);

impl WifiScanner for Passive {
    fn cached_results(&self, iface: &str) -> BResult<Vec<ApEntry>> {
        self.0.cached_results(iface)
    }
}

fn spawn_with_scanner(
    tag: &str,
    scanner: impl FnOnce(Arc<dyn WifiScanner>) -> Arc<dyn WifiScanner>,
) -> (Monitor, PathBuf) {
    let dir = std::env::temp_dir().join(format!("wabbit-scan-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut src = SimBackend::new(Profile::Desktop).sources();
    src.scanner = scanner(src.scanner.clone());
    let mon = Monitor::spawn(src, dir.clone(), Arc::new(|| {}));
    wait_for(Duration::from_secs(10), || {
        mon.state.lock().unwrap().connection.is_some().then_some(())
    })
    .expect("not connected");
    (mon, dir)
}

#[test]
fn a_refused_scan_is_a_warning_and_a_note_and_not_a_row_of_the_recording() {
    let (mon, dir) = spawn_with_scanner("refused", |inner| {
        Arc::new(Refusing {
            inner,
            error: BackendError::PermissionDenied("needs CAP_NET_ADMIN".into()),
            limit: ScanLimit::None,
        })
    });
    record(&mon);
    press(&mon);
    let note = wait_for(Duration::from_secs(5), || {
        mon.state.lock().unwrap().scan_request.clone()
    })
    .expect("no note");
    assert!(!note.ok);
    assert!(
        note.text.contains("Scan not started") && note.text.contains("CAP_NET_ADMIN"),
        "{note:?}"
    );
    let st = mon.state.lock().unwrap();
    assert!(
        st.log
            .iter()
            .any(|l| l.level == LogLevel::Warn && l.text.contains("Scan not started")),
        "{:?}",
        st.log
    );
    drop(st);
    std::thread::sleep(Duration::from_millis(1000));
    assert!(
        read_table(&dir, "events")
            .1
            .iter()
            .all(|r| r["kind"] != "scan_request"),
        "a scan that did not happen is no marker"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_platform_without_a_scan_says_so() {
    let (mon, dir) = spawn_with_scanner("passive", |inner| Arc::new(Passive(inner)));
    press(&mon);
    let note = wait_for(Duration::from_secs(5), || {
        mon.state.lock().unwrap().scan_request.clone()
    })
    .expect("no note");
    assert!(!note.ok);
    assert!(note.text.contains("cannot start a scan"), "{note:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// How long the card is told to grey the button out, from now (ms), once the worker has set it.
fn blocked_for(mon: &Monitor) -> Option<i64> {
    let until = mon.state.lock().unwrap().scan_blocked_until?;
    Some(until - now_ms())
}

#[test]
fn a_taken_request_greys_the_button_out_for_the_limit_and_the_grace_and_a_second_press_is_not_passed_on()
 {
    let sim = SimBackend::new(Profile::Desktop);
    sim.set_scan_limit(ScanLimit::Pause(Duration::from_millis(500)));
    let (mon, dir) = spawn("pause", &sim);
    assert_eq!(blocked_for(&mon), None, "nothing pressed, nothing waits");
    press(&mon);
    let left = wait_for(Duration::from_secs(5), || blocked_for(&mon)).expect("not greyed out");
    // 0.5 s of the limit and the grace, a little of it gone by now
    assert!(
        left > 500 + GRACE_MS - 1_500 && left <= 500 + GRACE_MS,
        "{left} ms"
    );
    // a press that reaches the worker anyway (two frames, an old request) is not passed on
    press(&mon);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(sim.scan_requests(), 1);
    // after the wait the platform is asked again
    std::thread::sleep(Duration::from_millis(500 + GRACE_MS as u64));
    press(&mon);
    wait_for(Duration::from_secs(5), || {
        (sim.scan_requests() == 2).then_some(())
    })
    .expect("the press after the wait was not passed on");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_refused_request_greys_the_button_out_for_one_period_of_the_limit_and_the_grace() {
    let (mon, dir) = spawn_with_scanner("refused-wait", |inner| {
        Arc::new(Refusing {
            inner,
            error: BackendError::Io(
                "Scanning not allowed immediately following previous scan".into(),
            ),
            limit: ScanLimit::Pause(Duration::from_secs(10)),
        })
    });
    press(&mon);
    let left = wait_for(Duration::from_secs(5), || blocked_for(&mon)).expect("not greyed out");
    assert!(
        left > 10_000 + GRACE_MS - 1_500 && left <= 10_000 + GRACE_MS,
        "{left} ms"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_platform_without_a_known_limit_never_greys_the_button_out() {
    let sim = SimBackend::new(Profile::Desktop);
    sim.set_scan_limit(ScanLimit::None);
    let (mon, dir) = spawn("nolimit", &sim);
    press(&mon);
    press(&mon);
    wait_for(Duration::from_secs(5), || {
        (sim.scan_requests() == 2).then_some(())
    })
    .expect("both presses should reach the platform");
    assert_eq!(blocked_for(&mon), None);
    let _ = std::fs::remove_dir_all(&dir);
}
