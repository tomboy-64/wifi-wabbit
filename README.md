# wifi-wabbit

A Wi-Fi diagnosis tool for **Linux, Windows and Android**. It watches how a device is connected to a Wi-Fi network – which access point, how strong, how fast, how many frames had to be repeated – notices disconnects and roams, and says what was going on around them. A separate, clearly marked **online check** (HTTP and DNS) tells whether the network works *after* such a change. Everything can be **recorded to CSV files** for later analysis, by you or by an LLM.

It is a Rust re-implementation of the idea of [NetHawk](https://service-doku.de/de/projects/net-hawk/) (Jürgen Ladengast). One user interface (egui) runs on all three platforms.

> **Status.** This software is experimental. The Linux version has been run on real Wi-Fi hardware. The Windows and Android versions are written and type-checked, but have not been run on a real Windows machine or phone yet. What each platform can and cannot measure is listed in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), section 3 – whatever a platform cannot provide is shown as *not measurable* and is an empty cell in the CSV files, never a `0`.

## Install and start

| Platform | How |
|---|---|
| **Linux** | `.deb` (Ubuntu 22.04 / Debian 12 or newer), Arch package, or the `.tar.gz`: unpack and run `./wifi-wabbit`. Needs X11 or Wayland with OpenGL. |
| **Windows** | the installer (`…-setup.exe`, for all users – into Program Files, any other folder gets a warning – or for the current user) or the portable `.zip`. TCP round-trip times and retransmits need administrator rights: the button "Enable TCP statistics …" below the counters starts a small helper for that after an explanation and Windows' own prompt; the program itself stays a normal one, and everything else needs no rights. The statistics are switched on for the established connections on the adapter, whichever program owns them (at most 256 per sample); the program does not switch them off again, the setting stays with each connection until it closes. |
| **Android** | the `.apk` (arm64). It asks for the location permission – Android hides the network name, access point address and scan list without it. |
| **From source** | `cargo run -p wifi-wabbit` (needs the Rust toolchain); on Arch `cd packaging/arch && makepkg -si` builds and installs the package, and its version carries the commit it was built from (`pacman -Q wifi-wabbit` → `0.9.0+a1b2c3d-1`). `--sim` starts a simulation without any Wi-Fi, `--android-profile` simulates the gaps of Android, `--size 400x800` sets the window size. |

## Using it

1. **Pick the adapter** in the header. Every measurement and the online check are bound to it, so a second network (Ethernet, mobile) cannot make a broken Wi-Fi look fine.
2. **Watch the cards.** Blue ones are *passive* – they only read what the system already knows; nothing is sent. The orange one is *active*.
   - *Roaming timeline* – the access points you were connected to, one after the other: since when, and – if the online check is ticked – how it ended on that access point; the roam time and whether it looked like a fast transition.
   - *Current connection* – network, access point, signal (with a graph), channel and band, standard (with the link width on Linux), security (key suite, cipher, PMF), link rate, error and retry counters, and below the signal graph a graph of the data rate (Mbit/s on the left axis for down and up, packets per second on the right axis). The Errors graph shows retries per second on the left axis and beacon loss, errors and drops per second on the right axis; the TCP graph the round-trip time and the retransmissions of the TCP connections. Every graph can be collapsed (click its title); open or closed, its latest values stand next to the title. Only the signal graph starts open; the data-rate, Errors and TCP graphs start closed. Clicking an entry of a graph's legend hides or shows that line.
   - *Roaming findings* – a sentence per roam: what the counters and the signal looked like just before it.
   - *Network profile*, *Wi-Fi networks in range* – addresses and DHCP, and every network around with its access points and what they announce (802.11k/v/r): one box per network, yours first, the access point you are on at the top of its box. One timer in the card's header shows how long ago the operating system last scanned. Access points stay listed until a scan misses them, then greyed out for a while (30 min for your network, 10 min for the others). Each of k, v and r is followed by a green check when the access point offers the feature, a red cross when its beacon was read and does not offer it, and a blue ? when that is unknown (hover for what each does). Hover a channel for the width the access point uses and the channels its area allows; in the access-point tables it also says when your adapter cannot use that channel or band (Linux: from the adapter's channel list; Android: whether the device supports 5 and 6 GHz). The connection card shows what your adapter may use, and the bands of the network show the access points seen there. A dotted underline marks every text that has a tooltip.
   - *Online check* (active, **generates traffic**) – tick HTTP and/or DNS and press **Check** (one attempt, with the normal time limits; the DNS check then also compares a cached with an uncached lookup). The ticked checks also run by themselves at start, after every connect and after every access-point change, so you see right away whether the new access point has a working path to the internet. Right after a connect the network is often not ready yet, so these automatic checks **try again every second** until they get the expected answer – HTTP code 204 (or 200) and an answer from every DNS server – and keep trying for ten more seconds after anything changed, at most a minute. The card shows the code and time of the last result (`● 204 · 24 ms`, `● 504 · 80 ms`, `● timeout`) and, when it took a while, how many seconds after the start it appeared (`+2 s`); every try is in the CSV. A **red line** between two rows marks a disconnect or roam: the checks above it belong to the new link.
   - *Log & recording* – the log of the session and the state of the recording. It is not on the page: press **Log** at the top left (on a phone also at the end of the bar at the bottom). In a wide window it opens as a panel on the left, at least a third of the window and resizable, and the cards make room for it; in a narrow window (below 960 points) it fills the screen until you press **Close**, **Esc** or Android's Back button. The button counts the warnings and errors since you last looked and turns red when a CSV file could not be written.
3. **Not measurable** values are shown in grey italics. Android, for example, gives apps no error counters; Windows has no retry counter.
4. **Text size:** `A-` / `%` / `A+` in the header, or Ctrl + / − / 0 on the desktop. The layout reflows into one, two or three columns by window width.

**Pre-releases.** A build that comes ahead of a release – tag `v0.9.0-pre1` or `v0.9.0-rc1` for the release `0.9.0` – is published like a release, but marked *Pre-release* on GitHub; its files carry the name (`wifi-wabbit-0.9.0-rc1-…`). The build has one name, shown in the title bar of the desktop window, in the header, in the first line of the log and in the CSV: `0.9.0` for a release, `0.9.0-rc1+a1b2c3d` for a pre-release; a build made from source adds its short commit the same way (`0.9.0+a1b2c3d`). On a phone the header shows the plain version; the full name is the first line of the log. The `.deb` and the Arch package of a pre-release sort below the release (`0.9.0~rc1`, `0.9.0rc1`), so installing the release afterwards is an ordinary update. **On Android a pre-release is a separate app**, *wifi-wabbit (rc1)*, that installs next to the release instead of replacing it; it keeps its own recordings (folder `wifiwabbit.app.pre` instead of `wifiwabbit.app`, see [Recordings on Android](#recordings-on-android)).

## Recording

Press **Record**, reproduce the problem (walk to the spot, wait for the roam), press **Stop**. The log (button **Log**) begins with the name of the build – `wifi-wabbit 0.9.0+a1b2c3d`, the version and the short commit it was made from (a release is just `wifi-wabbit 0.9.0`) – and says where the files went and when the recording ran:

```
Recording started, files in /home/me/.local/share/wifi-wabbit/logs
Recording stopped, files in /home/me/.local/share/wifi-wabbit/logs, from 2026-12-10 11:52:04 to 11:55:36
```

Above the log, the recording panel lists the CSV files being written; the **−** button on the right of its first line folds the list (**+** shows it again; it starts shown). After **Stop** the same place says `Recording stopped, from … to …` and `Files in <folder>`, and keeps saying so until the next recording. **Save as …** next to *Record* (Windows and Linux) opens the system's save dialog (on Linux the one of xdg-desktop-portal or, without it, `zenity`; with neither nothing opens, and the button's tooltip says so) and writes the current recording – the last one when none is running – as one zip file, ready to hand to an LLM or to pass on. On Android the buttons are **Save** and **Share …** (see [Recordings on Android](#recordings-on-android)). While a recording is running you are warned first: the zip then holds only what has been recorded up to that moment. A name typed without an extension gets `.zip`; if a file of that name exists, the program asks before it replaces it.

- **Where:** `WIFI_WABBIT_LOG_DIR` if set. Otherwise `wifi-wabbit-logs/` next to the program (unpacked archive, Windows portable zip, `cargo run`); for an installed program `%LOCALAPPDATA%\wifi-wabbit\logs` on Windows and `~/.local/share/wifi-wabbit/logs` on Linux. Android: the app's own folder on the shared storage, see [Recordings on Android](#recordings-on-android).
- **Who can read them:** a recording holds the SSID and BSSID of the access points around you (so roughly where you were), your address and the URL and domain you check. On Linux the recordings in the default folder (`~/.local/share/wifi-wabbit/logs`) are private to you: folders `700`, files `600`. A folder you chose with `WIFI_WABBIT_LOG_DIR`, or the one next to the program, keeps the permissions your system gives new files, so you can share it on purpose. On Windows and Android your own data folder is private already.
- **What:** every recording gets a folder of its own, named after its start (`20261210_115204/`). In it one CSV file per table (seven tables), a new one when a file reaches 10 MiB, named `<date>_<time>_<n>_<table>.csv`, for example `20261210_115204_001_link.csv`. A table without any event has no file: no `roaming` file means no roam was seen. Sampling is twice a second.
- **How long they stay:** files older than 90 days and, beyond 2 GiB in total, the oldest ones are deleted – when a recording starts and whenever a new file is opened; a file that is open is never deleted. Only the program's own files in its recording folders count and can be deleted: other files and folders in the log folder, and loose CSV files directly in it, are never touched (so `WIFI_WABBIT_LOG_DIR` may point at a folder that holds other things). Recording costs about 33 MB per day.
- **Stop** ends the passive tables at once; the files stay open for up to 10 s so that an online check that is still running (the one after the roam you just tested) is complete.
- **Privacy:** every row carries the network name (SSID) and the access point address (BSSID), and `active_dns` the addresses of your DNS servers. Together with the times that is where you were and what you were connected to. Look before you pass a file on.

## Recordings on Android

An Android app cannot ask for a place to save a file the way a desktop program does, so there are two ways to get a recording off the phone:

- **The folder.** The recordings are in the app's own folder on the shared storage: `Android/data/wifiwabbit.app/files/wifi-wabbit-logs/<start>/` (`wifiwabbit.app.pre` in a pre-release). It needs no permission. Connect the phone to a computer with a USB cable, pull down the notification *Charging this device via USB* and choose **File transfer**; the folder is in the phone's storage under `Android/data/wifiwabbit.app/files/`. Or, with USB debugging on: `adb pull /sdcard/Android/data/wifiwabbit.app/files/wifi-wabbit-logs`. The file manager on the phone itself can open the folder only up to Android 10; from Android 11 on it hides `Android/data` from every app, but a computer still sees it. Uninstalling the app deletes the folder.
- **Save and Share … (Android 10 and later).** Next to *Record*. **Save** packs the current recording – the last one when none is running – into one zip file and puts it into the **Downloads** folder of the phone, in the subfolder `wifi-wabbit`; any file manager and the *Downloads* app show it, and it stays when the app is uninstalled. **Share …** does the same and then opens the share sheet for that zip: mail, a cloud drive, Quick Share, a messenger – whatever the phone offers. The result next to the buttons says where the file went. While a recording is running you are warned first, as on the desktop. No permission is needed for either.
- **Android 8 and 9** have neither button (saving into Downloads would need the storage permission, which the app does not ask for); the folder above works there, and the file manager on the phone can open it.

## Analysing a recording with an LLM

The files are plain CSV, and [`docs/CSV.md`](docs/CSV.md) explains every table and column – units, when a cell is empty, how the tables join, and what typical problems look like in the data. Hand the two together to a chat assistant that can read file uploads (Claude, ChatGPT, …), ideally one that can also run code:

1. **Take the files of one recording** – everything the log named between the start and the stop (the files created in that time frame; a new recording restarts the number in the name at `001`). If it is long, send the small tables (`sessions`, `associations`, `events`, `roaming`, `active_probes`, `active_dns`) whole and only the stretch of `link` around the events – it makes up almost all of the bytes.
2. **Attach `CSV.md` as well.** Installed copies have it next to this README: `/usr/share/doc/wifi-wabbit/` on Linux (`CSV.md.gz` in the `.deb` – `gunzip` it first), the program folder on Windows; in the source tree it is `docs/CSV.md`.
3. **Say what you did and in which time zone.** The files carry UTC (`ts_ms`), your own account of the event is in local time, and the assistant cannot guess the difference.
4. **Ask for evidence.** A prompt that works:

> I attach `CSV.md`, the reference for the files, and the files of one recording of the Wi-Fi diagnosis tool wifi-wabbit. Read `CSV.md` first.
> I am in the time zone *Europe/Berlin (UTC+1)*. What happened: *at about 11:53 I stood in the corridor, the video call froze for a few seconds*.
> Please (1) list the associations (`assoc`) with network, access point, band and duration; (2) for every disconnect or roam, describe what led up to it – counters, events, signal – and what the online checks showed afterwards; (3) say whether the signal strength explains it; (4) name anything else unusual. For every statement give the `ts_ms` and the local time of the rows it rests on, do arithmetic and counting with code, and say where the data does not allow a conclusion.

Treat the answer like any other analysis: ask for the rows behind a claim and look at them.

## License

wifi-wabbit is free software under the [BSD 2-Clause License](LICENSE) – copyright (c) 2026 Markus Bossert. You may use, change and pass it on, in source or as a program, as long as the licence text and the copyright notice go with it. The Rust crates it is built from keep their own licences; they are listed with their texts in [`docs/THIRD-PARTY-LICENSES.md`](docs/THIRD-PARTY-LICENSES.md).

## More

- [`docs/CSV.md`](docs/CSV.md) – the CSV reference.
- [`docs/THIRD-PARTY-LICENSES.md`](docs/THIRD-PARTY-LICENSES.md) – the crates the program is built from, with their licences.
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) – requirements, architecture, what each platform measures and what it cannot, building, CI, packaging.
- [`docs/CHANGELOG.md`](docs/CHANGELOG.md) – the version history.
