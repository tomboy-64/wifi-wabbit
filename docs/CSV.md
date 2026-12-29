# CSV reference

wifi-wabbit records seven tables while **Recording** is on. Each table has its own files; nothing is
written while recording is off. This page says what every column means, in which unit, when a cell
is empty, and how the tables are joined.

## Start here – for a person or an LLM analysing a recording

This page is meant to be handed over **together with the CSV files of one recording** and to be
sufficient on its own. Read this section first, then look up columns in sections 1–6.

**What the program is.** wifi-wabbit watches the Wi-Fi link of one adapter (Linux, Windows or
Android), notes disconnects and roams, and – separately and only when it is switched on – runs an
*active* online check (HTTP and DNS) to see whether the network works after a change. The *passive*
tables (`link`, `associations`, `roaming`, `events`) only read what the system
already knows (the one thing the program did itself in them is a `scan_request` row of `events`, when
the person pressed **Scan now!**), and `sessions` says which program wrote them; the *active* tables (`active_probes`, `active_dns`) are the results of checks that
generated traffic.

**Ground rules**

* A recording is the set of files that were created between **Record** and **Stop**. Each
  recording has a **folder of its own** named after its start (`20261210_115204/`); the files in
  it begin with the local time (`20261210_115204_001_link.csv`) and `001`… counts the files of that
  recording. A folder is one recording – several recordings are several folders, do not mix them. The
  button **Save as …** next to *Record* (on Android **Save** and **Share …**) packs the current recording (the last one when none is
  running) into one zip file: a folder of that name with its files inside. The code in this document
  reads `*_<table>.csv` of the **current directory**: run it inside the recording's folder (an unpacked
  zip is one); for all recordings of a log folder use `*/*_<table>.csv`.
* **A table without a file had no rows.** No `roaming` file means no roam was seen (and an empty
  `anomaly` column in it means nothing was flagged), no `active_*` file means no check ended in the recording.
* **Read `sessions` first.** It has one row per recording start: the program `version` (`0.9.0+a1b2c3d`: with the short
  commit it was built from, except for a release), the `source` (the platform backend – or *Simulation*,
  which is made-up data) and the settings. Several columns mean something different, or exist only,
  per platform (`signal_pct`, `retries`, `link_width_mhz`, `duration_ms`, `akm` …); `source` tells which.
* `ts_ms` is **UTC** (milliseconds since 1970). File names and the log are **local time**. Ask the
  person for their time zone and convert before relating the data to what they say they did.
* **Empty cell = not measurable**, never `0`. A platform that cannot give a value leaves the column
  empty throughout (Windows has no `retries`, Android has no error counters).
* `session` is the program start; `assoc` counts the associations of a session. Rows of different
  `session` are never comparable by `assoc`, `run`, `probe_id` or `check_id`.
* Counters in `link` are **cumulative**. Difference them within one `(session, assoc)`; on
  Linux `retries` and `beacon_loss` restart at 0 with every association.
* `rx_mbps` / `tx_mbps` are the negotiated link rate, **not** throughput. `rssi_dbm` is the last
  value the driver reported and can be stale in the moments a link is breaking up.

**A way through a recording**

1. Count the sessions and, per session, list the associations: the first and last `ts_ms`, `ssid`,
   `bssid`, `channel` / `freq_mhz` (from `link`), and the duration. An `assoc` that is empty
   means *not associated*. `associations` has one row per association, with how it started
   (`connect`, `roam`, `reassoc`) and what the AP offers and the association negotiated.
2. Take every `disconnect` and `roam` in `events` (with the `reason_domain` / `reason_value` the
   platform gave) and every row of `roaming`. A `roam` that follows
   a `disconnect` within a few seconds is a **reconnect** (often to the sibling radio of the same
   access point), not a handover; its `duration_ms` and `inferred_ft` are empty then.
   Whether a roam was a Fast Transition is `associations.ft` of the association the roam created
   (**proven**, where the platform shows the exchange); `roaming.inferred_ft` is only a guess from
   the duration, and empty on Linux, which gives no duration.
3. For each of them look at `link` in the 10–20 s before: did `rx_bytes` / `rx_packets` stop growing, did
   `retries` jump, how many `beacon_loss` events are there in `events`, how did `rssi_dbm` move,
   did `tcp_rtt_ms` / `tcp_retrans_pct` rise – and did `ipv4` change afterwards (another network
   or VLAN behind the new access point). The columns `retries_before`, `beacon_loss_before`,
   `rssi_before` and the `finding` in `roaming` are the program's own summary of the same.
4. Look at the checks that follow in the same `run` (`roaming.run`, or by time): how long did the
   network need until `active_probes` said `ok` and until every `server` in `active_dns` answered
   (see "Time until the network was ready" below), and what did the tries before that say.
5. Say what the data supports and what it does not; section 6 lists what the files cannot tell.

**What a link loss looks like in the data** (seen on a real Linux recording with an Intel-class
driver; other drivers may differ):

* `rx_bytes` stops growing, `retries` rises quickly;
* a series of `beacon_loss` events about 100 ms apart (the `beacon_loss` *counter* may stay at 0 –
  some drivers never move it);
* an `events` row `disconnect` with a reason such as `802.11 #4 (inactivity)` (`reason_domain`
  `Ieee80211`, `reason_value` 4), which usually means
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
* **Which DNS answer is normal.** The **uncached** query asks a name that cannot exist
  (`wabbit-<random>.<domain>`), so **`NXDOMAIN` is the expected answer there** (`NOERROR` with an address
  means a rewriting resolver or a wildcard – the row's `note` says so). The **cached** query – the
  **manual** check only – asks the check's own `domain` (default `google.com`: a name that exists, with
  an address at its apex), so its normal answer is **`NOERROR`**. **`NXDOMAIN` for the domain itself is
  not a normal answer**: the resolver – or a filter, a split-horizon or captive resolver, a broken
  forwarder – denies a name that exists (or the `domain` setting has a typo). **The row's `note`
  says so** (`the check domain itself is not found (NXDOMAIN) …`; for `NOERROR` without an address
  `the check domain has no address at this server …`); `cached_ms` is still filled, because the
  reply was usable. The readiness rule below looks only at `uncached_result`, so "every server
  answered" means *they replied*, **not that they replied correctly** – and the series after a
  connect does not ask the cached name at all. Read `cached_result` of a manual check yourself and
  never count `NXDOMAIN` there as a healthy answer.
  If `active_probes` of the same time is `ok` (for example `204` from `connectivitycheck.gstatic.com`),
  the Wi-Fi path itself works – then the DNS answer is the anomaly, a resolver or filtering problem and
  **not** a radio fault. Mind that the HTTP check resolves through the **system** resolver, while
  `active_dns` asks each DNS server of the adapter **directly**: the two can disagree.

  ```python
  import glob, pandas as pd
  d = pd.concat(pd.read_csv(f) for f in sorted(glob.glob("*_active_dns.csv")))
  # the domain itself must answer NOERROR; anything else in cached_result is a problem
  wrong = d[d.cached_result.notna() & (d.cached_result != "NOERROR")]
  ```
* The `ts_ms` of an active row is the **start** of that try; the row is written when the try ends.
* After a connect or roam the checks **try again every second** until they succeed (section 5): one
  row per try, numbered by `tick`. A failure that is **followed by `ok` in the same run is
  "settling"** – the network was not ready yet – and **not an outage**. Only a run that **ends on a
  failure** (its last row is not `ok`) means the check never succeeded.
* Not every `response` is a fault: `outcome = response` means the server – or a transparent proxy or
  captive portal in the Wi-Fi – **answered** with another status than expected (see `status`).
  The same holds for `tls_error` (`https://` only): something answered, but the program did not
  accept its certificate. The program trusts its **own list of root certificates, not the system's**,
  so a TLS-inspecting proxy or a server with a private CA gives `tls_error` although a browser on the
  same network is happy; a computer clock that is far off does too (`NotValidYet`, `Expired` in
  `detail`). The time in `duration_ms` is real either way.
* Whether a difference is a *roaming* problem needs a comparison: the same check without a roam, or
  before and after.
* A **manual** check (`trigger = manual`) is one single try with the normal time limits (5 s HTTP,
  2 s DNS) and asks the cached name as well; the series after a connect asks only the uncached name
  with 1 s limits (its first HTTP try 5 s, see section 5). Do not compare their times one to one.
* Quote the `ts_ms` (and the local time) of the rows a statement rests on, and count and sum with
  code, not by eye – `link` has two rows per second.

**Time until the network was ready.** For one `run`, the HTTP check is ready at its first `ok` row;
the time since the run started is `ts_ms + duration_ms` of that row minus the `ts_ms` of its
`tick` 1. For DNS the same with the row of each `server` whose `uncached_result` is `NXDOMAIN` or
`NOERROR` first (all servers answered = the last of them). *Answered* means that a reply came back for
the **uncached** name, where `NXDOMAIN` is the expected reply; it says nothing about whether the
resolver resolves real names correctly (see the pitfall *Which DNS answer is normal*):

```python
import glob, pandas as pd
read = lambda t: pd.concat(pd.read_csv(f) for f in sorted(glob.glob(f"*_{t}.csv")))
p, d = read("active_probes"), read("active_dns")
key = ["session", "run"]

# HTTP: the ok row that ended first (the first try can end after later ones), counted from the start of the first try
start = p[p.tick == 1].groupby(key).ts_ms.min()
ok = p[p.outcome == "ok"].assign(end=lambda x: x.ts_ms + x.duration_ms).sort_values("end").groupby(key).first()
http_ready_ms = ok.end - start.reindex(ok.index)                         # no row: never ok

# DNS: when each server first answered the uncached name; ready = the last one of all servers
d = d[d.server.notna()]                                                  # rows with a server
good = d[d.uncached_result.isin(["NXDOMAIN", "NOERROR"])]
first = (good.ts_ms + good.uncached_ms).groupby([good.session, good.run, good.server]).min()
servers = d.groupby(key).server.nunique()
ans = first.groupby(key).agg(["max", "count"])
ans = ans[ans["count"] == servers.reindex(ans.index)]                    # every server answered
dns_ready_ms = ans["max"] - d[d.tick == 1].groupby(key).ts_ms.min().reindex(ans.index)
```

A run without an `ok` row never got the expected answer (the series ended after its window, below).

## 1 · Files

| | |
|---|---|
| **Folder** | `WIFI_WABBIT_LOG_DIR` if set; otherwise `wifi-wabbit-logs/` next to the program, or – for an installed program – `~/.local/share/wifi-wabbit/logs` (Linux) / `%LOCALAPPDATA%\wifi-wabbit\logs` (Windows); on Android `Android/data/wifiwabbit.app/files/wifi-wabbit-logs` on the shared storage (a computer reaches it over USB; **Save** and **Share …** put a zip of a recording into `Download/wifi-wabbit`). **Every recording gets a subfolder of it** named `<YYYYMMDD_HHMMSS>` after its start (`_2`, `_3` … if two start within a second), and its files – only those – are in it. The log at the bottom says which folder a recording writes to when it starts and, when it stops, where the files are and **from when to when** it ran; the recording panel shows the open files while recording and the last recording's folder and time frame afterwards |
| **Name** | `<YYYYMMDD_HHMMSS>_<seq>_<table>.csv`, e.g. `20261210_115204_001_link.csv` – the time first, so a folder sorts by time, and the table at the end. The time is the **local** time at which the file was created; `<seq>` (3 digits) counts all new files of one recording, over all tables, beginning with 001 |
| **Encoding** | UTF-8, **no BOM**, lines end with LF |
| **Header** | the first line of **every** file; always read columns by **name**, never by position |
| **Quoting** | RFC 4180: a field containing `,` `"` CR or LF is put in double quotes, a `"` inside is doubled |
| **Formulas** | text a spreadsheet would run (starts with `=`, `+`, `-`, `@`, tab or CR and is not a plain number) gets a leading `'`; numbers, also negative ones, are written as they are |
| **Rotation** | a table gets a new file (with header) when its file reaches 10 MiB |
| **Retention** | only the files the program wrote into its recording folders are considered (folder `YYYYMMDD_HHMMSS[_n]`, file `YYYYMMDD_HHMMSS_NNN_<table>.csv`); everything else in the log folder – other files and folders, loose files directly in it, links – is never touched. Of those files, the ones older than 90 days (by modification time) are deleted, and the oldest files go first while all CSV files together – in all recording folders – exceed 2 GiB; files that are open are never deleted, and a recording folder the limits emptied is removed. **Both are applied when recording starts and every time a new file is opened** (a table reaching 10 MiB), so a recording that runs for weeks keeps to the limits. The log says `Deleted N old CSV file(s)` |
| **Size** | about 33 MB per day at the default 500 ms (`link` makes up almost all of it). With that, the 2 GiB limit – not the 90 days – decides how long files stay: roughly 60–65 days of uninterrupted recording |
| **Privacy** | every row carries the SSID and BSSID, so **any single file** tells which network and access point it was recorded on; `active_dns.server` holds the addresses of your DNS servers. Together with the times that shows where the device was – check before sharing |

**Empty cell = not measurable** (the platform does not provide the value, or there was none). It never
stands for `0`. A `0` is a measured zero.

**Files of older builds.** The log folder can hold recordings of several program versions side by
side, and the column lists differ between them (section 7). Files of an older build simply lack the
newer columns; reading by column name – e.g. `pandas.concat` over the files – leaves them empty. Older
recordings also have tables that the current build does not write (`connection` and `link_stats`
instead of `link`, `anomalies` instead of columns of `roaming`, section 7): join `connection` and
`link_stats` of such a recording on `session` and `ts_ms` to get what `link` has in one row.
Files named `<table>_<time>_<seq>.csv` (table first) come from older builds; a pattern like
`*_link.csv` does not match them. The oldest files lie loose in the log folder, not in a recording
folder; the retention does not touch them.

## 2 · Conventions

| | |
|---|---|
| `ts_ms` | milliseconds since 1970-01-01 00:00:00 **UTC** (Unix epoch), integer. Passive tables: the time of the sample or event. Active tables: see section 5 |
| `*_ms` | milliseconds. Decimal (`5.50`) only in `active_dns`, otherwise integer |
| `bssid`, `*_bssid` | `aa:bb:cc:dd:ee:ff`, lower case; the word `unknown` where the platform is connected but does not name the access point (Windows with location access off, see the notes) |
| `rssi_dbm` | dBm, negative integer |
| text | English; free text (`ssid`, `detail`, `finding`, `text`, `note`) may contain anything the network or the OS reports |

### The first columns of every table

Every table except `sessions` starts with the time and the link the row belongs to – the same five
columns, in the same order (`roaming` has `from_bssid` and `to_bssid` instead of `bssid`;
`sessions` is about the program, not a link, and has only `ts_ms` and `session`):

| column | type | meaning |
|---|---|---|
| `ts_ms` | int | time, see above |
| `session` | int | the time (`ts_ms` scale) at which the program was started. `assoc`, `run`, `probe_id` and `check_id` restart at 1 with every program start, so **a number is only unique together with `session`** |
| `assoc` | int | **association counter**: counted by the program, 1 for the first association of a program start. A new association starts when the sampled BSSID differs from the sample before (also from `unknown` to a real address and back: that is a connect with empty `from_bssid`, never a roam), when there was no link in the sample before, when a roam or connect event names an AP the samples have not shown yet, or when the station counters `retries` / `beacon_loss` fall although the AP is the same. The number rises and may skip values; it is **not** the number of times the AP changed. Empty = not associated |
| `ssid` | text | network name of that association. Empty = not associated (or the OS gave none – also while `bssid` is `unknown`) |
| `bssid` | text | access point of that association. Empty = not associated. `unknown` = associated, but the platform does not tell which access point (and no network name either) |

What "the link the row belongs to" means per table:

| table | link of the row |
|---|---|
| `link` | the link of the sample. While disconnected the rows have empty `assoc`, `ssid`, `bssid` – and empty radio columns, the counters go on |
| `sessions` | none – the row is about the program and the recording |
| `associations` | the association the row describes (`ts_ms` is its start) |
| `roaming` | `assoc` and `ssid`: the association the roam **created**; the access points are `from_bssid` and `to_bssid`. If the samples do not show the new AP yet, `ssid` is the one of the AP the roam left (a roam stays in its network) |
| `events` | `roam` and `connect` events: the association they create; `disconnect`: the one that ended; all other events: the current one, or the one a roam or connect event has just announced, or – if the link is already gone in the samples – the one that ended at most 5 s ago; empty if there is none |
| `active_probes`, `active_dns` | the association the check was started on, with the access point the check was started for |

`ssid` is the same in every row of a recording as long as the network does not change; it is there
on purpose, so that every file can be read on its own.

## 3 · How the tables belong together

```
sessions                  one row per recording start ─ session ─ every other table
link                      one row per sample (tick), also while disconnected
associations              one row per association ─ session + assoc ─ every other table
roaming                   one row per roam ─ session, run, probe_id ─┐
events                    by ts_ms, assoc                            │
                                                                     ▼
active_probes             one row per try ───── session + run ───── active_dns   one row per server and try
(session, run, probe_id, tick)                                      (session, run, check_id, tick)
```

* **`session` + `assoc`** – one association: all rows of all tables that belong to it, e.g. to
  difference the station counters of `link` per association. `associations` has one row for
  each, so it says what the AP offered and what was negotiated for any row of any table (a roam
  finds the row of the AP it joined with the `assoc` of its own row, and the one of the AP it left
  with `from_bssid` in the same `session`).
* **`run`** – what was started together by one trigger (start, connect, AP change, button): the HTTP
  check and the DNS check of a run have the same `run`. A run with only one check ticked has only
  rows of that check.
* **`probe_id`** – the HTTP check; **`check_id`** – the DNS check. Each belongs to **one series of
  tries**: all rows of a series share it. They are different numbers even within one run (the `run`
  number, the HTTP check and the DNS check each take one from the same counter), so join on `run`,
  not on the ids.
* **`tick`** – the number of the try within its series (1, 2, 3 …). HTTP and DNS tries of one run run
  on one clock, so `(session, run, tick)` joins an HTTP row with the DNS rows of the same second.
* **`roaming.run`** is the run started by the roam; empty if no check was ticked. `roaming.probe_id`
  is the HTTP check of that run (empty if HTTP was not ticked – the DNS rows are still found by
  `run`).
* Everything else is joined by time: `ts_ms` of `roaming` / `events` against the samples of `link`
  (500 ms apart by default).

```python
import glob, pandas as pd
read = lambda t: pd.concat(pd.read_csv(f) for f in sorted(glob.glob(f"*_{t}.csv")))
probes, dns, roam = read("active_probes"), read("active_dns"), read("roaming")
runs  = probes.merge(dns, on=["session", "run", "tick"], suffixes=("_http", "_dns"))  # same second
after = roam.merge(probes, on=["session", "run"], suffixes=("_roam", "_http")) # roam → its tries

ls = read("link")                                                              # per association:
ls["retries_diff"] = ls.groupby(["session", "assoc"])["retries"].diff()        # NaN on its first row
```

## 4 · Passive tables

Written once per monitor tick (setting `poll_ms`, default 500 ms, 100–5000 ms) and on events. The
sampling interval is the setting, not a guarantee: a busy system can delay a tick.

### `sessions` – which program wrote the recording

One row when a recording starts (a program start that records several times writes one row each
time, with the same `session`). It has no link: only `ts_ms` and `session` come first.

| column | type | meaning |
|---|---|---|
| `ts_ms` | int | when the recording started |
| `session` | int | the program start (section 2); the key to every other table |
| `version` | text | the name of the program build – the same as in the title bar and in the first line of the log: the version with the **short commit** (seven hex digits) it was built from, e.g. `0.9.0+a1b2c3d`; a pre-release carries its label before the commit, `0.9.0-rc1+a1b2c3d` (`-preN` or `-rcN`); a final release is the bare version, `0.9.0`, and so is a build that did not know a commit, e.g. one made from a source archive |
| `source` | text | the backend that produced the data: `Linux (nl80211)`, `Windows (Native Wifi)`, `Android (WifiManager)`; **`Simulation …` = made-up data, not a real network** |
| `adapter` | text | name of the adapter as the OS gives it |
| `adapter_id` | text | its id: the interface name (Linux), the interface GUID (Windows), `wlan0` (Android) |
| `poll_ms` | int | the sampling interval setting (100–5000 ms) at the start; the real spacing of the `link` rows is the difference of their `ts_ms` |
| `http_url`, `dns_domain` | text | the settings of the active checks at the start; every row of the active tables has the one it used |

Use it to know which platform's rules apply to the other tables (the per-platform tables below)
and which build to blame.

### `link` – the link and its counters, one row per tick (also while disconnected)

First columns: `ts_ms, session, assoc, ssid, bssid` (section 2). While connected, `ssid` and `bssid`
are those of the sample itself. **While disconnected** `assoc`, `ssid` and `bssid` are empty and so
are the radio columns (`rssi_dbm` … `ipv4`); the counters and the TCP values go on.

The radio link and the address:

| column | type | meaning |
|---|---|---|
| `rssi_dbm` | int | received signal strength (dBm) |
| `signal_pct` | int 0–100 | **Linux, Android:** `clamp(2·(rssi_dbm + 100), 0, 100)`, i.e. −100 dBm = 0, −50 dBm = 100. **Windows:** the driver's own "signal quality" (`wlanSignalQuality`), *not* derived from `rssi_dbm` – not comparable between platforms |
| `channel` | int | channel number (band from `freq_mhz`) |
| `freq_mhz` | int | centre frequency of the channel |
| `standard` | text | `a/b/g`, `Wi-Fi 4` … `Wi-Fi 8` – the PHY generation of the current link. Empty while `bssid` is `unknown` |
| `rx_mbps`, `tx_mbps` | float | negotiated link rate (Mbit/s), **not** throughput; may be fractional; empty if the OS gives none |
| `link_width_mhz` | int | channel width of the **link** in MHz (5, 10, 20, 40, 80, 160 or 320), as the driver reports it for the rates in use – the wider of the last transmit and receive rate. **Linux only**; empty on Windows and Android, and on Linux while the driver gives no rate. A rate without a width flag is 20 MHz. What the AP announces is `associations.ap_width_mhz`; the link can be narrower (an adapter that supports less, or rate control that falls back at weak signal or on a busy channel), never meant to be wider |
| `ipv4` | text | the adapter's IPv4 address at that moment; empty = none (yet), or the platform gives none. A change within one `assoc` is a new lease; a change at a roam is another network or VLAN behind the new access point |

The counters. All are **cumulative**, not per interval – take differences **within one association**
(`groupby(["session", "assoc"])`). The scope depends on the source:

| column | Linux | Windows | Android |
|---|---|---|---|
| `rx_bytes`, `tx_bytes` | interface counter (sysfs) | interface counter | traffic statistics of the device |
| `rx_packets`, `tx_packets` | interface counter (sysfs) | interface counter: unicast + non-unicast (broadcast, multicast) packets | traffic statistics of the device |
| `rx_errors`, `tx_errors`, `rx_dropped`, `tx_dropped` | interface counter (sysfs) | interface counter (`errors`, `discards`) | empty |
| `retries` | MAC TX retries of the **station, since association – back to 0 at every roam** | empty | empty |
| `beacon_loss` | beacon-loss count of the **station, since association – back to 0 at every roam**; some drivers never move it (0 throughout, while `events` lists beacon losses) | empty | empty |

Interface counters are not reset by a roam; they restart only when the interface or driver is
(re)created. **`retries` and `beacon_loss` on Linux fall back at every association** – that is what
`assoc` marks: the counter changes with the AP, and also when these two counters fall with the same AP.
`assoc` is the program's own view: its first row can carry the counters of the old or of the new
association by one tick, because the kernel's counters and the sampled link are read one after the
other. Ignore the first difference of an association, or treat any fall of `retries` as a reset.

The TCP values – what the adapter's own TCP connections experience; **nothing is sent for them**:

| column | type | meaning |
|---|---|---|
| `tcp_rtt_ms` | float, 1 decimal | median of the smoothed round-trip times of the established TCP connections of this adapter that received an ACK in the last 10 s. It includes the path to the **peer** (often on the internet), so it is not a pure Wi-Fi figure: a rise at the same moment as `retries` points at the radio, a rise alone at the network behind it. Linux (no privileges) and Windows (**only when the program runs as administrator or the user enabled the helper with administrator rights** – the button "Enable TCP statistics …"); empty on Android, and while no connection was active |
| `tcp_retrans_pct` | float, 2 decimals | retransmitted ÷ sent segments of those connections over the last 10 s, in per cent; empty with fewer than 20 segments in the window ("too little traffic") |
| `tcp_connections` | int | how many connections the two values rest on; `0` = measurable but nothing is active (both values are empty then); empty = not measurable |

The sources refresh the TCP values at most about once a second (900 ms), so two rows 500 ms apart
can carry the same numbers. A value that is empty because there was no traffic is not a fault: look
at `tcp_connections`.

### `associations` – one row per association

First columns: `ts_ms, session, assoc, ssid, bssid` of the association (`ts_ms` = its start), then:

| column | type | meaning |
|---|---|---|
| `how` | text | how it started, as the program sees it (like `assoc`): `connect` – no association before (the first one, or the link was gone); `roam` – another AP while associated; `reassoc` – the same AP again (the kernel started a new association; Linux) |
| `from_bssid` | text | the AP a `roam` left; empty otherwise |
| `ap_akm` | text | the key management suites the AP's beacon **offers**, joined by `+`, IEEE names: `PSK`, `SAE`, `FT-PSK`, `FT-SAE`, `802.1X`, `FT-802.1X`, `OWE` …; a suite without a name here shows as `oui:type`. `none` = the beacon was read and has no security element (an open network – or an old WEP / WPA1 network, which the program does not read). Empty = no beacon (the AP was not in the scan) or the OS gives no IEs |
| `ap_pmf` | text | the AP's policy for protected management frames (PMF), from the same element: `required`, `capable` or `off`; empty without an RSN element |
| `akm` | text | the key management suite **in use** (names as in `ap_akm`; `none` = an open network; Windows and Android name only the family, see below); empty = the platform does not say, see below |
| `cipher` | text | the pairwise cipher in use: `CCMP-128`, `CCMP-256`, `GCMP-128`, `GCMP-256`, `TKIP`, `WEP-40`, `WEP-104` …; `none` = no encryption (Windows); empty as `akm` |
| `pmf` | bool | management frames are protected on this link. Linux: the kernel's station flag, read about two seconds after the start; empty if the driver does not report it |
| `ft` | bool | **proven** Fast Transition: `true` = the association exchange carried a Fast Transition element with a MIC; `false` = it did not (a full handshake, also the first association inside a mobility domain – if that one carries the element at all, its MIC is empty); empty = the exchange was not visible. Compare `roaming.inferred_ft`, which is a guess from the duration |
| `mdid` | text | the AP's mobility domain, 4 hex digits (`0a1b`), from its beacon; empty = it announces none |
| `ap_k`, `ap_v`, `ap_r` | bool | the AP's beacon announces 802.11k / v / r (the k, v and r marks in the program's access-point lists); empty = not measurable (no beacon, or the OS gives no IEs) |
| `ap_width_mhz` | int | the channel width the AP's beacon announces: 20, 40, 80, 160 or 320; empty without beacon IEs |

The `ap_*` columns and `mdid` describe the AP **as the last scan showed it** at the time the row was
written (about two seconds after the start, or later while the AP was not yet in a scan); the
others describe the association itself. A recording that starts during an association writes that
association's row when it starts, with the `ts_ms` of the association's start – earlier than the
first rows of the other tables. A program or recording that ends within about two seconds of an
association leaves it without a row.

What each platform fills:

| column | Linux | Windows | Android |
|---|---|---|---|
| `how`, `from_bssid`, `mdid`, `ap_*` | yes (`ap_*` from the beacon of the scan) | yes | yes; `ap_*` only where the OS gives the beacon IEs (API 30+, not on every device) |
| `ft` | where the events show the exchange: the response frame (mac80211) or the request and response IEs (drivers that report them) | empty | empty |
| `akm`, `cipher` | only for a Fast Transition (the response then names the suite) and for drivers that report the request IEs (full-MAC drivers); **empty for an ordinary association on mac80211 with wpa_supplicant**, because the kernel does not tell the client's request. Compare `ap_akm`: if the AP offers one suite only, that is the one | both, from the authentication and cipher algorithm of the connection (`WLAN_SECURITY_ATTRIBUTES`): **the family, not the suite** – `PSK` also where Windows may have used FT-PSK; WPA (not WPA2) shows as `WPA-PSK` / `WPA-802.1X`; empty for a value that says nothing about the link | `akm` only, from `WifiInfo.getCurrentSecurityType()` (Android 12 / API 31 and later): **the type of the network, not the suite** – `PSK` also for FT-PSK, `802.1X` for every enterprise and Passpoint type; `cipher` always empty |
| `pmf` | kernel station flag | empty | empty |

### `roaming` – one row per roam

First columns: `ts_ms, session, assoc, ssid` (the association the roam created), then:

| column | type | meaning |
|---|---|---|
| `from_bssid`, `to_bssid` | text | access point left / joined |
| `reason_domain` | text | number space of `reason_value`: `Ieee80211` or `WindowsWlan` (Rust enum name; `AndroidSupplicant` exists but is never written); empty without reason. **Linux only:** the reason of the deauthentication or disassociation the kernel reported just before the roam (a roam without one has none). Windows and Android never give a reason for a roam |
| `reason_value` | int | reason code **in that domain** – values of different domains are not comparable; empty without reason |
| `duration_ms` | int | duration of the roam as the platform reports it – **Windows only** (from the roam's start and end notification). Empty on Linux and Android, and for a roam reconstructed from a BSSID change alone |
| `duration_baseline_ms` | int | the median `duration_ms` of the roams of the last five minutes before this one (rounded); empty without history – the first roam, and always where `duration_ms` is empty |
| `retries_before`, `rx_errors_before`, `beacon_loss_before` | int | **increase** of the counter within the 10 s before the roam (last minus first sample of the window *that has the counter* – the sample taken after the station was gone often has none). A counter that went back inside the window is followed from its last restart on: on Linux the station counters `retries` and `beacon_loss` start again with every association, so a second roam within 10 s does it, and what they counted before is gone. **Empty is not 0:** `0` means the counter stood still; the cell is empty if fewer than two samples of the window have the counter (after its last restart; e.g. a roam right after the start) or the platform has no such counter (Windows: `retries`, `beacon_loss`; Android: all three). `beacon_loss_before` is the larger of that increase and the number of beacon-loss **events** in the window, because some drivers send the events but never move the counter |
| `rssi_before` | int | last RSSI sample before the roam (dBm) |
| `rssi_baseline_dbm` | int | the median RSSI of the last five minutes (rounded); empty without samples |
| `inferred_ft` | bool | **inference, not a measurement:** `true` if `duration_ms` < 100 (probably Fast Transition), `false` if ≥ 200 (probably a full handshake), empty in between or without duration. The proven answer, where the platform shows the exchange, is `associations.ft` |
| `anomaly` | text | what the correlator flagged about this roam, joined by `+`; empty = nothing. `roam_duration_ms`: the roam took more than 3 × `duration_baseline_ms` and at least 300 ms; `rssi_dbm`: `rssi_before` was at least 15 dB below `rssi_baseline_dbm`. (Older recordings have them as rows of the table `anomalies`, section 7.) |
| `run`, `probe_id` | int | the checks the roam started (section 3); empty if no check was ticked |
| `finding` | text | one sentence the correlator derived from the columns above |

`ts_ms` is the time of the roam event, as the platform backend delivers it.

### `events` – what the platform reported

First columns: `ts_ms, session, assoc, ssid, bssid` (section 2 says which link an event belongs to), then:

| column | type | meaning |
|---|---|---|
| `kind` | text | `connect`, `disconnect`, `roam`, `supplicant_state`, `dhcp`, `dns_failure`, `beacon_loss`, `link_state`, `scan_request` |
| `reason_domain`, `reason_value` | text, int | the reason the platform gave, for `disconnect` and `roam` events – as in `roaming`: `Ieee80211` (Linux: a number from the 802.11 reason code table, e.g. 4 = inactivity, 15 = 4-way handshake timeout) or `WindowsWlan` (Windows: a WLAN reason value – not comparable). Empty for every other kind and where the platform gives none: on a `roam` event only Linux gives one (the one of the deauthentication just before it), on a `disconnect` Linux and Windows (Windows: only a non-zero value), Android never |
| `detail` | text | the same text as the log line; BSSIDs in it are shortened to their last three bytes (`…11:22:02`) – the full address is in `bssid` |

`scan_request` is not something the platform reported but something the program did: the person pressed
**Scan now!** and the platform took the request (`detail` = `Scan requested (Scan now! button)`; the reason
columns are empty). A scan is **active** – the adapter leaves its channel to listen on the others for a
moment – so a loss, a retry burst, a latency spike or a roam right after such a row can be the scan's doing,
and the access points the system lists get fresh sightings at that time. A request the platform refused
is no row (it is in the log only). Scans that the system makes on its own are not marked.

## 5 · Active tables

The checks **generate traffic**, so they have their own files and are never mixed into the passive
ones. A check runs at program start, after every connect and AP change (each only if ticked), and on
the **Check now!** button.

**Series.** At program start, after a connect and after a roam, the network is often not ready yet
(the resolver, the gateway, the captive proxy). These three triggers therefore run a **series of
tries on a common 1 s clock**: HTTP and DNS try once per second, starting as soon as the adapter
has an IPv4 address (after 20 s without one the series starts anyway). **Every try is one row.**

* **HTTP.** The URL is asked once per tick with a limit of 1 s for the whole request (an attempt
  that takes longer counts as `timeout` and is abandoned) – **except the first try, which has the
  normal limit of 5 s**, because right after a connect it is the one that may be slow (a lost SYN is
  sent again only after 1 s, the resolver is cold). It is **not waited for**: the second try starts
  at 1 s all the same, so for a moment two requests are on their way, and **whichever of them gets
  the expected code first ends the series**. The first try keeps its real time and answer in its
  row, which is written when it ends – after the rows of the tries that started later, and also
  after the series is over if another try ended it. **Every HTTP answer is a result** – the
  server, or a transparent proxy in the network, was reached – and its code is in `status`. The
  series ends at the **expected code**: 204 for a URL ending in `/generate_204`, else 200. Every
  other result (another code, timeout, refused, …) is tried again; after **every change of the
  result** (another code or another kind of failure) the series goes on for **10 more ticks**, and
  never beyond **60 ticks**. A link that stays broken therefore stays broken in the data: the same
  failure in 11 rows.
* **DNS.** Each tick asks the **uncached** name of every server that has **not yet given a usable
  answer** (`NOERROR` or `NXDOMAIN` – for that name `NXDOMAIN` is the expected one), with a limit of
  1 s per query. The cached name is not asked
  in a series (`cached_ms` and `cached_result` are empty). The series ends when **all servers have
  answered**, or 10 ticks after the last change (a server that answers is a change, so is another
  result of a server), at most 60. The servers are read again every tick, so one that is handed out
  late is asked too.
* A new automatic series (another connect or roam) **cancels the running one**, so at most one
  request per second *starts* (the first HTTP try may still be running when the second one does).
  A cancelled series starts nothing more; a try that is still on its way ends with its row.
* The **manual** check (`trigger = manual`) is **one try** with the normal limits (HTTP 5 s, DNS
  2 s) and all three DNS queries; its rows have `tick` = 1.

General rules:

* **`ts_ms` is the start of that try; the row is written when the try ends.** Rows of one series
  are in `tick` order except that the **first HTTP try can end after later ones** (its row then
  comes after theirs). Overlapping runs (a manual check during a series) can interleave – sort
  by `tick` or `ts_ms` before a time join.
* **After Stop** the files stay open for checks that are still running, **at most 10 s**; their
  remaining rows are written. The passive tables stop at once. A check that began before recording
  started but ends during it leaves rows from then on.
* Each try takes its DNS servers from the adapter's current network details, at the time it runs.
* First columns of both tables: `ts_ms, session, assoc, ssid, bssid` – the association the check
  was started on and the AP it was started for – then `run`, the check's own id, `tick` and
  `trigger`. **All tries of a series share `run`, `probe_id` / `check_id`, `assoc`, `bssid`.**

### `active_probes` – HTTP check, one row per try

| column | type | meaning |
|---|---|---|
| `run`, `probe_id` | int | keys (section 3); `probe_id` is the same for the whole series |
| `tick` | int | number of the try within the series, 1 for the first (and only, for `manual`). Counted from the start of the series, so try `n` starts about `n − 1` seconds after try 1. The first try may run for up to 5 s (the others 1 s) and is not waited for, so its row can come after those of `tick` 2, 3 … |
| `trigger` | text | `at start`, `after connect`, `after roam`, `manual` |
| `url` | text | the URL asked, `http://` or `https://` |
| `outcome` | text | `ok` (the expected code: 204 for `…/generate_204`, else 200), `response` (an answer with **any other status**, see `status` – e.g. `302`, `418`, `504`, or the `200` of a captive portal on `generate_204`), `http_error` (an answer that is no HTTP status line, or an invalid URL), `dns_error`, `tcp_refused`, `tls_error` (`https://` only: the TCP connection was made, but the TLS handshake was **not accepted** – an unknown issuer, another name, an expired or not-yet-valid certificate, an alert, a server that does not speak TLS; the reason is in `detail`. A **valid timing result** like `response`: something answered, only not as expected), `timeout` |
| `detail` | text | the line shown in the UI (`204 · 24 ms`, `504 · 80 ms`, `Timeout after 1000 ms` …); text for people, parse the numeric columns instead |
| `duration_ms` | int | start of the try until its result, **whatever the result** (answer, error or timeout); includes name resolution and connecting and, for `https://`, the TLS handshake |
| `status` | int | HTTP status of the answer; empty if there was none (network errors, a TLS error, unreadable answer, invalid URL) |
| `dns_ms` | int | time the **HTTP check itself** needed to resolve the name through the system resolver (what an application experiences, caches included); empty if the lookup failed or the host is an IP address. **Not** the result of the DNS check |

Reading a series: a series that ends with `ok` succeeded; every try that ended before it shows how
the network settled (*settling*, not an outage). The **time until ready** is the `ts_ms + duration_ms`
of the `ok` row that **ended first** minus the `ts_ms` of `tick` 1 (formula and code under "Start
here"). A row of `tick` 1 with a long `duration_ms` is a real slow answer, not a cut; a second `ok`
row of the same series (the first try answering after another one had ended it) is no new result.
A series that has no `ok` row ended without the expected answer; the kinds of failure in its rows say
where it stuck (`timeout` – nothing came back; `dns_error` – the resolver; `response` – somebody
answered, e.g. a captive portal; `tls_error` – somebody answered, but not with a TLS handshake the
program accepts).

### `active_dns` – DNS check, one row per DNS server and try

Per server a try asks a unique name that cannot exist (`wabbit-<random>.<domain>`, a fresh one every
time, so the resolver has to ask upstream – **uncached**, the answer is `NXDOMAIN`). The **manual**
check also asks the domain itself twice (**cached**). At most three servers per try, in parallel;
servers on loopback and link-local IPv6 are not asked.

| column | type | meaning |
|---|---|---|
| `run`, `check_id` | int | keys (section 3); all rows of one series share them |
| `tick` | int | number of the try within the series (as in `active_probes`). All servers asked in one tick share `tick` **and `ts_ms`**; later ticks ask only the servers that have not answered yet, so they have fewer rows |
| `trigger` | text | `at start`, `after connect`, `after roam`, `manual` |
| `domain` | text | the domain of the check (setting) |
| `server` | text | the DNS server asked (IP address); **empty in a row that says there was nobody to ask** (see below) |
| `cached_ms`, `uncached_ms` | float | answer time in ms with two decimals; empty unless the answer was usable (`NOERROR` or `NXDOMAIN`). *Usable* means a reply with timing came back – **not** that it was the right one: an `NXDOMAIN` for the domain itself is usable and wrong. `cached_*` are **always empty in a series** (not asked) |
| `cached_result`, `uncached_result` | text | `NOERROR`, `NXDOMAIN`, `SERVFAIL`, `REFUSED`, `FORMERR`, `NOTIMP`, `rcode <n>`, `timeout`, or `error` (the query could not be sent – the reason is in `note`); empty if that query was not asked. **Normal: `uncached_result` = `NXDOMAIN`, `cached_result` = `NOERROR`.** An `NXDOMAIN` in `cached_result` (the domain exists) is an anomaly that **`note` does not mention** |
| `note` | text | empty if nothing is doubtful. Otherwise: why the numbers cannot be trusted (`answers a name that cannot exist …` – NXDOMAIN rewriting or a wildcard; `the resolver refused or failed the lookup`; in a manual check also `the check domain itself is not found (NXDOMAIN) …` and `the check domain has no address at this server …` – the cached name is denied or empty). One of these at most; the uncached answer is judged first and/or the reason for `error` (`queries failed: …`, `cached query failed: …`, `uncached query failed: …`), separated by `; ` |

**No server to ask** (none handed out, or only loopback/link-local ones): the try writes **one row
with an empty `server`** and the reason in `note` (`no DNS server of this adapter can be asked
directly`); all result columns are empty. In a series that is repeated every tick, because the
servers are read again – a late DHCP answer shows as the first row with a `server`.

A server's time **until it answered**: `ts_ms + uncached_ms` of its first row with `NXDOMAIN` or
`NOERROR`, minus the `ts_ms` of `tick` 1 (code under "Start here"). A server that never answers has
only `timeout` rows; the series ends 10 ticks after the last change.

## 6 · What the files cannot tell

* **Whether a DNS answer was correct.** The program compares nothing with the truth. Only the uncached
  name is checked (`NOERROR` with an address is flagged in `note`); for the domain itself every usable
  reply – also `NXDOMAIN` – passes without a `note`. A resolver that denies an existing name shows
  only as `cached_result = NXDOMAIN`.
* **Retries / beacon loss on Linux** reset at every association; `assoc` marks where, see `link`.
  On Windows and Android they do not exist. Some Linux drivers never move `beacon_loss`; then only
  retries mark a new association with the same AP, and the beacon losses are in `events`.
* **Windows with location access off: `bssid` is `unknown`.** Windows 11 (24H2 and later) treats the
  calls that name the network and the access point as requests for the location and refuses them
  while location access is off – an organisation's policy can switch it off for everybody. The
  program asks once, then stops asking (every request makes Windows show a notice) until the person
  presses *Try again*, selects the adapter again or presses *Scan now!*. While it is refused the
  `link` rows keep `rssi_dbm`, `signal_pct`, `channel`, `freq_mhz` and the counters;
  `ssid` is empty, `bssid` is `unknown`, and `rx_mbps`, `tx_mbps`, `link_width_mhz` and
  `standard` are empty; the `associations` row has the same `ssid`/`bssid`. The scan list is
  not available, so there are no beacon facts (`ap_*` columns empty) and the program cannot tell
  access points apart: a roam does not start a new association (the association ends when the
  adapter disconnects). When the names come back (or go away) a new association starts (`how` =
  `connect`, `from_bssid` empty).
* **`assoc` is what the program saw.** An association that begins and ends between two samples,
  without an event, is not counted; on Windows and Android a re-association with the same AP that no
  event reports is not either (Linux shows it in the falling counters). Very rarely an association
  is counted twice for one roam, when the sampled AP and the station counters change a tick apart.
* **The key suite is often unknown.** `associations.akm` and `cipher` are empty where the platform
  does not tell the client's choice – on Linux that is an ordinary association on mac80211 with
  wpa_supplicant (the common case). `ap_akm` is what the AP *offers*, not what was used. `ft` is
  proven only where the exchange was visible; an empty `ft` is "not seen", never "no". **Windows
  and Android fill `akm` with the suite *family*** (their APIs name an algorithm or a network type,
  not the negotiated suite): `PSK` there does not exclude `FT-PSK`, and `SAE` does not tell a
  transition-mode association from a pure one. Compare `ap_akm` and `mdid` to see whether FT was
  possible, and `roaming.inferred_ft` for what the roam duration suggests. Where the family is not
  known (an older Android, a value the program does not know) the cell is empty.
* **`signal_pct`** has two definitions (Linux/Android versus Windows).
* **Roam durations exist on Windows only.** `roaming.duration_ms`, `duration_baseline_ms`,
  `inferred_ft` and the `roam_duration_ms` flag in `anomaly` are empty on Linux and Android – the
  platforms give no start and end of a roam. Whether a roam was a Fast Transition is then
  `associations.ft` (Linux, where the exchange was visible) or unknown. Reason codes exist for
  disconnects on Linux (`Ieee80211`) and Windows (`WindowsWlan`), for roams on Linux only (and only
  after a deauthentication or disassociation), never on Android.
* **The TCP values are about the host's traffic, not the Wi-Fi hop.** `tcp_rtt_ms` includes the
  path to the peer; with an idle machine the columns are empty (`tcp_connections` says why); on
  Windows they need administrator rights (the helper, see `tcp_rtt_ms`); they are refreshed about once a second.
* **What the files do not contain:** the other access points of a scan (their signal, channels,
  load – so "was a better AP in reach" cannot be answered), the gateway, DNS servers, DHCP lease and
  proxy (only `ipv4`, and the DNS servers the check asked, `active_dns.server`), the adapter's MAC
  address, the regulatory domain and the channels the adapter may use, throughput and packet rate (difference
  of `rx_bytes` / `tx_bytes` or `rx_packets` / `tx_packets` and divide by the time), and the 802.11 frames themselves.
* **`link.link_width_mhz` is the width of the rates in use, not a setting.** Linux reads it
  from the width flag of the last transmit and receive rate; an idle link can show a narrow rate in
  one direction, so the program takes the wider one. A single narrow value is not proof of a
  narrow channel – look at a run of rows. Windows and Android do not report it (empty throughout).
  The AP's own width is `associations.ap_width_mhz`, read from its beacon (an AP that hides its
  HT/VHT/HE operation elements from the scan shows nothing there).
* **Active-table timestamps are start times** of one try; a try of the series is limited to 1 s –
  the first HTTP try to 5 s –, so a slow answer (a resolver that needs 2 s) in a later try is a
  `timeout` in the series and shows its real time only in a manual check or in the first HTTP try.
  The abandoned request still ends in the background and warms the resolver cache for the next try –
  the series therefore measures "when can the network answer within 1 s", not "how long does the
  first lookup take" (the first HTTP try does tell that, up to 5 s).
* **Counters are sampled**, not logged per frame: a roam between two samples shows in the difference
  of the surrounding rows; the 10 s window of `roaming` is a different, shorter view of the same data.
* **A failed write** (disk full, folder gone) is shown in the recording panel as `CSV error: <table>:
  <reason>`; the row is lost. The message goes away with the next good write of the same table, and
  when a recording starts.
* **The series ends at a limit**, not when the network is fixed: after 10 ticks without a change or at
  60 ticks. A failure in the last row means "not ready by then", not "never".

## 7 · Recordings of older builds

The `version` in the `sessions` table of a recording names the program that wrote it. Recordings of
older builds differ from the rest of this document as follows; the full history of the format, with the
versions, is in `docs/CHANGELOG.md`.

* **Tables.** Two tables, `connection` and `link_stats`, held what `link` holds in one row per tick;
  join them on `session` and `ts_ms`. `link` also has `rx_packets` and `tx_packets`, `link_width_mhz`,
  `ipv4`, `tcp_rtt_ms`, `tcp_retrans_pct` and `tcp_connections`, which the two older tables lack, and
  its radio columns are empty while disconnected. The anomalies of a roam were rows of a table
  `anomalies` (the `value` of an anomaly is `duration_ms` or `rssi_before`); `roaming` carries
  `duration_baseline_ms`, `rssi_baseline_dbm` and `anomaly` instead. There was no `sessions` table (the
  program version, backend, adapter, poll interval and check settings of such a recording are not in
  the data) and no `associations` table (how an association started, what the AP's beacon offers, what
  was negotiated: key suite, cipher, PMF, proven Fast Transition). `events` lacks `reason_domain` and
  `reason_value`.
* **Files.** A recording has a folder of its own, named after its start (`20261210_115204/`), and
  *Save as …* writes that folder as a zip; the oldest files lie loose in the log folder. Older files
  have the table first in the name (`connection_20261210_115204_001.csv`), current ones the time first
  and the table last, so `*_link.csv` does not match the older names.
* **Key columns.** Not every older table starts with `ts_ms, session, assoc, ssid, bssid` (`roaming`:
  `from_bssid`, `to_bssid`): `connection` had `ssid` and `bssid` after `ts_ms`; `link_stats`, `events`
  and `anomalies` had only `ts_ms`; the active tables had the check id first. Event rows after a link
  loss or right after a roam did not always name the association they belong to. Read by column name.
* **Online checks.** Older recordings have one row per check, not a series of tries (section 5):
  `active_probes` lacks `run`, `trigger`, `duration_ms`, `status` and `tick`, `active_dns` lacks `run`
  and `tick`, `roaming` lacks `run`, and `probe_id` / `check_id` name a single try. In `active_probes`
  `outcome` was `http_error` for any HTTP answer other than the expected code (now `response`;
  `http_error` is left for an unreadable answer and an invalid URL) and `detail` read `OK · 24 ms`
  instead of the status code; a DNS check with no server to ask wrote no row (now one row with an
  empty `server` and the reason in `note`).
