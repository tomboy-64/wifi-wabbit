//! The checks after a connect are a series on one clock: HTTP and DNS try once per tick, the
//! HTTP check until it gets the expected code, the DNS check until every server answered the
//! uncached name; each try is a row. A manual check is one attempt.
//!
//! The probe is scripted and the ticks are short, so every test knows exactly what happens.

use std::time::Duration;

use wifi_wabbit_core::dns_probe::{DnsReply, NO_SERVER};
use wifi_wabbit_core::models::ProbeOutcome;
use wifi_wabbit_core::monitor::{DnsCheckState, ProbeState, ProbeTrigger, Timing};

mod common;
use common::*;

const START: &str = "at start";

fn http_done(r: &Rig, trigger: ProbeTrigger) -> Option<ProbeOutcome> {
    let st = r.mon.state.lock().unwrap();
    st.probes
        .iter()
        .find(|p| p.trigger == trigger)
        .and_then(|p| match &p.state {
            ProbeState::Done(o) => Some(o.clone()),
            _ => None,
        })
}

fn dns_done(r: &Rig, trigger: ProbeTrigger) -> bool {
    let st = r.mon.state.lock().unwrap();
    st.dns_checks
        .iter()
        .any(|c| c.trigger == trigger && matches!(c.state, DnsCheckState::Done(_)))
}

fn col<'a>(rows: &'a [Row], k: &str) -> Vec<&'a str> {
    rows.iter().map(|r| r[k].as_str()).collect()
}

#[test]
fn http_is_retried_silently_until_the_expected_code_and_every_try_is_a_row() {
    let probe = Scripted::new(vec![timeout(), code(504), code(504), ok204()], vec![]);
    let r = rig("http-ok", probe, quick(80), false);
    let last = wait_for(Duration::from_secs(15), || {
        http_done(&r, ProbeTrigger::Start)
    })
    .expect("the series did not end");
    assert_eq!(last, ok204());
    r.stop();

    let rows = r.rows("active_probes", START);
    assert_eq!(col(&rows, "tick"), ["1", "2", "3", "4"], "{rows:?}");
    assert_eq!(
        col(&rows, "outcome"),
        ["timeout", "response", "response", "ok"]
    );
    // every answer shows its code; the expected one stops the series
    assert_eq!(col(&rows, "status"), ["", "504", "504", "204"]);
    // one series: one run, one probe id, the clock of one tick per row
    assert_eq!(
        col(&rows, "run").iter().min(),
        col(&rows, "run").iter().max()
    );
    assert_eq!(
        col(&rows, "probe_id").iter().min(),
        col(&rows, "probe_id").iter().max()
    );
    // one clock: try 4 starts three ticks (80 ms) after try 1 – never earlier, however loaded
    // the machine is
    let ts: Vec<i64> = rows.iter().map(|r| r["ts_ms"].parse().unwrap()).collect();
    assert!(ts[3] - ts[0] >= 200, "{ts:?}");
    assert_eq!(
        r.probe.http_calls(),
        4,
        "no attempt after the expected code"
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn a_change_of_the_result_buys_a_new_window_and_a_series_that_never_settles_has_a_cap() {
    // window 4: 504 at tick 1, 418 from tick 2 on. The new code restarts the window, so the
    // series runs 4 ticks beyond tick 2 – without the restart it would have ended at tick 5.
    let probe = Scripted::new(vec![code(504), code(418)], vec![]);
    let r = rig("http-window", probe, quick(60), false);
    wait_for(Duration::from_secs(15), || {
        http_done(&r, ProbeTrigger::Start)
    })
    .expect("the series did not end");
    r.stop();
    let rows = r.rows("active_probes", START);
    assert_eq!(col(&rows, "status")[..2], ["504", "418"]);
    // changed at tick 2: tick 6 is 4 ticks later, the last one
    assert_eq!(rows.len(), 6, "{:?}", col(&rows, "status"));
    assert!(col(&rows, "outcome").iter().all(|o| *o == "response"));
    let _ = std::fs::remove_dir_all(&r.dir);

    // a result that flips every time never settles: the cap ends it
    let flip: Vec<ProbeOutcome> = (0..30)
        .map(|i| code(if i % 2 == 0 { 504 } else { 418 }))
        .collect();
    let r = rig("http-cap", Scripted::new(flip, vec![]), quick(30), false);
    wait_for(Duration::from_secs(15), || {
        http_done(&r, ProbeTrigger::Start)
    })
    .expect("the series did not end");
    r.stop();
    let rows = r.rows("active_probes", START);
    assert_eq!(rows.len(), 12, "the cap of the test clock");
    assert_eq!(rows.last().unwrap()["tick"], "12");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn a_broken_link_stays_broken_and_ends_with_its_last_row() {
    let probe = Scripted::new(vec![timeout()], vec![]);
    let r = rig("http-broken", probe, quick(40), false);
    let last = wait_for(Duration::from_secs(15), || {
        http_done(&r, ProbeTrigger::Start)
    })
    .expect("the series did not end");
    assert_eq!(last, timeout());
    r.stop();
    let rows = r.rows("active_probes", START);
    // 4 more ticks after the only "change" (the first result)
    assert_eq!(rows.len(), 5, "{:?}", col(&rows, "outcome"));
    assert!(col(&rows, "outcome").iter().all(|o| *o == "timeout"));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn a_slow_attempt_is_a_timeout_at_the_attempt_limit_not_later() {
    struct Slow;
    impl wifi_wabbit_core::traits::ActiveProbe for Slow {
        fn probe(&self, _: &str, _: &str) -> ProbeOutcome {
            std::thread::sleep(Duration::from_millis(900));
            ok204()
        }
    }
    let dir = std::env::temp_dir().join(format!("wabbit-series-slow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut src =
        wifi_wabbit_backend_sim::SimBackend::new(wifi_wabbit_backend_sim::Profile::Desktop)
            .sources();
    src.probe = std::sync::Arc::new(Slow);
    let timing = Timing {
        tick: Duration::from_millis(100),
        attempt: Duration::from_millis(150),
        first_attempt: Duration::from_millis(150),
        window_ticks: 2,
        cap_ticks: 5,
    };
    let mon = wifi_wabbit_core::monitor::Monitor::spawn_with(
        src,
        dir.clone(),
        std::sync::Arc::new(|| {}),
        timing,
    );
    let outcome = wait_for(Duration::from_secs(15), || {
        let st = mon.state.lock().unwrap();
        st.probes.iter().find_map(|p| match &p.state {
            ProbeState::Done(o) if p.trigger == ProbeTrigger::Start => Some(o.clone()),
            _ => None,
        })
    })
    .expect("the series did not end");
    assert_eq!(outcome, ProbeOutcome::Timeout { after_ms: 150 });
    let _ = std::fs::remove_dir_all(&dir);
}

/// Ticks of 100 ms, the first attempt may take 3 s, the others 100 ms; a long window.
fn slow_first(window_ticks: u32) -> Timing {
    Timing {
        tick: Duration::from_millis(100),
        attempt: Duration::from_millis(100),
        first_attempt: Duration::from_millis(3000),
        window_ticks,
        cap_ticks: 60,
    }
}

fn start_ms(row: &Row) -> i64 {
    row["ts_ms"].parse().unwrap()
}

#[test]
fn the_first_attempt_is_not_cut_at_a_tick_and_keeps_its_real_time() {
    // the first request answers after 800 ms with the expected code; the tries of the next
    // ticks (504) start on the clock without waiting for it
    let slow_ok = ProbeOutcome::Ok {
        rtt_ms: 800,
        status: 204,
    };
    let probe = Scripted::new(vec![slow_ok.clone(), code(504)], vec![]);
    probe.set_http_delays_ms(vec![800]);
    let r = rig("http-slow-first", probe.clone(), slow_first(30), false);
    let last = wait_for(Duration::from_secs(15), || {
        http_done(&r, ProbeTrigger::Start)
    })
    .expect("the series did not end");
    assert_eq!(last, slow_ok, "the real answer of the first try ends it");
    r.stop();

    let rows = r.rows("active_probes", START);
    let first = rows.iter().find(|d| d["tick"] == "1").expect("tick 1");
    assert_eq!(first["outcome"], "ok");
    assert_eq!(
        first["duration_ms"], "800",
        "its real time, not a cut at 100 ms"
    );
    let second = rows.iter().find(|d| d["tick"] == "2").expect("tick 2");
    // tick 2 went out on the clock while tick 1 was still running, and ended before it
    let (t1, t2) = (start_ms(first), start_ms(second));
    assert!(
        (100..700).contains(&(t2 - t1)),
        "tick 2 started {} ms after tick 1",
        t2 - t1
    );
    assert_ne!(
        rows[0]["tick"],
        "1",
        "the row of tick 1 comes when it ends: {:?}",
        col(&rows, "tick")
    );
    assert!(
        rows.iter()
            .filter(|d| d["tick"] != "1")
            .all(|d| d["outcome"] == "response")
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn whichever_try_gets_the_expected_code_first_ends_the_series_and_the_other_still_has_its_row() {
    // the first request is slow and says 504; the second, on the next tick, is answered at once
    let slow_504 = ProbeOutcome::Response {
        status: 504,
        rtt_ms: 700,
    };
    let probe = Scripted::new(vec![slow_504, ok204()], vec![]);
    probe.set_http_delays_ms(vec![700]);
    let r = rig("http-second-wins", probe.clone(), slow_first(30), false);
    let last = wait_for(Duration::from_secs(15), || {
        http_done(&r, ProbeTrigger::Start)
    })
    .expect("the series did not end");
    assert_eq!(
        last,
        ok204(),
        "tick 2 ended it, long before tick 1 answered"
    );
    // the row of the slow first try is still written when it ends – with its own result
    let rows = wait_for(Duration::from_secs(10), || {
        let rows = r.rows("active_probes", START);
        (rows.len() == 2).then_some(rows)
    })
    .expect("the first try never got its row");
    r.stop();
    assert_eq!(col(&rows, "tick"), ["2", "1"], "{rows:?}");
    assert_eq!(col(&rows, "outcome"), ["ok", "response"]);
    assert_eq!(rows[1]["duration_ms"], "700");
    assert_eq!(
        probe.http_calls(),
        2,
        "nothing was started after the expected code"
    );
    // the late result does not replace the one that ended the series
    assert_eq!(http_done(&r, ProbeTrigger::Start), Some(ok204()));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn the_first_attempt_has_a_limit_of_its_own_and_a_cut_one_is_a_timeout_row() {
    let probe = Scripted::new(vec![ok204(), code(504)], vec![]);
    probe.set_http_delays_ms(vec![1500]); // the first try would answer after 1.5 s
    let timing = Timing {
        first_attempt: Duration::from_millis(300),
        ..slow_first(6)
    };
    let r = rig("http-first-cut", probe, timing, false);
    wait_for(Duration::from_secs(15), || {
        http_done(&r, ProbeTrigger::Start)
    })
    .expect("the series did not end");
    std::thread::sleep(Duration::from_millis(1800)); // the cut request ends in the background
    r.stop();
    let rows = r.rows("active_probes", START);
    let first = rows.iter().find(|d| d["tick"] == "1").expect("tick 1");
    assert_eq!(first["outcome"], "timeout");
    assert_eq!(first["duration_ms"], "300");
    assert_eq!(
        rows.iter().filter(|d| d["tick"] == "1").count(),
        1,
        "the answer that came after the cut is not a second row"
    );
    assert!(
        rows.iter().all(|d| d["outcome"] != "ok"),
        "{:?}",
        col(&rows, "outcome")
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn the_manual_check_is_one_attempt_with_the_normal_checks() {
    let probe = Scripted::new(vec![ok204()], vec![]);
    let r = rig("manual", probe.clone(), quick(60), false);
    wait_for(Duration::from_secs(15), || {
        (http_done(&r, ProbeTrigger::Start).is_some() && dns_done(&r, ProbeTrigger::Start))
            .then_some(())
    })
    .expect("no check at start");
    probe.set_http(vec![code(504)]);
    r.mon.settings.lock().unwrap().check_now = true;
    wait_for(Duration::from_secs(10), || {
        http_done(&r, ProbeTrigger::Manual)
    })
    .expect("no manual HTTP check");
    wait_for(Duration::from_secs(10), || {
        dns_done(&r, ProbeTrigger::Manual).then_some(())
    })
    .expect("no manual DNS check");
    r.stop();

    // not retried although 504 is not the expected code
    let http = r.rows("active_probes", "manual");
    assert_eq!(col(&http, "tick"), ["1"]);
    assert_eq!(col(&http, "outcome"), ["response"]);
    // all three queries, one row per server
    let dns = r.rows("active_dns", "manual");
    assert_eq!(col(&dns, "tick"), ["1", "1"], "{dns:?}");
    assert_eq!(col(&dns, "server"), [DNS1, DNS2]);
    assert!(
        dns.iter()
            .all(|d| !d["cached_ms"].is_empty() && !d["cached_result"].is_empty())
    );
    let calls = probe.dns_calls.lock().unwrap();
    let manual = calls.last().unwrap();
    assert!(!manual.1.uncached_only, "{manual:?}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn dns_asks_only_the_servers_that_have_not_answered_the_uncached_name() {
    let probe = Scripted::new(
        vec![ok204()],
        vec![
            (
                DNS1,
                vec![DnsReply::Timeout, DnsReply::Timeout, answer(31.5)],
            ),
            (DNS2, vec![answer(12.0)]),
        ],
    );
    let r = rig("dns-series", probe.clone(), quick(60), false);
    wait_for(Duration::from_secs(15), || {
        dns_done(&r, ProbeTrigger::Start).then_some(())
    })
    .expect("the DNS series did not end");
    r.stop();

    let rows = r.rows("active_dns", START);
    // tick 1 asks both, then only the first server until it answers at tick 3
    assert_eq!(col(&rows, "tick"), ["1", "1", "2", "3"], "{rows:?}");
    assert_eq!(col(&rows, "server"), [DNS1, DNS2, DNS1, DNS1]);
    assert_eq!(
        col(&rows, "uncached_result"),
        ["timeout", "NXDOMAIN", "timeout", "NXDOMAIN"]
    );
    // the cached name is not asked in a series: empty cells, and the check says so
    assert!(
        rows.iter()
            .all(|d| d["cached_ms"].is_empty() && d["cached_result"].is_empty())
    );
    assert!(rows.iter().all(|d| d["check_id"] == rows[0]["check_id"]));
    let calls = probe.dns_calls.lock().unwrap();
    let asked: Vec<Vec<String>> = calls
        .iter()
        .take(3)
        .map(|(s, _)| s.iter().map(|i| i.to_string()).collect())
        .collect();
    assert_eq!(asked, [vec![DNS1, DNS2], vec![DNS1], vec![DNS1]]);
    assert!(calls.iter().take(3).all(|(_, o)| o.uncached_only));
    // the series ended as soon as everybody had answered: nothing was asked after tick 3
    assert_eq!(calls.iter().filter(|(s, _)| s.len() == 1).count(), 2);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn a_server_that_never_answers_keeps_the_series_to_its_window_and_stays_red() {
    let probe = Scripted::new(
        vec![ok204()],
        vec![(DNS1, vec![DnsReply::Timeout]), (DNS2, vec![answer(9.0)])],
    );
    let r = rig("dns-dead", probe, quick(40), false);
    wait_for(Duration::from_secs(15), || {
        dns_done(&r, ProbeTrigger::Start).then_some(())
    })
    .expect("the DNS series did not end");
    r.stop();
    let rows = r.rows("active_dns", START);
    // tick 1: both (the second one answers = a change), then the first alone for 4 more ticks
    assert_eq!(
        col(&rows, "tick"),
        ["1", "1", "2", "3", "4", "5"],
        "{rows:?}"
    );
    assert_eq!(rows.last().unwrap()["server"], DNS1);
    assert_eq!(rows.last().unwrap()["uncached_result"], "timeout");
    let st = r.mon.state.lock().unwrap();
    let rec = st
        .dns_checks
        .iter()
        .find(|c| c.trigger == ProbeTrigger::Start)
        .unwrap();
    let DnsCheckState::Done(check) = &rec.state else {
        unreachable!()
    };
    assert_eq!(check.servers.len(), 2);
    assert!(!check.servers[0].answered() && check.servers[1].answered());
    drop(st);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn without_a_dns_server_there_is_a_row_with_the_reason_and_no_server() {
    let r = rig(
        "dns-none",
        Scripted::new(vec![ok204()], vec![]),
        quick(40),
        true,
    );
    wait_for(Duration::from_secs(15), || {
        dns_done(&r, ProbeTrigger::Start).then_some(())
    })
    .expect("the DNS check did not end");
    r.stop();
    let rows = r.rows("active_dns", START);
    assert!(
        !rows.is_empty(),
        "a check that could not ask anybody is still a row"
    );
    for (i, d) in rows.iter().enumerate() {
        assert_eq!(d["tick"], (i + 1).to_string());
        assert_eq!(d["server"], "");
        assert_eq!(d["note"], NO_SERVER);
        assert!(
            [
                "cached_ms",
                "cached_result",
                "uncached_ms",
                "uncached_result"
            ]
            .iter()
            .all(|k| d[*k].is_empty())
        );
    }
    assert!(
        r.probe.dns_calls.lock().unwrap().is_empty(),
        "nobody to ask"
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn a_stop_waits_for_the_series_that_is_still_running() {
    // 7 rows, 400 ms apart: the recording is stopped after the first one
    let probe = Scripted::new(vec![code(504)], vec![]);
    let timing = Timing {
        tick: Duration::from_millis(400),
        attempt: Duration::from_millis(300),
        first_attempt: Duration::from_millis(300),
        window_ticks: 6,
        cap_ticks: 12,
    };
    let r = rig("stop", probe, timing, false);
    wait_for(Duration::from_secs(15), || {
        (!r.rows("active_probes", START).is_empty()).then_some(())
    })
    .expect("no first row");
    r.mon.settings.lock().unwrap().recording = false;
    let stopped = wait_for(Duration::from_secs(5), || {
        r.mon
            .state
            .lock()
            .unwrap()
            .recording_span
            .clone()
            .and_then(|s| s.to)
    })
    .expect("the stop was not noticed");
    wait_for(Duration::from_secs(15), || {
        http_done(&r, ProbeTrigger::Start)
    })
    .expect("the series did not end");
    std::thread::sleep(Duration::from_millis(1200));
    let rows = r.rows("active_probes", START);
    assert_eq!(
        rows.len(),
        7,
        "the rest of the series was written: {rows:?}"
    );
    let late = rows
        .iter()
        .filter(|d| d["ts_ms"].parse::<i64>().unwrap() > stopped)
        .count();
    assert!(late >= 1, "rows after the stop: {late}");
    let _ = std::fs::remove_dir_all(&r.dir);
}
