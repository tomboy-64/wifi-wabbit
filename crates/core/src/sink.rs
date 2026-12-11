//! CSV persistence with rotation (size) and retention (age).
//!
//! * Each table has its own schema and its own files.
//! * Files are named `<date>_<time>_<n>_<table>.csv` (the time first, so a directory sorts by
//!   time; `n` counts the files of one recording).
//! * Active checks end up **only** in `*_active_probes.csv` / `*_active_dns.csv`;
//!   `*_roaming.csv` refers to them via `session` + `run` (and `probe_id`).
//! * **Every table starts with `ts_ms,session,assoc,ssid,bssid`** (`roaming`: without `bssid`,
//!   it has `from_bssid`/`to_bssid`): the time and the link the row belongs to. `session`
//!   (program start) + `assoc` (association counter) + `run` / `probe_id` / `check_id` restart at 1
//!   with every start, so they are only unique together with `session`.
//! * Values that are not measurable are written as an **empty cell**, never as `0`.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::models::TimestampMs;

pub const DEFAULT_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// 90 days. (24 months would be ≈ 20 GB at 500 ms recording, see ARCHITECTURE.md G2.)
pub const DEFAULT_RETENTION: Duration = Duration::from_secs(90 * 24 * 3600);
/// Total cap for all CSV files in the log directory.
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Does a spreadsheet read this cell as a formula? (OWASP "CSV injection":
/// `=`, `+`, `-`, `@`, tab and carriage return at the start.) Plain numbers
/// such as `-67`, `+3` or `1e-3` are not touched – every measured value is one.
fn looks_like_formula(s: &str) -> bool {
    let Some(first) = s.chars().next() else {
        return false;
    };
    if !matches!(first, '=' | '+' | '-' | '@' | '\t' | '\r') {
        return false;
    }
    let is_number = s
        .trim_start_matches(['+', '-'])
        .starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && s.parse::<f64>().is_ok();
    !is_number
}

/// Escape a field according to RFC 4180. Text a spreadsheet would run as a
/// formula (an SSID is chosen by whoever runs the access point, so it can be
/// `=HYPERLINK(…)`) gets a leading `'`, the usual defence; numbers stay as they are.
pub fn csv_field(s: &str) -> String {
    let s = if looks_like_formula(s) {
        format!("'{s}")
    } else {
        s.to_string()
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

/// Optional value → cell; `None` = empty ("not measurable").
pub fn opt<T: ToString>(v: Option<T>) -> String {
    v.map(|x| x.to_string()).unwrap_or_default()
}

pub fn row(fields: &[String]) -> String {
    fields
        .iter()
        .map(|f| csv_field(f))
        .collect::<Vec<_>>()
        .join(",")
}

struct OpenTable {
    file: File,
    bytes: u64,
    path: PathBuf,
}

pub struct CsvSink {
    dir: PathBuf,
    max_bytes: u64,
    tables: HashMap<&'static str, OpenTable>,
    seq: u32,
    /// (retention, total cap), applied by [`maintain`](Self::maintain) – at the start and every
    /// time a new file is opened, so a recording of weeks stays within the limits too.
    limits: Option<(Duration, u64)>,
    /// Files deleted by the limits since the last [`take_removed`](Self::take_removed).
    removed: usize,
}

impl CsvSink {
    pub fn new(dir: impl Into<PathBuf>, max_bytes: u64) -> io::Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            max_bytes,
            tables: HashMap::new(),
            seq: 0,
            limits: None,
            removed: 0,
        })
    }

    /// Keep the folder within `retention` and `max_total` bytes, see [`maintain`](Self::maintain).
    pub fn with_limits(mut self, retention: Duration, max_total: u64) -> Self {
        self.limits = Some((retention, max_total));
        self
    }

    /// Deletes what is older than the retention and then the oldest files while the total is
    /// over the cap (the files this sink has open are never touched). Does nothing without
    /// [`with_limits`](Self::with_limits). Errors are ignored: the limits are housekeeping.
    pub fn maintain(&mut self) {
        let Some((age, cap)) = self.limits else {
            return;
        };
        self.removed += self.prune(age).unwrap_or(0);
        self.removed += self.enforce_total_cap(cap).unwrap_or(0);
    }

    /// How many files the limits deleted since the last call.
    pub fn take_removed(&mut self) -> usize {
        std::mem::take(&mut self.removed)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn open_new(&mut self, table: &'static str, header: &str) -> io::Result<OpenTable> {
        self.seq += 1;
        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let path = self
            .dir
            .join(format!("{stamp}_{:03}_{table}.csv", self.seq));
        let mut file = OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(&path)?;
        let line = format!("{header}\n");
        file.write_all(line.as_bytes())?;
        Ok(OpenTable {
            file,
            bytes: line.len() as u64,
            path,
        })
    }

    /// Append a row; rotates automatically when the file grows too large.
    pub fn append(
        &mut self,
        table: &'static str,
        header: &str,
        fields: &[String],
    ) -> io::Result<()> {
        let rotate = self
            .tables
            .get(table)
            .is_none_or(|t| t.bytes >= self.max_bytes);
        if rotate {
            let t = self.open_new(table, header)?;
            self.tables.insert(table, t);
            // a new file is the moment the folder grows: keep it within the limits
            self.maintain();
        }
        let t = self.tables.get_mut(table).expect("just created");
        let line = format!("{}\n", row(fields));
        t.file.write_all(line.as_bytes())?;
        t.bytes += line.len() as u64;
        Ok(())
    }

    pub fn flush(&mut self) {
        for t in self.tables.values_mut() {
            let _ = t.file.flush();
        }
    }

    pub fn current_files(&self) -> Vec<PathBuf> {
        let mut v: Vec<_> = self.tables.values().map(|t| t.path.clone()).collect();
        v.sort();
        v
    }

    /// Deletes `*.csv` in the log directory that are older than `max_age`. A file this sink has
    /// open stays, however long nothing was written to it (a rarely used table).
    pub fn prune(&self, max_age: Duration) -> io::Result<usize> {
        let now = SystemTime::now();
        let open = self.current_files();
        let mut removed = 0;
        for e in fs::read_dir(&self.dir)? {
            let p = e?.path();
            if p.extension().is_some_and(|x| x == "csv")
                && !open.contains(&p)
                && let Ok(age) = fs::metadata(&p)
                    .and_then(|m| m.modified())
                    .map(|m| now.duration_since(m).unwrap_or_default())
                && age > max_age
                && fs::remove_file(&p).is_ok()
            {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Deletes the oldest `*.csv` until the total is below `max_total`.
    /// Currently open files are left untouched.
    pub fn enforce_total_cap(&self, max_total: u64) -> io::Result<usize> {
        let open: Vec<PathBuf> = self.current_files();
        let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
        for e in fs::read_dir(&self.dir)? {
            let p = e?.path();
            if p.extension().is_some_and(|x| x == "csv")
                && let Ok(m) = fs::metadata(&p)
            {
                files.push((m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len(), p));
            }
        }
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        files.sort_by_key(|f| f.0); // oldest first
        let mut removed = 0;
        for (_, len, p) in files {
            if total <= max_total {
                break;
            }
            if open.contains(&p) {
                continue;
            }
            if fs::remove_file(&p).is_ok() {
                total = total.saturating_sub(len);
                removed += 1;
            }
        }
        Ok(removed)
    }
}

// ───────────── Schemas ─────────────

/// One row when a recording starts, about the program that writes it: `version` = `VERSION_ID`
/// (`0.8.15+a1b2c3d`), `source` = the backend's label (says "Simulation" for simulated data), the
/// adapter, the sampling interval and the settings of the active checks at that moment. It
/// has no link: only `ts_ms` and `session` lead.
pub const H_SESSIONS: &str =
    "ts_ms,session,version,source,adapter,adapter_id,poll_ms,http_url,dns_domain";
/// The link a row belongs to, right after `ts_ms`: `session` = program start, `assoc` = the
/// association counter of the program (see `monitor::AssocTracker`), `ssid`, `bssid`. Empty
/// `assoc`/`ssid`/`bssid` = not associated.
///
/// `link`: one row per tick, also while disconnected (then `rssi_dbm` up to `ipv4` are empty and
/// the counters go on): the radio link (`rssi_dbm` … `link_width_mhz`), the address (`ipv4`), the
/// interface and station counters (`rx_bytes` … `beacon_loss`, packets after the bytes) and the TCP values
/// (`tcp_rtt_ms` …).
pub const H_LINK: &str = "ts_ms,session,assoc,ssid,bssid,rssi_dbm,signal_pct,channel,freq_mhz,standard,\
rx_mbps,tx_mbps,link_width_mhz,ipv4,rx_bytes,tx_bytes,rx_packets,tx_packets,rx_errors,tx_errors,\
rx_dropped,tx_dropped,retries,beacon_loss,tcp_rtt_ms,tcp_retrans_pct,tcp_connections";
/// `assoc` = the association the roam created; `run`, `probe_id`: the check(s) started because of
/// this roam (empty = none ticked). `duration_baseline_ms` and `rssi_baseline_dbm` = the medians
/// of the last five minutes the correlator compared with; `anomaly` = what it flagged
/// (`roam_duration_ms`, `rssi_dbm`, joined by `+`; empty = nothing).
pub const H_ROAMING: &str = "ts_ms,session,assoc,ssid,from_bssid,to_bssid,reason_domain,reason_value,\
duration_ms,duration_baseline_ms,retries_before,rx_errors_before,beacon_loss_before,rssi_before,\
rssi_baseline_dbm,inferred_ft,anomaly,run,probe_id,finding";
/// One row per association, written about two seconds after it started: `ts_ms` = its start,
/// `how` = `connect`, `roam` or `reassoc`, `from_bssid` = the AP a roam left; `ap_*` = what the
/// AP's beacon said (offered key suites joined by `+`, PMF policy, k/v/r, channel width), the
/// others = what the association negotiated, empty where the platform does not say.
pub const H_ASSOCIATIONS: &str = "ts_ms,session,assoc,ssid,bssid,how,from_bssid,ap_akm,ap_pmf,akm,cipher,\
pmf,ft,mdid,ap_k,ap_v,ap_r,ap_width_mhz";
/// `reason_domain` / `reason_value`: the reason the platform gave, for the events that have one
/// (`disconnect`, `roam`); as in `roaming`.
pub const H_EVENTS: &str = "ts_ms,session,assoc,ssid,bssid,kind,reason_domain,reason_value,detail";
/// One row per HTTP attempt (`tick`: 1 for a single check, 1, 2, … in the series after a connect
/// or roam). `ts_ms` = start of the attempt, the row is written when it ends.
/// `duration_ms` = start until result, whatever the result; `status` = HTTP status (empty without
/// a valid answer); `dns_ms` = name resolution time of the attempt itself (empty = not measured,
/// e.g. the lookup failed) – the measurement of the HTTP check, not of the DNS check.
pub const H_ACTIVE_PROBES: &str = "ts_ms,session,assoc,ssid,bssid,run,probe_id,tick,trigger,url,\
outcome,detail,duration_ms,status,dns_ms";
/// One row per DNS server asked in one tick (`dns_probe`); times in ms, empty = not measurable or not asked.
pub const H_ACTIVE_DNS: &str = "ts_ms,session,assoc,ssid,bssid,run,check_id,tick,trigger,domain,\
server,cached_ms,cached_result,uncached_ms,uncached_result,note";

pub fn ts_cell(ts: TimestampMs) -> String {
    ts.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("wabbit_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn every_table_starts_with_the_time_and_the_link_it_belongs_to() {
        for (name, h) in [
            ("link", H_LINK),
            ("associations", H_ASSOCIATIONS),
            ("events", H_EVENTS),
            ("active_probes", H_ACTIVE_PROBES),
            ("active_dns", H_ACTIVE_DNS),
        ] {
            assert!(h.starts_with("ts_ms,session,assoc,ssid,bssid,"), "{name}");
        }
        // a roam has two APs instead of one
        assert!(H_ROAMING.starts_with("ts_ms,session,assoc,ssid,from_bssid,to_bssid,"));
        // the table about the program has no link at all
        assert!(H_SESSIONS.starts_with("ts_ms,session,version,"));
    }

    #[test]
    fn escaping_und_leere_zellen() {
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("sa\"y"), "\"sa\"\"y\"");
        assert_eq!(opt::<u64>(None), "");
        assert_eq!(row(&["1".into(), opt::<u64>(None), "x".into()]), "1,,x");
    }

    #[test]
    fn formeln_werden_entschaerft_zahlen_nicht() {
        // Text a spreadsheet would execute: leading apostrophe.
        for s in [
            "=1+1",
            "+cmd|' /C calc'!A0",
            "-1+2",
            "@SUM(A1:A9)",
            "\t=x",
            "=HYPERLINK(\"http://x\")",
        ] {
            assert!(csv_field(s).trim_matches('"').starts_with('\''), "{s:?}");
        }
        assert_eq!(csv_field("=1+1"), "'=1+1");
        // Quoting and defence together; the quote is doubled after the prefix.
        assert_eq!(csv_field("=a,b"), "\"'=a,b\"");
        // Measured values and ordinary text stay byte for byte the same.
        for s in [
            "-67",
            "+3",
            "-0.5",
            "1e-3",
            "-.5",
            "0",
            "",
            "Cafe WLAN",
            "aa:bb:cc:dd:ee:ff",
            "http://x/-",
        ] {
            assert_eq!(csv_field(s), s, "{s:?}");
        }
        // A sign alone, or a sign and letters, is no number.
        assert_eq!(csv_field("-inf"), "'-inf");
        assert_eq!(csv_field("-"), "'-");
    }

    #[test]
    fn rotiert_bei_groesse() {
        let dir = tmp("rot");
        let mut s = CsvSink::new(&dir, 64).unwrap();
        for i in 0..20 {
            s.append(
                "events",
                H_EVENTS,
                &[i.to_string(), "roam".into(), "x".repeat(20)],
            )
            .unwrap();
        }
        s.flush();
        let n = fs::read_dir(&dir).unwrap().count();
        assert!(n > 1, "expected several files, got {n}");
        // every file starts with the header
        for e in fs::read_dir(&dir).unwrap() {
            let txt = fs::read_to_string(e.unwrap().path()).unwrap();
            assert!(txt.starts_with(H_EVENTS));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_start_with_the_time_and_end_with_the_table() {
        let dir = tmp("names");
        let mut s = CsvSink::new(&dir, DEFAULT_MAX_BYTES).unwrap();
        s.append("events", H_EVENTS, &["1".into()]).unwrap();
        s.append("link", H_LINK, &["1".into()]).unwrap();
        let mut names: Vec<String> = s
            .current_files()
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        // 20261210_115204_002_link.csv
        for (n, table) in names.iter().zip(["events", "link"]) {
            let parts: Vec<&str> = n.splitn(4, '_').collect();
            assert_eq!(parts.len(), 4, "{n}");
            assert!(
                parts[0].len() == 8 && parts[0].bytes().all(|b| b.is_ascii_digit()),
                "{n}"
            );
            assert!(
                parts[1].len() == 6 && parts[1].bytes().all(|b| b.is_ascii_digit()),
                "{n}"
            );
            assert!(
                parts[2].len() == 3 && parts[2].bytes().all(|b| b.is_ascii_digit()),
                "{n}"
            );
            assert_eq!(parts[3], format!("{table}.csv"), "{n}");
        }
        // within one recording the number keeps the order of creation
        assert!(names[0].ends_with("_001_events.csv") && names[1].ends_with("_002_link.csv"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gesamtgrenze_loescht_aelteste_zuerst() {
        let dir = tmp("cap");
        fs::create_dir_all(&dir).unwrap();
        for i in 0..4 {
            fs::write(dir.join(format!("old_{i}.csv")), vec![b'x'; 100]).unwrap();
            std::thread::sleep(Duration::from_millis(15));
        }
        let s = CsvSink::new(&dir, DEFAULT_MAX_BYTES).unwrap();
        assert_eq!(s.enforce_total_cap(250).unwrap(), 2); // 400 B -> 200 B
        assert!(!dir.join("old_0.csv").exists() && !dir.join("old_1.csv").exists());
        assert!(dir.join("old_3.csv").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn retention_loescht_alte_dateien_aber_nie_eine_offene() {
        let dir = tmp("ret");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("old.csv"), b"x").unwrap();
        let mut s = CsvSink::new(&dir, DEFAULT_MAX_BYTES).unwrap();
        s.append("events", H_EVENTS, &["1".into(), "a".into(), "b".into()])
            .unwrap();
        s.flush();
        assert_eq!(s.prune(Duration::from_secs(3600)).unwrap(), 0);
        std::thread::sleep(Duration::from_millis(30));
        // the old file goes, the one being written stays although it is just as "old"
        assert_eq!(s.prune(Duration::from_millis(1)).unwrap(), 1);
        assert!(!dir.join("old.csv").exists());
        assert_eq!(s.current_files().len(), 1);
        assert!(s.current_files()[0].exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_limits_are_kept_while_recording_every_new_file_checks_them() {
        let dir = tmp("rotlimit");
        fs::create_dir_all(&dir).unwrap();
        for i in 0..4 {
            fs::write(dir.join(format!("old_{i}.csv")), vec![b'x'; 100]).unwrap();
            std::thread::sleep(Duration::from_millis(15));
        }
        // 400 B of foreign files, cap 250 B; the sink rotates at 60 B. A short header: the
        // numbers below are about the sizes of the files, not about a table
        const H: &str = "a,b,c";
        let mut s = CsvSink::new(&dir, 60)
            .unwrap()
            .with_limits(Duration::from_secs(3600), 250);
        assert_eq!(s.take_removed(), 0, "nothing happens before the first file");
        s.append("events", H, &["1".into(), "a".into(), "b".into()])
            .unwrap();
        assert_eq!(
            s.take_removed(),
            2,
            "the first file already trims 400 B to 200 B"
        );
        assert_eq!(s.take_removed(), 0, "the counter is taken");
        // fill: every rotation opens a new file and trims again; the open file survives
        for i in 0..20 {
            s.append(
                "events",
                H,
                &[i.to_string(), "aaaaaaaaaa".into(), "b".into()],
            )
            .unwrap();
        }
        s.flush();
        let total: u64 = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().metadata().unwrap().len())
            .sum();
        assert!(total <= 250 + 60, "{total} B in the folder");
        assert!(s.take_removed() > 0);
        assert!(s.current_files().iter().all(|p| p.exists()));
        let _ = fs::remove_dir_all(&dir);
    }
}
