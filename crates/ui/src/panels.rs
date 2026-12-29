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
use wifi_wabbit_core::channel_plan;
use wifi_wabbit_core::correlator::RoamingEvent;
use wifi_wabbit_core::dns_probe::DnsReply;
use wifi_wabbit_core::models::*;
use wifi_wabbit_core::monitor::*;
use wifi_wabbit_core::tcp_helper::TcpHelperStatus;

use crate::graphs::{
    FAULT_TIP, RATE_TIP, TCP_GRAPH_TIP, fault_graph, fault_summary, rate_graph, rate_summary,
    rssi_summary, section, tcp_graph, tcp_summary,
};
use crate::theme::*;

pub type SharedSettings = Arc<Mutex<Settings>>;

/// Card width from which the AP table is drawn as a table.
const AP_TABLE_MIN: f32 = 540.0;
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
        ScrollArea::horizontal()
            .id_salt("timeline")
            .stick_to_right(true)
            .show(ui, |ui| {
                // egui wraps the content of a scroll area at the edge of its viewport; a card past
                // that edge (the newest one, once the timeline has scrolled) would get one character
                // per line. A time axis scrolls instead of wrapping.
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                ui.horizontal(|ui| {
                    let last = st.visits.len() - 1;
                    for (i, v) in st.visits.iter().enumerate() {
                        if i > 0 {
                            ui.label(muted("->"));
                        }
                        let color = probe_color(&v.probe);
                        let stroke = if i == last {
                            Stroke::new(2.0, PASSIVE)
                        } else {
                            Stroke::new(1.0, color)
                        };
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
                                            ProbeState::Pending => {
                                                RichText::new("checking …").color(WARN)
                                            }
                                            ProbeState::Done(o) => {
                                                RichText::new(o.short()).color(color)
                                            }
                                        });
                                    });
                                    if let Some(r) = &v.roam {
                                        let mut t = r
                                            .duration_ms
                                            .map(|d| format!("Roam {d} ms"))
                                            .unwrap_or_else(|| "Roam".into());
                                        let (ft_text, tip) = roam_ft_text(r.ft, r.inferred_ft);
                                        t.push_str(ft_text);
                                        tip_ui(ui.label(muted(t).small()), tip);
                                    }
                                });
                            });
                    }
                });
            });
    });
}

/// What the roam timeline says about Fast Transition, and the tooltip that explains it.
/// Proven by the association exchange (`ft`) wins; without it the roam duration allows an
/// inference, marked with `~`. Neither: nothing.
fn roam_ft_text(ft: Option<bool>, inferred: Option<bool>) -> (&'static str, &'static str) {
    const SEEN: &str = "Read from the association itself: a Fast Transition element with a MIC \
                        (FT) or none (no FT).";
    const GUESS: &str = "~ = inferred from the roam duration, not a measurement";
    match (ft, inferred) {
        (Some(true), _) => (" · FT", SEEN),
        (Some(false), _) => (" · no FT", SEEN),
        (None, Some(true)) => (" · ~FT", GUESS),
        (None, Some(false)) => (" · ~full handshake", GUESS),
        (None, None) => ("", GUESS),
    }
}

// ───────────────────────── 3 · Current connection ─────────────────────────

const TRY_AGAIN_TIP: &str = "Asks the system once more for what it refused: the Wi-Fi name, the access point and \
the list of networks. Windows may show its location notice again. It helps after location access was switched \
on (Settings → Privacy & security → Location, or by your administrator); the program does not ask on its own, \
because every request makes Windows show that notice.";

/// What the platform hides (Windows 11 without location access) and the button that asks again.
fn hidden_note(ui: &mut Ui, why: &str, settings: &SharedSettings) {
    ui.add(egui::Label::new(RichText::new(why).color(WARN).small()).wrap());
    let r = ui.button("Try again");
    if tip_ui(r, TRY_AGAIN_TIP).clicked() {
        settings.lock().unwrap_or_else(|e| e.into_inner()).try_again = true;
    }
    ui.add_space(6.0);
}

pub fn connection(ui: &mut Ui, st: &UiState, settings: &SharedSettings) {
    // The question before Windows' prompt (open only after "Enable TCP statistics …").
    crate::tcp_helper_ui::dialog(ui.ctx(), &st.tcp_helper, settings);
    card(ui, "Current connection", Some(Axis::Passive), |ui| {
        if let Some(why) = &st.hidden {
            hidden_note(ui, why, settings);
        }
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
        let channel_tip = connection_channel_tip(st, c);
        let bands = ssid_bands(st, c);
        let band_tips: Vec<String> = bands.iter().map(|(b, _)| band_tip(st, c, *b)).collect();
        kv_table(
            ui,
            "conn_grid",
            vec![
                if c.bssid.is_unknown() {
                    // the platform does not name the network or the access point
                    Row::text("SSID", muted("unknown")).tip(SSID_TIP)
                } else {
                    Row::text("SSID", RichText::new(&c.ssid).strong()).tip(SSID_TIP)
                },
                if c.bssid.is_unknown() {
                    Row::text("BSSID", muted("unknown")).tip(BSSID_TIP)
                } else {
                    Row::text("BSSID", mono(c.bssid.to_string())).tip(BSSID_TIP)
                },
                Row::new("Channel / band", |ui| {
                    let r = ui.add(
                        egui::Label::new(RichText::new(format!(
                            "{} · {} ({} MHz)",
                            c.channel,
                            c.band.label(),
                            c.freq_mhz
                        )))
                        .wrap(),
                    );
                    tip_text(ui, r, MUTED, &channel_tip);
                    // The bands this network is offered on right now – where a roam could lead.
                    ui.horizontal_wrapped(|ui| {
                        ui.label(muted("network seen on").small());
                        for ((b, n), tip) in bands.iter().zip(&band_tips) {
                            let t = RichText::new(format!("{} ×{n}", b.label())).small();
                            let here = *b == c.band;
                            // One piece: a wrapping row moves the whole entry, never half of it.
                            let r = ui.add(
                                egui::Label::new(if here { t.strong().color(PASSIVE) } else { t })
                                    .wrap_mode(egui::TextWrapMode::Extend),
                            );
                            tip_text(ui, r, if here { PASSIVE } else { MUTED }, tip);
                        }
                    });
                })
                .tip(CHANNEL_TIP),
                Row::text(
                    "Wi-Fi standard",
                    if c.bssid.is_unknown() {
                        muted("unknown")
                    } else {
                        RichText::new(standard_text(c.standard, c.link_width_mhz))
                    },
                )
                .tip(STANDARD_TIP),
                Row::opt(
                    "Security",
                    security_text(
                        st.association
                            .as_ref()
                            .filter(|a| a.bssid == c.bssid)
                            .map(|a| &a.facts),
                        connected_ap(st, c),
                    ),
                )
                .tip(SECURITY_TIP),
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
        section(
            ui,
            "signal",
            "Signal (RSSI)",
            RSSI_TIP,
            true,
            &rssi_summary(&st.rssi_history),
            |ui| rssi_graph(ui, &st.rssi_history, 124.0),
        );

        ui.add_space(8.0);
        section(
            ui,
            "rate",
            "Data rate",
            RATE_TIP,
            false,
            &rate_summary(&st.rate_history),
            |ui| rate_graph(ui, &st.rate_history, st.stats.rx_bytes.is_some(), 110.0),
        );

        // None of these counters (Android): the graph says so instead of waiting for samples.
        let no_fault_counters = st.stats.retries.is_none()
            && st.stats.beacon_loss.is_none()
            && st.stats.rx_errors.is_none()
            && st.stats.rx_dropped.is_none();
        ui.add_space(8.0);
        section(
            ui,
            "faults",
            "Errors",
            FAULT_TIP,
            false,
            &fault_summary(&st.fault_history),
            |ui| {
                fault_graph(
                    ui,
                    &st.fault_history,
                    no_fault_counters
                        .then_some("not measurable: no retry or error counters on this platform"),
                    110.0,
                )
            },
        );

        // `tcp_active` is `None` where the platform cannot measure TCP at all (Android; Windows
        // without administrator rights): the note says why. `Some(0)` = nothing is active.
        let tcp_measurable = st.perf.tcp_active.is_some();
        ui.add_space(8.0);
        section(
            ui,
            "tcp",
            "TCP",
            TCP_GRAPH_TIP,
            false,
            &tcp_summary(&st.tcp_history, tcp_measurable),
            |ui| {
                let why = match (&st.perf.tcp_note, tcp_measurable) {
                    (Some(note), false) => Some(note.as_str()),
                    (None, false) => Some("not measurable on this platform"),
                    (_, true) => Some("no TCP traffic in this window"),
                };
                tcp_graph(ui, &st.tcp_history, why, 110.0)
            },
        );

        ui.add_space(8.0);
        ui.label(muted("Counters & passive performance"));
        ui.add_space(2.0);
        counters(ui, st);
        if st.tcp_helper != TcpHelperStatus::NotNeeded {
            ui.add_space(4.0);
            crate::tcp_helper_ui::controls(ui, &st.tcp_helper, settings);
        }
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
Network seen on: the bands in which access points of this network were in the latest scan, \
with their number (the band you are on is highlighted). It shows where a roam could lead.\n\n\
Hover the channel for the width of this AP and the channels available; hover a band entry for the access points seen there \
and for what your adapter can use in that band.";

const STANDARD_TIP: &str = "The Wi-Fi generation of the current link as the OS reports it: \
a/b/g = legacy, n = Wi-Fi 4, ac = Wi-Fi 5, ax = Wi-Fi 6 / 6E, be = Wi-Fi 7. \
Usually the best generation AP and adapter both support.\n\
Behind it: the channel width of the link, as the driver reports it for the rates in use. \
It can be narrower than the channel the AP announces (hover the channel), e.g. when the signal is weak. \
Not shown where the OS does not report it (Windows, Android).";

const SECURITY_TIP: &str = "Key management suite, pairwise cipher and protected management frames \
(PMF) of the current association – IEEE names (PSK, SAE, 802.1X, OWE, FT-PSK … / CCMP-128, GCMP-256 …).\n\
What the platform does not tell is taken from the AP's beacon and marked: \"AP offers …\" is the list \
of suites the AP accepts and \"AP: PMF …\" its policy – not what this association uses.\n\
Linux with mac80211 and wpa_supplicant (the usual case) shows the suite only for a Fast Transition; \
PMF comes from the kernel. Windows and Android name the family only (an FT variant shows as the plain \
suite) and do not report PMF; Android gives no cipher.";

/// The Security row. What the association negotiated (`facts`) wins; the rest comes from what the
/// AP's beacon offers, marked as such. `None` = nothing known.
fn security_text(facts: Option<&AssocFacts>, ap: Option<&ApEntry>) -> Option<String> {
    let facts = facts.cloned().unwrap_or_default();
    let rsn = ap.and_then(|a| a.radio.rsn.as_ref());
    // the beacon was read (k and v come from it) and has no RSN element
    let no_rsn = ap.is_some_and(|a| a.caps.k != Feature::NotMeasurable) && rsn.is_none();
    let mut parts: Vec<String> = Vec::new();

    match facts.akm.as_deref() {
        Some("none") => parts.push("open".into()),
        Some(a) => parts.push(a.to_string()),
        None => match rsn {
            Some(r) if !r.akms.is_empty() => {
                parts.push(format!("AP offers {}", r.akms.join(" + ")))
            }
            _ if no_rsn => parts.push("AP: no RSN element".into()),
            _ => {}
        },
    }
    if let Some(c) = facts.cipher.as_deref().filter(|c| *c != "none") {
        parts.push(c.to_string());
    }
    match (facts.pmf, rsn) {
        (Some(true), _) => parts.push("PMF".into()),
        (Some(false), _) => parts.push("no PMF".into()),
        (None, Some(r)) => parts.push(
            match (r.mfpr, r.mfpc) {
                (true, _) => "AP: PMF required",
                (false, true) => "AP: PMF optional",
                _ => "AP: no PMF",
            }
            .into(),
        ),
        (None, None) => {}
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// `Wi-Fi 6` or, where the platform reports the width of the link, `Wi-Fi 6 · 80 MHz`.
fn standard_text(standard: WifiStandard, width_mhz: Option<u16>) -> String {
    match width_mhz {
        Some(w) => format!("{} · {w} MHz", standard.label()),
        None => standard.label().to_string(),
    }
}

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

/// An AP of the connected network that was in the latest scan (see [`KnownAp::present`]).
fn in_connected_network(k: &KnownAp, c: &ConnectionInfo) -> bool {
    k.present() && k.ap.ssid.as_deref().unwrap_or("") == c.ssid
}

/// Bands the connected network is offered on right now (APs of the latest scan, the connected
/// one always counts), with the number of APs per band.
fn ssid_bands(st: &UiState, c: &ConnectionInfo) -> Vec<(Band, usize)> {
    let mut n = [0usize; 3];
    let idx = |b: Band| match b {
        Band::Ghz2_4 => 0,
        Band::Ghz5 => 1,
        Band::Ghz6 => 2,
    };
    let mut connected_seen = false;
    for k in st.known_aps.iter().filter(|k| in_connected_network(k, c)) {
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

const K_TIP: &str = "802.11k – Radio Resource Management. The AP can give a client a list of neighbouring \
access points and ask it to measure other APs. The client then knows where to look instead of scanning every \
channel: roams are faster and better chosen.";

const V_TIP: &str = "802.11v – BSS Transition Management. The AP can advise or ask a client to move to another \
access point (weak signal, overloaded AP) and name candidates. This is how roaming gets steered; it helps \
clients that cling to a poor AP.";

const R_TIP: &str = "802.11r – Fast BSS Transition. The keys for the next AP are prepared while the client is still \
connected to the current one, so a roam takes a few milliseconds instead of a new full login. It matters for \
calls and enterprise (802.1X) networks.";

const KVR_HEAD_TIP: &str = "Roaming helpers the AP announces in its beacon: k = neighbour lists, v = steering by the AP, \
r = fast key handover (hover a chip for details).\n\
Green check: offered. Red cross: the beacon was read and does not offer it. Blue ?: unknown (the beacon could \
not be read here, e.g. Android before 11).\n\
This is the AP's side; the client has to support it too.";

const CHANNEL_HEAD_TIP: &str = "Primary channel and band. Hover a channel for the width the AP uses and for the channels \
its area allows.";

fn cap_chips(ui: &mut Ui, a: &ApEntry) {
    let c = &a.caps;
    let yn = |b: bool| if b { "yes" } else { "no" };
    let k = c
        .k_neighbor_report
        .zip(c.k_beacon_report)
        .map(|(n, b)| format!("Neighbor report: {} · Beacon report: {}", yn(n), yn(b)));
    let v = c.v_bss_transition.map(|t| {
        let sleep = c
            .v_wnm_sleep
            .map(|s| format!(" · WNM sleep: {}", yn(s)))
            .unwrap_or_default();
        format!("BSS transition: {}{sleep}", yn(t))
    });
    let r = match (c.r_over_ds, c.mdid) {
        (Some(ds), Some(id)) => {
            let mut t = format!("Over the DS: {} · Mobility domain: {id:#06x}", yn(ds));
            if c.r == Feature::NotSupported {
                t.push_str("\nThe mobility domain is announced, but the security settings offer no fast-transition key management.");
            }
            Some(t)
        }
        _ => None,
    };
    cap_chip(ui, "k", c.k, K_TIP, k.as_deref());
    cap_chip(ui, "v", c.v, V_TIP, v.as_deref());
    cap_chip(ui, "r", c.r, R_TIP, r.as_deref());
}

// ───────────────────────── Channel tooltips ─────────────────────────

fn fmt_run(a: u16, b: u16) -> String {
    if a == b {
        a.to_string()
    } else {
        format!("{a}–{b}")
    }
}

/// `36–48 · 52–64 DFS · 100–140 DFS` – channels in runs, DFS channels marked.
fn fmt_channels(band: Band, chs: &[u16]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut seg: Vec<u16> = Vec::new();
    let mut seg_dfs = false;
    let mut flush = |seg: &mut Vec<u16>, dfs: bool| {
        for (a, b) in channel_plan::runs(band, seg) {
            let mark = if dfs { " DFS" } else { "" };
            parts.push(format!("{}{mark}", fmt_run(a, b)));
        }
        seg.clear();
    };
    for &c in chs {
        let d = channel_plan::is_dfs(band, c);
        if !seg.is_empty() && d != seg_dfs {
            flush(&mut seg, seg_dfs);
        }
        seg_dfs = d;
        seg.push(c);
    }
    flush(&mut seg, seg_dfs);
    parts.join(" · ")
}

/// Everything a beacon tells about the channel of an AP and the area it is in; the
/// first line names the channel.
fn ap_channel_text(a: &ApEntry) -> String {
    ap_channel_tip(a, None)
}

/// [`ap_channel_text`] with a notice about the adapter right under the first line.
fn ap_channel_tip(a: &ApEntry, notice: Option<&str>) -> String {
    use channel_plan::{Source, allowed, blocks, is_dfs, overlap_2g};
    let mut t = format!(
        "Channel {} · {} ({} MHz)",
        a.channel,
        a.band.label(),
        a.freq_mhz
    );
    if let Some(n) = notice {
        t.push('\n');
        t.push_str(n);
    }
    match &a.radio.span {
        Some(s) if s.width_mhz > 20 => t.push_str(&format!(
            "\nWidth: {} MHz – occupies channels {} (centre {} MHz). A wide channel uses several neighbouring channels at once.",
            s.width_mhz,
            fmt_run(s.first, s.last),
            s.center_mhz
        )),
        Some(_) => t.push_str("\nWidth: 20 MHz – this channel only."),
        None => t.push_str("\nWidth: not known (no beacon data for this AP)."),
    }
    if is_dfs(a.band, a.channel) {
        t.push_str("\nDFS channel: shares the spectrum with radar. The AP must check for radar and leave the channel when it shows up; that can briefly drop clients.");
    }
    if a.band == Band::Ghz2_4 {
        let (lo, hi) = overlap_2g(a.channel);
        t.push_str(&format!(
            "\nOverlaps channels {lo}–{hi}. Only 1, 6 and 11 do not overlap each other."
        ));
    }
    let country = a.radio.country.as_ref();
    let (chs, src) = allowed(a.band, country);
    let env = match country.map(|c| c.environment) {
        Some('I') => ", indoor use",
        Some('O') => ", outdoor use",
        _ => "",
    };
    let head = match (src, country) {
        (Source::Announced, Some(c)) => {
            format!(
                "{} channels this AP announces for {}{env}",
                a.band.label(),
                c.code
            )
        }
        (Source::CountryRule, Some(c)) => format!(
            "{} channels for {} (this app's rule: {})",
            a.band.label(),
            c.code,
            if chs.last() == Some(&93) {
                "the lower 6 GHz band only"
            } else {
                "the whole 6 GHz band"
            }
        ),
        _ => format!(
            "{} channels (generic plan – {})",
            a.band.label(),
            if country.is_some() {
                "the area is not known to this app for this band, so your own region may allow fewer"
            } else {
                "the AP announces no country, so your own region may allow fewer"
            }
        ),
    };
    t.push_str(&format!("\n\n{head}:\n{}", fmt_channels(a.band, &chs)));
    if let Some(s) = a.radio.span.filter(|s| s.width_mhz > 20) {
        let b = blocks(a.band, s.width_mhz, &chs);
        if !b.is_empty() {
            let list: Vec<String> = b.iter().map(|&(x, y)| fmt_run(x, y)).collect();
            t.push_str(&format!(
                "\n\nPossible {} MHz blocks there:\n{}",
                s.width_mhz,
                list.join(" · ")
            ));
        }
    }
    t
}

/// ` (regulatory domain DE)` – empty when the system did not say.
fn domain_note(ac: &AdapterChannels) -> String {
    match ac.regdomain.as_deref() {
        Some("00") => " (regulatory domain 00 = world, the most restrictive)".to_string(),
        Some("99") => " (regulatory domain 99 = set by the driver)".to_string(),
        Some(c) => format!(" (regulatory domain {c})"),
        None => String::new(),
    }
}

/// Why the adapter cannot use this AP – only when the platform says so: no channel of its
/// band in the adapter's list (Linux) or switched off there, or a band the device reports as
/// unsupported (Android). `None` = it can, or the platform does not say.
fn adapter_blocks(details: Option<&NetworkDetails>, a: &ApEntry) -> Option<String> {
    let d = details?;
    if let Some(ac) = &d.adapter_channels {
        if !ac
            .channels
            .iter()
            .any(|c| Band::from_freq_mhz(c.freq_mhz) == a.band)
        {
            return Some(format!(
                "Your adapter{} lists no {} channel: it cannot use this AP.",
                domain_note(ac),
                a.band.label()
            ));
        }
        if ac
            .channels
            .iter()
            .any(|c| c.freq_mhz == a.freq_mhz && c.disabled)
        {
            return Some(format!(
                "Channel {} is switched off for your adapter{}: it cannot use this AP.",
                a.channel,
                domain_note(ac)
            ));
        }
        return None;
    }
    d.adapter_bands
        .iter()
        .any(|&(b, ok)| b == a.band && !ok)
        .then(|| {
            format!(
                "Your device reports that it does not support {}: it cannot use this AP.",
                a.band.label()
            )
        })
}

/// What the adapter may use in one band under its regulatory domain (Linux): usable
/// channels with DFS / indoor / listen-only marks, how many are switched off, and the
/// legend of the marks that appear. A band the adapter lists nothing for is a band it
/// does not offer.
fn adapter_band_text(ac: &AdapterChannels, band: Band) -> String {
    let domain = domain_note(ac);
    let in_band: Vec<&AdapterChannel> = ac
        .channels
        .iter()
        .filter(|c| Band::from_freq_mhz(c.freq_mhz) == band)
        .collect();
    if in_band.is_empty() {
        return format!(
            "Your adapter{domain} lists no {} channel: it does not offer this band.",
            band.label()
        );
    }
    let off = in_band.iter().filter(|c| c.disabled).count();
    let usable: Vec<&AdapterChannel> = in_band.into_iter().filter(|c| !c.disabled).collect();
    let (mut dfs, mut indoor, mut listen) = (false, false, false);
    // Neighbouring channels with the same restrictions form one entry.
    let key = |c: &AdapterChannel| (c.radar, c.indoor_only, c.no_ir);
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0;
    while i < usable.len() {
        let mut j = i;
        while j < usable.len() && key(usable[j]) == key(usable[i]) {
            j += 1;
        }
        let chs: Vec<u16> = usable[i..j]
            .iter()
            .map(|c| band.channel_of(c.freq_mhz))
            .collect();
        let (radar, ind, no_ir) = key(usable[i]);
        let mut marks: Vec<&str> = Vec::new();
        if radar {
            marks.push("DFS");
            dfs = true;
        }
        if ind {
            marks.push("indoor");
            indoor = true;
        }
        if no_ir {
            marks.push("listen only");
            listen = true;
        }
        let m = if marks.is_empty() {
            String::new()
        } else {
            format!(" {}", marks.join(", "))
        };
        for (a, b) in channel_plan::runs(band, &chs) {
            parts.push(format!("{}{m}", fmt_run(a, b)));
        }
        i = j;
    }
    let list = if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join(" · ")
    };
    let off_note = if off > 0 {
        format!(" ({off} switched off)")
    } else {
        String::new()
    };
    let mut t = format!(
        "Your adapter may use{domain} in {}:\n{list}{off_note}",
        band.label()
    );
    let mut legend: Vec<&str> = Vec::new();
    if dfs {
        legend.push("DFS = radar detection applies");
    }
    if indoor {
        legend.push("indoor = indoor use only");
    }
    if listen {
        legend.push("listen only = the adapter may not transmit first (no active scan, no AP)");
    }
    if !legend.is_empty() {
        t.push_str(&format!("\n{}.", legend.join("; ")));
    }
    t
}

/// The adapter's part of a tooltip for `band`: the list on Linux, a remark elsewhere.
fn adapter_part(st: &UiState, band: Band, remark: bool) -> Option<String> {
    let d = st.details.as_ref();
    if let Some(ac) = d.and_then(|d| d.adapter_channels.as_ref()) {
        return Some(adapter_band_text(ac, band));
    }
    // No channel list: perhaps the platform still says whether it supports the band.
    let verdict = d
        .and_then(|d| d.adapter_bands.iter().find(|(b, _)| *b == band))
        .map(|&(_, ok)| {
            format!(
                "Your device reports that it {} {}.",
                if ok { "supports" } else { "does not support" },
                band.label()
            )
        });
    match (verdict, remark) {
        (Some(v), true) => Some(format!(
            "{v} Its own channel list is not measurable on this platform (Linux only)."
        )),
        (Some(v), false) => Some(v),
        (None, true) => Some(
            "Your adapter's own channel list is not measurable on this platform (Linux only)."
                .to_string(),
        ),
        (None, false) => None,
    }
}

/// The connected AP's entry from the last scans, if there is one.
fn connected_ap<'a>(st: &'a UiState, c: &ConnectionInfo) -> Option<&'a ApEntry> {
    st.aps.iter().find(|a| a.bssid == c.bssid).or_else(|| {
        st.known_aps
            .iter()
            .map(|k| &k.ap)
            .find(|a| a.bssid == c.bssid)
    })
}

/// What is known of the connected AP when no scan lists it: the connection's own values; the
/// capabilities stay unknown.
fn synth_ap(c: &ConnectionInfo) -> ApEntry {
    ApEntry {
        bssid: c.bssid,
        ssid: Some(c.ssid.clone()),
        rssi_dbm: c.rssi_dbm,
        channel: c.channel,
        freq_mhz: c.freq_mhz,
        band: c.band,
        standard: c.standard,
        caps: NetworkCapabilities::default(),
        radio: RadioInfo::default(),
        seen_ms_ago: None,
    }
}

/// Tooltip of the connected channel: this AP's width and area, and what the adapter may
/// use in this band. Variable, so it hangs on the value, not on the key.
fn connection_channel_tip(st: &UiState, c: &ConnectionInfo) -> String {
    let mut t = match connected_ap(st, c) {
        Some(a) => ap_channel_text(a),
        // Not in a scan yet: nothing is known about the beacon.
        None => ap_channel_text(&synth_ap(c)),
    };
    if let Some(p) = adapter_part(st, c.band, true) {
        t.push_str("\n\n");
        t.push_str(&p);
    }
    t
}

/// One AP of the connected network in a band, for the band tooltip.
struct BandAp {
    bssid: Bssid,
    channel: u16,
    width_mhz: Option<u16>,
    rssi_dbm: i16,
    connected: bool,
}

/// The APs of the connected network in `band` that were in the latest scan (the connected one
/// always counts) – the same set `ssid_bands` counts.
fn ssid_aps_in_band(st: &UiState, c: &ConnectionInfo, band: Band) -> Vec<BandAp> {
    let mut v: Vec<BandAp> = st
        .known_aps
        .iter()
        .filter(|k| in_connected_network(k, c) && k.ap.band == band)
        .map(|k| BandAp {
            bssid: k.ap.bssid,
            channel: k.ap.channel,
            width_mhz: k.ap.radio.span.map(|s| s.width_mhz),
            rssi_dbm: k.ap.rssi_dbm,
            connected: k.ap.bssid == c.bssid,
        })
        .collect();
    if c.band == band && !v.iter().any(|a| a.connected) {
        v.push(BandAp {
            bssid: c.bssid,
            channel: c.channel,
            width_mhz: connected_ap(st, c).and_then(|a| a.radio.span.map(|s| s.width_mhz)),
            rssi_dbm: c.rssi_dbm,
            connected: true,
        });
    }
    v.sort_by_key(|a| std::cmp::Reverse(a.rssi_dbm));
    v
}

/// Tooltip of one band entry of "network seen on": the APs there and what the adapter
/// may use in that band.
fn band_tip(st: &UiState, c: &ConnectionInfo, band: Band) -> String {
    let aps = ssid_aps_in_band(st, c, band);
    let n = aps.len();
    let mut t = format!(
        "{}: {n} access point{} of this network in the latest scan",
        band.label(),
        if n == 1 { "" } else { "s" }
    );
    for a in &aps {
        let width = a
            .width_mhz
            .map_or("width unknown".to_string(), |w| format!("{w} MHz"));
        t.push_str(&format!(
            "\nch {} · {width} · {} dBm · {}{}",
            a.channel,
            a.rssi_dbm,
            a.bssid.short(),
            if a.connected { " (connected)" } else { "" }
        ));
    }
    if let Some(p) = adapter_part(st, band, false) {
        t.push_str("\n\n");
        t.push_str(&p);
    }
    t
}

/// `5 sec`, `4 min 5 sec`, `3 hrs 4 min 5 sec`, `1 d 0 hrs 5 min 3 sec`: the outer units appear
/// once they are non-zero and then stay, down to the seconds.
fn fmt_scan_age(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    let (d, h, m, sec) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60, s % 60);
    if d > 0 {
        format!("{d} d {h} hrs {m} min {sec} sec")
    } else if h > 0 {
        format!("{h} hrs {m} min {sec} sec")
    } else if m > 0 {
        format!("{m} min {sec} sec")
    } else {
        format!("{sec} sec")
    }
}

/// "12 s", "2 min 3 s": how long a button is greyed out, rounded up to whole seconds.
fn fmt_wait(ms: i64) -> String {
    let s = (ms.max(0) + 999) / 1000;
    if s >= 60 {
        format!("{} min {} s", s / 60, s % 60)
    } else {
        format!("{s} s")
    }
}

/// In how many ms the number of [`fmt_wait`] changes (the wait itself ends at 0).
fn next_second_in(ms: i64) -> u64 {
    // a few ms past the boundary, so the frame sees the new number
    u64::try_from((ms.max(1) - 1) % 1000 + 1).unwrap_or(1000) + 5
}

/// The scan timer turns orange after this long without a scan.
const SCAN_OLD_MS: i64 = 60_000;

const SCAN_TIMER_TIP: &str = "Time since the operating system last scanned for networks. \
Orange: it has been a while.\n\n\
Passive: the program starts no scans of its own, it reads what the OS has collected – a scan only \
when you press \"Scan now!\". Access points the latest scan did not contain are greyed out and forgotten after a while \
(sooner for other networks than for yours).";

const SCAN_NOW_TIP: &str = "Asks the system for a scan now. Active: the adapter leaves its channel to listen on \
the others for a moment, which can disturb a connection that is being watched – the list is otherwise only \
what the system has collected on its own. The result takes a few seconds; the timer next to the heading then \
starts over.\n\
A recording marks the request (kind scan_request in the events file).\n\
Linux: needs CAP_NET_ADMIN, or NetworkManager (nmcli) to do it for you; NetworkManager takes a rescan only \
about 10 s after its last scan. Windows: WlanScan. Android: the system allows an app 4 scans in 2 minutes.\n\
After a press the button is greyed out for as long as the system makes the next scan wait, and 3 s longer; \
the tooltip counts it down.";

/// How long the card shows what came of a press on "Scan now!": the note that it was taken
/// (the timer shows the result), the reason when it was not.
const SCAN_NOTE_OK_MS: i64 = 10_000;
const SCAN_NOTE_ERR_MS: i64 = 20_000;

/// One AP row; `absent`: it was not in the latest scan (greyed).
struct ApRow<'a> {
    ap: &'a ApEntry,
    absent: bool,
}

/// Wide: a table. Narrow: one compact two-line entry per AP – same information.
fn ap_table(
    ui: &mut Ui,
    id: &str,
    rows: &[ApRow],
    connected: Option<Bssid>,
    details: Option<&NetworkDetails>,
) {
    let tone = |absent: bool, c: egui::Color32| if absent { MUTED } else { c };
    if ui.available_width() >= AP_TABLE_MIN {
        ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
            egui::Grid::new(id)
                .striped(true)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    ui.label("");
                    for h in ["BSSID", "Channel", "dBm", "Standard", "k · v · r"] {
                        let r = ui.label(RichText::new(h).strong().color(MUTED));
                        match h {
                            "Channel" => tip_text(ui, r, MUTED, CHANNEL_HEAD_TIP),
                            "k · v · r" => tip_text(ui, r, MUTED, KVR_HEAD_TIP),
                            _ => r,
                        };
                    }
                    ui.end_row();
                    for ApRow { ap: a, absent } in rows {
                        if connected == Some(a.bssid) {
                            dot(ui, PASSIVE);
                        } else {
                            ui.label("");
                        }
                        ui.label(mono(a.bssid.to_string()).color(tone(*absent, TEXT)));
                        let r = ui.label(
                            RichText::new(format!("{} · {}", a.channel, a.band.label()))
                                .color(tone(*absent, TEXT)),
                        );
                        let tip = ap_channel_tip(a, adapter_blocks(details, a).as_deref());
                        tip_text(ui, r, MUTED, &tip);
                        ui.label(
                            RichText::new(a.rssi_dbm.to_string())
                                .color(tone(*absent, rssi_color(a.rssi_dbm)))
                                .strong(),
                        );
                        ui.label(RichText::new(a.standard.label()).color(tone(*absent, TEXT)));
                        ui.horizontal(|ui| cap_chips(ui, a));
                        ui.end_row();
                    }
                });
        });
    } else {
        for (i, ApRow { ap: a, absent }) in rows.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            ui.horizontal(|ui| {
                if connected == Some(a.bssid) {
                    dot(ui, PASSIVE);
                }
                ui.label(
                    mono(a.bssid.to_string())
                        .strong()
                        .color(tone(*absent, TEXT)),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{} dBm", a.rssi_dbm))
                            .color(tone(*absent, rssi_color(a.rssi_dbm)))
                            .strong(),
                    );
                });
            });
            ui.horizontal_wrapped(|ui| {
                let r = ui.add(
                    egui::Label::new(muted(format!(
                        "ch {} · {} · {}",
                        a.channel,
                        a.band.label(),
                        a.standard.label()
                    )))
                    .wrap_mode(egui::TextWrapMode::Extend),
                );
                let tip = ap_channel_tip(a, adapter_blocks(details, a).as_deref());
                tip_text(ui, r, MUTED, &tip);
                ui.label(muted("·"));
                cap_chips(ui, a);
            });
        }
    }
}

/// One network of the "Wi-Fi networks in range" card: its name and its APs.
struct Network<'a> {
    /// `None`: hidden.
    ssid: Option<&'a str>,
    aps: Vec<ApRow<'a>>,
    /// The network we are connected to.
    connected: bool,
}

/// The remembered APs grouped by network, in display order: the connected network first, the
/// others by their strongest AP; inside a network the connected AP first, then the strongest.
/// APs that were in the latest scan come before those that were not (greyed out), also across
/// networks: a network none of whose APs was in it goes last.
fn networks<'a>(
    st: &'a UiState,
    connected: Option<Bssid>,
    extra: Option<&'a ApEntry>,
) -> Vec<Network<'a>> {
    fn push<'a>(nets: &mut Vec<Network<'a>>, ap: &'a ApEntry, absent: bool) {
        let ssid = ap.ssid.as_deref().filter(|s| !s.is_empty());
        let row = ApRow { ap, absent };
        match nets.iter_mut().find(|n| n.ssid == ssid) {
            Some(n) => n.aps.push(row),
            None => nets.push(Network {
                ssid,
                aps: vec![row],
                connected: false,
            }),
        }
    }
    let mut nets: Vec<Network> = Vec::new();
    for k in &st.known_aps {
        // the connected AP is present by definition (its beacons keep it fresh)
        push(
            &mut nets,
            &k.ap,
            !k.present() && Some(k.ap.bssid) != connected,
        );
    }
    if let Some(a) = extra {
        push(&mut nets, a, false);
    }
    for n in &mut nets {
        n.connected = connected.is_some_and(|b| n.aps.iter().any(|r| r.ap.bssid == b));
        n.aps.sort_by_key(|r| {
            (
                Some(r.ap.bssid) != connected,
                r.absent,
                std::cmp::Reverse(r.ap.rssi_dbm),
            )
        });
    }
    nets.sort_by_key(|n| {
        (
            !n.connected,
            n.aps.iter().all(|r| r.absent),
            std::cmp::Reverse(n.aps.first().map_or(i16::MIN, |r| r.ap.rssi_dbm)),
            n.ssid,
        )
    });
    nets
}

/// All Wi-Fi networks around, one box per network, with one scan timer in the header.
pub fn wifi_networks(ui: &mut Ui, st: &UiState, settings: &SharedSettings) {
    let now = now_ms();
    let conn = st.connection.as_ref();
    let connected = conn.map(|c| c.bssid);
    let scan_age = last_scan_at(&st.known_aps, connected).map(|t| now - t);
    // The connected AP may not be remembered yet (or not listed by the OS at all).
    let extra: Option<ApEntry> = conn
        .filter(|c| !st.known_aps.iter().any(|k| k.ap.bssid == c.bssid))
        .map(|c| connected_ap(st, c).cloned().unwrap_or_else(|| synth_ap(c)));
    card_with(
        ui,
        "Wi-Fi networks in range",
        Some(Axis::Passive),
        |ui| {
            if let Some(age) = scan_age {
                let color = if age > SCAN_OLD_MS { WARN } else { MUTED };
                let r = ui.label(RichText::new(fmt_scan_age(age)).color(color));
                tip_text(ui, r, color, SCAN_TIMER_TIP);
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(1));
            }
        },
        |ui| {
            let can_scan = settings
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .adapter_id
                .is_some();
            // greyed out while the platform makes the next request wait (and 3 s longer)
            let wait = st
                .scan_blocked_until
                .map(|until| until - now)
                .filter(|ms| *ms > 0);
            let r = ui.add_enabled(can_scan && wait.is_none(), active_button("Scan now!"));
            let r = tip_live(r, |ui| {
                if let Some(ms) = wait {
                    ui.label(
                        RichText::new(format!("Next scan possible in {}.", fmt_wait(ms)))
                            .color(ACTIVE),
                    );
                    ui.add_space(4.0);
                }
                ui.add(egui::Label::new(SCAN_NOW_TIP).wrap());
            });
            if let Some(ms) = wait {
                // the tooltip and the button follow the clock: next frame when the number changes
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(next_second_in(ms)));
            }
            if r.clicked() {
                settings.lock().unwrap_or_else(|e| e.into_inner()).scan_now = true;
            }
        },
        |ui| {
            if let Some(n) = st.scan_request.as_ref().filter(|n| {
                now - n.at
                    < if n.ok {
                        SCAN_NOTE_OK_MS
                    } else {
                        SCAN_NOTE_ERR_MS
                    }
            }) {
                let text = if n.ok {
                    "Scan requested – the list updates when the system has the results.".to_string()
                } else {
                    n.text.clone()
                };
                let color = if n.ok { MUTED } else { WARN };
                ui.add(egui::Label::new(RichText::new(text).color(color).small()).wrap());
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(1));
            }
            if let Some(why) = &st.hidden {
                hidden_note(ui, why, settings); // says what the error below would
            } else if let Some(e) = &st.scan_err {
                ui.add(egui::Label::new(RichText::new(e).color(WARN)).wrap());
            }
            let nets = networks(st, connected, extra.as_ref());
            if nets.is_empty() {
                ui.label(muted("No Wi-Fi networks seen yet"));
            }
            for (i, n) in nets.iter().enumerate() {
                if i > 0 {
                    ui.add_space(6.0);
                }
                Frame::new()
                    .fill(BG)
                    .stroke(Stroke::new(1.0, CARD_BORDER))
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            match n.ssid {
                                Some(s) => ui.label(RichText::new(s).strong().size(15.0)),
                                None => ui.label(muted("Hidden network").italics()),
                            };
                            if n.connected {
                                ui.label(muted("· connected"));
                            }
                        });
                        ui.add_space(2.0);
                        ap_table(
                            ui,
                            &format!("ap_net_{i}"),
                            &n.aps,
                            connected,
                            st.details.as_ref(),
                        );
                    });
            }
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    muted(
                        "Passive: only the scan results already collected by the operating system are read. \
                         Greyed out: not in the latest scan, kept for a while (30 min for your network, 10 min for the others).",
                    )
                    .small(),
                )
                .wrap(),
            );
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
…/generate_204, else 200), orange = another code, or (https://) a TLS handshake that was not accepted – a certificate \
the program does not trust, a wrong name, a clock that is off – with the time it took; red = no answer (timeout, \
refused, DNS error).\n\
Ticked = part of every online check, automatic or by \"Check now!\".";

const DNS_BOX_TIP: &str = "DNS check: asks every DNS server of this adapter directly for a name nobody can have cached \
(uncached) – the resolver has to look it up upstream. The \"Check now!\" button also asks for a name just asked (cached); \
that time is in the tooltip of a line.\n\
Servers on loopback (e.g. the systemd-resolved stub) are not asked.\n\
Ticked = part of every online check, automatic or by \"Check now!\".";

const CHECK_TIP: &str = "Runs the ticked checks now, once, and adds one row to the table.\n\
The same checks also run by themselves at start, after every connect and every AP change – there they retry \
every second until the network answers as expected (HTTP: the expected code; DNS: every server), up to 10 s after the \
last change, and show how long that took (+N s).\n\
They generate traffic; results go to the *_active_probes.csv and *_active_dns.csv files, never into the passive tables.";

const COL_WHEN_TIP: &str = "When the checks of this row started, what started them (program start, new connection, \
AP change = roam, or the \"Check now!\" button) and the access point (last three bytes of its BSSID) the computer \
was connected to. Hover a row for the details.";

const COL_HTTP_TIP: &str = "Status code of the answer and how long the request took (or why there was none). \"+3 s\": the \
result needed that long to appear; a trailing … means the check still retries. Hover a result for the URL. \
\"–\" = the check was not ticked when this row ran.";

const COL_DNS_TIP: &str = "One line per DNS server of the adapter, in the order the OS lists them (#1 first). \
Dot: green = usable answer, orange = the answer looks doubtful (also: the Check now! button found the domain itself missing), red = no usable answer.\n\
Number: answer time in ms for a name that is not cached; \"+3 s\" = the server needed that long to answer. \
Hover a line for the server's address and details. \"–\" = the check was not ticked when this row ran.";

const URL_TIP: &str = "Address requested by the HTTP check: http:// or https://. It should answer quickly and without \
content (the default returns an empty 204). With https:// the time includes the TLS handshake; the certificate is \
checked against the roots built into the program, not the ones of the system.";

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
    let can_run = (http_on || dns_on) && !busy;
    let mut changed = false;
    let mut run = false;
    card_with(
        ui,
        "Online check",
        Some(Axis::Active),
        |_| {},
        |ui| {
            let r = ui.add_enabled(can_run, active_button("Check now!"));
            run = tip_ui(r, CHECK_TIP).clicked();
        },
        |ui| {
            ui.horizontal_wrapped(|ui| {
                changed |= tip_ui(ui.checkbox(&mut http_on, "HTTP"), HTTP_BOX_TIP).changed();
                changed |= tip_ui(ui.checkbox(&mut dns_on, "DNS"), DNS_BOX_TIP).changed();
            });
            if !(http_on || dns_on) {
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Nothing ticked: no check runs, neither by itself nor by \"Check now!\".",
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
                        settings.lock().unwrap_or_else(|e| e.into_inner()).probe_url =
                            url_edit.clone();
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
        },
    );
    if changed || run {
        let mut s = settings.lock().unwrap_or_else(|e| e.into_inner());
        s.probe_enabled = http_on;
        s.dns_enabled = dns_on;
        if run {
            s.check_now = true;
        }
    }
}

/// What started a run, in words.
fn trigger_text(t: ProbeTrigger) -> &'static str {
    match t {
        ProbeTrigger::Start => "the first connection seen after the program started",
        ProbeTrigger::Connect => "a new connection (after a disconnect, or to another network)",
        ProbeTrigger::PostRoam => "a change of the access point within the network (roam)",
        ProbeTrigger::Manual => "the \"Check now!\" button",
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
        Some(o) if o.is_answer() => WARN,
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

/// The recording info at the top of the log pane.
///
/// While recording: the red dot and `Recording since …`, with the button on the right of that row
/// that folds the list of the CSV files being written (`files_open`, a **−**, or a **+** when the
/// list is folded). After the stop the same place says that the recording has stopped, when, and
/// in which folder the files are; the list is gone then, and so is the button.
pub fn recording_info(ui: &mut Ui, st: &UiState, recording: bool, files_open: &mut bool) {
    if recording {
        let label = match &st.recording_span {
            Some(span) => format!("Recording {}", span.timeframe()),
            None => "Recording".to_string(),
        };
        ui.horizontal(|ui| {
            dot(ui, BAD);
            ui.label(RichText::new(label).color(BAD));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                files_toggle(ui, files_open);
            });
        });
        if *files_open {
            for f in &st.csv_files {
                ui.add(egui::Label::new(muted(f.display().to_string()).small()).wrap());
            }
        }
    } else if let Some(span) = st.recording_span.as_ref().filter(|s| s.to.is_some()) {
        ui.horizontal(|ui| {
            dot(ui, MUTED);
            ui.label(format!("Recording stopped, {}", span.timeframe()));
        });
        let text = format!("Files in {}", span.dir.display());
        ui.add(egui::Label::new(muted(text).small()).wrap());
    } else {
        ui.label(muted("Recording off"));
    }
    if let Some(e) = &st.csv_error {
        ui.add(egui::Label::new(RichText::new(format!("CSV error: {e}")).color(BAD)).wrap());
    }
}

/// The fold button of the file list: **−** while the list is shown, **+** while it is folded.
fn files_toggle(ui: &mut Ui, open: &mut bool) {
    let (text, tip) = if *open {
        ("\u{2212}", "Fold the list of files")
    } else {
        ("+", "Show the list of files")
    };
    if ui.button(text).on_hover_text(tip).clicked() {
        *open = !*open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own(last: u8, band: Band, freq_mhz: u32, seen_at: TimestampMs) -> KnownAp {
        KnownAp {
            ap: ApEntry {
                bssid: Bssid([0, 0, 0, 0, 0, last]),
                ssid: Some("Corp".into()),
                rssi_dbm: -60,
                channel: band.channel_of(freq_mhz),
                freq_mhz,
                band,
                standard: WifiStandard::Wifi6,
                caps: NetworkCapabilities::default(),
                radio: RadioInfo::default(),
                seen_ms_ago: None,
            },
            seen_at,
            missed_since: None,
        }
    }

    /// The AP was not in the latest scan.
    fn missed(mut k: KnownAp, since: TimestampMs) -> KnownAp {
        k.missed_since = Some(since);
        k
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
            link_width_mhz: None,
        }
    }

    /// Every text the card drew in its last of a few frames.
    fn card_texts(st: &UiState, settings: &SharedSettings) -> Vec<String> {
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let mut shapes = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(700.0, 3000.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| connection(ui, st, settings));
            out.textures_delta.clear();
            shapes = out.shapes;
        }
        let mut texts = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
        texts
    }

    /// One frame of `add` on a 700 pt wide screen, with `events` as its input.
    fn frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        add: &mut dyn FnMut(&mut Ui),
    ) -> Vec<egui::epaint::ClippedShape> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(700.0, 600.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| add(ui));
        out.textures_delta.clear();
        out.shapes
    }

    /// Every text drawn, with the centre of where it was drawn.
    fn drawn(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Pos2)> {
        fn walk(s: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) => {
                    out.push((t.galley.text().to_string(), t.pos + t.galley.size() / 2.0));
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    /// A click on `at`: the pointer arrives, then presses and releases (three frames, as the
    /// widgets are found from the frame before).
    fn click(ctx: &egui::Context, at: egui::Pos2, add: &mut dyn FnMut(&mut Ui)) {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(ctx, vec![egui::Event::PointerMoved(at)], add);
        frame(ctx, vec![button(true)], add);
        frame(ctx, vec![button(false)], add);
    }

    fn recording_state(to: Option<TimestampMs>) -> UiState {
        let dir = std::path::PathBuf::from("/logs/20261210_115204");
        UiState {
            recording_span: Some(RecordingSpan {
                from: 1_000_000,
                to,
                dir: dir.clone(),
            }),
            csv_files: vec![dir.join("a_link.csv"), dir.join("a_events.csv")],
            ..Default::default()
        }
    }

    #[test]
    fn the_file_list_of_a_recording_is_shown_at_first_and_folds_with_the_button_on_the_right() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let st = recording_state(None);
        let mut open = true;
        let run = |events: Vec<egui::Event>, open: &mut bool| {
            let mut last = Vec::new();
            for _ in 0..2 {
                last = frame(&ctx, events.clone(), &mut |ui| {
                    recording_info(ui, &st, true, open)
                });
            }
            drawn(&last)
        };
        let t = run(vec![], &mut open);
        let has = |t: &[(String, egui::Pos2)], w: &str| t.iter().any(|(s, _)| s.contains(w));
        assert!(has(&t, "a_link.csv") && has(&t, "a_events.csv"), "{t:?}");
        let (_, minus) = t
            .iter()
            .find(|(s, _)| s == "\u{2212}")
            .unwrap_or_else(|| panic!("no fold button: {t:?}"));
        assert!(minus.x > 600.0, "the button is on the right: {minus:?}");
        assert!(!has(&t, "+"), "{t:?}");

        // fold
        let at = *minus;
        click(&ctx, at, &mut |ui| recording_info(ui, &st, true, &mut open));
        assert!(!open);
        let t = run(vec![], &mut open);
        assert!(!has(&t, "a_link.csv") && !has(&t, "a_events.csv"), "{t:?}");
        assert!(has(&t, "Recording since"), "the header stays: {t:?}");
        let (_, plus) = t
            .iter()
            .find(|(s, _)| s == "+")
            .unwrap_or_else(|| panic!("no unfold button: {t:?}"));
        assert!(plus.x > 600.0, "{plus:?}");

        // unfold
        let at = *plus;
        click(&ctx, at, &mut |ui| recording_info(ui, &st, true, &mut open));
        assert!(open);
        let t = run(vec![], &mut open);
        assert!(has(&t, "a_link.csv"), "{t:?}");
    }

    #[test]
    fn after_the_stop_the_info_says_so_and_names_the_folder() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let st = recording_state(Some(1_060_000));
        // the fold state does not matter any more: no list, no button
        for mut open in [true, false] {
            let mut last = Vec::new();
            for _ in 0..2 {
                last = frame(&ctx, vec![], &mut |ui| {
                    recording_info(ui, &st, false, &mut open)
                });
            }
            let t: Vec<String> = drawn(&last).into_iter().map(|(s, _)| s).collect();
            assert!(
                t.iter().any(|s| s.starts_with("Recording stopped, from ")),
                "{t:?}"
            );
            assert!(
                t.contains(&"Files in /logs/20261210_115204".to_string()),
                "{t:?}"
            );
            assert!(!t.iter().any(|s| s.contains("a_link.csv")), "{t:?}");
            assert!(!t.contains(&"+".to_string()), "{t:?}");
            assert!(!t.contains(&"\u{2212}".to_string()), "{t:?}");
        }
    }

    #[test]
    fn without_a_recording_the_info_says_off() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let mut open = true;
        let mut last = Vec::new();
        for _ in 0..2 {
            last = frame(&ctx, vec![], &mut |ui| {
                recording_info(ui, &UiState::default(), false, &mut open)
            });
        }
        let t: Vec<String> = drawn(&last).into_iter().map(|(s, _)| s).collect();
        assert_eq!(t, vec!["Recording off".to_string()]);
    }

    #[test]
    fn the_signal_is_shown_once_in_its_graph_section_without_percentage() {
        let settings: SharedSettings = Arc::new(Mutex::new(Settings::default()));
        let mut c = conn(1, Band::Ghz5, 5180);
        c.rssi_dbm = -47;
        c.signal_pct = 94;
        let mut st = UiState {
            connection: Some(c),
            ..Default::default()
        };
        st.rssi_history.push_back((1_000, -47));
        let t = card_texts(&st, &settings);
        // no row of its own: the level and its rating stand behind the heading of the graph
        assert!(!t.contains(&"Signal".to_string()), "{t:?}");
        assert!(t.contains(&"Signal (RSSI)".to_string()), "{t:?}");
        let level = t.iter().filter(|s| s.as_str() == "-47 dBm · good").count();
        assert_eq!(level, 1, "{t:?}");
        // the platform's percentage is not shown anywhere on the card
        assert!(
            !t.iter().any(|s| s.contains('%') && s.contains("94")),
            "{t:?}"
        );
        assert!(!t.iter().any(|s| s.contains("94 %")), "{t:?}");
    }

    #[test]
    fn the_connection_card_offers_the_helper_only_where_the_platform_has_one() {
        let settings: SharedSettings = Arc::new(Mutex::new(Settings::default()));
        let mut st = UiState {
            connection: Some(conn(1, Band::Ghz5, 5180)),
            ..Default::default()
        };
        let has = |t: &[String], w: &str| t.iter().any(|x| x.contains(w));
        let t = card_texts(&st, &settings);
        assert!(!has(&t, "TCP statistics are"), "no helper needed: {t:?}");
        assert!(!has(&t, "Enable TCP statistics"));

        st.tcp_helper = TcpHelperStatus::Idle;
        let t = card_texts(&st, &settings);
        assert!(has(&t, "TCP statistics are off"), "{t:?}");
        assert!(has(&t, "Enable TCP statistics …"), "{t:?}");

        st.tcp_helper = TcpHelperStatus::Active;
        let t = card_texts(&st, &settings);
        assert!(has(&t, "TCP statistics are on") && has(&t, "Stop"), "{t:?}");
    }

    #[test]
    fn bands_count_the_aps_of_the_latest_scan_and_always_include_the_connected_one() {
        let now = 1_000_000;
        let st = UiState {
            known_aps: vec![
                own(1, Band::Ghz5, 5180, now - 2_000),
                own(2, Band::Ghz5, 5240, now - 5_000),
                own(3, Band::Ghz2_4, 2437, now - 1_000),
                // remembered, but the last scan did not have it: not offered right now
                missed(
                    own(4, Band::Ghz6, 5955, now - 10 * 60_000),
                    now - 9 * 60_000,
                ),
                // present, but another network
                {
                    let mut k = own(5, Band::Ghz6, 5955, now);
                    k.ap.ssid = Some("Guest".into());
                    k
                },
            ],
            ..Default::default()
        };
        // connected to AP 1 (in the list): 5 GHz ×2, 2.4 GHz ×1, no 6 GHz
        let b = ssid_bands(&st, &conn(1, Band::Ghz5, 5180));
        assert_eq!(b, vec![(Band::Ghz2_4, 1), (Band::Ghz5, 2)]);
        // connected AP not (yet) in the scan memory: its band still counts
        let b = ssid_bands(&st, &conn(9, Band::Ghz6, 5955));
        assert_eq!(b, vec![(Band::Ghz2_4, 1), (Band::Ghz5, 2), (Band::Ghz6, 1)]);
        // nothing remembered at all: just the band we are on
        let b = ssid_bands(&UiState::default(), &conn(1, Band::Ghz5, 5180));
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

    fn ap_with(band: Band, freq_mhz: u32, radio: RadioInfo) -> ApEntry {
        ApEntry {
            bssid: Bssid([0, 0, 0, 0, 0, 1]),
            ssid: Some("Corp".into()),
            rssi_dbm: -60,
            channel: band.channel_of(freq_mhz),
            freq_mhz,
            band,
            standard: WifiStandard::Wifi6,
            caps: NetworkCapabilities::default(),
            radio,
            seen_ms_ago: None,
        }
    }

    fn de(channels: Vec<u16>) -> CountryInfo {
        CountryInfo {
            code: "DE".into(),
            environment: ' ',
            channels,
        }
    }

    #[test]
    fn channels_are_shown_in_runs_with_dfs_marked() {
        let five = channel_plan::channels(Band::Ghz5);
        assert_eq!(
            fmt_channels(Band::Ghz5, &five),
            "36–48 · 52–64 DFS · 100–144 DFS · 149–177"
        );
        assert_eq!(fmt_channels(Band::Ghz2_4, &[1, 2, 3, 6]), "1–3 · 6");
        assert_eq!(fmt_channels(Band::Ghz5, &[]), "");
    }

    #[test]
    fn an_80_mhz_ap_says_which_channels_it_blocks_and_which_blocks_exist() {
        let radio = RadioInfo {
            country: Some(de((36..=64)
                .step_by(4)
                .chain((100..=140).step_by(4))
                .collect())),
            span: channel_plan::span(Band::Ghz5, 44, 80, None, &[]),
            rsn: None,
        };
        let t = ap_channel_text(&ap_with(Band::Ghz5, 5220, radio));
        assert!(t.starts_with("Channel 44 · 5 GHz (5220 MHz)"), "{t}");
        assert!(
            t.contains("Width: 80 MHz – occupies channels 36–48 (centre 5210 MHz)"),
            "{t}"
        );
        assert!(t.contains("channels this AP announces for DE"), "{t}");
        assert!(t.contains("36–48 · 52–64 DFS · 100–140 DFS"), "{t}");
        assert!(
            t.contains("Possible 80 MHz blocks there:\n36–48 · 52–64 · 100–112 · 116–128"),
            "{t}"
        );
        assert!(!t.contains("144"), "channel 144 is not announced: {t}");
        assert!(!t.contains("DFS channel:"), "channel 44 is not DFS: {t}");
    }

    #[test]
    fn a_dfs_channel_and_a_2_4_ghz_channel_get_their_own_remarks() {
        let radio = RadioInfo {
            country: None,
            span: channel_plan::span(Band::Ghz5, 100, 20, None, &[]),
            rsn: None,
        };
        let t = ap_channel_text(&ap_with(Band::Ghz5, 5500, radio));
        assert!(t.contains("DFS channel:"), "{t}");
        assert!(t.contains("generic plan"), "{t}");
        assert!(t.contains("Width: 20 MHz"), "{t}");
        let t = ap_channel_text(&ap_with(Band::Ghz2_4, 2437, RadioInfo::default()));
        assert!(t.contains("Overlaps channels 2–10"), "{t}");
        assert!(t.contains("Width: not known"), "{t}");
        assert!(t.contains("1–13"), "{t}");
    }

    #[test]
    fn six_ghz_uses_the_rule_of_the_country() {
        let radio = RadioInfo {
            country: Some(de(vec![])),
            span: channel_plan::span(Band::Ghz6, 37, 160, None, &[]),
            rsn: None,
        };
        let t = ap_channel_text(&ap_with(Band::Ghz6, 6135, radio));
        assert!(
            t.contains("for DE (this app's rule: the lower 6 GHz band only)"),
            "{t}"
        );
        assert!(
            t.contains("Width: 160 MHz – occupies channels 33–61"),
            "{t}"
        );
        assert!(t.contains("1–93"), "{t}");
        assert!(!t.contains("97"), "{t}");
    }

    #[test]
    fn the_adapter_list_groups_by_restriction_and_explains_only_what_it_uses() {
        let ch = |freq_mhz, f: fn(&mut AdapterChannel)| {
            let mut c = AdapterChannel {
                freq_mhz,
                disabled: false,
                no_ir: false,
                radar: false,
                indoor_only: false,
            };
            f(&mut c);
            c
        };
        let ac = AdapterChannels {
            regdomain: Some("DE".into()),
            channels: vec![
                ch(2412, |_| {}),
                ch(2417, |_| {}),
                ch(2472, |c| c.disabled = true),
                ch(5180, |c| c.indoor_only = true),
                ch(5200, |c| c.indoor_only = true),
                ch(5260, |c| c.radar = true),
                ch(5280, |c| c.radar = true),
                ch(5745, |_| {}),
            ],
        };
        let t = adapter_band_text(&ac, Band::Ghz5);
        assert!(t.contains("regulatory domain DE"), "{t}");
        assert!(
            t.contains("in 5 GHz:\n36–40 indoor · 52–56 DFS · 149"),
            "{t}"
        );
        assert!(
            t.contains("DFS = radar detection applies; indoor = indoor use only."),
            "{t}"
        );
        assert!(!t.contains("listen only"), "{t}");
        let t = adapter_band_text(&ac, Band::Ghz2_4);
        assert!(t.contains("in 2.4 GHz:\n1–2 (1 switched off)"), "{t}");
        assert!(!t.contains("DFS ="), "{t}");
        // a band the adapter lists nothing for is a band it does not offer
        let t = adapter_band_text(&ac, Band::Ghz6);
        assert!(
            t.contains("lists no 6 GHz channel: it does not offer this band"),
            "{t}"
        );
        let world = AdapterChannels {
            regdomain: Some("00".into()),
            channels: vec![ch(2412, |_| {})],
        };
        assert!(adapter_band_text(&world, Band::Ghz2_4).contains("00 = world"));
    }

    fn state_with(own: Vec<KnownAp>, details: Option<NetworkDetails>) -> UiState {
        UiState {
            known_aps: own,
            details,
            ..Default::default()
        }
    }

    #[test]
    fn a_band_entry_lists_the_aps_seen_there_and_what_the_adapter_may_use() {
        let now = now_ms();
        let c = conn(1, Band::Ghz5, 5180);
        let mut a1 = own(1, Band::Ghz5, 5180, now);
        a1.ap.rssi_dbm = -52;
        a1.ap.radio.span = channel_plan::span(Band::Ghz5, 36, 80, None, &[]);
        let mut a2 = own(2, Band::Ghz5, 5500, now);
        a2.ap.rssi_dbm = -70;
        let a3 = own(3, Band::Ghz2_4, 2437, now);
        let stale = missed(own(4, Band::Ghz5, 5745, now - 300_000), now - 240_000);
        let details = NetworkDetails {
            adapter_channels: Some(AdapterChannels {
                regdomain: Some("DE".into()),
                channels: vec![AdapterChannel {
                    freq_mhz: 5180,
                    disabled: false,
                    no_ir: false,
                    radar: false,
                    indoor_only: false,
                }],
            }),
            ..Default::default()
        };
        let st = state_with(vec![a1, a2, a3, stale], Some(details));
        let t = band_tip(&st, &c, Band::Ghz5);
        assert!(
            t.starts_with("5 GHz: 2 access points of this network in the latest scan"),
            "{t}"
        );
        let (l1, l2) = (t.lines().nth(1).unwrap(), t.lines().nth(2).unwrap());
        assert!(
            l1.starts_with("ch 36 · 80 MHz · -52 dBm") && l1.ends_with("(connected)"),
            "{l1}"
        );
        assert!(
            l2.contains("ch 100 · width unknown · -70 dBm") && !l2.contains("connected"),
            "{l2}"
        );
        assert!(
            t.contains("Your adapter may use (regulatory domain DE) in 5 GHz:\n36"),
            "{t}"
        );
        // the same entry on a platform without the adapter list: nothing about the adapter
        let st = state_with(st.known_aps.clone(), None);
        assert!(!band_tip(&st, &c, Band::Ghz5).contains("adapter"));
        // the connected AP counts even when the scan list does not have it (as ssid_bands does)
        let st = state_with(vec![], None);
        let t = band_tip(&st, &c, Band::Ghz5);
        assert!(t.starts_with("5 GHz: 1 access point of"), "{t}");
        assert!(
            t.contains("ch 36 · width unknown · -60 dBm") && t.ends_with("(connected)"),
            "{t}"
        );
    }

    #[test]
    fn the_channel_tooltip_belongs_to_the_value_and_covers_this_ap_and_the_adapter() {
        let now = now_ms();
        let c = conn(1, Band::Ghz5, 5180);
        let mut a = own(1, Band::Ghz5, 5180, now);
        a.ap.radio.span = channel_plan::span(Band::Ghz5, 36, 80, None, &[]);
        let st = state_with(vec![a], None);
        let t = connection_channel_tip(&st, &c);
        assert!(
            t.starts_with("Channel 36 · 5 GHz (5180 MHz)\nWidth: 80 MHz"),
            "{t}"
        );
        assert!(t.contains("not measurable on this platform"), "{t}");
        // the key tooltip stays an explanation
        assert!(!CHANNEL_TIP.contains("regulatory domain"));
        // not in any scan yet: the channel is named, the width is not claimed
        let t = connection_channel_tip(&state_with(vec![], None), &c);
        assert!(t.contains("Width: not known"), "{t}");
    }

    #[test]
    fn the_newest_timeline_card_keeps_its_width_when_the_timeline_has_scrolled() {
        // egui lets the content of a scroll area wrap at the edge of its viewport. Once the cards
        // were wider than the card and the timeline had scrolled to the newest, that edge lay
        // left of the newest card, and its texts wrapped to one character per line.
        let ctx = egui::Context::default();
        let mut st = UiState::default();
        for i in 0..8u8 {
            st.visits.push(Visit {
                bssid: Bssid([0, 0, 0, 0, 0, i]),
                ssid: "Corp".into(),
                since: now_ms(),
                roam: None,
                probe: ProbeState::Pending,
                probe_id: None,
            });
        }
        let mut height = 0.0;
        for _ in 0..5 {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420.0, 700.0));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                height = ui.scope(|ui| timeline(ui, &st)).response.rect.height();
            });
            out.textures_delta.clear(); // nothing is painted here
        }
        // one card is about 100 points high (the squeezed one was several times that)
        assert!(height < 200.0, "timeline is {height} points high");
    }

    fn channel(freq_mhz: u32, disabled: bool) -> AdapterChannel {
        AdapterChannel {
            freq_mhz,
            disabled,
            no_ir: false,
            radar: false,
            indoor_only: false,
        }
    }

    fn linux_adapter() -> NetworkDetails {
        NetworkDetails {
            adapter_channels: Some(AdapterChannels {
                regdomain: Some("DE".into()),
                channels: vec![
                    channel(5180, false),
                    channel(5720, true),
                    channel(2437, false),
                ],
            }),
            ..Default::default()
        }
    }

    #[test]
    fn an_ap_the_adapter_cannot_use_says_so_under_its_first_line() {
        let d = linux_adapter();
        // usable channel, a channel switched off, a band the list does not have
        assert_eq!(
            adapter_blocks(Some(&d), &ap_with(Band::Ghz5, 5180, RadioInfo::default())),
            None
        );
        let off =
            adapter_blocks(Some(&d), &ap_with(Band::Ghz5, 5720, RadioInfo::default())).unwrap();
        assert_eq!(
            off,
            "Channel 144 is switched off for your adapter (regulatory domain DE): it cannot use this AP."
        );
        let none =
            adapter_blocks(Some(&d), &ap_with(Band::Ghz6, 6135, RadioInfo::default())).unwrap();
        assert!(
            none.starts_with("Your adapter (regulatory domain DE) lists no 6 GHz channel"),
            "{none}"
        );
        // a channel the list does not mention in a band it does list: no claim
        assert_eq!(
            adapter_blocks(Some(&d), &ap_with(Band::Ghz5, 5200, RadioInfo::default())),
            None
        );
        // the notice sits right under the first line, before the width
        let t = ap_channel_tip(&ap_with(Band::Ghz5, 5720, RadioInfo::default()), Some(&off));
        let mut lines = t.lines();
        assert_eq!(lines.next(), Some("Channel 144 · 5 GHz (5720 MHz)"));
        assert_eq!(lines.next(), Some(off.as_str()));
        assert!(lines.next().unwrap().starts_with("Width:"), "{t}");
        // without a notice the text is the old one
        assert!(
            !ap_channel_text(&ap_with(Band::Ghz5, 5720, RadioInfo::default()))
                .contains("cannot use")
        );
    }

    #[test]
    fn android_band_flags_block_a_band_and_never_a_band_they_do_not_list() {
        let d = NetworkDetails {
            adapter_bands: vec![(Band::Ghz5, true), (Band::Ghz6, false)],
            ..Default::default()
        };
        let six = ap_with(Band::Ghz6, 6135, RadioInfo::default());
        assert_eq!(
            adapter_blocks(Some(&d), &six).as_deref(),
            Some("Your device reports that it does not support 6 GHz: it cannot use this AP.")
        );
        for a in [
            ap_with(Band::Ghz5, 5180, RadioInfo::default()),
            ap_with(Band::Ghz2_4, 2437, RadioInfo::default()), // 2.4 GHz is not listed: unknown
        ] {
            assert_eq!(adapter_blocks(Some(&d), &a), None);
        }
        // nothing known at all (Windows, or Android before the call worked)
        assert_eq!(adapter_blocks(Some(&NetworkDetails::default()), &six), None);
        assert_eq!(adapter_blocks(None, &six), None);

        // the band entries and the channel value say the same in their adapter part
        let now = now_ms();
        let c = conn(1, Band::Ghz5, 5180);
        let st = state_with(vec![own(1, Band::Ghz5, 5180, now)], Some(d));
        assert!(
            band_tip(&st, &c, Band::Ghz6)
                .contains("Your device reports that it does not support 6 GHz.")
        );
        let t = connection_channel_tip(&st, &c);
        assert!(
            t.contains(
                "Your device reports that it supports 5 GHz. Its own channel list is not measurable"
            ),
            "{t}"
        );
        // 2.4 GHz: no flag, no sentence in a band entry
        assert!(!band_tip(&st, &c, Band::Ghz2_4).contains("device"));
    }
    #[test]
    fn the_timeline_shows_a_proven_fast_transition_before_a_guess() {
        // proven by the exchange: no tilde, whatever the duration said
        assert_eq!(roam_ft_text(Some(true), Some(false)).0, " · FT");
        assert_eq!(roam_ft_text(Some(false), Some(true)).0, " · no FT");
        // only the duration: marked as an inference
        assert_eq!(roam_ft_text(None, Some(true)).0, " · ~FT");
        assert_eq!(roam_ft_text(None, Some(false)).0, " · ~full handshake");
        // nothing known: nothing said
        assert_eq!(roam_ft_text(None, None).0, "");
        assert!(
            roam_ft_text(Some(true), None)
                .1
                .contains("association itself")
        );
        assert!(roam_ft_text(None, Some(true)).1.starts_with('~'));
    }

    /// Everything the UI drew as text in the last frame: the text, its font family and colour.
    fn drawn_texts(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<(String, egui::FontFamily, egui::Color32)> {
        fn walk(s: &egui::Shape, out: &mut Vec<(String, egui::FontFamily, egui::Color32)>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) => {
                    let f = &t.galley.job.sections[0].format;
                    out.push((
                        t.galley.text().to_string(),
                        f.font_id.family.clone(),
                        f.color,
                    ));
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    /// Draws the "Wi-Fi networks in range" card `frames` times and returns what it drew.
    fn networks_texts(st: &UiState, width: f32) -> Vec<(String, egui::FontFamily, egui::Color32)> {
        let settings: SharedSettings = Arc::new(Mutex::new(Settings::default()));
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let mut shapes = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 900.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| wifi_networks(ui, st, &settings));
            out.textures_delta.clear();
            shapes = out.shapes;
        }
        drawn_texts(&shapes)
    }

    fn ssid_of(mut k: KnownAp, ssid: Option<&str>, rssi: i16) -> KnownAp {
        k.ap.ssid = ssid.map(str::to_string);
        k.ap.rssi_dbm = rssi;
        k
    }

    #[test]
    fn the_scan_timer_is_the_bare_time_in_nested_units() {
        let f = fmt_scan_age;
        assert_eq!(f(0), "0 sec");
        assert_eq!(f(5_999), "5 sec");
        assert_eq!(f(60_000), "1 min 0 sec");
        assert_eq!(f(4 * 60_000 + 5_000), "4 min 5 sec");
        assert_eq!(f(3_600_000), "1 hrs 0 min 0 sec");
        assert_eq!(f(3 * 3_600_000 + 4 * 60_000 + 5_000), "3 hrs 4 min 5 sec");
        assert_eq!(f(86_400_000 + 5 * 60_000 + 3_000), "1 d 0 hrs 5 min 3 sec");
        assert_eq!(f(9 * 86_400_000), "9 d 0 hrs 0 min 0 sec");
        assert_eq!(f(-5), "0 sec");
    }

    #[test]
    fn networks_are_ordered_connected_first_then_by_their_strongest_ap() {
        let now = 1_000_000;
        let k =
            |last, ssid: Option<&str>, rssi| ssid_of(own(last, Band::Ghz5, 5180, now), ssid, rssi);
        let st = UiState {
            known_aps: vec![
                k(1, Some("Corp"), -70), // connected
                k(2, Some("Corp"), -50),
                k(3, Some("Guest"), -40),
                k(4, Some("Guest"), -65),
                k(5, None, -80), // hidden
                missed(k(6, Some("Cafe"), -45), now - 1),
                missed(k(7, Some("Corp"), -30), now - 1),
            ],
            ..Default::default()
        };
        let nets = networks(&st, Some(Bssid([0, 0, 0, 0, 0, 1])), None);
        let order: Vec<(Option<&str>, Vec<u8>)> = nets
            .iter()
            .map(|n| (n.ssid, n.aps.iter().map(|r| r.ap.bssid.0[5]).collect()))
            .collect();
        assert_eq!(
            order,
            vec![
                // the connected AP first although weaker, then the present ones, the missed one last
                (Some("Corp"), vec![1, 2, 7]),
                (Some("Guest"), vec![3, 4]),
                (None, vec![5]),
                // none of its APs was in the latest scan: last, whatever its last signal was
                (Some("Cafe"), vec![6]),
            ]
        );
        assert!(nets[0].connected && !nets[1].connected);
        assert_eq!(
            nets[0].aps.iter().map(|r| r.absent).collect::<Vec<_>>(),
            vec![false, false, true]
        );
        // not connected: the strongest network leads
        let nets = networks(&st, None, None);
        assert_eq!(nets[0].ssid, Some("Guest"));
        assert!(nets.iter().all(|n| !n.connected));
    }

    #[test]
    fn the_connected_ap_is_listed_even_when_no_scan_has_it() {
        let c = conn(1, Band::Ghz5, 5180);
        let mut st = UiState {
            connection: Some(c.clone()),
            known_aps: vec![ssid_of(
                own(2, Band::Ghz5, 5240, now_ms()),
                Some("Corp"),
                -55,
            )],
            ..Default::default()
        };
        let t = networks_texts(&st, 900.0);
        let texts: Vec<&str> = t.iter().map(|(s, ..)| s.as_str()).collect();
        // from the connection itself: its BSSID leads the network, the other AP follows
        let (mine, other) = (c.bssid.to_string(), Bssid([0, 0, 0, 0, 0, 2]).to_string());
        let pos = |s: &str| texts.iter().position(|t| *t == s).unwrap_or(usize::MAX);
        assert!(pos(&mine) < pos(&other), "{texts:?}");
        assert!(texts.contains(&"· connected"), "{texts:?}");
        // nothing at all known but the connection: still one network with one AP
        st.known_aps.clear();
        let texts: Vec<String> = networks_texts(&st, 900.0)
            .into_iter()
            .map(|t| t.0)
            .collect();
        assert!(
            texts.contains(&mine) && texts.contains(&"Corp".to_string()),
            "{texts:?}"
        );
    }

    #[test]
    fn the_card_has_one_timer_after_the_badge_and_greys_the_aps_the_last_scan_missed() {
        let now = now_ms();
        let present = ssid_of(own(2, Band::Ghz5, 5240, now - 4_000), Some("Corp"), -55);
        let gone = missed(
            ssid_of(own(3, Band::Ghz5, 5500, now - 90_000), Some("Corp"), -50),
            now - 80_000,
        );
        let st = UiState {
            known_aps: vec![
                present,
                gone,
                ssid_of(own(4, Band::Ghz2_4, 2437, now - 4_000), None, -70),
            ],
            ..Default::default()
        };
        let t = networks_texts(&st, 900.0);
        let texts: Vec<&str> = t.iter().map(|(s, ..)| s.as_str()).collect();
        // title, badge, timer – in this order; the old titles are gone
        let at = |s: &str| texts.iter().position(|t| *t == s).expect(s);
        assert!(at("Wi-Fi networks in range") < at("PASSIVE"));
        let timer = texts
            .iter()
            .position(|s| s.ends_with(" sec"))
            .expect("timer");
        assert!(at("PASSIVE") < timer, "{texts:?}");
        assert_eq!(texts.iter().filter(|s| s.ends_with(" sec")).count(), 1);
        assert!(
            ["4 sec", "5 sec", "6 sec"].contains(&texts[timer]),
            "{}",
            texts[timer]
        );
        assert_eq!(t[timer].2, MUTED);
        assert!(
            !texts
                .iter()
                .any(|s| s.contains("Last seen") || s.contains("ago"))
        );
        assert!(!texts.iter().any(|s| s.contains("Other detected")));
        // one box per network, the hidden one named as such
        assert!(
            texts.contains(&"Corp") && texts.contains(&"Hidden network"),
            "{texts:?}"
        );
        // the AP the last scan missed is grey, the present one is not
        let colour = |s: String| t.iter().find(|(x, ..)| *x == s).expect("bssid").2;
        assert_eq!(colour(Bssid([0, 0, 0, 0, 0, 3]).to_string()), MUTED);
        assert_eq!(colour(Bssid([0, 0, 0, 0, 0, 2]).to_string()), TEXT);
        assert_eq!(colour("-50".into()), MUTED);
    }

    #[test]
    fn the_timer_turns_orange_after_a_minute_and_counts_in_units() {
        let now = now_ms();
        let st = UiState {
            known_aps: vec![ssid_of(
                own(2, Band::Ghz5, 5240, now - (3 * 60_000 + 7_000)),
                Some("Corp"),
                -55,
            )],
            ..Default::default()
        };
        let t = networks_texts(&st, 900.0);
        let timer = t.iter().find(|(s, ..)| s.contains(" min ")).expect("timer");
        assert!(timer.0.starts_with("3 min "), "{}", timer.0);
        assert_eq!(timer.2, WARN);
        // no scan seen yet: no timer at all
        let t = networks_texts(&UiState::default(), 900.0);
        assert!(!t.iter().any(|(s, ..)| s.ends_with(" sec")));
    }

    #[test]
    fn the_ap_rows_show_k_v_r_as_grey_text_after_a_dot() {
        let mut st = UiState::default();
        let now = now_ms();
        let mut ap = ap_with(Band::Ghz5, 5180, RadioInfo::default());
        ap.caps.k = Feature::Supported;
        ap.caps.v = Feature::Supported;
        ap.caps.r = Feature::NotSupported;
        let mut other = ap.clone();
        other.bssid = Bssid([0, 0, 0, 0, 0, 2]);
        st.known_aps = vec![
            KnownAp {
                ap,
                seen_at: now - 4_000,
                missed_since: None,
            },
            KnownAp {
                ap: other,
                seen_at: now - 4_000,
                missed_since: None,
            },
        ];
        // narrow: the compact entries
        let t = networks_texts(&st, 420.0);
        let texts: Vec<&str> = t.iter().map(|(s, ..)| s.as_str()).collect();
        // the letters: ordinary proportional text, grey – not the bold monospace of the marks
        for letter in ["k", "v", "r"] {
            let hit = t.iter().find(|(s, ..)| s == letter).expect(letter);
            assert_eq!(hit.1, egui::FontFamily::Proportional, "{letter}");
            assert_eq!(hit.2, MUTED, "{letter}");
        }
        // a centre dot stands in front of the k
        let k = texts.iter().position(|s| *s == "k").unwrap();
        assert_eq!(texts[k - 1], "·");
        // the network's name is the box's heading, not part of the entries; no age anywhere
        assert_eq!(
            texts.iter().filter(|s| **s == "Corp").count(),
            1,
            "{texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|s| *s == "4 s" || s.contains("ago") || s.contains("seen")),
            "{texts:?}"
        );
    }

    #[test]
    fn the_standard_row_adds_the_link_width_where_the_platform_reports_it() {
        assert_eq!(
            standard_text(WifiStandard::Wifi6, Some(80)),
            "Wi-Fi 6 · 80 MHz"
        );
        assert_eq!(
            standard_text(WifiStandard::Wifi4, Some(20)),
            "Wi-Fi 4 · 20 MHz"
        );
        assert_eq!(standard_text(WifiStandard::Wifi6, None), "Wi-Fi 6");
    }

    fn ap_offering(akms: &[&str], mfpc: bool, mfpr: bool) -> ApEntry {
        let mut a = ap_with(
            Band::Ghz5,
            5180,
            RadioInfo {
                rsn: Some(RsnInfo {
                    akms: akms.iter().map(|s| s.to_string()).collect(),
                    pairwise: vec!["CCMP-128".into()],
                    mfpc,
                    mfpr,
                }),
                ..RadioInfo::default()
            },
        );
        a.caps.k = Feature::Supported; // the beacon's IEs were read
        a
    }

    #[test]
    fn the_security_row_shows_what_was_negotiated_and_marks_what_only_the_beacon_says() {
        let facts = |akm: Option<&str>, cipher: Option<&str>, pmf: Option<bool>| AssocFacts {
            akm: akm.map(Into::into),
            cipher: cipher.map(Into::into),
            pmf,
            ft: None,
        };
        let offer = ap_offering(&["PSK", "FT-PSK"], true, false);

        // Linux, an ordinary association: no suite, the PMF flag from the kernel
        assert_eq!(
            security_text(Some(&facts(None, None, Some(true))), Some(&offer)).as_deref(),
            Some("AP offers PSK + FT-PSK · PMF")
        );
        // a Fast Transition: the response named suite and cipher
        assert_eq!(
            security_text(
                Some(&facts(Some("FT-PSK"), Some("CCMP-128"), Some(true))),
                Some(&offer)
            )
            .as_deref(),
            Some("FT-PSK · CCMP-128 · PMF")
        );
        // Windows: suite and cipher, no PMF – the AP's policy is marked as the AP's
        assert_eq!(
            security_text(
                Some(&facts(Some("PSK"), Some("CCMP-128"), None)),
                Some(&offer)
            )
            .as_deref(),
            Some("PSK · CCMP-128 · AP: PMF optional")
        );
        // Android: the suite family only; no beacon IEs: nothing is added
        assert_eq!(
            security_text(Some(&facts(Some("SAE"), None, None)), None).as_deref(),
            Some("SAE")
        );
        assert_eq!(
            security_text(
                Some(&facts(Some("SAE"), None, None)),
                Some(&ap_offering(&["SAE"], true, true))
            )
            .as_deref(),
            Some("SAE · AP: PMF required")
        );
        assert_eq!(
            security_text(None, Some(&ap_offering(&["PSK"], false, false))).as_deref(),
            Some("AP offers PSK · AP: no PMF")
        );
        // negotiated "no PMF" is a statement of its own, not the AP's policy
        assert_eq!(
            security_text(Some(&facts(Some("PSK"), None, Some(false))), None).as_deref(),
            Some("PSK · no PMF")
        );
        // an open network (Windows names it `none`, with cipher `none`)
        assert_eq!(
            security_text(Some(&facts(Some("none"), Some("none"), None)), None).as_deref(),
            Some("open")
        );
        // the beacon was read and has no RSN element (open, WEP or WPA1)
        let mut bare = ap_with(Band::Ghz5, 5180, RadioInfo::default());
        bare.caps.k = Feature::NotSupported;
        assert_eq!(
            security_text(None, Some(&bare)).as_deref(),
            Some("AP: no RSN element")
        );
        // nothing known: not measurable
        assert_eq!(security_text(None, None), None);
        let unread = ap_with(Band::Ghz5, 5180, RadioInfo::default());
        assert_eq!(
            security_text(Some(&AssocFacts::default()), Some(&unread)),
            None
        );
    }

    // ── the two buttons at the top right of a card ──

    /// What a card drew: its texts with where they start and how big they are, and its rectangles
    /// with a border.
    struct Frames {
        texts: Vec<(String, egui::Pos2, egui::Vec2)>,
        borders: Vec<(egui::Rect, egui::Stroke)>,
    }

    impl Frames {
        fn of(shapes: &[egui::epaint::ClippedShape]) -> Frames {
            fn walk(s: &egui::Shape, f: &mut Frames) {
                match s {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, f)),
                    egui::Shape::Text(t) => {
                        f.texts
                            .push((t.galley.text().to_string(), t.pos, t.galley.size()));
                    }
                    egui::Shape::Rect(r) if r.stroke.width > 0.0 => {
                        f.borders.push((r.rect, r.stroke));
                    }
                    _ => {}
                }
            }
            let mut f = Frames {
                texts: Vec::new(),
                borders: Vec::new(),
            };
            shapes.iter().for_each(|c| walk(&c.shape, &mut f));
            f
        }

        fn text(&self, s: &str) -> Option<egui::Rect> {
            self.texts
                .iter()
                .find(|(t, ..)| t == s)
                .map(|(_, p, size)| egui::Rect::from_min_size(*p, *size))
        }

        fn has_text(&self, s: &str) -> bool {
            self.text(s).is_some()
        }
    }

    /// Draws `add` for a few frames on a screen of `size`; with `press` the pointer then clicks on
    /// the text of that name. Returns what the last frame drew.
    fn click_through(
        size: egui::Vec2,
        press: Option<&str>,
        mut add: impl FnMut(&mut Ui),
    ) -> Frames {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| add(ui));
            let f = Frames::of(&out.shapes);
            out.drop_without_applying_deltas();
            f
        };
        let mut last = frame(vec![]);
        for _ in 0..2 {
            last = frame(vec![]);
        }
        if let Some(name) = press {
            let at = last.text(name).expect("the button is not drawn").center();
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(at)]);
            frame(vec![button(true)]);
            frame(vec![button(false)]);
            last = frame(vec![]);
        }
        last
    }

    fn settings_with(adapter: Option<&str>) -> SharedSettings {
        Arc::new(Mutex::new(Settings {
            adapter_id: adapter.map(str::to_string),
            ..Settings::default()
        }))
    }

    /// The orange border of an active button around the text `name`.
    fn orange_border_around(f: &Frames, name: &str) -> bool {
        let t = f.text(name).expect("no such text");
        f.borders
            .iter()
            .any(|(r, stroke)| stroke.color == ACTIVE && stroke.width == 1.5 && r.contains_rect(t))
    }

    #[test]
    fn scan_now_is_the_top_right_of_the_networks_card_and_has_an_orange_border() {
        let settings = settings_with(Some("wlan0"));
        let st = UiState::default();
        let f = click_through(egui::vec2(500.0, 600.0), None, |ui| {
            wifi_networks(ui, &st, &settings)
        });
        let button = f.text("Scan now!").expect("no Scan now! button");
        let title = f.text("Wi-Fi networks in range").expect("no title");
        let badge = f.text("PASSIVE").expect("no badge");
        // on the row of the title, to the right of everything in it, at the right edge of the card
        assert!(
            (button.center().y - title.center().y).abs() < 12.0,
            "{button:?} {title:?}"
        );
        assert!(button.min.x > badge.max.x + 100.0, "{button:?} {badge:?}");
        assert!(button.max.x > 450.0, "{button:?}");
        assert!(orange_border_around(&f, "Scan now!"));
        // a button of the card, not a second set of borders on the other texts
        assert!(!orange_border_around(&f, "Wi-Fi networks in range"));
    }

    #[test]
    fn pressing_scan_now_asks_for_one_scan_and_only_with_an_adapter() {
        let st = UiState::default();
        let with = settings_with(Some("wlan0"));
        click_through(egui::vec2(500.0, 600.0), Some("Scan now!"), |ui| {
            wifi_networks(ui, &st, &with)
        });
        assert!(with.lock().unwrap().scan_now);
        assert!(
            !with.lock().unwrap().check_now,
            "the other request stays alone"
        );

        let without = settings_with(None);
        click_through(egui::vec2(500.0, 600.0), Some("Scan now!"), |ui| {
            wifi_networks(ui, &st, &without)
        });
        assert!(!without.lock().unwrap().scan_now, "nothing to scan with");
    }

    #[test]
    fn the_card_says_what_came_of_the_press_for_a_while() {
        let now = now_ms();
        let note = |ago: i64, ok: bool, text: &str| UiState {
            scan_request: Some(ScanNote {
                at: now - ago,
                ok,
                text: text.into(),
            }),
            ..Default::default()
        };
        let settings = settings_with(Some("wlan0"));
        let shown = |st: &UiState| {
            click_through(egui::vec2(500.0, 600.0), None, |ui| {
                wifi_networks(ui, st, &settings)
            })
        };
        let taken = shown(&note(1_000, true, "Scan requested (Scan now! button)"));
        assert!(
            taken
                .texts
                .iter()
                .any(|(t, ..)| t.starts_with("Scan requested"))
        );
        // the reason of a refusal is the platform's, word for word
        let refused = shown(&note(
            1_000,
            false,
            "Scan not started: permission denied: no",
        ));
        assert!(refused.has_text("Scan not started: permission denied: no"));
        // old news goes: the taken one first, the refusal later
        let old_taken = shown(&note(SCAN_NOTE_OK_MS + 1_000, true, "x"));
        assert!(
            !old_taken
                .texts
                .iter()
                .any(|(t, ..)| t.starts_with("Scan requested"))
        );
        let still = shown(&note(
            SCAN_NOTE_OK_MS + 1_000,
            false,
            "Scan not started: late",
        ));
        assert!(still.has_text("Scan not started: late"));
        let gone = shown(&note(
            SCAN_NOTE_ERR_MS + 1_000,
            false,
            "Scan not started: late",
        ));
        assert!(!gone.has_text("Scan not started: late"));
    }

    #[test]
    fn check_now_is_the_top_right_of_the_online_check_card_and_has_an_orange_border() {
        let settings = settings_with(Some("wlan0"));
        let st = UiState::default();
        let (mut url, mut domain) = (String::new(), String::new());
        let f = click_through(egui::vec2(500.0, 700.0), None, |ui| {
            active_probe(ui, &st, &settings, &mut url, &mut domain)
        });
        let button = f.text("Check now!").expect("no Check now! button");
        let title = f.text("Online check").expect("no title");
        assert!(
            (button.center().y - title.center().y).abs() < 12.0,
            "{button:?} {title:?}"
        );
        assert!(button.max.x > 450.0, "{button:?}");
        assert!(orange_border_around(&f, "Check now!"));
        // the old button is gone: no other "Check", and the checkboxes stay below the title
        assert!(!f.has_text("Check"));
        assert!(f.text("HTTP").unwrap().min.y > title.max.y);
    }

    #[test]
    fn pressing_check_now_asks_for_a_check_unless_nothing_is_ticked() {
        let st = UiState::default();
        let (mut url, mut domain) = (String::new(), String::new());
        let on = settings_with(Some("wlan0"));
        click_through(egui::vec2(500.0, 700.0), Some("Check now!"), |ui| {
            active_probe(ui, &st, &on, &mut url, &mut domain)
        });
        assert!(on.lock().unwrap().check_now);
        assert!(
            !on.lock().unwrap().scan_now,
            "the other request stays alone"
        );

        let off = settings_with(Some("wlan0"));
        {
            let mut s = off.lock().unwrap();
            s.probe_enabled = false;
            s.dns_enabled = false;
        }
        let f = click_through(egui::vec2(500.0, 700.0), Some("Check now!"), |ui| {
            active_probe(ui, &st, &off, &mut url, &mut domain)
        });
        assert!(!off.lock().unwrap().check_now, "nothing is ticked");
        assert!(
            f.texts
                .iter()
                .any(|(t, ..)| t.contains("Nothing ticked") && t.contains("Check now!")),
            "{:?}",
            f.texts
        );
    }

    /// The pointer rests on the text `over` while frames run at the given times (s, as the
    /// clock of egui: a tooltip shows after a delay); `then` runs between the frames. Returns what
    /// the last frame drew and how soon it asked to be drawn again.
    fn hover_through(
        size: egui::Vec2,
        over: &str,
        times: &[f64],
        mut then: impl FnMut(usize),
        mut add: impl FnMut(&mut Ui),
    ) -> (Frames, std::time::Duration) {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut frame = |time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| add(ui));
            let f = Frames::of(&out.shapes);
            let delay = out
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map_or(std::time::Duration::MAX, |v| v.repaint_delay);
            out.drop_without_applying_deltas();
            (f, delay)
        };
        let (first, _) = frame(0.0, vec![]);
        let at = first.text(over).expect("the text is not drawn").center();
        let mut result = (first, std::time::Duration::MAX);
        for (i, t) in times.iter().enumerate() {
            then(i);
            let moved = if i == 0 {
                vec![egui::Event::PointerMoved(at)]
            } else {
                vec![]
            };
            result = frame(*t, moved);
        }
        result
    }

    #[test]
    fn scan_now_is_greyed_out_while_the_platform_makes_it_wait_and_asks_again_after() {
        let settings = settings_with(Some("wlan0"));
        let waiting = UiState {
            scan_blocked_until: Some(now_ms() + 20_000),
            ..Default::default()
        };
        click_through(egui::vec2(500.0, 600.0), Some("Scan now!"), |ui| {
            wifi_networks(ui, &waiting, &settings)
        });
        assert!(
            !settings.lock().unwrap().scan_now,
            "a press during the wait is no request"
        );
        // the wait is over (the state keeps the old time): the button works again
        let over = UiState {
            scan_blocked_until: Some(now_ms() - 1),
            ..Default::default()
        };
        click_through(egui::vec2(500.0, 600.0), Some("Scan now!"), |ui| {
            wifi_networks(ui, &over, &settings)
        });
        assert!(settings.lock().unwrap().scan_now);
    }

    #[test]
    fn the_tooltip_of_the_greyed_out_button_counts_down_while_it_is_open() {
        let settings = settings_with(Some("wlan0"));
        let until = now_ms() + 2_500;
        let st = UiState {
            scan_blocked_until: Some(until),
            ..Default::default()
        };
        let (f, again) = hover_through(
            egui::vec2(500.0, 600.0),
            "Scan now!",
            &[0.1, 0.4, 0.9, 1.5, 2.0],
            |i| {
                // the clock of the program runs between the frames
                if i == 3 {
                    std::thread::sleep(std::time::Duration::from_millis(1_300));
                }
            },
            |ui| wifi_networks(ui, &st, &settings),
        );
        // the last frame: 1.2 s of the 2.5 s are over
        assert!(
            f.has_text("Next scan possible in 2 s."),
            "{:?}",
            f.texts.iter().map(|(t, ..)| t.as_str()).collect::<Vec<_>>()
        );
        assert!(!f.has_text("Next scan possible in 3 s."));
        // the button is drawn again by the time the number changes, and not later than that
        assert!(again <= std::time::Duration::from_secs(1), "{again:?}");
        // the tooltip tells what the button does as well
        assert!(
            f.texts
                .iter()
                .any(|(t, ..)| t.starts_with("Asks the system for a scan"))
        );
    }

    #[test]
    fn the_wait_is_shown_in_whole_seconds_rounded_up_and_in_minutes_when_long() {
        assert_eq!(fmt_wait(12_000), "12 s");
        assert_eq!(fmt_wait(11_001), "12 s");
        assert_eq!(fmt_wait(1), "1 s");
        assert_eq!(fmt_wait(59_000), "59 s");
        assert_eq!(fmt_wait(123_000), "2 min 3 s");
        // the frame that sees the number change comes right after the boundary
        assert_eq!(next_second_in(2_500), 505);
        assert_eq!(next_second_in(3_000), 1_005);
        assert_eq!(next_second_in(400), 405);
        assert_eq!(next_second_in(0), 6);
    }

    #[test]
    fn without_a_wait_the_tooltip_is_the_plain_one() {
        let settings = settings_with(Some("wlan0"));
        let st = UiState::default();
        let (f, again) = hover_through(
            egui::vec2(500.0, 600.0),
            "Scan now!",
            &[0.1, 0.4, 0.9, 1.5],
            |_| {},
            |ui| wifi_networks(ui, &st, &settings),
        );
        assert!(
            f.texts
                .iter()
                .any(|(t, ..)| t.starts_with("Asks the system for a scan"))
        );
        assert!(
            !f.texts
                .iter()
                .any(|(t, ..)| t.contains("Next scan possible"))
        );
        let _ = again;
    }

    /// How soon the card asks to be drawn again after a few quiet frames (nobody hovers).
    fn quiet_repaint_delay(st: &UiState, settings: &SharedSettings) -> std::time::Duration {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 600.0));
        let mut delay = std::time::Duration::ZERO;
        for i in 0..4 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(f64::from(i) * 0.1),
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| wifi_networks(ui, st, settings));
            delay = out
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map_or(std::time::Duration::MAX, |v| v.repaint_delay);
            out.drop_without_applying_deltas();
        }
        delay
    }

    #[test]
    fn a_waiting_button_asks_for_a_redraw_when_the_number_changes_and_a_free_one_does_not() {
        let settings = settings_with(Some("wlan0"));
        let waiting = UiState {
            scan_blocked_until: Some(now_ms() + 2_500),
            ..Default::default()
        };
        let d = quiet_repaint_delay(&waiting, &settings);
        assert!(
            d > std::time::Duration::from_millis(100) && d <= std::time::Duration::from_secs(1),
            "{d:?}"
        );
        let free = UiState::default();
        assert_eq!(
            quiet_repaint_delay(&free, &settings),
            std::time::Duration::MAX
        );
    }

    #[test]
    fn a_narrow_card_wraps_the_title_row_next_to_the_button_and_clips_nothing() {
        let settings = settings_with(Some("wlan0"));
        let st = UiState::default();
        let width = 260.0;
        let f = click_through(egui::vec2(width, 700.0), None, |ui| {
            wifi_networks(ui, &st, &settings)
        });
        for name in ["Wi-Fi networks in range", "PASSIVE", "Scan now!"] {
            let r = f
                .text(name)
                .unwrap_or_else(|| panic!("{name} is not drawn"));
            assert!(r.max.x <= width, "{name} sticks out: {r:?}");
        }
    }

    // ── what the platform hides, and the button that asks again ──

    const WHY: &str = "Windows hides the Wi-Fi name while location access is off.";

    fn hidden_state() -> UiState {
        UiState {
            hidden: Some(WHY.into()),
            connection: Some(ConnectionInfo {
                ssid: String::new(),
                bssid: Bssid::UNKNOWN,
                standard: WifiStandard::Legacy,
                ..conn(1, Band::Ghz5, 5180)
            }),
            scan_err: Some("scan list: denied".into()),
            ..Default::default()
        }
    }

    #[test]
    fn a_hidden_connection_says_why_shows_unknown_names_and_keeps_signal_and_channel() {
        let settings = settings_with(Some("wlan0"));
        let f = click_through(egui::vec2(700.0, 1400.0), None, |ui| {
            connection(ui, &hidden_state(), &settings)
        });
        assert!(
            f.has_text(WHY),
            "the reason is the first thing the card says"
        );
        assert!(f.has_text("Try again"));
        // SSID, BSSID and the standard are told as unknown, not as an empty name or a zero address
        assert_eq!(f.texts.iter().filter(|(t, ..)| t == "unknown").count(), 3);
        assert!(!f.has_text("00:00:00:00:00:00"));
        assert!(f.has_text("36 · 5 GHz (5180 MHz)"), "the channel stays");
    }

    #[test]
    fn a_known_connection_has_no_note_no_button_and_its_names() {
        let settings = settings_with(Some("wlan0"));
        let st = UiState {
            connection: Some(conn(1, Band::Ghz5, 5180)),
            ..Default::default()
        };
        let f = click_through(egui::vec2(700.0, 1400.0), None, |ui| {
            connection(ui, &st, &settings)
        });
        assert!(!f.has_text("Try again"));
        assert!(f.has_text("Corp"));
        assert!(!f.has_text("unknown"));
    }

    #[test]
    fn try_again_asks_once_in_either_card_and_the_networks_card_does_not_repeat_the_error() {
        let st = hidden_state();
        let connection_card = settings_with(Some("wlan0"));
        click_through(egui::vec2(700.0, 1400.0), Some("Try again"), |ui| {
            connection(ui, &st, &connection_card)
        });
        assert!(connection_card.lock().unwrap().try_again);

        let networks_card = settings_with(Some("wlan0"));
        let f = click_through(egui::vec2(700.0, 900.0), Some("Try again"), |ui| {
            wifi_networks(ui, &st, &networks_card)
        });
        assert!(networks_card.lock().unwrap().try_again);
        assert!(f.has_text(WHY));
        assert!(
            !f.has_text("scan list: denied"),
            "the reason is said once, in words the person can act on"
        );
        // the other requests stay alone
        let s = networks_card.lock().unwrap();
        assert!(!s.scan_now && !s.check_now);
    }

    #[test]
    fn the_networks_card_keeps_a_plain_scan_error_without_a_button() {
        let settings = settings_with(Some("wlan0"));
        let st = UiState {
            scan_err: Some("scan list: busy".into()),
            ..Default::default()
        };
        let f = click_through(egui::vec2(700.0, 900.0), None, |ui| {
            wifi_networks(ui, &st, &settings)
        });
        assert!(f.has_text("scan list: busy"));
        assert!(!f.has_text("Try again"));
    }
}
