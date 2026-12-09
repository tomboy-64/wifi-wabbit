//! All cards are pure functions `(&mut Ui, &UiState, …)` and are used identically
//! by the desktop dashboard **and** by the Android tabs.

use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Frame, Margin, RichText, ScrollArea, Stroke, Ui};
use wifi_wabbit_core::correlator::RoamingEvent;
use wifi_wabbit_core::models::*;
use wifi_wabbit_core::monitor::*;

use crate::theme::*;

pub type SharedSettings = Arc<Mutex<Settings>>;

fn ips(v: &[IpAddr]) -> Option<String> {
    (!v.is_empty()).then(|| v.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", "))
}

fn time_opt(ts: Option<TimestampMs>) -> Option<String> {
    ts.map(fmt_time)
}

/// Three-valued setting: not measurable / measured, none configured / value.
fn configured(v: &Option<Option<String>>) -> RichText {
    match v {
        None => na(),
        Some(None) => muted("none"),
        Some(Some(s)) => RichText::new(s),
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
                                ui.label(RichText::new(v.bssid.to_string()).monospace().strong());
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
                                    ui.label(muted(t).small()).on_hover_text("~ = inferred from the roam duration, not a measurement");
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
            ui.label(RichText::new(st.connection_err.clone().unwrap_or_else(|| "Not connected".into())).color(WARN));
            return;
        };
        egui::Grid::new("conn_grid").num_columns(2).spacing([14.0, 4.0]).show(ui, |ui| {
            kv(ui, "SSID", RichText::new(&c.ssid).strong());
            kv(ui, "BSSID", RichText::new(c.bssid.to_string()).monospace());
            kv_opt(ui, "IPv4", c.ipv4.map(|i| i.to_string()));
            ui.label(muted("Signal"));
            ui.horizontal(|ui| {
                ui.add(
                    egui::ProgressBar::new(c.signal_pct as f32 / 100.0)
                        .desired_width(110.0)
                        .fill(rssi_color(c.rssi_dbm)),
                );
                ui.label(RichText::new(format!("{} dBm · {} %", c.rssi_dbm, c.signal_pct)).color(rssi_color(c.rssi_dbm)));
            });
            ui.end_row();
            kv(ui, "Channel / band", RichText::new(format!("{} · {} ({} MHz)", c.channel, c.band.label(), c.freq_mhz)));
            kv(ui, "Wi-Fi standard", RichText::new(c.standard.label()));
            kv_opt(
                ui,
                "Rx / Tx",
                c.rx_mbps.zip(c.tx_mbps).map(|(r, t)| format!("{r:.0} / {t:.0} Mbit/s")),
            );
            ui.label(muted("Online check"));
            match st.visits.last().map(|v| &v.probe) {
                Some(p @ ProbeState::Done(o)) => ui.label(RichText::new(o.label()).color(probe_color(p))),
                Some(ProbeState::Pending) => ui.label(RichText::new("checking …").color(WARN)),
                _ => ui.label(muted("no check since last AP change")),
            };
            ui.end_row();
        });

        ui.add_space(6.0);
        ui.label(muted("RSSI over the last 2 minutes").small());
        sparkline(ui, &st.rssi_history, 56.0);

        ui.add_space(6.0);
        ui.label(muted("Counters & passive performance").small());
        egui::Grid::new("stat_grid").num_columns(4).spacing([14.0, 3.0]).show(ui, |ui| {
            let s = &st.stats;
            let n = |v: Option<u64>| v.map(|x| x.to_string());
            for (i, (k, v)) in [
                ("Retries", n(s.retries)),
                ("Beacon loss", n(s.beacon_loss)),
                ("rx_errors", n(s.rx_errors)),
                ("tx_errors", n(s.tx_errors)),
                ("rx_dropped", n(s.rx_dropped)),
                ("tx_dropped", n(s.tx_dropped)),
            ]
            .into_iter()
            .enumerate()
            {
                ui.label(muted(k).small());
                ui.label(v.map(|x| RichText::new(x).monospace()).unwrap_or_else(na));
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
            let bps = |b: f64| format!("{:.2} Mbit/s", b / 1e6);
            ui.label(muted("Throughput Rx").small());
            ui.label(st.throughput_bps.map(|t| RichText::new(bps(t.0)).monospace()).unwrap_or_else(na));
            ui.label(muted("Throughput Tx").small());
            ui.label(st.throughput_bps.map(|t| RichText::new(bps(t.1)).monospace()).unwrap_or_else(na));
            ui.end_row();
            let ms = |v: Option<f32>| v.map(|x| RichText::new(format!("{x:.1} ms")).monospace()).unwrap_or_else(na);
            ui.label(muted("TCP-RTT").small());
            ui.label(ms(st.perf.tcp_rtt_ms));
            ui.label(muted("DNS latency").small());
            ui.label(ms(st.perf.dns_latency_ms));
            ui.end_row();
        });
    });
}

// ───────────────────────── 4/5 · AP tables ─────────────────────────

fn ap_table(ui: &mut Ui, id: &str, rows: &[&ApEntry], connected: Option<Bssid>, show_ssid: bool) {
    ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
        egui::Grid::new(id).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
            ui.label("");
            if show_ssid {
                ui.label(muted("SSID").small());
            }
            for h in ["BSSID", "Channel", "dBm", "Standard", "k · v · r"] {
                ui.label(muted(h).small());
            }
            ui.end_row();
            for a in rows {
                if connected == Some(a.bssid) {
                    dot(ui, PASSIVE);
                } else {
                    ui.label("");
                }
                if show_ssid {
                    ui.label(match &a.ssid {
                        Some(s) => RichText::new(s),
                        None => muted("(hidden)").italics(),
                    });
                }
                ui.label(RichText::new(a.bssid.to_string()).monospace());
                ui.label(format!("{} · {}", a.channel, a.band.label()));
                ui.label(RichText::new(a.rssi_dbm.to_string()).color(rssi_color(a.rssi_dbm)));
                ui.label(a.standard.label());
                ui.horizontal(|ui| {
                    let c = &a.caps;
                    cap_chip(ui, "k", c.k, c.k_neighbor_report.map(|b| if b { "Neighbor report: yes" } else { "Neighbor report: no" }));
                    cap_chip(ui, "v", c.v, c.v_wnm_sleep.map(|b| if b { "WNM sleep: yes" } else { "WNM sleep: no" }));
                    let over_ds = c.r_over_ds.map(|b| if b { "FT over-DS: yes" } else { "FT over-DS: no" });
                    cap_chip(ui, "r", c.r, over_ds);
                });
                ui.end_row();
            }
        });
    });
}

pub fn own_ssid_aps(ui: &mut Ui, st: &UiState) {
    card(ui, "Access points of the connected SSID", Some(Axis::Passive), |ui| {
        if let Some(e) = &st.scan_err {
            ui.label(RichText::new(e).color(WARN));
        }
        let ssid = st.connection.as_ref().map(|c| c.ssid.as_str());
        let mut rows: Vec<&ApEntry> = st.aps.iter().filter(|a| ssid.is_some() && a.ssid.as_deref() == ssid).collect();
        rows.sort_by_key(|a| std::cmp::Reverse(a.rssi_dbm));
        if rows.is_empty() {
            ui.label(muted("No entries (SSID unknown or scan results missing)"));
        } else {
            ap_table(ui, "ap_own", &rows, st.connection.as_ref().map(|c| c.bssid), false);
        }
    });
}

pub fn other_networks(ui: &mut Ui, st: &UiState) {
    card(ui, "Other detected Wi-Fi networks", Some(Axis::Passive), |ui| {
        let ssid = st.connection.as_ref().map(|c| c.ssid.as_str());
        let mut rows: Vec<&ApEntry> = st.aps.iter().filter(|a| ssid.is_none() || a.ssid.as_deref() != ssid).collect();
        rows.sort_by_key(|a| std::cmp::Reverse(a.rssi_dbm));
        if rows.is_empty() {
            ui.label(muted("No other networks visible"));
        } else {
            ap_table(ui, "ap_other", &rows, None, true);
        }
        ui.add_space(4.0);
        ui.label(muted("Passive: only the scan results already collected by the operating system are read.").small());
    });
}

// ───────────────────────── Findings & anomalies ─────────────────────────

pub fn findings(ui: &mut Ui, st: &UiState) {
    card(ui, "Roaming findings", Some(Axis::Passive), |ui| {
        let roams: Vec<&RoamingEvent> = st.visits.iter().rev().filter_map(|v| v.roam.as_ref()).take(8).collect();
        if roams.is_empty() {
            ui.label(muted("No roam observed yet."));
        }
        for r in roams {
            ui.horizontal_wrapped(|ui| {
                ui.label(muted(fmt_time(r.ts)).small());
                ui.label(RichText::new(format!("{} -> {}", r.from.short(), r.to.short())).monospace());
            });
            ui.label(RichText::new(&r.finding).small());
            ui.add_space(3.0);
        }
        if !st.anomalies.is_empty() {
            ui.separator();
            ui.label(RichText::new("Anomalies (vs. 5-minute baseline)").color(WARN).strong());
            for a in st.anomalies.iter().rev().take(6) {
                ui.label(RichText::new(format!("{}  {}", fmt_time(a.ts), a.text)).small().color(WARN));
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
        egui::Grid::new("details_grid").num_columns(2).spacing([14.0, 4.0]).show(ui, |ui| {
            kv(ui, "MAC", RichText::new(&d.mac).monospace());
            kv_opt(ui, "IPv6", ips(&d.ipv6.iter().map(|a| IpAddr::V6(*a)).collect::<Vec<_>>()));
            kv_opt(ui, "Subnet mask", d.subnet_mask.map(|m| m.to_string()));
            kv_opt(ui, "DHCP", d.dhcp_enabled.map(|b| if b { "enabled".to_string() } else { "static".into() }));
            kv_opt(ui, "DHCP server", d.dhcp_server.map(|s| s.to_string()));
            kv_opt(ui, "Lease obtained", time_opt(d.lease_obtained));
            kv_opt(ui, "Lease expires", time_opt(d.lease_expires));
            kv_opt(ui, "Gateway(s)", ips(&d.gateways));
            kv_opt(ui, "DNS", ips(&d.dns));
            kv(ui, "Proxy", configured(&d.proxy));
            kv_tip(ui, "WPAD", WPAD_TIP, configured(&d.wpad));
        });
    });
}

// ───────────────────────── Active check (separate axis) ─────────────────────────

pub fn active_probe(ui: &mut Ui, st: &UiState, settings: &SharedSettings, url_edit: &mut String) {
    card(ui, "Online check (HTTP)", Some(Axis::Active), |ui| {
        let mut s = settings.lock().unwrap_or_else(|e| e.into_inner());
        ui.checkbox(&mut s.probe_enabled, "Check automatically after every AP change");
        ui.horizontal(|ui| {
            ui.label(muted("URL"));
            if ui.add(egui::TextEdit::singleline(url_edit).desired_width(f32::INFINITY)).changed() {
                s.probe_url = url_edit.clone();
            }
        });
        if ui.button("Check now").clicked() {
            s.probe_now = true;
        }
        drop(s);

        ui.add_space(4.0);
        ui.label(muted("Recent checks").small());
        if st.probes.is_empty() {
            ui.label(muted("none yet"));
        }
        for p in st.probes.iter().rev().take(8) {
            ui.horizontal(|ui| {
                let color = probe_color(&p.state);
                dot(ui, color);
                ui.label(muted(fmt_time(p.ts)).small());
                ui.label(RichText::new(p.bssid.short()).monospace().small());
                ui.label(muted(if p.trigger == ProbeTrigger::PostRoam { "after roam" } else { "manual" }).small());
                match &p.state {
                    ProbeState::Done(o) => ui.label(RichText::new(o.label()).small().color(color)),
                    _ => ui.label(RichText::new("checking …").small().color(WARN)),
                };
            });
        }
        ui.add_space(4.0);
        ui.label(muted("Active results never go into the passive CSV files (separate file active_probes_*.csv).").small());
    });
}

// ───────────────────────── 6 · Log & recording ─────────────────────────

pub fn log(ui: &mut Ui, st: &UiState, height: f32) {
    ScrollArea::vertical().id_salt("log").max_height(height).stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
        for l in &st.log {
            let color = match l.level {
                LogLevel::Info => TEXT,
                LogLevel::Warn => WARN,
                LogLevel::Error => BAD,
            };
            ui.label(RichText::new(format!("{}  {}", fmt_time(l.ts), l.text)).monospace().small().color(color));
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
            ui.label(muted(f.display().to_string()).small());
        }
    } else {
        ui.label(muted("Recording off").small());
    }
    if let Some(e) = &st.csv_error {
        ui.label(RichText::new(format!("CSV error: {e}")).color(BAD).small());
    }
}
