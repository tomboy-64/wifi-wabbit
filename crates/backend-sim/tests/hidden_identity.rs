//! The platform hides the Wi-Fi name and the access point (Windows 11 while location access is
//! off). The connection then has no SSID and the BSSID `unknown`, but keeps what the platform
//! still tells – signal, channel, counters – and the cards say why and offer "Try again". The
//! request is taken once; what the platform tells afterwards starts a new association (it is not
//! a roam).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::monitor::{LogLevel, Monitor};

mod common;
use common::{read_table, wait_for};

const WHY: &str = "Windows hides the Wi-Fi name and the access point (test)";

fn spawn(tag: &str, sim: &SimBackend) -> (Monitor, PathBuf) {
    let dir = std::env::temp_dir().join(format!("wabbit-hidden-{tag}-{}", std::process::id()));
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

#[test]
fn a_hidden_connection_keeps_signal_and_channel_and_names_the_reason() {
    let sim = SimBackend::new(Profile::Desktop);
    sim.hide_identity(WHY);
    let (mon, dir) = spawn("reason", &sim);
    record(&mon);
    let (conn, hidden, scan_err, aps) = wait_for(Duration::from_secs(5), || {
        let st = mon.state.lock().unwrap();
        st.scan_err
            .clone()
            .map(|e| (st.connection.clone(), st.hidden.clone(), e, st.aps.len()))
    })
    .expect("the scan list was not read");
    let c = conn.expect("connected");
    assert!(c.ssid.is_empty(), "{c:?}");
    assert!(c.bssid.is_unknown(), "{c:?}");
    assert!(
        c.rssi_dbm < 0 && c.channel > 0,
        "signal and channel stay: {c:?}"
    );
    assert_eq!(hidden.as_deref(), Some(WHY));
    assert!(scan_err.contains(WHY), "{scan_err}");
    assert_eq!(aps, 0);

    // the recording says "unknown" and not an address that does not exist
    let (_, link) = wait_for(Duration::from_secs(5), || {
        let t = read_table(&dir, "link");
        (!t.1.is_empty()).then_some(t)
    })
    .expect("no link rows");
    for r in &link {
        assert_eq!(r["bssid"], "unknown", "{r:?}");
        assert!(r["ssid"].is_empty(), "{r:?}");
        assert!(!r["assoc"].is_empty(), "still one association: {r:?}");
        // what is not told stays empty: no invented standard, no rates
        assert!(r["standard"].is_empty(), "{r:?}");
        assert!(r["rx_mbps"].is_empty() && r["tx_mbps"].is_empty(), "{r:?}");
        assert!(
            !r["rssi_dbm"].is_empty() && !r["channel"].is_empty(),
            "{r:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn try_again_asks_the_platform_once_and_the_names_come_back_as_a_new_association() {
    let sim = SimBackend::new(Profile::Desktop);
    sim.hide_identity(WHY);
    let (mon, dir) = spawn("again", &sim);
    record(&mon);
    wait_for(Duration::from_secs(5), || {
        let t = read_table(&dir, "link");
        (!t.1.is_empty()).then_some(())
    })
    .expect("no link rows while hidden");

    mon.settings.lock().unwrap().try_again = true;
    wait_for(Duration::from_secs(5), || {
        (!mon.settings.lock().unwrap().try_again).then_some(())
    })
    .expect("the worker did not take the request");
    let c = wait_for(Duration::from_secs(5), || {
        let st = mon.state.lock().unwrap();
        st.connection
            .clone()
            .filter(|c| !c.bssid.is_unknown() && st.hidden.is_none() && !st.aps.is_empty())
    })
    .expect("the names did not come back, or the scan list was not read again at once");
    assert!(!c.ssid.is_empty());
    // not repeated by the next rounds
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(sim.tries(), 1);
    assert!(mon.state.lock().unwrap().scan_err.is_none());
    {
        let st = mon.state.lock().unwrap();
        assert!(
            st.log
                .iter()
                .any(|l| l.level == LogLevel::Info && l.text.contains("Try again")),
            "{:?}",
            st.log
        );
    }

    // the rows before say "unknown", the rows after name the AP, and they are two associations
    let (_, link) = wait_for(Duration::from_secs(5), || {
        let t = read_table(&dir, "link");
        t.1.iter().any(|r| r["bssid"] != "unknown").then_some(t)
    })
    .expect("no row with the AP");
    let unknown: Vec<_> = link.iter().filter(|r| r["bssid"] == "unknown").collect();
    let known: Vec<_> = link.iter().filter(|r| r["bssid"] != "unknown").collect();
    assert!(!unknown.is_empty() && !known.is_empty());
    assert!(
        known.iter().all(|r| !r["standard"].is_empty()),
        "the standard comes back"
    );
    let first = &unknown[0]["assoc"];
    assert!(unknown.iter().all(|r| &r["assoc"] == first));
    assert!(
        known.iter().all(|r| &r["assoc"] != first),
        "a new association"
    );
    // the association that starts with the names is a connect, from no AP: it is no roam
    let (_, assocs) = wait_for(Duration::from_secs(8), || {
        let t = read_table(&dir, "associations");
        t.1.iter().any(|r| r["bssid"] != "unknown").then_some(t)
    })
    .expect("no association row with the AP");
    let after = assocs
        .iter()
        .find(|r| r["bssid"] != "unknown")
        .expect("a row");
    assert_eq!(after["how"], "connect", "{after:?}");
    assert!(after["from_bssid"].is_empty(), "{after:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
