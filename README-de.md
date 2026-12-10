# wifi-wabbit — Anforderungen & Architektur

> 🇬🇧 English version: [README.md](README.md)

`wifi-wabbit` ist ein plattformübergreifendes Diagnosewerkzeug für WLAN-Verbindungen (Windows, Linux, Android), das **passive Performance- und Fehlmessung von aktiver Erreichbarkeitsprüfung konzeptionell trennt**. Ziel ist es, Roaming-Vorgänge, Verbindungsabbrüche und Performance-Einbrüche nicht nur zu protokollieren, sondern mit Zählerkontext und Baseline-Vergleich ursächlich einzuordnen.

Technische Grundlage ist ein plattformneutraler Rust-Kern (`wifi-wabbit-core`), der ereignisgetriebene Quellen (OS-Event-Logs, Netlink, Android-Callbacks), Kernel-/Treiber-Zähler und passive Flow-Metriken aggregiert und über einen Correlator zu diagnostizierbaren Befunden verdichtet. **Die gesamte UI ist ein einziges egui-Crate (`wifi-wabbit-ui`)**, das auf Windows, Linux und Android unverändert läuft; die Plattformen unterscheiden sich nur im Einstiegspunkt und im Backend. Aktive Messungen (HTTP-Online-Check, optional ICMP) sind als eigene Achse ausgewiesen und fließen **nicht** in die passiven Logs ein. Ein separater, plattformabhängig unterschiedlich belastbarer Pfad erkennt die Infrastruktur-Unterstützung für 802.11k/v/r aus Beacon-Information-Elements und, wo das nicht möglich ist, über Verhaltens-Inferenz.

**Inspiration:** „NetHawk“ von Jürgen Ladengast (<https://service-doku.de/de/projects/net-hawk/>) — ein portables Windows-Werkzeug (VB.NET/WPF, ca. 1 MB) für Echtzeit-Überwachung, Roaming-Diagnose und Post-Roaming-Konnektivitätsprüfung. `wifi-wabbit` übernimmt dessen **Funktionsumfang und Bedienkonzept** (sieben Funktionsbereiche, siehe 1.6), wurde aber ausschließlich auf Basis der öffentlichen Beschreibung neu entworfen; es wird kein Code übernommen.

---

## 0. Status (Version 0.8.13)

| Baustein | Stand |
|---|---|
| `core`: Modelle, Traits, `ie_parser`, `correlator`, `sink`, `monitor` | **implementiert**, 68 Unit-Tests grün (u. a. das Gedächtnis für die Access Points der verbundenen SSID, die gemeinsame HTTP-Probe `http_probe`, die Linux und Windows nutzen, der aktive DNS-Check `dns_probe` und die Zusammenfassung gemeinsam gestarteter Checks zu einem Lauf) |
| `backend-sim`: Simulations-Backend mit Desktop- und Android-Profil | **implementiert** (UI-Entwicklung, Demo, Lückendarstellung); 15 Integrationstests treiben den echten `Monitor` (Online-Check und DNS-Check beim Start, die angehakten Checks und die eine „Check“-Anforderung, HTTP und DNS eines Laufs in einer Zeile, AP-Gedächtnis, die CSV-Schlüssel und Verbindungsspalten eines Roams und seiner beiden Checks, wo eine Aufzeichnung ihre Dateien ablegt) |
| `ui`: egui-Oberfläche (durchgängiges 1–3-Spalten-Layout, Textzoom, nichts wird je ausgeblendet), 3 Layout-Tests | **implementiert**, unter Xvfb bei 320 – 1900 px Breite visuell geprüft, auch mit 130 % Zoom und einem 360 px hohen Querformat-Fenster |
| `apps/desktop`: Windows/Linux-Einstieg | **implementiert**; Linux gebaut und gestartet; das Windows-Target ist typgeprüft und wurde noch nie unter Windows gestartet |
| `apps/android`: NativeActivity-Einstieg | **typgeprüft** (`cargo check --target aarch64-linux-android`); APK-Build per `scripts/build-apk.sh` vorbereitet, aber **nicht ausgeführt** (kein SDK/NDK in der Entwicklungsumgebung); Gerätetest **offen**. Seit 0.6.0 nutzt die App das echte Android-Backend (vorher: die Simulation) |
| Windows-Installer `installer/wifi-wabbit.nsi` (NSIS) und portables Zip | Installer **unter Linux kompiliert (`makensis -WX`) und seine Dateiliste geprüft; unter Windows nie ausgeführt**, siehe 6.3. Nicht signiert; Icon siehe 6.6 |
| Linux-Pakete: `.deb` (mit Abhängigkeitsverfolgung) und Arch-Paket, je ein eigener CI-Job, siehe 6.4 | Skripte und PKGBUILD **lokal gebaut, inspiziert und getestet** (`.deb` reproduzierbar; Arch mit einem Platzhalter-`makepkg`); **nie mit apt/pacman installiert, die CI-Jobs sind auf GitHub noch nicht gelaufen**. Kein AppImage (Gründe in 6.4); Lizenzdateien und Rechteinhaber fehlen im Repository |
| App-Icon (Hase mit WLAN-Bögen) in allen Builds, siehe 6.6 | Master-SVG, Generator und erzeugte Dateien in `assets/icon`. Fenster-Icon (Unit-Test), `.deb`-/Arch-Pakete (Dateilisten geprüft), Installer (kompiliert, Icon enthalten), Android-Metadaten (von `cargo-apk2` gegen ein nachgebautes SDK gelesen, `aapt2` wird mit dem Icon-Ordner aufgerufen). **Nicht auf einem echten Desktop, unter Windows oder auf einem Handy gesehen; das Icon in `wifi-wabbit.exe` erscheint nur, wenn der Ressourcen-Compiler auf dem Runner gefunden wird** |
| Git-Hook `pre-push` (`scripts/pre-push-check.sh`, `scripts/sync-version.sh`), siehe 6.5 | **implementiert; 12 Szenarien durchgespielt** gegen Wegwerf-Repositories im SHA-256-Format mit einem Bare-Remote (alle verhalten sich wie in 6.5 beschrieben). Braucht einmal pro Clone `git config core.hooksPath .githooks` |
| Entwicklungsumgebung RustRover (Manjaro): Run-Konfigurationen, `rust-toolchain.toml`, APK-Skript | **vorbereitet**, in RustRover selbst **nicht geöffnet/geprüft**. CI: GitHub-Actions-Workflow `.github/workflows/ci.yml` (6.2) – **mit actionlint/shellcheck geprüft, seine Befehle lokal ausgeführt, auf GitHub noch nicht gelaufen** |
| `backend-linux`: nl80211 (Generic Netlink), `/sys`, `/proc`, DHCP-Lease-Leser, Proxy, TCP-RTT/Retransmits (sock_diag), HTTP-Probe | **implementiert, 82 Tests grün – aber ohne WLAN-Hardware entwickelt.** (Sieben Probe-Tests sind mit der gemeinsamen HTTP-Probe nach `core` gewandert.) Getestet: Byte-Parser und Ereignis-Automat auf synthetischen Nachrichten, Socket-Plumbing gegen den Kernel-Controller `nlctrl`, Probe gegen lokalen Server (inkl. Hostname-Auflösung), DHCP-/Proxy-Parser auf Beispieltexten, Kernel-Adresslebensdauer gegen den echten Kernel (Loopback und eine temporäre geleaste Adresse), `nmcli`-Pfad mit Ersatzskript, **`sock_diag` gegen den echten Kernel (Loopback-Verbindung)**. **Nicht getestet:** echte nl80211-Treiber (Abschnitt 2/A1, „Erste Hardware-Prüfung“); echte NetworkManager-/systemd-networkd-/dhcpcd-/dhclient-Installationen und echte Desktop-Proxy-Einstellungen (A3) |
| `backend-windows`: Native Wifi (`WlanGetNetworkBssList`, `WlanQueryInterface`, `WlanRegisterNotification`), IP Helper (Adapter, DHCP-Lease, `GetIfEntry2`), TCP-RTT/Retransmits (`GetPerTcpConnectionEStats`, nur Administrator), Proxy (WinINET/WinHTTP), HTTP-Probe (`IP_UNICAST_IF`) | **implementiert, 36 Tests grün – aber noch nie unter Windows und nie mit WLAN-Hardware ausgeführt.** Alle Win32-Aufrufe sind gegen `windows-sys` für `x86_64-pc-windows-gnu` typgeprüft (Stand 0.8.11; für 0.8.12 nicht wiederholt – siehe „Stand der Prüfung“ unten). Alles, was sich vom Betriebssystem trennen lässt, steckt in Modulen, die auf jedem Host kompilieren und unter Linux mit synthetischen Bytes getestet sind: der `WLAN_BSS_ENTRY`-Block (Grenzen, IE-Offset, kHz, FILETIME-Alter), der Benachrichtigungs-Automat (Connect / Roam mit Dauer / Disconnect mit Reason), Adress- und Lease-Listen, Proxy-Zusammenfassung, TCP-Statistikfenster, Tooltip-Texte, Byte-Reihenfolge für `IP_UNICAST_IF`. **Nicht getestet:** jeder Aufruf in Windows hinein (die `cfg(windows)`-Schicht) und alle Annahmen aus „Erste Windows-Prüfung“ in Abschnitt 2/A1 |
| `backend-android`: JNI → `WifiManager` (Verbindung, Scan-Ergebnisse mit IEs, DHCP-Info), `ConnectivityManager` (WLAN-Netz, Link-Eigenschaften, Proxy), `TrafficStats`; Ereignisse aus 250-ms-Abfrage; Standortberechtigung anfordern; HTTP-Probe an das WLAN-Netz gebunden (`android_setsocknetwork`) | **implementiert, 45 Tests grün – aber noch nie auf einem Android-Gerät ausgeführt.** Die JNI-Aufrufe sind für `aarch64-linux-android` typgeprüft (Stand 0.8.11; für 0.8.12 nicht wiederholt – siehe „Stand der Prüfung“ unten); alles, was deutet, was Android zurückgibt (Scan-Ergebnisse und ihre Information Elements, `WifiInfo`, Supplicant-Zustände, Link-Eigenschaften, der Ereignis-Dekoder, Tooltip-Texte, die `getaddrinfo`-Liste), steckt in Modulen, die auf jedem Host kompilieren und unter Linux mit synthetischen Werten getestet sind. **Nicht getestet:** jeder Aufruf in Android hinein und die Annahmen aus „Erste Android-Prüfung“ in Abschnitt 2/A1 |
| UI-Sprache | **nur Englisch** (Texte fest im Code; UI-Texte, Log-Meldungen und Befundtexte sind seit 0.3.0 englisch); Übersetzungsschicht für weitere Sprachen **offen** |
| Echter `ActiveProbe` | Linux: **implementiert** (nur `http://`, `SO_BINDTODEVICE`, DNS über den System-Resolver, DNS-Zeit wird gemeldet); Windows: **implementiert, unter Windows ungetestet** (`IP_UNICAST_IF`, derselbe HTTP-Code wie unter Linux); Android: **implementiert, auf einem Gerät ungetestet** (`android_setsocknetwork`, Namensauflösung im WLAN-Netz); HTTPS **offen** |

Alle Aussagen in Abschnitt 2 zu Betriebssystem-APIs sind **Anforderungen/Recherchestand**, keine verifizierte Implementierung. Wo etwas nicht gegen die Primärdokumentation geprüft werden konnte, steht „(prüfen)“.

---

## 1. Grundsätzliche Code-Architektur

### 1.1 Leitprinzip

Muster **„Rust-Kern, eine UI, dünne Plattform-Adapter“**. Die Messlogik lebt in `wifi-wabbit-core`, die Darstellung in `wifi-wabbit-ui`. Beide kennen keine Betriebssystem-APIs. Plattformspezifisch sind ausschließlich:

- die Backend-Implementierungen der Traits (`crates/backend-linux`, `crates/backend-windows`, `crates/backend-android`),
- der Einstiegspunkt (`apps/desktop/src/main.rs`, `apps/android/src/lib.rs`).

Der Kern ist **ereignisgetrieben und zählerbasiert**, nicht polling-getrieben. Polling bleibt als Fallback (z. B. BSSID-Wechsel-Erkennung ohne Ereignisquelle) und für den UI-Refresh erhalten, ist aber nicht primäre Messquelle.

**Änderung gegenüber der Vorversion (Flutter → egui auf Android):** Die Vorversion sah für Android eine Flutter-UI über `flutter_rust_bridge` vor. Das bedeutet eine zweite UI-Codebasis (Dart), eine Bridge-Schicht und doppelt gepflegte Tabs. Mit egui über `android-activity` (NativeActivity) entfällt das; der Preis ist:

- Android-Plattformdaten kommen über **JNI-Lesezugriffe auf öffentliche APIs** (`WifiManager`, `ConnectivityManager`, `TrafficStats`, `ScanResult`) statt über fertige Flutter-Plugins. „JNI“ ist hier kein Umgehen von Policies, solange nur dokumentierte APIs aufgerufen werden (keine Reflection auf `@hide`-APIs).
- Die Soft-Keyboard-/IME-Eingabe in egui auf Android ist eingeschränkt. Betrifft nur das URL-Feld des Online-Checks; Fallback: Vorgabe-URLs zur Auswahl (offen).
- Look & Feel ist nicht Material 3; Barrierefreiheit (TalkBack) ist schwächer als bei Flutter (prüfen).

### 1.2 Schichtenmodell

```
┌─────────────────────────────────────────────────────────────────────┐
│  UI-Schicht  (wifi-wabbit-ui, egui/eframe)                          │
│    1–3 Spalten nach Fensterbreite, eine scrollende Seite, Textzoom   │
│    identischer Code auf Windows, Linux, Android                     │
└──────────────────────────────┬──────────────────────────────────────┘
                               │  liest UiState, schreibt Settings
┌──────────────────────────────┴──────────────────────────────────────┐
│  Aggregations-Schicht (in `core`)                                   │
│    Monitor     — Worker-Thread: Quellen abfragen, Ereignisse holen  │
│    Correlator  — Fensterbildung um Events, Baseline, Anomalien      │
│    Sink        — CSV-Persistenz mit Rotation/Retention              │
└──────────────────────────────┬──────────────────────────────────────┘
                               │  Trait-Aufrufe (synchron)
┌──────────────────────────────┴──────────────────────────────────────┐
│  Messquellen (Traits in `core`, Impl. in `backend-*`)               │
│    AdapterSource      — WLAN-Adapter auflisten                      │
│    ConnectionMonitor  — aktueller Zustand + Netzwerk-Steckbrief     │
│    WifiScanner        — gecachte Scan-Ergebnisse (passiv)           │
│    EventSource        — ereignisgetrieben (OS-Log, Netlink, Callback)│
│    LinkStatsSource    — Kernel-/Treiber-Zähler                      │
│    PerformanceSource  — RTT, Retransmits aus echten Flows           │
│    ActiveProbe        — bewusst aktiver HTTP-Check (getrennt!)      │
└─────────────────────────────────────────────────────────────────────┘
```

Die frühere Zeile „Adapter-Schicht (Desktop: direkte Aufrufe / Android: FRB + Plugins)“ entfällt: Es gibt keine Bridge mehr, der Kern wird auf allen Plattformen direkt aufgerufen.

### 1.3 Workspace-Struktur

```
wifi-wabbit/
├── Cargo.toml                  # Workspace
├── .github/
│   ├── workflows/ci.yml        # CI: Sanity -> Tests + Release-Builds parallel -> Release (6.2)
│   └── actions/setup-rust/     # Toolchain + Cache, von allen Jobs genutzt
├── scripts/                    # build-apk.sh (APK), sanity.sh (Prüfungen ohne Compiler)
├── installer/wifi-wabbit.nsi   # Windows-Installer (NSIS), die Version kommt vom Build
├── docs/CSV.md, CSV-de.md      # Referenz der CSV-Dateien: jede Spalte, Einheit, Schlüssel (G1)
├── assets/icon/                # App-Icon: Master-SVG, Generator, erzeugte Dateien für alle Plattformen (6.6)
├── crates/
│   ├── core/                   # plattformneutral, keine UI-/OS-Deps (nur chrono)
│   │   └── src/ lib.rs models.rs traits.rs events.rs
│   │            ie_parser.rs correlator.rs sink.rs monitor.rs
│   │            http_probe.rs dns_probe.rs text.rs   # gemeinsame HTTP-Probe, DNS-Check, kleine Text-Helfer
│   ├── backend-sim/            # Simulation (Profile: Desktop | AndroidLike)
│   ├── backend-linux/          # nl80211 (eigener Netlink-Teil über rustix), /sys, /proc, HTTP-Probe
│   │   └── src/ netlink.rs nl80211.rs sysnet.rs probe.rs lib.rs
│   │                           # (offen: wpa_supplicant-Control-Socket)
│   ├── backend-windows/        # Native Wifi, IP Helper, EStats, Ereignisprotokoll, WinHTTP-Proxy
│   │   └── src/ bss.rs notif.rs netinfo.rs proxy.rs tcpstats.rs notes.rs util.rs   # rein, auf dem Host getestet
│   │            wlan.rs iphlp.rs estats.rs elevate.rs probe.rs perf.rs backend.rs   # nur cfg(windows)
│   ├── backend-android/        # JNI -> öffentliche Android-APIs (WifiManager, ConnectivityManager, TrafficStats)
│   │   └── src/ util.rs ie.rs scan.rs wifi.rs net.rs events.rs notes.rs addrinfo.rs   # rein, auf dem Host getestet
│   │            jni_util.rs wifi_api.rs conn_api.rs perm.rs probe.rs backend.rs        # nur cfg(android)
│   └── ui/                     # egui: theme.rs panels.rs app.rs
└── apps/
    ├── desktop/                # Binary `wifi-wabbit` (Windows + Linux)
    └── android/                # cdylib `wifi_wabbit_android` (NativeActivity)
```

Die `backend-*`-Crates werden per `cfg(target_os)` im jeweiligen App-Crate gewählt; `core` und `ui` bleiben frei von `cfg(target_os)`.

### 1.4 Trait-Vertrag (Auszug)

**Bewusst synchron** (Threads + `std::sync::mpsc`), nicht `async`/`tokio`. Gründe: kein Runtime-Zwang im Kern, einfache Einbindung auf Android, und egui liest ohnehin einen geteilten Zustand. (Die Vorversion verwendete `async_trait` + `tokio`; das ist ersetzt.)

```rust
pub type BResult<T> = Result<T, BackendError>;

pub enum BackendError {
    Unsupported(&'static str),     // reguläres Ergebnis: „nicht messbar“
    PermissionDenied(String),
    Io(String),
}

pub trait EventSource: Send + Sync {
    fn subscribe(&self, iface: &str) -> BResult<std::sync::mpsc::Receiver<DiagEvent>>;
}
pub trait LinkStatsSource: Send + Sync {
    fn read(&self, iface: &str) -> BResult<LinkStats>;          // Felder sind Option<u64>
}
pub trait PerformanceSource: Send + Sync {
    fn sample(&self, iface: &str) -> BResult<PerformanceSample>;
}
pub trait WifiScanner: Send + Sync {
    fn cached_results(&self, iface: &str) -> BResult<Vec<ApEntry>>;   // inkl. NetworkCapabilities
}
pub trait ActiveProbe: Send + Sync {
    fn probe(&self, iface: &str, url: &str) -> ProbeOutcome;          // blockierend, läuft in eigenem Thread
}
```

`DiagEvent` vereinheitlicht Connect, Disconnect, Roam, Supplicant-State, DHCP, DNS, Beacon-Loss und Link-State. Der UI-Zustand (`UiState`) wird aus `DiagEvent` **und** aus Polling-Snapshots gespeist.

### 1.5 Datenfluss

```
OS-Quellen ──► EventSource / LinkStats / Performance ──► Correlator
                                                           │
                                                 ┌─────────┴──────────┐
                                                 ▼                    ▼
                                           UiState (UI)         Sink (CSV, passiv)
                                                 ▲
ActiveProbe (eigener Thread, an Adapter gebunden) ┘──► UI-Karte „Online check“
                    └──► *_active_probes.csv  (eigene Datei, nie in passiven Tabellen)
```

Der Correlator hält ein gleitendes Fenster (Default 10 s **vor** dem Ereignis) und reichert es mit Zähler-Deltas und dem letzten RSSI an. Erst dadurch wird aus „BSSID hat gewechselt“ ein Befund („Wechsel nach 4 Retries und 2 rx_errors, kein Beacon-Loss davor“). Hinweis: Die Vorversion sprach von „±10 s“; ein Fenster **nach** dem Roam ist nicht möglich, ohne den Befund zu verzögern. Nachlaufwerte (z. B. erster Probe-Ausgang) werden deshalb über `probe_id` referenziert statt im Fenster gesucht.

### 1.6 Das „Nicht messbar“-Prinzip (verbindlich)

Was eine Plattform nicht liefert, ist `None` (Zähler) bzw. `Feature::NotMeasurable` (Fähigkeiten) — **niemals `0` oder `false`**.

- **UI:** zeigt „not measurable“ (= nicht messbar; kursiv, grau). Capability-Chips unterscheiden `k` (unterstützt), `k−` (nicht angeboten), `~k` (Inferenz, keine Messung), `k?` (nicht messbar).
- **CSV:** leere Zelle, kein Feld, das eine nicht vorhandene Messung suggeriert.
- **Correlator:** fehlende Zähler bleiben `None`; der Befundtext sagt „ohne verfügbare Zählerdaten“.

Zuordnung der sieben NetHawk-Funktionsbereiche:

| # | NetHawk-Bereich | wifi-wabbit | Panel |
|---|---|---|---|
| 1 | Echtzeit-Roaming-Timeline (fehlgeschlagener Check ⇒ AP rot) | Timeline mit Probe-Status je AP | `timeline` |
| 2 | Adapter-Auswahl und -Isolierung | Kopfzeile, Anforderung A0 | `header` |
| 3 | Aktuelle Verbindung (500 ms) | Verbindungskarte, RSSI-Verlauf, Zähler | `connection` |
| 4 | Access Points der verbundenen SSID | AP-Tabelle mit k/v/r-Chips; **über Scans hinweg gemerkt**, mit Alter „zuletzt gesehen“ | `own_ssid_aps` |
| 5 | Weitere erkannte WLAN-Netzwerke | Fremdnetz-Tabelle, versteckte SSIDs | `other_networks` |
| 6 | Aufzeichnung & Log-Analyse (CSV, ReasonCode) | Sink + Log-Panel | `log`, `recording_info` |
| 7 | Ausklappbarer Netzwerk-/Online-Check-Panel | Karte im Seitenfluss | `network_details`, `active_probe` |

Zusätzlich gegenüber NetHawk: Befundtexte (`findings`), Anomalien, Capability-Anzeige, Linux/Android.

**Responsives Layout:** ein durchgängiges Layout statt Modi — 1, 2 oder 3 Spalten je nach Fensterbreite (eine Spalte je 380 Punkte), jede Karte immer vorhanden, eine scrollende Seite. Bei einer Spalte springt eine Sprungleiste `Live · Roaming · Scan · Active · Log` zum Abschnitt. Details: H5.

---

## 2. Anforderungen

Jede Anforderung: **Was**, **Warum**, **Wie je Plattform** (nur wo abweichend).

### A — Passive Beobachtung

#### A0 · Adapterwahl und strikte Isolierung *(neu)*

**Was:** Der zu überwachende WLAN-Adapter ist wählbar (intern oder USB). Sämtliche Messungen **und** der Online-Check sind strikt an diesen Adapter gebunden.

**Warum:** Ohne Bindung kann ein HTTP-Check über Ethernet oder Mobilfunk laufen und „online“ melden, obwohl der Roaming-Ziel-AP kein Gateway hat — das Kernszenario („Black-Hole-AP“).

**Windows:** Interface-GUID aus `WlanEnumInterfaces`; Probe über `IP_UNICAST_IF` (Quelladresse allein erzwingt wegen des Weak-Host-Modells typischerweise nicht den Interface-Pfad).

**Umgesetzt (`backend-windows`):** die Adapterliste kommt aus `WlanEnumInterfaces`; die Probe setzt `IP_UNICAST_IF` (Interface-Index in Network Byte Order bei IPv4, Host-Order bei IPv6) auf ihrem Socket. Lässt sich der Index des Adapters nicht auflösen, meldet die Probe `TcpRefused`, statt stillschweigend ein anderes Interface zu benutzen. Dass Windows die Prüfung bei einem zweiten aktiven Netz wirklich auf dem WLAN-Interface hält, ist **nicht geprüft** (siehe erste Windows-Prüfung unten).

**Linux:** Interface-Name; Probe mit `SO_BINDTODEVICE` (alternativ `reqwest::ClientBuilder::interface`, falls `reqwest` verwendet wird).

**Android:** i. d. R. ein WLAN-Adapter (`wlan0`). Probe über `Network.bindSocket()` auf das WLAN-`Network` (per JNI), sonst kann der Verkehr über Mobilfunk laufen.

**Umgesetzt (`backend-android`) – weicht von der Zeile darüber ab:** die Probe nutzt **nicht** `Network.bindSocket()` (das braucht einen Java-`Socket`), sondern die NDK-Entsprechungen auf einem normalen Socket: `android_setsocknetwork` hängt den Socket an das WLAN-`Network` (aus `ConnectivityManager.getAllNetworks()`, Transport WLAN, kein VPN), und Namen werden mit `android_getaddrinfofornetwork` in diesem Netz aufgelöst – über den Resolver-Haken von `core::http_probe`. Ohne WLAN-Netz meldet die Probe `TcpRefused`, statt Mobilfunk zu benutzen. Gelistet wird ein Adapter (`wlan0` bzw. der Interface-Name aus den Link-Eigenschaften des WLANs).

#### A1 · Ereignisgetriebene Verbindungsbeobachtung

**Was:** Roams, Disconnects, Supplicant-Zustandswechsel, Beacon-Loss, DHCP-Events und DNS-Fehler werden als Ereignisse mit Zeitstempel und Kontext erfasst — nicht durch Polling rekonstruiert.

**Warum:** 500-ms-Polling verliert Zwischen-Roams und Sub-Sekunden-Aussetzer; genau diese sind diagnostisch relevant.

**Windows:** `EvtSubscribe` auf `Microsoft-Windows-WLAN-AutoConfig/Operational` (Verbindung/Trennung typischerweise 8001–8003, Assoziations-/Sicherheitsphasen im Bereich 11xxx; exakte IDs versionsabhängig, daher nach Kategorie filtern, nicht hart codieren). ReasonCode steht im Event. Zusätzlich `Microsoft-Windows-Dhcp-Client/Operational`. Leseberechtigung auf Operational-Kanäle prüfen (Administratoren bzw. „Ereignisprotokollleser“). Die `radiochron`-Crate existiert (Wi-Fi-Diagnose), ist aber keine Ereignis-API — als Referenz, nicht als Abhängigkeit.

**Umgesetzt (`backend-windows`) – weicht von der Zeile darüber ab:** die Ereignisse kommen aus **`WlanRegisterNotification`** (Quellen ACM und MSM, ein eigenes Handle) statt aus dem WLAN-AutoConfig-Protokoll: die Benachrichtigungen treffen sofort ein, tragen den `WLAN_REASON_CODE` direkt und brauchen kein Leserecht auf ein Protokoll. Der Callback reiht die rohe Benachrichtigung nur ein; ein Arbeits-Thread dekodiert sie (der Callback darf nicht in die WLAN-API zurückrufen). Zuordnung: *connection complete* → Connect; *roaming start/end* → Roam mit der Dauer dazwischen (BSSID des neuen AP aus der BSS-Liste, bis zu drei Versuche); *disconnected* → Disconnect mit Reason der Domäne `WindowsWlan` (das Programm wartet bis zu 1,5 s auf die ACM-Meldung, die den Reason trägt); associating/authenticating/associated und „link quality degraded/improved“ werden Text-Ereignisse, ein entfernter Adapter wird ein Link-Down-Ereignis; die reine Signalqualitäts-Meldung wird ignoriert (der RSSI-Verlauf wird abgefragt). Retries und Beacon-Loss sind unter Windows **nicht messbar** (keine Zähler). `Microsoft-Windows-Dhcp-Client/Operational` wird nicht gelesen.

**Erste Windows-Prüfung (empfohlen, noch nicht erfolgt):** alles hier wurde nach Dokumentation geschrieben und typgeprüft, nie ausgeführt.
1. Programm auf einem Windows-Rechner mit WLAN-Adapter starten: erscheinen Adapter, SSID, BSSID, RSSI, Kanal, Link-Raten und die Access-Point-Liste? (`WlanQueryInterface`-Opcodes, `WLAN_BSS_ENTRY`-Layout.)
2. Zwischen zwei Access Points roamen: wird genau ein Roam mit plausibler Dauer protokolliert? WLAN aus- und einschalten: Connect/Disconnect mit Reason? (Reihenfolge und Inhalt der ACM-/MSM-Benachrichtigungen.)
3. Das *Last seen*-Alter der Access Points: plausibel oder leer? (`ullHostTimestamp` wird als FILETIME angenommen und auf Plausibilität geprüft; ist es keine, bleibt das Alter absichtlich leer.)
4. Als Administrator: erscheinen *TCP RTT* und *TCP retrans* während eines Downloads? (Die Erfassung je Verbindung wird beim ersten Sehen eingeschaltet; die ersten Werte kommen beim nächsten Messpunkt.)
5. Bei gleichzeitig angeschlossenem Ethernet: läuft der Online-Check weiter über das WLAN (`IP_UNICAST_IF`)? Mit dem tatsächlichen Paketweg vergleichen (Wireshark am WLAN-Adapter).
6. DHCP-Zeile und Lease-Zeiten in einem DHCP-Netz und bei statischer Adresse (`GetAdaptersInfo`); Proxy-Zeile mit und ohne in den Windows-Einstellungen eingetragenen Proxy.

**Linux:** Netlink `nl80211` (umgesetzt mit eigenem, kleinem Generic-Netlink-Teil über `rustix`; kein `neli`) mit Multicast-Gruppe `mlme`. **Korrektur:** Welche Events kommen, hängt vom Treibertyp ab. Bei den meisten Laptops (SoftMAC, z. B. `iwlwifi` + `wpa_supplicant`) laufen Auth/Assoziation im Userspace; der Kernel meldet `NL80211_CMD_AUTHENTICATE`/`ASSOCIATE`/`DEAUTHENTICATE`/`DISASSOCIATE`. `NL80211_CMD_CONNECT`/`ROAM` sendet nur der Kernel bei Treibern mit interner SME (FullMAC). `NL80211_CMD_DEL_STATION` betrifft AP-/Mesh-Betrieb und ist für einen Client **nicht** relevant (Vorversion falsch). Beacon-Loss kommt über CQM: `NL80211_CMD_NOTIFY_CQM` mit verschachteltem `NL80211_ATTR_CQM`, darin das Flag `NL80211_ATTR_CQM_BEACON_LOSS_EVENT` — **Korrektur** der Zwischenfassung, die `NL80211_CQM_BEACON_LOSS_EVENT` nannte (diesen Namen gibt es nicht; der Enum-Wert `NL80211_CQM_RSSI_BEACON_LOSS_EVENT` ist im Header als „reserved, never sent“ markiert). Ob ein Treiber das Ereignis sendet, hängt von seiner CQM-Unterstützung ab. Ergänzend `wpa_supplicant`-Control-Socket (`/run/wpa_supplicant/<iface>`, `ATTACH`; Events `CTRL-EVENT-DISCONNECTED … reason=… locally_generated=…`, `CTRL-EVENT-CONNECTED`) für Reason-Code und Auth-Details; Zugriff erfordert Gruppe/Rechte, Fallback auf reine nl80211-Events. DHCP via D-Bus (`org.freedesktop.NetworkManager`) oder Lease-Files (NetworkManager bzw. `systemd-networkd`).

**Umgesetzt (`backend-linux`):** `AUTHENTICATE`/`ASSOCIATE`/`CONNECT`/`ROAM`/`DISCONNECT`/`DEAUTHENTICATE`/`DISASSOCIATE`/`PORT_AUTHORIZED`/`NOTIFY_CQM` aus der Gruppe `mlme`, gefiltert auf das gewählte Interface. Reason-Code bei Deauth/Disassoc aus dem Frame (Bytes 24–25, Little-Endian); „vom AP gesendet“ ⇔ Sender-MAC = BSSID. Ein Wechsel auf einen anderen AP gilt als **Roam**, wenn der Client noch assoziiert war oder das Verlassen höchstens 5 s zurückliegt (dann mit dem Grund des Verlassens), sonst als frische Verbindung.

**Roam-Dauer bleibt unter Linux vorerst leer (`None`) — Absicht.** Die Kernel-Ereignisse enden mit der Assoziation; der 4-Way-Handshake läuft danach über Control-Port-Frames und ist nur bei Treibern mit Handshake-Offload als `PORT_AUTHORIZED` sichtbar. Eine so gemessene „Dauer“ wäre nur die Assoziationsphase und würde die FT-Heuristik (E, <100 ms) falsch auslösen. Stattdessen erscheint die Assoziationsphase als Textereignis („Assoziationsphase 30 ms (ohne 4-Way-Handshake)“). Eine handshake-inklusive Dauer liefert erst der `wpa_supplicant`-Control-Socket (`CTRL-EVENT-CONNECTED`) — Roadmap.

**Scan/Verbindung:** `GET_SCAN` (Dump des Kernel-Caches; löst keinen Scan aus), IEs aus `INFORMATION_ELEMENTS` (zuletzt empfangener Frame, Beacon *oder* Probe-Response), Rückfall `BEACON_IES`. Einträge ohne dBm-Wert (nur 0–100-Skala) werden ausgelassen statt umgerechnet. Signal der Verbindung: letzter Frame → gleitender Mittelwert → Scan-Eintrag. Retries/Beacon-Loss: Stationszähler, **kumulativ seit Assoziation** (fallen beim Roam auf 0). DNS: `/etc/resolv.conf`; zeigt es nur auf den lokalen Stub (127.0.0.53), werden die Upstream-Server aus `/run/systemd/resolve/resolv.conf` genommen — Pro-Interface-DNS ist damit nicht abgedeckt. DHCP-Lease, Proxy und WPAD: siehe A3.

**Erste Hardware-Prüfung (empfohlen, noch nicht erfolgt):** Parallel zum Tool `sudo iw event -t` laufen lassen und die Ereignisfolge beim Roamen vergleichen; `iw dev <if> scan dump` und `iw dev <if> station dump` gegen Scan-Tab bzw. Signal/Rate/Retries prüfen. Offen ist insbesondere, ob das Abonnieren von `mlme` ohne Root geht (sonst `PermissionDenied` ⇒ Polling-Fallback, Roam ohne Grund) und welche der beiden Ereignisfamilien (SoftMAC/FullMAC) das jeweilige Gerät liefert.

**Android:** `ConnectivityManager.NetworkCallback` **plus** `WifiManager`-Broadcasts (`SUPPLICANT_STATE_CHANGED_ACTION`, `NETWORK_STATE_CHANGED_ACTION`). Diese müssen **zur Laufzeit** registriert werden (ab API 26 sind Manifest-Registrierungen für implizite Broadcasts unzulässig). `connectivity_plus` o. Ä. liefern keine ReasonCodes; eigene JNI-Anbindung ist erforderlich. Deprecation-Status der einzelnen Broadcast-Konstanten je Ziel-API prüfen.

**Umgesetzt (`backend-android`) – weicht von der Zeile darüber ab:** die App hat keinen Java-Code, und `NetworkCallback` und `BroadcastReceiver` sind abstrakte Klassen, die einen brauchen. Die Ereignisse werden deshalb aus **alle 250 ms abgefragten `WifiInfo`-Momentaufnahmen** (Supplicant-Zustand, BSSID) abgeleitet. Zuordnung: BSSID-Wechsel bei bestehender Verbindung → *Roam*; ein kurzer Abbruch (≤ 1,5 s), der an einem anderen Access Point endet → *Roam*, am selben → nichts; ein längerer Abbruch → *Disconnect* (mit dem Zeitpunkt des Beginns), die Rückkehr → *Connect*; jeder Wechsel des Supplicant-Zustands (ASSOCIATING, FOUR_WAY_HANDSHAKE, …) → ein Text-Ereignis. **Folgen, als Lücken ausgewiesen:** keine *Roam-Dauer* (250 ms Auflösung ist für die FT-Heuristik zu grob, sie bleibt leer), kein *Reason-Code* (Android gibt Apps keinen), und zwei Wechsel innerhalb eines Intervalls verschmelzen. Ein kleiner Java-Helfer (Receiver und Callback als DEX-Datei) würde Push-Ereignisse und Dauern liefern – Roadmap.

**Standortberechtigung.** Android ersetzt WLAN-Name und BSSID durch Platzhalter und verweigert die Scan-Liste, bis die App den **genauen** Standort (`ACCESS_FINE_LOCATION`) benutzen darf **und** der System-Standortschalter an ist. Das Backend fragt einmal beim Start (Systemdialog, vom nativen Thread aus angefordert; danach höchstens zweimal, im Abstand von 45 s; nach zwei Ablehnungen zeigt Android den Dialog nicht mehr) und sagt in der UI, was fehlt und was zu tun ist. Die App liest nie die Position.

**Erste Android-Prüfung (empfohlen, noch nicht erfolgt):** alles hier wurde nach Dokumentation geschrieben und typgeprüft, nie ausgeführt.
1. App installieren und starten: erscheint der Standortdialog? Zeigen sich nach Erlauben des *genauen* Standorts SSID, BSSID, Signal, Kanal, Band und Link-Raten (keine Meldung „Android hides the Wi-Fi name“)? Erscheint der Dialog nie (er wird vom nativen Thread angefordert), die Berechtigung in den Systemeinstellungen erlauben.
2. WLAN-Standard und die *k/v/r*-Chips (Android 11 / API 30 und neuer). Bei `ScanResult.InformationElement.getBytes()` wird **angenommen, dass die Extension-ID** von Element 255 **nicht enthalten ist**; erscheinen bekannte Wi-Fi-6-Access-Points als Wi-Fi 5, stimmt die Annahme nicht (`ie::assemble`).
3. Das Alter der Access Points in der Liste (`ScanResult.timestamp` gegen `SystemClock.elapsedRealtime()`): plausibel oder leer? Android scannt nur alle paar Minuten; nichts löst einen Scan aus.
4. Zwischen zwei Access Points einer SSID laufen: wird jeder Wechsel binnen etwa einer Sekunde als Roam protokolliert? WLAN aus- und einschalten: Disconnect nach etwa 1,5 s, danach Connect?
5. Online-Check bei **eingeschaltetem** Mobilfunk und einem WLAN ohne Internetzugang: er muss im WLAN scheitern, nicht über Mobilfunk gelingen (`android_setsocknetwork`, `android_getaddrinfofornetwork`).
6. Details-Karte: IPv4/IPv6, Gateway, DNS, DHCP-Server (Link-Eigenschaften ab API 30, sonst `DhcpInfo`), Proxy; die Tooltips sagen, worauf jeder Wert beruht.
7. Zählerkarte: Durchsatz während eines Downloads (aller nicht-mobiler Verkehr des Geräts); die übrigen Zähler müssen mit Grund „nicht messbar“ zeigen.

#### A2 · Passiver Wi-Fi-Scan

**Was:** Regelmäßige Auswertung der **vom Betriebssystem bereits gesammelten** Scan-Ergebnisse, ohne selbst Scans auszulösen.

**Warum:** Grundlage für Kanalauslastung, Nachbarschaftsanalyse, Capability-Erkennung — und ein aktiver Scan würde genau das Roaming-Verhalten verfälschen, das untersucht werden soll (Kernaussage von NetHawk).

**Präzisierung:** „Passiv“ heißt hier *wir lösen nichts aus*. Die gelesenen Daten stammen aus den ohnehin laufenden OS-Scans, die ihrerseits aktive Probe-Requests enthalten können. Außerdem ist der Cache **veraltet**: Das Alter je Eintrag ist anzuzeigen (Linux `NL80211_BSS_SEEN_MS_AGO`, Windows `WLAN_BSS_ENTRY`-Zeitstempel) und zu alte Einträge auszublenden *(neu)*.

**Access Points der verbundenen SSID werden gemerkt (0.4.2).** Der Kernel wirft einen Scan-Eintrag etwa 30 s nach der letzten Sichtung weg, und die Liste fremder Netze folgt dem zu Recht. Die Liste der *Alternativen* der verbundenen SSID darf das nicht: gerade dann zählen Roaming-Kandidaten. Der Monitor behält deshalb jeden Access Point der verbundenen SSID 30 min lang, mit dem Zeitpunkt, zu dem das Betriebssystem ihn zuletzt sah (`SEEN_MS_AGO`; eine neuere Sichtung ersetzt eine ältere, nie umgekehrt). Die Kartenkopfzeile sagt „Alternatives last scanned N s ago“; jede Zeile zeigt ihr eigenes Alter (Spalte „Last seen“, bei schmaler Breite „seen N s ago“), und ein Signalwert, der älter als 60 s ist, wird gedämpft, weil er die Gegenwart nicht mehr beschreibt. Eine andere SSID beginnt eine neue Liste; eine kurze Trennung behält sie.

**Windows:** `WlanGetNetworkBssList` — liefert `WLAN_BSS_ENTRY` inkl. roher IE-Payload (`ulIeOffset`/`ulIeSize`). `WlanScan` wird **nicht** aufgerufen.

**Linux:** `NL80211_CMD_GET_SCAN` (Dump des Caches, bevorzugt) via Netlink; `iw dev <iface> scan dump` als Fallback (Ausgabe parsen). Ein `TRIGGER_SCAN` (benötigt `CAP_NET_ADMIN`) wird nie gesendet.

**Android:** `WifiManager.getScanResults()` liefert die zuletzt vom System gesammelten Ergebnisse. `startScan()` ist gedrosselt (Foreground: 4 Scans / 2 min) und aktiv; es ist daher nur über eine ausdrücklich beschriftete, standardmäßig **aus** stehende Schaltfläche „Scan anstoßen (aktiv)“ erreichbar. Kein Umgehen der Limits.

**Umgesetzt (`backend-android`):** nur `getScanResults()` – es wird **nie ein Scan angestoßen** (die optionale aktive Schaltfläche „Scan anstoßen“ aus dem Absatz darüber gibt es nicht). BSSID, SSID, Pegel, Frequenz und `timestamp` (Alter) aus den `ScanResult`-Feldern; ab **API 30** die Information Elements (`getInformationElements()`, für `core::ie_parser` wieder in rohe TLV-Bytes zusammengesetzt) und `getWifiStandard()`; unter API 30 oder bei leerer Liste bleiben *k/v/r* „nicht messbar“. Die Liste wird höchstens alle 5 s gelesen (viele JNI-Aufrufe), das Alter zwischengespeicherter Einträge wird entsprechend fortgeschrieben.

#### A3 · Verbindungs- und Netzwerk-Details

**Was:** SSID, BSSID, IPv4/v6, Gateway, DNS, MAC, Subnetz, DHCP-Server und Lease-Zeiten, Proxy/WPAD, Kanal, Band, WLAN-Standard (bis Wi-Fi 7, Wi-Fi 8 vorgesehen), Rx/Tx-**Link**raten als aktueller Snapshot.

**Verbindungskarte (0.8.11, 0.8.12):** zeigt SSID, BSSID, Signal, Kanal/Band, Standard, Link-Rate, den RSSI-Graphen und die Zähler; die Adressen stehen im Netzwerkprofil, und die aktiven Checks haben eine eigene Karte (D1, D3). Jeder Wert hat einen Tooltip. „Channel / band“ ergänzt die Bänder, auf denen das Netz gerade angeboten wird: Access Points der verbundenen SSID, in der letzten Minute gesehen, je Band gezählt, das benutzte Band hervorgehoben. Das sagt, wohin ein Roam führen könnte, nicht welche Bänder der Adapter unterstützt (wird nicht gelesen; die PHY-Fähigkeiten wären auf jeder Plattform eine neue Abfrage über nl80211 / Native Wifi / `WifiManager`).

**Warum:** Basis-Kontext für jedes Ereignis. Link-Raten (PHY) sind nicht Durchsatz (siehe C1) und werden getrennt beschriftet.

**Windows:** `WlanQueryInterface` (`wlan_intf_opcode_current_connection`), `GetAdaptersAddresses`; Proxy/WPAD aus der WinHTTP-/WinINET-Konfiguration.

**Umgesetzt (`backend-windows`):** SSID/BSSID/PHY-Typ/Raten aus der aktuellen Verbindung; RSSI aus dem eigenen Opcode, sonst aus dem BSS-Eintrag des verbundenen AP, sonst „nicht messbar“; Kanal und Band aus dem BSS-Eintrag (Mittenfrequenz in kHz), mit der Kanalnummer als Rückfall; Adressen, Gateways, DNS und Subnetz aus `GetAdaptersAddresses`; DHCP (an/aus) aus demselben Aufruf, **Server und Lease-Zeiten aus `GetAdaptersInfo`** (nur IPv4). Proxy: WinINET-Einstellungen des aktuellen Benutzers (`WinHttpGetIEProxyConfigForCurrentUser`: Auto-Erkennung, PAC-URL, manuelle Liste, Ausnahmen) und der maschinenweite WinHTTP-Proxy; Zugangsdaten in einer Proxy-URL werden maskiert. **WPAD über DHCP-Option 252 ist unter Windows passiv nicht lesbar** und bleibt „nicht messbar“ (mit Hinweis); angezeigt wird stattdessen das *Auto-Detect*-Flag der WinINET-Einstellungen.

**Linux:** `netdev`-Crate (Adapterdaten), `/etc/resolv.conf` bzw. `resolvectl`; Signal/Rate aus `NL80211_CMD_GET_STATION`/`iw dev <iface> link`.

**Linux — DHCP-Lease (implementiert, `crates/backend-linux/src/{dhcp,rtnl,exec}.rs`):** Der Kernel hat keine „Lease“-API; die Lease liegt im DHCP-Client, dessen Dateien und Werkzeuge je Distribution verschieden sind. Deshalb werden zwei Arten von Quellen kombiniert:

1. **Adresslebensdauer im Kernel (clientunabhängig, ohne Root):** `RTM_GETADDR` über NETLINK_ROUTE, dieselben Daten wie `ip -s addr`. Ein DHCP-Client installiert die Adresse mit *endlicher* `valid_lft` (= Restlaufzeit der Lease) und erneuert sie beim Renew; eine statische Adresse ist „forever“. Daraus folgen **expires** (jetzt + Restlebensdauer) und **obtained** (Zeitpunkt, zu dem die Lebensdauer zuletzt gesetzt wurde = letzte Vergabe/Erneuerung; Kernel-Zeitstempel in 1/100 s seit Boot, überlaufsicher) sowie *DHCP = enabled*. Das ist ein Schluss aus einer Kernel-Tatsache — eine endliche Lebensdauer setzt nur ein Lease-verwaltender Client — und der Tooltip sagt das. Eine Adresse ohne Lebensdauer kann statisch *oder* eine unendliche Lease sein und ergibt deshalb nie „static“.
2. **Client-Quellen**, erster Treffer gewinnt, für **DHCP-Server** und **Option 252**: (1) systemd-networkd `/run/systemd/netif/leases/<ifindex>`, (2) NetworkManager `nmcli -t device show <if>` (`DHCP4.OPTION[…]`, exaktes `expiry`), (3) `dhcpcd -U <if>`, (4) ISC-`dhclient`-Lease-Dateien. Eine Client-Lease zählt nur, wenn ihre Adresse eine der aktuellen Adressen des Interfaces ist (Schutz vor veralteten Dateien). Client-Werte haben Vorrang vor Kernel-Werten; der Kernel füllt Lücken (z. B. hat die networkd-Datei keine Zeitstempel — „obtained“ ist ihre Änderungszeit, und eine Lebensdauer in der Vergangenheit heißt „erneuert“, dann liefert der Kernel das Ablaufdatum).

Jede Quelle meldet, **warum sie nichts hatte** (nicht installiert, keine Datei, Exit-Status, Adressabweichung, nicht lesbar). Die UI zeigt das als Tooltip an *DHCP* / *DHCP server* (gepunktet unterstrichen), damit „nicht messbar“ nie stumm bleibt. Hilfsprogramme laufen mit 2 s Timeout und `LC_ALL=C`; ihre Ausgabe wird parallel gelesen, damit große Ausgaben nicht wie ein Hänger wirken. Ergebnis 20 s gecacht. **Nicht gegen echte NetworkManager-/networkd-/dhcpcd-Installationen geprüft.**

**Proxy und WPAD (dreiwertig):** `NetworkDetails.proxy`/`wpad` sind `Option<Option<String>>` — äußeres `None` = nicht messbar, `Some(None)` = gemessen, keiner konfiguriert, `Some(Some(url))` = konfiguriert.

**Linux — Proxy (`crates/backend-linux/src/proxy.rs`):** Linux kennt keine einzelne systemweite Proxy-Einstellung, daher werden drei Stellen gelesen: (1) Umgebungsvariablen `http_proxy`/`https_proxy`/`ftp_proxy`/`all_proxy` dieses Prozesses, (2) GNOME `gsettings list-recursive org.gnome.system.proxy` (Modus none/manual/auto; auto mit leerer URL = WPAD-Autoerkennung), (3) KDE `[Proxy Settings]` in `~/.config/kioslaverc` (Typ 0 keiner, 1 manuell, 2 PAC, 3 WPAD, 4 Umgebung). Sind alle leer, lautet der Wert **„none“** — eine Aussage nur über diese Stellen; ein Proxy, der in einer einzelnen Anwendung (z. B. im Browser) eingestellt ist, bleibt unsichtbar, und der Tooltip am Label *Proxy* listet auf, was geprüft wurde, und sagt das. Zugangsdaten in Proxy-URLs werden maskiert (`***@`). 30 s gecacht.

**WPAD:** gezeigt wird die per **DHCP-Option 252** angekündigte URL. „none via DHCP“ wird nur behauptet, wo die Quelle sagt, dass die Option angefragt wurde (NetworkManager listet `requested_wpad`); sonst bleibt der Wert „nicht messbar“. DNS-basierte Suche (`wpad.<domain>`) bräuchte eine aktive DNS-Anfrage und wird nicht geprüft. In der UI erklärt ein Tooltip am Label „WPAD“ das Protokoll.

**Adresslisten („none“ vs. „nicht messbar“):** IPv4 (alle Adressen des Interfaces, nicht nur die erste) und IPv6 stehen als getrennte Zeilen in der Netzwerkprofil-Karte. Eine leere Liste ist **als leer gemessen** und wird als „none“ gezeigt — in Warnfarbe bei IPv4, Gateways und DNS (keine IPv4-Adresse ist ein Befund), gedämpft grau bei IPv6 (fehlt oft zu Recht); „nicht messbar“ bleibt Werten vorbehalten, die die Plattform nicht liefern kann.

**Android:** `WifiInfo` für RSSI, Frequenz, Link-Rx/Tx-Rate und PHY-Standard (versionsabhängig); IP/Gateway/Subnetz/DNS aus `LinkProperties`. **Ohne Standortberechtigung (und ohne aktivierte Standortdienste) liefert Android Platzhalter** (`<unknown ssid>`, `02:00:00:00:00:00`); die UI muss das als „Berechtigung fehlt“ ausweisen statt als Wert.

**Umgesetzt (`backend-android`):** `WifiInfo` (`getConnectionInfo()`, seit API 31 veraltet, aber überall vorhanden und ohne Java-Callback-Klasse): SSID, BSSID, RSSI, Frequenz, Senderate (`getTxLinkSpeedMbps`, sonst `getLinkSpeed`), Empfangsrate (ab API 29), PHY-Standard (ab API 30; fehlende Werte kommen aus dem Scan-Eintrag desselben Access Points, und ohne jede Quelle zeigt der Standard den niedrigsten Wert des Modells „a/b/g“). Die Signalqualität nutzt dieselbe Skala wie die anderen Backends. Adressen, Gateways, DNS, Proxy und ab API 30 der DHCP-Server kommen aus den `LinkProperties` des WLAN-Netzes; `DhcpInfo` ergänzt auf älteren Versionen den Server und die **Lease-Länge** (im Tooltip). **Lease-Beginn/-Ablauf, MAC-Adresse und WPAD sind für Apps nicht verfügbar** und bleiben „nicht messbar“ / „hidden by Android“; „DHCP: ja“ erscheint nur, wenn ein DHCP-Server gemeldet wurde (fehlender Server beweist keine statische Adresse). Ob `LinkProperties.getDhcpServerAddress()` auf jeder Version für Apps aufrufbar ist, ist ungeprüft; der Code fällt auf `DhcpInfo` zurück.

---

### B — Fehlmessung (Fehlerzähler & Ursachen)

#### B1 · Link-Layer-Fehlerzähler

**Was:** `rx_errors`, `tx_errors`, `rx_dropped`, `tx_dropped`, `retries`, `beacon_loss` als kumulative Zähler, mit Delta-Bildung pro Poll-Intervall.

**Warum:** Ohne diese Zähler ist „Fehlmessung“ nur „Link war weg“ — die Ursache bleibt unsichtbar.

**Hinweis (neu):** Die Funk-Zähler (`retries`, `beacon_loss`) sind **je Assoziation** und werden beim Roam bzw. Reconnect zurückgesetzt. Delta-Bildung muss Zähler-Resets tolerieren (im Code: `saturating_sub` ⇒ 0 statt Unterlauf; ein Reset darf nicht als „0 Retries“ gewertet werden, wenn die Quelle wechselt — offen).

**Windows:** `GetIfTable2` (`MIB_IF_ROW2.InErrors/OutErrors/InDiscards/OutDiscards`). Retries nur über WLAN-Event-Log ableitbar.

**Umgesetzt (`backend-windows`):** `GetIfEntry2` für den gewählten Adapter (Fehler und Verworfene). Retries und Beacon-Loss: **nicht messbar** (keine Zähler; das WLAN-AutoConfig-Protokoll wird nicht gelesen).

**Linux:** `/sys/class/net/<iface>/statistics/{rx_errors,tx_errors,rx_dropped,tx_dropped}`. **Korrektur:** Retries und Beacon-Verluste kommen zuverlässig aus nl80211-Stationsinfo (`NL80211_CMD_GET_STATION`: `tx retries`, `tx failed`, `beacon loss`; auf der Kommandozeile `iw dev <iface> station dump`). `/proc/net/wireless` (Felder `retry`, `missed beacon`) ist ein Wireless-Extensions-Relikt und wird von vielen nl80211-Treibern nicht befüllt — nur als Fallback.

**Android:** **Eingeschränkt.** `TrafficStats.getUidRxBytes/getUidTxBytes` liefern App-Durchsatz, `getTotalRxBytes/getTotalTxBytes` geräteweite Summen über alle Interfaces; Interface-Fehler gibt es nicht. `WifiInfo` exponiert keine Fehlerzähler. `NetworkStatsManager` (mit `PACKAGE_USAGE_STATS`) erlaubt aggregierte Byte-Zählung, aber keine Fehlerraten. Als dokumentierte Lücke führen.

**Umgesetzt (`backend-android`):** nur Byte-Zähler; Interface-Fehler, Verworfene, Retries und Beacon-Loss sind **nicht messbar** (keine solche Quelle für Apps).

#### B2 · Disconnect- und Roam-Ursachen

**Was:** ReasonCode und Source-BSSID bei jedem Disconnect/Roam, soweit verfügbar.

**Warum:** „Roam“ ist keine Ursache; „Roam wegen schwachem Signal, ausgelöst durch AP-BTM“ ist eine.

**Wichtig (neu):** Reason-Codes aus **verschiedenen Zahlenräumen sind nicht vergleichbar.** Windows `WLAN_REASON_CODE` ist ein Microsoft-Enum; der IEEE-802.11-Reason-Code (z. B. 15 = 4-Way-Handshake-Timeout) ist etwas anderes. Das Modell trägt deshalb `ReasonDomain { Ieee80211, WindowsWlan, AndroidSupplicant }`; CSV: `reason_domain` + `reason_value`.

**Windows:** ReasonCode direkt im WLAN-AutoConfig-Event.

**Linux:** `NL80211_ATTR_REASON_CODE` (DEAUTHENTICATE/DISASSOCIATE/DISCONNECT) und `wpa_supplicant`-Event `CTRL-EVENT-DISCONNECTED reason=`; `locally_generated` unterscheidet „Client hat getrennt“ von „AP hat getrennt“.

**Android:** **Weitgehend nicht verfügbar.** **Korrektur:** `EXTRA_SUPPLICANT_ERROR` ist in der Doku/den API-Bindings als veraltet markiert; benannt ist nur `ERROR_AUTHENTICATING` — `ERROR_ASSOCIATING` aus der Vorversion ist nicht belegt. Vollständige Disconnect-ReasonCodes sind über öffentliche APIs nicht verfügbar; `NetworkCallback.onLost` gibt keinen ReasonCode mit. Dokumentierte Lücke; der `SupplicantState`-Wechsel (DISCONNECTED → AUTHENTICATING) wird dennoch als Ereignis erfasst.

**Umgesetzt (`backend-android`):** Disconnects tragen **keinen Reason-Code** (`reason: None`); wie sie erkannt werden, steht in A1.

#### B3 · Korrelation um Ereignisse

**Was:** Für jedes Roaming-`DiagEvent` ein Fenster (Default 10 s vor dem Ereignis) mit Delta der Zähler und letztem RSSI.

**Warum:** Einzelzähler sind wertlos; erst die Korrelation zeigt Ursachenmuster.

**Alle Plattformen:** `Correlator` in `core`, plattformneutral, mit synthetischen Ereignissen getestet.

#### B4 · Anomalie- und Baseline-Erkennung

**Was:** Gleitender Median über das Baseline-Fenster (Default 5 min); Abweichung über konfigurierbarer Schwelle erzeugt eine Anomalie.

**Umgesetzt:** Roam-Dauer > 3 × Median (mindestens 300 ms) und RSSI-Einbruch ≥ 15 dB gegenüber Median. **Offen:** RTT, Loss, Retries-Rate (setzt echte Quellen voraus).

**Warum:** „Fehler“ ist ohne Referenz nicht definierbar.

---

### C — Passive Performance-Messung

#### C1 · Durchsatz aus kumulativen Byte-Zählern

**Was:** `rx_bytes`/`tx_bytes` zu zwei Zeitpunkten → Bit/s. Nur Differenzbildung, kein eigener Traffic.

**Warum:** Tatsächlich erlebter Durchsatz statt Link-Layer-Rate.

**Windows:** `GetIfTable2` (`InOctets`, `OutOctets`). **Linux:** `/sys/class/net/<iface>/statistics/{rx_bytes,tx_bytes}`.

**Umgesetzt (`backend-windows`):** `GetIfEntry2` (`InOctets`/`OutOctets`) für den gewählten Adapter, gelesen über Interface-GUID → LUID → Index.

**Android:** `TrafficStats` — app- bzw. geräteweit, nicht interface-bezogen; als Näherung kennzeichnen (nur aussagekräftig, wenn Mobilfunk inaktiv ist).

**Umgesetzt (`backend-android`):** geräteweit `TrafficStats.getTotalRxBytes/TxBytes` **minus** `getMobileRxBytes/TxBytes` = aller nicht-mobiler Verkehr. Im WLAN ist das der WLAN-Verkehr, solange nicht zusätzlich Ethernet oder ein Tethering genutzt wird; der Tooltip der Zählerkarte sagt das.

#### C2 · TCP-RTT und Retransmits aus echten Flows

**Was:** RTT (Median) und Retransmit-Rate aus aktiven TCP-Verbindungen.

**Warum:** Einzige echte Latenz-Metrik, ohne selbst Traffic zu erzeugen.

**Interpretationshinweis (neu):** Die RTT einer Verbindung enthält den Weg bis zum **Gegenüber** (oft im Internet), nicht nur die WLAN-Strecke. Für eine WLAN-Aussage Flows zum Gateway/ins LAN bevorzugen und den Median über viele Flows bilden.

**Windows:** `GetPerTcpConnectionEStats` mit `TcpConnectionEstatsPath` (`SmoothedRtt` in `TCP_ESTATS_PATH_ROD_v0`). **Korrektur:** Das Aktivieren der Statistik je Verbindung (`SetPerTcpConnectionEStats`) erfordert Administratorrechte. Retransmits global: `GetTcpStatisticsEx2` → Feld `dwRetransSegs` (Vorversion: `dwRetransmittedSegments`, existiert nicht).

**Umgesetzt (`backend-windows`):** nur, wenn das Programm als **Administrator** läuft (sonst sagt die Zählerkarte es, und die Werte bleiben „nicht messbar“). `GetExtendedTcpTable` (IPv4 und IPv6, aufgebaute Verbindungen) wird über die lokale Adresse dem Adapter zugeordnet; höchstens 256 Verbindungen je Messpunkt; die Erfassung wird für eine Verbindung beim ersten Sehen eingeschaltet (`SetPerTcpConnectionEStats`, Path und Data), ihre Werte beginnen daher mit dem nächsten Messpunkt. RTT = Median der geglätteten RTTs der Verbindungen, die in den letzten 10 s ein neues Sample hatten; Retransmits = wiederholte Segmente (`PktsRetrans`) ÷ gesendete Datensegmente (`DataSegsOut`) über dieses Fenster, erst ab 20 Segmenten angezeigt (dieselben Regeln wie unter Linux). Das globale `GetTcpStatisticsEx2` wird nicht benutzt.

**Linux (implementiert):** `NETLINK_SOCK_DIAG` (`SOCK_DIAG_BY_FAMILY`, `INET_DIAG_INFO` = `tcp_info`; dieselbe Schnittstelle wie `ss -ti`), IPv4 und IPv6, **keine Rechte nötig**. Verbindungen werden über ihre **lokale Adresse** dem Interface zugeordnet; IPv4-gemappte IPv6-Adressen zählen als IPv4. **RTT** = Median des geglätteten RTT aller aufgebauten Verbindungen, die in den letzten 10 s ein ACK bekamen (ruhende Verbindungen behalten einen alten Wert, der in die Irre führen würde). **Retransmits** = Σ Δ`total_retrans` / Σ Δ`segs_out` je Verbindung über ein 10-s-Fenster (eine langlebige Verbindung bringt nicht ihre ganze Vorgeschichte mit); weniger als 20 Segmente im Fenster ⇒ kein Prozentwert („too little traffic“). Kernel vor 4.2 haben kein `segs_out`: der Wert ist dann unbekannt, nicht 0. Die Zählerkarte sagt, *warum* ein Wert fehlt („no TCP traffic“ / „too little traffic“ / Fehler); ein Tooltip nennt die Zahl der Verbindungen, auf der der Wert beruht.

**Android:** **Nicht öffentlich verfügbar.** Dokumentierte Lücke. Ersatz: Online-Check liefert RTT (D1), aber als **aktive** Metrik getrennt ausweisen.

**Umgesetzt (`backend-android`):** die Lücke wird als solche gezeigt (`Unsupported`: „Android gives apps no public access to TCP statistics“).

#### C3 · DNS-Latenz aus tatsächlichen Resolver-Aufrufen — **in 0.8.12 entfernt**

Die passive DNS-Latenz (Median der gesehenen Antworten) wurde zusammen mit allem entfernt, was nur für sie gebaut war: der Leser des Windows-DNS-Client-Ereignisprotokolls (Events 3006/3008, der erhöhte `wevtutil`-Schalter, die Installer-Option `/DNSLOG`), der Linux-Paket-Socket mit BPF-Filter und die `CAP_NET_RAW`-Behandlung (`early_init`, Ablegen der Capability, Prüfung der Datei-Capability), der Button „Enable DNS measurement“ mit Polkit-Dialog und Neustart-Mechanismus, die `.deb`-/Arch-Abhängigkeiten von `pkexec` und `libcap`, das Beispiel `dns_check` und das Modul `lifecycle`. Sie brauchte auf beiden Plattformen erhöhte Rechte und sagte wegen des Resolver-Caches nur, wie weit der Resolver weg ist. Der aktive DNS-Check (D3) misst gecachte und ungecachte Lookups je DNS-Server ohne jedes Privileg. `PerformanceSample` trägt nur noch TCP-Werte; die Zählerkarte hat keinen DNS-Eintrag mehr. Die Nummerierung C1, C2, C4 … bleibt.

---

### D — Aktive Prüfung (bewusst getrennt)

#### D1 · HTTP-Online-Check

**Was:** HTTP-Request gegen konfigurierbare URL (Default: `http://connectivitycheck.gstatic.com/generate_204`), strikt an den gewählten Adapter gebunden (A0).

**Auslöser (präzisiert):** (1) **automatisch nach jedem AP-Wechsel** — das ist das NetHawk-Kernverhalten und der Default — **und seit 0.4.2 auch für die erste Verbindung**: beim Programmstart (bzw. Adapterwahl) und nach jeder neuen Verbindung (nach echtem Verbindungsabbruch oder bei Wechsel auf eine andere SSID). Eine Verbindung wird auf mehreren Wegen gemeldet (Zustandswechsel, Connect-Event, Roam), daher werden Wiederholungen innerhalb von 10 s verworfen; der Check wartet, bis das Interface eine IPv4-Adresse hat (plus 1 s, höchstens 20 s), weil ein Check vor Abschluss von DHCP nur einen falschen Fehlschlag melden würde. Eine Lücke unter 3 s gilt als Roam-Übergang, nicht als neue Verbindung. Check-Liste und Log nennen den Auslöser („at start“, „after connect“, „after roam“, „manual“). (2) manuell (Button „Check“ der Online-Check-Karte); (3) optional periodisch (Default 5 s, nicht 500 ms). Die Vorversion kannte nur den periodischen Modus. Nach einem Roam ist mit Verzögerung durch DHCP/ARP im neuen Subnetz zu rechnen; ein einzelner Fehlschlag direkt nach dem Wechsel ist daher mit kurzer Wiederholung (z. B. bis 3 Versuche in 5 s) zu bestätigen, bevor der AP rot markiert wird (offen).

**Warum:** Beantwortet „komme ich gerade raus?“ und entlarvt „Black-Hole-APs“ (gutes Signal, aber kein VLAN/Gateway). Ist per Definition **nicht passiv** — deshalb eigene Achse.

**Ausgabe:** `ProbeOutcome`-Enum statt `bool`:

```rust
pub enum ProbeOutcome {
    Ok { rtt_ms: u32 },
    DnsError { duration_ms: u32 },
    TcpRefused { duration_ms: u32 },
    TlsError { duration_ms: u32, detail: String },
    Timeout { after_ms: u32 },
    HttpError { status: u16, rtt_ms: u32 },
}
```

**Implementierung:** blockierender HTTP-Client im eigenen Thread (kein `tokio` im Kern). Seit 0.5.0 liegt der HTTP-Code selbst (URL-Zerlegung, Namensauflösung, Anfrage, Status, Einordnung) in `core::http_probe` und wird gemeinsam genutzt; Linux (`SO_BINDTODEVICE`) und Windows (`IP_UNICAST_IF`) liefern nur, wie ein Socket verbunden wird. Eine Bindung an das Interface erfordert Zugriff auf den Socket (`socket2`/plattformspezifisch); ein High-Level-Client allein genügt nicht überall (A0). Die Wahl des Clients ist offen.

**UI-Anforderung:** Eigene Karte „Online check“ mit dem Badge „ACTIVE“ in der Aktiv-Farbe (Orange), klar getrennt von der passiven Timeline (bis 0.8.11 hatte die Karte zusätzlich einen orangen Rahmen und das Badge „ACTIVE · generates traffic“). **Kein Eintrag im passiven CSV-Log;** `*_roaming.csv` verweist über `session` + `run` (und die `probe_id` des HTTP-Checks) auf die Checks.

#### D2 · ICMP-Ping (optional, Erweiterung)

**Was:** Optional Ping zu konfigurierbarem Ziel. **Warum:** RTT ohne HTTP-Overhead; nützlich bei DNS-Verdacht.

**Windows:** `IcmpSendEcho2`. **Linux:** ICMP-Datagram-Socket (ohne Root, wenn `net.ipv4.ping_group_range` es erlaubt), Raw-Socket oder `ping`-Subprozess. **Android:** Nur via `ping`-Subprozess (`Runtime.exec`); ICMP-Raw-Sockets benötigen Root.

#### D3 · DNS-Check: gecacht vs. ungecacht

**Was:** Echter Verkehr besteht meist aus beliebten Namen, die der Resolver des Routers oder der Firma im Cache hat – 3–5 ms sagen, wie weit der Resolver weg ist, nicht was ein Lookup kostet, wenn er das Internet fragen muss. Der aktive Check fragt **jeden DNS-Server des Adapters direkt** (UDP Port 53, wie der HTTP-Check an den Adapter gebunden; höchstens drei Server, parallel) und misst je Server zwei Dinge: **ungecacht** – ein eindeutiger Name `wabbit-<zufall>.<domain>`, den kein Cache haben kann (die Antwort ist `NXDOMAIN`, für die Zeitmessung ebenso gut); **gecacht** – die Domain selbst, zweimal gefragt, die zweite Antwort zählt (eine positive Antwort, die jeder Resolver eben gecacht hat). Der Unterschied ist, was der Resolver upstream braucht. Ein Versuch je Abfrage, 2 s Timeout, kein Wiederholen: ein verlorenes Paket ist ein Ergebnis, nichts zum Verstecken.

**Die Domain** ist einstellbar (Vorgabe `google.com`). Sie braucht einen `A`-Eintrag an der Spitze, keinen Wildcard, eine **unsignierte** Zone und schnelle Namensserver: in einer signierten Zone kann ein validierender Resolver das `NXDOMAIN` aus gecachten `NSEC`-Einträgen selbst bauen (Aggressive Negative Caching, RFC 8198), und der Miss sähe wie ein Treffer aus. Die Domain selbst ist **nicht** der Name der Ungecacht-Messung: der Zufallsname ist eine *Subdomain* davon, die Anfrage wird also an die eigenen Namensserver der Domain weitergereicht – das ist der gemessene Upstream-Lookup (bei einem bloßen Zufallsnamen würden nur Root- oder TLD-Server gefragt, und eine signierte Root erlaubte aggressives Negative Caching). Die Domain selbst ist der Name der Gecacht-Messung.

**Wann und wo:** in der Karte **„Online check“** (Badge ACTIVE; seit 0.8.12 kein oranger Rahmen). Zwei Checkboxen, **HTTP** und **DNS** (`probe_enabled`, `dns_enabled`), wählen, welche Checks zu einem Online-Check gehören; ein Button **„Check“** führt die angehakten jetzt aus, gemeinsam (nichts angehakt: es läuft nichts, der Button ist gesperrt). Dieselben angehakten Checks laufen auch von selbst beim Start, nach jedem Connect und nach jedem AP-Wechsel. Was zusammen gestartet wird, teilt sich eine *Lauf*-Nummer, daher ist **eine Tabellenzeile ein Lauf**: *When* (Zeit, Auslöser, letzte drei Bytes der BSSID), *HTTP* (Ergebnis und Zeit, die URL im Tooltip) und *DNS* stehen nebeneinander, und man sieht, welche Checks parallel liefen; ein nicht angehakter Check zeigt „–“. **DNS-Spalte:** eine Zeile je DNS-Server (`#1`, `#2` … nur wenn es mehrere gibt; die Adresse steht im Tooltip): ein Punkt (grün: beide Antworten brauchbar; orange: die Zahlen sind zweifelhaft, z. B. NXDOMAIN-Umschreibung; rot: keine brauchbare Antwort) und *gecacht / ungecacht* in ms; eine fehlgeschlagene Antwort zeigt ihren Code (`timeout`, `SERVFAIL` …) statt einer Zahl. So sieht man ohne Extrazeilen, welcher von mehreren Servern geantwortet hat. Die Tabelle ist neueste zuerst; **30 Zeilen sind gleichzeitig sichtbar, ältere werden gescrollt** (die sichtbare Höhe wird aus den echten Zeilenhöhen gemessen, weil eine Zeile je DNS-Server eine Textzeile hat; der Zustand behält die letzten 200 Läufe). **Unten in der Karte:** die **URL** des HTTP-Checks und die **Domain** des DNS-Checks. Jeder Lauf ist außerdem eine Logzeile und geht in seine eigene CSV-Datei – HTTP in `*_active_probes.csv`, DNS in `*_active_dns.csv` (eine Zeile je Server: gecachte und ungecachte Zeit in ms, Antwortcodes, Hinweis). Eigene Achse: nie in den passiven Dateien. Die Verbindungskarte zeigt keine Check-Ergebnisse mehr.

**Was nicht versteckt wird:** Server auf Loopback (der `systemd-resolved`-Stub) und link-local-IPv6-Server werden aufgeführt, aber nicht gefragt (über den Adapter nicht erreichbar bzw. sie brauchen einen Scope). Eine Antwort auf einen Namen, den es nicht geben kann (NXDOMAIN-Umschreibung durch Resolver oder Provider, oder ein Wildcard in der Zone), wird markiert. `SERVFAIL`/`REFUSED` stehen als solche da, nie als Zeit. DoH/DoT werden nicht erfasst (nur klassisches DNS). **Plattformen:** Linux (`SO_BINDTODEVICE`, getestet), Windows (`IP_UNICAST_IF`) und Android (`android_setsocknetwork`) – die beiden letzten sind wie ihre HTTP-Gegenstücke geschrieben, wurden hier aber weder kompiliert noch ausgeführt.

---

### E — 802.11 k/v/r-Erkennung

#### E1 · Infrastruktur-Capabilities aus Beacon-IEs

**Was:** Pro BSSID: `supports_80211k`, `supports_80211v`, `supports_80211r` (mit Over-Air/Over-DS), abgeleitet aus Information Elements.

**Warum:** Passive, präzise Erkennung ohne eigene Assoziation; Grundlage für Roam-Qualitätsbewertung.

**IE-Zuordnung (korrigiert):**

| Feature | IE | Tag | Prüfung |
|---|---|---|---|
| 802.11k | RM Enabled Capabilities | 70 | Oktett 0: Bit 1 = Neighbor Report, Bit 4/5 = Beacon Passive/Active |
| 802.11v | Extended Capabilities | 127 | **Bit 19 = BSS Transition**, Bit 17 = WNM-Sleep-Mode |
| 802.11r | Mobility Domain | 54 | Präsenz + FT-Policy (Bit 0 = FT over DS) **und** ein FT-AKM in der RSN-IE (Tag 48) |
| 802.11r | MD IE in (Re)Assoc | — | **Nicht passiv** — nur aus Association-Frame |

Korrekturen gegenüber der Vorversion: (1) **Bit 22 ist nicht WNM-Sleep** (das ist Bit 17; Bit 22 = Multiple BSSID). Wer Bit 22 als 802.11v wertet, meldet falsch positive Ergebnisse. (2) Das Mobility-Domain-IE allein genügt nicht für „802.11r unterstützt“ (u. a. „Adaptive 11r“); der AP muss einen FT-AKM (OUI 00-0F-AC, Typ 3/4/9/13/16/17/19/25) anbieten. (3) Bits jenseits der Elementlänge gelten laut Standard als 0 („nicht angeboten“), nicht als „unbekannt“.

**Windows:** `WlanGetNetworkBssList` → `WLAN_BSS_ENTRY.ulIeOffset` / `ulIeSize` liefert rohe IE-Bytes. Parser (`core::ie_parser`) ist plattformneutral.

**Linux:** `NL80211_CMD_GET_SCAN` liefert `NL80211_BSS_INFORMATION_ELEMENTS` (bzw. `BEACON_IES`) pro BSS. Derselbe Parser. `iw`-Subprozess nur als Fallback.

**Android — Korrektur der Vorversion:** Ab **API 30** stellt `ScanResult.getInformationElements()` die Information Elements des Beacons als öffentliche API bereit (`ScanResult.InformationElement` mit `getId()`, `getIdExt()`, `getBytes()`). Damit ist direkte k/v/r-Auswertung **mit demselben Parser** möglich. Die Aussage „Nicht über öffentliche API verfügbar“ gilt nur noch für **API < 30** und für Geräte/Treiber, die eine **leere IE-Liste** liefern (herstellerabhängig — auf echten Geräten zu verifizieren). Nur in diesen Fällen: `NotMeasurable` und Rückfall auf E2. `ScanResult.capabilities` (Legacy-String), `getWifiStandard()` und `is80211mcResponder()` (Wi-Fi RTT, 802.11mc — **nicht** k/v/r) bleiben ungeeignet. Die Android-IE-Bytes enthalten ggf. nicht alle Elemente (z. B. fehlen je nach Gerät Teile des Beacons) — fehlendes IE ⇒ „nicht angeboten“ gilt hier nur, wenn die Liste nachweislich vollständig ist; im Zweifel `NotMeasurable` (offen, Gerätetest).

**Umgesetzt (`backend-android`):** siehe A2. Die Elementliste wird für den gemeinsamen Parser als `id, Länge, [Extension-ID,] Inhalt` wieder zusammengesetzt; die Behandlung der Extension-ID ist eine der Annahmen der ersten Android-Prüfung (A1).

#### E2 · Verhaltensbasierte Inferenz

**Was:** Aus beobachtetem Verhalten auf tatsächliche Nutzung von k/v/r schließen, wo direkte IE-Auswertung nicht möglich ist, und ergänzend dort, wo „unterstützt“ ≠ „wird genutzt“.

**Warum:** Fallback für Android API < 30/leere IE-Liste; auf allen Plattformen ergänzend (Vorversion: „für Android die einzige legale Option“ — überholt durch E1).

**Wichtige Einschränkung:** Neighbor Report Requests (802.11k) und BTM Requests (802.11v) sind Management-Frames, die die öffentlichen OS-APIs **nicht** exponieren. Eine Inferenz auf k-/v-Nutzung ist aus Client-Sicht daher **nicht** belastbar möglich — außer dort, wo Treiber/Supplicant-Logs sie zufällig protokollieren.

**Belastbare Heuristik (802.11r, timing-basiert, plattformübergreifend):** Roam-Dauer (Disconnect-/Roam-Event → neuer Connect) unter 100 ms ⇒ „vermutlich Fast Transition“; ab 200 ms ⇒ „vermutlich voller Handshake“; **100–199 ms bleibt bewusst unentschieden** (so im Code). Auswertung im `Correlator`, immer als **Inferenz** (`~FT`) gekennzeichnet. Grenzen: Event-Zeitstempel haben OS-abhängigen Jitter, und auch PMKSA-/Opportunistic-Key-Caching beschleunigt Roams ohne 802.11r.

**Plattformspezifisch:** 802.11v nur Linux, opportunistisch (`wpa_supplicant`-Debug-Log „Received BSS Transition Management Request“ bei hohem Log-Level); 802.11k: keine belastbare passive Quelle → Lücke.

> **Kritischer Punkt des gesamten Projekts.** Die Erkenntnis, dass 802.11k/v-*Nutzung* clientseitig nicht belastbar passiv inferierbar ist, ist die Stelle, an der die meisten WLAN-Diagnose-Tools implizit zu viel versprechen. Klare Kennzeichnung als „nicht messbar“ statt Pseudo-Genauigkeit ist ein Positionierungsmerkmal und gilt für UI-Texte, CSV-Schemata und Dokumentation gleichermaßen (siehe 1.6).

#### E3 · Client-Capability (Selbstauskunft)

**Was:** Was unterstützt das **eigene** Gerät? **Warum:** Infrastruktur-Support nützt nichts, wenn der Client nicht kann.

**Windows:** `netsh wlan show drivers` → Felder zu 802.11k/v/r parsen. **Achtung:** Die Ausgabe ist lokalisiert (deutsche Feldnamen) — locale-robust parsen oder `WlanGetInterfaceCapability` für PHY-Typen ergänzen; k/v/r selbst liefert diese API nicht.

**Linux:** `iw phy` → „Supported extended features“ enthält Hinweise auf `RRM`, `BSS_TRANSITION`, `FT`. Zusätzlich wpa_supplicant-Build-Flag `CONFIG_IEEE80211R`. Treiber- und Supplicant-Capability getrennt ausweisen.

**Android:** **Nur teilweise.** `WifiInfo.getWifiStandard()` (API 30+) gibt die PHY-Generation; `is80211mcResponder()` betrifft Wi-Fi RTT, **nicht** k/v/r. Keine öffentliche API für Client-k/v/r-Capability. Als Lücke dokumentieren.

---

### F — Roaming-Analyse

#### F1 · Roaming-Events mit vollem Kontext

**Was:** `RoamingEvent` enthält: `reason`, `duration_ms`, `retries_before`, `rx_errors_before`, `beacon_loss_before`, `rssi_before`, `inferred_ft`, `probe_id`, `finding` (Befundtext). Jedes Zählerfeld ist `Option`.

**Warum:** Ohne Kontext ist ein Roam nicht bewertbar.

**Alle Plattformen:** `models.rs`/`correlator.rs`. Das Ergebnis der Post-Roam-Probe (Vorfeld `post_roam_probe`) wird nicht im Event gespeichert, sondern über `probe_id` referenziert (D1).

#### F2 · Roam-Qualitätsbewertung

**Was:** Pro Roam: Dauer, Ergebnis des ersten Online-Checks nach dem Roam (Timeline-Farbe: rot bei Fehlschlag), Anomalie falls Dauer über Baseline.

**Warum:** „Roam hat stattgefunden“ ist keine Diagnose; „Roam dauerte 1,8 s und der erste Request scheiterte“ ist eine.

**Alle Plattformen:** `core` + `Correlator`.

---

### G — Persistenz

#### G1 · CSV-Log

**Was:** Separate CSVs für `connection`, `link_stats`, `roaming`, `events`, `anomalies` (passiv) `active_probes` und `active_dns` (aktiv, eigene Achse). Nicht messbare Werte = **leere Zelle**. Dateiname: `<JJJJMMTT_HHMMSS>_<laufnr>_<tabelle>.csv`, z. B. `20261210_115204_001_connection.csv` (erst die Zeit, damit ein Ordner nach Zeit sortiert; die Tabelle am Ende).

**Warum:** Getrennte Schemata erlauben gezielte Auswertung; Vermischung aktiver und passiver Daten wäre irreführend.

**Jede Tabelle beginnt mit `ts_ms, session, assoc, ssid, bssid`** (`roaming`: `from_bssid`/`to_bssid` statt `bssid`): die Zeit und die Verbindung, zu der die Zeile gehört. `session` ist der Programmstart, `assoc` ein vom Programm geführter Assoziationszähler (neu bei jedem AP-Wechsel, jeder Wiederverbindung und – unter Linux – jedem Fallen der Station-Zähler `retries`/`beacon_loss`, die mit jeder Assoziation neu beginnen); `ssid` steht mit Absicht in jeder Zeile, damit jede Datei für sich lesbar ist.

**Wo die Dateien liegen:** beim Start der Aufzeichnung sagt das Log unten im Fenster `Recording started, files in <Ordner>`; beim Stopp `Recording stopped, files in <Ordner>, from 2026-12-10 11:52:04 to 11:55:36` (lokale Zeit; das Ende trägt sein Datum nur, wenn es ein anderer Tag ist). Das Aufzeichnungsfeld zeigt während der Aufzeichnung `Recording since …` mit den offenen Dateien und nach dem Stopp `Last recording from … to …, files in <Ordner>`.

**Referenz:** [`docs/CSV-de.md`](docs/CSV-de.md) ([englisch](docs/CSV.md)) beschreibt jede Spalte – Einheit, Bedeutung, wann sie leer ist, was je Plattform abweicht – und wie die Tabellen zusammengehören: `session` + `assoc` bestimmen eine Assoziation über alle Tabellen, `session` + `run` einen Check über `roaming`, `active_probes` und `active_dns` hinweg, weil `assoc`, `run`, `probe_id` und `check_id` mit jedem Start wieder bei 1 beginnen.

**Tabellenkalkulations-Sicherheit:** eine Zelle, die eine Tabellenkalkulation als Formel ausführen würde – Text, der mit `=`, `+`, `-`, `@`, Tab oder CR beginnt und keine einfache Zahl ist –, bekommt ein führendes `'` (eine SSID bestimmt, wer den Access Point betreibt). Zahlen, auch negative, werden unverändert geschrieben.

**Alle Plattformen:** `core::sink`. Desktop-Default: Linux `wifi-wabbit-logs/` neben der Programmdatei – aber `$XDG_DATA_HOME/wifi-wabbit/logs` (Standard `~/.local/share/wifi-wabbit/logs`), wenn das Programm unterhalb von `/usr` läuft, also aus einem Paket; Windows `%LOCALAPPDATA%\wifi-wabbit\logs` (ein installiertes Programm darf nicht nach Program Files schreiben), außer neben dem Programm liegt eine Datei `portable.txt` – das Zip enthält eine, der Installer nicht –, dann wie unter Linux `wifi-wabbit-logs/` daneben; auf beiden überschreibbar per `WIFI_WABBIT_LOG_DIR`. Android: app-privates Verzeichnis (`internal_data_path`), ohne Zusatzberechtigung.

#### G2 · Rotation & Retention

**Was:** Größenbasierte Rotation (Default 10 MB/Datei), altersbasierte Löschung und **Gesamtgrenze**.

**Änderung:** Vorversion: 24 Monate. Bei 500-ms-Aufzeichnung entstanden grob 25–30 MB/Tag (≈ 20 GB in 24 Monaten; seit 0.8.13 nennt jede Zeile ihre Verbindung, und es sind 35–40 MB/Tag) — für Desktop unhandlich, für Smartphones ungeeignet; zudem ist „BSSID + Zeitstempel“ auf Android faktisch eine Standortspur. Neue Defaults: **90 Tage** und **2 GB gesamt** (älteste zuerst; geöffnete Dateien bleiben). Bei 500 ms entscheiden die 2 GB, nicht die 90 Tage: seit 0.8.13 etwa 55–60 Tage (vorher ≈ 70–85). Beides konfigurierbar (UI-Einstellung offen).

**Alle Plattformen:** `core::sink`.

---

### H — UI & Compliance

#### H1 · Klare Trennung passiv/aktiv in der UI

**Was:** Passive Timeline und aktiver Online-Check sind visuell und strukturell getrennt. Blau = passiv, Orange = aktiv; **zusätzlich Text-Badge** („PASSIVE“, „ACTIVE“), damit die Trennung nicht nur an der Farbe hängt.

**Warum:** Sonst suggeriert das Tool eine Passivität, die es nicht hat.

**Alle Plattformen:** identisch, ein Code (`wifi-wabbit-ui`). Die Online-Check-Karte behält bei jeder Spaltenzahl ihr Badge – und denselben neutralen Rahmen wie die anderen Karten.

#### H2 · Capability-Anzeige

**Was:** Pro BSSID k/v/r-Chips mit vier Zuständen (1.6) und Tooltip („read directly from the IEs“ bzw. „INFERENCE“ bzw. „not measurable on this platform / with this data“). Client-Capability (E3) separat.

**Warum:** Macht die Diagnose handlungsleitend, ohne Messung und Vermutung zu vermischen.

#### H3 · Android-Compliance

**Was:** Keine Hidden-API-Nutzung/Reflection, keine Umgehung der Scan-Throttling-Limits, offizielle Permission-Deklaration, JNI nur für lesende Aufrufe öffentlicher APIs.

**Warum:** Play-Policy „Device and Network Abuse“.

**Berechtigungen (überarbeitet):** `ACCESS_WIFI_STATE`, `ACCESS_NETWORK_STATE`, `INTERNET` (Online-Check), `ACCESS_FINE_LOCATION` und `NEARBY_WIFI_DEVICES`. Laut Android-Dokumentation bleibt `ACCESS_FINE_LOCATION` auch ab Android 13 für `getScanResults()`/`startScan()` erforderlich. **Das Flag `usesPermissionFlags="neverForLocation"` ist eine Zusicherung, aus Wi-Fi-Daten nie den Standort abzuleiten** — für ein Werkzeug, das BSSIDs anzeigt und protokolliert, ist das nicht ohne Weiteres zutreffend (Vorversion setzte es pauschal). Vor einem Play-Release klären; bis dahin nicht setzen.

**Laufzeitberechtigung (umgesetzt):** `ACCESS_FINE_LOCATION` wird beim Start über `Activity.requestPermissions` angefordert; `NEARBY_WIFI_DEVICES` bleibt im Manifest deklariert, wird zur Laufzeit aber nicht angefordert. Ohne Erteilung werden SSID/BSSID/Scan-Liste als „permission denied“ gemeldet, mit Grund (Berechtigung oder Standortschalter) und dem Weg zur Behebung.

**Offen:** Langzeit-/Rundgang-Aufzeichnung im Hintergrund erfordert auf Android einen Foreground-Service (Hintergrundlimits); Typ und Berechtigungen zu prüfen.

#### H4 · Portabilität und Größe *(neu)*

**Was:** Desktop: eine einzelne ausführbare Datei, ohne Installation, ohne Pflicht-Konfiguration (wie NetHawk, auch vom USB-Stick). Das 1-MB-Ziel von NetHawk wird mit egui **nicht** erreicht; realistisch sind einige MB. Release-Profil: `opt-level="s"`, LTO, `strip`, `panic="abort"`, Renderer `glow` statt `wgpu`. Gemessen (Linux x86_64, Release): **ca. 5,9 MB**.

#### H5 · Lesbarkeit auf jedem Bildschirm *(neu)*

**Was:** Alles bleibt lesbar und alles bleibt erreichbar — auf einem 4K-Monitor ebenso wie auf einem 320-Punkte-Handy oder einem Handy im Querformat. Die UI erreicht das mit einem durchgängigen Layout, nicht mit Modi:

- **Schriftskala:** die gesamte Skala wird ersetzt (klein 13,5, Fließtext 15, Monospace 14,5, Überschrift 20 pt; die egui-Vorgabe von 9 pt für kleinen Text war die Ursache der unlesbaren Tabellenköpfe). Nichts in der UI ist kleiner als 13,5 pt gesetzt; Tabellenköpfe und die Zähler-Karte nutzen dieselben Größen wie der Rest.
- **Spalten nach Breite:** 1, 2 oder 3 Spalten, eine je 380 Punkte. Keine Karte wird je ausgeblendet oder hinter einen Tab verschoben; bei einer Spalte ist die Seite eine einzige scrollende Liste mit Sprungleiste (`Live · Roaming · Scan · Active · Log`), die zum Abschnitt scrollt.
- **Karten passen sich ihrer eigenen Breite an,** nicht der des Fensters: Schlüssel/Wert-Tabellen wechseln auf gestapelte Zeilen (Schlüssel über Wert), die AP-Tabelle wird zur kompakten Liste, das Zählergitter reduziert seine Spalten. Eine schmale Spalte in einem breiten Fenster ist damit so lesbar wie ein Handy.
- **Niedrige Fenster** (< 480 Punkte hoch, z. B. Handy im Querformat): der Kopf scrollt mit der Seite, und das Log wird zur Karte statt zum angedockten Panel, damit der Inhalt die volle Höhe bekommt. Das angedockte Log erscheint nur in Fenstern ab 880 Punkten Höhe mit zwei oder mehr Spalten.
- **Textgröße ist der Notausgang:** `A-` / `%` / `A+` im Kopf (und Strg +/-/0 am Desktop) zoomen alles in 10-%-Schritten; das Layout fließt in weniger Spalten um, statt zu schrumpfen oder abzuschneiden. Kopfelemente und Badges umbrechen als ganze Widgets und werden am Fensterrand nie abgeschnitten.

**RSSI-Graph:** y-Achse in dBm mit den Qualitätsschwellen bei -60 und -70 dBm (grüne / gelbe / rote Zone), Zeitachse („2 min ago … now“) auf echten Zeitstempeln (120-s-Fenster) und der aktuelle Wert als Beschriftung am Linienende. Das Zeilenlabel hat einen Tooltip, der RSSI erklärt (Einheit, Richtung der Skala, Faustregel, was RSSI nicht enthält). Die Zeile *Signal* zeigt dBm, Prozent und ein Qualitätswort in derselben Farbe sowie einen Balken.

**Warum:** Ein Diagnosewerkzeug wird mit dem Handy neben dem Access Point ebenso oft benutzt wie am Schreibtisch; ein Layout, das dort Panels weglässt oder Text unter die Lesbarkeit schrumpft, ist nutzlos.

**Geprüft:** `ui`-Unit-Tests (Spaltenzahl folgt der Breite; jede Karte erscheint in jedem Layout genau einmal; jedes Sprungziel existiert) und Screenshots wie in 6 aufgeführt. Nicht geprüft: echte Touch-Geräte, System-Schriftgrößen unter Android, High-DPI-Skalierung unter Windows.

---

## 3. Bekannte Lücken (explizit)

Diese Punkte sind mit öffentlichen APIs **nicht** (oder nicht belastbar) umsetzbar und werden im UI als „nicht messbar“ ausgewiesen:

| Lücke | Plattform | Grund |
|---|---|---|
| Interface-Fehlerzähler | Android | `TrafficStats` app-/geräteweit; kein Interface-Zugriff |
| TCP-RTT / Retransmits | Android | Kein öffentlicher Zugriff auf `tcp_info` |
| 802.11k/v/r aus Beacon-IEs | Android **< API 30** oder leere IE-Liste | ab API 30 über `ScanResult.getInformationElements()` möglich (**Korrektur**) |
| Client-Capability 802.11k/v/r | Android | `WifiInfo` unvollständig; `is80211mcResponder` ≠ k/v/r |
| Disconnect-ReasonCodes | Android | Android gibt Apps keine (`onLost` ohne Reason; `EXTRA_SUPPLICANT_ERROR` veraltet); Disconnects werden per Abfrage erkannt und tragen keinen Reason |
| Roam-Dauer, Push-Ereignisse | Android | kein Java-Code ⇒ kein `NetworkCallback`/`BroadcastReceiver`; Ereignisse kommen aus 250-ms-Abfrage, Dauern bleiben leer, Wechsel innerhalb eines Intervalls verschmelzen |
| WLAN-Name, BSSID, Scan-Liste | Android ohne Berechtigung für den genauen Standort oder bei ausgeschaltetem Standortschalter | Android setzt Platzhalter ein / verweigert; die UI nennt das Fehlende |
| Lease-Zeiten, MAC, WPAD | Android | für Apps nicht sichtbar (DHCP-Server und Lease-*Länge* schon, siehe A3) |
| Durchsatz | Android | aller nicht-mobiler Verkehr des Geräts (gesamt minus mobil), nicht je Interface |
| 802.11k-Nutzungsinferenz | alle | NR-Requests sind clientseitig nicht passiv beobachtbar |
| 802.11v-Nutzungsinferenz (portabel) | Windows, Android | BTM-Requests nur in Linux-supplicant-Debug-Logs sichtbar |
| Retries / Beacon-Loss | Windows | keine Zähler in der Windows-API; bleibt „nicht messbar“ |
| TCP-RTT / Retransmits | Windows ohne Administratorrechte | `GetPerTcpConnectionEStats` ist Administratoren vorbehalten; die Karte sagt es |
| DHCP-Server, Lease, WPAD | Windows | Server und Lease aus `GetAdaptersInfo` (nur IPv4); DHCP-Option 252 (WPAD) ist passiv nicht lesbar |
| Adapterart (intern/USB) | Windows | nur eine Heuristik („USB“ in der Adapterbeschreibung); sonst „unbekannt“ |
| Roam-Dauer (inkl. 4-Way-Handshake) | Linux (bis `wpa_supplicant`-Anbindung) | Kernel-Ereignisse enden vor dem Handshake; Dauer bleibt leer statt irreführend |
| DHCP-Server, Option 252 | Linux | gelesen aus systemd-networkd, NetworkManager (`nmcli`), `dhcpcd -U`, ISC-dhclient; `udhcpc`, statische Konfiguration und nicht lesbare Dateien bleiben „nicht messbar“. Lease-*Ablauf* und *obtained* kommen aus der Kernel-Adresslebensdauer und brauchen keinen Client |
| Anwendungsspezifische Proxys; DNS-basiertes WPAD | Linux | Proxy wird nur aus Umgebung, GNOME- und KDE-Einstellungen gelesen; browserinterne Einstellungen sind unsichtbar; DNS-basierte WPAD-Suche wird nicht geprüft |
| HTTPS-Prüfung | alle | kein TLS-Stack im Build; `https://` wird als „nicht implementiert“ gemeldet |

Für die Android-Lücken gilt: **verhaltensbasierte Inferenz (E2)** als dokumentierter Ersatz, klar als Inferenz gekennzeichnet — nicht als Messung.

---

## 4. Roadmap

Erledigt: 1 (Refactor `core`), 4 (Correlator + Sink), 5 (Desktop-UI), 2 (Linux-Backend, ohne Hardware-Test), 3 (Windows-Backend, nie unter Windows gelaufen), 7 (Android-Backend, nie auf einem Gerät gelaufen).

1. ~~**Refactor `core`:** Traits, `DiagEvent`, `LinkStats`, `PerformanceSample`, `NetworkCapabilities`, `ProbeOutcome`.~~ ✔
2. **Linux zuerst (Backend):** ~~`nl80211`-EventSource (SoftMAC- *und* FullMAC-Events, CQM), `/sys`-Stats, `GET_STATION`-Zähler, `GET_SCAN` + `ie_parser`~~ ✔ (ohne Hardware-Test). Offen: Hardware-Prüfung, `wpa_supplicant`-Control-Socket (handshake-inklusive Roam-Dauer). `sock_diag` (TCP-RTT/Retransmits) ✔ (0.4.2, ohne Test an echtem WLAN; die passive DNS-Latenz dieser Version wurde in 0.8.12 entfernt). DHCP-Lease ✔ (systemd-networkd, NetworkManager, dhclient; kein Test auf echten Installationen).
3. ~~**Windows (Backend):** WLAN-Benachrichtigungen, `GetIfEntry2`, `WlanGetNetworkBssList` + gemeinsamer IE-Parser, `GetPerTcpConnectionEStats` (Admin).~~ ✔ (typgeprüft und mit synthetischen Daten unit-getestet; **erster Lauf unter Windows offen**, siehe „Erste Windows-Prüfung“ in A1). Offen: `Microsoft-Windows-Dhcp-Client`-Ereignisse, WLAN-AutoConfig-Protokoll als zweite Quelle, Adapterart aus `MIB_IF_ROW2`.
4. ~~**Correlator + Sink:** Fensterbildung, Baseline, CSV-Rotation.~~ ✔ (weitere Anomalie-Metriken offen)
5. ~~**UI:** responsives Layout, Capability-Chips, Anomalie-Ansicht.~~ ✔ (gegen Simulation)
6. **Echter `ActiveProbe`:** Linux ✔ (HTTP, Adapterbindung). Windows ✔ (`IP_UNICAST_IF`, unter Windows ungetestet). Android ✔ (`android_setsocknetwork`, auf einem Gerät ungetestet). Offen: TLS, Wiederholungslogik (D1).
7. ~~**Android-Backend (JNI):** `ScanResult.getInformationElements()` (E1), `WifiInfo`, `LinkProperties`, `TrafficStats`.~~ ✔ (typgeprüft und mit synthetischen Werten unit-getestet; **erster Lauf auf einem Gerät offen**, siehe „Erste Android-Prüfung“ in A1). Offen: Push-Ereignisse und Roam-Dauern über einen kleinen Java-Helfer (Receiver/Callback als DEX, zur Laufzeit geladen), Inferenz-Heuristik (E2), APK-Build und Gerätetest.
8. **Compliance-Review:** Manifest (H3), Foreground-Service, keine Hidden-APIs.
9. **UI-Lokalisierung:** Die UI ist nur englisch und ihre Texte sind fest im Code; UI-Texte, Log-Meldungen und Befundtexte in eine Übersetzungsschicht auslagern, um weitere Sprachen (z. B. Deutsch) zu ergänzen.

---

## 5. Einstiegshinweise zur Umsetzung

Die Reihenfolge der Roadmap ist nicht beliebig. Drei Einstiegspunkte waren besonders ergiebig:

1. **`core::ie_parser` zuerst** (erledigt, getestet). Der Parser ist plattformneutral und wird von Windows, Linux **und** Android (API 30+) geteilt. Einmal sauber gebaut, ist E1 fast geschenkt — der einzige Unterschied bleibt die Beschaffung der rohen IE-Bytes. Ein Fehler hier pflanzt sich auf alle Plattformen fort (siehe Korrektur Bit 17/22 in E1); der Parser hat deshalb Tests mit Gegenfällen (Bit 22 ≠ 11v, MDE ohne FT-AKM, abgeschnittene IEs).

2. **Linux-`EventSource` als Referenzimplementierung.** Netlink gibt Roam, Disconnect und ReasonCode in einer Qualität, an die Windows und Android nicht heranreichen. Wer das `DiagEvent`-Schema gegen die reichhaltigste Quelle entwirft, hat auf den ärmeren Plattformen nur noch das Mapping-Problem. Dabei beachten: Je nach Treibertyp kommen unterschiedliche nl80211-Events (A1).

3. **`Correlator` früh mit Dummy-Events testen** (erledigt). Das `backend-sim` speist denselben Trait-Vertrag mit einem Roaming-Szenario (inkl. Black-Hole-AP, Ausreißer-Roams, Disconnects) und einem Android-Profil, das Lücken liefert. So lassen sich Fensterbreite, Schwellen und die „nicht messbar“-Darstellung ohne Hardware prüfen; **die Schwellen sind noch nicht an realen Daten kalibriert.**

---

## 6. Bauen, Starten, Prüfen

```bash
# Tests: core (IE-Parser, Correlator, Sink, HTTP-Probe), backend-linux, backend-windows und backend-android (reine Schichten)
cargo test -p wifi-wabbit-core -p wifi-wabbit-backend-linux -p wifi-wabbit-backend-windows -p wifi-wabbit-backend-android

# Desktop starten: Linux = nl80211-Backend, Windows = Native-Wifi-Backend, sonst Simulation
cargo run -p wifi-wabbit
cargo run -p wifi-wabbit -- --sim                # Simulation (Desktop-Profil)
cargo run -p wifi-wabbit -- --android-profile    # Simulation mit Android-Lücken („not measurable“)
cargo run -p wifi-wabbit -- --sim --size 400x800 # Startgröße des Fensters in Punkten (Layout-Prüfung)

# Release (klein)
cargo build --release -p wifi-wabbit

# Windows-Installer (NSIS 3; läuft unter Linux und Windows): wifi-wabbit.exe, README.md, README-de.md in einem Ordner
makensis -DVERSION=0.8.2 -DSTAGE=<Ordner> installer/wifi-wabbit.nsi

# Was die CI erzwingt (6.2): Formatierung, Clippy ohne Warnungen, Cargo.lock aktuell, Version/README stimmig
cargo fmt --all --check
cargo clippy --workspace --exclude wifi-wabbit-android --all-targets -- -D warnings
scripts/sanity.sh

# Typprüfung für die anderen Ziele (ohne Linker/NDK)
cargo check -p wifi-wabbit --target x86_64-pc-windows-gnu
cargo clippy -p wifi-wabbit-backend-windows --target x86_64-pc-windows-gnu --all-targets
cargo check -p wifi-wabbit-android --target aarch64-linux-android
cargo clippy -p wifi-wabbit-backend-android --target aarch64-linux-android --all-targets
```

Linux-Abhängigkeiten zur Laufzeit: X11 oder Wayland sowie OpenGL (Mesa genügt). Android-APK: Metadaten (`[package.metadata.android]`) liegen in `apps/android/Cargo.toml`; siehe 6.1. Ein APK-Build wurde **nicht** getestet.

### 6.1 Entwicklung mit RustRover auf Manjaro (inkl. APK)

**Pakete (offizielle Repos):**

```bash
sudo pacman -S --needed base-devel git rustup jdk17-openjdk android-tools iw \
     libxkbcommon wayland libx11 libxcursor libxrandr libxi mesa libglvnd
rustup default stable
cargo install cargo-apk2
```

* `rustup` – RustRover nutzt die rustup-Toolchain; `rust-toolchain.toml` im Projekt holt die Android-Targets (`aarch64-linux-android`, `x86_64-linux-android`) beim ersten Aufruf automatisch. Das wirkt nur in diesem Projektordner.
* `jdk17-openjdk` – `sdkmanager` und `keytool` (Signatur). Bei mehreren JDKs wählt das Skript `java-17-openjdk`, wenn `JAVA_HOME` nicht gesetzt ist.
* `android-tools` – `adb` für `run` auf einem USB-Gerät.
* `iw` – nur für die Hardware-Prüfung des Linux-Backends (A1).
* `libxkbcommon … libglvnd` – Laufzeitbibliotheken der egui-Oberfläche; auf einem Manjaro-Desktop meist schon vorhanden.

**AUR:** `yay -S android-sdk-cmdline-tools-latest` (liefert `sdkmanager`). RustRover selbst: JetBrains Toolbox oder AUR-Paket `rustrover`.

**Android-SDK einrichten:** `scripts/build-apk.sh setup` installiert nach `~/Android/Sdk` (kein Root nötig): `platform-tools`, `platforms;android-35`, `build-tools;35.0.0`, `ndk;27.3.13750724`. `sdkmanager` fragt die Android-SDK-Lizenzen selbst ab – die Bestätigung bleibt bei Ihnen. Mit `scripts/build-apk.sh doctor` lässt sich jederzeit prüfen, was fehlt.

**APK bauen:** `scripts/build-apk.sh debug` (Debug-Signatur `~/.android/debug.keystore`, wird bei Bedarf erzeugt) oder `release` (eigener Keystore, Befehl in der Skript-Kopfzeile; **Keystore nie einchecken** – `.gitignore` schließt `*.jks`, `*.keystore`, `*.apk` aus). `run` installiert auf ein per USB-Debugging verbundenes Gerät und startet die App. Die APK liegt unter `target/<profil>/apk/`.

**Werkzeugwahl:** `cargo-apk` (rust-mobile) ist laut seiner docs.rs-Seite zugunsten von `xbuild` als veraltet markiert (letzte Version 0.10.0, 2023); `cargo-apk2` ist ein weiterentwickelter Fork, dessen Metadaten (`[package.metadata.android]`) sich in einem wichtigen Punkt unterscheiden: Die Activity ist eine Array-Tabelle (`[[package.metadata.android.application.activity]]`) und es gibt **keine Standard-Activity**; der Starteintrag (`NativeActivity`, Bibliotheksname, `MAIN`/`LAUNCHER`-Filter) steht deshalb in `apps/android/Cargo.toml`. Es ist ein **Drittanbieter-Werkzeug** – vor dem Einsatz in einer Firmenumgebung prüfen. Alternative `xbuild` wurde nicht ausprobiert.

**RustRover:** Ordner `wifi-wabbit` öffnen, Cargo-Workspace importieren. Die gemeinsamen Run-Konfigurationen liegen in `.run/` (Desktop echt/Simulation/Android-Profil, Tests, Clippy, Android doctor/setup/debug/run/release). Die Android-Konfigurationen sind Shell-Script-Konfigurationen und laufen im Terminal-Tab. Aus dem Startmenü gestartet erbt RustRover **nicht** die Variablen aus `~/.bashrc`; das Skript erkennt `ANDROID_HOME`, `JAVA_HOME` und `ANDROID_NDK_ROOT` daher selbst (überschreibbar).

**Prüfstand:** Getestet sind nur Skriptlogik (`doctor` gegen leere und nachgebaute SDK-Ordner, NDK-Auswahl) und die Metadaten getestet: `cargo-apk2` 1.5.0 liest `apps/android/Cargo.toml` (gegen ein nachgebautes SDK/NDK, bis zum ersten SDK-Werkzeug, `aapt2`), und die daraus erzeugte `AndroidManifest.xml` wurde mit der Bibliothek `ndk-build2` ausgegeben (Start-Activity, Bibliotheksname, Berechtigungen, SDK-Stufen). Vor 0.8.3 wurde die Datei gar nicht akzeptiert (`[[package.metadata.android]]`, Activity als einzelne Tabelle). **Nicht** getestet: `setup`, ein echter APK-Build, Installation auf einem Gerät und das Laden der `.run`-Dateien in RustRover.

### 6.2 Fortlaufende Integration (GitHub Actions)

`.github/workflows/ci.yml` startet **nur, wenn ein Release-Tag `vA.B.C` gepusht wird** (`v0.8.8`; nicht bei einem Branch-Push, einem Pull Request, einem manuellen Start oder einem Tag wie `v0.8.8-rc1`). Dann läuft alles, Stufe für Stufe, und das Release entsteht, wenn jeder Job grün ist. Gewöhnliche Pushes prüft der Pre-Push-Hook lokal (6.5), nicht die CI. **`sanity` ist nicht weiter aufgeteilt:** nichts darin kompiliert – Toolchain-Installation, ein Shell-Skript, `cargo fmt`, `cargo update --locked`, shellcheck, `desktop-file-validate` und actionlint brauchen zusammen deutlich unter einer Minute. Die Prüfungen, die einen Compiler brauchen (Clippy, Tests, die Bibliotheksprüfung der Pakete), müssten erst alle Abhängigkeiten bauen; sie bleiben in den großen Jobs.

```
Stufe 1     Stufe 2 (parallel)   Stufe 3 (parallel, nach ALLEN aus 2)   Stufe 4 (parallel, nach ALLEN aus 3)   Stufe 5
sanity ──►  test-linux           build-linux                            installer-windows                      Release
            test-windows         build-windows                          package-deb                            (nach ALLEN aus 4)
            test-android         build-android                          package-arch
```

Jede Stufe startet erst, wenn die davor vollständig grün ist; innerhalb einer Stufe laufen die Jobs nebeneinander, je auf einem eigenen Runner. Eine rote Prüfung kostet also nie die teuren Stufen; Installer und Pakete entstehen erst, wenn **alle drei** Builds gelungen sind (die APK eingeschlossen, obwohl der Installer selbst nur das Windows-Zip braucht), und das Release erst, wenn auch Installer und Pakete vorliegen.

* **sanity** – `scripts/sanity.sh`: die Workspace-Version (`[workspace.package]` in `Cargo.toml`, die einzige Quelle) muss die in der Status-Überschrift und der Änderungsverlauf-Zeile beider READMEs sein; jedes Crate übernimmt sie; bei einem Tag-Build muss der Tag genau `v<Version>` lauten; **die Version darf nie niedriger sein als der neueste vorhandene Release-Tag** (und ein neuer Tag muss neuer sein als alle anderen); Major/Minor/Patch höchstens 254 (Android packt sie in den `versionCode`); Shell-Skripte und der Git-Hook haben LF-Zeilenenden und sind in git ausführbar; keine Keystores/APKs im Repository. **Paketdateien:** `pkgver` in `packaging/arch/PKGBUILD` ist die Version, dessen `depends` sind genau die Arch-Spalte von `packaging/runtime-libs.tsv`, die Tabelle ist wohlgeformt, `Icon`/`Exec` des Menüeintrags passen zu den Dateien, und diese Dateien haben LF-Zeilenenden. **Icons und Android-Metadaten:** das Master-SVG und die erzeugten Dateien, die die Builds nutzen, sind da (`assets/icon`), `apps/android/Cargo.toml` zeigt mit `resources` auf den Android-Icon-Ordner und setzt das Anwendungs-Icon, und das `cargo-apk2`-Format stimmt (`[package.metadata.android]` eine einfache Tabelle, die Activity eine Array-Tabelle mit Launcher-Intent-Filter). Danach `cargo update --workspace --locked` (Cargo.lock ist aktuell), `cargo fmt --check`, `shellcheck` (Skripte und PKGBUILD), `desktop-file-validate`, `actionlint`. Die übrigen Orte, an denen die Version steht, haben keine zweite Kopie: Androids `versionName`/`versionCode` kommen aus Cargo (cargo-apk2) und werden an der fertigen APK mit der Version verglichen; der Windows-Installer und das `.deb` bekommen die Version vom Build.
* **tests** – je Variante Clippy mit `-D warnings`, dann die Tests. *Linux*: core, UI, Simulation, Linux-Backend, Desktop-App (Regeln für den Log-Ordner). *Windows*: core und Windows-Backend, **nativ auf `windows-latest`** – das erste echte Kompilieren des `cfg(windows)`-Codes. *Android*: Clippy für `aarch64-linux-android` (kein NDK nötig) und die Host-Tests des Android-Backends. UI und Simulation sind plattformneutral und werden einmal getestet, unter Linux.
* **builds** – Release-Profil, die drei Varianten nebeneinander, **nur wenn alle Tests grün sind**: Linux x86_64 als `.tar.gz` (auf Ubuntu 22.04 gebaut wegen der älteren glibc, läuft so auf mehr Distributionen; direkt nach dem Build vergleicht `scripts/runtime-libs.sh check` die vom Binary benutzten Bibliotheken mit der Abhängigkeitstabelle der Pakete, siehe 6.4), Windows x86_64 als `.zip` (die portable Variante, enthält `portable.txt`), Android arm64 als `.apk` über `scripts/build-apk.sh release` – dasselbe Skript wie lokal; SDK-/NDK-/Build-Tools-Versionen werden daraus gelesen. Die Dateien bleiben 14 Tage als Artefakte des Laufs verfügbar.
* **package-deb**, **package-arch** – ein Job je Paketformat, beide starten, wenn alle drei Builds grün sind, und nehmen das Binary aus dem Linux-Tarball (nichts wird doppelt kompiliert). Einzelheiten in 6.4.
* **installer-windows** – wenn alle drei Builds grün sind, auf Ubuntu: `makensis` (Ubuntu-Paket `nsis`) baut aus dem Zip den Installer (`installer/wifi-wabbit.nsi`, 6.3), Warnungen sind Fehler, und die Dateiliste des Ergebnisses wird geprüft. Auf dem langsamen Windows-Runner muss nichts installiert werden.
* **release** – die letzte Stufe, nur wenn jeder Job davor grün ist, Installer und Pakete eingeschlossen: legt das GitHub-Release mit Linux-Archiv, `.deb`, Arch-Paket, Windows-Zip **und -Installer**, APK und `SHA256SUMS` an (ein erneuter Lauf aktualisiert es). Ablauf: Status-Überschrift und Änderungsverlauf-Zeile in beiden READMEs ergänzen, mit einer Commit-Nachricht committen, die mit der Version beginnt (`v0.8.1 …`) – der Pre-Push-Check (6.5) bringt dann `Cargo.toml`, `Cargo.lock` und das PKGBUILD auf diese Version –, `git tag v0.8.1 && git push --tags`; `sanity` weist einen nicht passenden oder gegenüber einem vorhandenen älteren Tag ab. Für einen neuen Versuch nach einer Korrektur den Tag löschen (`git push --delete origin v0.8.1`, `git tag -d v0.8.1`) und auf den neuen Commit setzen; „Re-run failed jobs“ im Actions-Tab wiederholt einen Lauf auf dem alten Commit.

**Wo die Zeit herkommt:** die billigen Prüfungen scheitern zuerst, und eine rote Prüfung oder ein roter Test hält die teuren Stufen auf (der Windows-Runner zählt doppelt); innerhalb einer Stufe laufen die Jobs nebeneinander auf getrennten Runnern, eine Stufe dauert also so lange wie ihr langsamster Job – insgesamt sanity + langsamster Test + langsamster Build + langsamster von Installer/Paketen, also etwa die Windows-Kette. Der Preis der Stufen: die Builds überlappen nicht mehr mit den Tests, ein vollständig grüner Lauf dauert daher etwa so viel länger wie der langsamste Test-Job, verglichen mit allem parallel; jeder Job hat seinen eigenen `rust-cache` (vom Tag-Lauf geschrieben; nur ein späterer Lauf desselben Tag-Namens – ein Re-run, ein neu gesetzter Tag – findet ihn, ein neuer Tag beginnt kalt); ein Job installiert nur die Rust-Ziele, die er braucht (`RUSTUP_TOOLCHAIN` überstimmt `rust-toolchain.toml`, das überall die Android-Ziele holen würde); Test-Builds tragen keine Debug-Infos; `cargo-apk2` wird gecacht.

**Android-Signatur:** Repository-Secrets `ANDROID_KEYSTORE_BASE64` (`base64 -w0 wabbit-release.jks`) und `ANDROID_KEYSTORE_PASSWORD` setzen. Ohne sie (Forks, erster Versuch) wird die APK mit einem Wegwerf-Schlüssel signiert und `…-testkey.apk` genannt – zum Ausprobieren gut, aber ein Telefon verweigert die Aktualisierung einer App, die mit einem anderen Schlüssel signiert wurde.

**Paketbetreuer (optional):** die Repository-Variable `PACKAGE_MAINTAINER` (z. B. `Erika Muster <erika@example.org>`) wird ins `.deb` (`Maintainer`, Changelog) und ins Arch-Paket (`packager`) geschrieben. Ohne sie gilt der Platzhalter `wifi-wabbit maintainers <noreply@wifi-wabbit.invalid>`.

**Nicht unter Kontrolle der CI:** `stable` ist nicht festgenagelt; ein neues Rust-Release kann neue Clippy-Warnungen mitbringen, die die `-D warnings`-Jobs rot färben – dann den Code anpassen (oder `RUSTUP_TOOLCHAIN` im Workflow festlegen). Das Repository benutzt das **SHA-256-Objektformat**, und jeder Checkout-Schritt ist schlicht `actions/checkout@v6.1.0` (er hat keinen Input `object-format` und braucht keinen); die übrigen Actions sind über die Hauptversion eingebunden (`Swatinem/rust-cache@v2`, `actions/upload-artifact@v6`, …). In einem privaten Repository werden die freien Minuten (Windows zählt doppelt) einmal pro Tag verbraucht, sonst nirgends.

**Prüfstand:** Der Workflow besteht actionlint und shellcheck; die Befehle jedes Jobs wurden lokal ausgeführt (Linux-Jobs und Linux-Build vollständig, die Tests des Linux-Backends auch als unprivilegierter Benutzer; Windows- und Android-Jobs als Gegenstück für das jeweilige Zielsystem; der Signaturschritt mit einem erzeugten Schlüssel; der Installer-Build mit NSIS 3.13 und seine Dateiliste mit 7-Zip; das Sanity-Skript gegen ein Wegwerf-Git-Repository mit allen Tag-/Versionsfällen und mit absichtlich beschädigten Paketdateien). **Auf GitHub noch nicht gelaufen:** alles, was es nur auf den Runnern gibt – SDK/NDK-Einrichtung mit `sdkmanager`, die Installation von `cargo-apk2`, der APK-Build samt `aapt2`-Versionsprüfung, Artefakt-Upload, Release-Erstellung, `apt install nsis` (Ubuntu liefert NSIS 3.09, das Skript wurde mit 3.13 kompiliert) – das native Kompilieren und Testen unter Windows und die beiden Paket-Jobs (6.4).

### 6.3 Windows: Installer und portables Zip

Zwei Wege, das Programm unter Windows zu bekommen (beide entstehen in der CI, siehe 6.2):

* **Installer** `wifi-wabbit-<Version>-windows-x86_64-setup.exe` (Quelle: `installer/wifi-wabbit.nsi`, NSIS 3, Englisch und Deutsch nach der Windows-Sprache). Eine Seite fragt nach **allen Benutzern** (`C:\Program Files\wifi-wabbit`, braucht Administratorrechte, UAC-Abfrage zu Beginn) oder **aktuellem Benutzer** (`%LOCALAPPDATA%\Programs\wifi-wabbit`, keine Rechte nötig); der Ordner ist änderbar. Installiert werden `wifi-wabbit.exe` und die beiden READMEs; dazu ein Startmenü-Eintrag, die Registrierung unter *Apps & Features* mit Deinstallationsprogramm und einen optionalen Teil (standardmäßig aus): eine **Desktop-Verknüpfung**. Erneutes Installieren über eine ältere Version aktualisiert sie (das Programm vorher schließen, sonst meldet Windows die gesperrte Datei). **Deinstallieren** entfernt genau diese Dateien, die Verknüpfungen und die Registry-Einträge; es lässt die Logs **unberührt**.
* **Stille Installation:** `wifi-wabbit-<Version>-windows-x86_64-setup.exe /S /AllUsers` (oder `/CurrentUser`), optional `/DESKTOP`, `/D=C:\Zielordner` (muss der letzte Parameter sein, ohne Anführungszeichen). Stille Deinstallation: `"<Ordner>\Uninstall.exe" /S` oder der `QuietUninstallString` in der Registry.
* **Zip** `wifi-wabbit-<Version>-windows-x86_64.zip`: irgendwo entpacken und starten; **portabel**, weil es `portable.txt` enthält – die Logs gehen nach `wifi-wabbit-logs` neben dem Programm. Löscht man die Datei, wird wie beim installierten Programm nach `%LOCALAPPDATA%\wifi-wabbit\logs` geschrieben.

Die Release-`.exe` ist ein *Fenster*-Programm (kein Konsolenfenster). Fehler, die früher auf der Konsole landeten – das Fenster lässt sich nicht erzeugen (typisch: kein OpenGL-Treiber in einer virtuellen Maschine oder Remote-Sitzung), ein interner Fehler/Panic –, erscheinen stattdessen in einem Meldungsfenster. `cargo run` (Debug-Build) behält die Konsole.

**Nicht erledigt:** Code-Signatur (Windows SmartScreen warnt vor einem unbekannten Herausgeber, bis Installer und Programm signiert sind), ein MSI-Paket für Softwareverteilungssysteme (die stillen Schalter oben sind der Notbehelf), eine Prüfung auf eine laufende Instanz vor dem Aktualisieren.

**Erste Installer-Prüfung (empfohlen, noch nicht erfolgt – der Installer wurde nur unter Linux kompiliert und untersucht, nie gestartet):**
1. Installer als normaler Benutzer starten: *aktueller Benutzer* wird angeboten, der Ordner liegt unter `%LOCALAPPDATA%\Programs`, keine UAC-Abfrage. Als Administrator starten: beide Möglichkeiten erscheinen, *alle Benutzer* bietet die DNS-Option an. Folgt die Sprache Windows (Deutsch/Englisch)?
2. Startmenü-Eintrag und (falls angehakt) Desktop-Verknüpfung starten das Programm; „wifi-wabbit starten“ auf der Abschlussseite startet es **nicht erhöht** (der Installer kann erhöht laufen, den Start übernimmt der Explorer).
3. Logdateien entstehen unter `%LOCALAPPDATA%\wifi-wabbit\logs`, nicht neben dem Programm.
4. *Apps & Features*: Name, Version, Größe, Deinstallation funktioniert; danach sind Programmordner, Verknüpfungen und Registry-Schlüssel (`HKLM`/`HKCU` `Software\wifi-wabbit`, `…\Uninstall\wifi-wabbit`) weg, die Logs bleiben.
5. Aktualisierung: über dieselbe oder eine ältere Version im selben Modus installieren: der Eintrag bleibt einfach, der Ordner wird gemerkt.
6. Still: `/S /CurrentUser /DESKTOP` und `/S /AllUsers` aus einer erhöhten Eingabeaufforderung (die Desktop-Verknüpfung gibt es nur mit `/DESKTOP`).
7. Mit dem Release-Build ohne Konsole: ohne OpenGL starten (z. B. Remote-Sitzung auf einer Maschine ohne Treiber) und das Meldungsfenster statt eines stillen Beendens sehen.


### 6.4 Linux-Pakete: .deb und Arch

Beide entstehen in der CI aus dem fertigen Linux-Binary, **jedes mit eigenem Skript und eigenem Job** (`scripts/build-deb.sh` / `package-deb`, `scripts/build-arch.sh` / `package-arch`); so lässt sich ein Format reparieren oder neu starten, ohne das andere anzufassen. Beide hängen am Release neben dem `.tar.gz`, das für alle übrigen Distributionen der Weg bleibt.

| | Datei | Installation |
|---|---|---|
| Debian, Ubuntu, Mint, … | `wifi-wabbit_<Version>-1_amd64.deb` | `sudo apt install ./wifi-wabbit_<Version>-1_amd64.deb` (apt holt die Abhängigkeiten; `dpkg -i` nicht) |
| Arch, Manjaro, … | `wifi-wabbit-<Version>-1-x86_64.pkg.tar.zst` | `sudo pacman -U wifi-wabbit-<Version>-1-x86_64.pkg.tar.zst` |
| Arch aus dem Quelltext | `packaging/arch/PKGBUILD` | `cd packaging/arch && makepkg -si` (baut mit cargo; braucht den Repository-Checkout) |

**Lokal** (nach `cargo build --release -p wifi-wabbit`): `scripts/build-deb.sh` (braucht `dpkg-dev`) oder, unter Arch oder in einem `archlinux:base-devel`-Container, `scripts/build-arch.sh`; das Ergebnis liegt in `dist/`. Mit `--verify` wird das Paket zusätzlich installiert und wieder entfernt (Root, Netzwerk).

Beide installieren `/usr/bin/wifi-wabbit`, den Menüeintrag (`packaging/linux/wifi-wabbit.desktop`, Kategorie *Netzwerk*), die Icons (alle `hicolor`-PNG-Größen und das SVG) und beide READMEs (das `.deb` zusätzlich `copyright` und `changelog.Debian.gz`). Sonst wird nichts angefasst: kein Dienst, kein Einrichtungsskript. Das `.deb` wird auf Ubuntu 22.04 gebaut und braucht daher Ubuntu 22.04 / Debian 12 oder neuer (die genaue glibc-Version steht in seinem `Depends`).

**Abhängigkeitsverfolgung – drei Quellen, eine Tabelle.** Das Programm *linkt* nur gegen glibc und `libgcc`; die Fenster- und OpenGL-Bibliotheken (X11, XCB, xkbcommon, Wayland, EGL, GL) lädt es selbst mit `dlopen`, so dass `ldd` und `dpkg-shlibdeps` sie nicht sehen. Deshalb:
1. Bibliotheken in den ELF-Headern → `.deb`: `dpkg-shlibdeps` (Paketnamen **mit Mindestversionen**, z. B. `libc6 (>= 2.35)`); Arch: die Tabelle;
2. zur Laufzeit geladene Bibliotheken → **`packaging/runtime-libs.tsv`** (Soname → Debian-Paket → Arch-Paket), die einzige Stelle, die sie kennt;
3. optionale Helfer → `.deb`: `Suggests: network-manager`; Arch: `optdepends` (networkmanager, dhcpcd). Das Programm läuft auch ohne sie; die betroffenen Zeilen sagen dann „not measurable“.

Eine Tabelle, die unbemerkt veraltet, ergäbe ein Paket, das sich installieren lässt und dann kein Fenster öffnet; deshalb ist sie doppelt abgesichert: `scripts/runtime-libs.sh check` (in `build-linux`, direkt nach dem Build) schlägt fehl, wenn das Binary eine Bibliothek nennt, die nicht in der Tabelle steht, oder umgekehrt (und wenn die `linked`-Zeilen von der ELF-`NEEDED`-Liste abweichen) – typischerweise nach einem Update einer Abhängigkeit, die Meldung sagt, welche Zeile zu ergänzen oder zu entfernen ist; `sanity.sh` verlangt, dass die `depends` des PKGBUILD der Arch-Spalte entsprechen.

**Was die Paket-Jobs prüfen:** das `.deb` wird auf dem Runner mit apt installiert (das beweist, dass jeder Abhängigkeitsname unter Ubuntu existiert und aufgelöst werden kann), der Lader findet alle Bibliotheken der Tabelle, `desktop-file-validate` akzeptiert den Eintrag, `dpkg --verify` ist sauber, das Paket wird wieder entfernt, `Depends` enthält die erwarteten Einträge; `lintian` läuft nur zur Information (der Job scheitert daran nicht). Das Arch-Paket baut `makepkg` im offiziellen Container `archlinux:base-devel` (makepkg gibt es sonst nirgends; es verweigert Root, das Skript nimmt daher einen Wegwerf-Benutzer), danach `pacman -U` (löst die Abhängigkeiten aus den Arch-Repositories auf), Bibliotheksprüfung, `pacman -Qk`, Entfernen; der Job vergleicht die `depend`-Zeilen aus `.PKGINFO` mit der Tabelle; `namcap` nur zur Information. Die Builds sind reproduzierbar (`SOURCE_DATE_EPOCH` = Commit-Zeit; zwei Builds des `.deb` waren byte-identisch).

**Verhalten des installierten Programms:** der Log-Ordner ist `$XDG_DATA_HOME/wifi-wabbit/logs` (Standard `~/.local/share/wifi-wabbit/logs`), wenn das Programm unterhalb von `/usr` läuft – `/usr/bin` ist für den Benutzer nicht beschreibbar; von anderswo gestartet (tar.gz, `cargo run`) schreibt es weiter `wifi-wabbit-logs/` neben die Programmdatei; `WIFI_WABBIT_LOG_DIR` überstimmt beides.

**AppImage – absichtlich nicht gebaut.** (1) Ein AppImage bündelt Bibliotheken, aber hier müssen genau die Bibliotheken vom Host kommen: das Programm lädt die OpenGL-, X11- und Wayland-Bibliotheken des Hosts (der GL-Treiberstapel lässt sich nicht bündeln), es gäbe also kaum etwas zu bündeln. (2) Aktuelles Ubuntu braucht dafür `libfuse2`. (3) Das `.tar.gz` läuft schon auf jeder Distribution mit glibc ≥ 2.35. Bei Bedarf lässt es sich später als dritter Job (`package-appimage`) ergänzen.

**Nicht getan / offen:** die Lizenz ist in `Cargo.toml` angegeben (`MIT OR Apache-2.0`), das Repository enthält aber keine `LICENSE`-Dateien und nennt keinen Rechteinhaber – die `.deb`-Datei `copyright` nennt als Platzhalter „The wifi-wabbit authors“, und das Arch-Paket installiert keine Lizenzdatei; vor einer Verteilung Dateien und Rechteinhaber ergänzen. Die Betreuer-Adresse ist ein Platzhalter (siehe 6.2). Keine `arm64`-Pakete, kein Paket-Repository (apt/AUR): die Dateien kommen von der Release-Seite. **Nie auf einem echten System installiert:** beide Pakete wurden lokal gebaut und inspiziert (`dpkg-deb --info/--contents`, md5sums, Reproduzierbarkeit; `package()` des PKGBUILD mit Platzhaltern und der ganze Ablauf von `build-arch.sh` mit einem Platzhalter-`makepkg`), aber `apt`, `lintian`, `makepkg`, `pacman`, `namcap` und `desktop-file-validate` laufen nur auf GitHub.

**Erste Prüfung (empfohlen, noch nicht getan):** (1) unter Ubuntu 22.04 und 24.04 und Debian 12: `apt install ./….deb` holt die Bibliotheken, das Programm startet aus dem Menü mit Icon; (2) unter Arch: `pacman -U` ebenso, unter Wayland und unter X11; (3) der erste Start legt `~/.local/share/wifi-wabbit/logs` an; (4) `apt remove` / `pacman -R` lassen nur die Logs übrig.

### 6.5 Pre-Push-Check (Git-Hook)

`scripts/pre-push-check.sh` ist ein Git-Hook `pre-push` (`.githooks/pre-push` reicht nur an ihn weiter). Einmal **pro Clone** einschalten: `scripts/pre-push-check.sh --install` (dasselbe wie `git config core.hooksPath .githooks`). Bei jedem `git push` prüft er HEAD – die billigen Prüfungen aus dem CI-Job `sanity`, bevor etwas den Rechner verlässt, plus Reparaturen dessen, was sich reparieren lässt:

1. **Sauberer Baum:** verfolgte Dateien müssen committet sein (geprüft wird HEAD, und eine Reparatur würde fremde Änderungen in den Commit ziehen).
2. **Version aus der Commit-Betreffzeile:** beginnt sie mit `vX.Y.Z` (der Stil dieses Repositorys, z. B. `v0.8.1 Installer repariert`), ist das die Version. Niedriger als in `Cargo.toml` → Abbruch (Tippfehler); höher → sie wird die neue Version; ohne so einen Anfang bleibt es bei der Version aus `Cargo.toml`.
3. **READMEs:** beide müssen Status-Überschrift und Änderungsverlauf-Zeile für diese Version enthalten. Sie werden von Hand geschrieben, ein Fehlen **bricht den Push ab** und nennt, was zu ergänzen ist – bevor irgendetwas angefasst wird.
4. **Reparaturen** durch `scripts/sync-version.sh`: `Cargo.toml` (`[workspace.package]`), `Cargo.lock` (`cargo update --workspace`, möglichst offline – die Sperrdatei ist also immer aktuell), `packaging/arch/PKGBUILD` (`pkgver`; `pkgrel` geht bei neuer Version auf 1 zurück, ein von Hand gesetztes `pkgrel` bleibt sonst; `depends` wird aus `packaging/runtime-libs.tsv` neu geschrieben). Das Skript funktioniert auch allein: `scripts/sync-version.sh 0.9.0` setzt die Version überall außer in den READMEs.
5. **Prüfungen:** `scripts/sanity.sh` (bei einem gepushten Tag `vX.Y.Z` auf HEAD auch „Tag gleich Version“), `cargo fmt --all --check`; `shellcheck`, `desktop-file-validate` und `actionlint`, wenn installiert.
6. **Ergebnis:** hat Schritt 4 Dateien geändert und Schritt 5 bestanden, wird HEAD damit **geändert (amend)** – nicht, wenn HEAD schon auf einem Remote-Branch liegt oder `PRE_PUSH_NO_AMEND=1` gesetzt ist; dann bleiben die Dateien zum Committen geändert. In jedem Fall wird der Push einmal abgebrochen, weil der Commit, der gerade gepusht werden sollte, nicht der korrigierte war: **erneut pushen**.

Nicht geprüft: Pushes ohne HEAD (anderer Branch, `HEAD~2:main`) und das Löschen von Remote-Refs – bis zum Tag prüft das sonst niemand (die `sanity` der CI läuft für den Tag). Notausgang: `git push --no-verify`. Braucht `cargo` im `PATH` (es ist die Lock-Prüfung). Die Version in den Beispielen dieser README (`makensis -DVERSION=…`) wird nicht angefasst. **Getestet** in 12 Szenarien gegen Wegwerf-Repositories im SHA-256-Format mit einem Bare-Remote: stimmiger Push; fehlende READMEs (nichts angefasst); Versionssprung mit Reparaturen, amend und zweitem Push; `PKGBUILD`-Abweichung; veraltete `Cargo.lock`; uncommittete Änderung; niedrigere Version; veröffentlichter HEAD mit Tag-Push; Tag ≠ Version; Branch-Löschen; `PRE_PUSH_NO_AMEND`; manuelles `--run`. Nicht ausprobiert: Windows (Git for Windows bringt die nötige bash mit) und signierte Commits (ein amend würde nach der Signatur fragen).

Stand der Prüfung: `cargo fmt --check` und `cargo clippy -D warnings` sauber für den Host (alle Crates, auch die reinen Schichten des Windows- und des Android-Backends); `cargo test` für `core` (51), `backend-sim` (12, Integration), `backend-linux` (82), `backend-windows` (36, reine Schicht), `backend-android` (45, reine Schicht), `ui` (5) und die Desktop-App (9, Regeln für den Log-Ordner) grün; **für 0.8.12 nicht wiederholt:** `cargo check` für `x86_64-pc-windows-gnu` und `aarch64-linux-android` (die Toolchains für diese Ziele waren in der Umgebung dieses Releases nicht installiert) – die `cfg(windows)`-Module `perf.rs` (jetzt nur TCP-Statistik) und `elevate.rs` (jetzt nur die Erhöhungsprüfung), das `cfg(android)`-Modul `backend.rs` (eine Konstante umbenannt) und das NSIS-Skript (hier kein `makensis`) wurden deshalb nicht kompiliert; Desktop-Binary unter Xvfb gestartet und per Screenshot geprüft (1900, 1280, 1000, 800x360, 400 und 320 px Breite; 130 % Zoom; RSSI- und WPAD-Tooltip per simuliertem Hover; Android-Profil mit „not measurable“; Linux-Backend in einer Umgebung ohne cfg80211: Fehlermeldung „nl80211 not available“ im Log). **Kein Lauf mit echter WLAN-Hardware, überhaupt kein Lauf unter Windows (das Windows-Backend ist für `x86_64-pc-windows-gnu` typgeprüft, seine Parse- und Entscheidungslogik unter Linux getestet) und kein Lauf auf einem Android-Gerät (das Android-Backend ist für `aarch64-linux-android` typgeprüft, seine Deutungslogik unter Linux getestet).** `SO_BINDTODEVICE` ohne Root braucht Kernel ≥ 5.7, sonst `CAP_NET_RAW`. Release-Binary Linux x86_64: ca. 5,9 MB.

---

### 6.6 App-Icon

Ein Hase, dessen Ohren eine Hasenohr-Antenne sind, mit WLAN-Bögen dazwischen (*wabbit* = Elmer-Fudds „rabbit“; aus dem Falken von NetHawk wurde ein Hase). Eigene Grafik, keine bestehende Figur. Alles liegt in `assets/icon/` (dessen `README.md` hat Konzept und Palette): das Master-`wifi-wabbit.svg` (die einzige Datei, die man von Hand ändert), `make_icons.py` und `generated/`, das Ergebnis für jede Plattform. `generated/` ist absichtlich eingecheckt – auf den CI-Runnern gibt es weder librsvg noch Pillow, und die Builds brauchen die Dateien.

| Plattform | Verwendung | Wo |
|---|---|---|
| alle Desktops | Fenster-Icon (Titelleiste, Taskleiste), einkompiliert | `apps/desktop/src/main.rs` |
| Linux | `.deb` und Arch-Paket installieren jede `hicolor`-Größe (16–512 px) und das SVG; der Menüeintrag sagt `Icon=wifi-wabbit` | `scripts/build-deb.sh`, `packaging/arch/PKGBUILD` |
| Windows | Icon und Version in `wifi-wabbit.exe` (`winresource`); fehlt der Ressourcen-Compiler, gibt es nur eine Warnung, der Build läuft ohne Icon weiter | `apps/desktop/build.rs` |
| Windows | setup.exe, Uninstall.exe, die Verknüpfungen und „Apps & Features“ (der Installer legt `wifi-wabbit.ico` neben das Programm) | `installer/wifi-wabbit.nsi` |
| Android | adaptives Launcher-Icon mit Monochrom-Ebene (Themen-Icons, Android 13+), Legacy-PNGs für ältere Dichten | `apps/android/Cargo.toml` (`resources`, `icon`) |

Nach einer Änderung am Master: `scripts/make-icons.sh` (braucht `rsvg-convert`, Python mit Pillow und numpy), dann `generated/` einchecken; `scripts/make-icons.sh --check` vergleicht die eingecheckten Dateien mit dem, was der Master ergibt. `scripts/sanity.sh` prüft beim Push eines Tags (und im Pre-Push-Hook), dass die Dateien da sind, die die Builds brauchen, und dass die Android-Metadaten darauf zeigen. **Wayland** nimmt das Fenster-Icon vom Menüeintrag (die App-ID ist `wifi-wabbit`, wie die Desktop-Datei), nicht vom Programm. Nicht erledigt: ein Play-Store-Eintrag (`generated/android/play-store-512.png` liegt bereit), `android:roundIcon` (cargo-apk2 kann es nicht setzen).

## 7. Zusammenfassung der Korrekturen an der Vorversion

| Stelle | Vorversion | Korrektur |
|---|---|---|
| Android-UI | Flutter + `flutter_rust_bridge` | egui über NativeActivity, ein UI-Code für alle Plattformen |
| Traits | `async_trait` + `tokio` | synchron, Threads + `mpsc` |
| E1 IE-Tabelle | WNM-Sleep = Bit 22 | WNM-Sleep = Bit 17, Bit 22 = Multiple BSSID |
| E1 802.11r | MDE genügt | MDE **und** FT-AKM in der RSN-IE |
| E1 Android | k/v/r nicht über öffentliche API | ab API 30 `ScanResult.getInformationElements()`; Lücke nur API < 30/leere Liste |
| E2 Android | „einzige legale Option“ | Fallback für API < 30/leere Liste |
| A1 Linux | `CONNECT`/`DISCONNECT`/`ROAM`/`DEL_STATION` | je nach Treiber `AUTHENTICATE`/`ASSOCIATE`/`DEAUTHENTICATE`/`DISASSOCIATE` (SoftMAC) bzw. `CONNECT`/`ROAM` (FullMAC); `DEL_STATION` irrelevant; Beacon-Loss via CQM: `NOTIFY_CQM` → `ATTR_CQM` → Flag `ATTR_CQM_BEACON_LOSS_EVENT` (Zwischenfassung nannte fälschlich `NL80211_CQM_BEACON_LOSS_EVENT`) |
| B1 Linux | Retries/Beacon-Miss aus `/proc/net/wireless` | nl80211-Stationsinfo (`tx retries`, `tx failed`, `beacon loss`) |
| B2 Android | `ERROR_AUTHENTICATING`, `ERROR_ASSOCIATING` | nur `ERROR_AUTHENTICATING` benannt, `EXTRA_SUPPLICANT_ERROR` veraltet |
| B2 allgemein | Reason-Codes implizit vergleichbar | Zahlenräume getrennt (`ReasonDomain`) |
| C2 Windows | `dwRetransmittedSegments` | `dwRetransSegs`; EStats-Aktivierung braucht Admin |
| D1 | nur periodisch (5 s) | Default: automatisch nach jedem AP-Wechsel (NetHawk), manuell, optional periodisch |
| B3 | „±10 s“-Fenster | 10 s **vor** dem Ereignis; Nachlauf über `probe_id` |
| G2 | 24 Monate Retention | 90 Tage + 2 GB Gesamtgrenze |
| H3 | `neverForLocation` pauschal | nicht setzen, bis geklärt; `ACCESS_FINE_LOCATION` bleibt nötig |
| A2 | „ohne Probe-Requests“ | „ohne selbst zu scannen“; Daten stammen aus OS-Scans, Alter anzeigen |
| neu | — | A0 Adapterbindung, H4 Portabilität/Größe, Nicht-messbar-Prinzip (1.6), Statustabelle (0), Abschnitt 6 |

---

## 8. Änderungsverlauf

| Version | Änderungen |
|---|---|
| 0.8.13 | **CSV-Schlüssel, Verbindungsspalten, fehlende Zahlen; CSV-Referenz.** Aus der CSV-Prüfung: HTTP- und DNS-Check eines Laufs ließen sich nicht über einen Schlüssel verbinden (nur über gleiche Zeitstempel), `roaming.probe_id` zeigte nur auf den HTTP-Check, alle Check-Nummern beginnen mit jedem Programmstart wieder bei 1, während die Dateien 90 Tage liegen bleiben, die Linux-Station-Zähler `retries`/`beacon_loss` beginnen mit jeder Assoziation neu, ohne dass die Datei es markiert, und nur `connection` nannte SSID und BSSID. **Jede Tabelle beginnt jetzt mit `ts_ms, session, assoc, ssid, bssid`** (`roaming`: `from_bssid`/`to_bssid`; in den beiden aktiven Dateien wanderte `ts_ms` nach vorn). `session` = Programmstart; `assoc` = Assoziationszähler des Programms (`AssocTracker` in `monitor.rs`): eine neue Nummer für jeden gemessenen AP-Wechsel, jede Rückkehr der Verbindung, jedes Roam-/Connect-Ereignis, das die Messungen noch nicht gezeigt haben (die Nummer wird reserviert und von der ersten Messung übernommen, die den AP zeigt) und jedes Fallen von `retries`/`beacon_loss` bei unverändertem AP; `ssid`/`bssid` leer = nicht assoziiert (`link_stats`-Zeilen ohne Verbindung haben also leere Verbindungsspalten). Ereignisse: Roam/Connect tragen die Assoziation, die sie anlegen, ein Disconnect die, die endete; Checks tragen die Assoziation, in der sie gestartet wurden. **Neu in den Tabellen:** `run` in `active_probes`, `active_dns` und `roaming` (HTTP- und DNS-Check eines Laufs teilen es, ein Roam nennt den Lauf, den er gestartet hat; leer, wenn kein Check angehakt war), `trigger` in `active_probes`, und die Zahlen, die es nur im Text von `detail` gab: `duration_ms` (Start bis Ergebnis, egal welches) und `status` (HTTP-Status; leer ohne gültige Antwort – der Check behält dafür jetzt den Status einer beantworteten Anfrage, `ProbeOutcome::Ok` hat einen `status`). `active_dns.note` trägt den Grund, wenn eine Anfrage nicht gesendet werden konnte (`error` allein sagte nichts). **Ein fehlgeschlagener Schreibvorgang in `active_probes` oder `active_dns` wird gemeldet**, im Aufzeichnungsfeld wie bei einer passiven Tabelle, mit dem Namen der Tabelle (er ging still verloren). Dateien älterer Versionen bleiben über den Spaltennamen lesbar (nach Name lesen, nicht nach Position). **Größe:** jede Zeile trägt die Verbindung, die Mess-Tabellen wachsen um etwa 40 % (35–40 MB/Tag bei 500 ms); die 2-GB-Grenze greift dann nach etwa 55–60 Tagen (G2). **Neu:** [`docs/CSV.md`](docs/CSV.md) und [`docs/CSV-de.md`](docs/CSV-de.md), die Referenz aller sieben Tabellen. **Nach dem ersten Lauf auf echter Hardware (Linux, zwei erzwungene Verbindungsverluste, `assoc` hielt: er wechselte genau an den beiden AP-Wechseln und sonst nirgends, auch über Stopp und Neustart der Aufzeichnung):** (1) Zeilen eines Roams in einer Verbindungslücke hatten keine `ssid` – das Ereignis wurde bearbeitet, als die Messungen die Verbindung schon vermissten; ein Roam behält jetzt die SSID des AP, den er verlassen hat (ein Connect nicht: nach einer Lücke kann das ein anderes Netz sein); (2) andere Ereignisse hatten direkt nach einem Roam (die Nummer war nur reserviert) oder nach dem Verschwinden der Verbindung leere Verbindungsspalten – sie gehören jetzt zur Assoziation, die ein Roam/Connect gerade angekündigt hat, sonst zur aktuellen, sonst zu der, die vor höchstens 5 s endete (`AssocTracker::during`); (3) `roaming.retries_before` / `beacon_loss_before` waren leer, und der Befund sagte nichts von einem Retry-Schub, weil die letzte Messung vor dem Roam keine Station-Zähler hatte – das Fenster nimmt jetzt die erste und die letzte Messung, die den Zähler hat, und `beacon_loss_before` zählt auch die Beacon-Verlust-Ereignisse des Fensters (dieser Treiber bewegt den Zähler nie: durchgehend 0, 20 Ereignisse). An den aufgezeichneten Daten nachgespielt: 93 und 152 Retries, 10 Beacon-Verlust-Ereignisse vor den Roams. `link_stats`-Zeilen ohne Verbindung behalten mit Absicht leere `assoc`/`ssid`/`bssid`: leer = nicht messbar. **Dateinamen: erst die Zeit, am Ende die Tabelle** (`20261210_115204_001_connection.csv`). **Ort der Aufzeichnung:** das Log sagt beim Start, wohin die Dateien gehen, und beim Stopp, wo sie liegen und von wann bis wann; das Aufzeichnungsfeld behält Ordner und Zeitraum der letzten Aufzeichnung (`RecordingSpan` im `UiState`). Tests: `core` 68 (neu: 3 für Ereignis-Verbindungen, 2 für den Korrelator, Zeitraum, Dateinamen), `backend-sim` 15 Integration (neu: Start und Stopp einer Aufzeichnung; die CSV-Tests finden Dateien über die neuen Namen), `backend-linux` 82, `backend-windows` 36, `ui` 5. Wie zuvor hier nicht kompiliert: `cfg(windows)` `perf.rs`/`elevate.rs`, `cfg(android)` `backend.rs` und das NSIS-Skript (keines berührt `ProbeOutcome::Ok`, `LinkStats` oder den CSV-Code). |
| 0.8.12 | **Online-check-Karte neu gebaut; passive DNS-Latenz entfernt.** **Entfernt:** die passive DNS-Latenz (Zählerkarte) und alles, was nur für sie gebaut war – der Linux-Paket-Socket mit BPF-Filter und die `CAP_NET_RAW`-Behandlung (`early_init`, Ablegen der Capability), der Button „Enable DNS measurement“ mit Polkit und Neustart-Mechanismus, der Leser des Windows-DNS-Client-Ereignisprotokolls mit dem erhöhten `wevtutil`-Schalter und der Installer-Option `/DNSLOG`, die `.deb`-/Arch-Abhängigkeiten von `pkexec`/`libcap`, das Beispiel `dns_check` und das Modul `lifecycle` (siehe C3). Der DNS-Check (D3) misst wie zuvor und braucht kein Privileg. **Online-check-Karte:** die Zeilen „Online check“ und „DNS check“ sind aus der Verbindungskarte verschwunden. Die Karte hat denselben neutralen Rahmen wie die anderen; das Badge heißt nur noch „ACTIVE“ (orange). Zwei Checkboxen (HTTP, DNS) wählen, was zu einem Online-Check gehört, ein **„Check“**-Button führt die gewählten gemeinsam aus; dieselbe Auswahl läuft beim Start, nach jedem Connect und nach jedem AP-Wechsel (Einstellung `check_now` ersetzt `probe_now` und `dns_now`). HTTP und DNS, die zusammen gestartet werden, teilen sich einen *Lauf*: **eine Tabellenzeile je Lauf**, mit *When* (Zeit, Auslöser, AP), *HTTP* und *DNS* nebeneinander. DNS hat eine Zeile je Server – Punkt (grün / orange / rot), gecacht / ungecacht in ms, `#n` bei mehreren Servern, Adresse im Tooltip –, so sieht man, welcher Server geantwortet hat. Neueste zuerst, **30 Zeilen sichtbar, der Rest scrollt** (Höhe aus den echten Zeilen gemessen). URL und Domain sind nach unten in die Karte gewandert; der Domain-Tooltip erklärt, warum ein Zufallsname unterhalb der Domain gefragt wird (D3). Tests: `core` 51, `backend-sim` 12 Integration, `backend-linux` 82 (die DNS-Tests gingen mit dem Code), `backend-windows` 36, `ui` 5 (neu: die Tabelle zeigt 30 Zeilen). **Hier nicht kompiliert:** die `cfg(windows)`-Module `perf.rs` und `elevate.rs` (verkleinert), das `cfg(android)`-Modul `backend.rs` (eine Konstante umbenannt) und das NSIS-Skript – in dieser Umgebung gibt es weder ein Windows- noch ein Android-Ziel noch `makensis`. |
| 0.8.11 | **Verbindungskarte überarbeitet.** Die IPv4-Adresse ist aus der Karte raus (sie steht im Netzwerkprofil). Jeder Wert hat jetzt einen Tooltip, der sagt, was er ist – SSID, BSSID, Kanal/Band, Standard, Link-Rate, beide Checks und alle Zähler (Retries, Beacon-Verlust, Fehler, Verwürfe, Durchsatz, TCP-RTT/Retransmits, DNS-Latenz; wo die Plattform einen Hinweis hat, wie ein Wert zustande kam, wird er angehängt). **Kanal / Band** zeigt die Bänder, auf denen das Netz gerade angeboten wird (Access Points der verbundenen SSID, in der letzten Minute gesehen, mit ihrer Anzahl je Band; das benutzte Band ist hervorgehoben) – nicht die Bänder, die der Adapter unterstützt, die werden nicht gelesen. **HTTP-Check und DNS-Check sind getrennt:** jeder hat seine eigene Zeile in der Karte („Online check“, danach „DNS check“) mit einem eigenen klickbaren „check“ zum sofortigen Start, einem eigenen Schalter für die automatischen Läufe (Start, Connect, AP-Wechsel; neue Einstellung `dns_enabled`), einer eigenen Ergebnisliste, eigenen Logzeilen und einer eigenen CSV-Datei (`active_probes_*.csv`, `active_dns_*.csv`). Beide Zeilen zeigen das jüngste Ergebnis für den Access Point, an dem man hängt, egal wer es gestartet hat, mit Alter und Auslöser. Die eigene Namensauflösungszeit des HTTP-Checks gibt sich nicht mehr als „DNS-Latenz“ aus: der Zähler ist jetzt rein passiv, und die Zeit steht in einer neuen letzten Spalte `dns_ms` von `active_probes_*.csv`. **Fix:** der DNS-Check las die DNS-Server aus Netzwerkdetails, die einige Sekunden alt sein können; direkt nach dem Wechsel in ein anderes Netz konnte er die Server des vorigen Netzes fragen. Er liest sie jetzt frisch. Tests: `backend-sim` 13 Integrationstests (Schalter unabhängig, manueller Check bei ausgeschalteten Automatiken, eigene CSV mit `dns_ms`), `ui` 4 (Bänder). |
| 0.8.10 | **Aktiver DNS-Check: gecacht vs. ungecacht** (neuer Abschnitt D3). Die passive DNS-Zeit (C3) sieht nur echten Verkehr – meist Namen, die der Resolver des Routers oder der Firma im Cache hat –, 3–5 ms sagten also, wie weit der Resolver weg ist, nicht was ein Lookup kostet, wenn er das Internet fragen muss. Der neue Check fragt **jeden DNS-Server des Adapters direkt** (UDP, an den Adapter gebunden, höchstens drei, parallel) nach einem eindeutigen Namen `wabbit-<zufall>.<domain>` (**ungecacht**, Antwort NXDOMAIN) und zweimal nach der Domain selbst (**gecacht**); der Unterschied ist, was der Resolver upstream braucht. Die Domain ist einstellbar (Vorgabe `google.com`; sie braucht einen `A`-Eintrag an der Spitze, keinen Wildcard und eine unsignierte Zone – in einer signierten Zone kann ein Resolver das NXDOMAIN aus gecachten NSEC-Einträgen selbst bauen, und der Miss sähe wie ein Treffer aus). Er läuft bei jedem automatischen Online-Check (Start, Connect, AP-Wechsel) und per Knopf, erscheint in der Karte „Online check (HTTP and DNS)“, im Log und in einer eigenen Datei `active_dns_*.csv` – eigene Achse, nie in den passiven Tabellen. Nicht versteckt: Server auf Loopback (der systemd-resolved-Stub) und link-local-IPv6-Server werden aufgeführt, aber nicht gefragt; eine Antwort auf einen Namen, den es nicht geben kann (NXDOMAIN-Umschreibung), wird markiert; SERVFAIL/REFUSED stehen als solche da, nicht als Zeiten; DoH/DoT werden nicht erfasst. Kern: `dns_probe` (11 Tests, u. a. echter UDP-Socket und parallele Server); Linux: `SO_BINDTODEVICE` (1 Test); Simulation; 3 Integrationstests (Start mit CSV, manuell, ausgeschaltet). **Windows und Android: geschrieben wie ihre HTTP-Gegenstücke (`IP_UNICAST_IF`, `android_setsocknetwork`), aber nicht kompiliert und nicht gelaufen – die Entwicklungsumgebung hat kein solches Target.** Tests: `core` 50, `backend-linux` 113, `backend-sim` 9. |
| 0.8.9 | **Weniger eigener `unsafe`-Code und CSV-Formelschutz.** **Linux-Backend: 22 → 2 `unsafe`-Blöcke.** `rustix` (steckt über `winit` schon im Abhängigkeitsbaum, also kein neues Paket) übernimmt die Systemaufrufe – Netlink-Socket (öffnen, binden, senden, empfangen, Timeout), Thread-Capabilities (`capget`/`capset`), die Datei-Capability (`getxattr`), die Uhr – und `socket2` (schon im Einsatz) den Paketsocket samt BPF-Filter. `getifaddrs` entfällt: Interface-Adressen und Netzmasken kommen aus dem `RTM_GETADDR`-Dump, den der Lease-Leser schon nutzte (`Addr4` trägt jetzt `prefix_len`). Zwei Blöcke bleiben, jeder mit Begründung im Code: `NETLINK_ADD_MEMBERSHIP` (kein Crate kapselt es; erneutes Binden mit Gruppenmaske würde die Gruppen-IDs auf 32 begrenzen) und `bind` des Paketsockets (`sockaddr_ll`). Windows-FFI (Win32) und Android-FFI (`getaddrinfo`) sind von Natur aus `unsafe` und unverändert. Geprüft durch die bestehenden Tests (echter Paketsocket auf Loopback, echtes Ablegen von `CAP_NET_RAW`, echter Adress-Dump) und einen neuen Test für die Netzmaske. **Absichtlich nicht ersetzt** – HTTP-Probe, CSV-Sink und die Netlink-/nl80211-Parser enthalten gar kein `unsafe`, und `ureq`, `csv`, `neli`, `netlink-sys`, `wl-nl80211` brächten zusätzliche Pakete (das letzte braucht `tokio`) und würden `unsafe` verschieben oder hinzufügen statt es zu entfernen. **CSV-Injection:** eine SSID bestimmt, wer den Access Point betreibt, und sie landet in den Ereignistexten – `=HYPERLINK(…)` wäre von einer Tabellenkalkulation ausgeführt worden. Text, der mit `=`, `+`, `-`, `@`, Tab oder CR beginnt und keine einfache Zahl ist, bekommt jetzt ein führendes `'`; Zahlen (auch `-67`) bleiben unberührt (G1). 2 neue Tests; `backend-linux` 112, `core` 39. Die Testzahl der Desktop-App ist 9 (die Statuszeile nannte 8). |
| 0.8.8 | **Die CI startet nur noch für einen Tag `vA.B.C`** (vorher: jeder Push, Pull Requests, manuelle Läufe – die alles bauten, aber nie ein Release, weil den Release-Job nur Tags auslösten). Damit entfallen: der reine `sanity`-Lauf für gewöhnliche Pushes und der Entscheidungsschritt `heavy`, das Gate `all-green`, das Abbrechen älterer Läufe, das `run-name` aus 0.8.7. `release` wartet auf alle zehn Jobs davor und hat keine eigene Bedingung. Die Rust-Caches schreibt jetzt der Tag-Lauf. **CI-Warnungen beseitigt (21 im letzten Lauf):** `actions/checkout` kennt keinen Input `object-format` (er wurde ignoriert und bei jedem Checkout-Schritt bemängelt; die Checkouts liefen auch ohne ihn), er entfällt. `actions/upload-artifact@v4`, `download-artifact@v4` und `cache@v4` deklarieren Node 20, das GitHub abgeschaltet hat: jetzt `upload-artifact@v6`, `download-artifact@v7` und `cache@v5` (Node 24; die Artefakt-Actions brauchen Runner 2.327.1, den die gehosteten Runner haben). Der verbleibende Hinweis „No keystore secret set“ ist gewollt (temporärer APK-Schlüssel). |
| 0.8.6 | **CI-Korrektur (Android):** die APK wird gebaut; der Schritt „Check and name the APK“ scheiterte, weil `cargo-apk2` zwei Dateien in `target/release/apk/` hinterlässt – `wifi-wabbit-unaligned.apk` (Zwischenstand) und `wifi-wabbit.apk` (ausgerichtet und signiert) – und die Prüfung genau eine wollte. Sie ignoriert jetzt `*-unaligned.apk`. **`.gitignore`:** `dist/` (Ausgabeordner von `build-deb.sh`/`build-arch.sh`), `*.p12`, `*.pfx`, `.env` (die Schlüssel, die `sanity.sh` schon ablehnt), Editor- und Systemdateien (`.vscode/`, `*.swp`, `.DS_Store`, `__pycache__/`). |
| 0.8.5 | **App-Icon** (Hase mit WLAN-Bögen; Abschnitt 6.6): Master-SVG, Generator und erzeugte Dateien in `assets/icon/`, `scripts/make-icons.sh [--check]`. Verwendet für das Fenster-Icon (alle Desktops), die `.deb`-/Arch-Pakete (alle `hicolor`-Größen statt des alten Platzhalter-SVG), den Windows-Installer (Setup-/Deinstallations-Icon, Verknüpfungen, Apps & Features), `wifi-wabbit.exe` (`apps/desktop/build.rs` mit `winresource`; bestmöglich, ein fehlender Ressourcen-Compiler warnt nur) und den Android-Launcher (adaptiv + monochrom, `resources`/`icon` in `apps/android/Cargo.toml`). `scripts/sanity.sh` prüft die Icon-Dateien und die Android-Metadaten-Pfade. **Noch nicht auf einem echten Windows-, Wayland- oder Android-Gerät gesehen.** |
| 0.8.4 | **CI-Korrektur:** der Schritt „Look inside“ des Installer-Jobs scheiterte mit „missing in the installer: Uninstall.exe“ – das 7-Zip 26 des Runners listet den Uninstaller nicht auf (er entsteht erst bei der Installation; das ältere 7-Zip des lokalen Tests listete ihn). Die Liste prüft jetzt `wifi-wabbit.exe`, `README.md`, `README-de.md` und das Fehlen von `portable.txt`; der Uninstaller wird im Skript `installer/wifi-wabbit.nsi` geprüft (`WriteUninstaller`), und `makensis -WX` schlägt umgekehrt ohnehin an. Der Installer selbst war in Ordnung. |
| 0.8.3 | **Projektprüfung.** Behoben: `apps/android/Cargo.toml` wurde von `cargo apk2` gar nicht akzeptiert (`[[package.metadata.android]]` als Array, Activity als einzelne Tabelle) – jetzt eine einfache Tabelle plus `[[…application.activity]]` mit `NativeActivity`, Bibliotheksname und `MAIN`/`LAUNCHER`-Filter (cargo-apk2 kennt keine Standard-Activity; dein Paketname `wifiwabbit.app` bleibt); `scripts/sanity.sh` bewacht dieses Format; `median()` im Korrelator stürzt bei NaN nicht mehr ab; zwei falsche Pfade in Abschnitt 1.1 und die cargo-apk2-Hinweise in 6.1 korrigiert. Erneut geprüft: Formatierung, Clippy und alle 253 Host-Tests, die Release-Binärdatei gegen die Bibliothekstabelle, das NSIS-Skript, shellcheck/actionlint. **In dieser Sitzung nicht wiederholbar:** Clippy für die Android-/Windows-Ziele (Ziel-Bibliotheken nicht installierbar); die einzige Rust-Änderung ist die Einzeiler-Korrektur an `median` in `core`, die der Host-Build abdeckt. |
| 0.8.2 | **CI:** der Windows-Installer und die `.deb`-/Arch-Pakete starten jetzt erst, wenn **alle drei** Builds (Linux, Windows, Android) gelungen sind – vorher wartete jeder nur auf seinen eigenen Build – und das Release erst, wenn auch Installer und Pakete vorliegen. |
| 0.8.1 | **Pre-Push-Check** (`scripts/pre-push-check.sh`, Git-Hook in `.githooks/`, Abschnitt 6.5): die Version in einer Commit-Betreffzeile `vX.Y.Z …` wird in `Cargo.toml`, `Cargo.lock` und das Arch-`PKGBUILD` (`pkgver`, `depends`; neu: `scripts/sync-version.sh`) übernommen, ein Push wird abgelehnt, wenn den READMEs Überschrift und Änderungsverlauf-Zeile dazu fehlen, `sanity.sh` und `cargo fmt` laufen lokal, und Korrekturen werden in einen unveröffentlichten HEAD hineingeändert (amend). **CI:** die Jobs laufen jetzt in Stufen – sanity, dann alle Tests parallel, dann (erst wenn alle grün sind) alle Builds parallel, dann der Windows-Installer und die `.deb`-/Arch-Pakete; die Builds laufen nicht mehr neben den Tests. |
| 0.8.0 | **Linux-Pakete:** `.deb` (`scripts/build-deb.sh`) mit Abhängigkeitsverfolgung – `dpkg-shlibdeps` für die gelinkten Bibliotheken plus eine Tabelle (`packaging/runtime-libs.tsv`) für die X11-/Wayland-/OpenGL-Bibliotheken, die das Programm selbst lädt, und eine Prüfung, die fehlschlägt, wenn Binary und Tabelle auseinanderlaufen – und ein Arch-Paket (`packaging/arch/PKGBUILD`, `scripts/build-arch.sh`), jedes als eigener CI-Job nach dem Linux-Build, im Job installiert und wieder entfernt, mit dem Release veröffentlicht; Menüeintrag und Icon. Kein AppImage (6.4). **CI:** ein einfacher Push auf einen Branch startet jetzt nur noch den Job `sanity` (kein Compiler); die ganze Pipeline läuft für Pull Requests, den Standard-Branch, Tags und manuelle Läufe; `all-green` akzeptiert übersprungene Jobs nur bei einem einfachen Push. Sanity prüft auch die Paketdateien. **Linux-Programm:** aus einem Paket installiert (unterhalb von `/usr`) gehen die Logs nach `~/.local/share/wifi-wabbit/logs` statt neben die nicht beschreibbare Programmdatei. |
| 0.7.1 | **Verschiedene Compile fixes** |
| 0.7.0 | **Windows-Installer** (`installer/wifi-wabbit.nsi`, NSIS): pro Benutzer oder für alle, Startmenü, optionale Desktop-Verknüpfung, optionales DNS-Client-Protokoll, Deinstallation, stille Schalter, Englisch/Deutsch; in der CI auf Ubuntu gebaut und mit dem Release veröffentlicht; das Zip ist die portable Variante. **Windows-Programm:** die Release-`.exe` hat kein Konsolenfenster; schwere Fehler und Panics erscheinen in einem Meldungsfenster (`backend-windows::msgbox`); **der Log-Ordner unter Windows ist jetzt `%LOCALAPPDATA%\wifi-wabbit\logs`**, außer neben dem Programm liegt `portable.txt` (vorher immer neben dem Programm, was in Program Files scheitert). **CI:** läuft bei jedem Push auf jeden Branch; Sanity prüft zusätzlich, dass ein Tag der Version entspricht, dass die Version nie unter den neuesten Release-Tag fällt, den Bereich für Androids `versionCode`, LF/ausführbare Skripte; die APK wird auf den richtigen `versionName` geprüft. **Unter Windows nie ausgeführt.** |
| 0.6.1 | **CI:** GitHub-Actions-Workflow (`.github/workflows/ci.yml`): Vorabprüfungen (Version/README-Stimmigkeit, `Cargo.lock`, rustfmt, shellcheck, actionlint), danach je Variante (Linux, Windows, Android) Clippy `-D warnings` + Tests und parallel dazu die drei Release-Builds (Linux `.tar.gz`, Windows `.zip`, Android `.apk`); bei Tags `v*` ein GitHub-Release mit Prüfsummen. Neu: `scripts/sanity.sh`. **Code:** das gesamte Repository wurde einmal mit `cargo fmt` formatiert; vier alte Clippy-Warnungen behoben (`is_multiple_of`, zusammengelegtes `if`, `as_chunks`), damit `-D warnings` erzwungen werden kann; keine funktionale Änderung. **Auf GitHub noch nicht gelaufen.** |
| 0.6.0 | **Android-Backend (`backend-android`)** ersetzt in der Android-App die Simulation: Verbindung (SSID, BSSID, Signal, Kanal, Link-Raten, Standard), Access-Point-Liste mit Information Elements und Alter (damit *k/v/r* ab API 30; es wird kein Scan ausgelöst), Roam-/Connect-/Disconnect-Ereignisse aus 250-ms-Abfrage, DHCP-Server und Lease-Länge, Proxy, Byte-Zähler (`TrafficStats`), die Anforderung der Standortberechtigung mit Erklärung, wenn sie fehlt, und der an das WLAN-Netz gebundene Online-Check (`android_setsocknetwork` + Namensauflösung in diesem Netz). Unter Android nicht verfügbar und als solches gezeigt: Fehlerzähler, Retries, TCP-RTT/Retransmits, DNS-Latenz, Reason-Codes, Roam-Dauer, Lease-Zeiten, MAC, WPAD. **Noch nicht auf einem Gerät gelaufen** – siehe „Erste Android-Prüfung“ (A1). **Kern:** `core::http_probe` nimmt einen Plattform-Resolver an (`run_report_with`). |
| 0.5.0 | **Windows-Backend (`backend-windows`)** ersetzt unter Windows die Simulation: Adapter, Verbindung und Link-Raten, Access-Point-Liste mit IEs und Alter (Native Wifi, es wird kein Scan ausgelöst), Roam-/Connect-/Disconnect-Ereignisse mit Windows-Reason-Codes (`WlanRegisterNotification`), DHCP-Lease und -Server, WinINET-/WinHTTP-Proxy, Schnittstellenzähler, **TCP-RTT und Retransmits** (Administrator), **DNS-Latenz** aus dem DNS-Client-Ereignisprotokoll mit der Schaltfläche **„Enable DNS measurement“** (erhöhtes `wevtutil`) und der an den Adapter gebundene Online-Check (`IP_UNICAST_IF`). **Noch nicht unter Windows gelaufen** – typgeprüft und unter Linux mit synthetischen Daten unit-getestet; siehe „Erste Windows-Prüfung“ (A1). **Kern:** die HTTP-Probe ist nach `core::http_probe` gewandert und wird von Linux und Windows geteilt; `mask_userinfo` nach `core::text`. |
| 0.4.3 | **DNS-Latenz ohne dauerhafte Capability:** das Programm öffnet den DNS-Paket-Socket beim Start und **legt dann `CAP_NET_RAW` ab**, die GUI läuft also nie damit (geprüft als unprivilegierter Benutzer mit echter Datei-Capability). Neuer Button **„Enable DNS measurement“** in der Zählerkarte: ein Polkit-Dialog führt `setcap cap_net_raw+ep` auf der eigenen Programmdatei aus, danach startet **„Restart to enable DNS measurement“** das Programm sauber neu (vorher werden Dateien geschlossen). Der Tooltip erklärt, wann der Button nicht helfen kann (kein `pkexec`/`setcap`; Capability vorhanden, aber wirkungslos, z. B. `nosuid`). Neue Diagnose `--example dns_check`. |
| 0.4.2 | **Fix:** Die Access Points der verbundenen SSID verschwanden zusammen mit der Liste „Other detected Wi-Fi networks“ (der Kernel wirft Scan-Einträge nach ~30 s ohne Scan weg). Sie werden jetzt 30 min lang gemerkt, mit Alter *Last seen* (Kopfzeile „Alternatives last scanned …“, Spalte bzw. „seen N s ago“; veraltete Signalwerte gedämpft). Eine andere SSID beginnt eine neue Liste, eine kurze Trennung behält sie. **Fix:** Der automatische Online-Check lief nur nach einem Roam; er läuft jetzt auch für die erste Verbindung beim Programmstart und nach jeder neuen Verbindung/SSID-Änderung (siehe D1). **Linux-Backend:** *TCP RTT* und *TCP retrans* aus `sock_diag`, *DNS latency* aus einem passiven DNS-Listener (braucht `CAP_NET_RAW`, mit markiertem Rückfall auf die DNS-Zeit des Online-Checks); die Zählerkarte sagt, warum ein Wert fehlt; ein Backend-Fehler erscheint jetzt als Tooltip statt als nacktes „not measurable“. |
| 0.4.1 | **Linux-Backend:** *Lease obtained/expires* und *DHCP* kommen jetzt aus der Kernel-Adresslebensdauer (funktioniert mit jedem DHCP-Client); DHCP-Server/WPAD zusätzlich über `dhcpcd -U`, und alle Client-Quellen dürfen auf jede Adresse des Interfaces passen; **Proxy wird jetzt gelesen** (Umgebung, GNOME, KDE) statt immer „nicht messbar“; „none via DHCP“ bei WPAD, wo NetworkManager die Option als angefragt meldet; Tooltips an den DHCP- und Proxy-Zeilen listen, was jede Quelle sagte bzw. warum sie nichts hatte; Lease-Zeiten zeigen das Datum, wenn nicht heute; Hilfsprogramme können bei großer Ausgabe nicht mehr hängen. |
| 0.4.0 | **UI:** größere Schriftskala (Tabellenköpfe und Zähler-Karte waren zu klein); ein durchgängiges 1–3-Spalten-Layout statt Breit-/Tab-Modi — auf kleinen Bildschirmen wird nichts ausgeblendet, Sprungleiste bei einer Spalte, Textzoom `A-`/`A+`; RSSI-Graph mit dBm-Achse, Qualitätszonen, Zeitachse und RSSI-Tooltip; IPv4 (alle Adressen) neben IPv6, leere Listen als „none“; Badges werden nie abgeschnitten. **Desktop:** Option `--size WxH`. |
| 0.3.0 | **Fix:** Der Online-Check unter Linux löste keinen Hostnamen auf (jedes Mal DNS-Fehler) — Regressionstest ergänzt. **Neu:** DHCP, DHCP-Server und Lease-Zeiten unter Linux (networkd / NetworkManager / dhclient); WPAD-Tooltip; Proxy/WPAD sind jetzt dreiwertig (kein „keiner“ mehr, wo nichts gemessen wurde). **UI, Log-Meldungen und Befundtexte sind jetzt englisch.** |
| 0.2.2 | Dokumentation und Code-Kommentare englisch; deutsche README als `README-de.md` beibehalten |
| 0.2.1 | RustRover-Projekt (`.run/`, `rust-toolchain.toml`), `scripts/build-apk.sh` für die APK |
| 0.2.0 | Linux-Backend: nl80211 (eigene Generic-Netlink-Schicht), sysfs/proc, HTTP-Probe |

---

*Dieses Dokument ist die verbindliche Grundlage für die Umsetzung. Änderungen an Anforderungen erfolgen hier, nicht im Code.*
