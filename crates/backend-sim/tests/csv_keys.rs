//! The CSV files of the active checks and the roaming table can be joined by key: `session`
//! (program start) + `run` (what was started together) – and the HTTP check's `probe_id` /
//! the DNS check's `check_id`, which are different numbers. Read by column name, as an
//! analysis would.

use std::sync::Arc;
use std::time::Duration;

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::monitor::Monitor;
use wifi_wabbit_core::sink::{H_ACTIVE_DNS, H_ACTIVE_PROBES, H_ROAMING};

mod common;
use common::{read_table, wait_for};

#[test]
fn a_roam_its_http_check_and_its_dns_check_share_session_and_run() {
    let dir = std::env::temp_dir().join(format!("wabbit-keys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mon = Monitor::spawn(
        SimBackend::new(Profile::Desktop).sources(),
        dir.clone(),
        Arc::new(|| {}),
    );
    mon.settings.lock().unwrap().recording = true;

    // The simulation roams after about nine seconds; both checks start with the roam.
    let found = wait_for(Duration::from_secs(40), || {
        let (_, roams) = read_table(&dir, "roaming");
        let roam = roams.into_iter().find(|r| !r["run"].is_empty())?;
        let (_, probes) = read_table(&dir, "active_probes");
        let (_, dns) = read_table(&dir, "active_dns");
        let probe = probes
            .into_iter()
            .find(|p| p["run"] == roam["run"] && p["session"] == roam["session"])?;
        let dns: Vec<_> = dns
            .into_iter()
            .filter(|d| d["run"] == roam["run"] && d["session"] == roam["session"])
            .collect();
        (dns.len() == 2).then_some((roam, probe, dns))
    });
    mon.settings.lock().unwrap().recording = false;
    let (roam, probe, dns) = found.expect("no roam with both of its checks in the CSV files");

    for (table, header) in [
        ("roaming", H_ROAMING),
        ("active_probes", H_ACTIVE_PROBES),
        ("active_dns", H_ACTIVE_DNS),
    ] {
        assert_eq!(read_table(&dir, table).0.join(","), header);
    }
    // one program start, one run
    assert_eq!(roam["session"], probe["session"]);
    assert_eq!(roam["session"], dns[0]["session"]);
    assert_eq!(roam["run"], dns[1]["run"]);
    // the roam points at the HTTP check by its own id; the DNS check has another one
    assert_eq!(roam["probe_id"], probe["probe_id"]);
    assert!(dns.iter().all(|d| d["check_id"] != probe["probe_id"]));
    // both checks ran for the access point the roam went to
    assert_eq!(dns[0]["bssid"], roam["to_bssid"]);
    assert_eq!(dns[0]["trigger"], "after roam");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_run_is_empty_in_roaming_when_no_check_was_ticked() {
    let dir = std::env::temp_dir().join(format!("wabbit-keys-off-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mon = Monitor::spawn(
        SimBackend::new(Profile::Desktop).sources(),
        dir.clone(),
        Arc::new(|| {}),
    );
    {
        let mut s = mon.settings.lock().unwrap();
        s.recording = true;
        s.probe_enabled = false;
        s.dns_enabled = false;
    }
    let roam = wait_for(Duration::from_secs(40), || {
        read_table(&dir, "roaming").1.into_iter().next()
    })
    .expect("no roam recorded");
    mon.settings.lock().unwrap().recording = false;
    // the program start is always there, run and probe_id are empty
    assert!(roam["session"].parse::<i64>().unwrap() > 1_000_000_000_000);
    assert_eq!((roam["run"].as_str(), roam["probe_id"].as_str()), ("", ""));
    assert!(read_table(&dir, "active_probes").1.is_empty());
    assert!(read_table(&dir, "active_dns").1.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
