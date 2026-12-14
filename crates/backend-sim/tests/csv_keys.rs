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
use wifi_wabbit_core::events::DiagEvent;
use wifi_wabbit_core::models::{ReasonCode, ReasonDomain};
use wifi_wabbit_core::monitor::Monitor;
use wifi_wabbit_core::recording;
use wifi_wabbit_core::sink::{
    H_ACTIVE_DNS, H_ACTIVE_PROBES, H_ASSOCIATIONS, H_EVENTS, H_LINK, H_ROAMING, H_SESSIONS,
    is_recording_file_name,
};
use wifi_wabbit_core::traits::{BResult, EventSource};

mod common;
use common::{Row, csv_files, read_table, wait_for};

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
        let (_, conn) = read_table(&dir, "link");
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
        ("link", H_LINK),
        ("events", H_EVENTS),
        ("active_probes", H_ACTIVE_PROBES),
        ("active_dns", H_ACTIVE_DNS),
    ] {
        assert_eq!(read_table(&dir, table).0.join(","), header);
    }
    for table in ["link", "events", "active_probes", "active_dns"] {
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
    let (_, all) = read_table(&dir, "link");
    // the simulation drops the link now and then: the rows of that time have no link
    let conn: Vec<&Row> = all.iter().filter(|r| !r["bssid"].is_empty()).collect();
    assert!(all.iter().all(|r| r["session"] == roam["session"]));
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

    // ── the roam created the association the samples show on the new AP …
    let on_new = conn
        .iter()
        .find(|c| c["bssid"] == roam["to_bssid"])
        .expect("a sample on the new AP");
    assert_eq!(on_new["assoc"], roam["assoc"]);
    assert_ne!(roam["assoc"], conn[0]["assoc"]);
    assert_eq!(roam["ssid"], "Corp-WiFi");
    // … and its event and checks say the same
    let (_, events) = read_table(&dir, "events");
    let ev = events.iter().find(|e| e["kind"] == "roam").expect("event");
    assert_eq!(
        (&ev["assoc"], &ev["bssid"]),
        (&roam["assoc"], &roam["to_bssid"])
    );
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

/// The retention and "Save as" look only at files with the names the program gives them
/// (`is_recording_file_name`: the table is lower-case letters and `_`). A table with another kind
/// of name would be neither packed nor ever cleaned away, so the files of a real recording – every
/// table of docs/CSV.md – are held against that rule, and the zip must carry all of them.
#[test]
fn every_file_of_a_recording_has_a_name_the_zip_and_the_retention_recognise() {
    const TABLES: [&str; 7] = [
        "sessions",
        "link",
        "associations",
        "roaming",
        "events",
        "active_probes",
        "active_dns",
    ];
    let (mon, dir) = spawn("names");
    mon.settings.lock().unwrap().recording = true;
    // the simulation roams after about nine seconds: by then every table has a row
    let all = wait_for(Duration::from_secs(40), || {
        TABLES
            .iter()
            .all(|t| !read_table(&dir, t).1.is_empty())
            .then_some(())
    });
    mon.settings.lock().unwrap().recording = false;
    assert!(all.is_some(), "not every table was written: {TABLES:?}");

    let names: Vec<String> = csv_files(&dir)
        .iter()
        .filter_map(|p| p.file_name()?.to_str().map(str::to_string))
        .collect();
    for n in &names {
        assert!(is_recording_file_name(n), "not recognised: {n}");
    }
    // the zip holds every one of them
    let folder = recording::latest_recording(&dir).expect("the folder of the recording");
    let zip = dir.join("all.zip");
    let packed = recording::zip_recording(&folder, &zip).unwrap();
    assert_eq!(packed.files, names.len(), "{names:?}");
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
fn the_log_begins_with_the_name_of_the_build() {
    let (mon, dir) = spawn("log_first");
    let first = wait_for(Duration::from_secs(5), || {
        mon.state
            .lock()
            .unwrap()
            .log
            .front()
            .map(|l| l.text.clone())
    })
    .expect("no log line");
    assert_eq!(
        first,
        format!("wifi-wabbit {}", wifi_wabbit_core::VERSION_ID)
    );
    // the adapters follow it
    let second = wait_for(Duration::from_secs(5), || {
        mon.state.lock().unwrap().log.get(1).map(|l| l.text.clone())
    })
    .expect("no second log line");
    assert!(second.contains("adapter(s) found"), "{second}");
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
            .any(|l| l.text == format!("Recording started, files in {}", span.dir.display()))
            .then_some(span)
    })
    .expect("no start line / span");
    // the recording has a folder of its own in the log directory, named after its start
    assert_eq!(started.dir.parent(), Some(dir.as_path()));
    let name = started
        .dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        wifi_wabbit_core::sink::is_recording_dir_name(&name),
        "{name}"
    );
    assert!(started.dir.is_dir());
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
        started.dir.display(),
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
fn a_link_row_has_the_radio_link_the_address_and_the_counters_of_one_tick() {
    let (mon, dir) = spawn("link");
    mon.settings.lock().unwrap().recording = true;

    let rows = wait_for(Duration::from_secs(30), || {
        let (_, rows) = read_table(&dir, "link");
        let on: Vec<_> = rows
            .into_iter()
            .filter(|r| !r["bssid"].is_empty())
            .collect();
        let (_, assoc) = read_table(&dir, "associations");
        (on.len() >= 3 && !assoc.is_empty()).then_some((on, assoc))
    });
    mon.settings.lock().unwrap().recording = false;
    let (rows, assoc) = rows.expect("no link rows");

    assert_eq!(read_table(&dir, "link").0.join(","), H_LINK);
    // one table, no second one for the counters
    assert!(read_table(&dir, "connection").1.is_empty());
    assert!(read_table(&dir, "link_stats").1.is_empty());
    for r in &rows {
        // the radio link …
        let width: u16 = r["link_width_mhz"].parse().expect("link width");
        assert!(width >= 20, "{width}");
        assert!(r["rssi_dbm"].parse::<i16>().unwrap() < 0);
        // … the address (the simulation's one) …
        assert_eq!(r["ipv4"], "10.20.4.87");
        // … the counters of the same tick …
        for k in [
            "rx_bytes",
            "tx_bytes",
            "rx_packets",
            "tx_packets",
            "retries",
            "beacon_loss",
        ] {
            r[k].parse::<u64>().unwrap_or_else(|_| panic!("{k}: {r:?}"));
        }
        // … and the TCP values (the simulated desktop has them: decimals, a count)
        r["tcp_rtt_ms"].parse::<f32>().expect("rtt");
        r["tcp_retrans_pct"]
            .parse::<f32>()
            .expect("retransmissions");
        assert_eq!(r["tcp_connections"], "7");
        // the link is never wider than the AP says it is (its row has the width of the beacon)
        if let Some(a) = assoc.iter().find(|a| a["assoc"] == r["assoc"])
            && !a["ap_width_mhz"].is_empty()
        {
            let ap: u16 = a["ap_width_mhz"].parse().unwrap();
            assert!(width <= ap, "link {width} MHz, AP {ap} MHz");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_phone_profile_has_no_tcp_values_and_no_link_width_but_an_address() {
    let dir = std::env::temp_dir().join(format!("wabbit-link-a-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mon = Monitor::spawn(
        SimBackend::new(Profile::AndroidLike).sources(),
        dir.clone(),
        Arc::new(|| {}),
    );
    mon.settings.lock().unwrap().recording = true;
    let row = wait_for(Duration::from_secs(20), || {
        read_table(&dir, "link")
            .1
            .into_iter()
            .find(|r| !r["bssid"].is_empty())
    });
    mon.settings.lock().unwrap().recording = false;
    let r = row.expect("no link row");
    for k in [
        "tcp_rtt_ms",
        "tcp_retrans_pct",
        "tcp_connections",
        "link_width_mhz",
    ] {
        assert_eq!(r[k], "", "{k}");
    }
    assert!(!r["ipv4"].is_empty() && !r["rssi_dbm"].is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_recording_starts_with_a_row_about_the_program_that_writes_it() {
    let (mon, dir) = spawn("sessions");
    {
        let mut s = mon.settings.lock().unwrap();
        s.poll_ms = 400;
        s.recording = true;
    }
    let row = wait_for(Duration::from_secs(10), || {
        read_table(&dir, "sessions").1.into_iter().next()
    });
    mon.settings.lock().unwrap().recording = false;
    let r = row.expect("no sessions row");

    assert_eq!(read_table(&dir, "sessions").0.join(","), H_SESSIONS);
    // the version, with the label of a pre-release and the short commit where the build knows
    // them: 0.9.0, 0.9.0+a1b2c3d or 0.9.0-rc1+a1b2c3d
    let (v, commit) = r["version"]
        .split_once('+')
        .map_or((r["version"].as_str(), None), |(v, c)| (v, Some(c)));
    assert_eq!(
        v.split('-').next().unwrap_or_default(),
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(r["version"], wifi_wabbit_core::VERSION_ID);
    if let Some(c) = commit {
        assert!(
            c.len() == 7
                && c.chars()
                    .all(|x| x.is_ascii_hexdigit() && !x.is_uppercase()),
            "{c}"
        );
    }
    assert!(r["source"].starts_with("Simulation"), "{}", r["source"]);
    assert!(!r["adapter"].is_empty() && !r["adapter_id"].is_empty());
    assert_eq!(r["poll_ms"], "400");
    assert!(r["http_url"].starts_with("http://") && !r["dns_domain"].is_empty());
    // the same program start as every other table of the recording; no link columns here
    let (_, link) = read_table(&dir, "link");
    assert_eq!(r["session"], link[0]["session"]);
    assert!(!r.contains_key("assoc"));
    // one row per recording start, not per tick
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(read_table(&dir, "sessions").1.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An event source that reports one disconnect with a reason, a moment after it is subscribed to
/// (the recording's files are not open before the first tick has ended).
struct OneDisconnect;
impl EventSource for OneDisconnect {
    fn subscribe(&self, _iface: &str) -> BResult<std::sync::mpsc::Receiver<DiagEvent>> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            let _ = tx.send(DiagEvent::Disconnect {
                ts: wifi_wabbit_core::models::now_ms(),
                bssid: None,
                reason: Some(ReasonCode {
                    domain: ReasonDomain::Ieee80211,
                    value: 15,
                }),
                locally_generated: Some(false),
            });
            // an event source that stays quiet is not a closed one
            std::thread::sleep(Duration::from_secs(120));
        });
        Ok(rx)
    }
}

#[test]
fn an_event_with_a_reason_has_it_in_columns_and_the_others_have_none() {
    let dir = std::env::temp_dir().join(format!("wabbit-reason-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut src = SimBackend::new(Profile::Desktop).sources();
    src.events = Some(Arc::new(OneDisconnect));
    let mon = Monitor::spawn(src, dir.clone(), Arc::new(|| {}));
    mon.settings.lock().unwrap().recording = true;
    let rows = wait_for(Duration::from_secs(10), || {
        let (_, ev) = read_table(&dir, "events");
        ev.iter().any(|e| e["kind"] == "disconnect").then_some(ev)
    });
    mon.settings.lock().unwrap().recording = false;
    let rows = rows.expect("no disconnect event");

    assert_eq!(read_table(&dir, "events").0.join(","), H_EVENTS);
    let d = rows.iter().find(|e| e["kind"] == "disconnect").unwrap();
    assert_eq!(
        (d["reason_domain"].as_str(), d["reason_value"].as_str()),
        ("Ieee80211", "15")
    );
    // the text says it as well, for a person
    assert!(d["detail"].starts_with("Disconnected"), "{}", d["detail"]);
    // an event that has no reason has empty cells, not a zero
    for e in rows.iter().filter(|e| e["kind"] != "disconnect") {
        assert_eq!(
            (e["reason_domain"].as_str(), e["reason_value"].as_str()),
            ("", ""),
            "{}",
            e["kind"]
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
