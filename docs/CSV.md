# CSV reference

Version 0.8.13 · German: [CSV-de.md](CSV-de.md) · Requirement: README G1 / G2

wifi-wabbit records seven tables while **Recording** is on. Each table has its own files; nothing is
written while recording is off. This page says what every column means, in which unit, when a cell
is empty, and how the tables are joined.

## 1 · Files

| | |
|---|---|
| **Folder** | see README G1 (`WIFI_WABBIT_LOG_DIR` overrides it); the recording panel shows the open files |
| **Name** | `<table>_<YYYYMMDD_HHMMSS>_<seq>.csv` – the time is the **local** time at which the file was created; `<seq>` (3 digits) counts all new files of one program start, over all tables, beginning with 001 |
| **Encoding** | UTF-8, **no BOM**, lines end with LF |
| **Header** | the first line of **every** file; always read columns by **name**, never by position |
| **Quoting** | RFC 4180: a field containing `,` `"` CR or LF is put in double quotes, a `"` inside is doubled |
| **Formulas** | text a spreadsheet would run (starts with `=`, `+`, `-`, `@`, tab or CR and is not a plain number) gets a leading `'`; numbers, also negative ones, are written as they are |
| **Rotation** | a table gets a new file (with header) when its file reaches 10 MiB |
| **Retention** | files older than 90 days (by modification time) are deleted, and the oldest files go first while all CSV files together exceed 2 GiB; open files are kept. **Both are applied when recording starts**, not continuously during a long recording |

**Empty cell = not measurable** (the platform does not provide the value, or there was none). It never
stands for `0`. A `0` is a measured zero.

**Files of different versions.** The log folder can hold files of several versions side by side, and
a column list changes between versions (section 7). Files written by an older version simply lack the
newer columns; reading by column name – e.g. `pandas.concat` over the files – leaves them empty.

## 2 · Conventions

| | |
|---|---|
| `ts_ms` | milliseconds since 1970-01-01 00:00:00 **UTC** (Unix epoch), integer. Passive tables: the time of the sample or event. Active tables: see section 5 |
| `*_ms` | milliseconds. Decimal (`5.50`) only in `active_dns`, otherwise integer |
| `bssid`, `*_bssid` | `aa:bb:cc:dd:ee:ff`, lower case |
| `rssi_dbm` | dBm, negative integer |
| text | English; free text (`ssid`, `detail`, `finding`, `text`, `note`) may contain anything the network or the OS reports |

## 3 · How the tables belong together

```
connection / link_stats   one row per sample, same ts_ms in both (while connected)
roaming                   one row per roam ─ session, run, probe_id ─┐
events, anomalies         by ts_ms                                   │
                                                                     ▼
active_probes             one row per HTTP check ── session + run ── active_dns   one row per DNS server
(session, run, probe_id)                                             (session, run, check_id)
```

* **`session`** – the time (`ts_ms` scale) at which the program was started. `run`, `probe_id` and
  `check_id` are counted from 1 **with every program start**, so a number alone is ambiguous between
  files of different starts. **`session` + number is the key.**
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
read = lambda t: pd.concat(pd.read_csv(f) for f in sorted(glob.glob(f"{t}_*.csv")))
probes, dns, roam = read("active_probes"), read("active_dns"), read("roaming")
runs  = probes.merge(dns, on=["session", "run"], suffixes=("_http", "_dns"))   # both checks of a run
after = roam.merge(probes, on=["session", "run"], suffixes=("_roam", "_http")) # roam → its HTTP check
```

## 4 · Passive tables

Written once per monitor tick (setting `poll_ms`, default 500 ms, 100–5000 ms) and on events. The
sampling interval is the setting, not a guarantee: a busy system can delay a tick.

### `connection` – the link, one row per tick **while connected**

| column | type | meaning |
|---|---|---|
| `ts_ms` | int | time of the sample |
| `ssid` | text | network name as the OS reports it |
| `bssid` | text | access point the adapter is associated with |
| `rssi_dbm` | int | received signal strength (dBm) |
| `signal_pct` | int 0–100 | **Linux, Android:** `clamp(2·(rssi_dbm + 100), 0, 100)`, i.e. −100 dBm = 0, −50 dBm = 100. **Windows:** the driver's own "signal quality" (`wlanSignalQuality`), *not* derived from `rssi_dbm` – not comparable between platforms |
| `channel` | int | channel number (band from `freq_mhz`) |
| `freq_mhz` | int | centre frequency of the channel |
| `standard` | text | `a/b/g`, `Wi-Fi 4` … `Wi-Fi 8` – the PHY generation of the current link |
| `rx_mbps`, `tx_mbps` | float | negotiated link rate (Mbit/s), **not** throughput; may be fractional; empty if the OS gives none |

No row while disconnected (`link_stats` goes on).

### `link_stats` – counters, one row per tick (also while disconnected)

All counters are **cumulative**, not per interval – take differences. The scope depends on the source:

| column | Linux | Windows | Android |
|---|---|---|---|
| `rx_bytes`, `tx_bytes` | interface counter (sysfs) | interface counter | traffic statistics of the device |
| `rx_errors`, `tx_errors`, `rx_dropped`, `tx_dropped` | interface counter (sysfs) | interface counter (`errors`, `discards`) | empty |
| `retries` | MAC TX retries of the **station, since association – back to 0 at every roam** | empty | empty |
| `beacon_loss` | beacon-loss count of the **station, since association – back to 0 at every roam** | empty | empty |

Interface counters are not reset by a roam; they restart only when the interface or driver is
(re)created. **`retries` and `beacon_loss` on Linux fall back at every association** – the file has no
column that marks the new association; the `bssid` of `connection` at the same `ts_ms` does. A
negative difference between two rows therefore means "new association", not "negative retries".

### `roaming` – one row per roam

| column | type | meaning |
|---|---|---|
| `ts_ms` | int | time of the roam event, as the platform backend delivers it |
| `from_bssid`, `to_bssid` | text | access point left / joined |
| `reason_domain` | text | number space of `reason_value`: `Ieee80211`, `WindowsWlan` or `AndroidSupplicant` (Rust enum name); empty without reason |
| `reason_value` | int | reason code **in that domain** – values of different domains are not comparable; empty without reason |
| `duration_ms` | int | duration of the roam as the platform reports it; empty if unknown |
| `retries_before`, `rx_errors_before`, `beacon_loss_before` | int | **increase** of the counter within the 10 s before the roam (last minus first sample of the window; `0` if the window has one sample or the counter fell back); empty if the window holds no sample (e.g. a roam right after the start) or the platform has no such counter (Windows: `retries`, `beacon_loss`; Android: all three) |
| `rssi_before` | int | last RSSI sample before the roam (dBm) |
| `inferred_ft` | bool | **inference, not a measurement:** `true` if `duration_ms` < 100 (probably Fast Transition), `false` if ≥ 200 (probably a full handshake), empty in between or without duration |
| `session`, `run`, `probe_id` | int | keys of the checks the roam started (section 3); `session` is always set, `run` and `probe_id` are empty if no check was ticked |
| `finding` | text | one sentence the correlator derived from the columns above |

### `events` – what the platform reported

| column | type | meaning |
|---|---|---|
| `ts_ms` | int | time of the event |
| `kind` | text | `connect`, `disconnect`, `roam`, `supplicant_state`, `dhcp`, `dns_failure`, `beacon_loss`, `link_state` |
| `detail` | text | the same text as the log line; BSSIDs are shortened to their last three bytes (`…11:22:02`) – use `roaming` for full addresses |

### `anomalies` – deviations the correlator flagged at a roam

| column | type | meaning |
|---|---|---|
| `ts_ms` | int | time of the roam |
| `metric` | text | `roam_duration_ms` (longer than 3× the median of the last 5 minutes, at least 300 ms) or `rssi_dbm` (RSSI before the roam at least 15 dB below the median of the last 5 minutes) |
| `value` | float | the measured value |
| `baseline` | float | the median it was compared with |
| `text` | text | the sentence shown in the log |

## 5 · Active tables

The checks **generate traffic**, so they have their own files and are never mixed into the passive
ones. A check runs at program start, after every connect and AP change (each only if ticked), and on
the **Check** button.

* **`ts_ms` is the start of the check; the row is written when the check ends** (a timeout takes
  seconds). Rows are therefore not ordered by `ts_ms` when checks overlap.
* A check that ends **after recording was stopped** leaves no row; a check that began before
  recording started but ends during it does.
* Each check takes its DNS servers from the adapter's current network details, at the time it runs.

### `active_probes` – HTTP check, one row per check

| column | type | meaning |
|---|---|---|
| `session`, `run`, `probe_id` | int | keys (section 3) |
| `ts_ms` | int | start of the check |
| `url` | text | the URL asked (plain `http://` – HTTPS is not implemented) |
| `outcome` | text | `ok` (status 2xx/3xx; for `…/generate_204` only 204), `http_error` (other status – on `generate_204` also 200, which is what a captive portal answers), `dns_error`, `tcp_refused`, `tls_error`, `timeout` |
| `detail` | text | the line shown in the UI (`OK · 24 ms`, `HTTP 503 · 80 ms`, `Timeout after 3000 ms` …); text for people, parse the numeric columns instead |
| `duration_ms` | int | start of the check until its result, **whatever the result** (answer, error or timeout); includes name resolution and connecting |
| `status` | int | HTTP status of the answer; empty if there was none (network errors, unreadable answer, invalid URL) |
| `dns_ms` | int | time the **HTTP check itself** needed to resolve the name through the system resolver (what an application experiences, caches included); empty if the lookup failed or the host is an IP address. **Not** the result of the DNS check |

The row has **no BSSID and no trigger** – take them from `active_dns` of the same run, or from
`connection` at `ts_ms`.

### `active_dns` – DNS check, one row per DNS server of one check

Per server the check asks a unique name that cannot exist (`wabbit-<random>.<domain>`, the resolver
has to ask upstream – **uncached**, the answer is `NXDOMAIN`) and the domain itself twice (**cached**).
At most three servers per check, in parallel; servers on loopback and link-local IPv6 are not asked.

| column | type | meaning |
|---|---|---|
| `session`, `run`, `check_id` | int | keys (section 3); all rows of one check share them |
| `ts_ms` | int | start of the check (same in all rows of the check) |
| `bssid` | text | access point the adapter was on when the check started |
| `trigger` | text | `at start`, `after connect`, `after roam`, `manual` |
| `domain` | text | the domain of the check (setting) |
| `server` | text | the DNS server asked (IP address) |
| `cached_ms`, `uncached_ms` | float | answer time in ms with two decimals; empty unless the answer was usable (`NOERROR` or `NXDOMAIN`) |
| `cached_result`, `uncached_result` | text | `NOERROR`, `NXDOMAIN`, `SERVFAIL`, `REFUSED`, `FORMERR`, `NOTIMP`, `rcode <n>`, `timeout`, or `error` (the query could not be sent – the reason is in `note`) |
| `note` | text | empty if nothing is doubtful. Otherwise: why the numbers cannot be trusted (`answers a name that cannot exist …` – NXDOMAIN rewriting or a wildcard; `the resolver refused or failed the lookup`) and/or the reason for `error` (`queries failed: …`, `cached query failed: …`, `uncached query failed: …`), separated by `; ` |

A DNS check that has **no server to ask** (none handed out, or only loopback/link-local ones) writes
**no row**; the reason is only in the log.

## 6 · What the files cannot tell

* **Retries / beacon loss on Linux** reset at every association, see `link_stats`. On Windows and
  Android they do not exist.
* **`signal_pct`** has two definitions (Linux/Android versus Windows).
* **Active-table timestamps are start times**, the row order is completion order.
* **Counters are sampled**, not logged per frame: a roam between two samples shows in the difference
  of the surrounding rows; the 10 s window of `roaming` is a different, shorter view of the same data.
* **A failed write** (disk full, folder gone) is shown in the recording panel as `CSV error: <table>:
  <reason>`; the row is lost.

## 7 · Schema history

| version | change |
|---|---|
| **0.8.13** | `active_probes`: new first columns `session`, `run`; new columns `duration_ms`, `status` (before `dns_ms`). `active_dns`: new first columns `session`, `run`; `note` now also carries the reason of an `error`. `roaming`: new columns `session`, `run` (before `probe_id`). A failed write to an active table is reported like one to a passive table. |
| 0.8.12 | none (the headers equal those of 0.8.11) |
| 0.8.11 and earlier | the columns above without the 0.8.13 changes. Older steps are in the README table: 0.8.11 `active_probes.dns_ms`, 0.8.10 the file `active_dns`, 0.8.9 the formula guard |
