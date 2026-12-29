# wifi-wabbit — Changelog

Newest version first. Usage: [README.md](../README.md) · Requirements and architecture: [ARCHITECTURE.md](ARCHITECTURE.md) · CSV reference: [CSV.md](CSV.md)

## 0.9.0

### Signal shown once

- The connection card has no *Signal* row (`-47 dBm · good`): the same text stands behind the heading of the Signal graph just below, which is open by default.

### Recordings on Android

- Recordings are written to the app's folder on the shared storage (`Android/data/wifiwabbit.app/files/wifi-wabbit-logs/`), which a computer reaches over USB or `adb pull` (before: the app-private folder, which nobody could open).
- On Android 10 and later the buttons **Save** (zip into `Download/wifi-wabbit/` through `MediaStore.Downloads`) and **Share …** (the same, then the share sheet) appear next to *Record*; no permission is needed.
- New: `ui::ZipExport` (the Android counterpart of `ui::SaveDialog`), `backend-android::export` (JNI).
- README: new section *Recordings on Android*.
- **Not run on a phone:** the new JNI calls are type-checked against the `jni` crate only (the Android Rust target cannot be installed in the build environment).
- Recordings written to the private folder by earlier builds stay there.

### Build id

- The log of the monitor begins with `wifi-wabbit 0.9.0+a1b2c3d` – version and short commit, the same name as `sessions.version` in the CSV (see *Build names*).
- `makepkg` from source registers that id as the package version (`0.9.0+a1b2c3d-1`).
- The PKGBUILD adds the commit only when it builds from source; the package CI makes from its finished binary keeps `0.9.0`.

### Pre-releases

- A tag `vX.Y.Z-preN` or `vX.Y.Z-rcN` starts the same workflow; the release is created with `--prerelease`.
- `scripts/release-tag.sh` holds the tag rules (`sanity.sh` uses it):
  - the tag belongs to the version of `Cargo.toml`;
  - the order is `pre1 < pre2 < … < rc1 < rc2 < …`;
  - there is no pre-release of a version that is already released.
- `Cargo.toml`, the status heading and the changelog heading are those of the version the pre-release leads up to.
- Files carry the release name (`0.9.0-rc1`); the installer shows `0.9.0-rc1`.
- `.deb` is `0.9.0~rc1-1` and Arch `0.9.0rc1-1` (both sort below the release).
- **Android:** a pre-release is the app `wifiwabbit.app.pre`, labelled `wifi-wabbit (rc1)`, next to the release (`cargo-apk2` derives the `versionCode` from `major.minor.patch` alone).

### Build names

- `WABBIT_RELEASE` (set by CI) gives the build its pre-release label: `0.9.0-rc1+a1b2c3d`.
- The build has **one name everywhere**: the title bar of the desktop window (`wifi-wabbit 0.9.0-rc1+a1b2c3d`), the small version label in the header, the first line of the log and `sessions.version` in the CSV.
- A final release (CI builds it with `WABBIT_RELEASE=0.9.0`) is the bare version, `0.9.0`, without the commit; a build from source always names its commit.
- Exception: on a phone the header label stays the plain version (`v0.9.0`) – the screen is narrow and the app has no title bar; the full name is the first line of the log.
- New: `core::build_id` (tested).

### Commit subjects

- The pre-push check reads a pre-release label after the version in a commit subject: `v0.9.0-pre1 …` names the version 0.9.0, like `v0.9.0 …`.

### Log pane: foldable file list

- While recording, the recording panel above the log has a **−** button on the right of its first line; it folds the list of the CSV files being written, **+** shows it again. The list starts shown.
- After **Stop** the same place says `Recording stopped, from … to …` and `Files in <folder>` (before: `Last recording …, files in …` under `Recording off`).
- Tests: the list and the button on the right, a simulated click that folds and unfolds, the stopped note without list or button, and `Recording off` without a recording.

### Retention touches only the program's own files

- The 90-day and 2 GiB limits look only at the files the program wrote into its recording folders (`YYYYMMDD_HHMMSS[_n]/YYYYMMDD_HHMMSS_NNN_<table>.csv`). Other files and folders in the log folder, loose CSV files directly in it, and links (a link is not followed, whatever it points to) are never deleted and do not count towards the cap, so `WIFI_WABBIT_LOG_DIR` may point at a folder that holds other things.
- Loose files from builds without recording folders are no longer cleaned up; delete them by hand.
- Tests: foreign files and folders survive both limits, links to a recording folder and to a file are not followed, foreign files do not count towards the cap, the two name checks.

### Tests for the parsers

- `crates/core/tests/parser_input.rs` and `crates/backend-linux/tests/parser_input.rs` feed the parsers of other parties' bytes and text – information elements, DNS replies, HTTP status lines, URLs, the helper protocol, netlink, nl80211, sock_diag, rtnetlink, `/proc` files, DHCP lease files, proxy settings – with generated input and demand: no panic.
- The input comes from a fixed seed, so every run is the same; no new dependency. The tests are part of `cargo test` and run in the CI test jobs (a build with overflow checks, stricter than the release).
- `WABBIT_FUZZ_N=<inputs>` and `WABBIT_FUZZ_SEED=<number>` make a longer run or another sequence; a failure names the input.
- Checked by putting three of the fixed defects back: the tests fail on each.

### Two text parsers made robust

- `/proc/net/if_inet6`: a line whose address field has non-ASCII characters is skipped (before: a field of 32 bytes with a multi-byte character could cut a character in two and stop the program).
- DHCP lease files (dhclient, NetworkManager, dhcpcd): a lease time outside 0 … 4294967295 s and a date outside 1970 … 2200 or with a negative field is dropped as damage instead of being calculated with (a release build would have shown a wrong time, a debug build stopped).
- Tests for both, with the limits of the ranges.

### Local time from jiff instead of chrono

- The time zone handling moves from `chrono` (0.4.45, reported as unmaintained: RUSTSEC-2026-0543) to `jiff`. All of it sits in one small module, `core::localtime`; the displayed times, the file and folder names (`YYYYMMDD_HHMMSS`) and the times in the zip look exactly as before.
- The zone is the system's: `TZ` and `/etc/localtime` on Linux, the system setting on Windows (with a bundled zone database), the system property on Android (with the Android zone database); it is looked up again every few minutes, so a change of zone or of summer time shows without a restart.
- `Cargo.lock`: `chrono`, `iana-time-zone` and a handful of `windows-*` helper crates leave; `jiff` and its zone-database crates come in. A release binary is about 170 KB larger (measured with a small program on Linux).
- Tests: the local text of a moment and the reverse, padding, the same-day check, times no calendar has; the time-dependent tests of the monitor and the zip no longer depend on the zone of the machine (run under five zones).

### Licence files in every download

- `LICENSE` and `docs/THIRD-PARTY-LICENSES.md` are part of every download except the APK: the Linux archive (next to the program), the Windows zip (`LICENSE.txt`, `THIRD-PARTY-LICENSES.md`), the installer (both files, removed by the uninstaller; its file properties name the copyright holder), the `.deb` (`copyright` names the holder and carries the licence text, the third-party file is in the documentation folder) and the Arch package (`/usr/share/licenses/wifi-wabbit/`).
- The CI check of the installer's file list includes the two files; `scripts/sanity.sh` checks that the holder of `LICENSE` is named in the installer and the Debian file.

### Third-party licenses

- `docs/THIRD-PARTY-LICENSES.md`: every Rust crate that is compiled into the program (for Linux x86_64, Windows x86_64 and Android arm64, build helpers included) with its version, licence and source, and the licence texts – identical texts once, with the crates that carry them; the Apache-2.0 text is given once and the crates' own copyright lines under it. The few crates that ship no licence file (egui and its siblings, jni, ndk, ...) are listed with the authors of their manifest and get the standard text; the bundled fonts of egui bring their own licences (OFL, Ubuntu Font Licence, MIT).
- `scripts/third-party-licenses.py` writes it from `Cargo.lock` (`cargo metadata`, standard library only), `--check` compares; the CI job *sanity* runs `--check`, so a changed `Cargo.lock` needs the file renewed. The script stops when a crate is only available under a copyleft licence (none is). README: the file is linked from the *License* section.

### License: BSD 2-Clause

- The program is under the BSD 2-Clause License, copyright (c) 2026 Markus Bossert: `LICENSE` in the repository root, `license = "BSD-2-Clause"` in `Cargo.toml` and the PKGBUILD, a real `packaging/debian/copyright` (holder and licence text, in place of the placeholder), a *License* section in the README.
- `scripts/sanity.sh` checks that `Cargo.toml`, the PKGBUILD and the Debian file name the same licence and that `LICENSE` exists with a copyright line.

### CI: known vulnerabilities in the dependencies

- The `sanity` job runs `scripts/cargo-audit.sh`: `Cargo.lock` against the RustSec advisory database. A known vulnerability turns the job red, before anything is built; notices such as "unmaintained" or "yanked" are printed and do not fail.
- It uses the prebuilt `cargo-audit` of the RustSec project, a fixed version (0.23.0) whose archive is compared with a SHA-256 in the script before it is unpacked: no compilation (seconds instead of minutes), no further third-party action, and a changed download is not run. `scripts/cargo-audit.sh` also runs by hand on Linux x86_64.
- The database is fetched at every run, so a new advisory can turn a tag run red without a change of ours; the way out is in the comment of the script and in `docs/ARCHITECTURE.md` (6.2).
- Checked: the current `Cargo.lock` passes (0 vulnerabilities); a lock file with a vulnerable crate (`time` 0.1.43) fails with exit 1; a wrong checksum stops the script with exit 2 before anything runs.

### `rust-cache` pinned to a commit

- `Swatinem/rust-cache` – the only action from outside GitHub, and used in the Android job that holds the signing secrets – is referenced by its full commit (`d1527c8`, release v2.9.3) instead of the movable tag `v2`. The first-party actions stay on their major versions.

### Android: JNI calls no longer depend on the activity

- All JNI calls run with the application `Context` (`ndk-context`, valid for the life of the process). Only the permission dialog and the share sheet use the `Activity`; it is forgotten when the UI loop ends, and those two calls then fail with an error.
- Before, every call, including those of the polling thread, used the activity reference. The activity is destroyed and recreated by a change of language, font size or display size (the manifest handles only orientation, keyboard, screen size, layout and UI mode), while the process and its threads go on; a call in that moment would have used a reference that android-activity was about to delete.
- **Not run on a phone:** type-checked against the `jni` crate on a Linux host.

### Fewer `unsafe` blocks in the JNI helpers

- `conn_api.rs` has no `unsafe` any more (and leaves the list in `scripts/sanity.sh`): the array from `getAllNetworks()` is converted with `JObjectArray::from`, which takes over the reference instead of making a second wrapper for it.
- `jni_util::string` makes its own local reference to the string (`new_local_ref`) instead of re-wrapping the caller's, and deletes it again right after the read.
- `copy_to_stream` (the zip into the Downloads folder) checks the length that the reader returned against the buffer before the bytes go to Java; a reader that claims more than it was given is an error, not a read beyond the buffer.
- **Not run on a phone:** type-checked and checked with clippy against the `jni` crate on a Linux host.

### Android: a failed start is reported

- When `eframe` cannot start the app (no graphics context, for example) or ends with an error, the message is written to stderr, which `android-activity` forwards to logcat: `adb logcat -s RustStdoutStderr`. Before, the error was dropped and the app closed without a trace.
- **Not checked:** `apps/android` only compiles for Android; the change is two lines and formatted with `rustfmt`.

### Windows: the BSS list is read without an invalid `bool`

- `WLAN_BSS_ENTRY` has one field that `windows-sys` declares as a Rust `bool` (`bInRegDomain`). Windows writes 0 or 1 there and nothing reads it, but the block is copied from raw bytes, and any other byte value in a `bool` is undefined behaviour. The byte is now made 0 or 1 before the copy, and the safety comment names the reason.
- Test: the byte set to 2, 255 and 0 in three entries. With the change taken out the test fails (2 reads back as 0); with it, 2 and 255 read as `true`.
- The other structures the Windows backend reads from OS memory contain no `bool` (checked against all 33 `windows-sys` structures the backend imports; the two `TCP_ESTATS_*_RW_v0` structures have one, but the program only writes them).

### Windows: the adapter name is read with a limit

- The name of an adapter from `GetAdaptersAddresses` was read with an unlimited `strlen`, while every other string Windows hands over is read up to 65 536 characters at most. The new `util::ansi_ptr_to_string` is the counterpart of `wide_ptr_to_string` (null gives nothing, a byte that is not UTF-8 is replaced); the safety comment now sits on the call itself.
- Windows always terminates this string, so no failure is known; the change makes the reads uniform.
- Test: stops at the NUL, null, an invalid byte, and a 100 000-byte string without terminator is cut at the limit.

### TCP statistics on Windows: the side effect is documented

- The README (Windows row of the install table) and ARCHITECTURE.md (the TCP statistics requirement) say that the statistics are switched on for the connections of every program on the adapter, at most 256 per sample, and that the program does not switch them off again: the setting stays with each connection until it closes, also after wifi-wabbit has ended.
- The dialog that asks before the helper starts says the same in plain words (every program's connections; the setting stays until the connection closes, also after the helper has ended; it only makes Windows count) instead of "nothing stays installed or changed".

### Recordings are private to the user on Linux

- In the default log folder (`~/.local/share/wifi-wabbit/logs`) new recording folders get the mode `700` and new files `600`; before, the umask decided (usually `755`/`644`, readable by other users of the machine wherever the home folder is open). Folders and files that exist are not changed.
- A folder chosen with `WIFI_WABBIT_LOG_DIR` and the folder next to the program keep the umask's permissions, so a shared folder keeps working.
- New: `core::sink::set_private`, `CsvSink::new_with`.

### Installer: a warning for all-users installations outside Program Files

- When the installer is set to *all users* and the chosen folder is not below Program Files (`C:\Program Files` or `C:\Program Files (x86)`), the folder page asks before it goes on, in English or German. Reason: ordinary users can usually write outside Program Files (the root of `C:\`, for example) and could replace `wifi-wabbit.exe` or `Uninstall.exe`, which an administrator later starts. The answer "Yes" installs there anyway; the default button is "No".
- A silent installation (`/S`) shows no page and is not asked. Installing for the current user is not asked either: only that user can run the program.
- **Not run on Windows:** the script compiles with warnings as errors, and the file list of the installer is unchanged; the question itself was not seen on a screen.

### CI: the Android release key is used in a job of its own

- `build-android` compiles the whole dependency tree, so the build scripts of every crate run in it; it no longer holds the keystore secrets. It builds the APK with a throw-away key and uploads it as the intermediate artifact `build-android` (kept one day, not published).
- New job `sign-android` (stage 4, after all builds): the only one that reads `ANDROID_KEYSTORE_BASE64` and `ANDROID_KEYSTORE_PASSWORD`. It runs `apksigner sign` on that APK, checks that the throw-away certificate is gone and uploads `release-android`. It compiles nothing. Without the secrets the APK stays as built and is named `…-testkey.apk`, as before.
- The release job waits for `sign-android`. The checkout of the new job does not keep the job token.
- **Not run:** `apksigner` is not available in the build environment, so the job was checked by actionlint and shellcheck only; the first tag run shows whether the new signature replaces the old one.

### Output of the helper programs on Linux

- `nmcli`, `gsettings` and `dhcpcd` output that contains a byte which is not valid UTF-8 (a connection name or a DHCP option from the network) is read with replacement characters. Before, the whole output was dropped and the program saw "success, no data": the DHCP or proxy section stayed empty.

### Save as: no silent overwrite after `.zip` was added

- A name typed without an extension gets `.zip` (as before). The system's save dialog asked about the name it saw, so an existing `name.zip` was overwritten without a question. The program now asks – **Replace** or **Cancel** – and writes nothing before the answer. A name that was typed with `.zip` is still the dialog's own question; a folder of that name is reported as not saved, not asked about. Android is unchanged (its buttons never take a name).
- Tests: the job reports the existing file and leaves it as it was, the question names the file and both answers, Cancel keeps the old file and frees the button, Replace writes the zip over it, an answer without a question changes nothing.

### Save as packs what the program wrote

- The zip and the choice of the newest recording follow the rules of the retention: a folder or file counts only with the name the program gives it, and a link never counts, whatever it points to. Before, any `*.csv` was packed – also a link named `x.csv` to a file somewhere else (the zip is meant to be passed on) – and a link named like a newer start time could be taken for the newest recording. A CSV file copied into a recording folder by hand is no longer packed.
- Tests: foreign `.csv` names are left out, a recording with only such files has nothing to pack, a link to a file and a link to a folder are ignored (Linux).

### HTTP check: URL parsing

- The host ends at the first `/`, `?` or `#`. Before, `http://host?x=1` took `host?x=1` for the host (name lookup failed) and a `#fragment` was sent to the server. Now `http://host?x=1` asks for `/?x=1` and the fragment is dropped.
- A control character (tab, NUL, DEL …) in the host or the path makes the URL invalid; before, only CR, LF and the space did.
- The `Host` header of an IPv6 address has its brackets (`Host: [::1]:8080`); it was sent without them.
- Tests: query and fragment right behind the host or behind a path, an empty host with a query, every kind of control character, the `Host` header for names, IPv4 and IPv6 with and without a port (the request is built by a function of its own, so no IPv6 loopback is needed).

### CI: the job token is not left in the checkout

- Every checkout step has `persist-credentials: false` (the `sign-android` job had it already). `actions/checkout` otherwise writes the job token into `.git/config`, where every later step of the job – build scripts, `cargo`, `npm`-style helpers – could read it. No job fetches or pushes after the checkout; the git commands in the scripts only read the local repository and `gh release` takes its token from `GH_TOKEN`.

### Save as: tooltip for a missing file dialog on Linux

- Without xdg-desktop-portal and without `zenity` the system's save dialog cannot open, and the program takes that for a cancel: the **Save as …** button seemed to do nothing. Its tooltip now says what to install. Windows and Android are unchanged.
- Tests: the tooltip is the old text without a hint and carries the hint with one; the desktop dialog has the hint on Linux only.

### `build-apk.sh doctor` without `eval`

- The checks of `doctor` are small functions that get their values as arguments (`has_dir "$ANDROID_HOME"`, …). Before, `check` built a command line from a string and ran it with `eval`, so an `ANDROID_HOME` or `JAVA_HOME` with a quote or `$(…)` in it broke the check or ran what it contained. The output of `doctor` is unchanged.
- Checked: the output of the old and the new script is identical for an empty system, a complete mock-up of the SDK, the JDK and the tools, and an SDK without platform and JDK; with an `ANDROID_HOME` that holds a command, the old script ran it and the new one does not.

### Test: the names of the recording files

- `crates/backend-sim/tests/csv_keys.rs` records with the simulation until every table of `docs/CSV.md` has a row and demands that each file passes `is_recording_file_name` and is in the zip of "Save as". A table whose name did not fit the rule would otherwise be left out of the zip and out of the retention without a sound.

### DNS check: a check domain that is not found is flagged

- A manual check asks the check domain itself as the "cached" name. When a server answers NXDOMAIN for it (a typo in the domain, a filter, a split-horizon or captive resolver, a broken forwarder) or NOERROR without an address, the row now has a `note`, the dot is orange and the log line is a warning; before, such an answer counted as a healthy cache hit. One reason per row: the uncached answer is judged first.
- The series after a connect does not ask the cached name, so it is unchanged, and the readiness rule still looks at the uncached answer only.
- Tests: NXDOMAIN and an empty answer for the domain, the normal case, the series without a cached query, a timed-out cached query, and the order of the two reasons.

### Documentation

- The helper paragraph of ARCHITECTURE.md names the limits of its protection: the token is on the command line, and connections are served one at a time.
- The test counts in the status table of ARCHITECTURE.md are the ones of `cargo test` (core 160 and 7, backend-sim 36, ui 77, backend-linux 95 and 12, backend-windows 40, backend-android 46; the last two run on a Linux host, the Windows and Android parts that need the system are not covered).
- ARCHITECTURE.md and docs/CSV.md state what the program does instead of when it started to: the "since 0.8.x" remarks are plain statements.
- The per-version table of CSV.md (section 7) is now a description of what recordings of older builds look like; the versions stay in this file.
- CHANGELOG.md has one heading `## <version>` per version with bullets instead of one table row of running text; `sanity.sh` and the pre-push check look for that heading.
- All documents but `README.md` are in `docs/`: `ARCHITECTURE.md`, `CHANGELOG.md`, `CSV.md`. `sanity.sh`, the pre-push check, the Linux archive, the `.deb` and the Arch package use these paths.

### Errors graph: rates over one second

- Every point of the Errors graph is taken over a window of at least one second instead of one 500 ms poll: one dropped packet is 1 per second on two points, not 2 per second on one, and a driver that updates its counters once a second no longer draws 0, 2n, 0, 2n. A counter that restarted inside the window leaves a gap, as before. The CSV is unchanged (raw counters).

### HTTPS check

- The online check takes `https://` URLs. TLS is rustls with the `ring` provider and the root certificates of `webpki-roots` (built into the program, not the system store); TLS 1.2 and 1.3, HTTP/1.1. The new crates (rustls, ring, rustls-webpki, webpki-roots and their small helpers) are in `Cargo.lock` and `docs/THIRD-PARTY-LICENSES.md`.
- The check wants a time, so every outcome that is not a timeout counts. A handshake that is not accepted (unknown issuer, other name, expired certificate or a clock that is off, an alert, a server that does not speak TLS) is `tls_error` with the time it took and the reason in `detail`; it is orange like an answer with another code, not red, and a series keeps trying. The table cell reads `TLS error · 31 ms`.
- After the connection is open, the handshake, the request and the status line share one limit of 5 s (before, `http://` had 5 s for the write and 5 s for every read); a write that times out is a `timeout`, not "no valid answer".
- The `Host` header leaves out the default port of the scheme (443 for `https://`).
- `docs/CSV.md` (columns `url`, `outcome`, `duration_ms`, `status`, and the notes on reading a series), the README, ARCHITECTURE (D1, limits) and the tooltips of the online check say how HTTPS and `tls_error` read.
- Tests: loopback servers with a test CA (`crates/core/testdata/tls`, made by `generate.sh`, valid until 2126): trusted certificate (name and IP address), another status over TLS, an unknown issuer, another name, a server that speaks plain HTTP, a server that closes at once, the time limit of a silent server.

### Windows: adapter ids with hex digits only

- `guid_from_str` accepts hex digits only in every field; before, a leading `+` (which `from_str_radix` takes) passed. The adapter ids come from the operating system, so no real id was affected.

### Roaming findings: counters from their last restart

- A counter that went back inside the 10 s before a roam is followed from its last restart on. On Linux the station counters (`retries`, `beacon_loss`) start again with every association, so two roams within 10 s left the difference across the restart at 0 and the finding said "Roam preceded by 0 retries" although there were some. With fewer than two readings after the restart, `retries_before`, `rx_errors_before` and `beacon_loss_before` are empty (a window with a single reading is empty too; it was 0).
- A sample taken at the time of the roam is no longer part of its window. A roam that polling reconstructs from the BSSID change (no event source) is stamped with the time of the sample that shows the new AP, whose counters had started again; the counters and `rssi_before` now come from the samples before it.
- `docs/CSV.md` (the three columns of `roaming`) and ARCHITECTURE say how an empty cell and a restarted counter read; the remark about the finding text in ARCHITECTURE is in English.
- Tests: a counter restarted once or twice in the window, one reading after a restart, a sample at the time of the roam with the call order either way (mutation-checked).

### Channel plan: only the widths of the grid have a block

- `channel_plan::span` claims no block for a width that is not 20, 40, 80, 160 or 320 MHz (2.4 GHz: 20 and 40). A width below 20 MHz never ended: in a release build the program ran out of memory, in a debug build it panicked; widths in between (30, 50, 100 …) got a block of a single channel or of the wrong size. No access point reaches this (the parser starts at 20 MHz and only raises the width), but the function is public.
- Test: widths 0, 5, 10, 19, 30, 50, 100, 120 and 640 in all three bands give no block (mutation-checked: without the guards the test fails).

### Monitor: requests, late rows, details of an old adapter

- The one-shot requests of the UI (*Check now*, *Enable/Stop TCP statistics*) are taken out of the settings in the same step as the settings are copied for a round of the monitor. A request made while a round was running used to be cleared unseen by that round (a second *Check now* within the same 500 ms, a Stop right behind a Start); it now waits for the next one. Without a selected adapter the requests stay where they are.
- After **Stop**, a check that is still running (up to 10 s) writes its rows only into the recording it started in. Press Record again within those 10 s and the new recording no longer receives the last rows of the old run (with the run and association numbers of the old one). A check that started with recording off still writes into a recording that starts meanwhile.
- A check that reads the DNS servers while the adapter is being changed no longer replaces the network details of the new adapter with those of the old one (they stayed wrong until the next refresh, up to 5 s).
- `Timing::go_on` cannot wrap around (`saturating_sub`); a doc line of the Errors graph code is wrapped.
- ARCHITECTURE.md has a paragraph on the clocks: timestamps and windows use the wall clock, series, cooldowns, rates and deadlines run on `Instant`, and what a step of the system clock does to the graphs.
- Tests: late rows of an earlier recording (mutation-checked), taking the requests with and without an adapter, the DNS servers of a gone adapter (mutation-checked), `go_on` with a change tick that is ahead.

### Online check: the first request is not cut at one second

- In a series after a connect or roam the **first HTTP request has the normal limit of 5 s** instead of 1 s, and its real time and answer are kept. Before, a request that needed 1.4 s – a lost SYN is sent again only after 1 s, the resolver is cold right after a connect – was a `timeout` of exactly 1000 ms in the first row and its answer was thrown away, so a network that answered after 1.4 s looked dead in the data.
- The first request is **not waited for**: the second starts at 1 s as before, so two are on their way for a moment. Whichever gets the expected code first ends the series; the first one still writes its row when it ends, with its own time and code. Later requests keep the limit of 1 s and do not overlap each other. A cancelled series starts nothing more, and a request that is on its way ends with its row.
- In the CSV the row of `tick` 1 can come **after** the rows of `tick` 2, 3 …, and a series can have an `ok` row after the one that ended it. The time until ready is the `ok` row that *ended* first (`ts_ms + duration_ms`); `docs/CSV.md` has the new formula and code, the reading rules, the `tick` column and the pitfall text. "At most one request per second leaves the program" now reads: *starts*.
- `Timing` has a new field, `first_attempt` (5 s in `Timing::SETTLE`), which has to end inside the window. DNS tries are unchanged. The manual check is still one attempt with the normal limits.
- ARCHITECTURE (D1), the README and the test counts say the same.
- Tests: a first request that answers after 800 ms while the clock goes on (real time in its row, tick 2 started 100 ms in, its row first), a slow first request that is beaten by the second (the series ends at tick 2, the row of tick 1 still comes with its own result and does not replace the outcome), a first request cut at its own limit (a `timeout` row of that length, no second row for the late answer). Mutation-checked: with the first request limited like the others, with the clock waiting for it, or with no row after the end, these tests fail.

### CI: the Android lint job has the NDK compiler

- *Tests – Android* failed in the Clippy step for `aarch64-linux-android`: the build script of `ring` (the crypto library of the HTTPS check) compiles C and assembler for the target, and the job had no C compiler for it (`failed to find tool "aarch64-linux-android-clang"`). The job now sets up the NDK like *Build – Android* (`scripts/build-apk.sh setup`) and exports `CC_aarch64_linux_android`, `CFLAGS_aarch64_linux_android` (`--target=aarch64-linux-android<min_sdk_version>`, read from `apps/android/Cargo.toml`) and `AR_aarch64_linux_android` – the variables `cargo-apk2` sets for the APK build itself, so *Build – Android* needed no change. It stops with a clear message if the compiler is not where it should be.
- ARCHITECTURE (the type-check commands, the CI description) and the notes on `cargo check` / `clippy` for Android on a development machine say that a C compiler for the target is needed, and which variables point it at the NDK.

### About page

- New button **About** at the top right of the title row. On the desktop it opens a window of its own (a second window; the main window stays usable), on Android a screen that replaces the page. **Close**, Esc and Android's Back leave it; on Android so do the Log button and the section buttons.
- The page shows the build in full (version, pre-release label, commit – the Android header shows only the plain version), the platform, what the measurements come from, the credit to NetHawk, and the license with its copyright line. A second page lists the licenses of the Rust crates: `LICENSE` and `docs/THIRD-PARTY-LICENSES.md` are compiled in, so the APK, which has no file beside it, carries the notices too.
- No link is opened (this build has no `links` feature of eframe): the NetHawk address is text with a **Copy** button.
- New: `ui::about`; `WabbitApp::with_window_icon` (the desktop app passes the icon of its main window). `closes_log` is now `closes_pane` (it serves the About screen as well).
- Tests: 10 new (what is shown where, the button, Back leaving the list before the page, a screen going when the log comes but a window staying, the copyright line, the platform names, the page's content, the list drawing down to the bottom of the window and only the rows in view – mutation-checked: with the spacing set inside the rows the list stops short of the bottom of the window, and a screen-only `leave_screen` that closes a window as well fails its test).
- Looked at on a virtual display: the desktop window (page, list, Esc, Close) and the screen variant with the switch forced on at phone sizes. **Not run on a phone.**

### Buttons "Scan now!" and "Check now!"

- **Scan now!** at the top right of *Wi-Fi networks in range* asks the system for a scan; **Check now!** at the top right of *Online check* is the former **Check** button, moved. Both have an orange border (`theme::active_button`): they are the two things in the program that act on the radio and the network, the rest only reads. The card header takes an action slot for this (`theme::card_with`: the button is laid out from the right edge, the title row wraps next to it).
- The scan request is new: `WifiScanner::request_scan` (default: not available), `Settings::scan_now` (taken once per round with the other requests), `UiState::scan_request` (what came of the press: the card shows "Scan requested …" for 10 s, a refusal with the platform's reason for 20 s; both are log lines too).
  - **Linux:** `NL80211_CMD_TRIGGER_SCAN`; a program without `CAP_NET_ADMIN` (the usual case) asks NetworkManager instead (`nmcli device wifi rescan`); a scan that is running already counts as taken. **Windows:** `WlanScan`. **Android:** `WifiManager.startScan()` – needs the normal permission `CHANGE_WIFI_STATE`, added to the manifest; Android's limit (4 scans in 2 minutes) is reported, not worked around.
  - While recording, a request the platform took is a row of `events` with the new `kind` `scan_request`, so a reader of the passive tables can see when the radio was asked to scan (`docs/CSV.md`, the `events` table and the intro). No column changed. A refused request is no row.
- The tooltips and texts that named the **Check** button say **Check now!**; the tooltip of the scan timer no longer says the program starts no scans.
- Tests: 6 new in the UI (position at the top right of the card, orange border, the request set by a click and only with an adapter, nothing ticked disables Check now!, the note for 10 s / 20 s, no clipping in a narrow card), 4 in `backend-sim` (`tests/scan_now.rs`: taken once, marked in `events`, refused, not available), 3 for the Linux outcome mapping, 1 for the Android text. Mutation-checked in the UI: with the request not set, the border removed, the button always enabled, and the action laid out left to right each makes a test fail.
- **Not run:** `WlanScan` (the Windows target cannot be type-checked here) and `startScan()` on a phone; on Linux the kernel call and `nmcli` were not run against a real adapter (the simulation takes the request).

### Scan now! waits for the platform's limit

- After a request that makes the next one wait – and after a refusal – **Scan now!** is greyed out for the platform's wait **plus 3 s**; the tooltip says "Next scan possible in N s." and counts down while it is open (it is shown on the greyed-out button too, which `Response::on_hover_ui` does not do: `theme::tip_live`). The card asks for a redraw exactly when the number changes.
- New: `WifiScanner::scan_limit` (`ScanLimit::{None, Pause, Window}`; default `None`), the module `core::scan_guard` (the count of the requests taken and the wait; pure, unit-tested), `UiState::scan_blocked_until`. The monitor does not pass on a request that arrives during the wait. Limits: Linux `Pause(10 s)` (NetworkManager's rate limit; the kernel has none), Windows `Pause(4 s)` (the driver bound Microsoft documents for `WlanScan`; no frequency limit is documented), Android `Window { 4, 2 min }`. The simulation declares `Pause(10 s)` (`SimBackend::set_scan_limit` changes it).
- Tests: 7 in `scan_guard` (pause, window, burst, window moving on, refusals with and without an expectation, zero count), 3 in `backend-sim` (taken request greys out and a second press is not passed on, refusal greys out, no limit never does), 5 in the UI (button greyed and free again, tooltip counts down while open on the greyed-out button, whole seconds rounded up and minutes, plain tooltip without a wait, redraw scheduled only while waiting). Mutation-checked: without the grey-out, the redraw request, the tooltip on the greyed-out button, the grace, or the monitor's guard, a test fails. Seen under Xvfb: the greyed-out button, the tooltip going 11 s → 10 s while it stayed open.
- **Not run:** the Windows part (`scan_limit` is one line in a `cfg(windows)` file that cannot be compiled here) and the limits themselves on real hardware: that NetworkManager really refuses within its 8–10 s and what Android does after the fourth scan are as documented, not measured. Windows does not wait for the `scan_complete` notification of `WlanScan`; the fixed 4 s is used instead.

### Windows: location access off – asked once, "Try again"

- **Problem:** with location access off (here: switched off by the organisation's policy) Windows 11 showed its "location is off" notice again and again. From 24H2 the Native Wifi calls that involve a BSSID count as location requests and fail with `ERROR_ACCESS_DENIED`; the monitor made them every tick.
- The Windows backend asks **once** (`location::LocationGate`, `Windows::with_location`). After the first `ERROR_ACCESS_DENIED` it does not call `WlanQueryInterface(current_connection)` or `WlanGetNetworkBssList` again until **Try again** (new button), selecting the adapter again, or **Scan now!** (a request by the person: it probes whatever the gate says). The event thread shares the gate and does not wait for an access point that cannot be read.
- Without the names the connection is built from what Windows does not gate: `wlan_intf_opcode_interface_state`, `rssi` and `channel_number` (`wlan::is_connected`, `location::hidden_connection`). The cards show signal, channel, addresses and counters as before; SSID, BSSID and the Wi-Fi standard read "unknown", rates are "not measurable", the list of networks is empty. The reason (`location::HIDDEN`, with the settings to change) stands at the top of the connection card and replaces the scan error in the networks card; both have a **Try again** button.
- Core: `Bssid::UNKNOWN` (`unknown` in the log, the tooltips and the CSV), `ConnectionMonitor::hidden()` / `try_again()` (default: nothing hidden), `Settings::try_again` (taken once per round, like `scan_now`), `UiState::hidden`. A change between unknown and real names starts a new association (`how` = `connect`, no `from_bssid`), never a roam. The `link` rows leave `standard` and the rates empty while the access point is unknown (`docs/CSV.md`: the `bssid` and `standard` cells, a note on Windows).
- The simulation can play it (`SimBackend::hide_identity`, `allow_identity`, `tries`).
- Tests: 3 in `backend-windows` (gate, connection without names, text), 2 in `backend-sim` (`tests/hidden_identity.rs`: the recording says `unknown` with signal and channel, and Try again asks once and starts a new association – mutation-checked: without the `is_unknown()` rule in the association tracker the second test fails), 4 in the UI (note, three "unknown" rows, the button in either card sets one request and leaves the others alone, the scan error is not said twice, no button without a hidden note), the extended request test in `core`.
- **Not run:** the Windows layer on Windows. It was type-checked against `windows-sys` on the Linux host in a scratch copy (`cfg(windows)` removed from the modules; a deliberate error was reported, so the check does look at the code). What Windows actually does is taken from Microsoft's documentation and from the report of the notice: that it appears once per refused call, that `interface_state`, `rssi` and `channel_number` are not refused, that `WlanScan` is refused too, and that the notice reappears on **Try again** and **Scan now!**. The rates and the Wi-Fi standard are not read in this state (they sit in the refused `current_connection`). 6 GHz channels are not told from 5 GHz ones by their number, so the band can be wrong there. Not seen on a real Windows desktop; the new button was looked at in unit tests, not under Xvfb.

## 0.8.15

### Security row

- The connection card has a "Security" row below the Wi-Fi standard: the key suite, the cipher and PMF of the running association (`PSK · CCMP-128 · PMF`), the same facts as the `associations` row.
- What the platform does not tell is taken from the AP's beacon and marked – `AP offers PSK + FT-PSK`, `AP: PMF optional`, `AP: no RSN element` – so an offer is never shown as what was negotiated; nothing known: "not measurable".
- The facts reach the UI through `UiState.association` (`AssocNow`: assoc, BSSID, facts) from the moment the association starts.
- **Windows** now fills `associations.akm` and `cipher` from the connection's `WLAN_SECURITY_ATTRIBUTES` (authentication and cipher algorithm: `PSK`/`SAE`/`802.1X`/`OWE`/`WPA-PSK` …, `CCMP-128`/`GCMP-256`/`TKIP` …; `util::security_facts`), **Android** fills `akm` from `WifiInfo.getCurrentSecurityType()` (API 31+; `wifi::akm_of_security_type`; constants taken from the API reference).
- Both name the **family**, not the negotiated suite (an FT variant shows as the plain suite); neither reports PMF; Android has no cipher.
- No CSV column changed.
- The simulated phone profile gives `akm = PSK` like Android.
- **Not run on a device:** the two platform calls (`cfg(windows)` `association()`, `cfg(android)` `read_wifi`/`association()`) are not compiled here; the mappings are unit-tested.

### Link width

- The "Wi-Fi standard" row of the connection card adds the channel width of the link where the platform reports it – `Wi-Fi 6 · 80 MHz`; its tooltip says that the link can be narrower than the channel the AP announces.
- **Linux:** read from the width flag of the last transmit and receive rate (nl80211 `STA_TX_BITRATE` / `STA_RX_BITRATE`; no flag = 20 MHz; the wider direction counts; no rate = nothing).
- Windows and Android do not report it.
- New: `ConnectionInfo.link_width_mhz`.
- **CSV:** the column `link_width_mhz` (since the table rework below in `link`); the AP's own width is `associations.ap_width_mhz`.

### Access-point rows

- The letters k, v and r are ordinary grey text (proportional font, regular weight; the marks stay coloured and bold) and a centre dot stands in front of the k.
- The time behind the row reads `· 4 s` instead of `· seen 4 s ago` (the line "Alternatives last scanned … ago" is unchanged).
- In "Other detected Wi-Fi networks" the network's name has a line of its own.

### New CSV table `associations`; proven Fast Transition

- One row per association, written about two seconds after it started: how it started (`connect`, `roam`, `reassoc`), the AP it came from, what the AP's beacon offers (`ap_akm`, `ap_pmf`, `mdid`, `ap_k`, `ap_v`, `ap_r`, `ap_width_mhz`) and what the association negotiated (`akm`, `cipher`, `pmf`, `ft`).
- Described in `docs/CSV.md`, sections 4 and 6.
- New: `ie_parser::parse_rsn` / `parse_assoc_ies` / `akm_name` / `cipher_name`, `RadioInfo.rsn`, `AssocFacts`, `DiagEvent::Association` (comes just before the connect or roam; no `events` row), `ConnectionMonitor::association` (default: nothing).
- **Linux:** the request and response IEs of CONNECT and ROAM events and the response frame of ASSOCIATE are read (a Fast Transition is proven by an FT element with a non-zero MIC), and the kernel's station flag says whether management frames are protected.
- The roam timeline shows `FT` / `no FT` where the exchange was seen, `~FT` where only the duration allows a guess.
- **Limit:** with mac80211 and wpa_supplicant (the common case) the kernel does not report the client's request, so `akm` and `cipher` are empty except for a Fast Transition; `ap_akm` says what the AP offers.
- Windows and Android fill `how`, `from_bssid` and the `ap_*` columns and, since the Security row (above), `akm` (Windows also `cipher`) with the suite family.
- Not run on real hardware yet.

### CSV tables reworked (schema change; `docs/CSV.md` section 7)

- Seven tables instead of eight.
- **`link` replaces `connection` and `link_stats`:** one row per tick with all their columns, plus `ipv4` (the adapter's address), `tcp_rtt_ms`, `tcp_retrans_pct` and `tcp_connections` (the TCP values the counters card shows; Linux, Windows as administrator).
- While disconnected `assoc`, `ssid`, `bssid` and the radio columns are empty and the counters go on.
- The per-tick `ap_width_mhz` of `connection` is gone (it stays in `associations`).
- The merge saves about 29 % of the bytes (≈ 30 MB/day instead of 35–40 at 500 ms).
- **`anomalies` folded into `roaming`:** new columns `duration_baseline_ms`, `rssi_baseline_dbm` (the medians of the last five minutes, written at every roam, also when nothing was flagged) and `anomaly` (`roam_duration_ms`, `rssi_dbm`, joined by `+`).
- The table `anomalies` no longer exists (the log line stays; its prefix was German, `Anomalie:`, and now reads `Anomaly:`).
- **`events`** gained `reason_domain` and `reason_value` for `disconnect` and `roam`.
- **New `sessions`:** one row per recording start with `version`, `source` (the backend; *Simulation* = made-up data), `adapter`, `adapter_id`, `poll_ms`, `http_url`, `dns_domain`.
- **The version carries the commit:** `version` is `0.8.15+<7 hex digits>` (`core::VERSION_ID`); `crates/core/build.rs` takes the hash from `WABBIT_COMMIT`, else `GITHUB_SHA`, else `git rev-parse HEAD`; where none is known (an archive without `.git` and no variable set) it is the bare `0.8.15`.
- `docs/CSV.md` also says now what the files do not contain (scan data of other APs, gateway, DNS servers, lease, proxy) and which columns exist per platform only (roam duration and baseline: Windows; reason codes: Linux and Windows for disconnects, Linux only for roams; `link_width_mhz`: Linux; TCP values: Linux and Windows as administrator).
- Files of older versions in the same folder keep their old tables.

### Data-rate graph

- The connection card has a second graph under the RSSI graph, same 2 minutes: **Mbit/s on the left axis** (Down solid blue, Up solid pink) and **packets per second on the right axis** (the same colours, dashed).
- Both axes start at 0 and scale to the highest value in the window in round steps (0.5 Mbit/s and 10 packets/s at the least); a header row names the units and carries the legend, hovering shows the values under the cursor.

### TCP graph

- A fourth graph, closed at the start: **round-trip time in ms on the left axis** (solid) and **retransmissions in % on the right axis** (dashed), from the values the counters card shows (and `link.tcp_rtt_ms`, `tcp_retrans_pct`).
- Every tick is kept, also without a value, so an idle stretch is a gap in the line; where nothing can be measured (Windows without administrator rights, Android) the plot shows the platform's note, measurable but idle it says "no TCP traffic in this window".
- `monitor::TcpSample`, `UiState.tcp_history`, `graphs::tcp_graph`; a long message in a plot now wraps.

### Errors graph

- A third graph, closed at the start: **retries per second on the left axis** (solid), **beacon loss, errors and drops per second on the right axis** (dashed); errors and drops are receive and transmit together.
- From the counters of the `link` table, differenced per tick (`monitor::FaultRate`, `UiState.fault_history`); a counter that went back (Linux: the station counters restart at every association) leaves a gap for that tick instead of a false 0.
- Without a retry counter (Windows) the other lines share the left axis; without any of the counters (Android) it says "not measurable".
- No CSV change.

### Collapsible graphs, legend toggles

- The signal graph and the data-rate graph are collapsible sections (triangle and title; the state lasts while the program runs): the latest values stand behind the title, open or closed, in the colours of their lines.
- Only the signal graph starts open; data rate, errors and TCP start closed.
- In a graph, **clicking a legend entry hides or shows its line** (the entry is the toggle, there are no extra buttons; the axes rescale; a hidden entry stays, struck through); the legend wraps into rows on narrow windows.
- New module `ui::graphs` (`line_graph`, `section`); the data-rate code moved there from `theme`; `hint_label_resp` gives the label's response back.
- From the interface counters, no traffic of its own: new `LinkStats.rx_packets` / `tx_packets` (**Linux** sysfs, **Windows** `GetIfEntry2` unicast + non-unicast, **Android** `TrafficStats` total minus mobile, simulation), `monitor::RateSample` / `rate_between` and `UiState.rate_history`.
- **CSV:** `link` gained `rx_packets` and `tx_packets` right after `tx_bytes` (the schema stays 0.8.15); about 3 MB more per day at 500 ms, ≈ 33 MB in all.
- **Not run on a device:** the Windows and Android reads are not compiled here; the look of the graph was not checked on a screen.

### Log pane

- The log is no longer a card at the end of the page or a panel docked at the bottom: the **Log** button at the top left of the title row (and at the end of the jump bar at one column) opens it, and it starts closed.
- From a window width of 960 points it is a **panel on the left**, at least a third of the window and resizable up to two thirds; the page makes room and its columns follow the width that is left (3 become 2 …).
- In narrower windows (phones, tablets in portrait, large text) it is a **pane of its own** that replaces the page; a section button of the jump bar closes it and scrolls there.
- Both have a **Close** button; **Esc** (not while a text field or the adapter list wants it) and Android's **Back** close it as well.
- The button counts the **warnings and errors since the log was last open**, amber or red, and is red for a CSV write error – that error was visible only in the log before.
- Removed: the docked bottom log, the log card, the 880-point height rule, `Log` as a jump section.
- **Fixed:** the newest card of the roaming timeline was squeezed to one character per line once the timeline was wider than its card and had scrolled to the end (egui wraps the content of a scroll area at the edge of its viewport); the timeline now scrolls instead of wrapping.
- The log pane changed no CSV file.
- The Back key has not been tried on a phone.

### TCP statistics on Windows without running the whole program as administrator

- Below the counters a line says whether TCP statistics are on; **"Enable TCP statistics …"** opens a dialog that explains what the helper is and does, says that Windows will ask next (and that *Yes* there is what switches them on), and asks the question – "Yes, continue to Windows' prompt" or "No, not now".
- Only *Yes* starts a second copy of the program with administrator rights (the verb `runas`; Windows' own UAC prompt follows, its text cannot be changed and says "unknown publisher" for an unsigned program).
- That copy does nothing but read the TCP statistics and hand them to the window program over a loopback connection that the window program itself listens on (random one-time token; the elevated process never listens, accepts only an adapter id and *quit*, and ends with the connection).
- The window program, its log files and its CSV files stay a normal user's.
- States: off, waiting for Windows' prompt, on ("Stop"), declined ("Try again …"), failed (the reason).
- It asks again at every start.
- The note of the TCP values says which state applies.
- New: `core::tcp_helper` (`TcpHelper`, `TcpHelperStatus`, protocol, `serve`), `PerformanceSource::helper`, `Settings.tcp_helper_request`, `UiState.tcp_helper`, `ui::tcp_helper_ui`, `backend-windows::helper` (`launch_elevated`, `run_helper`), the desktop argument `--tcp-helper`.
- `windows-sys` gained `Win32_UI_Shell` and `Win32_System_Com`.
- No CSV change (the same columns, filled where they were empty).
- **Not run on Windows:** the launch, the prompt and the helper process; the protocol, the states and the dialog are tested on the host.

### Wi-Fi networks in range

- The cards *Access points of the connected SSID* and *Other detected Wi-Fi networks* are one card: one box per network (yours first, the others by their strongest access point; inside a box the access point you are on first, then the strongest), the rows as before without the SSID column.
- One scan timer sits in the header after the PASSIVE badge – just the time (`4 min 5 sec`, `3 hrs 4 min 5 sec`, `1 d 0 hrs 5 min 3 sec`), orange after a minute, no ages in the tooltips.
- The memory now covers **all** networks (`KnownAp`, `UiState.known_aps` instead of `own_aps`, `merge_known_aps` instead of `merge_own_aps`): an access point stays *present* until the next scan has finished without it, however long that takes.
- The first scan without it greys it out and starts its timer (`missed_since`), and it is forgotten 30 min later (your network) or 10 min later (the others).
- Hidden networks share one box.
- The "Last seen" column, the "seen N s ago" text and the age tooltips are gone; "Network seen on" counts the access points of the latest scan.
- No CSV change.
- Boundary of a scan: `SCAN_SPAN_MS` 15 s, `SCAN_SETTLE_MS` 3 s (heuristic, see ARCHITECTURE A2).
- Not seen on screen: only the layout tests ran.

### One folder per recording, Save as …

- Every recording writes into a subfolder of the log directory named after its start (`20261210_115204/`); the files in it keep their names, so no CSV column or file name changes.
- Retention and the 2 GiB cap work across all folders (and loose files of older versions) and remove folders they emptied; `RecordingSpan.dir` and the log lines name the recording's folder.
- New button **Save as …** next to *Record* (Windows, Linux): the system's save dialog (new dependency `rfd` in the desktop app; `flate2` in core) and then one zip of the current recording – the last one when none is running – with the files in a folder of the recording's name.
- A running recording can be saved after a warning that the zip holds only what is recorded so far.
- New: `core::recording` (`latest_recording`, `zip_recording`), `UiState.log_dir`, `ui::SaveDialog`, `WabbitApp::with_save_dialog`.
- Android has no such button.
- The packages list `xdg-desktop-portal` as an optional dependency (the Linux dialog is asked from it) and `libdbus-1` as a run-time dependency: the dialog loads it itself, so `packaging/runtime-libs.tsv` has a `dlopen` row for it (Debian `libdbus-1-3`, Arch `dbus`), which the CI drift guard (`scripts/runtime-libs.sh check`) demanded.
- **Not run:** the native dialog on Windows and on a Linux desktop (the zip, the folders, the warning and the job are tested; the zip also opens with `unzip` and Python's `zipfile`).

### Signal row

- The *Signal* row shows only the level and its rating (`-47 dBm · good`): the percentage and the bar are gone (the percentage is the driver's own scale and saturates at −50 dBm).
- The CSV column `signal_pct` stays.

## 0.8.14

### k/v/r colours and explanations; channel tooltips

- In the access-point tables every k, v and r is a bold letter followed by a bold mark: a green check when the AP offers the feature, a red cross when its beacon was read and does not offer it, a blue `?` when unknown.
- A dotted underline says that there is a tooltip – on the marks, the channels, the band entries and the two column heads.
- Every mark has a tooltip that says in a sentence what 802.11k, v and r do, then the state and the bits behind it.
- The detail lines now show what decides the mark: **v** the BSS Transition bit (before: WNM sleep, which is not what makes a `v`), **k** Neighbor Report and Beacon Report, **r** over-the-DS and mobility domain; the column head explains the marks.
- **Channel tooltip** (AP tables, both layouts): width of the AP and the channels it occupies (HT/VHT/HE 6 GHz/EHT operation elements; bonded blocks follow the channel grid), the channels of the AP's area (its own Country element, a small rule per country for 6 GHz, else the generic plan), DFS channels marked, the overlapped channels on 2.4 GHz, and the possible blocks of the AP's width.
- In the connection card the tooltip of the key "Channel / band" only explains.
- The variable data hangs on the values: the **channel** gets the same overview for the connected AP and, **on Linux**, the channels the adapter may use in that band under the active regulatory domain (nl80211 `GET_WIPHY` / `GET_REG`; flags DFS, indoor, listen only, switched off), and each band entry of "network seen on" lists the APs of the network seen there and what the adapter may use in that band (a band it lists nothing for is not offered).
- Windows and Android show "not measurable" for the adapter part.
- **Adapter notice:** the channel tooltip in the AP tables says right under its first line when the adapter cannot use the AP – no channel of that band in the adapter's list, or the channel switched off (Linux), or a band the device reports as unsupported (Android: `WifiManager.is5GHzBandSupported` / `is6GHzBandSupported`).
- The band entries of the connection card say the same for Android.
- New: `core::channel_plan`, `ie_parser::parse_radio`, `ApEntry.radio`, `NetworkDetails.adapter_channels` and `adapter_bands`; the simulation's beacons carry Country and operation elements.
- No change to the CSV files.
- The Linux adapter list and the Android band flags have not run on real hardware yet.

## 0.8.13

### CSV keys, link columns, missing numbers; CSV reference

- From the CSV review: the HTTP and the DNS check of one run could not be joined by key (only by equal timestamps), `roaming.probe_id` pointed only to the HTTP check, all check numbers restart at 1 with every program start while the files stay for 90 days, the Linux per-station counters `retries`/`beacon_loss` restart at every association with nothing in the file to mark it, and only `connection` named the SSID and BSSID.
- **Every table now starts with `ts_ms, session, assoc, ssid, bssid`** (`roaming`: `from_bssid`/`to_bssid`; in the two active files `ts_ms` moved to the front).
- `session` = program start.
- `assoc` = association counter of the program (`AssocTracker` in `monitor.rs`): a new number for every sampled AP change, every return of the link, every roam/connect event the samples have not shown yet (the number is reserved and taken by the first sample that shows the AP) and every fall of `retries`/`beacon_loss` at an unchanged AP.
- `ssid`/`bssid` empty = not associated (so `link_stats` rows while disconnected have empty link columns).
- Events: a roam/connect carries the association it creates, a disconnect the one that ended; checks carry the association they were started on.
- **New in the tables:** `run` in `active_probes`, `active_dns` and `roaming` (the HTTP and the DNS check of a run share it, a roam names the run it started; empty if no check was ticked), `trigger` in `active_probes`, and the numbers that only existed inside the text of `detail`: `duration_ms` (start until result, whatever the result) and `status` (HTTP status; empty without a valid answer – the check now keeps the status of an answered request, `ProbeOutcome::Ok` has a `status`).
- `active_dns.note` carries the reason when a query could not be sent (`error` alone said nothing).
- **A failed write to `active_probes` or `active_dns` is reported** in the recording panel like one to a passive table, with the table's name (it was silently dropped).
- Files of older versions stay readable by column name (read by name, not by position).
- **Size:** every row carries the link, so the sample tables grow by about 40 % (35–40 MB/day at 500 ms); the 2 GB cap then trims after about 55–60 days (G2).
- **New:** [`docs/CSV.md`](CSV.md), the reference of all seven tables.
- **After the first run on real hardware** (Linux, two forced link losses, `assoc` held: it changed exactly at the two AP changes and nowhere else, also across a recording stop and start), three corrections:
  - Rows of a roam in a link gap had no `ssid` – the event was handled when the samples already missed the link; a roam now keeps the SSID of the AP it left (not a connect: after a gap that can be another network).
  - Other events had empty link columns right after a roam (the number was still only reserved) or after the link vanished; they now join the association a roam/connect has just announced, else the current one, else the one that ended at most 5 s ago (`AssocTracker::during`).
  - `roaming.retries_before` / `beacon_loss_before` were empty and the finding said nothing of a retry burst, because the last sample before the roam had no station counters; the window now uses the first and the last sample that has the counter, and `beacon_loss_before` also counts the beacon-loss events of the window (this driver never moves the counter: 0 throughout, 20 events).
- Replayed on the recorded data: 93 and 152 retries, 10 beacon-loss events before the roams.
- Link-less `link_stats` rows keep empty `assoc`/`ssid`/`bssid` on purpose: empty = not measurable.
- **File names: time first, table last** (`20261210_115204_001_connection.csv`).
- **Recording location:** the log says where the files go at the start and, at the stop, where they are and from when to when; the recording panel keeps the last recording's folder and time frame (`RecordingSpan` in `UiState`).

### Checks after a connect are a series

- Right after a (re)connect the first HTTP and DNS check failed because the network was not ready yet.
- At start, after a connect and after a roam both checks now **try once per second on one clock** (`monitor/series.rs`, `Timing::SETTLE`): HTTP until the expected code (204 for `generate_204`, else 200), DNS until every server answered the **uncached** name (only that one is asked, 1 s limit per attempt; the cached name is not asked).
- After every change of the result ten more ticks, at most 60.
- A broken link stays broken and ends with its last row.
- **Every HTTP answer is a result and keeps its code** (`ProbeOutcome::Response`: `504`, `418`, a portal's `200` on `generate_204` …; `outcome = response` in the CSV, `http_error` only for an unreadable answer or an invalid URL); other results are retried silently.
- A new automatic series cancels the running one (one clock, at most one request per second); the manual **Check** stays one attempt with the normal limits (5 s / 2 s, all three DNS queries).
- The series starts as soon as the interface has an IPv4 address (the extra 1 s is gone).
- **CSV:** one row per try, new column `tick` after `probe_id` / `check_id`, both ids now belong to the whole series, `ts_ms` = start of the try, `(session, run, tick)` joins HTTP and DNS.
- A DNS check with no server to ask writes one row with an empty `server` and the reason in `note` (it wrote nothing).
- `docs/CSV.md` has the rules, the time-until-ready formula with a pandas snippet and the note that a failure followed by `ok` is settling, not an outage.
- **Card:** the HTTP cell shows the code and time (`● 204 · 24 ms`, `● 504 · 80 ms`, `● timeout`) with `…` and `+N s` while it retries, the DNS cell one line per server with the uncached time (`● #1 38.4 ms +2 s`, the cached numbers of a manual check in the tooltip).
- The subtitle, the CSV footnote and the hint line are gone (the hint is in the Check tooltip).
- A **red line** between two rows marks a disconnect or roam (a disconnect and its reconnect within 5 s are one).
- **Recording:** retention and the 2 GiB cap are applied whenever a new file is opened (open files are never deleted), not only at the start.
- After **Stop** the files stay open for up to 10 s for checks that are still running (passive rows end at once).
- An error shown as `CSV error` goes away with the next good write of that table and at the start of a recording.
- Tests: `core` 75 (was 68), `backend-sim` 24 integration (was 15; 9 new with a scripted probe and a short clock in `tests/series.rs`, `dns_check`/`connect_probe`/`csv_keys` adapted to the series), `ui` 6 (was 5), `backend-linux` 82, `backend-windows` 36, `backend-android` 45, `desktop` 9.
- Not compiled here, as before: the Windows and Android probes (`dns_check_with` is the same one-line change as in Linux), `cfg(windows)` `perf.rs`/`elevate.rs`, `cfg(android)` `backend.rs` and the NSIS script.

### CI run title

- `run-name: Release ${{ github.ref_name }}` is back in `.github/workflows/ci.yml` (removed with the other 0.8.7 additions in 0.8.8, since when the runs showed only the workflow name `CI`).
- The runs are titled `Release v0.8.13` etc.

### `unsafe` fence

- `[workspace.lints.rust] unsafe_code = "deny"` (every crate has `[lints] workspace = true`).
- `#![forbid(unsafe_code)]` in `core`, `ui`, `backend-sim` and `apps/desktop`.
- A one-line `#![allow(unsafe_code)] // reason` in each of the 14 files that need `unsafe` (plus one function in `netlink.rs` and the Android entry point).
- `scripts/sanity.sh` lists them and fails for any other `unsafe` (ARCHITECTURE.md 6.7, with the result of looking for crates that could replace our modules: none removes any `unsafe`).
- No behaviour change.

### Docs restructured

- The single `README.md` (requirements, architecture and changelog in one) is split into [`ARCHITECTURE.md`](ARCHITECTURE.md) (status, architecture, requirements, gaps, roadmap, building and CI) and this `CHANGELOG.md`.
- `README.md` is now the usage page and tells how to hand `docs/CSV.md` together with the files of one recording to an LLM for analysis (`docs/CSV.md` got a "Start here" section for such an analyst and stays self-contained – every CSV change updates it).
- `README-de.md` is removed (a deletion: `git rm README-de.md`); `docs/CSV-de.md` is removed as well (`git rm docs/CSV-de.md`): one English reference.
- `scripts/sanity.sh`, `scripts/pre-push-check.sh`, `.github/workflows/ci.yml`, the `.deb`/Arch/installer/zip packaging follow the new set; **`CSV.md` is now packaged** (zip, installer, `.deb`, Arch) next to `README.md`, the Linux packages carry `CHANGELOG.md` as well.

## 0.8.12

### Online-check card rebuilt; passive DNS latency removed

- **Removed:** the passive DNS latency (counters card) and everything built only for it – the Linux packet socket with its BPF filter and the `CAP_NET_RAW` handling (`early_init`, dropping the capability), the "Enable DNS measurement" button with polkit and the restart mechanism, the Windows DNS-Client event log reader with the elevated `wevtutil` switch and the installer option `/DNSLOG`, the `.deb`/Arch dependencies on `pkexec`/`libcap`, the example `dns_check` and the module `lifecycle` (see C3).
- The DNS check (D3) measures what it did before and needs no privilege.
- **Online-check card:** the rows "Online check" and "DNS check" are gone from the connection card.
- The card has the same neutral frame as the others; the badge is just "ACTIVE" (orange).
- Two checkboxes (HTTP, DNS) select what is part of an online check, one **"Check"** button runs the selected ones together; the same selection runs at start, after every connect and every AP change (setting `check_now` replaces `probe_now` and `dns_now`).
- HTTP and DNS started together share a *run*: **one table row per run**, with *When* (time, trigger, AP), *HTTP* and *DNS* side by side.
- DNS has one line per server – dot (green / orange / red), cached / uncached in ms, `#n` when there are several servers, address in the tooltip – so one sees which server succeeded.
- Newest first, **30 rows visible, the rest scrolls** (height measured from the real rows).
- URL and domain moved to the bottom of the card; the domain tooltip explains why a random name below the domain is asked (D3).
- Tests: `core` 51, `backend-sim` 12 integration, `backend-linux` 82 (the DNS tests left with the code), `backend-windows` 36, `ui` 5 (new: the table shows 30 rows).
- **Not compiled here:** the `cfg(windows)` modules `perf.rs` and `elevate.rs` (reduced), the `cfg(android)` module `backend.rs` (one constant renamed) and the NSIS script – no Windows or Android target and no `makensis` in this environment.

## 0.8.11

### Connection card reworked

- The IPv4 address is gone from the card (it is in the network profile).
- Every value now has a tooltip that says what it is – SSID, BSSID, channel/band, standard, link rate, both checks and all counters (retries, beacon loss, errors, drops, throughput, TCP RTT/retransmits, DNS latency; where the platform has a note on how a value was obtained it is appended).
- **Channel / band** shows the bands the network is offered on right now (access points of the connected SSID seen during the last minute, with their number per band; the band in use is highlighted) – not the bands the adapter supports, which are not read.
- **HTTP check and DNS check are separate:** each has its own row in the card ("Online check", then "DNS check") with its own clickable "check" to run it now, its own switch for the automatic runs (start, connect, AP change; new setting `dns_enabled`), its own results list, log lines and CSV file (`active_probes_*.csv`, `active_dns_*.csv`).
- Both rows show the latest result for the access point you are on, whoever started it, with its age and trigger.
- The HTTP check's own name-resolution time no longer poses as "DNS latency": the counter is passive only now, and the time is logged in a new last column `dns_ms` of `active_probes_*.csv`.
- **Fix:** the DNS check read the DNS servers from network details that can be a few seconds old; right after a connect to another network it could have asked the previous network's servers.
- It now reads them fresh.
- Tests: `backend-sim` 13 integration tests (switches independent, manual check with both automatic checks off, own CSV with `dns_ms`), `ui` 4 (bands).

## 0.8.10

- **Active DNS check: cached vs. uncached** (new section D3).
- The passive DNS time (C3) only sees real traffic – mostly names the router's or the company's resolver has cached – so 3–5 ms said how far the resolver is, not what a lookup costs when it has to ask the internet.
- The new check asks **every DNS server of the adapter directly** (UDP, bound to the adapter, at most three, in parallel) for a unique name `wabbit-<random>.<domain>` (**uncached**, the answer is NXDOMAIN) and for the domain itself twice (**cached**); the difference is what the resolver needs upstream.
- The domain is configurable (default `google.com`; it must have an `A` record at the top, no wildcard and an unsigned zone – in a signed zone a resolver may make up the NXDOMAIN from cached NSEC records and the miss would look like a hit).
- It runs with every automatic online check (start, connect, AP change) and on a button, shows in the card "Online check (HTTP and DNS)", in the log, and in its own file `active_dns_*.csv` – separate axis, never in the passive tables.
- Not hidden: servers on loopback (the systemd-resolved stub) and link-local IPv6 servers are listed but not asked; an answer for a name that cannot exist (NXDOMAIN rewriting) is flagged; SERVFAIL/REFUSED are shown as such, not as times; DoH/DoT are not covered.
- Core: `dns_probe` (11 tests, among them a real UDP socket and parallel servers); Linux: `SO_BINDTODEVICE` (1 test); simulation; 3 integration tests (start with CSV, manual, switched off).

- **Windows and Android:** written like their HTTP counterparts (`IP_UNICAST_IF`, `android_setsocknetwork`), but not compiled or run – the development environment has no such target.
- Tests: `core` 50, `backend-linux` 113, `backend-sim` 9.

## 0.8.9

### Less `unsafe` code of our own: Linux backend 22 → 2 blocks

- `rustix` (already in the dependency tree through `winit`, so no new package) now does the system calls – Netlink socket (open, bind, send, receive, timeout), thread capabilities (`capget`/`capset`), the file capability (`getxattr`), the clock – and `socket2` (already used) the packet socket with its BPF filter.
- `getifaddrs` is gone: interface addresses and netmasks come from the `RTM_GETADDR` dump the lease reader already used (`Addr4` carries `prefix_len` now).
- Two blocks remain, each with its reason in the code: `NETLINK_ADD_MEMBERSHIP` (no crate wraps it; re-binding with a group mask would cap the group ids at 32) and `bind` of the packet socket (`sockaddr_ll`).
- Windows (Win32) and Android (`getaddrinfo`) FFI is `unsafe` by nature and unchanged.
- Checked by the existing tests (real packet socket on loopback, real `CAP_NET_RAW` drop, real address dump) plus one new test for the netmask.
- **Not replaced on purpose** – the HTTP probe, the CSV sink and the Netlink/nl80211 parsers contain no `unsafe` at all, and `ureq`, `csv`, `neli`, `netlink-sys`, `wl-nl80211` would add packages (the last needs `tokio`) and move or add `unsafe` instead of removing it.

### CSV formula protection

- **CSV injection:** an SSID is chosen by whoever runs the access point and ends up in the event texts, so `=HYPERLINK(…)` would have been executed by a spreadsheet opening the file.
- Text that starts with `=`, `+`, `-`, `@`, tab or CR and is not a plain number now gets a leading `'`; numbers (also `-67`) are untouched (G1).
- 2 new tests; `backend-linux` 112, `core` 39.
- The test count of the desktop app is 9 (the status line said 8).

## 0.8.8

- **CI starts only for a tag `vA.B.C`** (before: every push, pull requests, manual runs – which built everything but never a release, because the release job exists for tags only).
- Removed again with it: the `sanity`-only run for plain pushes and the `heavy` decision step, the `all-green` gate, the cancelling of older runs, the `run-name` of 0.8.7.
- `release` waits for all ten jobs before it and has no condition of its own.
- The Rust caches are now written by the tag run.

### CI warnings removed (21 in the last run)

- `actions/checkout` has no input `object-format` (it was ignored and warned about in every checkout step; the checkouts worked without it), so it is gone.
- `actions/upload-artifact@v4`, `download-artifact@v4` and `cache@v4` declare Node 20, which GitHub has retired: now `upload-artifact@v6`, `download-artifact@v7` and `cache@v5` (Node 24; the artifact actions need runner 2.327.1, which the hosted runners have).
- The remaining notice "No keystore secret set" is intended (temporary APK key).

## 0.8.6

### CI fix (Android)

- The APK now builds; the step "Check and name the APK" failed because `cargo-apk2` leaves two files in `target/release/apk/` – `wifi-wabbit-unaligned.apk` (intermediate) and `wifi-wabbit.apk` (aligned and signed) – and the check wanted exactly one.
- It now ignores `*-unaligned.apk`.

### `.gitignore`

- Added: `dist/` (output folder of `build-deb.sh`/`build-arch.sh`), `*.p12`, `*.pfx`, `.env` (the keys `sanity.sh` already refuses), editor and system files (`.vscode/`, `*.swp`, `.DS_Store`, `__pycache__/`).

## 0.8.5

- **App icon** (rabbit with Wi-Fi arcs; section 6.6): master SVG, generator and generated files in `assets/icon/`, `scripts/make-icons.sh [--check]`.
- Used for the window icon (all desktops), the `.deb`/Arch packages (all `hicolor` sizes instead of the old placeholder SVG), the Windows installer (setup/uninstall icon, shortcuts, Add/Remove Programs), `wifi-wabbit.exe` (`apps/desktop/build.rs` with `winresource`; best effort, a missing resource compiler only warns) and the Android launcher (adaptive + monochrome, `resources`/`icon` in `apps/android/Cargo.toml`).
- `scripts/sanity.sh` checks the icon files and the Android metadata paths.

- Not seen on a real Windows, Wayland or Android device yet.

## 0.8.4

### CI fix

- The installer job's "Look inside" step failed with "missing in the installer: Uninstall.exe" – the runner's 7-Zip 26 does not list the uninstaller (it is written at install time; the older 7-Zip used for the local test did list it).
- The listing now checks `wifi-wabbit.exe`, `README.md`, `README-de.md` and the absence of `portable.txt`; the uninstaller is checked in `installer/wifi-wabbit.nsi` (`WriteUninstaller`), and `makensis -WX` already fails the other way round.
- The installer itself was fine.

## 0.8.3

### Project check

- Fixed: `apps/android/Cargo.toml` was not accepted by `cargo apk2` at all (`[[package.metadata.android]]` as an array, activity as a single table) – now a plain table plus `[[…application.activity]]` with `NativeActivity`, library name and `MAIN`/`LAUNCHER` filter (cargo-apk2 has no default activity; your package name `wifiwabbit.app` is kept).
- `scripts/sanity.sh` guards that format.
- `median()` in the correlator no longer panics on NaN.
- Two wrong paths in section 1.1 and the cargo-apk2 notes in 6.1 corrected.
- Re-checked: formatting, Clippy and all 253 host tests, the release binary against the library table, the NSIS script, shellcheck/actionlint.
- **Not repeatable in this session:** Clippy for the Android/Windows targets (target libraries not installable); the only Rust change is the one-line `median` fix in `core`, which the host build covers.

## 0.8.2

### CI

- The Windows installer and the `.deb`/Arch packages now start only when **all three** builds (Linux, Windows, Android) succeeded – before, each waited only for its own build – and the release only when installer and packages exist as well.

## 0.8.1

- **Pre-push check** (`scripts/pre-push-check.sh`, git hook in `.githooks/`, section 6.5): the version in a commit subject `vX.Y.Z …` is carried into `Cargo.toml`, `Cargo.lock` and the Arch `PKGBUILD` (`pkgver`, `depends`; new `scripts/sync-version.sh`), a push is refused when the READMEs lack the heading and changelog row for it, `sanity.sh` and `cargo fmt` run locally, and corrections amend an unpublished HEAD.

### CI

- The jobs now run in stages – sanity, then all tests in parallel, then (only after all are green) all builds in parallel, then the Windows installer and the `.deb`/Arch packages; the builds no longer run beside the tests.

## 0.8.0

### Linux packages

- `.deb` (`scripts/build-deb.sh`) with dependency tracking – `dpkg-shlibdeps` for the linked libraries plus a table (`packaging/runtime-libs.tsv`) for the X11/Wayland/OpenGL libraries the program loads itself, a guard that fails when binary and table disagree – and an Arch package (`packaging/arch/PKGBUILD`, `scripts/build-arch.sh`), each as a separate CI job after the Linux build, installed and removed again inside the job, published with the release.
- Menu entry and icon.
- No AppImage (6.4).

### CI

- A plain push to a branch now runs only the `sanity` job (no compiler); the full pipeline runs for pull requests, the default branch, tags and manual runs; `all-green` accepts the skipped jobs of a plain push only.
- Sanity also checks the packaging files.

### Linux program

- Installed from a package (below `/usr`) the logs go to `~/.local/share/wifi-wabbit/logs` instead of next to the unwritable executable.

## 0.7.1

- Various build fixes.

## 0.7.0

- **Windows installer** (`installer/wifi-wabbit.nsi`, NSIS): per user or all users, Start menu, optional desktop shortcut, optional DNS client log, uninstaller, silent switches, English/German; built by a CI job on Ubuntu and published with the release; the zip is the portable variant.
- **Windows program:** the release `.exe` has no console window; fatal errors and panics appear in a message box (`backend-windows::msgbox`); **log folder on Windows is now `%LOCALAPPDATA%\wifi-wabbit\logs`** unless `portable.txt` lies next to the program (before: always next to the program, which fails in Program Files).
- **CI:** runs on every push to any branch; sanity also checks that a tag equals the version, that the version never goes below the newest release tag, the Android `versionCode` range, LF/executable scripts; the APK is checked for the right `versionName`.

- Never run on Windows.

## 0.6.1

- **CI:** GitHub Actions workflow (`.github/workflows/ci.yml`): preliminary checks (version/README consistency, `Cargo.lock`, rustfmt, shellcheck, actionlint), then per variant (Linux, Windows, Android) Clippy `-D warnings` + tests and, in parallel, the three release builds (Linux `.tar.gz`, Windows `.zip`, Android `.apk`).
- For tags `v*` a GitHub release with checksums.
- New: `scripts/sanity.sh`.
- **Code:** the whole repository was formatted once with `cargo fmt`; four old Clippy warnings fixed (`is_multiple_of`, collapsed `if`, `as_chunks`) so that `-D warnings` can be enforced; no functional change.

- Not run on GitHub yet.

## 0.6.0

- **Android backend (`backend-android`)** replaces the simulation in the Android app:
  - connection (SSID, BSSID, signal, channel, link rates, standard);
  - access-point list with information elements and age (so *k/v/r* on API 30+; no scan is triggered);
  - roam/connect/disconnect events from 250 ms polling;
  - DHCP server and lease length, proxy;
  - byte counters (`TrafficStats`);
  - the location-permission request with an explanation when it is missing;
  - the online check bound to the Wi-Fi network (`android_setsocknetwork` + name resolution on that network).
- Not available on Android and shown as such: error counters, retries, TCP RTT/retransmits, DNS latency, reason codes, roam duration, lease times, MAC, WPAD.
- **Not run on a device yet** – see "First Android check" (A1).

### Core

- `core::http_probe` accepts a platform resolver (`run_report_with`).

## 0.5.0

- **Windows backend (`backend-windows`)** replaces the simulation on Windows:
  - adapters, connection and link rates;
  - access-point list with IEs and age (Native Wifi, no scan triggered);
  - roam/connect/disconnect events with Windows reason codes (`WlanRegisterNotification`);
  - DHCP lease and server, WinINET/WinHTTP proxy, interface counters;
  - **TCP RTT and retransmits** (administrator);
  - **DNS latency** from the DNS-Client event log with an **"Enable DNS measurement"** button (elevated `wevtutil`);
  - the online check bound to the adapter (`IP_UNICAST_IF`).
- **Not run on Windows yet** – type-checked and unit-tested on synthetic data under Linux; see "First Windows check" (A1).

### Core

- The HTTP probe moved to `core::http_probe` and is shared by Linux and Windows; `mask_userinfo` moved to `core::text`.

## 0.4.3

### DNS latency without a permanent capability

- The program opens the DNS packet socket at start and then **drops `CAP_NET_RAW`**, so the GUI never runs with it (verified as an unprivileged user with a real file capability).
- New button **"Enable DNS measurement"** in the counters card: one polkit dialog runs `setcap cap_net_raw+ep` on the program's own file, then **"Restart to enable DNS measurement"** relaunches it cleanly (files closed first).
- The tooltip explains when the button cannot work (no `pkexec`/`setcap`; capability present but ignored, e.g. `nosuid`).
- New diagnostic `--example dns_check`.

## 0.4.2

### Fix: access points of the connected SSID

- The access points of the connected SSID vanished together with the "Other detected Wi-Fi networks" list (the kernel drops scan entries after ~30 s without a scan).
- They are now remembered for 30 min with a *Last seen* age (header "Alternatives last scanned …", column or "seen N s ago"; stale signal values muted).
- A different SSID starts a new list, a short disconnect keeps it.

### Fix: automatic online check

- The automatic online check ran only after a roam; it now also runs for the first connection at program start and after every new connection/SSID change (see D1).

### Linux backend

- *TCP RTT* and *TCP retrans* from `sock_diag`, *DNS latency* from a passive DNS listener (needs `CAP_NET_RAW`, with a marked fallback to the online check's DNS time); the counters card says why a value is missing; a backend error is now shown as the tooltip instead of a bare "not measurable".

## 0.4.1

### Linux backend

- *Lease obtained/expires* and *DHCP* now come from the kernel address lifetime (works with any DHCP client).
- DHCP server/WPAD additionally via `dhcpcd -U`, and all client sources can match any of the interface's addresses.
- **proxy is now read** (environment, GNOME, KDE) instead of always "not measurable".
- "none via DHCP" for WPAD where NetworkManager reports the option as requested.
- Tooltips on the DHCP and proxy rows list what each source said or why it had nothing.
- Lease times show the date when not today.
- Helper programs can no longer stall on large output.

## 0.4.0

### UI

- Larger type scale (table headers and the counters card were too small).
- One continuous 1–3 column layout instead of wide/tab modes — nothing is hidden on small screens, jump bar at one column, text zoom `A-`/`A+`.
- RSSI graph with dBm axis, quality zones, time axis and an RSSI tooltip.
- IPv4 (all addresses) shown next to IPv6, empty lists shown as "none".
- Badges never clipped.

### Desktop

- `--size WxH` option.

## 0.3.0

- **Fix:** the Linux online check resolved no hostname at all (DNS error every time) — regression test added.
- **New:** DHCP, DHCP server and lease times on Linux (networkd / NetworkManager / dhclient); WPAD tooltip; proxy/WPAD are now three-valued (no more "none" where nothing was measured).

- UI, log messages and finding texts are now English.

## 0.2.2

- Documentation and code comments in English; German README kept as `README-de.md`

## 0.2.1

- RustRover project (`.run/`, `rust-toolchain.toml`), `scripts/build-apk.sh` for the APK

## 0.2.0

- Linux backend: nl80211 (own Generic Netlink layer), sysfs/proc, HTTP probe
