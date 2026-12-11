//! The automatic online check must also run for the first connection (program start), not only after a roam.

use std::sync::Arc;
use std::time::Duration;

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::monitor::{Monitor, ProbeState, ProbeTrigger};
use wifi_wabbit_core::sink::H_ACTIVE_PROBES;

mod common;
use common::{gated, read_table, record_then_connect, wait_for};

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
fn all_networks_are_remembered_and_present_until_a_scan_misses_them() {
    let mon = spawn();
    let aps = wait_for(Duration::from_secs(10), || {
        let st = mon.state.lock().unwrap();
        (!st.known_aps.is_empty()).then(|| st.known_aps.clone())
    })
    .expect("no access points remembered");
    assert!(
        aps.windows(2).all(|w| w[0].ap.rssi_dbm >= w[1].ap.rssi_dbm),
        "sorted by signal"
    );
    // our network (with its alternatives) and the others are in one list
    let own = aps
        .iter()
        .filter(|k| k.ap.ssid.as_deref() == Some("Corp-WiFi"))
        .count();
    assert!(own >= 3, "{own}");
    assert!(
        aps.iter()
            .any(|k| k.ap.ssid.as_deref() != Some("Corp-WiFi")),
        "no other network"
    );
    // the simulation lists every AP in every scan: all of them are present
    assert!(aps.iter().all(|k| k.present()), "{aps:?}");
}

#[test]
fn the_http_check_has_its_own_csv_with_its_own_resolution_time() {
    let dir = std::env::temp_dir().join(format!("wabbit-http-csv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (src, gate) = gated(None, false);
    let mon = Monitor::spawn(src, dir.clone(), Arc::new(|| {}));
    record_then_connect(&mon, &gate);
    let csv = wait_for(Duration::from_secs(20), || {
        let st = mon.state.lock().unwrap();
        st.csv_files
            .iter()
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().ends_with("_active_probes.csv"))
            })
            .cloned()
    })
    .expect("no active_probes CSV");
    mon.settings.lock().unwrap().recording = false; // flush and close
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(
        std::fs::read_to_string(&csv).unwrap().lines().next(),
        Some(H_ACTIVE_PROBES)
    );
    let (header, rows) = read_table(&dir, "active_probes");
    assert_eq!(header.join(","), H_ACTIVE_PROBES);
    // one row per try; the simulated probe sometimes needs a second one
    assert!(!rows.is_empty(), "{rows:?}");
    assert_eq!(rows[0]["tick"], "1");
    let r = &rows[0];
    // the key of the check: this start, the run, the HTTP check's own number, the try
    assert!(r["session"].parse::<i64>().unwrap() > 1_000_000_000_000);
    assert!(r["run"].parse::<u64>().is_ok() && r["probe_id"].parse::<u64>().is_ok());
    // every outcome knows how long it took; the status exists only with a valid answer
    assert!(r["duration_ms"].parse::<u32>().is_ok(), "{r:?}");
    match r["outcome"].as_str() {
        "ok" => {
            assert_eq!(r["status"], "204", "{r:?}"); // the simulated check hits generate_204
            // an answered check carries the resolution time it measured itself
            assert!(r["dns_ms"].parse::<u32>().is_ok(), "{r:?}");
        }
        // any other answer keeps its code
        "response" => assert_eq!(r["status"], "503", "{r:?}"),
        _ => assert_eq!(r["status"], "", "{r:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}
