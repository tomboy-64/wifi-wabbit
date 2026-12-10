# CSV-Referenz

Version 0.8.13 · Englisch: [CSV.md](CSV.md) · Anforderung: README G1 / G2

wifi-wabbit schreibt sieben Tabellen, solange **Aufzeichnung** an ist. Jede Tabelle hat eigene Dateien;
bei ausgeschalteter Aufzeichnung wird nichts geschrieben. Diese Seite sagt, was jede Spalte bedeutet,
in welcher Einheit, wann eine Zelle leer ist und wie die Tabellen zusammengehören.

## 1 · Dateien

| | |
|---|---|
| **Ordner** | siehe README G1 (`WIFI_WABBIT_LOG_DIR` überschreibt ihn). Das Log unten sagt beim Start der Aufzeichnung, wohin die Dateien gehen, und beim Stopp, wo sie liegen und **von wann bis wann** sie lief; das Aufzeichnungsfeld zeigt während der Aufzeichnung die offenen Dateien und danach Ordner und Zeitraum der letzten Aufzeichnung |
| **Name** | `<JJJJMMTT_HHMMSS>_<lfd>_<Tabelle>.csv`, z. B. `20261210_115204_001_connection.csv` – erst die Zeit, damit ein Ordner nach Zeit sortiert, am Ende die Tabelle. Die Zeit ist die **lokale** Zeit, zu der die Datei angelegt wurde; `<lfd>` (3 Stellen) zählt alle neuen Dateien einer Aufzeichnung über alle Tabellen, beginnend mit 001 |
| **Kodierung** | UTF-8, **ohne BOM**, Zeilenende LF |
| **Kopfzeile** | erste Zeile **jeder** Datei; Spalten immer über den **Namen** lesen, nie über die Position |
| **Quoting** | RFC 4180: ein Feld mit `,` `"` CR oder LF steht in doppelten Anführungszeichen, ein `"` darin wird verdoppelt |
| **Formeln** | Text, den eine Tabellenkalkulation ausführen würde (beginnt mit `=`, `+`, `-`, `@`, Tab oder CR und ist keine einfache Zahl), bekommt ein führendes `'`; Zahlen, auch negative, bleiben unverändert |
| **Rotation** | eine Tabelle bekommt eine neue Datei (mit Kopfzeile), wenn ihre Datei 10 MiB erreicht |
| **Aufbewahrung** | Dateien, die älter als 90 Tage sind (nach Änderungszeit), werden gelöscht, und die ältesten gehen zuerst, solange alle CSV-Dateien zusammen 2 GiB überschreiten; offene Dateien bleiben. **Beides wird beim Start der Aufzeichnung angewendet**, nicht laufend während einer langen Aufzeichnung |
| **Größe** | etwa 35–40 MB je Tag bei den üblichen 500 ms (die beiden Mess-Tabellen machen fast alles aus). Damit entscheiden die 2 GiB – nicht die 90 Tage –, wie lange Dateien bleiben: grob 55–60 Tage ununterbrochener Aufzeichnung |
| **Datenschutz** | jede Zeile trägt SSID und BSSID; **jede einzelne Datei** verrät also, in welchem Netz und an welchem Access Point sie aufgenommen wurde – vor dem Weitergeben prüfen |

**Leere Zelle = nicht messbar** (die Plattform liefert den Wert nicht, oder es gab keinen). Sie steht nie
für `0`. Eine `0` ist eine gemessene Null.

**Dateien verschiedener Versionen.** Im Log-Ordner können Dateien mehrerer Versionen nebeneinander
liegen, und die Spaltenliste ändert sich zwischen Versionen (Abschnitt 7). Dateien einer älteren
Version haben die neueren Spalten einfach nicht; wer über den Spaltennamen liest – etwa mit
`pandas.concat` über die Dateien –, bekommt sie leer. Dateien namens `<Tabelle>_<Zeit>_<lfd>.csv`
(Tabelle vorn) stammen aus Ständen vor der jetzigen Benennung; ein Muster wie `*_connection.csv`
trifft sie nicht.

## 2 · Konventionen

| | |
|---|---|
| `ts_ms` | Millisekunden seit 1970-01-01 00:00:00 **UTC** (Unix-Epoche), ganze Zahl. Passive Tabellen: Zeit der Messung bzw. des Ereignisses. Aktive Tabellen: siehe Abschnitt 5 |
| `*_ms` | Millisekunden. Nur in `active_dns` mit Nachkommastellen (`5.50`), sonst ganzzahlig |
| `bssid`, `*_bssid` | `aa:bb:cc:dd:ee:ff`, Kleinbuchstaben |
| `rssi_dbm` | dBm, negative ganze Zahl |
| Text | Englisch; Freitext (`ssid`, `detail`, `finding`, `text`, `note`) kann alles enthalten, was Netz oder Betriebssystem melden |

### Die ersten Spalten jeder Tabelle

Jede Tabelle beginnt mit der Zeit und der Verbindung, zu der die Zeile gehört – dieselben fünf Spalten
in derselben Reihenfolge (`roaming` hat statt `bssid` die Spalten `from_bssid` und `to_bssid`):

| Spalte | Typ | Bedeutung |
|---|---|---|
| `ts_ms` | int | Zeit, siehe oben |
| `session` | int | der Zeitpunkt (Skala von `ts_ms`), zu dem das Programm gestartet wurde. `assoc`, `run`, `probe_id` und `check_id` beginnen mit jedem Programmstart neu bei 1, **eine Nummer ist daher nur zusammen mit `session` eindeutig** |
| `assoc` | int | **Assoziationszähler**: vom Programm gezählt, 1 für die erste Assoziation eines Programmstarts. Eine neue Assoziation beginnt, wenn die gemessene BSSID von der der Messung davor abweicht, wenn die Messung davor keine Verbindung hatte, wenn ein Roam- oder Connect-Ereignis einen AP nennt, den die Messungen noch nicht gezeigt haben, oder wenn die Station-Zähler `retries` / `beacon_loss` bei gleichem AP fallen. Die Nummer steigt und kann Werte überspringen; sie ist **nicht** die Anzahl der AP-Wechsel. Leer = nicht assoziiert |
| `ssid` | Text | Netzname dieser Assoziation. Leer = nicht assoziiert (oder das Betriebssystem lieferte keinen) |
| `bssid` | Text | Access Point dieser Assoziation. Leer = nicht assoziiert |

Was „die Verbindung, zu der die Zeile gehört“ je Tabelle heißt:

| Tabelle | Verbindung der Zeile |
|---|---|
| `connection`, `link_stats` | die Verbindung der Messung. Solange getrennt, haben `link_stats`-Zeilen leere `assoc`, `ssid`, `bssid` (`connection` hat dann keine Zeilen) |
| `roaming` | `assoc` und `ssid`: die Assoziation, die der Roam **angelegt** hat; die Access Points stehen in `from_bssid` und `to_bssid`. Zeigen die Messungen den neuen AP noch nicht, ist `ssid` die des AP, den der Roam verlassen hat (ein Roam bleibt im selben Netz) |
| `events`, `anomalies` | `roam`- und `connect`-Ereignisse und die Anomalien eines Roams: die Assoziation, die sie anlegen; `disconnect`: die, die endete; alle anderen Ereignisse: die aktuelle, oder die, die ein Roam- oder Connect-Ereignis gerade angekündigt hat, oder – wenn die Verbindung in den Messungen schon fehlt – die, die vor höchstens 5 s endete; leer, wenn es keine gibt |
| `active_probes`, `active_dns` | die Assoziation, in der der Check gestartet wurde, mit dem Access Point, für den er gestartet wurde |

`ssid` ist in allen Zeilen einer Aufzeichnung gleich, solange das Netz nicht wechselt; sie steht mit
Absicht überall, damit jede Datei für sich lesbar ist.

## 3 · Wie die Tabellen zusammengehören

```
connection / link_stats   eine Zeile je Messung, in beiden gleiches ts_ms (solange verbunden)
roaming                   eine Zeile je Roam ─ session, run, probe_id ─┐
events, anomalies         über ts_ms, assoc                            │
                                                                       ▼
active_probes             eine Zeile je HTTP-Check ── session + run ── active_dns   eine Zeile je DNS-Server
(session, run, probe_id)                                               (session, run, check_id)
```

* **`session` + `assoc`** – eine Assoziation: alle Zeilen aller Tabellen, die zu ihr gehören, z. B. um
  die Station-Zähler aus `link_stats` je Assoziation zu differenzieren.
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
read = lambda t: pd.concat(pd.read_csv(f) for f in sorted(glob.glob(f"*_{t}.csv")))
probes, dns, roam = read("active_probes"), read("active_dns"), read("roaming")
runs  = probes.merge(dns, on=["session", "run"], suffixes=("_http", "_dns"))   # beide Checks eines Laufs
after = roam.merge(probes, on=["session", "run"], suffixes=("_roam", "_http")) # Roam → sein HTTP-Check

ls = read("link_stats")                                                        # je Assoziation:
ls["retries_diff"] = ls.groupby(["session", "assoc"])["retries"].diff()        # NaN in ihrer ersten Zeile
```

## 4 · Passive Tabellen

Eine Zeile je Monitor-Takt (Einstellung `poll_ms`, Standard 500 ms, 100–5000 ms) und bei Ereignissen.
Der Abstand ist die Einstellung, keine Garantie: ein belastetes System kann einen Takt verzögern.

### `connection` – die Verbindung, eine Zeile je Takt, **solange verbunden**

Erste Spalten: `ts_ms, session, assoc, ssid, bssid` (Abschnitt 2); `ssid` und `bssid` sind die der
Messung selbst.

| Spalte | Typ | Bedeutung |
|---|---|---|
| `rssi_dbm` | int | Empfangsstärke (dBm) |
| `signal_pct` | int 0–100 | **Linux, Android:** `clamp(2·(rssi_dbm + 100), 0, 100)`, also −100 dBm = 0, −50 dBm = 100. **Windows:** die eigene „Signalqualität“ des Treibers (`wlanSignalQuality`), *nicht* aus `rssi_dbm` abgeleitet – zwischen den Plattformen nicht vergleichbar |
| `channel` | int | Kanalnummer (Band aus `freq_mhz`) |
| `freq_mhz` | int | Mittenfrequenz des Kanals |
| `standard` | Text | `a/b/g`, `Wi-Fi 4` … `Wi-Fi 8` – die PHY-Generation der aktuellen Verbindung |
| `rx_mbps`, `tx_mbps` | float | ausgehandelte Verbindungsrate (Mbit/s), **nicht** der Durchsatz; kann gebrochen sein; leer, wenn das Betriebssystem keine liefert |

Keine Zeile, solange getrennt (`link_stats` läuft weiter).

### `link_stats` – Zähler, eine Zeile je Takt (auch getrennt)

Erste Spalten: `ts_ms, session, assoc, ssid, bssid`; solange getrennt sind `assoc`/`ssid`/`bssid` leer.

Alle Zähler sind **kumulativ**, nicht je Intervall – man bildet Differenzen **innerhalb einer
Assoziation** (`groupby(["session", "assoc"])`). Der Geltungsbereich hängt von der Quelle ab:

| Spalte | Linux | Windows | Android |
|---|---|---|---|
| `rx_bytes`, `tx_bytes` | Schnittstellenzähler (sysfs) | Schnittstellenzähler | Verkehrsstatistik des Geräts |
| `rx_errors`, `tx_errors`, `rx_dropped`, `tx_dropped` | Schnittstellenzähler (sysfs) | Schnittstellenzähler (`errors`, `discards`) | leer |
| `retries` | MAC-TX-Wiederholungen der **Station, seit der Assoziation – bei jedem Roam zurück auf 0** | leer | leer |
| `beacon_loss` | Beacon-Verluste der **Station, seit der Assoziation – bei jedem Roam zurück auf 0**; manche Treiber bewegen ihn nie (durchgehend 0, obwohl `events` Beacon-Verluste auflistet) | leer | leer |

Schnittstellenzähler werden von einem Roam nicht zurückgesetzt; sie beginnen nur neu, wenn die
Schnittstelle oder der Treiber neu angelegt wird. **`retries` und `beacon_loss` fallen unter Linux bei
jeder Assoziation zurück** – genau das markiert `assoc`: der Zähler wechselt mit dem AP und auch dann,
wenn diese beiden Zähler bei gleichem AP fallen. `assoc` ist die Sicht des Programms: seine erste Zeile
kann um einen Takt noch die Zähler der alten oder schon die der neuen Assoziation tragen, weil die
Kernel-Zähler und die gemessene Verbindung nacheinander gelesen werden. Die erste Differenz einer
Assoziation ignorieren oder jedes Fallen von `retries` als Rücksetzen behandeln.

### `roaming` – eine Zeile je Roam

Erste Spalten: `ts_ms, session, assoc, ssid` (die Assoziation, die der Roam angelegt hat), dann:

| Spalte | Typ | Bedeutung |
|---|---|---|
| `from_bssid`, `to_bssid` | Text | verlassener / neuer Access Point |
| `reason_domain` | Text | Zahlenraum von `reason_value`: `Ieee80211`, `WindowsWlan` oder `AndroidSupplicant` (Rust-Enum-Name); leer ohne Grund |
| `reason_value` | int | Grundcode **in dieser Domäne** – Werte verschiedener Domänen sind nicht vergleichbar; leer ohne Grund |
| `duration_ms` | int | Dauer des Roams, wie die Plattform sie meldet; leer, wenn unbekannt |
| `retries_before`, `rx_errors_before`, `beacon_loss_before` | int | **Zunahme** des Zählers in den 10 s vor dem Roam (letzte minus erste Messung des Fensters, *die den Zähler hat* – die Messung nach dem Weggang der Station hat ihn oft nicht; `0`, wenn nur eine Messung ihn hat oder der Zähler zurückgefallen ist); leer, wenn keine Messung des Fensters ihn hat (z. B. Roam gleich nach dem Start) oder die Plattform den Zähler nicht hat (Windows: `retries`, `beacon_loss`; Android: alle drei). `beacon_loss_before` ist das Größere aus dieser Zunahme und der Zahl der Beacon-Verlust-**Ereignisse** im Fenster, weil manche Treiber die Ereignisse senden, den Zähler aber nie bewegen |
| `rssi_before` | int | letzte RSSI-Messung vor dem Roam (dBm) |
| `inferred_ft` | bool | **Schluss, keine Messung:** `true`, wenn `duration_ms` < 100 (wahrscheinlich Fast Transition), `false` bei ≥ 200 (wahrscheinlich voller Handshake), leer dazwischen oder ohne Dauer |
| `run`, `probe_id` | int | die Checks, die der Roam gestartet hat (Abschnitt 3); leer, wenn kein Check angehakt war |
| `finding` | Text | ein Satz, den der Korrelator aus obigen Spalten gebildet hat |

`ts_ms` ist die Zeit des Roam-Ereignisses, wie das Plattform-Backend sie liefert.

### `events` – was die Plattform gemeldet hat

Erste Spalten: `ts_ms, session, assoc, ssid, bssid` (Abschnitt 2 sagt, zu welcher Verbindung ein Ereignis gehört), dann:

| Spalte | Typ | Bedeutung |
|---|---|---|
| `kind` | Text | `connect`, `disconnect`, `roam`, `supplicant_state`, `dhcp`, `dns_failure`, `beacon_loss`, `link_state` |
| `detail` | Text | derselbe Text wie die Logzeile; BSSIDs darin sind auf die letzten drei Bytes gekürzt (`…11:22:02`) – die vollständige Adresse steht in `bssid` |

### `anomalies` – Abweichungen, die der Korrelator bei einem Roam markiert hat

Erste Spalten: `ts_ms, session, assoc, ssid, bssid` (die Assoziation, die der Roam angelegt hat), dann:

| Spalte | Typ | Bedeutung |
|---|---|---|
| `metric` | Text | `roam_duration_ms` (länger als das Dreifache des Medians der letzten 5 Minuten, mindestens 300 ms) oder `rssi_dbm` (RSSI vor dem Roam mindestens 15 dB unter dem Median der letzten 5 Minuten) |
| `value` | float | der gemessene Wert |
| `baseline` | float | der Median, mit dem verglichen wurde |
| `text` | Text | der im Log gezeigte Satz |

## 5 · Aktive Tabellen

Die Checks **erzeugen Verkehr**, deshalb haben sie eigene Dateien und werden nie in die passiven
gemischt. Ein Check läuft beim Programmstart, nach jeder Verbindung und jedem AP-Wechsel (jeweils nur,
wenn angehakt) und auf den Knopf **Check**.

* **`ts_ms` ist der Start des Checks; die Zeile wird geschrieben, wenn der Check endet** (ein Timeout
  dauert Sekunden). Bei überlappenden Checks sind die Zeilen deshalb nicht nach `ts_ms` sortiert – vor
  einem Zeit-Join sortieren.
* Ein Check, der **endet, nachdem die Aufzeichnung gestoppt wurde**, hinterlässt keine Zeile; einer, der
  vor dem Start der Aufzeichnung begann und währenddessen endet, schon.
* Jeder Check holt sich seine DNS-Server zum Zeitpunkt seines Laufs aus den aktuellen Netzwerkdetails
  des Adapters.
* Erste Spalten beider Tabellen: `ts_ms, session, assoc, ssid, bssid` – die Assoziation, in der der
  Check gestartet wurde, und der AP, für den er gestartet wurde – dann `run`, die eigene Id des Checks
  und `trigger`.

### `active_probes` – HTTP-Check, eine Zeile je Check

| Spalte | Typ | Bedeutung |
|---|---|---|
| `run`, `probe_id` | int | Schlüssel (Abschnitt 3) |
| `trigger` | Text | `at start`, `after connect`, `after roam`, `manual` |
| `url` | Text | die abgefragte URL (nur `http://` – HTTPS ist nicht umgesetzt) |
| `outcome` | Text | `ok` (Status 2xx/3xx; bei `…/generate_204` nur 204), `http_error` (anderer Status – bei `generate_204` auch 200, was ein Captive Portal antwortet), `dns_error`, `tcp_refused`, `tls_error`, `timeout` |
| `detail` | Text | die Zeile aus der Oberfläche (`OK · 24 ms`, `HTTP 503 · 80 ms`, `Timeout after 3000 ms` …); Text für Menschen, ausgewertet werden die Zahlenspalten |
| `duration_ms` | int | Start des Checks bis zu seinem Ergebnis, **egal welches** (Antwort, Fehler oder Timeout); enthält Namensauflösung und Verbindungsaufbau |
| `status` | int | HTTP-Status der Antwort; leer, wenn es keine gab (Netzfehler, unlesbare Antwort, ungültige URL) |
| `dns_ms` | int | Zeit, die der **HTTP-Check selbst** für die Namensauflösung über den System-Resolver brauchte (was eine Anwendung erlebt, Caches eingeschlossen); leer, wenn die Auflösung scheiterte oder der Host eine IP-Adresse ist. **Nicht** das Ergebnis des DNS-Checks |

### `active_dns` – DNS-Check, eine Zeile je DNS-Server eines Checks

Je Server fragt der Check einen eindeutigen Namen, den es nicht geben kann (`wabbit-<zufall>.<domain>`,
der Resolver muss nach oben fragen – **uncached**, Antwort `NXDOMAIN`), und die Domain selbst zweimal
(**cached**). Höchstens drei Server je Check, parallel; Server auf Loopback und Link-Local-IPv6 werden
nicht gefragt.

| Spalte | Typ | Bedeutung |
|---|---|---|
| `run`, `check_id` | int | Schlüssel (Abschnitt 3); alle Zeilen eines Checks teilen sie, außerdem `ts_ms` und die Verbindungsspalten |
| `trigger` | Text | `at start`, `after connect`, `after roam`, `manual` |
| `domain` | Text | die Domain des Checks (Einstellung) |
| `server` | Text | der gefragte DNS-Server (IP-Adresse) |
| `cached_ms`, `uncached_ms` | float | Antwortzeit in ms mit zwei Nachkommastellen; leer, außer die Antwort war brauchbar (`NOERROR` oder `NXDOMAIN`) |
| `cached_result`, `uncached_result` | Text | `NOERROR`, `NXDOMAIN`, `SERVFAIL`, `REFUSED`, `FORMERR`, `NOTIMP`, `rcode <n>`, `timeout` oder `error` (die Anfrage konnte nicht gesendet werden – der Grund steht in `note`) |
| `note` | Text | leer, wenn nichts zweifelhaft ist. Sonst: warum man den Zahlen nicht trauen kann (`answers a name that cannot exist …` – NXDOMAIN-Umschreibung oder Wildcard; `the resolver refused or failed the lookup`) und/oder der Grund für `error` (`queries failed: …`, `cached query failed: …`, `uncached query failed: …`), getrennt durch `; ` |

Ein DNS-Check, der **keinen Server zu fragen hat** (keiner vergeben, oder nur Loopback/Link-Local),
schreibt **keine Zeile**; der Grund steht nur im Log.

## 6 · Was die Dateien nicht sagen können

* **Retries / Beacon-Verlust unter Linux** fallen bei jeder Assoziation zurück; `assoc` markiert, wo,
  siehe `link_stats`. Unter Windows und Android gibt es sie nicht. Manche Linux-Treiber bewegen
  `beacon_loss` nie; dann markieren nur die Retries eine neue Assoziation mit demselben AP, und die
  Beacon-Verluste stehen in `events`.
* **`assoc` ist, was das Programm gesehen hat.** Eine Assoziation, die zwischen zwei Messungen beginnt
  und endet, ohne Ereignis, wird nicht gezählt; unter Windows und Android auch keine erneute
  Assoziation mit demselben AP, die kein Ereignis meldet (Linux zeigt sie an den fallenden Zählern).
  Sehr selten wird eine Assoziation für einen Roam doppelt gezählt, wenn sich der gemessene AP und die
  Station-Zähler um einen Takt versetzt ändern.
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
| **0.8.13** | **Dateinamen: erst die Zeit, am Ende die Tabelle** (`20261210_115204_001_connection.csv`). Ereigniszeilen nach einem Verbindungsverlust oder direkt nach einem Roam nennen die Assoziation, zu der sie gehören; ein Roam behält die SSID des AP, den er verlassen hat; `roaming.retries_before` / `beacon_loss_before` sind gefüllt, auch wenn die letzte Messung vor dem Roam keine Zähler hatte, und zählen Beacon-Verlust-Ereignisse. **Jede Tabelle beginnt mit `ts_ms, session, assoc, ssid, bssid`** (`roaming`: `from_bssid`, `to_bssid`). Vorher hatte `connection` `ssid` und `bssid` nach `ts_ms`; `link_stats`, `events`, `anomalies` hatten nur `ts_ms`; die aktiven Tabellen hatten die Check-Id vorn. `active_probes`: neu `run`, `trigger`, `duration_ms`, `status`. `active_dns`: neu `run`; `note` trägt auch den Grund eines `error`. `roaming`: neu `run` (vor `probe_id`). Ein fehlgeschlagener Schreibvorgang in eine aktive Tabelle wird gemeldet wie einer in eine passive. |
| 0.8.12 | keine (die Kopfzeilen sind die von 0.8.11) |
| 0.8.11 und früher | die obigen Spalten ohne die Änderungen von 0.8.13. Frühere Schritte stehen in der README-Tabelle: 0.8.11 `active_probes.dns_ms`, 0.8.10 die Datei `active_dns`, 0.8.9 der Formelschutz |
