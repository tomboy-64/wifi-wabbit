//! All cards are pure functions `(&mut Ui, &UiState, …)` and are used identically
//! on every platform and in every layout.
//!
//! Every card adapts to **its own width** (`ui.available_width()`), not to the
//! window: key/value lists stack, AP tables turn into compact entries, counter
//! grids lose columns. Nothing relies on horizontal scrolling except the
//! roaming timeline, which is a time axis by nature.

use std::collections::VecDeque;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use eframe::egui::{
    self, Align, FontFamily, Frame, Layout, Margin, RichText, ScrollArea, Stroke, Ui,
};
use wifi_wabbit_core::correlator::RoamingEvent;
use wifi_wabbit_core::dns_probe::DnsReply;
use wifi_wabbit_core::models::*;
use wifi_wabbit_core::monitor::*;

use crate::theme::*;

pub type SharedSettings = Arc<Mutex<Settings>>;

/// Card width from which the AP table is drawn as a table (without / with SSID column).
const AP_TABLE_MIN: f32 = 540.0;
const AP_TABLE_MIN_SSID: f32 = 680.0;
/// Width of one label+value pair in the counter grid.
const COUNTER_PAIR_W: f32 = 215.0;

fn mono(s: impl Into<String>) -> RichText {
    RichText::new(s).monospace()
}

fn time_opt(ts: Option<TimestampMs>) -> Option<String> {
    ts.map(fmt_datetime)
}

/// Address list, one per line. Empty = measured and none configured.
fn addr_list(ui: &mut Ui, v: &[IpAddr], warn_if_none: bool) {
    if v.is_empty() {
        ui.label(none(warn_if_none));
        return;
    }
    ui.vertical(|ui| {
        for a in v {
            ui.add(egui::Label::new(mono(a.to_string())).wrap());
        }
    });
}

/// Three-valued setting: not measurable / measured, none configured / value.
fn configured(v: &Option<Option<String>>) -> RichText {
    match v {
        None => na(),
        Some(None) => none(false),
        Some(Some(s)) => RichText::new(s),
    }
}

const LEASE_TIP: &str = "Obtained: when the address lifetime was last set, i.e. the last grant or renewal of the lease.\n\
Expires: when the address lifetime runs out if the lease is not renewed. A client normally renews at half of the lease time.";

/// WPAD: "none" is only claimed where the source asked for DHCP option 252.
fn wpad_text(v: &Option<Option<String>>) -> RichText {
    match v {
        Some(None) => muted("none via DHCP"),
        other => configured(other),
    }
}

const WPAD_TIP: &str = "WPAD – Web Proxy Auto-Discovery.\n\
The network tells devices where to fetch their proxy configuration (a wpad.dat / PAC script), \
either via DHCP option 252 or via a DNS lookup of wpad.<domain>. Browsers and the OS then \
use that script to decide which traffic goes through which proxy.\n\
Why it matters: an unreachable or wrong WPAD host can slow down or break web access, \
and WPAD is a known spoofing target.\n\
Shown here: the URL announced via DHCP. DNS-based discovery is not checked.";

// ───────────────────────── 1 · Roaming timeline ─────────────────────────

pub fn timeline(ui: &mut Ui, st: &UiState) {
    card(ui, "Roaming timeline", Some(Axis::Passive), |ui| {
        if st.visits.is_empty() {
            ui.label(muted("No connection observed yet …"));
            return;
        }
        // A time axis: scrolls horizontally, the newest AP stays in view.
        ScrollArea::horizontal().id_salt("timeline").stick_to_right(true).show(ui, |ui| {
            ui.horizontal(|ui| {
                let last = st.visits.len() - 1;
                for (i, v) in st.visits.iter().enumerate() {
                    if i > 0 {
                        ui.label(muted("->"));
                    }
                    let color = probe_color(&v.probe);
                    let stroke = if i == last { Stroke::new(2.0, PASSIVE) } else { Stroke::new(1.0, color) };
                    Frame::new()
                        .fill(color.gamma_multiply(0.14))
                        .stroke(stroke)
                        .corner_radius(6)
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.label(muted(fmt_time(v.since)).small());
                                ui.label(mono(v.bssid.to_string()).strong());
                                ui.horizontal(|ui| {
                                    dot(ui, color);
                                    ui.label(match &v.probe {
                                        ProbeState::Off => muted("Check off"),
                                        ProbeState::Pending => RichText::new("checking …").color(WARN),
                                        ProbeState::Done(o) => RichText::new(o.short()).color(color),
                                    });
                                });
                                if let Some(r) = &v.roam {
                                    let mut t = r.duration_ms.map(|d| format!("Roam {d} ms")).unwrap_or_else(|| "Roam".into());
                                    match r.inferred_ft {
                                        Some(true) => t.push_str(" · ~FT"),
                                        Some(false) => t.push_str(" · ~full handshake"),
                                        None => {}
                                    }
                                    tip_ui(ui.label(muted(t).small()), "~ = inferred from the roam duration, not a measurement");
                                }
                            });
                        });
                }
            });
        });
    });
}

// ───────────────────────── 3 · Current connection ─────────────────────────

pub fn connection(ui: &mut Ui, st: &UiState) {
    card(ui, "Current connection", Some(Axis::Passive), |ui| {
        let Some(c) = &st.connection else {
            ui.add(
                egui::Label::new(
                    RichText::new(
                        st.connection_err
                            .clone()
                            .unwrap_or_else(|| "Not connected".into()),
                    )
                    .color(WARN),
                )
                .wrap(),
            );
            return;
        };
        let signal_tip = format!(
            "{RSSI_TIP}\n\nThe percentage is a convenience scale derived from dBm (OS-specific, e.g. -100 dBm = 0 %, \
             -50 dBm = 100 % on Linux). Rely on the dBm value."
        );
        let now = now_ms();
        let bands = ssid_bands(st, c, now);
        kv_table(
            ui,
            "conn_grid",
            vec![
                Row::text("SSID", RichText::new(&c.ssid).strong()).tip(SSID_TIP),
                Row::text("BSSID", mono(c.bssid.to_string())).tip(BSSID_TIP),
                Row::new("Signal", |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{} dBm · {} % · {}",
                                c.rssi_dbm,
                                c.signal_pct,
                                rssi_quality(c.rssi_dbm)
                            ))
                            .color(rssi_color(c.rssi_dbm)),
                        )
                        .wrap(),
                    );
                    let bar_w = ui.available_width().min(220.0);
                    ui.add(
                        egui::ProgressBar::new(c.signal_pct as f32 / 100.0)
                            .desired_width(bar_w)
                            .desired_height(10.0)
                            .fill(rssi_color(c.rssi_dbm)),
                    );
                })
                .tip(&signal_tip),
                Row::new("Channel / band", |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(format!(
                            "{} · {} ({} MHz)",
                            c.channel,
                            c.band.label(),
                            c.freq_mhz
                        )))
                        .wrap(),
                    );
                    // The bands this network is offered on right now – where a roam could lead.
                    ui.horizontal_wrapped(|ui| {
                        ui.label(muted("network seen on").small());
                        for (b, n) in &bands {
                            let t = RichText::new(format!("{} ×{n}", b.label())).small();
                            ui.label(if *b == c.band {
                                t.strong().color(PASSIVE)
                            } else {
                                t
                            });
                        }
                    });
                })
                .tip(CHANNEL_TIP),
                Row::text("Wi-Fi standard", RichText::new(c.standard.label())).tip(STANDARD_TIP),
                Row::opt(
                    "Rx / Tx",
                    c.rx_mbps
                        .zip(c.tx_mbps)
                        .map(|(r, t)| format!("{r:.0} / {t:.0} Mbit/s")),
                )
                .tip(LINK_RATE_TIP),
            ],
        );

        ui.add_space(8.0);
        hint_label(ui, "RSSI (dBm) over the last 2 minutes", Some(RSSI_TIP));
        rssi_graph(ui, &st.rssi_history, 124.0);

        ui.add_space(8.0);
        ui.label(muted("Counters & passive performance"));
        ui.add_space(2.0);
        counters(ui, st);
    });
}

const SSID_TIP: &str = "SSID – Service Set Identifier: the name of the Wi-Fi network.\n\
Several access points can share one SSID; that is what makes roaming between them possible. \
The BSSID tells them apart.";

const BSSID_TIP: &str = "BSSID – Basic Service Set Identifier: the MAC address of the access point radio you are connected to.\n\
An AP has one per band and per SSID, so this identifies the exact AP and band you are on. \
A change while connected is a roam.";

const CHANNEL_TIP: &str = "Channel: the numbered slice of the band the AP transmits in (centre frequency in MHz in brackets).\n\
Band: 2.4 GHz reaches far but is crowded and slow (only channels 1, 6 and 11 do not overlap). \
5 GHz is faster and less crowded, with a shorter range. 6 GHz (Wi-Fi 6E / 7) is the cleanest and has the shortest range.\n\n\
Network seen on: the bands in which access points of this network were seen during the last minute, \
with their number (the band you are on is highlighted). It shows where a roam could lead. \
It does not say which bands your adapter supports.";

const STANDARD_TIP: &str = "The Wi-Fi generation of the current link as the OS reports it: \
a/b/g = legacy, n = Wi-Fi 4, ac = Wi-Fi 5, ax = Wi-Fi 6 / 6E, be = Wi-Fi 7. \
Usually the best generation AP and adapter both support.";

const LINK_RATE_TIP: &str = "Link rate: the data rate the radio currently uses to receive (Rx) and to transmit (Tx). \
It is chosen continuously from signal quality, channel width and number of streams.\n\
It is the raw rate on the air, not throughput: real transfer speeds are well below it \
(protocol overhead, airtime shared with other devices). A falling rate with falling signal is normal.\n\
Not measurable where the OS does not report it.";

const RETRIES_TIP: &str = "Transmit retries: frames the adapter had to send again because no acknowledgement came back. \
Cumulative counter – watch how fast it grows, not the absolute number. \
Many retries point to interference, weak signal or collisions.\n\
Linux only; Windows and Android do not expose it.";

const BEACON_LOSS_TIP: &str = "Beacons are the AP's regular heartbeat frames (about every 100 ms). \
This counts those the adapter expected but did not receive. \
A rising count points to weak signal or interference; many in a row make the OS drop the connection.\n\
Linux only; Windows and Android do not expose it.";

const ERRORS_TIP: &str = "Frames received (rx) / sent (tx) with errors, counted by the OS for this interface (e.g. failed checksums, driver errors). \
Cumulative. Should stay at 0 or grow very slowly; a steady rise points to interference or a driver problem.";

const DROPPED_TIP: &str = "Frames the OS discarded on receive (rx) / transmit (tx) although they were not faulty – typically full buffers or filtering. \
Cumulative. A rise under load means the system or driver cannot keep up.";

const THROUGHPUT_TIP: &str = "The data rate actually transferred over this adapter right now, taken from the byte counters \
(difference between two readings). All traffic of this computer on the adapter counts; it is not a speed test and is about 0 when idle. \
Passive: creates no traffic of its own.";

const TCP_RTT_TIP: &str = "TCP round-trip time: how long the TCP connections currently running over this adapter need for a packet and its acknowledgement, \
from the OS's TCP statistics. It covers the whole path to the servers you use, not just the Wi-Fi hop. \
Passive: no packets of our own. \"no TCP traffic\" = nothing was active.";

const TCP_RETRANS_TIP: &str = "Share of TCP segments that had to be sent again because they were lost or arrived too late, \
for the connections currently running over this adapter. A few percent already slow transfers noticeably. \
Passive: no packets of our own. Needs some traffic to be meaningful.";

/// Bands the connected network is offered on right now (APs seen during the last minute,
/// the connected one always counts), with the number of APs per band.
fn ssid_bands(st: &UiState, c: &ConnectionInfo, now: TimestampMs) -> Vec<(Band, usize)> {
    let mut n = [0usize; 3];
    let idx = |b: Band| match b {
        Band::Ghz2_4 => 0,
        Band::Ghz5 => 1,
        Band::Ghz6 => 2,
    };
    let mut connected_seen = false;
    for k in st.own_aps.iter().filter(|k| now - k.seen_at <= STALE_MS) {
        n[idx(k.ap.band)] += 1;
        connected_seen |= k.ap.bssid == c.bssid;
    }
    if !connected_seen {
        n[idx(c.band)] += 1;
    }
    [Band::Ghz2_4, Band::Ghz5, Band::Ghz6]
        .into_iter()
        .zip(n)
        .filter(|(_, n)| *n > 0)
        .collect()
}

fn counters(ui: &mut Ui, st: &UiState) {
    let s = &st.stats;
    let num = |v: Option<u64>| v.map(|x| mono(x.to_string())).unwrap_or_else(na);
    let rate = |v: Option<(f64, f64)>, tx: bool| {
        v.map(|t| mono(format!("{:.2} Mbit/s", (if tx { t.1 } else { t.0 }) / 1e6)))
            .unwrap_or_else(na)
    };
    let p = &st.perf;
    // A missing value is either "not measurable" or a plain state ("no traffic"): say which.
    let tcp_rtt = match (p.tcp_rtt_ms, p.tcp_active) {
        (Some(x), _) => mono(format!("{x:.1} ms")),
        (None, Some(_)) => muted("no TCP traffic"),
        _ => na(),
    };
    let tcp_retrans = match (p.tcp_retrans_pct, p.tcp_active) {
        (Some(x), _) => mono(format!("{x:.1} %")),
        (None, Some(n)) if n > 0 => muted("too little traffic"),
        (None, Some(_)) => muted("no TCP traffic"),
        _ => na(),
    };
    // Fixed explanation first, then what the platform says about how the value was obtained.
    let with_note = |base: &str, note: &Option<String>| match note {
        Some(n) => format!("{base}\n\nHere: {n}"),
        None => base.to_string(),
    };
    let items: Vec<(&str, RichText, Option<String>)> = vec![
        ("Retries", num(s.retries), Some(RETRIES_TIP.into())),
        (
            "Beacon loss",
            num(s.beacon_loss),
            Some(BEACON_LOSS_TIP.into()),
        ),
        ("rx_errors", num(s.rx_errors), Some(ERRORS_TIP.into())),
        ("tx_errors", num(s.tx_errors), Some(ERRORS_TIP.into())),
        ("rx_dropped", num(s.rx_dropped), Some(DROPPED_TIP.into())),
        ("tx_dropped", num(s.tx_dropped), Some(DROPPED_TIP.into())),
        (
            "Throughput Rx",
            rate(st.throughput_bps, false),
            Some(THROUGHPUT_TIP.into()),
        ),
        (
            "Throughput Tx",
            rate(st.throughput_bps, true),
            Some(THROUGHPUT_TIP.into()),
        ),
        (
            "TCP RTT",
            tcp_rtt,
            Some(with_note(TCP_RTT_TIP, &p.tcp_note)),
        ),
        (
            "TCP retrans",
            tcp_retrans,
            Some(with_note(TCP_RETRANS_TIP, &p.tcp_note)),
        ),
    ];
    // As many label/value pairs per row as fit.
    let pairs = ((ui.available_width() / COUNTER_PAIR_W).floor() as usize).clamp(1, 3);
    egui::Grid::new("stat_grid")
        .num_columns(pairs * 2)
        .spacing([16.0, 6.0])
        .show(ui, |ui| {
            for (i, (k, v, tip)) in items.into_iter().enumerate() {
                hint_label(ui, k, tip.as_deref());
                ui.label(v);
                if (i + 1) % pairs == 0 {
                    ui.end_row();
                }
            }
        });
}

// ───────────────────────── 4/5 · AP tables ─────────────────────────

fn cap_chips(ui: &mut Ui, a: &ApEntry) {
    let c = &a.caps;
    let yn = |b: bool| if b { "yes" } else { "no" };
    cap_chip(
        ui,
        "k",
        c.k,
        c.k_neighbor_report
            .map(|b| format!("Neighbor report: {}", yn(b)))
            .as_deref(),
    );
    cap_chip(
        ui,
        "v",
        c.v,
        c.v_wnm_sleep
            .map(|b| format!("WNM sleep: {}", yn(b)))
            .as_deref(),
    );
    cap_chip(
        ui,
        "r",
        c.r,
        c.r_over_ds
            .map(|b| format!("FT over-DS: {}", yn(b)))
            .as_deref(),
    );
}

fn ap_ssid(a: &ApEntry) -> RichText {
    match &a.ssid {
        Some(s) => RichText::new(s),
        None => muted("(hidden)").italics(),
    }
}

/// `3 s`, `2 min`, `1 h 5 min` – how long ago something was last seen.
fn fmt_age(ms: i64) -> String {
    let s = (ms.max(0) / 1000) as u64;
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min", s / 60),
        _ => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

/// Past this age the cached signal value of an AP is shown as stale.
const STALE_MS: i64 = 60_000;

/// One AP row; `age_ms` = time since the OS last saw the AP (own-SSID list only).
type ApRow<'a> = (&'a ApEntry, Option<i64>);

fn age_text(age_ms: i64) -> RichText {
    let t = RichText::new(fmt_age(age_ms));
    if age_ms > STALE_MS {
        t.color(WARN)
    } else {
        t.color(MUTED)
    }
}

/// Wide: a table. Narrow: one compact two-line entry per AP – same information.
fn ap_table(ui: &mut Ui, id: &str, rows: &[ApRow], connected: Option<Bssid>, show_ssid: bool) {
    let with_age = rows.iter().any(|r| r.1.is_some());
    let need = (if show_ssid {
        AP_TABLE_MIN_SSID
    } else {
        AP_TABLE_MIN
    }) + if with_age { 80.0 } else { 0.0 };
    if ui.available_width() >= need {
        ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
            egui::Grid::new(id)
                .striped(true)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    ui.label("");
                    let mut heads: Vec<&str> = if show_ssid {
                        vec!["SSID", "BSSID", "Channel", "dBm", "Standard", "k · v · r"]
                    } else {
                        vec!["BSSID", "Channel", "dBm", "Standard", "k · v · r"]
                    };
                    if with_age {
                        heads.push("Last seen");
                    }
                    for h in heads {
                        ui.label(RichText::new(h).strong().color(MUTED));
                    }
                    ui.end_row();
                    for (a, age) in rows {
                        let stale = age.is_some_and(|m| m > STALE_MS);
                        if connected == Some(a.bssid) {
                            dot(ui, PASSIVE);
                        } else {
                            ui.label("");
                        }
                        if show_ssid {
                            ui.label(ap_ssid(a));
                        }
                        ui.label(mono(a.bssid.to_string()));
                        ui.label(format!("{} · {}", a.channel, a.band.label()));
                        ui.label(
                            RichText::new(a.rssi_dbm.to_string())
                                .color(if stale { MUTED } else { rssi_color(a.rssi_dbm) })
                                .strong(),
                        );
                        ui.label(a.standard.label());
                        ui.horizontal(|ui| cap_chips(ui, a));
                        if let Some(m) = age {
                            ui.label(age_text(*m));
                        }
                        ui.end_row();
                    }
                });
        });
    } else {
        for (i, (a, age)) in rows.iter().enumerate() {
            let stale = age.is_some_and(|m| m > STALE_MS);
            if i > 0 {
                ui.separator();
            }
            ui.horizontal(|ui| {
                if connected == Some(a.bssid) {
                    dot(ui, PASSIVE);
                }
                ui.label(mono(a.bssid.to_string()).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{} dBm", a.rssi_dbm))
                            .color(if stale { MUTED } else { rssi_color(a.rssi_dbm) })
                            .strong(),
                    );
                });
            });
            ui.horizontal_wrapped(|ui| {
                if show_ssid {
                    ui.label(ap_ssid(a));
                    ui.label(muted("·"));
                }
                ui.label(muted(format!(
                    "ch {} · {} · {}",
                    a.channel,
                    a.band.label(),
                    a.standard.label()
                )));
                cap_chips(ui, a);
                if let Some(m) = age {
                    ui.label(muted("·"));
                    ui.label(muted("seen"));
                    ui.label(age_text(*m));
                    ui.label(muted("ago"));
                }
            });
        }
    }
}

pub fn own_ssid_aps(ui: &mut Ui, st: &UiState) {
    card(
        ui,
        "Access points of the connected SSID",
        Some(Axis::Passive),
        |ui| {
            if let Some(e) = &st.scan_err {
                ui.add(egui::Label::new(RichText::new(e).color(WARN)).wrap());
            }
            // The list is remembered across scans (the OS cache forgets APs after ~30 s without
            // a scan), so the alternatives stay visible – with the time they were last seen.
            let now = now_ms();
            let connected = st.connection.as_ref().map(|c| c.bssid);
            let rows: Vec<ApRow> = st
                .own_aps
                .iter()
                .map(|k| (&k.ap, Some(now - k.seen_at)))
                .collect();
            if rows.is_empty() {
                ui.label(muted(
                    "No entries yet (SSID unknown or no scan results so far)",
                ));
                return;
            }
            // "Last scanned" refers to the alternatives: the connected AP is refreshed by its beacons all the time.
            let newest_alt = st
                .own_aps
                .iter()
                .filter(|k| Some(k.ap.bssid) != connected)
                .map(|k| k.seen_at)
                .max();
            ui.horizontal_wrapped(|ui| match newest_alt {
                Some(t) => {
                    ui.label(muted("Alternatives last scanned"));
                    ui.label(age_text(now - t));
                    ui.label(muted("ago"));
                }
                None => {
                    ui.label(muted("No alternative AP seen yet"));
                }
            });
            ap_table(ui, "ap_own", &rows, connected, false);
        },
    );
}

pub fn other_networks(ui: &mut Ui, st: &UiState) {
    card(
        ui,
        "Other detected Wi-Fi networks",
        Some(Axis::Passive),
        |ui| {
            let ssid = st.connection.as_ref().map(|c| c.ssid.as_str());
            let mut rows: Vec<ApRow> = st
                .aps
                .iter()
                .filter(|a| ssid.is_none() || a.ssid.as_deref() != ssid)
                .map(|a| (a, None))
                .collect();
            rows.sort_by_key(|r| std::cmp::Reverse(r.0.rssi_dbm));
            if rows.is_empty() {
                ui.label(muted("No other networks visible"));
            } else {
                ap_table(ui, "ap_other", &rows, None, true);
            }
            ui.add_space(4.0);
            ui.add(egui::Label::new(muted("Passive: only the scan results already collected by the operating system are read.").small()).wrap());
        },
    );
}

// ───────────────────────── Findings & anomalies ─────────────────────────

pub fn findings(ui: &mut Ui, st: &UiState) {
    card(ui, "Roaming findings", Some(Axis::Passive), |ui| {
        let roams: Vec<&RoamingEvent> = st
            .visits
            .iter()
            .rev()
            .filter_map(|v| v.roam.as_ref())
            .take(8)
            .collect();
        if roams.is_empty() {
            ui.label(muted("No roam observed yet."));
        }
        for r in roams {
            ui.horizontal_wrapped(|ui| {
                ui.label(muted(fmt_time(r.ts)));
                ui.label(mono(format!("{} -> {}", r.from.short(), r.to.short())));
            });
            ui.add(egui::Label::new(RichText::new(&r.finding)).wrap());
            ui.add_space(4.0);
        }
        if !st.anomalies.is_empty() {
            ui.separator();
            ui.label(
                RichText::new("Anomalies (vs. 5-minute baseline)")
                    .color(WARN)
                    .strong(),
            );
            for a in st.anomalies.iter().rev().take(6) {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{}  {}", fmt_time(a.ts), a.text)).color(WARN),
                    )
                    .wrap(),
                );
            }
        }
    });
}

// ───────────────────────── 7 · Network profile ─────────────────────────

pub fn network_details(ui: &mut Ui, st: &UiState) {
    card(ui, "Network profile", Some(Axis::Passive), |ui| {
        let Some(d) = &st.details else {
            ui.label(muted("No data"));
            return;
        };
        let v4: Vec<IpAddr> = d.ipv4.iter().map(|a| IpAddr::V4(*a)).collect();
        let v6: Vec<IpAddr> = d.ipv6.iter().map(|a| IpAddr::V6(*a)).collect();
        kv_table(
            ui,
            "details_grid",
            vec![
                Row::text("MAC", mono(&d.mac)),
                Row::new("IPv4", |ui| addr_list(ui, &v4, true)),
                Row::new("IPv6", |ui| addr_list(ui, &v6, false)),
                if d.ipv4.is_empty() {
                    Row::text("Subnet mask", none(true))
                } else {
                    Row::opt("Subnet mask", d.subnet_mask.map(|m| m.to_string()))
                },
                Row::opt(
                    "DHCP",
                    d.dhcp_enabled.map(|b| {
                        if b {
                            "enabled".to_string()
                        } else {
                            "static".into()
                        }
                    }),
                )
                .tip_opt(d.dhcp_note.as_deref()),
                Row::opt("DHCP server", d.dhcp_server.map(|s| s.to_string()))
                    .tip_opt(d.dhcp_note.as_deref()),
                Row::opt("Lease obtained", time_opt(d.lease_obtained)).tip(LEASE_TIP),
                Row::opt("Lease expires", time_opt(d.lease_expires)).tip(LEASE_TIP),
                Row::new("Gateway(s)", |ui| addr_list(ui, &d.gateways, true)),
                Row::new("DNS", |ui| addr_list(ui, &d.dns, true)),
                Row::text("Proxy", configured(&d.proxy)).tip_opt(d.proxy_note.as_deref()),
                Row::text("WPAD", wpad_text(&d.wpad)).tip(WPAD_TIP),
            ],
        );
    });
}

// ───────────────────────── Online check (active axis) ─────────────────────────

/// Rows of the check table that are visible at once; older ones are scrolled.
const CHECK_ROWS_VISIBLE: usize = 30;

const HTTP_BOX_TIP: &str = "HTTP check: requests the URL (below) through this adapter. Every answer is a result and shows its \
status code and the time – the server, or a proxy of the network, was reached. Green = the expected code (204 for \
…/generate_204, else 200), orange = another code, red = no answer (timeout, refused, DNS error).\n\
Ticked = part of every online check, automatic or by \"Check\".";

const DNS_BOX_TIP: &str = "DNS check: asks every DNS server of this adapter directly for a name nobody can have cached \
(uncached) – the resolver has to look it up upstream. The \"Check\" button also asks for a name just asked (cached); \
that time is in the tooltip of a line.\n\
Servers on loopback (e.g. the systemd-resolved stub) are not asked.\n\
Ticked = part of every online check, automatic or by \"Check\".";

const CHECK_TIP: &str = "Runs the ticked checks now, once, and adds one row to the table.\n\
The same checks also run by themselves at start, after every connect and every AP change – there they retry \
every second until the network answers as expected (HTTP: the expected code; DNS: every server), up to 10 s after the \
last change, and show how long that took (+N s).\n\
They generate traffic; results go to the *_active_probes.csv and *_active_dns.csv files, never into the passive tables.";

const COL_WHEN_TIP: &str = "When the checks of this row started, what started them (program start, new connection, \
AP change = roam, or the \"Check\" button) and the access point (last three bytes of its BSSID) the computer \
was connected to. Hover a row for the details.";

const COL_HTTP_TIP: &str = "Status code of the answer and how long the request took (or why there was none). \"+3 s\": the \
result needed that long to appear; a trailing … means the check still retries. Hover a result for the URL. \
\"–\" = the check was not ticked when this row ran.";

const COL_DNS_TIP: &str = "One line per DNS server of the adapter, in the order the OS lists them (#1 first). \
Dot: green = usable answer, orange = the answer looks doubtful, red = no usable answer.\n\
Number: answer time in ms for a name that is not cached; \"+3 s\" = the server needed that long to answer. \
Hover a line for the server's address and details. \"–\" = the check was not ticked when this row ran.";

const URL_TIP: &str = "Address requested by the HTTP check. It should answer quickly and without content \
(the default returns an empty 204).";

const DOMAIN_TIP: &str = "Domain for the DNS check.\n\
Uncached: a random name below it (wabbit-<random>.<domain>). Nobody has it cached, so the resolver has to ask the \
domain's own name servers – that is the upstream lookup being measured – and the answer is NXDOMAIN.\n\
Cached: the domain itself, asked twice; the second answer comes from the resolver's cache.\n\
So it needs an A record at the top, no wildcard, an unsigned zone (in a signed zone a resolver may make up the \
NXDOMAIN itself and the miss looks like a hit) and fast name servers.";

pub fn active_probe(
    ui: &mut Ui,
    st: &UiState,
    settings: &SharedSettings,
    url_edit: &mut String,
    domain_edit: &mut String,
) {
    card(ui, "Online check", Some(Axis::Active), |ui| {
        let runs = check_runs(st);
        let busy = runs.first().is_some_and(|r| {
            r.http.is_some_and(|p| p.state == ProbeState::Pending)
                || r.dns.is_some_and(|d| d.state == DnsCheckState::Pending)
        });

        // Which checks are part of an online check, and one button for all of them.
        let (mut http_on, mut dns_on) = {
            let s = settings.lock().unwrap_or_else(|e| e.into_inner());
            (s.probe_enabled, s.dns_enabled)
        };
        let mut changed = false;
        let mut run = false;
        ui.horizontal_wrapped(|ui| {
            changed |= tip_ui(ui.checkbox(&mut http_on, "HTTP"), HTTP_BOX_TIP).changed();
            changed |= tip_ui(ui.checkbox(&mut dns_on, "DNS"), DNS_BOX_TIP).changed();
            let can_run = (http_on || dns_on) && !busy;
            let r = ui.add_enabled(can_run, egui::Button::new("Check"));
            run = tip_ui(r, CHECK_TIP).clicked();
        });
        if changed || run {
            let mut s = settings.lock().unwrap_or_else(|e| e.into_inner());
            s.probe_enabled = http_on;
            s.dns_enabled = dns_on;
            if run {
                s.check_now = true;
            }
        }
        if !(http_on || dns_on) {
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Nothing ticked: no check runs, neither by itself nor by \"Check\".",
                    )
                    .color(WARN)
                    .small(),
                )
                .wrap(),
            );
        }

        ui.add_space(6.0);
        if runs.is_empty() {
            ui.label(muted("no check yet"));
        } else {
            check_table(ui, &runs, &st.breaks);
        }

        // What the checks ask for.
        ui.add_space(6.0);
        ui.separator();
        let field_w = (ui.available_width() - 110.0).max(80.0);
        egui::Grid::new("check_inputs")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                hint_label(ui, "URL (HTTP)", Some(URL_TIP));
                let r = ui.add(egui::TextEdit::singleline(url_edit).desired_width(field_w));
                if r.changed() {
                    settings.lock().unwrap_or_else(|e| e.into_inner()).probe_url = url_edit.clone();
                }
                ui.end_row();
                hint_label(ui, "Domain (DNS)", Some(DOMAIN_TIP));
                let r = ui.add(egui::TextEdit::singleline(domain_edit).desired_width(field_w));
                if r.changed() {
                    settings
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .dns_domain = domain_edit.clone();
                }
                ui.end_row();
            });
    });
}

/// What started a run, in words.
fn trigger_text(t: ProbeTrigger) -> &'static str {
    match t {
        ProbeTrigger::Start => "the first connection seen after the program started",
        ProbeTrigger::Connect => "a new connection (after a disconnect, or to another network)",
        ProbeTrigger::PostRoam => "a change of the access point within the network (roam)",
        ProbeTrigger::Manual => "the \"Check\" button",
    }
}

/// A grid cell whose content starts at the top, whatever the neighbouring cells need.
fn cell(ui: &mut Ui, add: impl FnOnce(&mut Ui)) -> egui::Response {
    ui.with_layout(Layout::top_down(Align::Min), add).response
}

/// A run started this long before a break still counts as after it (the clocks of the event
/// and of the run are not the same).
const BREAK_SLACK_MS: i64 = 1_000;

/// The row a break is drawn above: the first (newest) row that is older than the break.
/// `runs.len()` = older than every row, so there is nothing below it to separate.
fn break_slot(runs: &[CheckRun<'_>], b: &Break) -> usize {
    runs.iter()
        .position(|r| r.ts < b.ts - BREAK_SLACK_MS)
        .unwrap_or(runs.len())
}

/// The runs, newest first: what was started together stands in one row, so one sees
/// which HTTP and DNS checks happened in parallel. A red line marks a break (disconnect or
/// roam) between two rows. At most [`CHECK_ROWS_VISIBLE`] rows are visible at once, the older
/// ones are scrolled.
fn check_table(ui: &mut Ui, runs: &[CheckRun<'_>], breaks: &VecDeque<Break>) {
    let gap = 4.0;
    let max_col = ui.available_width() * 0.5;
    // Where the 31st row starts, measured while drawing and used for the height next frame:
    // rows differ in height (one line per DNS server), so "30 rows" cannot be a fixed number.
    let key = ui.make_persistent_id("check_table_cut");
    let known: Option<f32> = ui.data(|d| d.get_temp(key));
    let mut cut = None;
    let mut grid = |ui: &mut Ui| {
        let top = ui.cursor().min.y;
        // y of the top of every row, to draw the break lines afterwards
        let mut row_top: Vec<f32> = Vec::with_capacity(runs.len());
        let out = egui::Grid::new("check_run_grid")
            .num_columns(3)
            .spacing([12.0, gap])
            .max_col_width(max_col)
            .striped(true)
            .show(ui, |ui| {
                hint_label(ui, "When", Some(COL_WHEN_TIP));
                hint_label(ui, "HTTP", Some(COL_HTTP_TIP));
                hint_label(ui, "DNS", Some(COL_DNS_TIP));
                ui.end_row();
                for (i, r) in runs.iter().enumerate() {
                    let when = cell(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(fmt_time(r.ts));
                        ui.label(
                            muted(format!("{} · {}", r.trigger.label(), r.bssid.short())).small(),
                        );
                    });
                    tip_ui(
                        when.clone(),
                        &format!(
                            "{}\nStarted by {}.\nAccess point {}",
                            fmt_datetime(r.ts),
                            trigger_text(r.trigger),
                            r.bssid
                        ),
                    );
                    row_top.push(when.rect.min.y - gap / 2.0);
                    if i == CHECK_ROWS_VISIBLE {
                        cut = Some(when.rect.min.y - top - gap / 2.0);
                    }
                    cell(ui, |ui| http_cell(ui, r.http));
                    cell(ui, |ui| dns_cell(ui, r.dns));
                    ui.end_row();
                }
            });
        // a red line where the connection broke: above the first row that is older
        let rect = out.response.rect;
        for (n, b) in breaks.iter().enumerate() {
            let Some(&y) = row_top.get(break_slot(runs, b)) else {
                continue;
            };
            let line = egui::Rect::from_min_max(
                egui::pos2(rect.left(), y - 1.0),
                egui::pos2(rect.right(), y + 1.0),
            );
            ui.painter().rect_filled(line, 0.0, BAD);
            let hover = ui.interact(
                line.expand2(egui::vec2(0.0, 3.0)),
                ui.make_persistent_id(("check_break", n)),
                egui::Sense::hover(),
            );
            tip_ui(hover, &format!("{}\n{}", fmt_datetime(b.ts), b.text));
        }
    };
    if runs.len() > CHECK_ROWS_VISIBLE {
        ScrollArea::vertical()
            .id_salt("check_runs")
            .max_height(known.unwrap_or(CHECK_ROWS_VISIBLE as f32 * 40.0))
            .auto_shrink([false, true])
            .show(ui, |ui| grid(ui));
        if let Some(h) = cut {
            ui.data_mut(|d| d.insert_temp(key, h));
            if known.is_none_or(|k| (k - h).abs() > 0.5) {
                ui.ctx().request_repaint();
            }
        }
    } else {
        grid(ui);
    }
}

/// `+3 s` after a result that needed that long to appear; nothing if it was there right away.
fn counter(ui: &mut Ui, at_ms: u32) {
    if at_ms >= 1000 {
        ui.label(muted(format!("+{} s", at_ms / 1000)).small());
    }
}

fn http_cell(ui: &mut Ui, rec: Option<&ProbeRecord>) {
    let Some(p) = rec else {
        ui.label(muted("–"));
        return;
    };
    let running = !matches!(p.state, ProbeState::Done(_));
    let outcome = match &p.state {
        ProbeState::Done(o) => Some(o),
        _ => p.shown.as_ref(),
    };
    let color = match outcome {
        Some(o) if o.is_ok() => OK,
        Some(o) if o.is_response() => WARN,
        Some(_) => BAD,
        None => WARN,
    };
    let r = ui
        .horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            dot(ui, color);
            let mut text = outcome.map_or_else(|| "checking".to_string(), |o| o.short());
            if running {
                text.push_str(" …");
            }
            ui.label(RichText::new(text).color(if color == OK && !running {
                ui.visuals().text_color()
            } else {
                color
            }));
            if outcome.is_some() {
                counter(ui, p.shown_at_ms);
            }
        })
        .response;
    let mut tip = format!("URL: {}", p.url);
    if p.tries > 1 {
        tip.push_str(&format!("\n{} attempts, one per second", p.tries));
    }
    tip_ui(r, &tip);
}

fn dns_cell(ui: &mut Ui, rec: Option<&DnsCheckRecord>) {
    let Some(rec) = rec else {
        ui.label(muted("–"));
        return;
    };
    let running = rec.state == DnsCheckState::Pending;
    if rec.lines.is_empty() {
        if running && rec.tries == 0 {
            ui.label(RichText::new("checking …").color(WARN));
            return;
        }
        let note = match &rec.state {
            DnsCheckState::Done(c) => c.note.clone(),
            DnsCheckState::Pending => rec.note.clone(),
        };
        let mut tip = note.unwrap_or_else(|| "No DNS server was asked.".into());
        for (ip, why) in &rec.skipped {
            tip.push_str(&format!("\nnot asked: {ip} – {why}"));
        }
        let text = if running {
            "no server asked …"
        } else {
            "no server asked"
        };
        tip_ui(ui.label(RichText::new(text).color(WARN)), &tip);
        return;
    }
    // One line per server: which of several succeeded is visible at a glance.
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        let many = rec.lines.len() > 1;
        for (i, l) in rec.lines.iter().enumerate() {
            dns_line(ui, many.then_some(i + 1), l, rec, running);
        }
    });
}

/// `● #2  38.4 ms  +2 s` – dot (green / orange / red), server number if there are several, the
/// uncached answer time (or why there was none) and how long the server needed to answer. The
/// tooltip has the address and the details, the cached time included where it was asked.
fn dns_line(ui: &mut Ui, number: Option<usize>, l: &DnsLine, rec: &DnsCheckRecord, running: bool) {
    let s = &l.check;
    let answered = s.answered();
    let color = if !answered {
        BAD
    } else if s.note().is_some() {
        WARN
    } else {
        OK
    };
    let line = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            dot(ui, color);
            if let Some(n) = number {
                ui.label(muted(format!("#{n}")).small());
            }
            match s.uncached.rtt_ms() {
                Some(x) => {
                    ui.label(mono(format!("{x:.1} ms")));
                }
                None => {
                    let mut t = s.uncached.code();
                    if running {
                        t.push_str(" …");
                    }
                    ui.label(RichText::new(t).color(BAD));
                }
            }
            if answered {
                counter(ui, l.at_ms);
            }
        })
        .response;

    let mut tip = format!("DNS server {}\nuncached: {}", s.server, s.uncached.short());
    if !matches!(s.cached, DnsReply::NotAsked) {
        tip.push_str(&format!("\ncached: {}", s.cached.short()));
        if let Some(d) = s.recursion_ms() {
            tip.push_str(&format!(" (+{d:.0} ms upstream for the uncached name)"));
        }
    }
    tip.push_str(&format!("\ndomain: {}", rec.domain));
    if rec.tries > 1 {
        tip.push_str(&format!("\n{} rounds, one per second", rec.tries));
    }
    if let Some(n) = s.note() {
        tip.push_str(&format!("\n\n{n}"));
    }
    for (ip, why) in &rec.skipped {
        tip.push_str(&format!("\nnot asked: {ip} – {why}"));
    }
    tip_ui(line, &tip);
}

// ───────────────────────── 6 · Log & recording ─────────────────────────

pub fn log(ui: &mut Ui, st: &UiState, height: f32) {
    ScrollArea::vertical()
        .id_salt("log")
        .max_height(height)
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for l in &st.log {
                let color = match l.level {
                    LogLevel::Info => TEXT,
                    LogLevel::Warn => WARN,
                    LogLevel::Error => BAD,
                };
                let text = RichText::new(format!("{}  {}", fmt_time(l.ts), l.text))
                    .family(FontFamily::Monospace)
                    .size(SMALL)
                    .color(color);
                ui.add(egui::Label::new(text).wrap());
            }
        });
}

pub fn recording_info(ui: &mut Ui, st: &UiState, recording: bool) {
    if recording {
        let label = match &st.recording_span {
            Some(span) => format!("Recording {}", span.timeframe()),
            None => "Recording".to_string(),
        };
        ui.horizontal(|ui| {
            dot(ui, BAD);
            ui.label(RichText::new(label).color(BAD));
        });
        for f in &st.csv_files {
            ui.add(egui::Label::new(muted(f.display().to_string()).small()).wrap());
        }
    } else {
        ui.label(muted("Recording off"));
        // where the last one is, and when it ran
        if let Some(span) = st.recording_span.as_ref().filter(|s| s.to.is_some()) {
            let text = format!(
                "Last recording {}, files in {}",
                span.timeframe(),
                span.dir.display()
            );
            ui.add(egui::Label::new(muted(text).small()).wrap());
        }
    }
    if let Some(e) = &st.csv_error {
        ui.add(egui::Label::new(RichText::new(format!("CSV error: {e}")).color(BAD)).wrap());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own(last: u8, band: Band, freq_mhz: u32, seen_at: TimestampMs) -> OwnAp {
        OwnAp {
            ap: ApEntry {
                bssid: Bssid([0, 0, 0, 0, 0, last]),
                ssid: Some("Corp".into()),
                rssi_dbm: -60,
                channel: band.channel_of(freq_mhz),
                freq_mhz,
                band,
                standard: WifiStandard::Wifi6,
                caps: NetworkCapabilities::default(),
                seen_ms_ago: None,
            },
            seen_at,
        }
    }

    fn conn(last: u8, band: Band, freq_mhz: u32) -> ConnectionInfo {
        ConnectionInfo {
            ssid: "Corp".into(),
            bssid: Bssid([0, 0, 0, 0, 0, last]),
            ipv4: None,
            rssi_dbm: -60,
            signal_pct: 80,
            channel: band.channel_of(freq_mhz),
            freq_mhz,
            band,
            standard: WifiStandard::Wifi6,
            rx_mbps: None,
            tx_mbps: None,
        }
    }

    #[test]
    fn bands_count_recent_aps_and_always_include_the_connected_one() {
        let now = 1_000_000;
        let st = UiState {
            own_aps: vec![
                own(1, Band::Ghz5, 5180, now - 2_000),
                own(2, Band::Ghz5, 5240, now - 5_000),
                own(3, Band::Ghz2_4, 2437, now - 1_000),
                // remembered, but not seen for a long time: not offered right now
                own(4, Band::Ghz6, 5955, now - 10 * 60_000),
            ],
            ..Default::default()
        };
        // connected to AP 1 (in the list): 5 GHz ×2, 2.4 GHz ×1, no 6 GHz
        let b = ssid_bands(&st, &conn(1, Band::Ghz5, 5180), now);
        assert_eq!(b, vec![(Band::Ghz2_4, 1), (Band::Ghz5, 2)]);
        // connected AP not (yet) in the scan memory: its band still counts
        let b = ssid_bands(&st, &conn(9, Band::Ghz6, 5955), now);
        assert_eq!(b, vec![(Band::Ghz2_4, 1), (Band::Ghz5, 2), (Band::Ghz6, 1)]);
        // nothing remembered at all: just the band we are on
        let b = ssid_bands(&UiState::default(), &conn(1, Band::Ghz5, 5180), now);
        assert_eq!(b, vec![(Band::Ghz5, 1)]);
    }

    // ── the check table ──

    fn runs_state(n: u64) -> UiState {
        use wifi_wabbit_core::dns_probe::{DnsCheck, DnsReply, Rcode, ServerCheck};
        let bssid = Bssid([0, 0, 0, 0, 0, 1]);
        let answer = |rtt_ms: f32, rcode| DnsReply::Answer {
            rtt_ms,
            rcode,
            answers: 0,
        };
        let server = |ip: &str| ServerCheck {
            server: ip.parse().unwrap(),
            cached: answer(3.0, Rcode::NoError),
            uncached: answer(40.0, Rcode::NxDomain),
        };
        let mut st = UiState::default();
        for run in 0..n {
            let ts = 1_000_000 + run as i64 * 1_000;
            st.probes.push_back(ProbeRecord {
                id: run,
                run,
                ts,
                url: "http://example.org/".into(),
                bssid,
                trigger: ProbeTrigger::Manual,
                state: ProbeState::Done(ProbeOutcome::Ok {
                    rtt_ms: 20,
                    status: 204,
                }),
                shown: None,
                shown_at_ms: 0,
                tries: 1,
            });
            st.dns_checks.push_back(DnsCheckRecord {
                id: run,
                run,
                ts,
                bssid,
                trigger: ProbeTrigger::Manual,
                domain: "example.org".into(),
                state: DnsCheckState::Done(DnsCheck {
                    domain: "example.org".into(),
                    servers: vec![server("10.0.0.1"), server("10.0.0.2")],
                    skipped: vec![],
                    note: None,
                }),
                lines: vec![
                    DnsLine {
                        check: server("10.0.0.1"),
                        at_ms: 0,
                    },
                    DnsLine {
                        check: server("10.0.0.2"),
                        at_ms: 0,
                    },
                ],
                note: None,
                skipped: Vec::new(),
                tries: 1,
            });
        }
        st
    }

    /// Height of the whole Online-check card after a few frames (the table measures itself).
    fn card_height(runs: u64) -> f32 {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let st = runs_state(runs);
        let settings: SharedSettings = Arc::new(Mutex::new(Settings::default()));
        let (mut url, mut domain) = (String::new(), String::new());
        let mut height = 0.0;
        for _ in 0..4 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420.0, 6000.0),
                )),
                ..Default::default()
            };
            let out = ctx.run_ui(raw, |ui| {
                let r = ui.scope(|ui| active_probe(ui, &st, &settings, &mut url, &mut domain));
                height = r.response.rect.height();
            });
            out.drop_without_applying_deltas();
        }
        height
    }

    #[test]
    fn a_break_stands_between_the_runs_before_it_and_the_runs_after_it() {
        let run = |n: u64, ts: TimestampMs| CheckRun {
            run: n,
            ts,
            bssid: Bssid([0, 0, 0, 0, 0, 1]),
            trigger: ProbeTrigger::PostRoam,
            http: None,
            dns: None,
        };
        // newest first
        let runs = [run(3, 300_000), run(2, 200_000), run(1, 100_000)];
        let at = |ts| Break {
            ts,
            text: "Roamed".into(),
        };
        // between runs 2 and 3: the line is drawn above row 1 (run 2)
        assert_eq!(break_slot(&runs, &at(250_000)), 1);
        // the run that the break itself started counts as after it, within the clock slack
        assert_eq!(break_slot(&runs, &at(200_500)), 2);
        assert_eq!(break_slot(&runs, &at(200_000)), 2);
        // before everything: nothing below it to separate
        assert_eq!(break_slot(&runs, &at(50_000)), 3);
        // after everything: above the first row
        assert_eq!(break_slot(&runs, &at(900_000)), 0);
    }

    #[test]
    fn the_check_table_shows_30_rows_and_scrolls_the_rest() {
        let few = card_height(10);
        let thirty = card_height(30);
        let thirty_one = card_height(31);
        let many = card_height(120);
        assert!(few < thirty, "{few} {thirty}");
        // the 31st row does not make the card taller: it is scrolled
        assert!((thirty - thirty_one).abs() < 3.0, "{thirty} {thirty_one}");
        assert!((thirty_one - many).abs() < 1.0, "{thirty_one} {many}");
    }
}
