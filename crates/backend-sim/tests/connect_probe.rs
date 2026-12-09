//! The automatic online check must also run for the first connection (program start), not only after a roam.

use std::sync::Arc;
use std::time::{Duration, Instant};

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::models::ProbeOutcome;
use wifi_wabbit_core::monitor::{Monitor, ProbeState, ProbeTrigger};

fn spawn() -> Monitor {
    let dir = std::env::temp_dir().join(format!(
        "wabbit-test-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    Monitor::spawn(
        SimBackend::new(Profile::Desktop).sources(),
        dir,
        Arc::new(|| {}),
    )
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

#[test]
fn first_connection_at_start_gets_an_online_check() {
    let mon = spawn();
    let rec = wait_for(Duration::from_secs(15), || {
        let st = mon.state.lock().unwrap();
        st.probes
            .iter()
            .find(|p| matches!(p.state, ProbeState::Done(_)))
            .cloned()
    })
    .expect("no online check ran for the first connection");
    assert_eq!(rec.trigger, ProbeTrigger::Start);

    let st = mon.state.lock().unwrap();
    // The first visit carries it, so the roaming table shows the result on the first row.
    let first = st.visits.first().expect("no visit");
    assert_eq!(first.probe_id, Some(rec.id));
    assert!(
        matches!(first.probe, ProbeState::Done(_)),
        "{:?}",
        first.probe
    );
    assert_eq!(first.bssid, rec.bssid);
    // and it is in the log under its trigger
    assert!(
        st.log
            .iter()
            .any(|l| l.text.starts_with("Online check (at start)")),
        "{:?}",
        st.log
    );
    // only one check for one connection (connect + state change must not double up)
    assert_eq!(
        st.probes
            .iter()
            .filter(|p| p.trigger == ProbeTrigger::Start)
            .count(),
        1
    );
    drop(st);

    // The DNS time of the check is kept as fallback for the DNS counter (unless the lookup failed).
    if let ProbeState::Done(o) = rec.state {
        let st = mon.state.lock().unwrap();
        match o {
            ProbeOutcome::DnsError { .. } | ProbeOutcome::Timeout { .. } => {}
            _ => assert!(st.dns_probe.is_some()),
        }
    }
}

#[test]
fn switched_off_check_stays_off_at_start() {
    let mon = spawn();
    mon.settings.lock().unwrap().probe_enabled = false;
    std::thread::sleep(Duration::from_millis(3500));
    let st = mon.state.lock().unwrap();
    assert!(
        st.connection.is_some(),
        "the simulation should be connected by now"
    );
    assert!(st.probes.is_empty(), "{:?}", st.probes);
}

#[test]
fn own_ssid_access_points_are_listed_with_a_last_seen_time() {
    let mon = spawn();
    let aps = wait_for(Duration::from_secs(10), || {
        let st = mon.state.lock().unwrap();
        (!st.own_aps.is_empty()).then(|| st.own_aps.clone())
    })
    .expect("no access points of the connected SSID");
    assert!(aps.len() >= 3, "{}", aps.len());
    assert!(
        aps.windows(2).all(|w| w[0].ap.rssi_dbm >= w[1].ap.rssi_dbm),
        "sorted by signal"
    );
    assert!(
        aps.iter()
            .all(|k| k.ap.ssid.as_deref() == Some("Corp-WiFi"))
    );
}
