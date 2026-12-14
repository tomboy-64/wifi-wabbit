//! CSV persistence with rotation (size) and retention (age).
//!
//! * Each table has its own schema and its own files.
//! * Every recording gets a **folder of its own** in the log directory, named after its start
//!   (`20261210_115204`; `_2`, `_3` … if two start within one second). The files of a recording
//!   – and those only – are in it.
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
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use crate::localtime::stamp_now;
use crate::models::TimestampMs;

/// Do new recordings stay private to the user? Set once at program start (see [`set_private`]).
static PRIVATE: AtomicBool = AtomicBool::new(false);

/// Makes the recordings that start from now on private to the user: on Unix their folders get the
/// mode 700 and their files 600 (without it the process's umask decides, usually 755 / 644, so
/// other users of the machine can read them where the home folder is open). A recording holds the
/// SSID and BSSID of the access points around, the address and the checked URL and domain.
/// Folders and files that exist are not touched. Elsewhere this changes nothing: Windows and
/// Android keep a user's data folder private themselves.
pub fn set_private(on: bool) {
    PRIVATE.store(on, Ordering::Relaxed);
}

pub const DEFAULT_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// 90 days. (24 months would be ≈ 20 GB at 500 ms recording, see docs/ARCHITECTURE.md G2.)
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
    /// The log directory: the folders of all recordings.
    base: PathBuf,
    /// The folder of this recording.
    dir: PathBuf,
    max_bytes: u64,
    tables: HashMap<&'static str, OpenTable>,
    seq: u32,
    /// New files are private to the user (Unix: mode 600).
    private: bool,
    /// (retention, total cap), applied by [`maintain`](Self::maintain) – at the start and every
    /// time a new file is opened, so a recording of weeks stays within the limits too.
    limits: Option<(Duration, u64)>,
    /// Files deleted by the limits since the last [`take_removed`](Self::take_removed).
    removed: usize,
}

/// The name of the folder of a recording that starts now: `20261210_115204`.
fn recording_dir_name(n: u32) -> String {
    let stamp = stamp_now();
    if n <= 1 {
        stamp
    } else {
        format!("{stamp}_{n}")
    }
}

/// Is this the name of a recording folder (`20261210_115204`, `20261210_115204_2`)?
pub fn is_recording_dir_name(name: &str) -> bool {
    let mut parts = name.split('_');
    let digits = |p: Option<&str>, n: usize| {
        p.is_some_and(|p| p.len() == n && p.bytes().all(|b| b.is_ascii_digit()))
    };
    digits(parts.next(), 8)
        && digits(parts.next(), 6)
        && match parts.next() {
            None => true,
            Some(n) => {
                !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && parts.next().is_none()
            }
        }
}

/// `create_dir` (`recursive`: `create_dir_all`) – private to the user on Unix when asked to.
fn make_dir(path: &Path, recursive: bool, private: bool) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(recursive);
    #[cfg(unix)]
    {
        if private {
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = private; // the platform keeps a user's data folder private itself
    }
    b.create(path)
}

fn create_recording_dir(base: &Path, private: bool) -> io::Result<PathBuf> {
    for n in 1..=999 {
        let p = base.join(recording_dir_name(n));
        match make_dir(&p, false, private) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free recording folder name",
    ))
}

/// Is this the name of a file the program writes into a recording folder – time, running number,
/// table: `20261210_115204_001_link.csv`?
pub fn is_recording_file_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".csv") else {
        return false;
    };
    let mut parts = stem.splitn(4, '_');
    // `n..=m` digits
    let digits = |p: Option<&str>, n: usize, m: usize| {
        p.is_some_and(|p| (n..=m).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
    };
    digits(parts.next(), 8, 8)
        && digits(parts.next(), 6, 6)
        && digits(parts.next(), 3, usize::MAX) // `{:03}`: three digits or more
        && parts.next().is_some_and(|t| {
            !t.is_empty() && t.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        })
}

/// The files the limits may delete: what the program wrote into the recording folders of the log
/// directory ([`is_recording_dir_name`], [`is_recording_file_name`]). Nothing else is ever looked
/// at – not other files, other folders, loose files of earlier builds or links (a link is neither
/// a folder nor a file here, whatever it points to): the log directory may be a folder somebody
/// else keeps files in.
fn csv_files(base: &Path) -> io::Result<Vec<PathBuf>> {
    let named = |e: &fs::DirEntry, ok: fn(&str) -> bool| e.file_name().to_str().is_some_and(ok);
    let mut v = Vec::new();
    for dir in fs::read_dir(base)?.filter_map(|e| e.ok()) {
        // `DirEntry::file_type` does not follow links
        if !(dir.file_type().is_ok_and(|t| t.is_dir()) && named(&dir, is_recording_dir_name)) {
            continue;
        }
        let Ok(inner) = fs::read_dir(dir.path()) else {
            continue;
        };
        v.extend(
            inner
                .filter_map(|e| e.ok())
                .filter(|f| {
                    f.file_type().is_ok_and(|t| t.is_file()) && named(f, is_recording_file_name)
                })
                .map(|f| f.path()),
        );
    }
    Ok(v)
}

impl CsvSink {
    /// Starts a recording: creates its folder in `base`. Private to the user if
    /// [`set_private`] said so.
    pub fn new(base: impl Into<PathBuf>, max_bytes: u64) -> io::Result<Self> {
        Self::new_with(base, max_bytes, PRIVATE.load(Ordering::Relaxed))
    }

    /// [`CsvSink::new`] with the choice made here instead of by [`set_private`].
    pub fn new_with(base: impl Into<PathBuf>, max_bytes: u64, private: bool) -> io::Result<Self> {
        let base = base.into();
        make_dir(&base, true, private)?;
        let dir = create_recording_dir(&base, private)?;
        Ok(Self {
            base,
            dir,
            max_bytes,
            tables: HashMap::new(),
            seq: 0,
            private,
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
        self.remove_empty_recordings();
    }

    /// Removes the folders of earlier recordings that the limits emptied (never this one).
    fn remove_empty_recordings(&self) {
        let Ok(entries) = fs::read_dir(&self.base) else {
            return;
        };
        for p in entries.filter_map(|e| e.ok()).map(|e| e.path()) {
            let is_recording = p
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(is_recording_dir_name);
            if is_recording && p != self.dir {
                let _ = fs::remove_dir(&p); // only succeeds when it is empty
            }
        }
    }

    /// How many files the limits deleted since the last call.
    pub fn take_removed(&mut self) -> usize {
        std::mem::take(&mut self.removed)
    }

    /// The folder of this recording.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The log directory the recording folder is in.
    pub fn base(&self) -> &Path {
        &self.base
    }

    fn open_new(&mut self, table: &'static str, header: &str) -> io::Result<OpenTable> {
        self.seq += 1;
        let stamp = stamp_now();
        let path = self
            .dir
            .join(format!("{stamp}_{:03}_{table}.csv", self.seq));
        let mut opts = OpenOptions::new();
        opts.create_new(true).append(true);
        #[cfg(unix)]
        {
            if self.private {
                std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = self.private;
        }
        let mut file = opts.open(&path)?;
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

    /// Deletes the program's own files in the recording folders (see `csv_files`) that are older
    /// than `max_age`. A file this sink has open stays, however long nothing was written to it
    /// (a rarely used table).
    pub fn prune(&self, max_age: Duration) -> io::Result<usize> {
        let now = SystemTime::now();
        let open = self.current_files();
        let mut removed = 0;
        for p in csv_files(&self.base)? {
            if !open.contains(&p)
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

    /// Deletes the oldest of the program's own files in the recording folders (see `csv_files`)
    /// until their total is below `max_total`. Currently open files are left untouched.
    pub fn enforce_total_cap(&self, max_total: u64) -> io::Result<usize> {
        let open: Vec<PathBuf> = self.current_files();
        let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
        for p in csv_files(&self.base)? {
            if let Ok(m) = fs::metadata(&p) {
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

    /// A file of an earlier recording: `<base>/<folder>/<folder>_001_link.csv` of `len` bytes.
    fn earlier_file(base: &Path, folder: &str, len: usize) -> PathBuf {
        let dir = base.join(folder);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{folder}_001_link.csv"));
        fs::write(&p, vec![b'x'; len]).unwrap();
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
        let n = fs::read_dir(s.dir()).unwrap().count();
        assert!(n > 1, "expected several files, got {n}");
        // every file starts with the header
        for e in fs::read_dir(s.dir()).unwrap() {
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
        let old: Vec<PathBuf> = (0..4)
            .map(|i| {
                let p = earlier_file(&dir, &format!("2025010{i}_000000"), 100);
                std::thread::sleep(Duration::from_millis(15));
                p
            })
            .collect();
        let s = CsvSink::new(&dir, DEFAULT_MAX_BYTES).unwrap();
        assert_eq!(s.enforce_total_cap(250).unwrap(), 2); // 400 B -> 200 B
        assert!(!old[0].exists() && !old[1].exists());
        assert!(old[3].exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn retention_loescht_alte_dateien_aber_nie_eine_offene() {
        let dir = tmp("ret");
        let old = earlier_file(&dir, "20250101_000000", 1);
        let mut s = CsvSink::new(&dir, DEFAULT_MAX_BYTES).unwrap();
        s.append("events", H_EVENTS, &["1".into(), "a".into(), "b".into()])
            .unwrap();
        s.flush();
        assert_eq!(s.prune(Duration::from_secs(3600)).unwrap(), 0);
        std::thread::sleep(Duration::from_millis(30));
        // the old file goes, the one being written stays although it is just as "old"
        assert_eq!(s.prune(Duration::from_millis(1)).unwrap(), 1);
        assert!(!old.exists());
        assert_eq!(s.current_files().len(), 1);
        assert!(s.current_files()[0].exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_limits_are_kept_while_recording_every_new_file_checks_them() {
        let dir = tmp("rotlimit");
        for i in 0..4 {
            earlier_file(&dir, &format!("2025010{i}_000000"), 100);
            std::thread::sleep(Duration::from_millis(15));
        }
        // 400 B of earlier recordings, cap 250 B; the sink rotates at 60 B. A short header: the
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
        let total: u64 = csv_files(&dir)
            .unwrap()
            .iter()
            .map(|p| p.metadata().unwrap().len())
            .sum();
        assert!(total <= 250 + 60, "{total} B in the folder");
        assert!(s.take_removed() > 0);
        assert!(s.current_files().iter().all(|p| p.exists()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_recording_has_a_folder_named_after_its_start_and_only_its_files_are_in_it() {
        let base = tmp("folders");
        let mut a = CsvSink::new(&base, DEFAULT_MAX_BYTES).unwrap();
        let b = CsvSink::new(&base, DEFAULT_MAX_BYTES).unwrap();
        assert_ne!(a.dir(), b.dir(), "two recordings in one second");
        assert_eq!(a.base(), base.as_path());
        for s in [&a, &b] {
            assert_eq!(s.dir().parent(), Some(base.as_path()));
            let name = s.dir().file_name().unwrap().to_str().unwrap();
            assert!(is_recording_dir_name(name), "{name}");
        }
        a.append("events", H_EVENTS, &["1".into()]).unwrap();
        a.append("link", H_LINK, &["1".into()]).unwrap();
        let in_a = fs::read_dir(a.dir()).unwrap().count();
        assert_eq!(in_a, 2);
        assert_eq!(fs::read_dir(b.dir()).unwrap().count(), 0);
        // nothing loose in the log directory
        let loose = fs::read_dir(&base)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().path().is_file())
            .count();
        assert_eq!(loose, 0);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn only_names_like_the_start_time_are_recording_folders() {
        for ok in ["20261210_115204", "20261210_115204_2", "20261210_115204_12"] {
            assert!(is_recording_dir_name(ok), "{ok}");
        }
        for bad in [
            "",
            "logs",
            "20261210",
            "20261210_1152",
            "20261210_115204_",
            "20261210_115204_x",
            "20261210_115204_2_3",
            "2026121a_115204",
            "20261210_115204.csv",
        ] {
            assert!(!is_recording_dir_name(bad), "{bad}");
        }
    }

    #[test]
    fn the_limits_reach_into_the_folders_of_earlier_recordings_and_clear_away_the_empty_ones() {
        let base = tmp("folders_limits");
        let old = base.join("20250101_000000");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("20250101_000000_001_link.csv"), vec![b'x'; 100]).unwrap();
        fs::write(old.join("20250101_000001_002_events.csv"), vec![b'x'; 100]).unwrap();
        let other = base.join("my-notes");
        fs::create_dir_all(&other).unwrap(); // somebody else's folder: left alone
        std::thread::sleep(Duration::from_millis(30));
        let mut s = CsvSink::new(&base, DEFAULT_MAX_BYTES)
            .unwrap()
            .with_limits(Duration::from_millis(1), 1 << 30);
        s.append("events", H_EVENTS, &["1".into()]).unwrap();
        // the old files are older than the retention: gone, and the folder with them
        assert!(!old.exists(), "the emptied folder is removed");
        assert!(other.exists());
        // this recording's folder and file stay although they are as "old" as the limit says
        assert!(s.dir().exists() && s.current_files()[0].exists());
        // the same for the cap
        let base2 = tmp("folders_cap");
        let old2 = base2.join("20250101_000000");
        fs::create_dir_all(&old2).unwrap();
        fs::write(old2.join("20250101_000000_001_link.csv"), vec![b'x'; 400]).unwrap();
        let mut s2 = CsvSink::new(&base2, DEFAULT_MAX_BYTES)
            .unwrap()
            .with_limits(Duration::from_secs(3600), 100);
        s2.append("events", H_EVENTS, &["1".into()]).unwrap();
        assert!(!old2.exists());
        assert!(s2.dir().exists());
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&base2);
    }

    #[test]
    fn only_names_like_the_programs_files_are_recording_files() {
        for ok in [
            "20261210_115204_001_link.csv",
            "20261210_115204_1000_events.csv",
            "20261210_115204_012_active_probes.csv",
        ] {
            assert!(is_recording_file_name(ok), "{ok}");
        }
        for bad in [
            "",
            "notes.csv",
            "link.csv",
            "20261210_115204_001_link.txt",
            "20261210_115204_001_link.csv.bak",
            "20261210_115204_001_.csv",
            "20261210_115204_01_link.csv",
            "20261210_1152_001_link.csv",
            "2026121_115204_001_link.csv",
            "20261210_115204_001_Link.csv",
            "20261210_115204_001_li-nk.csv",
            // the build before the folders: table first
            "link_20261210_115204_001.csv",
        ] {
            assert!(!is_recording_file_name(bad), "{bad}");
        }
    }

    #[test]
    fn the_limits_delete_nothing_that_is_not_the_programs_own() {
        // a log directory somebody else keeps files in
        let base = tmp("foreign");
        fs::create_dir_all(base.join("taxes")).unwrap();
        let foreign: Vec<PathBuf> = [
            "notes.csv",                                    // loose, any name
            "link_20250101_000000_001.csv",                 // the old naming, loose
            "20250101_000000_001_link.csv",                 // our name, but loose
            "taxes/2024.csv",                               // another folder
            "taxes/20250101_000000_001_link.csv",           // our file name in another folder
            "20250101_000000/notes.csv",                    // a recording folder, another name
            "20250101_000000/20250101_000000_001_link.txt", // ... another extension
        ]
        .iter()
        .map(|f| base.join(f))
        .collect();
        fs::create_dir_all(base.join("20250101_000000")).unwrap();
        for p in &foreign {
            fs::write(p, vec![b'x'; 1000]).unwrap();
        }
        let ours = earlier_file(&base, "20250101_000000", 100);
        std::thread::sleep(Duration::from_millis(30));
        // retention 1 ms and a cap far below the foreign bytes: both limits would take everything
        let mut s = CsvSink::new(&base, DEFAULT_MAX_BYTES)
            .unwrap()
            .with_limits(Duration::from_millis(1), 10);
        s.append("events", H_EVENTS, &["1".into()]).unwrap();
        assert!(!ours.exists(), "the program's own old file goes");
        assert_eq!(s.take_removed(), 1);
        for p in &foreign {
            assert!(p.exists(), "{} was deleted", p.display());
        }
        assert!(
            base.join("20250101_000000").exists(),
            "a folder with other files stays"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn the_limits_do_not_follow_links() {
        use std::os::unix::fs::symlink;
        let base = tmp("links");
        let elsewhere = tmp("links_elsewhere");
        // a folder somewhere else that looks like ours inside
        let outside = earlier_file(&elsewhere, "20250101_000000", 100);
        fs::create_dir_all(&base).unwrap();
        // a link named like a recording folder, pointing at it
        symlink(
            elsewhere.join("20250101_000000"),
            base.join("20250101_000000"),
        )
        .unwrap();
        // a recording folder of ours with a link named like our files, pointing at a foreign file
        let mine = base.join("20250202_000000");
        fs::create_dir_all(&mine).unwrap();
        let precious = elsewhere.join("precious.csv");
        fs::write(&precious, b"x").unwrap();
        symlink(&precious, mine.join("20250202_000000_001_link.csv")).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let mut s = CsvSink::new(&base, DEFAULT_MAX_BYTES)
            .unwrap()
            .with_limits(Duration::from_millis(1), 10);
        s.append("events", H_EVENTS, &["1".into()]).unwrap();
        assert_eq!(s.take_removed(), 0);
        assert!(outside.exists() && precious.exists());
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn foreign_files_do_not_count_towards_the_total_cap() {
        let base = tmp("foreign_cap");
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("big.csv"), vec![b'x'; 5000]).unwrap();
        let earlier = earlier_file(&base, "20250101_000000", 100);
        // cap 1 000 B: the program's files (100 B + one header) fit, the 5 000 B of somebody else do not count
        let mut s = CsvSink::new(&base, DEFAULT_MAX_BYTES)
            .unwrap()
            .with_limits(Duration::from_secs(3600), 1000);
        s.append("events", H_EVENTS, &["1".into()]).unwrap();
        assert!(earlier.exists());
        assert_eq!(s.take_removed(), 0);
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn a_private_recording_is_readable_by_its_user_only() {
        let base = tmp("private").join("logs"); // neither the log folder nor its parent exist yet
        let mut s = CsvSink::new_with(&base, DEFAULT_MAX_BYTES, true).unwrap();
        s.append("events", H_EVENTS, &["1".into()]).unwrap();
        s.append("link", H_LINK, &["1".into()]).unwrap();
        s.flush();
        assert_eq!(mode(&base), 0o700, "the log folder that was made");
        assert_eq!(mode(s.dir()), 0o700, "the recording folder");
        for f in s.current_files() {
            assert_eq!(mode(&f), 0o600, "{}", f.display());
        }
        let _ = fs::remove_dir_all(base.parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_exists_keeps_its_mode_and_a_sink_that_is_not_private_leaves_the_mode_to_the_system()
     {
        use std::os::unix::fs::PermissionsExt;
        let base = tmp("private_existing");
        fs::create_dir_all(&base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
        let s = CsvSink::new_with(&base, DEFAULT_MAX_BYTES, true).unwrap();
        assert_eq!(mode(&base), 0o755, "an existing log folder is not changed");
        assert_eq!(mode(s.dir()), 0o700);
        // not private: the same mode a plain `create_dir` gets here (it depends on the umask)
        let plain = base.join("plain");
        fs::create_dir(&plain).unwrap();
        let mut t = CsvSink::new_with(&base, DEFAULT_MAX_BYTES, false).unwrap();
        t.append("events", H_EVENTS, &["1".into()]).unwrap();
        assert_eq!(mode(t.dir()), mode(&plain));
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn new_takes_the_program_wide_choice() {
        // The only test that sets the flag. Another test that makes a sink in the meantime gets a
        // private one; none of them looks at modes except through `new_with`.
        let base = tmp("private_global");
        set_private(true);
        let s = CsvSink::new(&base, DEFAULT_MAX_BYTES);
        set_private(false);
        let s = s.unwrap();
        assert_eq!(mode(s.dir()), 0o700);
        let _ = fs::remove_dir_all(&base);
    }
}
