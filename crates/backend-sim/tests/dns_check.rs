//! The active DNS check runs together with the HTTP check – at start, after every connect and AP
//! change (a series that asks the uncached name until every server answered), and on demand
//! through one "check" request (one full check: cached and uncached) – but is ticked separately
//! and goes to its own CSV file, never into the passive tables. What was started together shares
//! a `run`, so the Online-check table can show it in one row. `series.rs` has the retry rules.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::dns_probe::DnsReply;
use wifi_wabbit_core::monitor::{
    DnsCheckRecord, DnsCheckState, Monitor, ProbeState, ProbeTrigger, check_runs,
};
use wifi_wabbit_core::sink::H_ACTIVE_DNS;

mod common;
use common::{gated, read_table, record_then_connect, wait_for};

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

fn done(mon: &Monitor, trigger: ProbeTrigger) -> Option<DnsCheckRecord> {
    let st = mon.state.lock().unwrap();
    st.dns_checks
        .iter()
        .find(|r| r.trigger == trigger && matches!(r.state, DnsCheckState::Done(_)))
        .cloned()
}

#[test]
fn the_first_connection_gets_a_dns_check_that_asks_every_server() {
    // Recording on before the connection appears, so the first row of the first check is written.
    let dir = std::env::temp_dir().join(format!("wabbit-dns-start-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (src, gate) = gated(None, false);
    let mon = Monitor::spawn(src, dir.clone(), Arc::new(|| {}));
    record_then_connect(&mon, &gate);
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
        // a series asks the uncached name only: an answer, or a timeout that kept coming
        assert_eq!(s.cached, DnsReply::NotAsked, "{s:?}");
        assert!(
            matches!(s.uncached, DnsReply::Answer { .. } | DnsReply::Timeout),
            "{s:?}"
        );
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
    // CSV: its own file, one row per server and tick, header as documented
    let csv = wait_for(Duration::from_secs(5), || {
        let st = mon.state.lock().unwrap();
        st.csv_files
            .iter()
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().ends_with("_active_dns.csv"))
            })
            .cloned()
    })
    .expect("no active_dns CSV");
    mon.settings.lock().unwrap().recording = false; // flush and close
    std::thread::sleep(Duration::from_millis(700));
    let text = std::fs::read_to_string(&csv).unwrap();
    assert_eq!(text.lines().next(), Some(H_ACTIVE_DNS));
    let (header, rows) = read_table(&dir, "active_dns");
    assert_eq!(header.join(","), H_ACTIVE_DNS);
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|r| r["trigger"] == "at start")
        .collect();
    // the first tick asks both servers; the series goes on only for one that did not answer
    assert!(rows.len() >= 2, "{rows:?}");
    assert_eq!(
        (rows[0]["tick"].as_str(), rows[1]["tick"].as_str()),
        ("1", "1")
    );
    // one check: both servers share session, run, check id, start time, BSSID, trigger and domain
    for k in [
        "session", "run", "check_id", "ts_ms", "bssid", "trigger", "domain",
    ] {
        assert_eq!(rows[0][k], rows[1][k], "{k}: {rows:?}");
    }
    assert!(rows.iter().all(|r| r["domain"] == "google.com"), "{rows:?}");
    assert_eq!(rows[0]["server"], "10.20.0.53");
    assert_eq!(rows[1]["server"], "10.20.0.54");
    // the response code of the uncached name always, its time where there is an answer; the
    // cached name is not asked in a series
    for r in &rows {
        assert!(!r["uncached_result"].is_empty(), "{r:?}");
        assert!(
            r["cached_ms"].is_empty() && r["cached_result"].is_empty(),
            "{r:?}"
        );
        if r["uncached_result"] == "NXDOMAIN" {
            assert!(r["uncached_ms"].parse::<f32>().is_ok(), "{r:?}");
        }
    }
    // never in a passive table
    let files: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !files.iter().any(|f| f.ends_with("_active_probes.csv")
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
        s.check_now = true;
    }
    let rec = wait_for(Duration::from_secs(10), || done(&mon, ProbeTrigger::Manual))
        .expect("no manual DNS check");
    assert_eq!(rec.domain, "example.org");
    assert!(
        !mon.settings.lock().unwrap().check_now,
        "the worker clears the request"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn both_checks_off_means_nothing_runs_at_start() {
    let (mon, dir) = spawn("off");
    {
        let mut s = mon.settings.lock().unwrap();
        s.probe_enabled = false;
        s.dns_enabled = false;
    }
    std::thread::sleep(Duration::from_millis(3500));
    let st = mon.state.lock().unwrap();
    assert!(
        st.connection.is_some(),
        "the simulation should be connected by now"
    );
    assert!(st.dns_checks.is_empty(), "{:?}", st.dns_checks);
    assert!(st.probes.is_empty(), "{:?}", st.probes);
    drop(st);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_dns_switch_leaves_the_http_check_alone() {
    let (mon, dir) = spawn("dns-off");
    mon.settings.lock().unwrap().dns_enabled = false;
    wait_for(Duration::from_secs(20), || {
        let st = mon.state.lock().unwrap();
        st.probes
            .iter()
            .any(|p| matches!(p.state, ProbeState::Done(_)))
            .then_some(())
    })
    .expect("the HTTP check did not run");
    assert!(
        mon.state.lock().unwrap().dns_checks.is_empty(),
        "the DNS check is switched off"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_http_switch_leaves_the_dns_check_alone() {
    let (mon, dir) = spawn("http-off");
    mon.settings.lock().unwrap().probe_enabled = false;
    wait_for(Duration::from_secs(20), || done(&mon, ProbeTrigger::Start))
        .expect("the DNS check did not run");
    let st = mon.state.lock().unwrap();
    assert!(st.probes.is_empty(), "the HTTP check is switched off");
    assert!(
        st.visits.iter().all(|v| v.probe == ProbeState::Off),
        "no HTTP check, so no result on the roaming timeline"
    );
    drop(st);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_check_button_with_nothing_ticked_runs_nothing() {
    let (mon, dir) = spawn("nothing-ticked");
    {
        let mut s = mon.settings.lock().unwrap();
        s.probe_enabled = false;
        s.dns_enabled = false;
    }
    wait_for(Duration::from_secs(10), || {
        let st = mon.state.lock().unwrap();
        st.connection.is_some().then_some(())
    })
    .expect("not connected");
    mon.settings.lock().unwrap().check_now = true;
    wait_for(Duration::from_secs(5), || {
        (!mon.settings.lock().unwrap().check_now).then_some(())
    })
    .expect("the worker did not take the request");
    std::thread::sleep(Duration::from_millis(500));
    let st = mon.state.lock().unwrap();
    assert!(st.probes.is_empty(), "{:?}", st.probes);
    assert!(st.dns_checks.is_empty(), "{:?}", st.dns_checks);
    drop(st);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_check_button_runs_only_the_ticked_checks() {
    let (mon, dir) = spawn("only-dns");
    {
        let mut s = mon.settings.lock().unwrap();
        s.probe_enabled = false;
        s.dns_enabled = true;
    }
    wait_for(Duration::from_secs(10), || {
        let st = mon.state.lock().unwrap();
        st.connection.is_some().then_some(())
    })
    .expect("not connected");
    mon.settings.lock().unwrap().check_now = true;
    let rec = wait_for(Duration::from_secs(10), || done(&mon, ProbeTrigger::Manual))
        .expect("no manual DNS check");
    let st = mon.state.lock().unwrap();
    assert!(st.probes.is_empty(), "the HTTP check was not ticked");
    let runs = check_runs(&st);
    let manual = runs
        .iter()
        .find(|r| r.trigger == ProbeTrigger::Manual)
        .expect("a row for the manual run");
    assert_eq!(manual.run, rec.run);
    assert!(manual.http.is_none() && manual.dns.is_some());
    drop(st);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn http_and_dns_started_together_stand_in_one_row() {
    let (mon, dir) = spawn("one-row");
    wait_for(Duration::from_secs(10), || {
        let st = mon.state.lock().unwrap();
        st.details
            .as_ref()
            .filter(|d| !d.dns.is_empty())
            .map(|_| ())
    })
    .expect("no network details");
    mon.settings.lock().unwrap().check_now = true;
    let (http, dns) = wait_for(Duration::from_secs(10), || {
        let st = mon.state.lock().unwrap();
        let runs = check_runs(&st);
        let r = runs.iter().find(|r| r.trigger == ProbeTrigger::Manual)?;
        Some((r.http?.clone(), r.dns?.clone()))
    })
    .expect("no manual run with both checks");
    assert_eq!(http.run, dns.run);
    assert_eq!(http.bssid, dns.bssid);
    // the automatic run at start is a row of its own
    wait_for(Duration::from_secs(10), || done(&mon, ProbeTrigger::Start)).expect("no start run");
    let st = mon.state.lock().unwrap();
    let runs = check_runs(&st);
    let start = runs
        .iter()
        .find(|r| r.trigger == ProbeTrigger::Start)
        .expect("a row for the start run");
    assert!(start.http.is_some() && start.dns.is_some());
    assert_ne!(start.run, http.run);
    drop(st);
    let _ = std::fs::remove_dir_all(&dir);
}
