# CSV reference

Version 0.8.13 · German: [CSV-de.md](CSV-de.md)

wifi-wabbit records seven tables while **Recording** is on. Each table has its own files; nothing is
written while recording is off. This page says what every column means, in which unit, when a cell
is empty, and how the tables are joined.

## Start here – for a person or an LLM analysing a recording

This page is meant to be handed over **together with the CSV files of one recording** and to be
sufficient on its own. Read this section first, then look up columns in sections 1–6.

**What the program is.** wifi-wabbit watches the Wi-Fi link of one adapter (Linux, Windows or
Android), notes disconnects and roams, and – separately and only when it is switched on – runs an
*active* online check (HTTP and DNS) to see whether the network works after a change. The *passive*
tables (`connection`, `link_stats`, `roaming`, `events`, `anomalies`) only read what the system
already knows; the *active* tables (`active_probes`, `active_dns`) are the results of checks that
generated traffic.

**Ground rules**

* A recording is the set of files that were created between **Record** and **Stop**. Their names
  begin with the local time (`20261210_115204_001_connection.csv`); `001`… counts the files of that
  recording. Several recordings in one folder are separate – do not mix them.
* **A table without a file had no rows.** No `roaming` file means no roam was seen, no `anomalies`
  file means nothing was flagged, no `active_*` file means no check ended in the recording.
* `ts_ms` is **UTC** (milliseconds since 1970). File names and the log are **local time**. Ask the
  person for their time zone and convert before relating the data to what they say they did.
* **Empty cell = not measurable**, never `0`. A platform that cannot give a value leaves the column
  empty throughout (Windows has no `retries`, Android has no error counters).
* `session` is the program start; `assoc` counts the associations of a session. Rows of different
  `session` are never comparable by `assoc`, `run`, `probe_id` or `check_id`.
* Counters in `link_stats` are **cumulative**. Difference them within one `(session, assoc)`; on
  Linux `retries` and `beacon_loss` restart at 0 with every association.
* `rx_mbps` / `tx_mbps` are the negotiated link rate, **not** throughput. `rssi_dbm` is the last
  value the driver reported and can be stale in the moments a link is breaking up.

**A way through a recording**

1. Count the sessions and, per session, list the associations: the first and last `ts_ms`, `ssid`,
   `bssid`, `channel` / `freq_mhz` (from `connection`), and the duration. An `assoc` that is empty
   means *not associated*.
2. Take every `disconnect` and `roam` in `events` and every row of `roaming`. A `roam` that follows
   a `disconnect` within a few seconds is a **reconnect** (often to the sibling radio of the same
   access point), not a handover; its `duration_ms` and `inferred_ft` are empty then.
3. For each of them look at `link_stats` in the 10–20 s before: did `rx_bytes` stop growing, did
   `retries` jump, how many `beacon_loss` events are there in `events`, how did `rssi_dbm` move
   (from `connection`) – the columns `retries_before`, `beacon_loss_before`, `rssi_before` and the
   `finding` in `roaming` are the program's own summary of the same.
4. Look at the checks that follow in the same `run` (`roaming.run`, or by time): did `active_probes`
   say `ok`, how long did `duration_ms` take, did `active_dns` answer from every `server`.
5. Say what the data supports and what it does not; section 6 lists what the files cannot tell.

**What a link loss looks like in the data** (seen on a real Linux recording with an Intel-class
driver; other drivers may differ):

* `rx_bytes` stops growing, `retries` rises quickly;
* a series of `beacon_loss` events about 100 ms apart (the `beacon_loss` *counter* may stay at 0 –
  some drivers never move it);
* an `events` row `disconnect` with a reason such as `802.11 #4 (inactivity)`, which usually means
  the station gave up on an access point that had gone silent;
* one to two seconds later a `roam` / `connect` with a **new** `assoc`, possibly to another BSSID of
  the same SSID (here: 5 GHz ↔ 2.4 GHz of the same device);
* **`rssi_dbm` can stay strong throughout** (−40 … −50 dBm). A strong signal before a loss points
  away from "too far from the access point" and towards interference, the access point or a driver
  / power-save problem – but one recording cannot decide which.

**Pitfalls**

* `active_probes.dns_ms` is what the HTTP check's own name lookup took through the system resolver;
  `active_dns` measures the DNS servers one by one. A slow or timing-out resolver shows in both and
  is **not** a Wi-Fi fault – compare with the cached time and with the same check on the other band
  or access point.
* The `ts_ms` of an active row is the **start** of the check; the row is written when it ends, so
  active tables are not sorted by `ts_ms`.
* Whether a difference is a *roaming* problem needs a comparison: the same check without a roam, or
  before and after.
* Quote the `ts_ms` (and the local time) of the rows a statement rests on, and count and sum with
  code, not by eye – the sample tables have two rows per second.

## 1 · Files

| | |
|---|---|
| **Folder** | `WIFI_WABBIT_LOG_DIR` if set; otherwise `wifi-wabbit-logs/` next to the program, or – for an installed program – `~/.local/share/wifi-wabbit/logs` (Linux) / `%LOCALAPPDATA%\wifi-wabbit\logs` (Windows); on Android the app's private folder. The log at the bottom says where the files go when recording starts and, when it stops, where they are and **from when to when** it ran; the recording panel shows the open files while recording and the last recording's folder and time frame afterwards |
| **Name** | `<YYYYMMDD_HHMMSS>_<seq>_<table>.csv`, e.g. `20261210_115204_001_connection.csv` – the time first, so a folder sorts by time, and the table at the end. The time is the **local** time at which the file was created; `<seq>` (3 digits) counts all new files of one recording, over all tables, beginning with 001 |
| **Encoding** | UTF-8, **no BOM**, lines end with LF |
| **Header** | the first line of **every** file; always read columns by **name**, never by position |
| **Quoting** | RFC 4180: a field containing `,` `"` CR or LF is put in double quotes, a `"` inside is doubled |
| **Formulas** | text a spreadsheet would run (starts with `=`, `+`, `-`, `@`, tab or CR and is not a plain number) gets a leading `'`; numbers, also negative ones, are written as they are |
| **Rotation** | a table gets a new file (with header) when its file reaches 10 MiB |
| **Retention** | files older than 90 days (by modification time) are deleted, and the oldest files go first while all CSV files together exceed 2 GiB; open files are kept. **Both are applied when recording starts**, not continuously during a long recording |
| **Size** | about 35–40 MB per day at the default 500 ms (the two sample tables make up almost all of it). With that, the 2 GiB limit – not the 90 days – decides how long files stay: roughly 55–60 days of uninterrupted recording |
| **Privacy** | every row carries the SSID and BSSID, so **any single file** tells which network and access point it was recorded on; `active_dns.server` holds the addresses of your DNS servers. Together with the times that shows where the device was – check before sharing |

**Empty cell = not measurable** (the platform does not provide the value, or there was none). It never
stands for `0`. A `0` is a measured zero.

**Files of different versions.** The log folder can hold files of several versions side by side, and
a column list changes between versions (section 7). Files written by an older version simply lack the
newer columns; reading by column name – e.g. `pandas.concat` over the files – leaves them empty.
Files named `<table>_<time>_<seq>.csv` (table first) come from builds before the current naming; a
pattern like `*_connection.csv` does not match them.

## 2 · Conventions

| | |
|---|---|
| `ts_ms` | milliseconds since 1970-01-01 00:00:00 **UTC** (Unix epoch), integer. Passive tables: the time of the sample or event. Active tables: see section 5 |
| `*_ms` | milliseconds. Decimal (`5.50`) only in `active_dns`, otherwise integer |
| `bssid`, `*_bssid` | `aa:bb:cc:dd:ee:ff`, lower case |
| `rssi_dbm` | dBm, negative integer |
| text | English; free text (`ssid`, `detail`, `finding`, `text`, `note`) may contain anything the network or the OS reports |

### The first columns of every table

Every table starts with the time and the link the row belongs to – the same five columns, in the
same order (`roaming` has `from_bssid` and `to_bssid` instead of `bssid`):

| column | type | meaning |
|---|---|---|
| `ts_ms` | int | time, see above |
| `session` | int | the time (`ts_ms` scale) at which the program was started. `assoc`, `run`, `probe_id` and `check_id` restart at 1 with every program start, so **a number is only unique together with `session`** |
| `assoc` | int | **association counter**: counted by the program, 1 for the first association of a program start. A new association starts when the sampled BSSID differs from the sample before, when there was no link in the sample before, when a roam or connect event names an AP the samples have not shown yet, or when the station counters `retries` / `beacon_loss` fall although the AP is the same. The number rises and may skip values; it is **not** the number of times the AP changed. Empty = not associated |
| `ssid` | text | network name of that association. Empty = not associated (or the OS gave none) |
| `bssid` | text | access point of that association. Empty = not associated |

What "the link the row belongs to" means per table:

| table | link of the row |
|---|---|
| `connection`, `link_stats` | the link of the sample. While disconnected `link_stats` rows have empty `assoc`, `ssid`, `bssid` (`connection` has no rows then) |
| `roaming` | `assoc` and `ssid`: the association the roam **created**; the access points are `from_bssid` and `to_bssid`. If the samples do not show the new AP yet, `ssid` is the one of the AP the roam left (a roam stays in its network) |
| `events`, `anomalies` | `roam` and `connect` events and the anomalies of a roam: the association they create; `disconnect`: the one that ended; all other events: the current one, or the one a roam or connect event has just announced, or – if the link is already gone in the samples – the one that ended at most 5 s ago; empty if there is none |
| `active_probes`, `active_dns` | the association the check was started on, with the access point the check was started for |

`ssid` is the same in every row of a recording as long as the network does not change; it is there
on purpose, so that every file can be read on its own.

## 3 · How the tables belong together

```
connection / link_stats   one row per sample, same ts_ms in both (while connected)
roaming                   one row per roam ─ session, run, probe_id ─┐
events, anomalies         by ts_ms, assoc                            │
                                                                     ▼
active_probes             one row per HTTP check ── session + run ── active_dns   one row per DNS server
(session, run, probe_id)                                             (session, run, check_id)
```

* **`session` + `assoc`** – one association: all rows of all tables that belong to it, e.g. to
  difference the station counters of `link_stats` per association.
* **`run`** – what was started together by one trigger (start, connect, AP change, button): the HTTP
  check and the DNS check of a run have the same `run`. A run with only one check ticked has only
  rows of that check.
* **`probe_id`** – the HTTP check; **`check_id`** – the DNS check. They are different numbers even
  within one run (the `run` number, the HTTP check and the DNS check each take one from the same
  counter), so join on `run`, not on the ids.
* **`roaming.run`** is the run started by the roam; empty if no check was ticked. `roaming.probe_id`
  is the HTTP check of that run (empty if HTTP was not ticked – the DNS rows are still found by
  `run`).
* Everything else is joined by time: `ts_ms` of `roaming` / `events` / `anomalies` against the
  samples of `connection` and `link_stats` (they are 500 ms apart by default).

```python
import glob, pandas as pd
read = lambda t: pd.concat(pd.read_csv(f) for f in sorted(glob.glob(f"*_{t}.csv")))
probes, dns, roam = read("active_probes"), read("active_dns"), read("roaming")
runs  = probes.merge(dns, on=["session", "run"], suffixes=("_http", "_dns"))   # both checks of a run
after = roam.merge(probes, on=["session", "run"], suffixes=("_roam", "_http")) # roam → its HTTP check

ls = read("link_stats")                                                        # per association:
ls["retries_diff"] = ls.groupby(["session", "assoc"])["retries"].diff()        # NaN on its first row
```

## 4 · Passive tables

Written once per monitor tick (setting `poll_ms`, default 500 ms, 100–5000 ms) and on events. The
sampling interval is the setting, not a guarantee: a busy system can delay a tick.

### `connection` – the link, one row per tick **while connected**

First columns: `ts_ms, session, assoc, ssid, bssid` (section 2); `ssid` and `bssid` are those of the
sample itself.

| column | type | meaning |
|---|---|---|
| `rssi_dbm` | int | received signal strength (dBm) |
| `signal_pct` | int 0–100 | **Linux, Android:** `clamp(2·(rssi_dbm + 100), 0, 100)`, i.e. −100 dBm = 0, −50 dBm = 100. **Windows:** the driver's own "signal quality" (`wlanSignalQuality`), *not* derived from `rssi_dbm` – not comparable between platforms |
| `channel` | int | channel number (band from `freq_mhz`) |
| `freq_mhz` | int | centre frequency of the channel |
| `standard` | text | `a/b/g`, `Wi-Fi 4` … `Wi-Fi 8` – the PHY generation of the current link |
| `rx_mbps`, `tx_mbps` | float | negotiated link rate (Mbit/s), **not** throughput; may be fractional; empty if the OS gives none |

No row while disconnected (`link_stats` goes on).

### `link_stats` – counters, one row per tick (also while disconnected)

First columns: `ts_ms, session, assoc, ssid, bssid`; empty `assoc`/`ssid`/`bssid` while disconnected.

All counters are **cumulative**, not per interval – take differences **within one association**
(`groupby(["session", "assoc"])`). The scope depends on the source:

| column | Linux | Windows | Android |
|---|---|---|---|
| `rx_bytes`, `tx_bytes` | interface counter (sysfs) | interface counter | traffic statistics of the device |
| `rx_errors`, `tx_errors`, `rx_dropped`, `tx_dropped` | interface counter (sysfs) | interface counter (`errors`, `discards`) | empty |
| `retries` | MAC TX retries of the **station, since association – back to 0 at every roam** | empty | empty |
| `beacon_loss` | beacon-loss count of the **station, since association – back to 0 at every roam**; some drivers never move it (0 throughout, while `events` lists beacon losses) | empty | empty |

Interface counters are not reset by a roam; they restart only when the interface or driver is
(re)created. **`retries` and `beacon_loss` on Linux fall back at every association** – that is what
`assoc` marks: the counter changes with the AP, and also when these two counters fall with the same AP.
`assoc` is the program's own view: its first row can carry the counters of the old or of the new
association by one tick, because the kernel's counters and the sampled link are read one after the
other. Ignore the first difference of an association, or treat any fall of `retries` as a reset.

### `roaming` – one row per roam

First columns: `ts_ms, session, assoc, ssid` (the association the roam created), then:

| column | type | meaning |
|---|---|---|
| `from_bssid`, `to_bssid` | text | access point left / joined |
| `reason_domain` | text | number space of `reason_value`: `Ieee80211`, `WindowsWlan` or `AndroidSupplicant` (Rust enum name); empty without reason |
| `reason_value` | int | reason code **in that domain** – values of different domains are not comparable; empty without reason |
| `duration_ms` | int | duration of the roam as the platform reports it; empty if unknown |
| `retries_before`, `rx_errors_before`, `beacon_loss_before` | int | **increase** of the counter within the 10 s before the roam (last minus first sample of the window *that has the counter* – the sample taken after the station was gone often has none; `0` if only one sample has it or the counter fell back); empty if no sample of the window has it (e.g. a roam right after the start) or the platform has no such counter (Windows: `retries`, `beacon_loss`; Android: all three). `beacon_loss_before` is the larger of that increase and the number of beacon-loss **events** in the window, because some drivers send the events but never move the counter |
| `rssi_before` | int | last RSSI sample before the roam (dBm) |
| `inferred_ft` | bool | **inference, not a measurement:** `true` if `duration_ms` < 100 (probably Fast Transition), `false` if ≥ 200 (probably a full handshake), empty in between or without duration |
| `run`, `probe_id` | int | the checks the roam started (section 3); empty if no check was ticked |
| `finding` | text | one sentence the correlator derived from the columns above |

`ts_ms` is the time of the roam event, as the platform backend delivers it.

### `events` – what the platform reported

First columns: `ts_ms, session, assoc, ssid, bssid` (section 2 says which link an event belongs to), then:

| column | type | meaning |
|---|---|---|
| `kind` | text | `connect`, `disconnect`, `roam`, `supplicant_state`, `dhcp`, `dns_failure`, `beacon_loss`, `link_state` |
| `detail` | text | the same text as the log line; BSSIDs in it are shortened to their last three bytes (`…11:22:02`) – the full address is in `bssid` |

### `anomalies` – deviations the correlator flagged at a roam

First columns: `ts_ms, session, assoc, ssid, bssid` (the association the roam created), then:

| column | type | meaning |
|---|---|---|
| `metric` | text | `roam_duration_ms` (longer than 3× the median of the last 5 minutes, at least 300 ms) or `rssi_dbm` (RSSI before the roam at least 15 dB below the median of the last 5 minutes) |
| `value` | float | the measured value |
| `baseline` | float | the median it was compared with |
| `text` | text | the sentence shown in the log |

## 5 · Active tables

The checks **generate traffic**, so they have their own files and are never mixed into the passive
ones. A check runs at program start, after every connect and AP change (each only if ticked), and on
the **Check** button.

* **`ts_ms` is the start of the check; the row is written when the check ends** (a timeout takes
  seconds). Rows are therefore not ordered by `ts_ms` when checks overlap – sort before a time join.
* A check that ends **after recording was stopped** leaves no row; a check that began before
  recording started but ends during it does.
* Each check takes its DNS servers from the adapter's current network details, at the time it runs.
* First columns of both tables: `ts_ms, session, assoc, ssid, bssid` – the association the check
  was started on and the AP it was started for – then `run`, the check's own id and `trigger`.

### `active_probes` – HTTP check, one row per check

| column | type | meaning |
|---|---|---|
| `run`, `probe_id` | int | keys (section 3) |
| `trigger` | text | `at start`, `after connect`, `after roam`, `manual` |
| `url` | text | the URL asked (plain `http://` – HTTPS is not implemented) |
| `outcome` | text | `ok` (status 2xx/3xx; for `…/generate_204` only 204), `http_error` (other status – on `generate_204` also 200, which is what a captive portal answers), `dns_error`, `tcp_refused`, `tls_error`, `timeout` |
| `detail` | text | the line shown in the UI (`OK · 24 ms`, `HTTP 503 · 80 ms`, `Timeout after 3000 ms` …); text for people, parse the numeric columns instead |
| `duration_ms` | int | start of the check until its result, **whatever the result** (answer, error or timeout); includes name resolution and connecting |
| `status` | int | HTTP status of the answer; empty if there was none (network errors, unreadable answer, invalid URL) |
| `dns_ms` | int | time the **HTTP check itself** needed to resolve the name through the system resolver (what an application experiences, caches included); empty if the lookup failed or the host is an IP address. **Not** the result of the DNS check |

### `active_dns` – DNS check, one row per DNS server of one check

Per server the check asks a unique name that cannot exist (`wabbit-<random>.<domain>`, the resolver
has to ask upstream – **uncached**, the answer is `NXDOMAIN`) and the domain itself twice (**cached**).
At most three servers per check, in parallel; servers on loopback and link-local IPv6 are not asked.

| column | type | meaning |
|---|---|---|
| `run`, `check_id` | int | keys (section 3); all rows of one check share them, and `ts_ms` and the link columns |
| `trigger` | text | `at start`, `after connect`, `after roam`, `manual` |
| `domain` | text | the domain of the check (setting) |
| `server` | text | the DNS server asked (IP address) |
| `cached_ms`, `uncached_ms` | float | answer time in ms with two decimals; empty unless the answer was usable (`NOERROR` or `NXDOMAIN`) |
| `cached_result`, `uncached_result` | text | `NOERROR`, `NXDOMAIN`, `SERVFAIL`, `REFUSED`, `FORMERR`, `NOTIMP`, `rcode <n>`, `timeout`, or `error` (the query could not be sent – the reason is in `note`) |
| `note` | text | empty if nothing is doubtful. Otherwise: why the numbers cannot be trusted (`answers a name that cannot exist …` – NXDOMAIN rewriting or a wildcard; `the resolver refused or failed the lookup`) and/or the reason for `error` (`queries failed: …`, `cached query failed: …`, `uncached query failed: …`), separated by `; ` |

A DNS check that has **no server to ask** (none handed out, or only loopback/link-local ones) writes
**no row**; the reason is only in the log.

## 6 · What the files cannot tell

* **Retries / beacon loss on Linux** reset at every association; `assoc` marks where, see `link_stats`.
  On Windows and Android they do not exist. Some Linux drivers never move `beacon_loss`; then only
  retries mark a new association with the same AP, and the beacon losses are in `events`.
* **`assoc` is what the program saw.** An association that begins and ends between two samples,
  without an event, is not counted; on Windows and Android a re-association with the same AP that no
  event reports is not either (Linux shows it in the falling counters). Very rarely an association
  is counted twice for one roam, when the sampled AP and the station counters change a tick apart.
* **`signal_pct`** has two definitions (Linux/Android versus Windows).
* **Active-table timestamps are start times**, the row order is completion order.
* **Counters are sampled**, not logged per frame: a roam between two samples shows in the difference
  of the surrounding rows; the 10 s window of `roaming` is a different, shorter view of the same data.
* **A failed write** (disk full, folder gone) is shown in the recording panel as `CSV error: <table>:
  <reason>`; the row is lost.

## 7 · Schema history

| version | change |
|---|---|
| **0.8.13** | **File names: time first, table last** (`20261210_115204_001_connection.csv`). Event rows after a link loss or right after a roam name the association they belong to; a roam keeps the SSID of the AP it left; `roaming.retries_before` / `beacon_loss_before` are filled when the last sample before the roam had no counters, and count beacon-loss events. **Every table starts with `ts_ms, session, assoc, ssid, bssid`** (`roaming`: `from_bssid`, `to_bssid`). Before, `connection` had `ssid` and `bssid` after `ts_ms`; `link_stats`, `events`, `anomalies` had only `ts_ms`; the active tables had the check id first. `active_probes`: new `run`, `trigger`, `duration_ms`, `status`. `active_dns`: new `run`; `note` also carries the reason of an `error`. `roaming`: new `run` (before `probe_id`). A failed write to an active table is reported like one to a passive table. |
| 0.8.12 | none (the headers equal those of 0.8.11) |
| 0.8.11 and earlier | the columns above without the 0.8.13 changes. Older steps: 0.8.11 `active_probes.dns_ms`, 0.8.10 the file `active_dns`, 0.8.9 the formula guard (the full version history is in `CHANGELOG.md`) |
