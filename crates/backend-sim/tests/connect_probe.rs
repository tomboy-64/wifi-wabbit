//! The automatic online check must also run for the first connection (program start), not only after a roam.

use std::sync::Arc;
use std::time::{Duration, Instant};

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::monitor::{Monitor, ProbeState, ProbeTrigger};
use wifi_wabbit_core::sink::H_ACTIVE_PROBES;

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

#[test]
fn the_http_check_has_its_own_csv_with_its_own_resolution_time() {
    let dir = std::env::temp_dir().join(format!("wabbit-http-csv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mon = Monitor::spawn(
        SimBackend::new(Profile::Desktop).sources(),
        dir.clone(),
        Arc::new(|| {}),
    );
    mon.settings.lock().unwrap().recording = true;
    let csv = wait_for(Duration::from_secs(20), || {
        let st = mon.state.lock().unwrap();
        st.csv_files
            .iter()
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("active_probes_"))
            })
            .cloned()
    })
    .expect("no active_probes CSV");
    mon.settings.lock().unwrap().recording = false; // flush and close
    std::thread::sleep(Duration::from_millis(700));
    let text = std::fs::read_to_string(&csv).unwrap();
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some(H_ACTIVE_PROBES));
    let rows: Vec<Vec<&str>> = lines.map(|l| l.split(',').collect()).collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].len(), 6, "{:?}", rows[0]);
    // an answered check carries the resolution time it measured itself
    if rows[0][3] == "ok" {
        assert!(rows[0][5].parse::<u32>().is_ok(), "{:?}", rows[0]);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
