# CSV-Referenz

Version 0.8.13 · Englisch: [CSV.md](CSV.md) · Anforderung: README G1 / G2

wifi-wabbit schreibt sieben Tabellen, solange **Aufzeichnung** an ist. Jede Tabelle hat eigene Dateien;
bei ausgeschalteter Aufzeichnung wird nichts geschrieben. Diese Seite sagt, was jede Spalte bedeutet,
in welcher Einheit, wann eine Zelle leer ist und wie die Tabellen zusammengehören.

## 1 · Dateien

| | |
|---|---|
| **Ordner** | siehe README G1 (`WIFI_WABBIT_LOG_DIR` überschreibt ihn); das Aufzeichnungsfeld zeigt die offenen Dateien |
| **Name** | `<Tabelle>_<JJJJMMTT_HHMMSS>_<lfd>.csv` – die Zeit ist die **lokale** Zeit, zu der die Datei angelegt wurde; `<lfd>` (3 Stellen) zählt alle neuen Dateien eines Programmstarts über alle Tabellen, beginnend mit 001 |
| **Kodierung** | UTF-8, **ohne BOM**, Zeilenende LF |
| **Kopfzeile** | erste Zeile **jeder** Datei; Spalten immer über den **Namen** lesen, nie über die Position |
| **Quoting** | RFC 4180: ein Feld mit `,` `"` CR oder LF steht in doppelten Anführungszeichen, ein `"` darin wird verdoppelt |
| **Formeln** | Text, den eine Tabellenkalkulation ausführen würde (beginnt mit `=`, `+`, `-`, `@`, Tab oder CR und ist keine einfache Zahl), bekommt ein führendes `'`; Zahlen, auch negative, bleiben unverändert |
| **Rotation** | eine Tabelle bekommt eine neue Datei (mit Kopfzeile), wenn ihre Datei 10 MiB erreicht |
| **Aufbewahrung** | Dateien, die älter als 90 Tage sind (nach Änderungszeit), werden gelöscht, und die ältesten gehen zuerst, solange alle CSV-Dateien zusammen 2 GiB überschreiten; offene Dateien bleiben. **Beides wird beim Start der Aufzeichnung angewendet**, nicht laufend während einer langen Aufzeichnung |

**Leere Zelle = nicht messbar** (die Plattform liefert den Wert nicht, oder es gab keinen). Sie steht nie
für `0`. Eine `0` ist eine gemessene Null.

**Dateien verschiedener Versionen.** Im Log-Ordner können Dateien mehrerer Versionen nebeneinander
liegen, und die Spaltenliste ändert sich zwischen Versionen (Abschnitt 7). Dateien einer älteren
Version haben die neueren Spalten einfach nicht; wer über den Spaltennamen liest – etwa mit
`pandas.concat` über die Dateien –, bekommt sie leer.

## 2 · Konventionen

| | |
|---|---|
| `ts_ms` | Millisekunden seit 1970-01-01 00:00:00 **UTC** (Unix-Epoche), ganze Zahl. Passive Tabellen: Zeit der Messung bzw. des Ereignisses. Aktive Tabellen: siehe Abschnitt 5 |
| `*_ms` | Millisekunden. Nur in `active_dns` mit Nachkommastellen (`5.50`), sonst ganzzahlig |
| `bssid`, `*_bssid` | `aa:bb:cc:dd:ee:ff`, Kleinbuchstaben |
| `rssi_dbm` | dBm, negative ganze Zahl |
| Text | Englisch; Freitext (`ssid`, `detail`, `finding`, `text`, `note`) kann alles enthalten, was Netz oder Betriebssystem melden |

## 3 · Wie die Tabellen zusammengehören

```
connection / link_stats   eine Zeile je Messung, in beiden gleiches ts_ms (solange verbunden)
roaming                   eine Zeile je Roam ─ session, run, probe_id ─┐
events, anomalies         über ts_ms                                   │
                                                                       ▼
active_probes             eine Zeile je HTTP-Check ── session + run ── active_dns   eine Zeile je DNS-Server
(session, run, probe_id)                                               (session, run, check_id)
```

* **`session`** – der Zeitpunkt (Skala von `ts_ms`), zu dem das Programm gestartet wurde. `run`,
  `probe_id` und `check_id` werden **mit jedem Programmstart** neu ab 1 gezählt; eine Nummer allein ist
  daher zwischen Dateien verschiedener Starts mehrdeutig. **`session` + Nummer ist der Schlüssel.**
* **`run`** – was ein Auslöser (Start, Verbindung, AP-Wechsel, Knopf) zusammen gestartet hat: HTTP-
  und DNS-Check eines Laufs haben dasselbe `run`. Ist nur ein Check angehakt, gibt es nur Zeilen dieses
  Checks.
* **`probe_id`** – der HTTP-Check; **`check_id`** – der DNS-Check. Es sind verschiedene Nummern, auch
  innerhalb eines Laufs (die `run`-Nummer, der HTTP- und der DNS-Check nehmen je eine aus demselben
  Zähler); verbunden wird also über `run`, nicht über die Ids.
* **`roaming.run`** ist der Lauf, den der Roam gestartet hat; leer, wenn kein Check angehakt war.
  `roaming.probe_id` ist der HTTP-Check dieses Laufs (leer, wenn HTTP nicht angehakt war – die
  DNS-Zeilen findet man trotzdem über `run`).
* Alles andere läuft über die Zeit: `ts_ms` von `roaming` / `events` / `anomalies` gegen die Messungen
  von `connection` und `link_stats` (standardmäßig 500 ms Abstand).

```python
import glob, pandas as pd
read = lambda t: pd.concat(pd.read_csv(f) for f in sorted(glob.glob(f"{t}_*.csv")))
probes, dns, roam = read("active_probes"), read("active_dns"), read("roaming")
runs  = probes.merge(dns, on=["session", "run"], suffixes=("_http", "_dns"))   # beide Checks eines Laufs
after = roam.merge(probes, on=["session", "run"], suffixes=("_roam", "_http")) # Roam → sein HTTP-Check
```

## 4 · Passive Tabellen

Eine Zeile je Monitor-Takt (Einstellung `poll_ms`, Standard 500 ms, 100–5000 ms) und bei Ereignissen.
Der Abstand ist die Einstellung, keine Garantie: ein belastetes System kann einen Takt verzögern.

### `connection` – die Verbindung, eine Zeile je Takt, **solange verbunden**

| Spalte | Typ | Bedeutung |
|---|---|---|
| `ts_ms` | int | Zeit der Messung |
| `ssid` | Text | Netzname, wie ihn das Betriebssystem meldet |
| `bssid` | Text | Access Point, mit dem der Adapter assoziiert ist |
| `rssi_dbm` | int | Empfangsstärke (dBm) |
| `signal_pct` | int 0–100 | **Linux, Android:** `clamp(2·(rssi_dbm + 100), 0, 100)`, also −100 dBm = 0, −50 dBm = 100. **Windows:** die eigene „Signalqualität“ des Treibers (`wlanSignalQuality`), *nicht* aus `rssi_dbm` abgeleitet – zwischen den Plattformen nicht vergleichbar |
| `channel` | int | Kanalnummer (Band aus `freq_mhz`) |
| `freq_mhz` | int | Mittenfrequenz des Kanals |
| `standard` | Text | `a/b/g`, `Wi-Fi 4` … `Wi-Fi 8` – die PHY-Generation der aktuellen Verbindung |
| `rx_mbps`, `tx_mbps` | float | ausgehandelte Verbindungsrate (Mbit/s), **nicht** der Durchsatz; kann gebrochen sein; leer, wenn das Betriebssystem keine liefert |

Keine Zeile, solange getrennt (`link_stats` läuft weiter).

### `link_stats` – Zähler, eine Zeile je Takt (auch getrennt)

Alle Zähler sind **kumulativ**, nicht je Intervall – man bildet Differenzen. Der Geltungsbereich hängt von der Quelle ab:

| Spalte | Linux | Windows | Android |
|---|---|---|---|
| `rx_bytes`, `tx_bytes` | Schnittstellenzähler (sysfs) | Schnittstellenzähler | Verkehrsstatistik des Geräts |
| `rx_errors`, `tx_errors`, `rx_dropped`, `tx_dropped` | Schnittstellenzähler (sysfs) | Schnittstellenzähler (`errors`, `discards`) | leer |
| `retries` | MAC-TX-Wiederholungen der **Station, seit der Assoziation – bei jedem Roam zurück auf 0** | leer | leer |
| `beacon_loss` | Beacon-Verluste der **Station, seit der Assoziation – bei jedem Roam zurück auf 0** | leer | leer |

Schnittstellenzähler werden von einem Roam nicht zurückgesetzt; sie beginnen nur neu, wenn die
Schnittstelle oder der Treiber neu angelegt wird. **`retries` und `beacon_loss` fallen unter Linux bei
jeder Assoziation zurück** – die Datei hat keine Spalte, die die neue Assoziation markiert; das
`bssid` aus `connection` zum selben `ts_ms` tut es. Eine negative Differenz zweier Zeilen heißt daher
„neue Assoziation“, nicht „negative Wiederholungen“.

### `roaming` – eine Zeile je Roam

| Spalte | Typ | Bedeutung |
|---|---|---|
| `ts_ms` | int | Zeit des Roam-Ereignisses, wie das Plattform-Backend sie liefert |
| `from_bssid`, `to_bssid` | Text | verlassener / neuer Access Point |
| `reason_domain` | Text | Zahlenraum von `reason_value`: `Ieee80211`, `WindowsWlan` oder `AndroidSupplicant` (Rust-Enum-Name); leer ohne Grund |
| `reason_value` | int | Grundcode **in dieser Domäne** – Werte verschiedener Domänen sind nicht vergleichbar; leer ohne Grund |
| `duration_ms` | int | Dauer des Roams, wie die Plattform sie meldet; leer, wenn unbekannt |
| `retries_before`, `rx_errors_before`, `beacon_loss_before` | int | **Zunahme** des Zählers in den 10 s vor dem Roam (letzte minus erste Messung des Fensters; `0`, wenn das Fenster nur eine Messung hat oder der Zähler zurückgefallen ist); leer, wenn das Fenster keine Messung enthält (z. B. Roam gleich nach dem Start) oder die Plattform den Zähler nicht hat (Windows: `retries`, `beacon_loss`; Android: alle drei) |
| `rssi_before` | int | letzte RSSI-Messung vor dem Roam (dBm) |
| `inferred_ft` | bool | **Schluss, keine Messung:** `true`, wenn `duration_ms` < 100 (wahrscheinlich Fast Transition), `false` bei ≥ 200 (wahrscheinlich voller Handshake), leer dazwischen oder ohne Dauer |
| `session`, `run`, `probe_id` | int | Schlüssel der Checks, die der Roam gestartet hat (Abschnitt 3); `session` ist immer gesetzt, `run` und `probe_id` sind leer, wenn kein Check angehakt war |
| `finding` | Text | ein Satz, den der Korrelator aus obigen Spalten gebildet hat |

### `events` – was die Plattform gemeldet hat

| Spalte | Typ | Bedeutung |
|---|---|---|
| `ts_ms` | int | Zeit des Ereignisses |
| `kind` | Text | `connect`, `disconnect`, `roam`, `supplicant_state`, `dhcp`, `dns_failure`, `beacon_loss`, `link_state` |
| `detail` | Text | derselbe Text wie die Logzeile; BSSIDs sind auf die letzten drei Bytes gekürzt (`…11:22:02`) – vollständige Adressen stehen in `roaming` |

### `anomalies` – Abweichungen, die der Korrelator bei einem Roam markiert hat

| Spalte | Typ | Bedeutung |
|---|---|---|
| `ts_ms` | int | Zeit des Roams |
| `metric` | Text | `roam_duration_ms` (länger als das Dreifache des Medians der letzten 5 Minuten, mindestens 300 ms) oder `rssi_dbm` (RSSI vor dem Roam mindestens 15 dB unter dem Median der letzten 5 Minuten) |
| `value` | float | der gemessene Wert |
| `baseline` | float | der Median, mit dem verglichen wurde |
| `text` | Text | der im Log gezeigte Satz |

## 5 · Aktive Tabellen

Die Checks **erzeugen Verkehr**, deshalb haben sie eigene Dateien und werden nie in die passiven
gemischt. Ein Check läuft beim Programmstart, nach jeder Verbindung und jedem AP-Wechsel (jeweils nur,
wenn angehakt) und auf den Knopf **Check**.

* **`ts_ms` ist der Start des Checks; die Zeile wird geschrieben, wenn der Check endet** (ein Timeout
  dauert Sekunden). Bei überlappenden Checks sind die Zeilen deshalb nicht nach `ts_ms` sortiert.
* Ein Check, der **endet, nachdem die Aufzeichnung gestoppt wurde**, hinterlässt keine Zeile; einer, der
  vor dem Start der Aufzeichnung begann und währenddessen endet, schon.
* Jeder Check holt sich seine DNS-Server zum Zeitpunkt seines Laufs aus den aktuellen Netzwerkdetails
  des Adapters.

### `active_probes` – HTTP-Check, eine Zeile je Check

| Spalte | Typ | Bedeutung |
|---|---|---|
| `session`, `run`, `probe_id` | int | Schlüssel (Abschnitt 3) |
| `ts_ms` | int | Start des Checks |
| `url` | Text | die abgefragte URL (nur `http://` – HTTPS ist nicht umgesetzt) |
| `outcome` | Text | `ok` (Status 2xx/3xx; bei `…/generate_204` nur 204), `http_error` (anderer Status – bei `generate_204` auch 200, was ein Captive Portal antwortet), `dns_error`, `tcp_refused`, `tls_error`, `timeout` |
| `detail` | Text | die Zeile aus der Oberfläche (`OK · 24 ms`, `HTTP 503 · 80 ms`, `Timeout after 3000 ms` …); Text für Menschen, ausgewertet werden die Zahlenspalten |
| `duration_ms` | int | Start des Checks bis zu seinem Ergebnis, **egal welches** (Antwort, Fehler oder Timeout); enthält Namensauflösung und Verbindungsaufbau |
| `status` | int | HTTP-Status der Antwort; leer, wenn es keine gab (Netzfehler, unlesbare Antwort, ungültige URL) |
| `dns_ms` | int | Zeit, die der **HTTP-Check selbst** für die Namensauflösung über den System-Resolver brauchte (was eine Anwendung erlebt, Caches eingeschlossen); leer, wenn die Auflösung scheiterte oder der Host eine IP-Adresse ist. **Nicht** das Ergebnis des DNS-Checks |

Die Zeile hat **weder BSSID noch Auslöser** – beides steht in `active_dns` desselben Laufs oder in
`connection` zum `ts_ms`.

### `active_dns` – DNS-Check, eine Zeile je DNS-Server eines Checks

Je Server fragt der Check einen eindeutigen Namen, den es nicht geben kann (`wabbit-<zufall>.<domain>`,
der Resolver muss nach oben fragen – **uncached**, Antwort `NXDOMAIN`), und die Domain selbst zweimal
(**cached**). Höchstens drei Server je Check, parallel; Server auf Loopback und Link-Local-IPv6 werden
nicht gefragt.

| Spalte | Typ | Bedeutung |
|---|---|---|
| `session`, `run`, `check_id` | int | Schlüssel (Abschnitt 3); alle Zeilen eines Checks teilen sie |
| `ts_ms` | int | Start des Checks (in allen Zeilen des Checks gleich) |
| `bssid` | Text | Access Point, an dem der Adapter beim Start des Checks war |
| `trigger` | Text | `at start`, `after connect`, `after roam`, `manual` |
| `domain` | Text | die Domain des Checks (Einstellung) |
| `server` | Text | der gefragte DNS-Server (IP-Adresse) |
| `cached_ms`, `uncached_ms` | float | Antwortzeit in ms mit zwei Nachkommastellen; leer, außer die Antwort war brauchbar (`NOERROR` oder `NXDOMAIN`) |
| `cached_result`, `uncached_result` | Text | `NOERROR`, `NXDOMAIN`, `SERVFAIL`, `REFUSED`, `FORMERR`, `NOTIMP`, `rcode <n>`, `timeout` oder `error` (die Anfrage konnte nicht gesendet werden – der Grund steht in `note`) |
| `note` | Text | leer, wenn nichts zweifelhaft ist. Sonst: warum man den Zahlen nicht trauen kann (`answers a name that cannot exist …` – NXDOMAIN-Umschreibung oder Wildcard; `the resolver refused or failed the lookup`) und/oder der Grund für `error` (`queries failed: …`, `cached query failed: …`, `uncached query failed: …`), getrennt durch `; ` |

Ein DNS-Check, der **keinen Server zu fragen hat** (keiner vergeben, oder nur Loopback/Link-Local),
schreibt **keine Zeile**; der Grund steht nur im Log.

## 6 · Was die Dateien nicht sagen können

* **Retries / Beacon-Verlust unter Linux** fallen bei jeder Assoziation zurück, siehe `link_stats`.
  Unter Windows und Android gibt es sie nicht.
* **`signal_pct`** hat zwei Definitionen (Linux/Android gegenüber Windows).
* **Zeitstempel der aktiven Tabellen sind Startzeiten**, die Zeilenfolge ist die Reihenfolge des Endes.
* **Zähler werden abgetastet**, nicht je Frame protokolliert: ein Roam zwischen zwei Messungen zeigt
  sich in der Differenz der umgebenden Zeilen; das 10-s-Fenster von `roaming` ist eine andere, kürzere
  Sicht auf dieselben Daten.
* **Ein fehlgeschlagener Schreibvorgang** (Platte voll, Ordner weg) erscheint im Aufzeichnungsfeld als
  `CSV error: <Tabelle>: <Grund>`; die Zeile geht verloren.

## 7 · Schema-Verlauf

| Version | Änderung |
|---|---|
| **0.8.13** | `active_probes`: neue erste Spalten `session`, `run`; neue Spalten `duration_ms`, `status` (vor `dns_ms`). `active_dns`: neue erste Spalten `session`, `run`; `note` trägt jetzt auch den Grund eines `error`. `roaming`: neue Spalten `session`, `run` (vor `probe_id`). Ein fehlgeschlagener Schreibvorgang in eine aktive Tabelle wird gemeldet wie einer in eine passive. |
| 0.8.12 | keine (die Kopfzeilen sind die von 0.8.11) |
| 0.8.11 und früher | die obigen Spalten ohne die Änderungen von 0.8.13. Frühere Schritte stehen in der README-Tabelle: 0.8.11 `active_probes.dns_ms`, 0.8.10 die Datei `active_dns`, 0.8.9 der Formelschutz |
