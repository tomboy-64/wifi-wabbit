//! All cards are pure functions `(&mut Ui, &UiState, …)` and are used identically
//! on every platform and in every layout.
//!
//! Every card adapts to **its own width** (`ui.available_width()`), not to the
//! window: key/value lists stack, AP tables turn into compact entries, counter
//! grids lose columns. Nothing relies on horizontal scrolling except the
//! roaming timeline, which is a time axis by nature.

use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use eframe::egui::{
    self, Align, FontFamily, Frame, Layout, Margin, RichText, ScrollArea, Stroke, Ui,
};
use wifi_wabbit_core::correlator::RoamingEvent;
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
                                        ProbeState::Done(o) => RichText::new(o.label()).color(color),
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

pub fn connection(ui: &mut Ui, st: &UiState, settings: &SharedSettings) {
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
        let probe = st.visits.last().map(|v| &v.probe);
        kv_table(
            ui,
            "conn_grid",
            vec![
                Row::text("SSID", RichText::new(&c.ssid).strong()),
                Row::text("BSSID", mono(c.bssid.to_string())),
                Row::new("IPv4", |ui| match c.ipv4 {
                    Some(ip) => {
                        ui.label(mono(ip.to_string()));
                    }
                    None => {
                        ui.label(none(true));
                    }
                }),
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
                Row::text(
                    "Channel / band",
                    RichText::new(format!(
                        "{} · {} ({} MHz)",
                        c.channel,
                        c.band.label(),
                        c.freq_mhz
                    )),
                ),
                Row::text("Wi-Fi standard", RichText::new(c.standard.label())),
                Row::opt(
                    "Rx / Tx",
                    c.rx_mbps
                        .zip(c.tx_mbps)
                        .map(|(r, t)| format!("{r:.0} / {t:.0} Mbit/s")),
                ),
                Row::new("Online check", |ui| {
                    let t = match probe {
                        Some(p @ ProbeState::Done(o)) => {
                            RichText::new(o.label()).color(probe_color(p))
                        }
                        Some(ProbeState::Pending) => RichText::new("checking …").color(WARN),
                        _ => muted("no check since last AP change"),
                    };
                    ui.add(egui::Label::new(t).wrap());
                }),
            ],
        );

        ui.add_space(8.0);
        hint_label(ui, "RSSI (dBm) over the last 2 minutes", Some(RSSI_TIP));
        rssi_graph(ui, &st.rssi_history, 124.0);

        ui.add_space(8.0);
        ui.label(muted("Counters & passive performance"));
        ui.add_space(2.0);
        counters(ui, st);
        dns_setup(ui, st, settings);
    });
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
    // Passive DNS timing where permitted; otherwise the last online check's resolution time (active, orange).
    let now = now_ms();
    let (dns, dns_tip) = match (p.dns_latency_ms, p.dns_samples, st.dns_probe) {
        (Some(x), _, _) => (mono(format!("{x:.1} ms")), p.dns_note.clone()),
        (None, _, Some((ts, ms))) => (
            mono(format!("{ms} ms · check")).color(ACTIVE),
            Some(format!(
                "Shown: name resolution time of the last online check, {} ago – an active measurement, not passive.\n\nPassive timing: {}",
                fmt_age(now - ts),
                p.dns_note.as_deref().unwrap_or("not available")
            )),
        ),
        (None, Some(_), None) => (muted("no DNS queries"), p.dns_note.clone()),
        _ => (na(), p.dns_note.clone()),
    };
    let items: Vec<(&str, RichText, Option<String>)> = vec![
        ("Retries", num(s.retries), None),
        ("Beacon loss", num(s.beacon_loss), None),
        ("rx_errors", num(s.rx_errors), None),
        ("tx_errors", num(s.tx_errors), None),
        ("rx_dropped", num(s.rx_dropped), None),
        ("tx_dropped", num(s.tx_dropped), None),
        ("Throughput Rx", rate(st.throughput_bps, false), None),
        ("Throughput Tx", rate(st.throughput_bps, true), None),
        ("TCP RTT", tcp_rtt, p.tcp_note.clone()),
        ("TCP retrans", tcp_retrans, p.tcp_note.clone()),
        ("DNS latency", dns, dns_tip),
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

/// Button under the counters when the platform offers a one-time step that makes DNS
/// latency measurable (Linux: grant the program `CAP_NET_RAW`, then restart).
fn dns_setup(ui: &mut Ui, st: &UiState, settings: &SharedSettings) {
    let Some(offer) = &st.perf.dns_setup else {
        return;
    };
    ui.add_space(6.0);
    if st.setup == SetupStatus::Running {
        ui.add_enabled(false, egui::Button::new("Waiting for authentication…"));
    } else {
        match offer {
            SetupOffer::Apply { label, detail } => {
                if tip_ui(ui.button(label), detail).clicked() {
                    settings.lock().unwrap_or_else(|e| e.into_inner()).setup_now = true;
                }
            }
            SetupOffer::Restart { label, detail } => {
                if tip_ui(ui.button(label), detail).clicked() {
                    // The entry point relaunches the program once the window is closed (all files get closed properly).
                    wifi_wabbit_core::lifecycle::request_restart();
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }
    if let SetupStatus::Failed(why) = &st.setup {
        ui.add_space(2.0);
        ui.add(egui::Label::new(RichText::new(why).small().color(BAD)).wrap());
    }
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

// ───────────────────────── Active check (separate axis) ─────────────────────────

pub fn active_probe(
    ui: &mut Ui,
    st: &UiState,
    settings: &SharedSettings,
    url_edit: &mut String,
    domain_edit: &mut String,
) {
    card(
        ui,
        "Online check (HTTP and DNS)",
        Some(Axis::Active),
        |ui| {
            let mut s = settings.lock().unwrap_or_else(|e| e.into_inner());
            ui.checkbox(
                &mut s.probe_enabled,
                "Check automatically at start, after every connect and every AP change",
            );
            ui.horizontal(|ui| {
                ui.label(muted("URL"));
                if ui
                    .add(egui::TextEdit::singleline(url_edit).desired_width(f32::INFINITY))
                    .changed()
                {
                    s.probe_url = url_edit.clone();
                }
            });
            if ui.button("Check now").clicked() {
                s.probe_now = true;
            }
            ui.add_space(8.0);
            ui.separator();
            ui.label(RichText::new("DNS check (resolver)").strong());
            ui.add(
            egui::Label::new(
                muted(
                    "Asks the DNS servers of this adapter directly: a name nobody can have cached (uncached) and a name just asked (cached). \
                     The difference is what the resolver needs upstream. Runs with the automatic online check.",
                )
                .small(),
            )
            .wrap(),
        );
            ui.horizontal(|ui| {
            ui.label(muted("Domain"));
            if ui
                .add(egui::TextEdit::singleline(domain_edit).desired_width(f32::INFINITY))
                .on_hover_text(
                    "Needs an A record at the top, no wildcard, an unsigned zone and fast name servers \
                     (in a signed zone a resolver may make up the NXDOMAIN itself and the miss looks like a hit).",
                )
                .changed()
            {
                s.dns_domain = domain_edit.clone();
            }
        });
            if ui.button("Check DNS now").clicked() {
                s.dns_now = true;
            }
            drop(s);
            dns_results(ui, st);

            ui.add_space(6.0);
            ui.label(muted("Recent checks"));
            if st.probes.is_empty() {
                ui.label(muted("none yet"));
            }
            for p in st.probes.iter().rev().take(8) {
                ui.horizontal_wrapped(|ui| {
                    let color = probe_color(&p.state);
                    dot(ui, color);
                    ui.label(muted(fmt_time(p.ts)));
                    ui.label(mono(p.bssid.short()));
                    ui.label(muted(p.trigger.label()));
                    match &p.state {
                        ProbeState::Done(o) => ui.label(RichText::new(o.label()).color(color)),
                        _ => ui.label(RichText::new("checking …").color(WARN)),
                    };
                });
            }
            ui.add_space(4.0);
            ui.add(egui::Label::new(muted("Active results never go into the passive CSV files (separate files active_probes_*.csv and active_dns_*.csv).").small()).wrap());
        },
    );
}

fn dns_reply_text(r: &wifi_wabbit_core::dns_probe::DnsReply) -> RichText {
    let color = if r.rtt_ms().is_some() { TEXT } else { BAD };
    RichText::new(r.short()).color(color)
}

/// Latest DNS check in detail (per server), the earlier ones as one line each.
fn dns_results(ui: &mut Ui, st: &UiState) {
    ui.add_space(6.0);
    ui.label(muted("Recent DNS checks"));
    if st.dns_checks.is_empty() {
        ui.label(muted("none yet"));
    }
    for (n, r) in st.dns_checks.iter().rev().take(4).enumerate() {
        ui.horizontal_wrapped(|ui| {
            match &r.state {
                DnsCheckState::Pending => dot(ui, WARN),
                DnsCheckState::Done(c) if c.servers.is_empty() => dot(ui, WARN),
                DnsCheckState::Done(c) if c.servers.iter().any(|s| s.note().is_some()) => {
                    dot(ui, WARN)
                }
                DnsCheckState::Done(c) if c.servers.iter().any(|s| s.cached.rtt_ms().is_none()) => {
                    dot(ui, BAD)
                }
                DnsCheckState::Done(_) => dot(ui, OK),
            }
            ui.label(muted(fmt_time(r.ts)));
            ui.label(mono(r.bssid.short()));
            ui.label(muted(r.trigger.label()));
            ui.label(muted(&r.domain));
            if let DnsCheckState::Pending = r.state {
                ui.label(RichText::new("checking …").color(WARN));
            }
        });
        let DnsCheckState::Done(c) = &r.state else {
            continue;
        };
        if let Some(note) = &c.note {
            ui.label(RichText::new(note).color(WARN));
        }
        for s in &c.servers {
            ui.horizontal_wrapped(|ui| {
                ui.add_space(14.0);
                ui.label(mono(s.server.to_string()));
                ui.label(muted("cached"));
                ui.label(dns_reply_text(&s.cached));
                ui.label(muted("uncached"));
                ui.label(dns_reply_text(&s.uncached));
                if let Some(d) = s.recursion_ms() {
                    ui.label(muted(format!("(+{d:.0} ms)")))
                        .on_hover_text("What the resolver needs upstream: uncached minus cached.");
                }
            });
            if let Some(note) = s.note() {
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(14.0);
                    ui.label(RichText::new(note).color(WARN).small());
                });
            }
        }
        if n == 0 {
            for (ip, why) in &c.skipped {
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(14.0);
                    ui.label(muted(format!("{ip} not asked: {why}")).small());
                });
            }
        }
    }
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
        ui.horizontal(|ui| {
            dot(ui, BAD);
            ui.label(RichText::new("Recording").color(BAD));
        });
        for f in &st.csv_files {
            ui.add(egui::Label::new(muted(f.display().to_string()).small()).wrap());
        }
    } else {
        ui.label(muted("Recording off"));
    }
    if let Some(e) = &st.csv_error {
        ui.add(egui::Label::new(RichText::new(format!("CSV error: {e}")).color(BAD)).wrap());
    }
}
