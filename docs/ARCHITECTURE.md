# wifi-wabbit — Requirements & Architecture

> Usage and how to analyse a recording: [README.md](../README.md) · Version history: [CHANGELOG.md](CHANGELOG.md) · CSV reference: [CSV.md](CSV.md)

`wifi-wabbit` is a cross-platform diagnostic tool for Wi-Fi connections (Windows, Linux, Android) that **conceptually separates passive performance and fault measurement from active reachability checking**. The goal is not only to log roaming events, disconnects and performance drops, but to classify their causes using counter context and baseline comparison.

The technical foundation is a platform-neutral Rust core (`wifi-wabbit-core`) that aggregates event-driven sources (OS event logs, Netlink, Android callbacks), kernel/driver counters and passive flow metrics, and condenses them into diagnosable findings through a correlator. **The entire UI is a single egui crate (`wifi-wabbit-ui`)** that runs unchanged on Windows, Linux and Android; the platforms differ only in their entry point and backend. Active measurements (HTTP online check, optionally ICMP) are presented as a separate axis and **do not** flow into the passive logs. A separate path, whose reliability differs per platform, detects infrastructure support for 802.11k/v/r from beacon Information Elements and, where that is impossible, via behavioral inference.

**Inspiration:** "NetHawk" by Jürgen Ladengast (<https://service-doku.de/de/projects/net-hawk/>) — a portable Windows tool (VB.NET/WPF, about 1 MB) for real-time monitoring, roaming diagnosis and post-roaming connectivity checks. `wifi-wabbit` adopts its **scope and operating concept** (seven functional areas, see 1.6) but was designed from scratch based solely on the public description; no code is taken over.

**Language note:** This document, all code comments and the user interface (labels, log messages, finding texts) are in English.

---

## 0. Status (version 0.9.0)

| Component | Status |
|---|---|
| `core`: models, traits, `ie_parser`, `correlator`, `sink`, `scan_guard`, `monitor` | **implemented**, 188 unit tests and 7 generated-input tests (`tests/parser_input.rs`) green (incl. the memory of the connected SSID's access points, the shared HTTP probe `http_probe`, used by Linux and Windows, the active DNS check `dns_probe`, the grouping of checks started together into one run, the window and clock of the series after a connect, the break list, the retention while recording) |
| `backend-sim`: simulation backend with Desktop and Android profiles | **implemented** (UI development, demo, gap presentation); 49 integration tests drive the real `Monitor` (hidden names with the Try again request, online check and DNS check at start, the ticked checks and the single "Check now!" request, HTTP and DNS of one run in one row, AP memory, the CSV keys and link columns of a roam and its two checks, where a recording says its files are; 12 of them with a scripted probe and a short clock: retry until the expected code, a change of code restarting the window, the cap, a broken link ending with its last row, a slow attempt as a timeout, a first attempt that is not cut at the tick and one that ends the series after another try did, the manual check as one attempt, DNS asking only the servers that have not answered, the row without a server, Stop waiting for a running series) |
| `ui`: egui interface (continuous 1–3 column layout, text zoom, nothing ever hidden), 102 tests | **implemented**, visually checked under Xvfb at 320 – 1900 px width, including 130 % zoom and a 360 px-high landscape window |
| `apps/desktop`: Windows/Linux entry point | **implemented**; Linux built and started; the Windows target is type-checked and has never been started on Windows |
| `apps/android`: NativeActivity entry point | **type-checked** (`cargo check --target aarch64-linux-android`, with the NDK's C compiler set up as in 6); APK build prepared via `scripts/build-apk.sh` but **not executed** (no SDK/NDK in the development environment); device test **open**. The app uses the real Android backend. |
| Windows installer `installer/wifi-wabbit.nsi` (NSIS) and portable zip | installer **compiled (`makensis -WX`) and its file list checked on Linux; never run on Windows**, see 6.3. Not code-signed; icon see 6.6 |
| Linux packages: `.deb` (dependencies tracked) and Arch package, each its own CI job, see 6.4 | scripts and PKGBUILD **built, inspected and tested locally** (`.deb` reproducible; Arch with a stand-in `makepkg`); **never installed with apt/pacman, the CI jobs have not run on GitHub**. No AppImage (reasons in 6.4); licence files and copyright holder are missing in the repository |
| App icon (rabbit with Wi-Fi arcs) in all builds, see 6.6 | master SVG, generator and generated files in `assets/icon`. Window icon (unit test), `.deb`/Arch packages (file lists checked), installer (compiled, icon inside), Android metadata (read by `cargo-apk2` against a mocked-up SDK, `aapt2` is called with the icon folder). **Not seen on a real desktop, Windows or phone; the icon in `wifi-wabbit.exe` only appears if the resource compiler is found on the runner** |
| Git hook `pre-push` (`scripts/pre-push-check.sh`, `scripts/sync-version.sh`), see 6.5 | **implemented; 12 scenarios run end-to-end** against throw-away SHA-256 repositories with a bare remote (all behave as described in 6.5). Needs `git config core.hooksPath .githooks` once per clone |
| Development environment RustRover (Manjaro): run configurations, `rust-toolchain.toml`, APK script | **prepared**, **not opened/verified** in RustRover itself. CI: GitHub Actions workflow `.github/workflows/ci.yml` (6.2) – **checked with actionlint/shellcheck and its commands run locally, not yet run on GitHub** |
| `backend-linux`: nl80211 (Generic Netlink), `/sys`, `/proc`, DHCP lease reader, proxy, TCP RTT/retransmits (sock_diag), HTTP probe | **implemented, 110 tests green (98 unit tests, 12 generated-input tests) — but developed without Wi-Fi hardware.** (Seven probe tests moved to `core` with the shared HTTP probe.) Tested: byte parsers and event state machine on synthetic messages, socket plumbing against the kernel controller `nlctrl`, probe against a local server (including hostname resolution and DNS timing), DHCP/proxy parsers on sample texts, kernel address lifetimes against the real kernel (loopback and a temporary leased address), `nmcli` path with a stand-in script, **`sock_diag` against the real kernel (loopback connection)**. **Not tested:** real nl80211 drivers (section 2/A1, "First hardware check"); real NetworkManager / systemd-networkd / dhcpcd / dhclient installations and real desktop proxy settings (A3) |
| `backend-windows`: Native Wifi (`WlanGetNetworkBssList`, `WlanQueryInterface`, `WlanRegisterNotification`), IP Helper (adapters, DHCP lease, `GetIfEntry2`), TCP RTT/retransmits (`GetPerTcpConnectionEStats`, administrator only – through an elevated helper process when the program itself is not one, see C4), proxy (WinINET/WinHTTP), HTTP probe (`IP_UNICAST_IF`) | **implemented, 43 tests green — but never run on Windows and never with Wi-Fi hardware.** All Win32 calls are type-checked against `windows-sys` for `x86_64-pc-windows-gnu` (not repeated for the latest changes – see "Verification status overall" below). Everything that can be separated from the OS lives in modules that compile on every host and are tested under Linux on synthetic bytes: the `WLAN_BSS_ENTRY` block (bounds, IE offset, kHz, FILETIME age), the notification state machine (connect / roam with duration / disconnect with reason), address and lease lists, proxy summary, TCP statistics window, tooltip texts, `IP_UNICAST_IF` byte order, the location gate and the connection without names (`location`). **Not tested:** every call into Windows (the `cfg(windows)` layer) and all assumptions listed under "First Windows check" in section 2/A1 |
| `backend-android`: JNI → `WifiManager` (connection, scan results with IEs, DHCP info, 5/6 GHz band support), `ConnectivityManager` (Wi-Fi network, link properties, proxy), `TrafficStats`; events from 250 ms polling; location-permission request; HTTP probe bound to the Wi-Fi network (`android_setsocknetwork`) | **implemented, 46 tests green — but never run on an Android device.** The JNI calls are type-checked for `aarch64-linux-android` (not repeated for the latest changes – see "Verification status overall" below); everything that interprets what Android returns (scan results and their information elements, `WifiInfo`, supplicant states, link properties, the event decoder, tooltip texts, the `getaddrinfo` list) lives in modules that compile on every host and is tested on synthetic values under Linux. **Not tested:** every call into Android and the assumptions listed under "First Android check" in section 2/A1 |
| Real `ActiveProbe` | Linux: **implemented** (`http://` and `https://`, `SO_BINDTODEVICE`, DNS through the system resolver, DNS time reported); Windows: **implemented, untested on Windows** (`IP_UNICAST_IF`, same HTTP code as Linux); Android: **implemented, untested on a device** (`android_setsocknetwork`, names resolved on the Wi-Fi network); HTTPS: **implemented** (rustls with `ring`, shared code, tested on the Linux host; the Windows and Android builds of `ring` are first built by the CI) |
| UI language | **English only** (strings are hard-coded); a translation layer for further languages is **open** |

All statements in section 2 about operating-system APIs are **requirements/research status**, not verified implementation. Where something could not be checked against primary documentation, it says "(verify)".

---

## 1. Fundamental Code Architecture

### 1.1 Guiding principle

Pattern **"Rust core, one UI, thin platform adapters"**. The measurement logic lives in `wifi-wabbit-core`, the presentation in `wifi-wabbit-ui`. Neither knows any operating-system APIs. Platform-specific are only:

- the backend implementations of the traits (`crates/backend-linux`, `crates/backend-windows`, `crates/backend-android`),
- the entry point (`apps/desktop/src/main.rs`, `apps/android/src/lib.rs`).

The core is **event-driven and counter-based**, not polling-driven. Polling remains as a fallback (e.g. BSSID change detection without an event source) and for UI refresh, but is not the primary measurement source.

**Change compared to the previous version (Flutter → egui on Android):** The previous version planned a Flutter UI on Android via `flutter_rust_bridge`. That means a second UI codebase (Dart), a bridge layer and duplicated tabs. With egui on `android-activity` (NativeActivity) this goes away; the price is:

- Android platform data comes via **JNI read access to public APIs** (`WifiManager`, `ConnectivityManager`, `TrafficStats`, `ScanResult`) instead of ready-made Flutter plugins. "JNI" is not a way around policies here, as long as only documented APIs are called (no reflection on `@hide` APIs).
- Soft-keyboard/IME input in egui on Android is limited. This affects only the URL field of the online check; fallback: selectable preset URLs (open).
- The look and feel is not Material 3; accessibility (TalkBack) is weaker than with Flutter (verify).

### 1.2 Layer model

```
┌─────────────────────────────────────────────────────────────────────┐
│  UI layer  (wifi-wabbit-ui, egui/eframe)                            │
│    1–3 columns by window width, one scrolling page, text zoom       │
│    identical code on Windows, Linux, Android                        │
└──────────────────────────────┬──────────────────────────────────────┘
                               │  reads UiState, writes Settings
┌──────────────────────────────┴──────────────────────────────────────┐
│  Aggregation layer (in `core`)                                      │
│    Monitor     — worker thread: query sources, fetch events         │
│    Correlator  — windows around events, baseline, anomalies        │
│    Sink        — CSV persistence with rotation/retention            │
└──────────────────────────────┬──────────────────────────────────────┘
                               │  trait calls (synchronous)
┌──────────────────────────────┴──────────────────────────────────────┐
│  Measurement sources (traits in `core`, impl. in `backend-*`)       │
│    AdapterSource      — list Wi-Fi adapters                         │
│    ConnectionMonitor  — current state + network profile             │
│    WifiScanner        — cached scan results (passive)               │
│    EventSource        — event-driven (OS log, Netlink, callback)    │
│    LinkStatsSource    — kernel/driver counters                      │
│    PerformanceSource  — RTT, retransmits from real flows            │
│    ActiveProbe        — deliberately active HTTP check (separate!)  │
└─────────────────────────────────────────────────────────────────────┘
```

The former line "Adapter layer (Desktop: direct calls / Android: FRB + plugins)" is dropped: there is no bridge anymore, the core is called directly on all platforms.

### 1.3 Workspace structure

```
wifi-wabbit/
├── Cargo.toml                  # workspace
├── LICENSE                     # BSD 2-Clause, copyright holder Markus Bossert
├── .github/
│   ├── workflows/ci.yml        # CI: sanity -> tests + release builds in parallel -> release (6.2)
│   └── actions/setup-rust/     # toolchain + cache, shared by all jobs
├── scripts/                    # build-apk.sh (APK), sanity.sh (checks without a compiler), cargo-audit.sh (known vulnerabilities),
│                               #   third-party-licenses.py (writes docs/THIRD-PARTY-LICENSES.md)
├── installer/wifi-wabbit.nsi   # Windows installer (NSIS), version comes from the build
├── docs/CSV.md                 # reference of the CSV files: every column, unit, key (G1)
├── docs/THIRD-PARTY-LICENSES.md # the crates in the program and their licence texts, generated (6.2)
├── assets/icon/                # app icon: master SVG, generator, generated files for all platforms (6.6)
├── crates/
│   ├── core/                   # platform-neutral, no UI/OS deps (only jiff for the local time, flate2 for the zip, rustls and webpki-roots for HTTPS)
│   │   └── src/ lib.rs models.rs traits.rs events.rs
│   │            ie_parser.rs correlator.rs sink.rs monitor.rs
│   │            monitor/series.rs   # the series of tries after a connect (D1/D3)
│   │            http_probe.rs http_probe/tls.rs dns_probe.rs text.rs   # shared HTTP(S) probe and its TLS part, DNS check, small text helpers
│   ├── backend-sim/            # simulation (profiles: Desktop | AndroidLike)
│   ├── backend-linux/          # nl80211 (own Netlink layer over rustix), /sys, /proc, HTTP probe
│   │   └── src/ netlink.rs nl80211.rs sysnet.rs probe.rs lib.rs
│   │                           # (open: wpa_supplicant control socket)
│   ├── backend-windows/        # Native Wifi, IP Helper, EStats, WinHTTP proxy
│   │   └── src/ bss.rs notif.rs netinfo.rs proxy.rs tcpstats.rs notes.rs util.rs   # pure, host-tested
│   │            wlan.rs iphlp.rs estats.rs elevate.rs probe.rs perf.rs backend.rs   # cfg(windows) only
│   ├── backend-android/        # JNI -> public Android APIs (WifiManager, ConnectivityManager, TrafficStats)
│   │   └── src/ util.rs ie.rs scan.rs wifi.rs net.rs events.rs notes.rs addrinfo.rs   # pure, host-tested
│   │            jni_util.rs wifi_api.rs conn_api.rs perm.rs probe.rs backend.rs        # cfg(android) only
│   └── ui/                     # egui: theme.rs panels.rs app.rs about.rs
└── apps/
    ├── desktop/                # binary `wifi-wabbit` (Windows + Linux)
    └── android/                # cdylib `wifi_wabbit_android` (NativeActivity)
```

The `backend-*` crates are selected via `cfg(target_os)` in the respective app crate; `core` and `ui` stay free of `cfg(target_os)`.

### 1.4 Trait contract (excerpt)

**Deliberately synchronous** (threads + `std::sync::mpsc`), not `async`/`tokio`. Reasons: no runtime requirement in the core, easy integration on Android, and egui reads shared state anyway. (The previous version used `async_trait` + `tokio`; that is replaced.)

```rust
pub type BResult<T> = Result<T, BackendError>;

pub enum BackendError {
    Unsupported(&'static str),     // regular result: "not measurable"
    PermissionDenied(String),
    Io(String),
}

pub trait EventSource: Send + Sync {
    fn subscribe(&self, iface: &str) -> BResult<std::sync::mpsc::Receiver<DiagEvent>>;
}
pub trait LinkStatsSource: Send + Sync {
    fn read(&self, iface: &str) -> BResult<LinkStats>;          // fields are Option<u64>
}
pub trait PerformanceSource: Send + Sync {
    fn sample(&self, iface: &str) -> BResult<PerformanceSample>;
}
pub trait WifiScanner: Send + Sync {
    fn cached_results(&self, iface: &str) -> BResult<Vec<ApEntry>>;   // incl. NetworkCapabilities
    fn request_scan(&self, iface: &str) -> BResult<()>;               // active; only the "Scan now!" button; default: unsupported
    fn scan_limit(&self) -> ScanLimit;                                // None | Pause(d) | Window { count, span }; default: None
}
pub trait ActiveProbe: Send + Sync {
    fn probe(&self, iface: &str, url: &str) -> ProbeOutcome;          // blocking, runs in its own thread
}
```

`DiagEvent` unifies connect, disconnect, roam, supplicant state, DHCP, DNS, beacon loss and link state. The UI state (`UiState`) is fed from `DiagEvent`s **and** from polling snapshots.

### 1.5 Data flow

```
OS sources ──► EventSource / LinkStats / Performance ──► Correlator
                                                           │
                                                 ┌─────────┴──────────┐
                                                 ▼                    ▼
                                           UiState (UI)         Sink (CSV, passive)
                                                 ▲
ActiveProbe (own thread, bound to adapter) ──────┘──► UI card "Online check"
                    └──► *_active_probes.csv  (separate file, never in passive tables)
```

The correlator keeps a sliding window (default 10 s **before** the event) and enriches it with counter deltas and the last RSSI. Only this turns "the BSSID changed" into a finding ("switch after 4 retries and 2 rx_errors, no beacon loss before"). A window **after** the roam is not possible without delaying the finding. A sample taken at the time of the roam is the first one after it and is not in the window (a roam that polling reconstructs from the BSSID change is stamped with the time of the sample that shows the new AP). A counter that went back inside the window – on Linux the station counters start again with every association, so two roams within 10 s do it – is followed from its last restart on; with fewer than two readings after it the delta is unknown (`None`), not 0. Trailing values (e.g. the first probe result) are therefore referenced via `probe_id` instead of being searched in the window.

**Clocks.** Timestamps – the `ts_ms` of the CSV, the histories behind the graphs, the correlator's windows, the memory of access points – are wall-clock milliseconds (`now_ms`). What has to behave the same whatever the clock does – the series and their ticks, the cooldowns, the rates from the counters, the helper's deadlines – runs on `Instant`. A step of the system clock during a recording (the first time sync after boot, a manual change) leaves a gap or an overlap in the graphs and can move the window of one roam; rates and checks are not affected. The CSV keeps the wall clock on purpose: it is what its rows are joined to other logs by.

### 1.6 The "not measurable" principle (binding)

What a platform does not deliver is `None` (counters) or `Feature::NotMeasurable` (capabilities) — **never `0` or `false`**.

- **UI:** shows "not measurable" (italic, grey). Capability chips are the letter as ordinary grey text of the row followed by a bold mark: green check (offered), red cross (not offered), blue `?` (not measurable); `~k` = inference, not a measurement (not produced so far). The check and the cross are drawn as lines, the bold `?` by a second pass one pixel to the right (egui ships no bold font). A dotted underline marks the tooltip, here and on channels, band entries and the two column heads.
- **CSV:** empty cell, no field that suggests a measurement that does not exist.
- **Correlator:** missing counters stay `None`; the finding text says "Roam without counter data available".

Mapping of the seven NetHawk functional areas:

| # | NetHawk area | wifi-wabbit | Panel |
|---|---|---|---|
| 1 | Real-time roaming timeline (failed check ⇒ AP red) | timeline with probe status per AP | `timeline` |
| 2 | Adapter selection and isolation | header, requirement A0 | `header` |
| 3 | Current connection (500 ms) | connection card, RSSI history, rate history, counters | `link` |
| 4, 5 | Wi-Fi networks in range (was: Access points of the connected SSID, Other detected Wi-Fi networks) | One card, one box per network (the connected one first, the others by their strongest AP; inside a box the connected AP first, then the strongest), AP rows with k/v/r chips (green check offered, red cross not offered, blue ? unknown; tooltips say what k, v, r do) and a channel tooltip (width, area, E1b); **every AP is remembered across scans** (see below); one scan timer in the header after the PASSIVE badge | `wifi_networks` |
| 6 | Recording & log analysis (CSV, reason code) | sink + log pane (opened by the Log button, H5) | `log`, `recording_info` |
| 7 | Collapsible network/online-check panel | card in the page flow | `network_details`, `active_probe` |

In addition to NetHawk: finding texts (`findings`), anomalies, capability display, Linux/Android.

**Responsive layout:** one continuous layout instead of modes — 1, 2 or 3 columns depending on window width (one column per 380 points), every card always present, one scrolling page. At one column a jump bar `Live · Roaming · Scan · Active` scrolls to the section. The log is not on the page: the Log button opens it. Details: H5.

---

## 2. Requirements

Each requirement: **What**, **Why**, **How per platform** (only where it differs).

### A — Passive observation

#### A0 · Adapter selection and strict isolation *(new)*

**What:** The Wi-Fi adapter to monitor is selectable (internal or USB). All measurements **and** the online check are strictly bound to this adapter.

**Why:** Without binding, an HTTP check can run over Ethernet or cellular and report "online" although the roaming target AP has no gateway — the core scenario ("black-hole AP").

**Windows:** Interface GUID from `WlanEnumInterfaces`; probe via `IP_UNICAST_IF` (a source address alone typically does not force the interface path because of the weak-host model).

**Implemented (`backend-windows`):** the adapter list comes from `WlanEnumInterfaces`; the probe sets `IP_UNICAST_IF` (interface index in network byte order for IPv4, host order for IPv6) on its socket. If the adapter's index cannot be resolved, the probe reports `TcpRefused` instead of quietly using another interface. That Windows really keeps the check on the Wi-Fi interface while a second network is up is **not verified** (see the first Windows check below).

**The helper (`core::tcp_helper`, `backend-windows::helper`).** Windows asks for administrator rights to read *and* to switch on these statistics, and the whole program should not run elevated for that (the log and CSV files would then belong to an administrator, and a window program would run with more rights than it needs). So a small second process does only the measuring. **Flow:** below the counters (always visible while the platform offers a helper: Windows, not elevated) the line says what the state is and "Enable TCP statistics …" opens an in-app dialog (`ui::tcp_helper_ui`) that explains what the helper is and does, says that Windows will show its own prompt next and that *Yes* there is what switches the statistics on, and asks the question with two answers ("Yes, continue to Windows' prompt" / "No, not now", Esc = no). Only *Yes* sets `Settings.tcp_helper_request`; the monitor (like `check_now`) takes it and calls `TcpHelper::start`, and shows `UiState.tcp_helper` (`TcpHelperStatus`: `NotNeeded` where no helper is offered – Linux, Android, an elevated program –, `Idle`, `Starting`, `Active`, `Declined`, `Failed`). "Stop" / "Cancel" act at once. **Process:** the unelevated program listens on `127.0.0.1:0` and starts a copy of its own `.exe` with the verb `runas` (`ShellExecuteExW`, hidden, `--tcp-helper <port> <token>`); Windows shows the UAC prompt, whose text the program cannot change (an unsigned program reads "unknown publisher"); *No* comes back as `ERROR_CANCELLED` = `Declined`. The helper connects out, says `HELLO <token>` (a random one-time token from the command line; a connection that does not say it within 2 s, or says another one, is closed – so a process that does not know the token cannot pose as the helper), and then takes two requests: `IFACE <adapter GUID>` (the sampler validates it) and `QUIT`; it answers about once a second with one line per reading (`S<TAB>rtt<TAB>retrans<TAB>active<TAB>note`, an empty field = not measurable; `E<TAB>reason`). **Limits of that protection:** the token is on the command line of the elevated process, so a process of the same user that manages to read it within the first seconds could connect first; it gains no privilege, it could only show wrong TCP numbers. Connections are served one at a time (2 s for the first line each), so a local process that connects and stays silent can hold the real helper up until the 20 s limit (*the helper did not report back*); that costs this one feature, nothing else. **The elevated process never listens**, lines are capped at 512 bytes, and it ends when the connection ends, so it cannot outlive the program. A reading older than 5 s counts as none. The program asks again at every start (UAC asks every time; nothing is installed). Everything but the launch itself – protocol, authentication, the states, the stale-reading rule – is platform-neutral and tested on every host over real loopback sockets (`core::tcp_helper`, `backend-sim/tests/tcp_helper.rs`); `launch_elevated` and `run_helper` are the only Windows-only code (`Win32_UI_Shell`, `Win32_System_Com` added to `windows-sys`). **Not run on Windows yet:** see item 4 of the first Windows check.

**Linux:** Interface name; probe with `SO_BINDTODEVICE` (alternatively `reqwest::ClientBuilder::interface`, if `reqwest` is used).

**Android:** Usually a single Wi-Fi adapter (`wlan0`). Probe via `Network.bindSocket()` onto the Wi-Fi `Network` (through JNI); otherwise traffic may go over cellular.

**Implemented (`backend-android`) — differs from the line above:** the probe does **not** use `Network.bindSocket()` (that needs a Java `Socket`) but the NDK equivalents on a plain socket: `android_setsocknetwork` attaches the socket to the Wi-Fi `Network` (taken from `ConnectivityManager.getAllNetworks()`, transport Wi-Fi, no VPN), and names are resolved with `android_getaddrinfofornetwork` on that network – through the `core::http_probe` resolver hook. Without a Wi-Fi network the probe reports `TcpRefused` instead of using mobile data. Only one adapter is listed (`wlan0`, or the interface name of the Wi-Fi link properties).

#### A1 · Event-driven connection observation

**What:** Roams, disconnects, supplicant state changes, beacon loss, DHCP events and DNS failures are captured as events with timestamp and context — not reconstructed by polling.

**Why:** 500 ms polling loses intermediate roams and sub-second dropouts; exactly these are diagnostically relevant.

**Windows:** `EvtSubscribe` on `Microsoft-Windows-WLAN-AutoConfig/Operational` (connection/disconnection typically 8001–8003, association/security phases in the 11xxx range; exact IDs are version-dependent, so filter by category instead of hard-coding). The reason code is part of the event. Additionally `Microsoft-Windows-Dhcp-Client/Operational`. Check read permission on the Operational channels (administrators or "Event Log Readers"). The `radiochron` crate exists (Wi-Fi diagnostics) but is not an event API — a reference, not a dependency.

**Implemented (`backend-windows`) — differs from the line above:** events come from **`WlanRegisterNotification`** (ACM and MSM sources, one dedicated handle) instead of the WLAN-AutoConfig event log: the notifications arrive immediately, carry the `WLAN_REASON_CODE` directly and need no read permission on a log. The callback only queues the raw notification; a worker thread decodes it (the callback must not call back into the WLAN API). Mapping: *connection complete* → connect; *roaming start/end* → roam with the duration between the two (BSSID of the new AP looked up in the BSS list, up to three tries); *disconnected* → disconnect with a reason of the domain `WindowsWlan` (the program waits up to 1.5 s for the ACM message that carries the reason); associating/authenticating/associated and "link quality degraded/improved" become text events, a removed adapter becomes a link-down event; the plain signal-quality notification is ignored (the RSSI graph is polled). Retries and beacon loss are **not measurable** on Windows (no counters). `Microsoft-Windows-Dhcp-Client/Operational` is not read.

**First Windows check (recommended, not yet done):** everything below was written from the documentation and type-checked, never executed.
1. Start the program on a Windows machine with a Wi-Fi adapter: are the adapter, SSID, BSSID, RSSI, channel, link rates and the access-point list shown? With location access off (policy or setting): does Windows show its notice once and not again every second, do signal and channel stay, does the card say why, and does **Try again** ask Windows again (and work after location access was switched on)? Does **Scan now!** show the notice again, as designed? (`WlanQueryInterface` opcodes, `WLAN_BSS_ENTRY` layout.)
2. Roam between two access points: is exactly one roam logged, with a plausible duration? Switch Wi-Fi off and on: connect/disconnect with a reason? (Order and content of ACM/MSM notifications.)
3. The sighting time of access points (`ullHostTimestamp`): plausible, or empty? It is assumed to be a FILETIME and checked for plausibility; if it is not, the age stays empty on purpose – then every list counts as a complete scan and the scan timer in the *Wi-Fi networks in range* header stays near zero instead of telling the truth.
4. As administrator: do *TCP RTT* and *TCP retrans* appear while something is downloading? (Per-connection collection is switched on when a connection is first seen; the first values arrive on the next sample.) **Not as administrator (the normal case):** below the counters, "Enable TCP statistics …" opens the dialog; "Yes, continue to Windows' prompt" must bring up the UAC prompt (does it name wifi-wabbit.exe?); *Yes* there: the line turns to "TCP statistics are on" within seconds and the values appear while something downloads; *No* there: "Windows' prompt was answered with No", and "Try again …" asks again; "Stop" ends the helper (is `wifi-wabbit.exe` with `--tcp-helper` gone from Task Manager → Details?); closing the window ends it as well; killing the window program in Task Manager ends it within seconds; the log files and CSV files of the session are still owned by the normal user; does the firewall ask about a loopback listener (it should not)?
5. With Ethernet connected as well: does the online check still go over Wi-Fi (`IP_UNICAST_IF`)? Compare with the route the packets take (Wireshark on the Wi-Fi adapter).
6. The *Security* row and `associations.akm` / `cipher`: WPA2-PSK should read `PSK · CCMP-128`, WPA3-Personal `SAE · CCMP-128` (or `GCMP-256`), an open network `open`. What does Windows report for an 802.11r (FT-PSK) network – plain `PSK`, or something else? (`wlanSecurityAttributes.dot11AuthAlgorithm`, `dot11CipherAlgorithm`; assumed to describe the connection, and the unicast cipher.)
6. DHCP row and lease times on a DHCP network and on a static address (`GetAdaptersInfo`); proxy row with and without a proxy configured in Windows settings.

**Linux:** Netlink `nl80211` (implemented with a small Generic Netlink layer of our own over `rustix`; no `neli`) with multicast group `mlme`. **Correction:** Which events arrive depends on the driver type. On most laptops (SoftMAC, e.g. `iwlwifi` + `wpa_supplicant`) authentication/association run in userspace; the kernel reports `NL80211_CMD_AUTHENTICATE`/`ASSOCIATE`/`DEAUTHENTICATE`/`DISASSOCIATE`. `NL80211_CMD_CONNECT`/`ROAM` is sent by the kernel only for drivers with an internal SME (FullMAC). `NL80211_CMD_DEL_STATION` concerns AP/mesh operation and is **not** relevant for a client (previous version wrong). Beacon loss comes via CQM: `NL80211_CMD_NOTIFY_CQM` with a nested `NL80211_ATTR_CQM` containing the flag `NL80211_ATTR_CQM_BEACON_LOSS_EVENT` — **correction** of the interim version, which named `NL80211_CQM_BEACON_LOSS_EVENT` (that name does not exist; the enum value `NL80211_CQM_RSSI_BEACON_LOSS_EVENT` is marked "reserved, never sent" in the header). Whether a driver sends the event depends on its CQM support. Additionally the `wpa_supplicant` control socket (`/run/wpa_supplicant/<iface>`, `ATTACH`; events `CTRL-EVENT-DISCONNECTED … reason=… locally_generated=…`, `CTRL-EVENT-CONNECTED`) for reason code and auth details; access requires group membership/permissions, with fallback to plain nl80211 events. DHCP via D-Bus (`org.freedesktop.NetworkManager`) or lease files (NetworkManager or `systemd-networkd`).

**Implemented (`backend-linux`):** `AUTHENTICATE`/`ASSOCIATE`/`CONNECT`/`ROAM`/`DISCONNECT`/`DEAUTHENTICATE`/`DISASSOCIATE`/`PORT_AUTHORIZED`/`NOTIFY_CQM` from group `mlme`, filtered to the selected interface. The reason code for deauth/disassoc is read from the frame (bytes 24–25, little-endian); "sent by the AP" ⇔ sender MAC = BSSID. A switch to another AP counts as a **roam** if the client was still associated or left at most 5 s earlier (then carrying the reason for leaving), otherwise as a fresh connection.

**Roam duration stays empty (`None`) on Linux for now — on purpose.** The kernel events end with the association; the 4-way handshake follows over control-port frames and is visible as `PORT_AUTHORIZED` only on drivers with handshake offload. A "duration" measured this way would be only the association phase and would wrongly trigger the FT heuristic (E, <100 ms). Instead the association phase appears as a text event ("Assoziationsphase 30 ms (ohne 4-Way-Handshake)" = "association phase 30 ms (without 4-way handshake)"). A duration including the handshake is only provided by the `wpa_supplicant` control socket (`CTRL-EVENT-CONNECTED`) — roadmap.

**Scan/connection:** `GET_SCAN` (dump of the kernel cache; does not trigger a scan), IEs from `INFORMATION_ELEMENTS` (most recently received frame, beacon *or* probe response), fallback `BEACON_IES`. Entries without a dBm value (0–100 scale only) are omitted instead of converted. Connection signal: last frame → moving average → scan entry. Retries/beacon loss: station counters, **cumulative since association** (they drop to 0 on roam). DNS: `/etc/resolv.conf`; if it points only to the local stub (127.0.0.53), the upstream servers from `/run/systemd/resolve/resolv.conf` are used — per-interface DNS is therefore not covered. DHCP lease, proxy and WPAD: see A3.

**First hardware check (recommended, not yet done):** Run `sudo iw event -t` alongside the tool and compare the event sequence while roaming; check `iw dev <if> scan dump` and `iw dev <if> station dump` against the Scan tab and signal/rate/retries. Particularly open: whether subscribing to `mlme` works without root (otherwise `PermissionDenied` ⇒ polling fallback, roam without reason) and which of the two event families (SoftMAC/FullMAC) the respective device delivers.

**Android:** `ConnectivityManager.NetworkCallback` **plus** `WifiManager` broadcasts (`SUPPLICANT_STATE_CHANGED_ACTION`, `NETWORK_STATE_CHANGED_ACTION`). These must be registered **at runtime** (since API 26, manifest registrations for implicit broadcasts are not allowed). `connectivity_plus` and the like deliver no reason codes; our own JNI binding is required. Check the deprecation status of the individual broadcast constants per target API.

**Implemented (`backend-android`) — differs from the line above:** the app has no Java code, and `NetworkCallback` and `BroadcastReceiver` are abstract classes that need one. Events are therefore derived from **`WifiInfo` snapshots polled every 250 ms** (supplicant state, BSSID). Mapping: a BSSID change while still associated → *roam*; a short drop (≤ 1.5 s) that ends on another access point → *roam*, on the same one → nothing; a longer drop → *disconnect* (stamped when it began), the return → *connect*; every supplicant-state change (ASSOCIATING, FOUR_WAY_HANDSHAKE, …) → a text event. **Consequences, shown as gaps:** no *roam duration* (250 ms resolution is too coarse for the FT heuristic, so it stays empty), no *reason code* (Android gives apps none), and two changes within one interval collapse into one. A small Java helper (receiver and callback compiled to a DEX file) would give push events and durations – roadmap.

**Location permission.** Android replaces the Wi-Fi name and BSSID by placeholders and refuses the scan list until the app may use the **precise** location (`ACCESS_FINE_LOCATION`) **and** the system location switch is on. The backend asks once at start (system dialog, requested from the native thread; later at most twice more, 45 s apart; Android stops showing the dialog after two refusals) and says in the UI what is missing and what to do. The app never reads the position.

**First Android check (recommended, not yet done):** everything below was written from the documentation and type-checked, never executed.
1. Install and start the app: does the location dialog appear? After allowing *precise* location, do SSID, BSSID, signal, channel, band and link rates show (no "Android hides the Wi-Fi name" message)? If the dialog never appears (it is requested from the native thread), allow the permission in the system settings.
2. Wi-Fi standard and the *k/v/r* chips (Android 11 / API 30 and later). `ScanResult.InformationElement.getBytes()` is **assumed to exclude the extension id** of element 255; if known Wi-Fi 6 access points show up as Wi-Fi 5, that assumption is wrong (`ie::assemble`).
3. The age of access points in the list (`ScanResult.timestamp` against `SystemClock.elapsedRealtime()`): plausible, or empty? Android scans only every few minutes; nothing triggers a scan.
4. Walk between two access points of one SSID: is each change logged as a roam within about a second? Switch Wi-Fi off and on: disconnect after about 1.5 s, then connect?
5. Online check with mobile data **on** and a Wi-Fi network without internet access: it must fail on Wi-Fi, not succeed over mobile (`android_setsocknetwork`, `android_getaddrinfofornetwork`).
6. The *Security* row (Android 12 / API 31 and later): a WPA2-PSK network should read `PSK`, a WPA3-Personal one `SAE`, each followed by `AP: PMF …` where the scan gives the IEs. Where `getCurrentSecurityType()` fails or the Android version is older the row shows only what the beacon offers. `WifiManager.getConnectionInfo()` is deprecated since API 31; whether it still fills the security type on every device is not known.
6. Details card: IPv4/IPv6, gateway, DNS, DHCP server (link properties on API 30+, else `DhcpInfo`), proxy; the tooltips say what each value is based on.
7. Counters card: throughput while a download runs (all non-cellular traffic of the device); the other counters must read "not measurable" with a reason.
8. Band support: the tooltip of a 6 GHz access point says "cannot use" only on a phone without 6 GHz; on a 6 GHz phone, or before Android 11, it must not (`is5GHzBandSupported`, `is6GHzBandSupported`).
9. Recordings: the folder `Android/data/wifiwabbit.app/files/wifi-wabbit-logs/<start>/` is there and reachable from a computer over USB. **Save** (Android 10 and later): `Download/wifi-wabbit/wifi-wabbit-<start>.zip` appears in the file manager and opens as a zip with one folder inside; a second **Save** of the same recording gives a numbered name, not an error. **Share …**: the share sheet opens, a receiver (mail, Drive, Quick Share) gets the zip. On Android 8/9 there are no buttons. These are the first calls that write (`ContentResolver.insert/update/delete/openOutputStream`, `Intent.createChooser`, `Activity.startActivity` from a worker thread); the class, method and column names come from the API reference.

#### A2 · Passive Wi-Fi scan

**What:** Regular evaluation of the scan results **already collected by the operating system**, without triggering scans ourselves.

**Why:** Basis for channel utilization, neighborhood analysis, capability detection — and an active scan would distort exactly the roaming behavior under investigation (core statement of NetHawk).

**Clarification:** "Passive" here means *we trigger nothing of our own*; the one exception is the explicit **Scan now!** button (orange border, below). The data read comes from the OS scans that run anyway, which in turn may contain active probe requests. Moreover the cache is **stale**: the age per entry must be shown (Linux `NL80211_BSS_SEEN_MS_AGO`, Windows `WLAN_BSS_ENTRY` timestamp) and entries that are too old hidden *(new)*.

**Access points are remembered across scans (all networks).** The kernel drops a scan entry about 30 s after it was last seen, so a list that follows the cache loses every neighbour whenever the OS has not scanned for a while – and the alternatives of the connected network are exactly what a roaming analysis needs. The monitor therefore remembers every access point (`monitor::merge_known_aps`, `UiState.known_aps`, entries `KnownAp { ap, seen_at, missed_since }`). `seen_at` is the OS's own time of the last sighting (`SEEN_MS_AGO`; a newer sighting replaces an older one, never the reverse).

*Present* until the next scan: an AP is shown normally as long as it was in the latest scan – however long ago that was; time passing alone removes nothing. The latest scan is the newest sighting of an AP we are **not** connected to (the beacons of the connected AP refresh its entry all the time and say nothing about scans); `monitor::last_scan_at` is the header timer. A scan is judged only when it has *settled* (`SCAN_SETTLE_MS` = 3 s without a new sighting, so the channels it has not reached yet are not mistaken for misses); the APs whose last sighting lies more than `SCAN_SPAN_MS` = 15 s before the scan's newest one were not in it. Those get `missed_since` = the time of that scan – **the memory timer starts with the first scan that lacks the AP** – and are greyed out in the card. A later scan that contains one makes it present again. An empty list is no scan and changes nothing. Backends that give no ages at all (the simulation) deliver complete scans: what is not in the list is missed from now on. The connected AP is never missed.

*Forgotten* after the scan that missed it: `OWN_AP_KEEP_MS` = 30 min for the network we are connected to (a short disconnect keeps that network: the monitor remembers the last SSID), `OTHER_AP_KEEP_MS` = 10 min for all others. The constants are heuristics; the scan boundary (`SCAN_SPAN_MS`, `SCAN_SETTLE_MS`) is the one to tune if a platform's scans look different. The card shows the timer only as the bare time (`[[[D d ]H hrs ]M min ]S sec`, orange after one minute) and has no ages in its tooltips.

**Windows:** `WlanGetNetworkBssList` — returns `WLAN_BSS_ENTRY` including the raw IE payload (`ulIeOffset`/`ulIeSize`). `WlanScan` is called only by the "Scan now!" button (`wlan::scan`, all networks, returns at once; the BSS list has the results a few seconds later).

**Linux:** `NL80211_CMD_GET_SCAN` (dump of the cache, preferred) via Netlink; `iw dev <iface> scan dump` as fallback (parse the output). A `TRIGGER_SCAN` (requires `CAP_NET_ADMIN`) is sent only by the "Scan now!" button (`scan.rs`: the adapter's ifindex, no SSID, so all channels; `EBUSY` = a scan is running already, which counts as taken). Without the capability (`EPERM`/`EACCES`, the usual case for a program run as an ordinary user) NetworkManager is asked to do it – `nmcli device wifi rescan ifname <adapter>`, which lets the logged-in user and rate-limits it itself, so a second press within a few seconds can be refused; when that fails too (no `nmcli`, not managed by NetworkManager) the error names both ways.

**Android:** `WifiManager.getScanResults()` returns the results most recently collected by the system. `startScan()` is throttled (foreground: 4 scans / 2 min) and active; it is therefore reachable only through the explicit button "Scan now!" (orange border: active). The limits are not circumvented.

**Implemented (`backend-android`):** `getScanResults()`, and `startScan()` for the "Scan now!" button only (`wifi_api::start_scan`; `false` = Android refused – throttled, or Wi-Fi is off – and is reported with the limit named, `notes::scan_refused`; it needs `CHANGE_WIFI_STATE`, a normal permission that is granted at install, see H3; the list is read again at once, not after the 5 s of the cache). **Not run on a phone.** BSSID, SSID, level, frequency, `timestamp` (age) from the `ScanResult` fields; from **API 30** the information elements (`getInformationElements()`, put back into raw TLV bytes for `core::ie_parser`) and `getWifiStandard()`; below API 30 or with an empty list *k/v/r* stay "not measurable". The list is read at most every 5 s (many JNI calls) and the ages of cached entries are advanced accordingly.

**Scan limits and the greyed-out button (`core::scan_guard`).** A platform limits how often an app may ask for a scan, and none of them tells the app how much is left. Each backend declares its limit (`WifiScanner::scan_limit`): Linux `Pause(10 s)` (NetworkManager takes a rescan about 8–10 s after its last scan; the kernel itself has no limit), Windows `Pause(4 s)` (the bound Microsoft sets for a driver to complete a `WlanScan`; no frequency limit is documented), Android `Window { 4, 2 min }` (Android 9 and later, foreground; the Developer option "Wi-Fi scan throttling" switches it off and the app cannot see that, so the button waits all the same). The monitor counts the requests the platform took and, when the next one has to wait, writes the time until it may go in `UiState::scan_blocked_until`: **the limit's wait plus 3 s** (`GRACE_MS`) – the platform counts on its own (other apps, the system's scans, NetworkManager's own timer). A refusal is a greyout too: the count's wait if it expected one, otherwise one period of the limit (`Window`: its span divided by its count) plus the 3 s. A request that reaches the monitor during the wait is not passed on. The card greys the button out, and its tooltip – shown on the greyed-out button too (`theme::tip_live`) – says "Next scan possible in N s." and counts down while it is open: the card asks for a redraw when the number changes (`request_repaint_after`), so nothing is polled. No limit known (`ScanLimit::None`): the button is never greyed out by the count.

#### A3 · Connection and network details

**What:** SSID, BSSID, IPv4/v6, gateway, DNS, MAC, subnet, DHCP server and lease times, proxy/WPAD, channel, band, Wi-Fi standard (up to Wi-Fi 7, Wi-Fi 8 provided for), Rx/Tx **link** rates as a current snapshot.

**Connection card:** shows SSID, BSSID, signal, channel/band, standard, security, link rate, the RSSI graph and the counters; the addresses are in the network profile, and the active checks have their own card (D1, D3). Every value has a tooltip. The "Wi-Fi standard" row adds the **link width** (`Wi-Fi 6 · 80 MHz`; `standard_text` in `panels.rs`) where `ConnectionInfo.link_width_mhz` is set – Linux only, from the width flag of the last transmit/receive rate (`nl80211::rate_width_mhz`; the wider direction wins, no flag = 20 MHz, no rate = `None`); Windows and Android leave it empty. The same value and the AP's beacon width (`Worker::ap_width_of`) go to the last two columns of the `connection` CSV table. "Channel / band" adds the bands the network is offered on right now: access points of the connected SSID seen during the last minute, counted per band, the band in use highlighted. That says where a roam could lead; what the adapter can use there is in the tooltip of each entry. The tooltip of the key "Channel / band" only explains (bands, "network seen on"); what varies hangs on the values: the **channel** shows the width of the connected AP, the channels of its area and the possible blocks (the AP table tooltip, E1b) and, on Linux, what the adapter may use in this band under its regulatory domain (elsewhere: not measurable); each **band entry** of "network seen on" lists the APs of the network seen there (channel, width, dBm, connected one marked) and what the adapter may use in that band – a band the adapter lists nothing for is a band it does not offer. On Android the entry says instead whether the device reports that it supports the band (5 and 6 GHz only; E1b).

**Why:** Basic context for every event. Link rates (PHY) are not throughput (see C1) and are labeled separately.

**Windows:** `WlanQueryInterface` (`wlan_intf_opcode_current_connection`), `GetAdaptersAddresses`; proxy/WPAD from the WinHTTP/WinINET configuration.

**Implemented (`backend-windows`):** SSID/BSSID/PHY type/rates from the current connection; RSSI from the dedicated opcode, else from the BSS entry of the connected AP, else "not measurable"; channel and band from the BSS entry (centre frequency in kHz) with the channel number as a fallback; addresses, gateways, DNS and subnet from `GetAdaptersAddresses`; DHCP (on/off) from the same call, **server and lease times from `GetAdaptersInfo`** (IPv4 only). Proxy: WinINET settings of the current user (`WinHttpGetIEProxyConfigForCurrentUser`: auto-detect, PAC URL, manual list, bypass) and the machine-wide WinHTTP proxy; credentials in a proxy URL are masked. **WPAD via DHCP option 252 cannot be read passively** on Windows and stays "not measurable" (with a note); the *auto-detect* flag of the WinINET settings is shown instead.

**Windows 11 and the location setting (`backend-windows::location`).** From 24H2 the Native Wifi calls that involve a BSSID count as requests for the location and fail with `ERROR_ACCESS_DENIED` while location access is off (Microsoft: "Changes to Wi-Fi access and location"): `WlanGetNetworkBssList`, `WlanGetAvailableNetworkList`, `WlanQueryInterface` for `wlan_intf_opcode_current_connection`, `WlanScan`. Windows answers each request with its location notice ("Standort wurde deaktiviert"), and an organisation's policy can keep the setting off for everybody. The backend therefore asks **once**: `LocationGate` remembers the first `ERROR_ACCESS_DENIED` and `Windows::with_location` (used for the current connection and the BSS list) then returns `PermissionDenied` without calling Windows. The gate opens again for exactly three reasons: `ConnectionMonitor::try_again()` (the **Try again** button → `Settings.try_again`), `subscribe()` (adapter selection) and `request_scan()` (**Scan now!** is the person asking; it probes whatever the gate says and records the answer); the event thread's lookup instance shares the gate. While the gate is closed `current()` builds the connection from what is not location-gated: `wlan_intf_opcode_interface_state` (connected or not), `wlan_intf_opcode_rssi` and `wlan_intf_opcode_channel_number` (`util::freq_of_channel`; 6 GHz channels cannot be told from 5 GHz ones by number), `signal_pct = (rssi + 100) · 2` clamped, with `ssid` empty, `bssid` = `Bssid::UNKNOWN`, no rates and `standard` unknown (`location::hidden_connection`). `ConnectionMonitor::hidden()` gives the reason (`location::HIDDEN`) to `UiState.hidden`; the connection and networks cards show it with the **Try again** button, SSID, BSSID and standard read "unknown", and the scan list stays empty. A change between unknown and real names starts a new association (`how` = `connect`, no `from`), never a roam, and the `link` rows leave `standard` and the rates empty. The Windows consent prompt (once per app) and the tray location icon are Windows' own and not controlled by the program.

**Linux:** `netdev` crate (adapter data), `/etc/resolv.conf` or `resolvectl`; signal/rate from `NL80211_CMD_GET_STATION`/`iw dev <iface> link`.

**Linux — DHCP lease (implemented, `crates/backend-linux/src/{dhcp,rtnl,exec}.rs`):** The kernel has no "lease" API; the lease lives in the DHCP client, whose files and tools differ per distribution. Two kinds of sources are therefore combined:

1. **Kernel address lifetime (client-independent, no root):** `RTM_GETADDR` over NETLINK_ROUTE, the same data as `ip -s addr`. A DHCP client installs the address with a *finite* `valid_lft` (= remaining lease time) and refreshes it on renewal; a static address is "forever". This gives **expires** (now + remaining lifetime) and **obtained** (time the lifetime was last set = last grant/renewal; kernel timestamp in 1/100 s since boot, wrap-safe) and also *DHCP = enabled*. This is an inference from a kernel fact — a finite lifetime is only set by a lease-managing client — and the tooltip says so. An address without lifetime may be static *or* an infinite lease, so it never yields "static".
2. **Client sources**, first match wins, for the **DHCP server** and **option 252**: (1) systemd-networkd `/run/systemd/netif/leases/<ifindex>`, (2) NetworkManager `nmcli -t device show <if>` (`DHCP4.OPTION[…]`, exact `expiry`), (3) `dhcpcd -U <if>`, (4) ISC `dhclient` lease files. A client's lease counts only if its address is one of the interface's current addresses (protection against stale files). Client values win over kernel values where both exist; kernel values fill the gaps (e.g. networkd's file has no timestamps — "obtained" is its modification time, and a lifetime already in the past means "renewed", so the kernel supplies the expiry).

Every source reports **why it had nothing** (not installed, no file, exit status, address mismatch, unreadable). The UI shows this as a tooltip on *DHCP* / *DHCP server* (dotted underline), so "not measurable" is never silent. Helper programs run with a 2 s timeout and `LC_ALL=C`; their output is drained concurrently so large output cannot look like a hang. Result cached for 20 s. **Not verified against real NetworkManager/networkd/dhcpcd installations.**

**Proxy and WPAD (three-valued):** `NetworkDetails.proxy`/`wpad` are `Option<Option<String>>` — outer `None` = not measurable, `Some(None)` = measured, none configured, `Some(Some(url))` = configured.

**Linux — proxy (`crates/backend-linux/src/proxy.rs`):** Linux has no single system-wide proxy setting, so three places are read: (1) environment variables `http_proxy`/`https_proxy`/`ftp_proxy`/`all_proxy` of this process, (2) GNOME `gsettings list-recursive org.gnome.system.proxy` (mode none/manual/auto; auto with an empty URL = WPAD auto-detection), (3) KDE `[Proxy Settings]` in `~/.config/kioslaverc` (type 0 none, 1 manual, 2 PAC, 3 WPAD, 4 environment). If all are empty the value is **"none"** — a statement about these places only; a proxy set inside one application (e.g. the browser) is not visible, and the tooltip on *Proxy* lists what was checked and says so. Credentials in proxy URLs are masked (`***@`). Cached for 30 s.

**WPAD:** shown is the URL announced via **DHCP option 252**. "none via DHCP" is claimed only where the source says it asked for the option (NetworkManager lists `requested_wpad`); otherwise the value stays "not measurable". DNS-based discovery (`wpad.<domain>`) would need an active DNS query and is not checked. In the UI, hovering over the "WPAD" label explains the protocol (tooltip).

**Address lists ("none" vs. "not measurable"):** IPv4 (all addresses of the interface, not only the first) and IPv6 are shown as separate rows in the network profile. An empty list is **measured as empty** and shown as "none" in the warning color for IPv4, gateways and DNS (no IPv4 address is a finding) and in muted gray for IPv6 (often legitimately absent); "not measurable" is reserved for values the platform cannot deliver.

**Android:** `WifiInfo` for RSSI, frequency, link Rx/Tx rate and PHY standard (version-dependent); IP/gateway/subnet/DNS from `LinkProperties`. **Without location permission (and without enabled location services) Android returns placeholders** (`<unknown ssid>`, `02:00:00:00:00:00`); the UI must show this as "permission missing" instead of as a value.

**Implemented (`backend-android`):** `WifiInfo` (`getConnectionInfo()`, deprecated since API 31 but available everywhere and without a Java callback class): SSID, BSSID, RSSI, frequency, transmit speed (`getTxLinkSpeedMbps`, else `getLinkSpeed`), receive speed (API 29+), PHY standard (API 30+; missing values are taken from the scan entry of the same access point, and without any source the standard shows as the model's lowest value "a/b/g"). Signal quality uses the same scale as the other backends. Addresses, gateways, DNS, proxy and, from API 30, the DHCP server come from the `LinkProperties` of the Wi-Fi network; `DhcpInfo` adds the server on older versions and the **lease length** (shown in the tooltip). **Lease obtained/expires, the MAC address and WPAD are not available to apps** and stay "not measurable" / "hidden by Android"; "DHCP: yes" is shown only when a DHCP server was reported (a missing server does not prove a static address). Whether `LinkProperties.getDhcpServerAddress()` is callable by apps on every version is unverified; the code falls back to `DhcpInfo`.

---

### B — Fault measurement (error counters & causes)

#### B1 · Link-layer error counters

**What:** `rx_errors`, `tx_errors`, `rx_dropped`, `tx_dropped`, `retries`, `beacon_loss` as cumulative counters, with delta calculation per poll interval.

**Why:** Without these counters, a "fault" is only "the link was gone" — the cause stays invisible.

**Note (new):** The radio counters (`retries`, `beacon_loss`) are **per association** and are reset on roam or reconnect. Delta calculation must tolerate counter resets (in code: `saturating_sub` ⇒ 0 instead of underflow; a reset must not be counted as "0 retries" when the source changes — open).

**Windows:** `GetIfTable2` (`MIB_IF_ROW2.InErrors/OutErrors/InDiscards/OutDiscards`). Retries can only be derived from the WLAN event log.

**Implemented (`backend-windows`):** `GetIfEntry2` for the selected adapter (errors and discards). Retries and beacon loss: **not measurable** (no counters; the WLAN-AutoConfig log is not read).

**Linux:** `/sys/class/net/<iface>/statistics/{rx_errors,tx_errors,rx_dropped,tx_dropped}`. **Correction:** Retries and beacon losses come reliably from nl80211 station info (`NL80211_CMD_GET_STATION`: `tx retries`, `tx failed`, `beacon loss`; on the command line `iw dev <iface> station dump`). `/proc/net/wireless` (fields `retry`, `missed beacon`) is a Wireless Extensions relic and is not populated by many nl80211 drivers — fallback only.

**Android:** **Limited.** `TrafficStats.getUidRxBytes/getUidTxBytes` return app throughput, `getTotalRxBytes/getTotalTxBytes` device-wide sums over all interfaces; there are no interface errors. `WifiInfo` exposes no error counters. `NetworkStatsManager` (with `PACKAGE_USAGE_STATS`) allows aggregated byte counting but no error rates. List as a documented gap.

**Implemented (`backend-android`):** byte and packet counters only; interface errors, discards, retries and beacon loss are **not measurable** (no such source for apps).

#### B2 · Disconnect and roam causes

**What:** Reason code and source BSSID for every disconnect/roam, where available.

**Why:** "Roam" is not a cause; "roam due to weak signal, triggered by AP BTM" is one.

**Important (new):** Reason codes from **different number spaces are not comparable.** Windows `WLAN_REASON_CODE` is a Microsoft enum; the IEEE 802.11 reason code (e.g. 15 = 4-way handshake timeout) is something else. The model therefore carries `ReasonDomain { Ieee80211, WindowsWlan, AndroidSupplicant }`; CSV: `reason_domain` + `reason_value`.

**Windows:** Reason code directly in the WLAN-AutoConfig event.

**Linux:** `NL80211_ATTR_REASON_CODE` (DEAUTHENTICATE/DISASSOCIATE/DISCONNECT) and `wpa_supplicant` event `CTRL-EVENT-DISCONNECTED reason=`; `locally_generated` distinguishes "client disconnected" from "AP disconnected".

**Android:** **Largely unavailable.** **Correction:** `EXTRA_SUPPLICANT_ERROR` is marked deprecated in the documentation/API bindings; only `ERROR_AUTHENTICATING` is named — `ERROR_ASSOCIATING` from the previous version is not documented. Complete disconnect reason codes are not available through public APIs; `NetworkCallback.onLost` carries no reason code. Documented gap; the `SupplicantState` change (DISCONNECTED → AUTHENTICATING) is still captured as an event.

**Implemented (`backend-android`):** disconnects carry **no reason code** (`reason: None`), see A1 for how they are detected.

#### B3 · Correlation around events

**What:** For every roaming `DiagEvent`, a window (default 10 s before the event) with the counter delta and the last RSSI.

**Why:** Individual counters are worthless; only correlation reveals cause patterns.

**All platforms:** `Correlator` in `core`, platform-neutral, tested with synthetic events.

#### B4 · Anomaly and baseline detection

**What:** Moving median over the baseline window (default 5 min); a deviation above a configurable threshold produces an anomaly.

**Implemented:** Roam duration > 3 × median (at least 300 ms) and RSSI drop ≥ 15 dB relative to the median. **Open:** RTT, loss, retry rate (requires real sources).

**Why:** "Fault" cannot be defined without a reference.

---

### C — Passive performance measurement

#### C1 · Throughput from cumulative byte counters

**What:** `rx_bytes`/`tx_bytes` at two points in time → bit/s; also `rx_packets`/`tx_packets` → packets/s. Differencing only, no traffic of our own. The monitor turns every tick into a `RateSample` (`monitor::rate_between`; a counter that went back counts as 0 for that tick, a missing packet counter leaves the packet rates empty) and keeps the last 120 s in `UiState.rate_history`; the numbers of the counters card (`throughput_bps`) are the latest sample.

**Why:** Throughput actually experienced instead of the link-layer rate.

**Windows:** `GetIfTable2` (`InOctets`, `OutOctets`; packets: `InUcastPkts` + `InNUcastPkts`, `OutUcastPkts` + `OutNUcastPkts`). **Linux:** `/sys/class/net/<iface>/statistics/{rx_bytes,tx_bytes,rx_packets,tx_packets}`. **Android:** `TrafficStats.getTotal…Bytes/Packets` minus `getMobile…Bytes/Packets` (all non-cellular traffic of the device; a failing packet call leaves only the packets empty).

**Implemented (`backend-windows`):** `GetIfEntry2` (`InOctets`/`OutOctets`) for the selected adapter, read through its interface GUID → LUID → index.

**Android:** `TrafficStats` — app-wide or device-wide, not per interface; label as an approximation (meaningful only when cellular is inactive).

**Implemented (`backend-android`):** device-wide `TrafficStats.getTotalRxBytes/TxBytes` **minus** `getMobileRxBytes/TxBytes` = all non-cellular traffic. On Wi-Fi that is the Wi-Fi traffic unless Ethernet or a tether is also in use; the counters-card tooltip says so.

#### C2 · TCP RTT and retransmits from real flows

**What:** RTT (median) and retransmit rate from active TCP connections.

**Why:** The only real latency metric that generates no traffic of its own.

**Interpretation note (new):** The RTT of a connection includes the path to the **peer** (often on the internet), not only the Wi-Fi hop. For a Wi-Fi statement, prefer flows to the gateway/on the LAN and take the median over many flows.

**Windows:** `GetPerTcpConnectionEStats` with `TcpConnectionEstatsPath` (`SmoothedRtt` in `TCP_ESTATS_PATH_ROD_v0`). **Correction:** Enabling the statistic per connection (`SetPerTcpConnectionEStats`) requires administrator rights. Global retransmits: `GetTcpStatisticsEx2` → field `dwRetransSegs` (previous version: `dwRetransmittedSegments`, which does not exist).

**Implemented (`backend-windows`):** measured by the program itself when it runs as **administrator**, otherwise by a **helper** the user switches on (below); without either the counters card says so and the values stay "not measurable". `GetExtendedTcpTable` (IPv4 and IPv6, established connections) is attributed to the adapter by local address; at most 256 connections per sample; collection is switched on for a connection the first time it is seen (`SetPerTcpConnectionEStats`, Path and Data), so its values start with the next sample. The connections are those of **every program** on the adapter, not only of wifi-wabbit, and the program never switches the collection off again: the setting stays with the connection until it closes, also after wifi-wabbit (or its helper) has ended. RTT = median of the smoothed RTTs of connections that took a new sample in the last 10 s; retransmits = retransmitted segments (`PktsRetrans`) ÷ data segments sent (`DataSegsOut`) over that window, shown only after at least 20 segments (the same rules as on Linux). Global `GetTcpStatisticsEx2` is not used.

**Linux (implemented):** `NETLINK_SOCK_DIAG` (`SOCK_DIAG_BY_FAMILY`, `INET_DIAG_INFO` = `tcp_info`; the interface `ss -ti` uses), IPv4 and IPv6, **no privileges needed**. Connections are attributed to the interface by their **local address**; IPv4-mapped IPv6 addresses count as IPv4. **RTT** = median of the smoothed RTT of all established connections that received an ACK in the last 10 s (idle connections keep an old value that would mislead). **Retransmits** = Σ Δ`total_retrans` / Σ Δ`segs_out` per connection over a 10 s window (a long-lived connection does not bring its whole history); fewer than 20 segments in the window ⇒ no percentage ("too little traffic"). Kernels before 4.2 lack `segs_out`: that value is then unknown, not 0. The counters card says *why* a value is missing: "no TCP traffic" vs. "too little traffic" vs. an error, and a tooltip names the number of connections the value is based on.

**Android:** **Not publicly available.** Documented gap. Substitute: the online check provides RTT (D1), but must be presented separately as an **active** metric.

**Implemented (`backend-android`):** the gap is shown as such (`Unsupported`: "Android gives apps no public access to TCP statistics").

#### C3 · DNS latency from actual resolver calls — **removed**

There is no passive DNS latency (median of the answers seen). It would need elevated rights on both platforms (the Windows DNS-Client event log with events 3006/3008, a Linux packet socket with a BPF filter and `CAP_NET_RAW`, a polkit dialog and a restart to get them) and, because of the resolver cache, it would only say how far the resolver is. The active DNS check (D3) measures cached and uncached lookups per DNS server without any privilege. `PerformanceSample` carries TCP values only; the counters card has no DNS entry. The numbering of C1, C2, C4 … is kept.

---

### D — Active check (deliberately separate)

#### D1 · HTTP online check

**What:** HTTP request against a configurable URL (default: `http://connectivitycheck.gstatic.com/generate_204`), strictly bound to the selected adapter (A0).

**Triggers (clarified):** (1) **automatically after every AP change** — this is the core NetHawk behavior and the default — **and also for the first connection**: at program start (or adapter selection) and after every new connection (after a real disconnect, or to another SSID). A connection is announced several ways (state change, connect event, roam), so repeats within 10 s are dropped; the check starts as soon as the interface has an IPv4 address (at most 20 s of waiting; then it starts anyway), and **does not give up after one failure** but runs as a series (below). A gap shorter than 3 s counts as a roam transition, not a new connection. The check list and the log name the trigger ("at start", "after connect", "after roam", "manual"). (2) manually (the "Check now!" button of the Online-check card); (3) optionally periodic (default 5 s, not 500 ms). The previous version knew only the periodic mode. After a roam, delays from DHCP/ARP in the new subnet are to be expected, and right after a connect the resolver or a captive proxy is often not ready – which is why a single failure was a false alarm.

**The series (`monitor/series.rs`).** For the triggers *at start*, *after connect* and *after roam* HTTP and DNS try **once per second on one clock** (`Timing::SETTLE`: tick 1 s, attempt limit 1 s – 5 s for the first HTTP attempt –, 10 more ticks after the last change of the result, at most 60 ticks). **HTTP:** every answer is a result and keeps its code (`ProbeOutcome::Response` for anything but the expected status: 204 for `…/generate_204`, else 200 – the server or a transparent proxy of the Wi-Fi was reached); only the expected code (`Ok`) ends the series early; any other result – another code, a TLS error, timeout, refused – is tried again silently, and every *change* of the result (another code, another kind of failure) restarts the 10-tick window. An attempt that takes longer than its limit counts as a timeout and is abandoned (it ends in the background; every attempt runs on a thread of its own and the series cuts it at its limit, so the backends stay unchanged). **The first HTTP attempt has the normal limit of 5 s** (`Timing::first_attempt`): right after a connect it is the one that may be slow – a lost SYN is sent again only after 1 s, the resolver is cold – and a cut at 1 s would discard exactly the answer that says how long the network needed. It is **not waited for**: the second attempt starts on the clock at 1 s, whichever of the two gets the expected code first ends the series, and the first one still gets its CSV row when it ends, with its real time and answer (so the rows of a series are not always in `tick` order, and a late result that cannot change the outcome any more is a row only). Later attempts do not overlap each other. HTTPS needs more round trips than HTTP (TCP, then the TLS handshake, then the request), so a slow link shows `timeout` for `https://` in the attempts after the first (1 s) where `http://` would still answer. **A broken link stays broken:** the series ends after its window with the same failure in its last row. **A new automatic series cancels the running one** (one clock: at most one request *starts* per second; while the first attempt is still running two are on their way); the manual check stays **one** attempt with the normal limits (5 s HTTP, 2 s DNS, all three DNS queries). Every try is one CSV row with a `tick` number; the rows of the series share `run` and `probe_id`, so the time until the network was ready is the first `ok` row's end minus the start of tick 1 (formula in `docs/CSV.md`). For tests `Monitor::spawn_with` takes another `Timing`.

**Why:** Answers "can I get out right now?" and exposes "black-hole APs" (good signal but no VLAN/gateway). It is **not passive** by definition — hence a separate axis.

**Output:** `ProbeOutcome` enum instead of `bool`:

```rust
pub enum ProbeOutcome {
    Ok { rtt_ms: u32, status: u16 },          // the expected status (204 for generate_204, else 200)
    Response { status: u16, rtt_ms: u32 },    // any other HTTP answer – reached, with its code
    DnsError { duration_ms: u32 },
    TcpRefused { duration_ms: u32 },
    TlsError { duration_ms: u32, detail: String }, // TCP connected, TLS handshake not accepted – an answer with a time
    Timeout { after_ms: u32 },
    HttpError { status: u16, rtt_ms: u32 },   // no valid HTTP answer, or an invalid URL
}
```

**Implementation:** blocking HTTP client in its own thread (no `tokio` in the core). The HTTP code itself (URL parsing, resolution, request, status, classification) lives in `core::http_probe` and is shared; Linux (`SO_BINDTODEVICE`) and Windows (`IP_UNICAST_IF`) only supply the way a socket is connected. The URL is `http://` or `https://` followed by `host[:port][/path][?query][#fragment]`: the host ends at the first of `/`, `?`, `#`; the request line carries the path and the query (`/` when both are missing, so `http://host?x=1` asks for `/?x=1`), a fragment is never sent; a control character or a space in the host or the path makes the URL invalid (no line of the request can be ended from the URL). The `Host` header is written as a client writes it: the port unless it is the default one of the scheme (80, 443 for `https://`), an IPv6 address in brackets (`Host: [::1]:8080`). Binding to the interface requires access to the socket (`socket2`/platform-specific); a high-level client alone is not sufficient everywhere (A0). The choice of client is open.

**HTTPS (`core::http_probe::tls`).** `https://` runs TLS over the same adapter-bound socket: rustls with the `ring` crypto provider (pure-Rust protocol, one C/assembly build step, no CMake or NASM) and the trust anchors of `webpki-roots` (the Mozilla root programme), TLS 1.2 and 1.3, HTTP/1.1, no client certificate, no resumption. **What the check wants is a time:** every outcome that is not a timeout is a valid result. A handshake that is not accepted – a certificate from an unknown issuer, for another name, expired or not yet valid (a clock that is far off), an alert of the server, a server that does not speak TLS, a connection closed in the handshake – is `ProbeOutcome::TlsError` with the time it took and the reason in `detail`; like an HTTP answer with another code it is **orange**, not red, and a series goes on trying (only the expected code is green). Only a timeout, a failed name lookup, a refused connection and an unreadable answer are red. **The roots are part of the program, not the system's certificate store**: a network or a server with a private CA (TLS inspection, an internal service) is a `tls_error` with `UnknownIssuer`, which is a finding of its own; the roots age with the release. The certificate is checked for the chain, the host name or IP address and the validity period against the computer's clock, **not for revocation**. The crypto provider `ring` is marked deprecated by rustls (no post-quantum key exchange); a timing check protects no secret, and `allow(deprecated)` sits in one place (`tls::provider`). **One limit covers everything after the connect**: handshake, request and status line share `TIMEOUT` (5 s; before every read and write the socket's own limit is set to what is left), so a server that answers a little at a time cannot hold the check up for longer.

**UI requirement:** Own card "Online check" with the badge "ACTIVE" in the active color (orange), clearly separated from the passive timeline. **No entry in the passive CSV log;** `*_roaming.csv` refers to the checks via `session` + `run` (and the HTTP check's `probe_id`).

#### D2 · ICMP ping (optional, extension)

**What:** Optional ping to a configurable target. **Why:** RTT without HTTP overhead; useful when DNS is suspected.

**Windows:** `IcmpSendEcho2`. **Linux:** ICMP datagram socket (without root, if `net.ipv4.ping_group_range` allows it), raw socket or `ping` subprocess. **Android:** Only via `ping` subprocess (`Runtime.exec`); ICMP raw sockets require root.

#### D3 · DNS check: cached vs. uncached

**What:** Real traffic is mostly popular names that the router's or the company's resolver has cached – 3–5 ms says how far the resolver is, not what a lookup costs when it has to ask the internet. The active check asks **every DNS server of the adapter directly** (UDP port 53, bound to the adapter like the HTTP check; at most three servers, asked in parallel) and measures two things per server: **uncached** – a unique name `wabbit-<random>.<domain>` that no cache can hold (the answer is `NXDOMAIN`, which is as good for timing); **cached** – the domain itself, asked twice, the second answer counts (a positive answer every resolver has just cached). The difference is what the resolver needs upstream. **The manual check** is one try per query with a 2 s timeout and no retry: a lost packet is a result, not something to hide. **After a connect, a roam and at start** the check is a **series** on the same 1 s clock as the HTTP check (see D1): each tick asks only the **uncached** name of every server that has not yet given a usable answer (`NOERROR`/`NXDOMAIN`), with a 1 s limit per query – the cached name tells nothing about readiness and is not asked (`DnsReply::NotAsked`, empty cells in the CSV). The series ends when every server has answered, or 10 ticks after the last change (a newly answering server is a change), at most 60 ticks; the servers are read again every tick, so one handed out late is asked too. **No server to ask** (none handed out, only loopback/link-local): every tick writes one row with an empty `server` and the reason in `note`.

**The domain** is configurable (default `google.com`). It needs an `A` record at the top, no wildcard, an **unsigned** zone and fast name servers: in a signed zone a validating resolver may build the `NXDOMAIN` from cached `NSEC` records (aggressive negative caching, RFC 8198), and the miss would look like a hit. The domain itself is **not** the name asked for the uncached measurement: the random name is a *subdomain* of it, so the query is forwarded to the domain's own name servers – that is the upstream lookup being measured (with a bare random name only the root or TLD servers would be asked, and a signed root would allow aggressive negative caching). The domain itself is the name asked for the cached measurement.

**When and where:** in the card **"Online check"** (badge ACTIVE, no orange frame; the card's button has an orange border). Two checkboxes, **HTTP** and **DNS** (`probe_enabled`, `dns_enabled`), select which checks are part of an online check; one button **"Check now!"** – at the top right of the card, with an orange border (`theme::active_button`) – runs the ticked ones now, together (nothing ticked: nothing runs, the button is disabled). The same ticked checks also run by themselves at start, after every connect and every AP change. What is started together shares a *run* number, so **one table row is one run**: *When* (time, trigger, last three bytes of the BSSID), *HTTP* (outcome and time, the URL in the tooltip) and *DNS* stand side by side, and one sees which checks ran in parallel; a check that was not ticked shows "–". **HTTP column:** the code and the time – `● 204 · 24 ms`, `● 504 · 80 ms`, or one word (`● timeout`, `● DNS error`); while the series still retries the shown result carries `…` and, if the result first appeared a second or more after the start of the series, a counter `+N s`. Green = the expected code, orange = another code, red = no answer. **DNS column:** one line per DNS server (`#1`, `#2` … only if there are several; the address and the cached numbers of a manual check are in the tooltip): `● #1 38.4 ms +2 s` – the **uncached** time and, if the server needed more than a second, the counter; green = usable answer, orange = doubtful numbers (e.g. NXDOMAIN rewriting), red = no usable answer (`timeout`, `SERVFAIL` … instead of a number). The full story of every try is in the CSV, not on the card. **A red horizontal line** between two rows marks a **break** – a disconnect or a roam (a disconnect and the reconnect within 5 s count as one; tooltip: what happened and when); the checks above the line belong to the new link. The table is newest first; **30 rows are visible at once, older ones are scrolled** (the visible height is measured from the real row heights, because a row has one line per DNS server; the state keeps the last 200 runs). **At the bottom of the card:** the **URL** of the HTTP check and the **domain** of the DNS check. Every try is also a CSV row – HTTP to `*_active_probes.csv`, DNS to `*_active_dns.csv` (one row per server and try: times in ms, response codes, note) – and every run ends in one log line. Separate axis: never in the passive files. The connection card shows no check results any more.

**What is not hidden:** servers on loopback (the `systemd-resolved` stub) and link-local IPv6 servers are listed but not asked (not reachable through the adapter, or they need a scope). An answer for a name that cannot exist (NXDOMAIN rewriting by the resolver or the provider, or a wildcard in the zone) is flagged. So is the check domain itself when a manual check finds it missing (NXDOMAIN, or an answer without an address): the cached time is then no cache hit of an address. `SERVFAIL`/`REFUSED` are shown as such, never as a time. DoH/DoT are not covered (plain DNS only). **Platforms:** Linux (`SO_BINDTODEVICE`, tested), Windows (`IP_UNICAST_IF`) and Android (`android_setsocknetwork`) – the last two are written like their HTTP counterparts but were not compiled or run here.

---

### E — 802.11 k/v/r detection

#### E1 · Infrastructure capabilities from beacon IEs

**What:** Per BSSID: `supports_80211k`, `supports_80211v`, `supports_80211r` (with over-the-air/over-DS), derived from Information Elements.

**Why:** Passive, precise detection without associating ourselves; basis for roam quality assessment.

**IE mapping (corrected):**

| Feature | IE | Tag | Check |
|---|---|---|---|
| 802.11k | RM Enabled Capabilities | 70 | Octet 0: bit 1 = Neighbor Report, bit 4/5 = Beacon Passive/Active |
| 802.11v | Extended Capabilities | 127 | **Bit 19 = BSS Transition**, bit 17 = WNM-Sleep Mode |
| 802.11r | Mobility Domain | 54 | Presence + FT policy (bit 0 = FT over DS) **and** an FT AKM in the RSN IE (tag 48) |
| 802.11r | MD IE in (Re)Assoc | — | **Not passive** — only from the association frame |

Corrections compared to the previous version: (1) **Bit 22 is not WNM-Sleep** (that is bit 17; bit 22 = Multiple BSSID). Anyone who treats bit 22 as 802.11v reports false positives. (2) The Mobility Domain IE alone is not enough for "802.11r supported" (among others "Adaptive 11r"); the AP must offer an FT AKM (OUI 00-0F-AC, type 3/4/9/13/16/17/19/25). (3) Bits beyond the element length are 0 according to the standard ("not offered"), not "unknown".

**Windows:** `WlanGetNetworkBssList` → `WLAN_BSS_ENTRY.ulIeOffset` / `ulIeSize` provides raw IE bytes. The parser (`core::ie_parser`) is platform-neutral.

**Linux:** `NL80211_CMD_GET_SCAN` provides `NL80211_BSS_INFORMATION_ELEMENTS` (or `BEACON_IES`) per BSS. Same parser. `iw` subprocess only as a fallback.

**Android — correction of the previous version:** From **API 30**, `ScanResult.getInformationElements()` provides the beacon's Information Elements as a public API (`ScanResult.InformationElement` with `getId()`, `getIdExt()`, `getBytes()`). Direct k/v/r evaluation **with the same parser** is therefore possible. The statement "not available via public API" now holds only for **API < 30** and for devices/drivers that deliver an **empty IE list** (vendor-dependent — to be verified on real devices). Only in these cases: `NotMeasurable` and fallback to E2. `ScanResult.capabilities` (legacy string), `getWifiStandard()` and `is80211mcResponder()` (Wi-Fi RTT, 802.11mc — **not** k/v/r) remain unsuitable. The Android IE bytes may not contain all elements (e.g. depending on the device, parts of the beacon are missing) — "missing IE ⇒ not offered" applies here only if the list is demonstrably complete; when in doubt `NotMeasurable` (open, device test).

**Implemented (`backend-android`):** see A2. The element list is reassembled as `id, length, [extension id,] body` for the shared parser; the extension-id handling is one of the assumptions of the first Android check (A1).

#### E1b · Channels: width, area, adapter

**What:** Hovering the channel of an access point (AP tables, wide and narrow layout) shows what its beacon says about the channel, and the "Channel / band" row of the connection card adds what only the adapter knows.

**From the beacon (all platforms, same parser, `ie_parser::parse_radio`):** the **Country element** (ID 7: country code, indoor/outdoor, and the channel triplets; operating-class triplets of 6 GHz APs carry no list) and the **operation elements** for the width: HT Operation (secondary channel and 40 MHz bit), VHT Operation (80/160), HE Operation with 6 GHz Operation Information (20–160) and EHT Operation (up to 320). Result: `ApEntry.radio` = `RadioInfo { country, span }` with the block of 20 MHz channels the AP occupies. Empty IE lists (Android before API 30) give nothing; IEs without an operation element mean a 20 MHz AP.

**Bonded channels (`core::channel_plan`):** a wide channel bonds neighbouring 20 MHz channels into an aligned block. The block is taken from the grid, not from the centre channels of the beacon: 5 GHz has the runs 36–64, 100–144 and 149–177 (blocks never bond across the gaps), 6 GHz the channels 1, 5 … 233 aligned from channel 1; only 320 MHz has two alignments in 6 GHz, there the centre channels of the beacon pick one (without them no block is claimed). 2.4 GHz has no grid: HT40 follows the secondary channel. Only the widths of the grid (20, 40, 80, 160, 320 MHz) have a block; any other width claims none. The tooltip names the occupied channels and centre frequency and lists the possible blocks of that width inside the allowed channels.

**Which channels are possible:** the channels in the beacon's own Country element for that band, else (6 GHz only) a small rule per country code (EU, EFTA and UK: lower 6 GHz band, channels 1–93; US, Canada, Korea: 1–233), else the generic plan of the band with the remark that the region may allow less. 5 GHz channels 52–144 are marked DFS; 2.4 GHz shows the overlapped channels. The area is what the AP announces, not where the user is: no location is used.

**Adapter (Linux only):** `NetworkDetails.adapter_channels` = the channels of the adapter's wiphy with the flags of the active regulatory domain (`NL80211_CMD_GET_WIPHY` as a split dump filtered by the interface, flags disabled / no-IR / radar / indoor-only; `NL80211_CMD_GET_REG` for the country, the wiphy's own domain when it has one), cached for 30 s because the kernel can change the domain after connecting. The tooltips of the connection card list the usable channels of one band (the connected one, or the band of a band entry) with DFS, indoor and listen-only marks and how many are switched off. Windows has no call for it, Android none that is public (`WifiManager.getAllowedChannels` is a system API): `None`, shown as not measurable. The Linux part has not run against a real driver yet (no Wi-Fi hardware where it was written); the byte parsers are tested with synthetic messages.

**Adapter bands (Android):** `NetworkDetails.adapter_bands` = `(band, supported)` from `WifiManager.is5GHzBandSupported()` and, from Android 11, `is6GHzBandSupported()` (both public); a call that fails leaves its band out, 2.4 GHz has no call. A band that is not listed is unknown, never unsupported. Linux, Windows and the desktop simulation leave the list empty; the simulated Android profile reports 5 GHz yes, 6 GHz no. Not run on a phone yet.

**"Your adapter cannot use this AP":** the channel tooltip in the AP tables carries one more line right under its first line when the platform says so: Linux – the adapter's list has no channel of the AP's band, or the AP's channel is switched off in it; Android – the device reports the band as unsupported. A channel the list does not mention in a band it does list gets no claim, and a platform that says nothing (Windows, Android for 2.4 GHz) gets no line; DFS, indoor-only and listen-only channels do not count as unusable (they are marked in the adapter part of the connection card).

#### E2 · Behavioral inference

**What:** Infer actual use of k/v/r from observed behavior where direct IE evaluation is impossible, and additionally where "supported" ≠ "used".

**Why:** Fallback for Android API < 30/empty IE list; supplementary on all platforms (previous version: "the only legal option for Android" — superseded by E1).

**Important limitation:** Neighbor Report Requests (802.11k) and BTM Requests (802.11v) are management frames that the public OS APIs do **not** expose. Inferring k/v *use* is therefore **not** reliably possible from the client side — except where driver/supplicant logs happen to record it.

**Reliable heuristic (802.11r, timing-based, cross-platform):** Roam duration (disconnect/roam event → new connect) under 100 ms ⇒ "probably Fast Transition"; from 200 ms ⇒ "probably full handshake"; **100–199 ms deliberately stays undecided** (as in the code). Evaluated in the `Correlator`, always labeled as **inference** (`~FT`). Limits: event timestamps have OS-dependent jitter, and PMKSA/opportunistic key caching also speeds up roams without 802.11r. **Proven Fast Transition:** where the platform shows the association exchange, an FT element with a non-zero MIC in the (re)association request or response proves an FT roam (`AssocFacts::ft`, `ie_parser::parse_assoc_ies`); the roam timeline then says `FT` or `no FT` without the tilde, and `~FT` stays for roams with only a duration. The first association inside a mobility domain is no Fast Transition and carries no MIC. On Linux with mac80211 the kernel reports only the *response* frame (the client's request is not visible), so there the suite and cipher are known for a Fast Transition only (its response names them) and for full-MAC drivers that report the request IEs; protected management frames come from the kernel's station flag (`NL80211_STA_FLAG_MFP`, read once per association through `ConnectionMonitor::association`). **Security row:** the monitor publishes the running association's facts as `UiState.association` (`AssocNow`, `Worker::publish_assoc`, every tick) and the connection card shows them (`security_text` in `panels.rs`), what only the beacon says marked as the AP's (`AP offers …`, `AP: PMF …`). Windows reads the authentication and cipher algorithm of the connection (`WLAN_SECURITY_ATTRIBUTES`, `util::security_facts`) and Android the security type of `WifiInfo` (API 31+, `wifi::akm_of_security_type`): both give the suite **family** (an FT variant is not told apart) and neither PMF; Android no cipher. What the AP **offers** (RSN element of its beacon: suites, PMF policy) is read on every platform that has the IEs (`RadioInfo::rsn`).

**Platform-specific:** 802.11v only on Linux, opportunistic (`wpa_supplicant` debug log "Received BSS Transition Management Request" at high log level); 802.11k: no reliable passive source → gap.

> **Critical point of the whole project.** The insight that 802.11k/v *use* cannot be reliably inferred passively from the client is where most Wi-Fi diagnostic tools implicitly promise too much. Clear labeling as "not measurable" instead of pseudo-precision is a positioning feature and applies equally to UI texts, CSV schemas and documentation (see 1.6).

#### E3 · Client capability (self-report)

**What:** What does the **own** device support? **Why:** Infrastructure support is useless if the client cannot do it.

**Windows:** `netsh wlan show drivers` → parse fields for 802.11k/v/r. **Caution:** The output is localized (German field names) — parse in a locale-robust way or add `WlanGetInterfaceCapability` for PHY types; this API does not provide k/v/r itself.

**Linux:** `iw phy` → "Supported extended features" contains hints for `RRM`, `BSS_TRANSITION`, `FT`. Additionally the wpa_supplicant build flag `CONFIG_IEEE80211R`. Report driver and supplicant capability separately.

**Android:** **Only partial.** `WifiInfo.getWifiStandard()` (API 30+) gives the PHY generation; `is80211mcResponder()` concerns Wi-Fi RTT, **not** k/v/r. No public API for client k/v/r capability. Document as a gap.

---

### F — Roaming analysis

#### F1 · Roaming events with full context

**What:** `RoamingEvent` contains: `reason`, `duration_ms`, `retries_before`, `rx_errors_before`, `beacon_loss_before`, `rssi_before`, `inferred_ft`, `probe_id`, `finding` (finding text). Every counter field is an `Option`.

**Why:** Without context a roam cannot be assessed.

**All platforms:** `models.rs`/`correlator.rs`. The result of the post-roam probe (former field `post_roam_probe`) is not stored in the event but referenced via `probe_id` (D1).

#### F2 · Roam quality assessment

**What:** Per roam: duration, result of the first online check after the roam (timeline color: red on failure), anomaly if the duration is above baseline.

**Why:** "A roam happened" is not a diagnosis; "the roam took 1.8 s and the first request failed" is.

**All platforms:** `core` + `Correlator`.

---

### G — Persistence

#### G1 · CSV log

**What:** Seven CSVs: `sessions`, `link`, `associations`, `roaming`, `events` (passive) and `active_probes` and `active_dns` (active, separate axis). `link` is one row per tick with everything a tick knows – radio link, `link_width_mhz`, `ipv4`, the cumulative counters (bytes, packets, errors, drops, retries, beacon loss) and the TCP values (`tcp_rtt_ms`, `tcp_retrans_pct`, `tcp_connections`) – in one table, which saves about 29 % against two (the lead columns made up 59 % of the two files): ≈30 MB/day, ≈33 MB/day with the packet columns; while disconnected the radio cells are empty and the counters go on. The anomalies are columns of `roaming`, not a table of their own (`duration_baseline_ms`, `rssi_baseline_dbm` and `anomaly`; the baselines are the medians the correlator used, written at every roam). `events` carries `reason_domain` / `reason_value` for `disconnect` and `roam`. `sessions` is one row per recording start (`Worker::write_sessions_row`): the program version as `core::VERSION_ID`, the backend label (`source`), the adapter, `poll_ms` and the check settings. `VERSION_ID` is `<version>+<7 hex digits of the commit>`; `crates/core/build.rs` takes the commit from `WABBIT_COMMIT`, else `GITHUB_SHA`, else `git rev-parse HEAD`, and is the bare version when none is known (a source archive without `.git`; a build cannot fail because of it). `associations` has one row per association: how it started, what the AP's beacon offers and what the association negotiated (key suite, cipher, PMF, proven Fast Transition) – see the next but one paragraph. Values that are not measurable = **empty cell**. File name: `<YYYYMMDD_HHMMSS>_<seq>_<table>.csv`, e.g. `20261210_115204_001_link.csv` (the time first, so a folder sorts by time; the table last).

**Why:** Separate schemas allow targeted analysis; mixing active and passive data would be misleading.

**Every table except `sessions` starts with `ts_ms, session, assoc, ssid, bssid`** (`roaming`: `from_bssid`/`to_bssid` instead of `bssid`; `sessions` has only `ts_ms, session`): the time and the link the row belongs to. `session` is the program start, `assoc` an association counter kept by the program (new with every AP change, every reconnect and – on Linux – every fall of the per-station counters `retries`/`beacon_loss`, which restart with each association); `ssid` is in every row on purpose, so that each file reads on its own.

**One folder per recording:** `CsvSink::new` creates a subfolder of the log directory named after the start (`20261210_115204`, `_2`… on a clash within a second) and the recording writes only there; the file names inside are unchanged. `RecordingSpan.dir` is that folder (the log line and the recording panel name it), `UiState.log_dir` the directory above. Retention and the total cap look only at the program's own files in the recording folders (`is_recording_dir_name`: `20261210_115204[_n]`; `is_recording_file_name`: `<date>_<time>_<nnn>_<table>.csv`; links are not followed) – other files, other folders and loose files in the log directory are never touched, because `WIFI_WABBIT_LOG_DIR` may point at a folder that holds other things – and a folder they emptied is removed (never the running one, and only folders that look like a start time). **Save as … (`core::recording`, `ui::recording_save`):** the newest folder – this run's recording when there is one – is packed into a zip; folders and files are chosen by the retention's rules (`is_recording_dir_name`, `is_recording_file_name`, links never followed), so a CSV file put into the folder by hand is not packed (`wifi-wabbit-<start>.zip`, one folder inside, deflate, data descriptors so nothing is held in memory, no zip64 – a file or zip over 4 GiB is refused; the log directory is capped at 2 GiB anyway). The file dialog is the platform's: `ui::SaveDialog` is a trait, the desktop app brings `rfd`'s native dialog (`NativeSaveDialog`, Linux: xdg-desktop-portal, no GTK needed; it loads `libdbus-1.so.3` at run time, hence a `dlopen` row in `packaging/runtime-libs.tsv` – Debian `libdbus-1-3`, Arch `dbus`), Android has no such dialog without Java code and brings `ui::ZipExport` instead: the zip is packed into a scratch file (`<files dir>/export`) and handed over by `backend-android::export` – **Save** into `Download/wifi-wabbit/` through `MediaStore.Downloads` (`ContentResolver.insert` with `IS_PENDING`, `openOutputStream`, copied in 64 KiB chunks through one reused Java array, then `IS_PENDING` 0; an entry that could not be written is deleted again) and **Share …**, which does the same and opens `Intent.createChooser(ACTION_SEND, application/zip, EXTRA_STREAM = the content address of that entry)` – the chooser grants the receiver read access, so no `FileProvider` (a Java class) is needed. `MediaStore.Downloads` exists from Android 10 and needs no permission; below that `export::available()` is false, no buttons are drawn and the folder is the way (see `README.md`). A platform that brings neither has no button. `SaveDialog::hint` lets a platform add a line to the button's tooltip; the desktop app uses it on Linux, where `rfd` without a portal and without `zenity` returns `None` like a cancel and the button would seem dead. Dialog or hand-over and zip run on a thread of their own; a recording that is still running can be saved after a warning (the files are read to the end they have then; rows are written whole, so the zip ends on a complete row). A name typed without an extension gets `.zip`; the dialog asked about the name it saw, so when a file of the extended name exists (`Outcome::Exists`, nothing written yet) the program asks itself – an egui modal, **Replace** or **Cancel** (Escape too), no second dialog of the platform – and only **Replace** packs into it (`recording_save::pack`); a folder of that name is no question, packing fails with the reason. A name with the extension is the dialog's business and is written. The result – `Saved` (or `Shared`) with the path in its tooltip, or `Not saved` with the reason – stays next to the button for 12 s.

**Where the files are:** when recording starts the log at the bottom of the window says `Recording started, files in <folder>`; when it stops, `Recording stopped, files in <folder>, from 2026-12-10 11:52:04 to 11:55:36` (local time; the end carries its date only if it is another day). The recording panel above the log shows `Recording since …` with the list of the open files while recording – the **−** / **+** button on the right of that row folds the list (`csv_list_open` in `WabbitApp`, shown at the start, kept for the session) – and, after the stop, `Recording stopped, from … to …` with `Files in <folder>` (no list, no button) until the next recording starts. **Stop:** the passive tables end at once; the files stay open for checks that are still running – at most 10 s (`CLOSE_WAIT`) – so the series started by the roam just tested is complete; pressing Record again meanwhile closes the old recording at once; a check that is still running writes only into the recording it started in, so the rows it has left when Record is pressed again within those 10 s are dropped instead of landing in the new files under the run and association numbers of the old ones (`append_row_in`; a check that started with recording off writes into whichever recording is open). A failed write is shown in the panel with the table's name and cleared by the next good write of that table (and at the start of a recording).

**Reference:** [`docs/CSV.md`](CSV.md) describes every column – unit, meaning, when it is empty, what differs per platform – and how the tables are joined: `session` + `assoc` identify an association across all tables, `session` + `run` a check across `roaming`, `active_probes` and `active_dns`, and `(session, run, tick)` an HTTP try with the DNS tries of the same second, because `assoc`, `run`, `probe_id` and `check_id` restart at 1 with every start (`probe_id`/`check_id` belong to a whole series of tries). **The reference is written to be read on its own:** [`README.md`](../README.md) tells a user to hand it, together with the files of one recording, to an LLM for analysis – so every change to the tables or their meaning is made in `docs/CSV.md` in the same change, and the page must stay understandable without any other document.

**Spreadsheet safety:** a cell a spreadsheet would run as a formula – text starting with `=`, `+`, `-`, `@`, tab or CR that is not a plain number – gets a leading `'` (an SSID is chosen by whoever runs the access point). Numbers, also negative ones, are written as they are.

**All platforms:** `core::sink`. Desktop default: Linux `wifi-wabbit-logs/` next to the executable – but `$XDG_DATA_HOME/wifi-wabbit/logs` (default `~/.local/share/wifi-wabbit/logs`) when the program runs from below `/usr`, i.e. from a package; Windows `%LOCALAPPDATA%\wifi-wabbit\logs` (an installed program may not write into Program Files), unless a file `portable.txt` lies next to the program – the zip contains one, the installer does not – then `wifi-wabbit-logs/` next to it as on Linux; overridable on both via `WIFI_WABBIT_LOG_DIR`. **Permissions:** where the folder is the program's own in the user's data folder (not `WIFI_WABBIT_LOG_DIR`, not next to the program – those may be shared on purpose), the desktop app calls `core::sink::set_private(true)` before the monitor starts, and on Unix `CsvSink` then creates the log folder (when it has to), every recording folder with the mode `700` and every file with `600`; without it the umask decides (usually `755`/`644`). Folders and files that exist are not changed. Windows and Android do not need it (a user's `%LOCALAPPDATA%` and the app folder are private by themselves). Android: `<app>/files/wifi-wabbit-logs` in the app's folder on the shared storage (`AndroidApp::external_data_path`, i.e. `Android/data/wifiwabbit.app/files/…`), no permission; a computer reaches it over USB or `adb pull`, and it is deleted with the app. Without shared storage the app-private directory (`internal_data_path`) is the fallback.

#### G2 · Rotation & retention

**What:** Size-based rotation (default 10 MB/file), age-based deletion and a **total cap**.

**Retention:** With 500 ms recording roughly 30 MB/day accumulate (≈33 MB with the packet columns) – 24 months of that would be ≈ 20 GB: unwieldy on desktop, unsuitable for smartphones; moreover "BSSID + timestamp" on Android is effectively a location trail. Defaults: **90 days** and **2 GB total** (oldest first; open files are never deleted; only the program's own files in its recording folders count, see *One folder per recording*), applied **when a recording starts and every time a new file is opened** (`CsvSink::maintain`, so a recording that runs for weeks keeps to the limits; the log says `Deleted N old CSV file(s)`). At 500 ms the 2 GB, not the 90 days, is what decides: about 60–65 days. Both configurable (UI setting open).

**All platforms:** `core::sink`.

---

### H — UI & compliance

#### H1 · Clear passive/active separation in the UI

**What:** The passive timeline and the active online check are separated visually and structurally. Blue = passive, orange = active; **plus a text badge** ("PASSIVE", "ACTIVE"), so the separation does not depend on color alone.

**Why:** Otherwise the tool suggests a passivity it does not have.

**All platforms:** identical, one code base (`wifi-wabbit-ui`). The online-check card keeps its badge – and the same neutral frame as the other cards – at every column count.

#### H2 · Capability display

**What:** Per BSSID, k/v/r chips with four states (1.6) and a tooltip ("direct IE evaluation", "INFERENCE" or "not measurable on this platform/with this data"). The colour follows the state: **green** = offered (read from the IEs), **red** = IEs read, not offered, **grey** = not measurable (and the "not a measurement" inference states: amber when probably used, grey when probably not). Grey chips carry a question mark (`k?`); a dotted underline says that there is a tooltip. Every tooltip starts with one or two sentences on what the feature does (k: neighbour lists and beacon reports; v: the AP steers a client to another AP; r: keys for the next AP are prepared, so a roam takes milliseconds), then the state, then the bits the chip was decided on (k: Neighbor Report and Beacon Report; v: BSS Transition and WNM sleep; r: over the DS, mobility domain, and a note when the mobility domain is announced but the RSN offers no FT key management). The column head explains the colours. Client capability (E3) separately.

**Why:** Makes the diagnosis actionable without mixing measurement and conjecture.

#### H3 · Android compliance

**What:** No hidden-API use/reflection, no circumvention of scan-throttling limits, official permission declaration, JNI only for calls to public APIs: reads, and the two calls of the zip export (`MediaStore.Downloads` insert, share sheet).

**Why:** Play policy "Device and Network Abuse".

**Permissions (revised):** `ACCESS_WIFI_STATE`, `CHANGE_WIFI_STATE` (for `startScan()`, the "Scan now!" button; a normal permission, granted at install), `ACCESS_NETWORK_STATE`, `INTERNET` (online check), `ACCESS_FINE_LOCATION` and `NEARBY_WIFI_DEVICES`. According to the Android documentation, `ACCESS_FINE_LOCATION` remains required for `getScanResults()`/`startScan()` even from Android 13. **The flag `usesPermissionFlags="neverForLocation"` is an assurance never to derive location from Wi-Fi data** — for a tool that displays and logs BSSIDs this does not readily hold (the previous version set it across the board). Clarify before a Play release; until then, do not set it.

**Runtime permission (implemented):** `ACCESS_FINE_LOCATION` is requested at start through `Activity.requestPermissions`; `NEARBY_WIFI_DEVICES` stays declared in the manifest but is not requested at runtime. Without the grant, SSID/BSSID/scan list are reported as "permission denied" with the reason (permission or location switch) and the way to fix it.

**Which Java object the JNI calls use:** every call runs with the application `Context` (`ndk-context`; a global reference that lives as long as the process). Only the permission dialog and the share sheet need the `Activity`; it is registered at start and forgotten when the UI loop ends, after which those two calls fail with an error. The activity can be destroyed while the process lives on (a change of language or font size recreates it), and the polling threads keep running then; with the application context they never hold a reference that is about to be deleted.

**Open:** Long-term/walk-around recording in the background requires a foreground service on Android (background limits); type and permissions to be checked.

#### H4 · Portability and size *(new)*

**What:** Desktop: a single executable, no installation, no mandatory configuration (like NetHawk, also runnable from a USB stick). NetHawk's 1 MB goal is **not** reached with egui; a few MB is realistic. Release profile: `opt-level="s"`, LTO, `strip`, `panic="abort"`, renderer `glow` instead of `wgpu`. Measured (Linux x86_64, release): **about 5.9 MB**.

#### H5 · Readability on any screen *(new)*

**What:** Everything stays readable and everything stays reachable — on a 4K monitor as well as on a 320-point phone or a landscape phone. The UI does this with one continuous layout, not with modes:

- **Type scale:** the whole scale is replaced (small 13.5, body 15, monospace 14.5, heading 20 pt; egui's defaults of 9 pt for small text were the cause of unreadable table headers). Nothing in the UI is set below 13.5 pt; table headers and the counters card use the same sizes as the rest.
- **Columns by width:** 1, 2 or 3 columns, one per 380 points. No card is ever hidden or moved behind a tab; at one column the page is a single scrolling list with a jump bar (`Live · Roaming · Scan · Active`, then the Log button) that scrolls to the section. The column count follows the width the page has, which is less than the window while the log panel is open.
- **Cards adapt to their own width,** not to the window: key/value tables switch to stacked rows (key above value), the AP table becomes a compact list, the counters grid reduces its columns. A narrow column in a wide window is therefore as readable as a phone.
- **Short windows** (< 480 points high, e.g. a landscape phone): the header scrolls with the page, so content gets the full height.
- **The log is the one thing that is not on the page.** The **Log** button – first item of the title row, last item of the jump bar – opens it; it is closed at every start. **From 960 points of window width** (a third of that, 320, is about the least a log line needs) it is a panel on the left under the title row: at least a third of the window, at most two thirds, resizable, and the page keeps the rest and reflows (`columns_for` gets the remaining width; 3 columns can become 2 or 1, and the jump bar then sits under the page only). **Below 960 points** (phones, tablets in portrait, narrow windows, large text sizes) it is a pane of its own that replaces the page; the title row stays pinned, and a section button of the jump bar closes it and scrolls. Both have their own **Close** button, because the title row can scroll away in short windows. **Esc** and Android's **Back** (winit reports it as `NamedKey::BrowserBack`, egui-winit as `Key::BrowserBack`) close it; Esc is left to a focused text field and to an open pop-up (the adapter list) first, and nothing is consumed while the log is closed – Back then does what it did before. If the window changes size while the log is open it switches between panel and pane, still open. **Unseen lines:** the button counts the warnings and errors newer than the newest line seen while the log was open (amber for warnings, red when an error is among them) and is red for a CSV write error (`csv_error`, which was visible only in the log before). The state is not stored: closed, width reset at every start. The Back handling has not been tried on a phone.
- **About (`ui::about`).** The **About** button is the top right corner of the title row: the row is laid out from the right edge (the button first), and the rest of it wraps in the width that is left (a wrapping row of one row's height to start with, as `horizontal_wrapped` makes it). The page shows the build (`VERSION_ID` in full on every platform – the Android header shows only the plain version), the platform (`std::env::consts`), what the measurements come from (`UiState.source_label`), the credit to NetHawk, and the license with the copyright line taken from `LICENSE`; a second page lists the licenses of the Rust crates, one row per line of `docs/THIRD-PARTY-LICENSES.md` with only the rows in view drawn (`ScrollArea::show_rows`; it counts the rows with the spacing it is given, so the list has none). Both texts are compiled in (`include_str!` of `LICENSE` and the generated file, about 330 KB in each binary), so the notices go with a binary that has no files beside it – the APK. **Where it is shown** follows the platform (`About::new(cfg!(target_os = "android"))`): on the desktop a window of its own – a second viewport (`show_viewport_immediate`, 520 × 640 points, at least 300 × 240, the icon of the main window through `WabbitApp::with_window_icon`), so the main window stays usable; the button opens it or brings it to the front, the window's own close button, **Close** and Esc (in that window) close it, and Esc first leaves the license list. On Android a screen that replaces the page, as the log does below 960 points: the button toggles it, **Close** and Back close it (`close_pane_on_key`, the same keys rule as for the log, `closes_pane`; Back first leaves the license list), and the Log button and the section buttons of the jump bar leave it; it and the log are never open together. It opens at the page, not at the list. The addresses are shown as text with a **Copy** button: this build has no `links` feature of eframe, so egui opens no URL. The screen variant was looked at on the desktop with the switch forced on (virtual display, 360 × 740 and 740 × 360 points, Esc, Log, section buttons); it has not been tried on a phone.
- **Text size is the escape hatch:** `A-` / `%` / `A+` in the header (and Ctrl +/-/0 on desktop) zoom everything in 10 % steps; the layout reflows into fewer columns instead of shrinking or clipping. Header items and badges wrap as whole widgets and are never cut off at the window edge.

**Graph sections and line graphs (`ui::graphs`):** every graph of the connection card sits in a collapsible **section** – a triangle and a title (the title has the explaining tooltip); clicking the triangle, the title or the values toggles it. A section shows the latest values behind its title, **open or closed**, in the colours of their lines (`-61 dBm · fair`, `Down 4.2 · Up 0.8 Mbit/s`), so the numbers are there while the graph is shown and a closed one still reads as a gauge; only the signal graph starts open, the data-rate, errors and TCP graphs start closed. The open/closed state is egui's memory: it lasts while the program runs (the program has no settings file). All graphs except the RSSI graph are drawn by one function, `graphs::line_graph`, from a list of `Line`s (id, label, colour, axis, points with gaps) and the specs of up to two axes. Both axes start at 0, have four intervals and scale themselves to the highest value of the lines that are shown (`graphs::axis_step`: the smallest 1 · 2 · 5 × 10ⁿ step that reaches the maximum, but not below a floor per axis), so the grid is shared and every label is a round number. Lines on the left axis are solid, on the right axis thin and dashed. A line is broken at a tick without a value and at a gap of more than three typical intervals (`graphs::runs`), and a run of one point is a dot. **Legend:** the header row of a graph names the units over their axes and lists every line that has data; **the entry itself is the toggle** (no extra buttons): a click hides or shows the line, a hidden entry stays, greyed and struck through, and the axes rescale to what is shown; with no room the entries wrap into more rows; if everything is hidden the plot says so. Hovering the plot shows the value of every shown line at the tick under the cursor, then the explanation. Tests: axis texts, empty cases, hidden lines, wrapped legend, gaps and legend/section **clicks** (headless egui input).

**TCP graph:** a fourth section, closed at the start. **Round-trip time** in ms on the left axis (solid, floor 5 ms), **retransmissions** in % on the right axis (dashed, floor 0.5 %), from the `PerformanceSample` the platform gives every tick – the same values as the `tcp_*` columns of `link` and the counters card, so the notes of C4 apply (the RTT includes the path to the peer; the percentage appears with at least 20 segments in the 10 s window; Linux without privileges, Windows as administrator or with the helper, Android never). The monitor keeps `UiState.tcp_history` (`monitor::TcpSample`) with **every** tick, also those without a value, so an idle stretch ends the line instead of being bridged. Where nothing can be measured the plot shows the platform's own note (`PerformanceSample.tcp_note`, wrapped); measurable but idle it says "no TCP traffic in this window". The values refresh about once a second, so neighbouring ticks can repeat one. `graphs::tcp_graph`.

**Errors graph:** a third section, closed at the start. Per second over the same 120 s: **retries** on the left axis (solid), **beacon loss, errors and drops** on the right axis (dashed; errors and drops are receive and transmit together, and only a pair of counters counts). The monitor keeps `UiState.fault_history` (`monitor::FaultRate`, `FaultWindow`, `fault_rates_between`): every point is the difference between the newest reading and the newest one that is at least **one second** older (in the first second: the oldest there is), divided by the time between them – so a single event shows as 1 per second on two neighbouring points, not as 2 per second on one 500 ms tick, and a driver that refreshes its counters only once a second gives a steady line, not 0, 2n, 0, 2n. A counter that went back anywhere inside that second – the Linux station counters restart at every association, an interface was re-created – gives **no value for that tick** (a gap in the line), never a false 0, even if it has climbed above the old reading again. Where the platform has no retry counter (Windows) the other lines share the left axis; with none of the counters (Android) the graph says "not measurable". Floors: 1 event per second per axis. The values are the counters of the `link` table, differenced per second. `graphs::fault_graph`.

**Data-rate graph:** under the RSSI graph, same 120 s window and time axis. Left axis Mbit/s – *Down* (rx, blue = `PASSIVE`) and *Up* (tx, pink = `RATE_UP`) as solid lines (floor 0.5 Mbit/s); right axis packets per second – *Down pkts* and *Up pkts* in the same two colours, dashed (floor 10 packets/s). Without a packet counter the right axis and its entries are not drawn; without byte counters the graph says "not measurable". `graphs::rate_graph`; the look has not been checked on a screen. The packet counters are also in the CSV (`link.rx_packets`, `tx_packets`).

**RSSI graph:** y-axis in dBm with the quality thresholds at -60 and -70 dBm (green / yellow / red zones), a time axis ("2 min ago … now") backed by real timestamps (120 s window), and the current value as a label at the line's end. The row label has a tooltip explaining RSSI (units, direction of the scale, rule of thumb, what RSSI does not include). The connection card has no *Signal* row of its own: the level and its rating, in the same color (`-47 dBm · good`), stand behind the heading of this graph, so it is shown once. There is no percentage and no bar: the percentage is the driver's own scale (Linux/Android: 2 × (dBm + 100), 100 % from −50 dBm; Windows: `wlanSignalQuality`) and tells nothing the dBm value does not; it stays in the CSV (`signal_pct`).

**Why:** A diagnosis tool is used standing next to an access point with a phone as often as at a desk; a layout that drops panels or shrinks text below readability there is useless.

**Tested:** `ui` unit tests (column count follows width; every card appears exactly once in every layout; every jump target exists) and screenshots as listed in 6. Not tested: real touch devices, system font-size settings on Android, high-DPI scaling on Windows.

---

## 3. Known gaps (explicit)

These points are **not** (or not reliably) achievable with public APIs and are shown in the UI as "not measurable":

| Gap | Platform | Reason |
|---|---|---|
| Interface error counters | Android | `TrafficStats` is app-/device-wide; no interface access |
| TCP RTT / retransmits | Android | No public access to `tcp_info` |
| 802.11k/v/r from beacon IEs | Android **< API 30** or empty IE list | possible from API 30 via `ScanResult.getInformationElements()` (**correction**) |
| Client capability 802.11k/v/r | Android | `WifiInfo` incomplete; `is80211mcResponder` ≠ k/v/r |
| Disconnect reason codes | Android | Android gives apps none (`onLost` without reason; `EXTRA_SUPPLICANT_ERROR` deprecated); disconnects are detected by polling and carry no reason |
| Roam duration, push events | Android | no Java code ⇒ no `NetworkCallback`/`BroadcastReceiver`; events come from 250 ms polling, so durations stay empty and changes inside one interval collapse |
| Wi-Fi name, BSSID, scan list | Android without precise-location permission or with the location switch off | Android substitutes placeholders / refuses; the UI names the missing piece |
| Wi-Fi name, BSSID, scan list, link rates, standard | Windows 11 (24H2 and later) with location access off | Windows refuses these calls (`ERROR_ACCESS_DENIED`); signal, channel, addresses, counters and checks work; the UI says why and offers **Try again** |
| Lease times, MAC, WPAD | Android | not exposed to apps (DHCP server and lease *length* are, see A3) |
| Throughput | Android | all non-cellular traffic of the device (total minus mobile), not per interface |
| 802.11k use inference | all | NR requests are not passively observable from the client |
| 802.11v use inference (portable) | Windows, Android | BTM requests visible only in Linux supplicant debug logs |
| Retries / beacon loss | Windows | no counters in the Windows API; stays "not measurable" |
| TCP RTT / retransmits | Windows without administrator rights and without the helper | `GetPerTcpConnectionEStats` is for administrators only; the card says so and offers "Enable TCP statistics …" |
| DHCP server, lease, WPAD | Windows | server and lease from `GetAdaptersInfo` (IPv4 only); DHCP option 252 (WPAD) is not readable passively |
| Adapter kind (internal/USB) | Windows | only a heuristic ("USB" in the adapter description); otherwise "unknown" |
| Roam duration (incl. 4-way handshake) | Linux (until `wpa_supplicant` integration) | Kernel events end before the handshake; duration stays empty instead of misleading |
| DHCP server, option 252 | Linux | read from systemd-networkd, NetworkManager (`nmcli`), `dhcpcd -U`, ISC dhclient; `udhcpc`, static configuration and unreadable files stay "not measurable". Lease *expiry* and *obtained* come from the kernel address lifetime and need no client |
| Application-specific proxies; DNS-based WPAD | Linux | proxy is read from environment, GNOME and KDE settings only; browser-internal settings are not visible; DNS-based WPAD discovery is not checked |
| HTTPS check | all | certificates are checked against the roots built into the program (not the system store), without revocation; a private CA is a `tls_error` (orange). TLS 1.2/1.3 only, HTTP/1.1, no client certificate, no proxy |

For the Android gaps: **behavioral inference (E2)** serves as a documented substitute, clearly labeled as inference — not as measurement.

---

## 4. Roadmap

Done: 1 (refactor `core`), 4 (correlator + sink), 5 (desktop UI), 2 (Linux backend, without hardware test), 3 (Windows backend, never run on Windows), 7 (Android backend, never run on a device).

1. ~~**Refactor `core`:** traits, `DiagEvent`, `LinkStats`, `PerformanceSample`, `NetworkCapabilities`, `ProbeOutcome`.~~ ✔
2. **Linux first (backend):** ~~`nl80211` EventSource (SoftMAC *and* FullMAC events, CQM), `/sys` stats, `GET_STATION` counters, `GET_SCAN` + `ie_parser`~~ ✔ (without hardware test). Open: hardware check, `wpa_supplicant` control socket (roam duration including handshake). `sock_diag` (TCP RTT/retransmits) ✔ (without a test on real Wi-Fi; the passive DNS latency was removed). DHCP lease ✔ (systemd-networkd, NetworkManager, dhclient; no test on real installations).
3. ~~**Windows (backend):** WLAN notifications, `GetIfEntry2`, `WlanGetNetworkBssList` + shared IE parser, `GetPerTcpConnectionEStats` (admin).~~ ✔ (type-checked and unit-tested on synthetic data; **first run on Windows open**, see "First Windows check" in A1). Open: `Microsoft-Windows-Dhcp-Client` events, WLAN-AutoConfig log as a second source, adapter kind from `MIB_IF_ROW2`.
4. ~~**Correlator + sink:** windowing, baseline, CSV rotation.~~ ✔ (further anomaly metrics open)
5. ~~**UI:** responsive layout, capability chips, anomaly view.~~ ✔ (against simulation)
6. **Real `ActiveProbe`:** Linux ✔ (HTTP, adapter binding). Windows ✔ (`IP_UNICAST_IF`, untested on Windows). Android ✔ (`android_setsocknetwork`, untested on a device). HTTPS ✔ (rustls; the Windows and Android builds not yet built before the CI).
7. ~~**Android backend (JNI):** `ScanResult.getInformationElements()` (E1), `WifiInfo`, `LinkProperties`, `TrafficStats`.~~ ✔ (type-checked and unit-tested on synthetic values; **first run on a device open**, see "First Android check" in A1). Open: push events and roam durations through a small Java helper (receiver/callback compiled to DEX and loaded at runtime), the inference heuristic (E2), APK build and device test.
8. **Compliance review:** manifest (H3), foreground service, no hidden APIs.
9. **UI localization:** the UI is English only and its strings are hard-coded; move UI texts, log messages and finding texts to a translation layer to add further languages (e.g. German).

---

## 5. Notes on getting started with the implementation

The order of the roadmap is not arbitrary. Three entry points were particularly productive:

1. **`core::ie_parser` first** (done, tested). The parser is platform-neutral and shared by Windows, Linux **and** Android (API 30+). Once built cleanly, E1 comes almost for free — the only difference remains how the raw IE bytes are obtained. A bug here propagates to all platforms (see the bit 17/22 correction in E1); the parser therefore has tests with counter-cases (bit 22 ≠ 11v, MDE without FT AKM, truncated IEs).

2. **Linux `EventSource` as the reference implementation.** Netlink delivers roam, disconnect and reason code at a quality Windows and Android do not match. Whoever designs the `DiagEvent` schema against the richest source is left with only the mapping problem on the poorer platforms. Note: depending on the driver type, different nl80211 events arrive (A1).

3. **Test the `Correlator` early with dummy events** (done). `backend-sim` feeds the same trait contract with a roaming scenario (including a black-hole AP, outlier roams, disconnects) and an Android profile that delivers gaps. This allows window width, thresholds and the "not measurable" presentation to be checked without hardware; **the thresholds are not yet calibrated on real data.**

---

## 6. Building, running, checking

```bash
# Tests: core (IE parser, correlator, sink, HTTP probe), backend-linux, backend-windows and backend-android (pure layers)
cargo test -p wifi-wabbit-core -p wifi-wabbit-backend-linux -p wifi-wabbit-backend-windows -p wifi-wabbit-backend-android

# Parsers of other parties' bytes (`crates/core/tests/parser_input.rs`, `crates/backend-linux/tests/parser_input.rs`):
# generated input, fixed seed, no panic; the default is 20 000 inputs per parser, a longer run with another sequence:
WABBIT_FUZZ_N=2000000 WABBIT_FUZZ_SEED=7 cargo test -p wifi-wabbit-core -p wifi-wabbit-backend-linux --test parser_input

# Start the desktop app: Linux = nl80211 backend, Windows = Native Wifi backend, otherwise simulation
cargo run -p wifi-wabbit
cargo run -p wifi-wabbit -- --sim                # simulation (desktop profile)
cargo run -p wifi-wabbit -- --android-profile    # simulation with Android gaps ("not measurable")
cargo run -p wifi-wabbit -- --sim --size 400x800 # initial window size in points (layout checks)

# Release (small)
cargo build --release -p wifi-wabbit

# Windows installer (NSIS 3; runs on Linux and Windows): needs wifi-wabbit.exe, README.md, CSV.md, LICENSE.txt,
# THIRD-PARTY-LICENSES.md in one folder
makensis -DVERSION=0.9.0 -DSTAGE=<folder> installer/wifi-wabbit.nsi

# What CI enforces (6.2): formatting, Clippy without warnings, Cargo.lock current, no known vulnerability in it
# (scripts/cargo-audit.sh, needs the network), version/docs consistency, third-party licence file current
cargo fmt --all --check
cargo clippy --workspace --exclude wifi-wabbit-android --all-targets -- -D warnings
scripts/sanity.sh

# Type check for the other targets (without linker). `ring` (TLS) compiles C and assembler in its build
# script, so every target needs its C compiler: mingw-w64 gcc for windows-gnu, the NDK's clang for Android
# (the three variables are listed under "Building the APK" in 6.1)
cargo check -p wifi-wabbit --target x86_64-pc-windows-gnu
cargo clippy -p wifi-wabbit-backend-windows --target x86_64-pc-windows-gnu --all-targets
cargo check -p wifi-wabbit-android --target aarch64-linux-android
cargo clippy -p wifi-wabbit-backend-android --target aarch64-linux-android --all-targets
```

Linux runtime dependencies: X11 or Wayland plus OpenGL (Mesa is enough). Android APK: the metadata (`[package.metadata.android]`) is in `apps/android/Cargo.toml`; see 6.1. An APK build has **not** been tested.

### 6.1 Development with RustRover on Manjaro (incl. APK)

**Packages (official repositories):**

```bash
sudo pacman -S --needed base-devel git rustup jdk17-openjdk android-tools iw \
     libxkbcommon wayland libx11 libxcursor libxrandr libxi mesa libglvnd
rustup default stable
cargo install cargo-apk2
```

* `rustup` – RustRover uses the rustup toolchain; `rust-toolchain.toml` in the project fetches the Android targets (`aarch64-linux-android`, `x86_64-linux-android`) automatically on first use. This only takes effect in this project folder.
* `jdk17-openjdk` – `sdkmanager` and `keytool` (signing). With several JDKs, the script picks `java-17-openjdk` if `JAVA_HOME` is not set.
* `android-tools` – `adb` for `run` on a USB device.
* `iw` – only for the hardware check of the Linux backend (A1).
* `libxkbcommon … libglvnd` – runtime libraries of the egui interface; usually already present on a Manjaro desktop.

**AUR:** `yay -S android-sdk-cmdline-tools-latest` (provides `sdkmanager`). RustRover itself: JetBrains Toolbox or the AUR package `rustrover`.

**Setting up the Android SDK:** `scripts/build-apk.sh setup` installs into `~/Android/Sdk` (no root needed): `platform-tools`, `platforms;android-35`, `build-tools;35.0.0`, `ndk;27.3.13750724`. `sdkmanager` asks for the Android SDK licenses itself — the confirmation stays with you. `scripts/build-apk.sh doctor` shows at any time what is missing.

**C compiler for `cargo check` / `clippy` on the Android target:** `cargo-apk2` points the C compiler at the NDK by itself, a plain `cargo` call does not, and `ring`'s build script needs one even when nothing is linked. Set it once per shell (`ANDROID_NDK_ROOT` as found by `scripts/build-apk.sh doctor`): `ndk=$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin; export CC_aarch64_linux_android=$ndk/clang CFLAGS_aarch64_linux_android=--target=aarch64-linux-android26 AR_aarch64_linux_android=$ndk/llvm-ar` (26 = `min_sdk_version`). The CI job *Tests – Android* does exactly this.

**Building the APK:** `scripts/build-apk.sh debug` (debug signature `~/.android/debug.keystore`, generated if needed) or `release` (your own keystore, command in the script header; **never commit the keystore** — `.gitignore` excludes `*.jks`, `*.keystore`, `*.apk`). `run` installs onto a device connected via USB debugging and starts the app. The APK is located under `target/<profile>/apk/`.

**Tool choice:** According to its docs.rs page, `cargo-apk` (rust-mobile) is marked deprecated in favor of `xbuild` (last version 0.10.0, 2023); `cargo-apk2` is a further-developed fork whose metadata (`[package.metadata.android]`) differs in one point that matters: the activity is an array table (`[[package.metadata.android.application.activity]]`) and there is **no default activity**, so the launcher entry (`NativeActivity`, library name, `MAIN`/`LAUNCHER` filter) is declared in `apps/android/Cargo.toml`. It is a **third-party tool** — review it before using it in a corporate environment. The alternative `xbuild` has not been tried.

**RustRover:** Open the `wifi-wabbit` folder, import the Cargo workspace. The shared run configurations are in `.run/` (desktop real/simulation/Android profile, tests, clippy, Android doctor/setup/debug/run/release). The Android configurations are shell-script configurations and run in the terminal tab. When started from the start menu, RustRover does **not** inherit the variables from `~/.bashrc`; the script therefore detects `ANDROID_HOME`, `JAVA_HOME` and `ANDROID_NDK_ROOT` itself (overridable).

**Verification status:** Only the script logic (`doctor` against empty and mocked-up SDK folders, NDK selection) and the metadata have been tested: `cargo-apk2` 1.5.0 parses `apps/android/Cargo.toml` (against a mocked-up SDK/NDK, up to the first SDK tool, `aapt2`), and the `AndroidManifest.xml` it generates from it was rendered with the `ndk-build2` library (launcher activity, library name, permissions, SDK levels). `cargo-apk2` does not accept the file at all with `[[package.metadata.android]]` as an array or the activity as a single table (`sanity.sh` checks the form). **Not** tested: `setup`, a real APK build, installation on a device, and loading the `.run` files in RustRover.

### 6.2 Continuous integration (GitHub Actions)

`.github/workflows/ci.yml` starts **only when a release tag is pushed**: `vA.B.C` (a release, `v0.9.0`) or `vA.B.C-preN` / `vA.B.C-rcN` (a pre-release of A.B.C, `v0.9.0-pre1`, `v0.9.0-rc1`); not for a branch push, a pull request, a manual start or any other tag. It then runs everything, stage by stage, and makes the release – for a pre-release one that GitHub marks as *Pre-release* – when every job is green. Ordinary pushes are checked locally by the pre-push hook (6.5), not by CI. Every run is titled `Release <tag>` (`run-name` in the workflow; without it the Actions list shows only the workflow name `CI`). **`sanity` is not split any further:** nothing in it compiles – toolchain install, a shell script, `cargo fmt`, `cargo update --locked`, shellcheck, `desktop-file-validate`, actionlint take well under a minute together. The checks that do need a compiler (Clippy, tests, the library check of the packages) would have to build all dependencies first; they stay in the big jobs.

```
stage 1     stage 2 (parallel)   stage 3 (parallel, after ALL of 2)   stage 4 (parallel, after ALL of 3)   stage 5
sanity ──►  test-linux           build-linux                        installer-windows                    release
            test-windows         build-windows                      package-deb                          (after ALL of 4)
            test-android         build-android                      package-arch
                                                                    sign-android
```

Each stage starts only when the one before is completely green; inside a stage the jobs run side by side, each on its own runner. A red check therefore never costs the expensive stages; installer and packages are only made when **all three** builds succeeded (the APK included, although the installer itself only needs the Windows zip), and the release only when installer and packages exist as well. The release key is used in stage 4 only, so a red build or test never touches it.

* **sanity** – `scripts/sanity.sh`: the workspace version (`[workspace.package]` in `Cargo.toml`, the one source) must be the one in the status heading of `docs/ARCHITECTURE.md` and the changelog heading (`## <version>`) of `docs/CHANGELOG.md`; every crate takes it; on a tag build the tag must be `v<version>`, `v<version>-preN` or `v<version>-rcN` (`scripts/release-tag.sh`); **the version may never be lower than the newest existing release tag** (and a new tag must be newer than all others); the pre-releases of one version are ordered `pre1 < pre2 < … < rc1 < rc2 < …` and a new one must be newer than every existing one, and a pre-release of a version that is already released is refused (the `-preN`/`-rcN` tags are left out of the comparison of release tags); the manifest of the Android app has the two lines that the pre-release build renames; major/minor/patch at most 254 (Android packs them into its `versionCode`); shell scripts and the git hook have LF line endings and are executable in git; no keystores/APKs in the repository. **Packaging files:** `pkgver` in `packaging/arch/PKGBUILD` equals the version, its `depends` are exactly the Arch column of `packaging/runtime-libs.tsv`, the table is well formed, the desktop entry's `Icon`/`Exec` match the files, and these files have LF endings. **`unsafe` fence:** see 6.7. **Icons and Android metadata:** the master SVG and the generated files the builds use exist (`assets/icon`), `apps/android/Cargo.toml` points `resources` to the Android icon folder and sets the application icon, and its `cargo-apk2` format is right (`[package.metadata.android]` a plain table, the activity an array table with a launcher intent filter). Then `cargo update --workspace --locked` (Cargo.lock is current), `scripts/cargo-audit.sh` (`Cargo.lock` against the RustSec advisory database: a known vulnerability fails the job, notices such as "unmaintained" or "yanked" are only printed; it runs the prebuilt `cargo-audit` of the RustSec project, a fixed version whose archive is compared with a SHA-256 kept in the script, so nothing is compiled and a changed download is not run), `scripts/third-party-licenses.py --check` (`docs/THIRD-PARTY-LICENSES.md` is what `Cargo.lock` calls for, see *Licence* in 6.4), `cargo fmt --check`, `shellcheck` (scripts and PKGBUILD), `desktop-file-validate`, `actionlint`. The other places that carry the version have no second copy: Android's `versionName`/`versionCode` come from Cargo (cargo-apk2) and are compared with the version on the finished APK; the Windows installer and the `.deb` get the version from the build. The `sanity` job passes three values on: `version` (the one of `Cargo.toml`), `release` (the tag without its `v`: `0.9.0`, `0.9.0-rc1`) and `prerelease` (`true` for `-preN` and `-rcN`); **every file name carries the release**, the numbers-only version is used where only numbers are allowed (file version of the installer, Android `versionName`/`versionCode`).
* **tests** – per variant Clippy with `-D warnings`, then the tests. *Linux*: core, UI, simulation, Linux backend, desktop app (log-folder rules). *Windows*: core and Windows backend, **natively on `windows-latest`** – the first real compile of the `cfg(windows)` code. *Android*: Clippy for `aarch64-linux-android` (the job sets up the NDK's C compiler for `ring`'s build script; nothing is linked) and the host tests of the Android backend. UI and simulation are platform-neutral and tested once, on Linux.
* **builds** – release profile (`WABBIT_RELEASE=<release>` in the environment: the program learns its pre-release label from it and names a final release by its bare version, without the commit, see *Build names* below), the three variants side by side, **only when all tests are green**: Linux x86_64 `.tar.gz` (built on Ubuntu 22.04 for its older glibc, so it runs on more distributions; right after the build `scripts/runtime-libs.sh check` compares the libraries the binary uses with the package dependency table, see 6.4), Windows x86_64 `.zip` (the portable variant, contains `portable.txt`), Android arm64 `.apk` through `scripts/build-apk.sh release` – the same script as locally, with a throw-away key (this job compiles every dependency, so every build script runs there: it holds no secret; **`sign-android`** signs the APK again); **a pre-release is built as its own app**: the script renames `package` to `wifiwabbit.app.pre` and the label to `wifi-wabbit (rc1)` in the manifest for the build (and puts the original back), so it installs *next to* the release instead of being taken for it (`cargo-apk2` derives `versionCode` from `major.minor.patch` only: an rc and the release would be the same version for Android) and keeps its recordings in `Android/data/wifiwabbit.app.pre/`; the CI step checks the app id of the finished APK; SDK/NDK/build-tools versions are read from it. The files stay available as run artifacts for 14 days.
* **package-deb**, **package-arch** – one job per package format, both start when all three builds are green and take the binary out of the Linux tarball (nothing is compiled twice). Details in 6.4.
* **installer-windows** – when all three builds are green, on Ubuntu: `makensis` (Ubuntu package `nsis`) puts the installer together from the zip (`installer/wifi-wabbit.nsi`, 6.3), warnings are errors, and the file list of the result is checked. Nothing has to be installed on the slow Windows runner.
* **sign-android** – the only job that holds the Android release key (the repository secrets, see *Android signing*). It compiles nothing and runs no code of the dependencies: it takes the APK of `build-android` (an intermediate artifact `build-android`, kept one day, not part of the release), signs it with `apksigner` of the Android build tools (the runner image brings them; `sdkmanager` adds a missing version) and checks with `apksigner verify --print-certs` that the throw-away key is gone. `apksigner sign` replaces the signature that is there; the alignment of the APK stays. The result is the artifact `release-android`. Without the secrets the APK is left as it is and named `…-testkey.apk`.
* **release** – the last stage, only when every job before it is green, installer and packages included: creates the GitHub release (with `--prerelease` for `-preN` and `-rcN`, so it is never the *latest* release; a re-run sets the flag again to what the tag says) with the Linux archive, the `.deb`, the Arch package, the Windows zip **and installer**, the APK and `SHA256SUMS` (a re-run updates it). Procedure: add the status heading (`docs/ARCHITECTURE.md`) and the changelog heading (`docs/CHANGELOG.md`), commit with a message that starts with the version (`v0.8.1 …`) – the pre-push check (6.5) then brings `Cargo.toml`, `Cargo.lock` and the PKGBUILD to that version –, `git tag v0.8.1 && git push --tags`; `sanity` refuses a tag that does not match or is older than an existing one. **A pre-release** needs no commit of its own: `Cargo.toml`, the status heading and the changelog heading already say the version it leads up to (`0.9.0`), so any commit of that version can be tagged `v0.9.0-rc1`; the release later gets its tag, `v0.9.0`, on the same or a newer commit. The packages sort below the release: `.deb` version `0.9.0~rc1-1` (file `wifi-wabbit_0.9.0-rc1-1_amd64.deb`), Arch `0.9.0rc1-1`, so installing the release afterwards is an update; the installer shows `0.9.0-rc1` (its file version stays `0.9.0.0`).

**Build names** (`crates/core/build.rs`, `src/build_id.rs`, tested there). `WABBIT_VERSION_ID` (`core::VERSION_ID`) is the one name of a build: the version, the pre-release label and the short commit – `0.9.0-rc1+a1b2c3d` – except for **a final release** (CI builds it with `WABBIT_RELEASE=0.9.0`), which is its bare version, `0.9.0`. A build from source is never final: `0.9.0+a1b2c3d`, or `0.9.0` where no commit is known (its commit comes from `WABBIT_COMMIT`, `GITHUB_SHA` or `git rev-parse HEAD`). The same string is in the title bar of the desktop window (`wifi-wabbit 0.9.0`), in the small `v…` label of the header, in the first line of the log and in the `version` of the CSV table `sessions`. The exception is the phone: there the header label is the plain `v0.9.0`, because it is the only place the version is shown (the app has no title bar) and has no room for more; the full name is the first line of the log. A `WABBIT_RELEASE` of another version than `Cargo.toml` is ignored (with a build warning). To try again after a fix, delete the tag (`git push --delete origin v0.9.0`, `git tag -d v0.9.0`) and set it on the new commit; "Re-run failed jobs" in the Actions tab repeats a run on the old commit.

**Where the time goes:** the cheap checks fail first, and a red check or test stops the expensive stages (the Windows runner counts double); inside a stage the jobs run side by side on separate runners, so a stage lasts as long as its slowest job – in total sanity + slowest test + slowest build + slowest of installer/packages, i.e. about the Windows chain. The price of the stages: builds no longer overlap with the tests, so a fully green run takes about as long as the slowest test job longer than with everything in parallel; every job has its own `rust-cache` (written by the tag run; only a later run of the same tag name – a re-run, a re-created tag – finds it, a new tag starts cold); a job installs only the Rust targets it needs (`RUSTUP_TOOLCHAIN` overrides `rust-toolchain.toml`, which would fetch the Android targets everywhere); test builds carry no debug info; `cargo-apk2` is cached.

**Android signing:** set the repository secrets `ANDROID_KEYSTORE_BASE64` (`base64 -w0 wabbit-release.jks`) and `ANDROID_KEYSTORE_PASSWORD` (the key has the same password as the keystore). Only the job `sign-android` reads them. `build-android` always builds with a key that it makes itself, because it compiles all dependencies and so runs every build script of the dependency tree; a malicious release of a crate in `Cargo.lock` could otherwise read the key. Without the secrets (forks, first try) the APK keeps that throw-away key and is named `…-testkey.apk` – fine for trying it, but a phone refuses to update an app that was signed with another key.

**Package maintainer (optional):** the repository variable `PACKAGE_MAINTAINER` (e.g. `Jane Doe <jane@example.org>`) is written into the `.deb` (`Maintainer`, changelog) and the Arch package (`packager`). Without it the placeholder `wifi-wabbit maintainers <noreply@wifi-wabbit.invalid>` is used.

**Not under CI control:** `stable` is not pinned, so a new Rust release can bring new Clippy warnings that turn the `-D warnings` jobs red; then fix the code (or pin `RUSTUP_TOOLCHAIN` in the workflow). The advisory database of `cargo audit` is fetched at every run, so a new advisory can turn `sanity` red without a change in the repository: update the crate (`cargo update -p <crate>`), or, when no fix exists and the code is not affected, list the advisory under `[advisories] ignore` in `.cargo/audit.toml` with the reason. The repository uses the **SHA-256 object format**, and every checkout step is `actions/checkout@v6.1.0` (it has no `object-format` input and needs none) with `persist-credentials: false`: no job fetches or pushes after the checkout (the git commands of the scripts – `git log`, `git tag -l` – read the local repository; `gh release` brings its own token), so the job token is not left in `.git/config` for the steps that follow, the build scripts among them; `Swatinem/rust-cache`, the one action that does not come from GitHub itself, is pinned to a full commit (a tag can be moved; the version stays in a comment); the others are referenced by major version (`actions/upload-artifact@v6`, …). In a private repository the free minutes (Windows counts double) are spent once per tag, nowhere else.

**Verification status:** the workflow passes actionlint and shellcheck; the commands of every job were run locally (Linux jobs and the Linux build completely, the Linux backend tests also as an unprivileged user; Windows and Android jobs as their cross-target equivalents; the generation of the throw-away key; the installer build with NSIS 3.13 and its file list with 7-Zip; the sanity script against a throw-away git repository with all tag/version cases and with deliberately broken packaging files). **Not run on GitHub yet:** everything that only exists on the runners – SDK/NDK set-up with `sdkmanager` (also in *Tests – Android*, where the NDK compiler variables for `ring` come from), the `cargo-apk2` installation, the APK build and its `aapt2` version check, artifact upload, release creation, `apt install nsis` (Ubuntu ships NSIS 3.09, the script was compiled with 3.13) – the native Windows compile and test run, and the two package jobs (6.4). **Also not run:** the job `sign-android` – `apksigner` is not available in the build environment, so its commands were only checked by actionlint and shellcheck; the first tag run shows whether `apksigner sign` replaces the signature of the throw-away key as intended (the job fails if the throw-away certificate is still in the APK, and no release is made).

### 6.3 Windows: installer and portable zip

Two ways to get the program on Windows (both are produced by CI, see 6.2):

* **Installer** `wifi-wabbit-<version>-windows-x86_64-setup.exe` (source: `installer/wifi-wabbit.nsi`, NSIS 3, English and German by the Windows language). A page asks for **all users** (`C:\Program Files\wifi-wabbit`, needs administrator rights, UAC prompt at the start) or **current user** (`%LOCALAPPDATA%\Programs\wifi-wabbit`, no rights needed); the folder can be changed. For all users, a folder that is not below Program Files gets a warning when the folder page is left (`DirLeave`; the answer "No" stays on the page): ordinary users can usually write outside Program Files (the root of `C:\`, for example) and could replace `wifi-wabbit.exe` or `Uninstall.exe`, which an administrator later starts – through the shortcut, the uninstaller or the elevated TCP helper. Installing there anyway is possible; a silent installation shows no page and asks nothing. It installs `wifi-wabbit.exe`, `README.md`, `CSV.md`, `LICENSE.txt` and `THIRD-PARTY-LICENSES.md`, creates a Start menu entry, registers the program under *Apps & features* with an uninstaller, and offers one optional part (off by default): a **desktop shortcut**. Installing again over an older version updates it (close the program first, otherwise Windows reports the locked file). **Uninstalling** removes exactly these files, the shortcuts and the registry entries; it does **not** touch the logs.
* **Silent installation:** `wifi-wabbit-<version>-windows-x86_64-setup.exe /S /AllUsers` (or `/CurrentUser`), optional `/DESKTOP`, `/D=C:\target\folder` (must be the last parameter, no quotes). Silent uninstall: `"<folder>\Uninstall.exe" /S`, or the `QuietUninstallString` in the registry.
* **Zip** `wifi-wabbit-<version>-windows-x86_64.zip`: unpack anywhere and start; **portable** because it contains `portable.txt` – the logs go to `wifi-wabbit-logs` next to the program. Delete the file to log to `%LOCALAPPDATA%\wifi-wabbit\logs` like the installed program.

The release `.exe` is a *window* program (no console box). Errors that used to go to the console – the window cannot be created (typically no OpenGL driver in a virtual machine or remote session), an internal error/panic – are shown in a message box instead. `cargo run` (debug build) keeps the console.

**Not done:** code signing (Windows SmartScreen will warn about an unknown publisher until the installer and program are signed), an MSI package for software-distribution systems (the silent switches above are the stop-gap), a check for a running instance before updating.

**First installer check (recommended, not yet done – the installer was compiled and inspected on Linux only, never started):**
1. Run the installer as a normal user: *current user* is offered, the folder is below `%LOCALAPPDATA%\Programs`, no UAC prompt. Run it as administrator: both choices appear. Does the language follow Windows (German/English)?
2. Start menu entry and (if ticked) desktop shortcut start the program; the finish-page "Start wifi-wabbit" starts it **not elevated** (the installer may be elevated, Explorer does the launch).
3. Log files appear below `%LOCALAPPDATA%\wifi-wabbit\logs`, not next to the program.
4. *Apps & features*: name, version, size, uninstall works; afterwards program folder, shortcuts and registry keys (`HKLM`/`HKCU` `Software\wifi-wabbit`, `…\Uninstall\wifi-wabbit`) are gone, the logs remain.
5. Update: install over the same or an older version in the same mode: the entry stays single, the folder is remembered.
6. Silent: `/S /CurrentUser /DESKTOP` and `/S /AllUsers` from an elevated prompt (the desktop shortcut exists only with `/DESKTOP`).
7. With the debug-less release build: start without OpenGL (e.g. remote session on a machine without a driver) and see the message box instead of a silent exit.


### 6.4 Linux packages: .deb and Arch

Both are produced by CI from the finished Linux binary, **each by its own script and its own job** (`scripts/build-deb.sh` / `package-deb`, `scripts/build-arch.sh` / `package-arch`), so one format can be fixed or re-run without the other. Both attach to the release next to the `.tar.gz`, which remains the way for every other distribution.

| | File | Install |
|---|---|---|
| Debian, Ubuntu, Mint, … | `wifi-wabbit_<release>-1_amd64.deb` | `sudo apt install ./wifi-wabbit_<release>-1_amd64.deb` (apt fetches the dependencies; `dpkg -i` does not) |
| Arch, Manjaro, … | `wifi-wabbit-<release>-1-x86_64.pkg.tar.zst` | `sudo pacman -U wifi-wabbit-<release>-1-x86_64.pkg.tar.zst` (a pre-release: `0.9.0rc1`, without the hyphen) |
| Arch from source | `packaging/arch/PKGBUILD` | `cd packaging/arch && makepkg -si` (builds with cargo; needs the repository checkout). The registered version gets the short commit: `0.9.0+a1b2c3d` (`WABBIT_COMMIT` or `git rev-parse HEAD` of the checkout, as in `crates/core/build.rs`); the package that CI builds from its finished binary (`WABBIT_PREBUILT`) keeps the plain version. It is a second assignment after `pkgver=`, not a `pkgver()` function, because makepkg would rewrite the tracked `pkgver=` line, which `sanity.sh` and `sync-version.sh` read. |

**Locally** (after `cargo build --release -p wifi-wabbit`): `scripts/build-deb.sh` (needs `dpkg-dev`) or, on Arch or in an `archlinux:base-devel` container, `scripts/build-arch.sh`; the result lands in `dist/`. `--verify` also installs and removes the package again (root, network).

Both install `/usr/bin/wifi-wabbit`, the menu entry (`packaging/linux/wifi-wabbit.desktop`, category *Network*), the icons (all `hicolor` PNG sizes and the SVG) and `README.md`, `CSV.md` and `CHANGELOG.md` in the documentation folder (the `.deb` also `copyright` and `changelog.Debian.gz`), and the licences: the `.deb` has `copyright` (the licence text and the holder) and `THIRD-PARTY-LICENSES.md.gz` in the documentation folder, the Arch package `LICENSE` and `THIRD-PARTY-LICENSES.md` in `/usr/share/licenses/wifi-wabbit/`. Nothing else is touched: no service, no setup script. The `.deb` is built on Ubuntu 22.04, so it needs Ubuntu 22.04 / Debian 12 or newer (the exact glibc version is in its `Depends`).

**Dependency tracking – three sources, one table.** The program only *links* against glibc and `libgcc`; the windowing and OpenGL libraries (X11, XCB, xkbcommon, Wayland, EGL, GL) it loads itself with `dlopen`, so `ldd` and `dpkg-shlibdeps` cannot see them. Therefore:
1. libraries in the ELF headers → `.deb`: `dpkg-shlibdeps` (package names **with minimal versions**, e.g. `libc6 (>= 2.35)`); Arch: the table;
2. libraries loaded at run time → **`packaging/runtime-libs.tsv`** (soname → Debian package → Arch package), the only place that knows them;
3. optional helpers → `.deb`: `Suggests: network-manager`; Arch: `optdepends` (networkmanager, dhcpcd). The program works without them; the affected rows then say "not measurable".

A table that silently goes stale would give a package that installs and then fails to open a window, so it is guarded twice: `scripts/runtime-libs.sh check` (in `build-linux`, right after the build) fails when the binary names a library that is not in the table or the other way round (and when the `linked` rows differ from the ELF `NEEDED` list) – typically after a dependency update, where the message says which row to add or remove; `sanity.sh` requires the PKGBUILD's `depends` to equal the Arch column.

**What the package jobs check:** the `.deb` is installed with apt on the runner (which proves every dependency name exists and can be resolved on Ubuntu), all libraries of the table are found by the loader, `desktop-file-validate` accepts the entry, `dpkg --verify` is clean, the package is removed again, `Depends` contains the expected entries; `lintian` runs for information only (it does not fail the job). The Arch package is built by `makepkg` in the official `archlinux:base-devel` container (makepkg exists nowhere else; it refuses root, so the script uses a throw-away user), then installed with `pacman -U` (resolves the dependencies from the Arch repositories), library check, `pacman -Qk`, removal; the job compares the `depend` lines of `.PKGINFO` with the table; `namcap` for information only. Builds are reproducible (`SOURCE_DATE_EPOCH` = commit time; two builds of the `.deb` were byte-identical).

**Behaviour of an installed program:** the log folder is `$XDG_DATA_HOME/wifi-wabbit/logs` (default `~/.local/share/wifi-wabbit/logs`) when the program runs from below `/usr` – `/usr/bin` is not writable for the user; run from anywhere else (the tar.gz, `cargo run`) it keeps writing `wifi-wabbit-logs/` next to the executable; `WIFI_WABBIT_LOG_DIR` overrides both.

**AppImage – not made, on purpose.** (1) An AppImage bundles libraries, but here the libraries are exactly what must come from the host: the program loads the host's OpenGL, X11 and Wayland libraries (the GL driver stack cannot be bundled), so there would be almost nothing to bundle. (2) Current Ubuntu needs `libfuse2` for it. (3) The `.tar.gz` already runs on any distribution with glibc ≥ 2.35. It can be added later as a third job (`package-appimage`) if there is demand.

**Licence:** BSD 2-Clause, copyright (c) 2026 Markus Bossert: the text is `LICENSE`; the SPDX name `BSD-2-Clause` is in `Cargo.toml` (every crate inherits it) and in the PKGBUILD, the `.deb` `copyright` file (Debian format, `BSD-2-clause`) names the holder; `scripts/sanity.sh` fails when they differ. **The crates the program is built from** keep their licences: `docs/THIRD-PARTY-LICENSES.md` lists them (everything compiled in for Linux x86_64, Windows x86_64 and Android arm64, build helpers included) with their texts; `python3 scripts/third-party-licenses.py` writes it from `Cargo.lock` (via `cargo metadata`, needs the network), `--check` – part of the `sanity` job – fails when it is out of date, so a change of `Cargo.lock` needs the file renewed. A crate that ships no licence file is listed with the authors of its manifest and gets the standard text; the script stops when a crate is only available under a copyleft licence. **Where the licence files go:** the Linux archive has `LICENSE` and `THIRD-PARTY-LICENSES.md` next to the program, the Windows zip `LICENSE.txt` (Windows opens `.txt`) and `THIRD-PARTY-LICENSES.md`, the installer installs both of them and removes them again, the `.deb` and the Arch package as described in 6.4. The APK carries neither (the app has no screen for them). **Not done / open:** The maintainer address is a placeholder (see 6.2). No `arm64` packages, no package repository (apt/AUR): the files come from the release page. **Never installed on a real system:** both packages were built and inspected locally (`dpkg-deb --info/--contents`, md5sums, reproducibility; `package()` of the PKGBUILD run with stand-ins and the whole `build-arch.sh` flow with a stand-in `makepkg`), but `apt`, `lintian`, `makepkg`, `pacman`, `namcap` and `desktop-file-validate` only run on GitHub.

**First check (recommended, not yet done):** (1) on Ubuntu 22.04 and 24.04 and on Debian 12: `apt install ./….deb` pulls the libraries, the program starts from the menu with its icon; (2) on Arch: `pacman -U` likewise, on Wayland and on X11; (3) the first start creates `~/.local/share/wifi-wabbit/logs`; (4) `apt remove` / `pacman -R` leave only the logs.

### 6.5 Pre-push check (git hook)

`scripts/pre-push-check.sh` is a git `pre-push` hook (`.githooks/pre-push` only hands over to it). Enable it **once per clone**: `scripts/pre-push-check.sh --install` (same as `git config core.hooksPath .githooks`). On every `git push` it examines HEAD – the cheap checks of CI's `sanity`, run before anything leaves the machine, plus repairs of what can be repaired:

1. **Clean tree:** tracked files must be committed (the check looks at HEAD, and a repair would sweep unrelated changes into the commit).
2. **Version from the commit subject:** if it starts with `vX.Y.Z` (the style of this repository, e.g. `v0.9.0 fix the installer`), that is the version; a pre-release label after it (`v0.9.0-pre1 fix the installer`, `-preN` or `-rcN`) names the same version. Lower than `Cargo.toml` → abort (typo); higher → it becomes the new version; without such a prefix the version stays what `Cargo.toml` says.
3. **Docs:** `docs/ARCHITECTURE.md` must carry the status heading and `docs/CHANGELOG.md` the heading `## <version>` for that version. They are written by hand, so a miss **aborts the push** and names what to add – before anything is touched.
4. **Repairs** by `scripts/sync-version.sh`: `Cargo.toml` (`[workspace.package]`), `Cargo.lock` (`cargo update --workspace`, offline if possible – so the lock is always current), `packaging/arch/PKGBUILD` (`pkgver`; `pkgrel` goes back to 1 on a new version, a hand-set `pkgrel` otherwise stays; `depends` rewritten from `packaging/runtime-libs.tsv`). The script also works alone: `scripts/sync-version.sh 0.9.0` sets the version everywhere except these two documents.
5. **Checks:** `scripts/sanity.sh` (for a pushed tag `vX.Y.Z`, `vX.Y.Z-preN` or `vX.Y.Z-rcN` at HEAD also "tag belongs to the version"), `cargo fmt --all --check`; `shellcheck`, `desktop-file-validate` and `actionlint` when installed (`scripts/cargo-audit.sh` needs the network and is left to CI; by hand it runs on Linux x86_64).
6. **Result:** if step 4 changed files and step 5 passed, HEAD is **amended** with them – not when HEAD is already on a remote branch or `PRE_PUSH_NO_AMEND=1` is set; then the files stay modified for you to commit. Either way the push is aborted once, because the commit about to be pushed was not the corrected one: **push again**.

Not checked: pushes that do not contain HEAD (other branch, `HEAD~2:main`) and deleting remote refs – nothing else checks them before the tag (CI's `sanity` runs for the tag). Emergency exit: `git push --no-verify`. Needs `cargo` in the `PATH` (it is the lock check). The version in the examples of this document (`makensis -DVERSION=…`) is not touched. **Tested** in 12 scenarios against throw-away SHA-256 repositories with a bare remote: consistent push; READMEs missing (nothing touched); version bump with repairs, amend and second push; `PKGBUILD` drift; stale `Cargo.lock`; uncommitted change; lower version; published HEAD with a tag push; tag ≠ version; branch deletion; `PRE_PUSH_NO_AMEND`; manual `--run`. Not tried: Windows (Git for Windows brings the bash the hook needs) and signed commits (an amend would ask for the signature).

Verification status overall: `cargo fmt --check` and `cargo clippy -D warnings` clean for the host (all crates, including the pure layers of the Windows and Android backends); `cargo test` for `core` (51), `backend-sim` (12, integration), `backend-linux` (82), `backend-windows` (36, pure layer), `backend-android` (45, pure layer), `ui` (5) and the desktop app (9, log-folder rules) green; **not repeated for the latest changes:** `cargo check` for `x86_64-pc-windows-gnu` and `aarch64-linux-android` (the toolchains for these targets are not installed in the environment this was written in) – so the `cfg(windows)` modules, the `cfg(android)` modules (the JNI of the zip export is checked against the `jni` crate on the host only) and the NSIS script (no `makensis` here) are compiled by CI only; desktop binary started under Xvfb and checked by screenshot (1900, 1280, 1000, 800x360, 400 and 320 px width; 130 % zoom; RSSI and WPAD tooltips by simulated hover; Android profile with "not measurable"; Linux backend in an environment without cfg80211: error message "nl80211 not available" in the log). **No run with real Wi-Fi hardware, no run on Windows at all (the Windows backend is type-checked for `x86_64-pc-windows-gnu` and its parsing/decision logic tested on Linux) and no run on an Android device (the Android backend is type-checked for `aarch64-linux-android`, its interpretation logic tested on Linux).** **Windows layer:** the `cfg(windows)` modules of `backend-windows` (all but `probe.rs`, which needs `socket2` and `std::os::windows`) were compiled on the Linux host by forcing `--cfg windows` for that one crate (`windows-sys` only declares the functions, so it builds anywhere; `std::os::windows::ffi::OsStrExt` was replaced by a local stand-in for the check): `rustc` and `clippy -D warnings` clean, and a deliberately wrong type and field name were reported, so the check does look at the code. That confirms the names, types and features of the Win32 calls (including the `ShellExecuteExW` launch); it runs nothing. The desktop program's Windows branch (`--tcp-helper`, the message boxes) and the NSIS script are not covered. `SO_BINDTODEVICE` without root needs kernel ≥ 5.7, otherwise `CAP_NET_RAW`. Release binary Linux x86_64: about 5.9 MB.

---

### 6.6 App icon

A rabbit whose ears are a rabbit-ears antenna, with Wi-Fi arcs between them (*wabbit* = Elmer-Fudd "rabbit"; the hawk of NetHawk became a rabbit). Original artwork, no existing character. Everything is in `assets/icon/` (its `README.md` has the concept and the palette): the master `wifi-wabbit.svg` (the only file to edit by hand), `make_icons.py`, and `generated/`, the result for every platform. `generated/` is checked in on purpose – the CI runners have no librsvg/Pillow, and the builds need the files.

| Platform | Used for | Where |
|---|---|---|
| all desktops | window icon (title bar, taskbar), compiled in | `apps/desktop/src/main.rs` |
| Linux | `.deb` and Arch package install every `hicolor` size (16–512 px) and the SVG; the menu entry says `Icon=wifi-wabbit` | `scripts/build-deb.sh`, `packaging/arch/PKGBUILD` |
| Windows | icon and version in `wifi-wabbit.exe` (`winresource`); a missing resource compiler only warns, the build goes on without the icon | `apps/desktop/build.rs` |
| Windows | setup.exe, Uninstall.exe, the shortcuts and Add/Remove Programs (the installer puts `wifi-wabbit.ico` next to the program) | `installer/wifi-wabbit.nsi` |
| Android | adaptive launcher icon with a monochrome layer (themed icons, Android 13+), legacy PNGs for older densities | `apps/android/Cargo.toml` (`resources`, `icon`) |

After changing the master: `scripts/make-icons.sh` (needs `rsvg-convert`, Python with Pillow and numpy), then commit `generated/`; `scripts/make-icons.sh --check` compares the checked-in files with what the master produces. `scripts/sanity.sh` checks when a tag is pushed (and in the pre-push hook) that the files the builds need exist and that the Android metadata point to them. **Wayland** takes the window icon from the menu entry (the app id is `wifi-wabbit`, like the desktop file), not from the program. Not done: a Play-Store listing (`generated/android/play-store-512.png` is there), `android:roundIcon` (cargo-apk2 cannot set it).

### 6.7 `unsafe` code

About 110 occurrences, none of them in the modules one would suspect: `core` (http probe, CSV sink, DNS probe, IE parser), `ui`, `backend-sim` and the desktop app have none, `backend-linux` has one line (`NETLINK_ADD_MEMBERSHIP`, no safe wrapper exists – `rustix` knows IP but not netlink memberships), `backend-android` about 25 (JNI object handles, `android_setsocknetwork`, the `addrinfo` list), `backend-windows` about 80 (Win32 calls and the walkers over the linked lists and byte blocks Windows returns). Replacing our modules by crates was examined (December 2026) and does not remove any of it: `ipconfig` (45 `unsafe` in 869 lines) and `netdev` (214) do the same pointer walking and offer no DHCP server or lease times on Windows; `wl-nl80211` has no `unsafe` but is an async stack (`futures`, `netlink-proto`, optionally `tokio`) for parsing that is already safe; `netlink-sys` has 22 `unsafe` to save our one; there is no crate for the WLAN notifications or the TCP extended statistics; `ureq` would hide the per-phase timing and the binding to one interface that the online check exists for. So the policy is a fence, not a replacement:

* **The workspace lint** `unsafe_code = "deny"` (`[workspace.lints.rust]`, every crate has `[lints] workspace = true`) turns any new `unsafe` into a compile error. `core`, `ui`, `backend-sim` and `apps/desktop` additionally `#![forbid(unsafe_code)]`.
* **Fourteen files** (plus one function in `backend-linux/src/netlink.rs` and the `no_mangle` entry point of `apps/android`) carry `#![allow(unsafe_code)] // <reason>` and are listed in `scripts/sanity.sh` (`unsafe_allowed`). The script fails for `unsafe` anywhere else, for a listed file without it, and for a crate without the lint or the `forbid`. A new entry is a decision made in the same commit as the code.
* **Interpretation and calls are separate** (the structure of both backends): the code that *interprets* what the OS returned compiles and is unit-tested on every host, only the calls are `cfg(windows)` / `cfg(android)`. That is what makes the walkers checkable with **Miri**, an interpreter that runs the tests and stops at undefined behaviour (out-of-bounds or misaligned reads, dangling pointers, uninitialised memory): `cargo +nightly miri test -p wifi-wabbit-backend-windows -p wifi-wabbit-backend-android` (nightly Rust; slow; tests that need real OS calls are not part of it). Not part of CI yet – run it after changing a walker.

## 7. Summary of corrections to the previous version

| Place | Previous version | Correction |
|---|---|---|
| Android UI | Flutter + `flutter_rust_bridge` | egui via NativeActivity, one UI code base for all platforms |
| Traits | `async_trait` + `tokio` | synchronous, threads + `mpsc` |
| E1 IE table | WNM-Sleep = bit 22 | WNM-Sleep = bit 17, bit 22 = Multiple BSSID |
| E1 802.11r | MDE suffices | MDE **and** FT AKM in the RSN IE |
| E1 Android | k/v/r not via public API | from API 30 `ScanResult.getInformationElements()`; gap only for API < 30/empty list |
| E2 Android | "only legal option" | fallback for API < 30/empty list |
| A1 Linux | `CONNECT`/`DISCONNECT`/`ROAM`/`DEL_STATION` | depending on driver `AUTHENTICATE`/`ASSOCIATE`/`DEAUTHENTICATE`/`DISASSOCIATE` (SoftMAC) or `CONNECT`/`ROAM` (FullMAC); `DEL_STATION` irrelevant; beacon loss via CQM: `NOTIFY_CQM` → `ATTR_CQM` → flag `ATTR_CQM_BEACON_LOSS_EVENT` (interim version wrongly named `NL80211_CQM_BEACON_LOSS_EVENT`) |
| B1 Linux | retries/beacon miss from `/proc/net/wireless` | nl80211 station info (`tx retries`, `tx failed`, `beacon loss`) |
| B2 Android | `ERROR_AUTHENTICATING`, `ERROR_ASSOCIATING` | only `ERROR_AUTHENTICATING` named, `EXTRA_SUPPLICANT_ERROR` deprecated |
| B2 general | reason codes implicitly comparable | number spaces separated (`ReasonDomain`) |
| C2 Windows | `dwRetransmittedSegments` | `dwRetransSegs`; enabling EStats needs admin |
| D1 | periodic only (5 s) | default: automatically after every AP change (NetHawk), manual, optionally periodic |
| B3 | "±10 s" window | 10 s **before** the event; trailing values via `probe_id` |
| G2 | 24 months retention | 90 days + 2 GB total cap |
| H3 | `neverForLocation` across the board | do not set until clarified; `ACCESS_FINE_LOCATION` remains required |
| A2 | "without probe requests" | "without scanning ourselves"; data comes from OS scans, show age |
| new | — | A0 adapter binding, H4 portability/size, "not measurable" principle (1.6), status table (0), section 6 |

---

*This document is the binding basis for the implementation. Changes to requirements are made here, not in the code.*
