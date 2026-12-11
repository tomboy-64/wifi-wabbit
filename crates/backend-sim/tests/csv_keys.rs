//! The CSV tables can be joined by key and say which link every row belongs to.
//!
//! * `session` (program start) + `run` (what was started together) connect a roam with its HTTP
//!   check and its DNS check; the HTTP check's `probe_id` and the DNS check's `check_id` are
//!   different numbers.
//! * Every table starts with the time and the link: `ts_ms`, `session`, `assoc` (association
//!   counter), `ssid`, `bssid`. The counter changes exactly where the access point does.
//!
//! Read by column name, as an analysis would.

use std::sync::Arc;
use std::time::Duration;

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::monitor::Monitor;
use wifi_wabbit_core::sink::{
    H_ACTIVE_DNS, H_ACTIVE_PROBES, H_ASSOCIATIONS, H_CONNECTION, H_ROAMING,
};

mod common;
use common::{Row, read_table, wait_for};

fn spawn(tag: &str) -> (Monitor, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("wabbit-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mon = Monitor::spawn(
        SimBackend::new(Profile::Desktop).sources(),
        dir.clone(),
        Arc::new(|| {}),
    );
    (mon, dir)
}

#[test]
fn a_roam_is_joined_to_its_checks_and_every_table_names_the_link() {
    let (mon, dir) = spawn("keys");
    mon.settings.lock().unwrap().recording = true;

    // The simulation roams after about nine seconds; both checks start with the roam. Wait for
    // the roam, a sample on the new AP, and the rows of both checks.
    let found = wait_for(Duration::from_secs(40), || {
        let (_, roams) = read_table(&dir, "roaming");
        let roam = roams.into_iter().find(|r| !r["run"].is_empty())?;
        let (_, conn) = read_table(&dir, "connection");
        conn.iter().find(|c| c["bssid"] == roam["to_bssid"])?;
        let (_, probes) = read_table(&dir, "active_probes");
        probes.iter().find(|p| p["run"] == roam["run"])?;
        let (_, dns) = read_table(&dir, "active_dns");
        (dns.iter().filter(|d| d["run"] == roam["run"]).count() >= 2).then_some(roam)
    });
    mon.settings.lock().unwrap().recording = false;
    let roam = found.expect("no roam with a sample on the new AP and both of its checks");

    // ── headers as documented, the time first, then the link
    for (table, header) in [
        ("roaming", H_ROAMING),
        ("active_probes", H_ACTIVE_PROBES),
        ("active_dns", H_ACTIVE_DNS),
    ] {
        assert_eq!(read_table(&dir, table).0.join(","), header);
    }
    for table in [
        "connection",
        "link_stats",
        "events",
        "active_probes",
        "active_dns",
    ] {
        let (header, rows) = read_table(&dir, table);
        assert_eq!(
            header[..5],
            ["ts_ms", "session", "assoc", "ssid", "bssid"],
            "{table}"
        );
        assert!(!rows.is_empty(), "{table}");
    }
    let (header, _) = read_table(&dir, "roaming");
    assert_eq!(
        header[..5],
        ["ts_ms", "session", "assoc", "ssid", "from_bssid"]
    );

    // ── the roam and its checks: one program start, one run
    let (_, probes) = read_table(&dir, "active_probes");
    let (_, dns) = read_table(&dir, "active_dns");
    let probe = probes.iter().find(|p| p["run"] == roam["run"]).unwrap();
    let dns: Vec<&Row> = dns.iter().filter(|d| d["run"] == roam["run"]).collect();
    assert_eq!(roam["session"], probe["session"]);
    assert_eq!(roam["session"], dns[0]["session"]);
    // the roam points at the HTTP check by its own id; the DNS check has another one
    assert_eq!(roam["probe_id"], probe["probe_id"]);
    assert!(dns.iter().all(|d| d["check_id"] != probe["probe_id"]));

    // ── samples: one program start, the SSID in every row, one association per AP
    let (_, conn) = read_table(&dir, "connection");
    let (_, stats) = read_table(&dir, "link_stats");
    assert!(conn.iter().all(|r| r["session"] == roam["session"]));
    assert!(
        conn.iter().all(|r| r["ssid"] == "Corp-WiFi"),
        "{:?}",
        conn[0]
    );
    assert!(
        conn.windows(2)
            .all(|w| (w[0]["assoc"] != w[1]["assoc"]) == (w[0]["bssid"] != w[1]["bssid"])),
        "the counter changes exactly where the AP does"
    );
    assert_eq!(conn[0]["assoc"], "1");
    // link_stats is the same link at the same moments
    for st in &stats {
        if let Some(c) = conn.iter().find(|c| c["ts_ms"] == st["ts_ms"]) {
            for k in ["session", "assoc", "ssid", "bssid"] {
                assert_eq!(c[k], st[k], "{k} at {}", st["ts_ms"]);
            }
        }
    }

    // ── the roam created the association the samples show on the new AP …
    let on_new = conn
        .iter()
        .find(|c| c["bssid"] == roam["to_bssid"])
        .expect("a sample on the new AP");
    assert_eq!(on_new["assoc"], roam["assoc"]);
    assert_ne!(roam["assoc"], conn[0]["assoc"]);
    assert_eq!(roam["ssid"], "Corp-WiFi");
    // … and its event, anomalies and checks say the same
    let (_, events) = read_table(&dir, "events");
    let ev = events.iter().find(|e| e["kind"] == "roam").expect("event");
    assert_eq!(
        (&ev["assoc"], &ev["bssid"]),
        (&roam["assoc"], &roam["to_bssid"])
    );
    let (_, anomalies) = read_table(&dir, "anomalies");
    for a in anomalies.iter().filter(|a| a["ts_ms"] == roam["ts_ms"]) {
        assert_eq!(a["assoc"], roam["assoc"]);
    }
    for r in std::iter::once(probe).chain(dns) {
        assert_eq!(
            [&r["assoc"], &r["bssid"], &r["ssid"], &r["trigger"]],
            [
                &roam["assoc"],
                &roam["to_bssid"],
                &roam["ssid"],
                "after roam"
            ]
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_run_is_empty_in_roaming_when_no_check_was_ticked() {
    let (mon, dir) = spawn("keys-off");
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

#[test]
fn the_start_and_the_stop_of_a_recording_say_where_the_files_are_and_from_when_to_when() {
    let (mon, dir) = spawn("span");
    mon.settings.lock().unwrap().recording = true;
    let started = wait_for(Duration::from_secs(5), || {
        let st = mon.state.lock().unwrap();
        let span = st.recording_span.clone()?;
        st.log
            .iter()
            .any(|l| l.text == format!("Recording started, files in {}", dir.display()))
            .then_some(span)
    })
    .expect("no start line / span");
    assert_eq!(started.dir, dir);
    assert_eq!(started.to, None);
    assert!(
        started.timeframe().starts_with("since "),
        "{}",
        started.timeframe()
    );

    mon.settings.lock().unwrap().recording = false;
    let stopped = wait_for(Duration::from_secs(5), || {
        let st = mon.state.lock().unwrap();
        st.recording_span.clone().filter(|s| s.to.is_some())
    })
    .expect("no end of the recording");
    assert_eq!(stopped.from, started.from);
    assert!(stopped.to.unwrap() >= stopped.from);
    let line = format!(
        "Recording stopped, files in {}, {}",
        dir.display(),
        stopped.timeframe()
    );
    assert!(stopped.timeframe().starts_with("from "), "{line}");
    let log: Vec<String> = mon
        .state
        .lock()
        .unwrap()
        .log
        .iter()
        .map(|l| l.text.clone())
        .collect();
    assert!(log.contains(&line), "{line}\n{log:?}");
}

#[test]
fn every_association_has_a_row_and_a_roam_finds_its_own() {
    let (mon, dir) = spawn("assoc");
    mon.settings.lock().unwrap().recording = true;

    // The row comes about two seconds after the association started: wait for the roam's.
    let found = wait_for(Duration::from_secs(50), || {
        let (_, roams) = read_table(&dir, "roaming");
        let roam = roams.into_iter().next()?;
        let (_, rows) = read_table(&dir, "associations");
        rows.iter().find(|r| r["assoc"] == roam["assoc"])?;
        Some((roam, rows))
    });
    mon.settings.lock().unwrap().recording = false;
    let (roam, rows) = found.expect("no roam with an associations row");

    assert_eq!(read_table(&dir, "associations").0.join(","), H_ASSOCIATIONS);

    // ── the first association is a connect, and every association has one row
    assert_eq!(
        (rows[0]["assoc"].as_str(), rows[0]["how"].as_str()),
        ("1", "connect")
    );
    assert!(rows[0]["from_bssid"].is_empty());
    let mut seen: Vec<&str> = rows.iter().map(|r| r["assoc"].as_str()).collect();
    let n = seen.len();
    seen.dedup();
    assert_eq!(seen.len(), n, "one row per association");
    assert!(rows.iter().all(|r| r["session"] == roam["session"]));

    // ── the roam's row: the same link, where it came from, and what was negotiated
    let row = rows.iter().find(|r| r["assoc"] == roam["assoc"]).unwrap();
    assert_eq!(row["how"], "roam");
    assert_eq!(row["from_bssid"], roam["from_bssid"]);
    assert_eq!(
        (&row["bssid"], &row["ssid"]),
        (&roam["to_bssid"], &roam["ssid"])
    );
    // the simulated desktop shows the exchange: FT where the roam was fast – the same verdict
    // the duration gives, here proven; the suite is known for a Fast Transition only
    assert_eq!(row["ft"], roam["inferred_ft"]);
    assert_eq!(row["akm"], if row["ft"] == "true" { "FT-PSK" } else { "" });
    assert_eq!(row["pmf"], "true", "read like the kernel's station flag");
    assert_eq!(row["ap_pmf"], "capable", "the simulated APs offer PMF");
    // the association starts with the exchange, the same time the roam event says
    assert_eq!(row["ts_ms"], roam["ts_ms"]);
    // what the AP's beacon says is there for an AP that is in the scan
    assert!(row["ap_akm"].contains("PSK"), "{}", row["ap_akm"]);
    assert!(!row["ap_width_mhz"].is_empty());
    assert!(!row["ap_r"].is_empty());
}

#[test]
fn the_connection_rows_say_how_wide_the_link_is_next_to_the_aps_channel() {
    let (mon, dir) = spawn("width");
    mon.settings.lock().unwrap().recording = true;

    // the AP's width is known once a scan has shown the connected AP
    let rows = wait_for(Duration::from_secs(30), || {
        let (_, rows) = read_table(&dir, "connection");
        let known: Vec<_> = rows
            .into_iter()
            .filter(|r| !r["ap_width_mhz"].is_empty())
            .collect();
        (known.len() >= 3).then_some(known)
    });
    mon.settings.lock().unwrap().recording = false;
    let rows = rows.expect("no connection rows with the AP's width");

    assert_eq!(read_table(&dir, "connection").0.join(","), H_CONNECTION);
    for r in &rows {
        // the simulated desktop reads the width like Linux: always one, never above the AP's
        let (link, ap): (u16, u16) = (
            r["link_width_mhz"].parse().expect("link width"),
            r["ap_width_mhz"].parse().expect("AP width"),
        );
        assert!(link >= 20 && link <= ap, "link {link} MHz, AP {ap} MHz");
    }
}

#[test]
fn the_state_names_the_facts_of_the_association_the_link_is_on() {
    for (profile, tag) in [(Profile::Desktop, "now-d"), (Profile::AndroidLike, "now-a")] {
        let dir = std::env::temp_dir().join(format!("wabbit-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mon = Monitor::spawn(SimBackend::new(profile).sources(), dir, Arc::new(|| {}));

        // no recording needed: the card shows it
        let found = wait_for(Duration::from_secs(30), || {
            let st = mon.state.lock().unwrap();
            let (c, a) = (st.connection.as_ref()?, st.association.as_ref()?);
            (a.bssid == c.bssid && !a.facts.is_empty()).then(|| a.clone())
        });
        let a =
            found.unwrap_or_else(|| panic!("{profile:?}: no facts for the running association"));
        match profile {
            // like Linux: the kernel's PMF flag; the suite only after a Fast Transition
            Profile::Desktop => assert_eq!(a.facts.pmf, Some(true)),
            // like Android: the security type of the network, nothing else
            Profile::AndroidLike => {
                assert_eq!(a.facts.akm.as_deref(), Some("PSK"));
                assert_eq!((a.facts.cipher, a.facts.pmf), (None, None));
            }
        }
    }
}
