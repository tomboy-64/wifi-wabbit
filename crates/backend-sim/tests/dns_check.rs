//! The active DNS check (cached vs. uncached) runs with the automatic online check, on demand,
//! and goes to its own CSV file – never into the passive tables.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::monitor::{DnsCheckRecord, DnsCheckState, Monitor, ProbeTrigger};
use wifi_wabbit_core::sink::H_ACTIVE_DNS;

fn spawn(tag: &str) -> (Monitor, PathBuf) {
    let dir = std::env::temp_dir().join(format!("wabbit-dns-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mon = Monitor::spawn(
        SimBackend::new(Profile::Desktop).sources(),
        dir.clone(),
        Arc::new(|| {}),
    );
    (mon, dir)
}

fn wait_for<T>(timeout: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let t0 = Instant::now();
    while t0.elapsed() < timeout {
        if let Some(v) = f() {
            return Some(v);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

fn done(mon: &Monitor, trigger: ProbeTrigger) -> Option<DnsCheckRecord> {
    let st = mon.state.lock().unwrap();
    st.dns_checks
        .iter()
        .find(|r| r.trigger == trigger && matches!(r.state, DnsCheckState::Done(_)))
        .cloned()
}

#[test]
fn the_first_connection_gets_a_dns_check_that_asks_every_server() {
    let (mon, dir) = spawn("start");
    // Recording on from the start, so the row of the first check is written.
    mon.settings.lock().unwrap().recording = true;
    let rec = wait_for(Duration::from_secs(20), || done(&mon, ProbeTrigger::Start))
        .expect("no DNS check ran for the first connection");
    let DnsCheckState::Done(check) = &rec.state else {
        unreachable!()
    };
    assert_eq!(check.domain, "google.com");
    assert_eq!(
        check.servers.len(),
        2,
        "both DNS servers of the simulated lease"
    );
    for s in &check.servers {
        // either a pair of answers (cached is the faster one) or a pair of timeouts
        match (s.cached.rtt_ms(), s.uncached.rtt_ms()) {
            (Some(c), Some(u)) => assert!(c < u, "{c} vs {u}"),
            (None, None) => {}
            other => panic!("{other:?}"),
        }
    }
    // in the log under its trigger, once
    {
        let st = mon.state.lock().unwrap();
        assert!(
            st.log
                .iter()
                .any(|l| l.text.starts_with("DNS check (at start)")),
            "{:?}",
            st.log
        );
        assert_eq!(
            st.dns_checks
                .iter()
                .filter(|r| r.trigger == ProbeTrigger::Start)
                .count(),
            1
        );
    }
    // CSV: its own file, one row per server, header as documented
    let csv = wait_for(Duration::from_secs(5), || {
        let st = mon.state.lock().unwrap();
        st.csv_files
            .iter()
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("active_dns_"))
            })
            .cloned()
    })
    .expect("no active_dns CSV");
    mon.settings.lock().unwrap().recording = false; // flush and close
    std::thread::sleep(Duration::from_millis(700));
    let text = std::fs::read_to_string(&csv).unwrap();
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some(H_ACTIVE_DNS));
    let rows: Vec<&str> = lines.collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.iter().all(|r| r.contains(",google.com,")), "{rows:?}");
    assert!(rows[0].contains(",10.20.0.53,") && rows[1].contains(",10.20.0.54,"));
    // never in a passive table
    let files: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !files.iter().any(|f| f.starts_with("active_probes_")
            && std::fs::read_to_string(dir.join(f))
                .unwrap()
                .contains("google.com")),
        "{files:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_manual_dns_check_uses_the_domain_from_the_settings() {
    let (mon, dir) = spawn("manual");
    // wait for the connection (and with it the DNS servers) before asking
    wait_for(Duration::from_secs(10), || {
        let st = mon.state.lock().unwrap();
        st.details
            .as_ref()
            .filter(|d| !d.dns.is_empty())
            .map(|_| ())
    })
    .expect("no network details");
    {
        let mut s = mon.settings.lock().unwrap();
        s.dns_domain = "example.org".into();
        s.dns_now = true;
    }
    let rec = wait_for(Duration::from_secs(10), || done(&mon, ProbeTrigger::Manual))
        .expect("no manual DNS check");
    assert_eq!(rec.domain, "example.org");
    assert!(
        !mon.settings.lock().unwrap().dns_now,
        "the worker clears the request"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn switched_off_automatic_checks_leave_the_dns_check_off_too() {
    let (mon, dir) = spawn("off");
    mon.settings.lock().unwrap().probe_enabled = false;
    std::thread::sleep(Duration::from_millis(3500));
    let st = mon.state.lock().unwrap();
    assert!(
        st.connection.is_some(),
        "the simulation should be connected by now"
    );
    assert!(st.dns_checks.is_empty(), "{:?}", st.dns_checks);
    drop(st);
    let _ = std::fs::remove_dir_all(&dir);
}
