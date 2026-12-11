//! Rolling line graphs and the collapsible section that holds one.
//!
//! A graph has one or two value axes, both from 0 and scaled to the highest value of the window.
//! Lines on the left axis are solid, lines on the right axis dashed, so the axis is never told by
//! colour alone. Every line has an entry in the legend; **clicking the entry hides or shows the
//! line** (the axes then rescale). The state lives in egui's memory, so it lasts while the program
//! runs.

use std::collections::VecDeque;

use eframe::egui::collapsing_header::CollapsingState;
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontFamily, FontId, Id, Pos2, Rect, RichText, Sense, Shape,
    Stroke, Ui, pos2, vec2,
};
use wifi_wabbit_core::models::{TimestampMs, now_ms};
use wifi_wabbit_core::monitor::{
    FAULT_WINDOW_MS, FaultRate, RATE_WINDOW_MS, RateSample, TCP_WINDOW_MS, TcpSample,
};

use crate::theme::*;

// ───────────────────────── Pure helpers ─────────────────────────

/// The step of a 4-interval axis that reaches `max`: the smallest 1 · 2 · 5 × 10ⁿ that is at least
/// `max / 4`, but not below `floor`. The axis then runs from 0 to `4 · step` and every line of the
/// grid is a round number.
pub fn axis_step(max: f64, floor: f64) -> f64 {
    let need = (max / 4.0).max(floor);
    let mut base = 10f64.powf(need.log10().floor());
    loop {
        for m in [1.0, 2.0, 5.0] {
            let step = m * base;
            if step >= need * (1.0 - 1e-9) {
                return step;
            }
        }
        base *= 10.0;
    }
}

/// Axis label: whole numbers from a step of 1 up, one decimal below (steps are 0.5 at the least).
fn axis_label(v: f64, step: f64) -> String {
    if step >= 1.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

/// A value with as many digits as it can use: `1234` → `1234`, `12.345` → `12.3`, `0.04` → `0.04`.
pub fn value_text(v: f64) -> String {
    match v {
        v if v >= 100.0 => format!("{v:.0}"),
        v if v >= 10.0 => format!("{v:.1}"),
        v => format!("{v:.2}"),
    }
}

/// The runs of `points` that are drawn as one line. A tick without a value ends a run, and so does
/// a gap of more than three typical intervals (the program was not sampling): the line is never
/// drawn across a stretch that has nothing in it.
pub fn runs(points: &[(TimestampMs, Option<f64>)]) -> Vec<Vec<(TimestampMs, f64)>> {
    let mut gaps: Vec<i64> = points
        .windows(2)
        .map(|w| w[1].0 - w[0].0)
        .filter(|d| *d > 0)
        .collect();
    gaps.sort_unstable();
    let typical = gaps.get(gaps.len() / 2).copied().unwrap_or(500);
    let limit = (typical * 3).max(1500);
    let mut out = Vec::new();
    let mut cur: Vec<(TimestampMs, f64)> = Vec::new();
    for &(t, v) in points {
        match v {
            Some(v) => {
                if cur.last().is_some_and(|(last, _)| t - last > limit) {
                    out.push(std::mem::take(&mut cur));
                }
                cur.push((t, v));
            }
            None => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Legend entries of the given widths in rows: the first row is `first` wide (the units stand at
/// its ends), the others `full`. An entry wider than its row stands alone.
pub fn wrap_rows(widths: &[f32], first: f32, full: f32) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
    let mut used = 0.0;
    for (i, w) in widths.iter().enumerate() {
        let room = if rows.len() == 1 { first } else { full };
        if !rows.last().is_some_and(Vec::is_empty) && used + w > room {
            rows.push(Vec::new());
            used = 0.0;
        }
        rows.last_mut().unwrap().push(i);
        used += w;
    }
    rows
}

// ───────────────────────── The graph ─────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// What an axis measures. `floor` is the smallest step (so an idle line does not fill the plot).
#[derive(Clone, Copy, Debug)]
pub struct AxisSpec {
    pub unit: &'static str,
    pub floor: f64,
}

#[derive(Clone, Debug)]
pub struct Line {
    /// Key of the line within its graph (the legend toggle is stored under it).
    pub id: &'static str,
    pub label: &'static str,
    pub color: Color32,
    pub side: Side,
    /// `None` = no value at that tick: a gap in the line.
    pub points: Vec<(TimestampMs, Option<f64>)>,
}

pub struct Graph<'a> {
    pub id: &'static str,
    pub window_ms: i64,
    pub left: AxisSpec,
    pub right: Option<AxisSpec>,
    pub lines: &'a [Line],
    /// Why there will be nothing to draw on this platform (shown instead of "waiting …").
    pub unavailable: Option<&'a str>,
    pub tip: &'a str,
}

fn visible_id(graph: &str, line: &str) -> Id {
    Id::unique(("line_visible", graph, line))
}

pub fn is_visible(ctx: &egui::Context, graph: &str, line: &str) -> bool {
    ctx.data(|d| d.get_temp::<bool>(visible_id(graph, line)))
        .unwrap_or(true)
}

pub fn set_visible(ctx: &egui::Context, graph: &str, line: &str, on: bool) {
    ctx.data_mut(|d| d.insert_temp(visible_id(graph, line), on));
}

const ROW: f32 = 17.0;

/// Draws `g`: legend rows, plot with grid and axes, lines, hover values. `height` is the plot's
/// share (with its time axis); the legend comes on top.
pub fn line_graph(ui: &mut Ui, g: &Graph, height: f32) {
    let ctx = ui.ctx().clone();
    let now = now_ms();
    let font = FontId::new(SMALL, FontFamily::Proportional);
    let width = ui.available_width();

    let in_window = |t: TimestampMs| now - t <= g.window_ms;
    let has_data = |l: &Line| l.points.iter().any(|(t, v)| v.is_some() && in_window(*t));
    let vis: Vec<bool> = g
        .lines
        .iter()
        .map(|l| is_visible(&ctx, g.id, l.id))
        .collect();
    let shown = |i: usize| vis[i] && has_data(&g.lines[i]);
    let right_spec = g
        .right
        .filter(|_| (0..g.lines.len()).any(|i| g.lines[i].side == Side::Right && shown(i)));

    // Legend: every line that has data, hidden ones greyed, wrapped into rows.
    let legend: Vec<usize> = (0..g.lines.len())
        .filter(|&i| has_data(&g.lines[i]))
        .collect();
    let painter = ui.painter().clone();
    let galleys: Vec<_> = legend
        .iter()
        .map(|&i| painter.layout_no_wrap(g.lines[i].label.to_string(), font.clone(), MUTED))
        .collect();
    let widths: Vec<f32> = galleys.iter().map(|x| 24.0 + x.size().x + 16.0).collect();
    let unit_w = |s: &str| {
        painter
            .layout_no_wrap(s.to_string(), font.clone(), MUTED)
            .size()
            .x
            + 12.0
    };
    let reserve_l = unit_w(g.left.unit);
    let reserve_r = right_spec.map_or(0.0, |r| unit_w(r.unit));
    let rows = wrap_rows(&widths, (width - reserve_l - reserve_r).max(0.0), width);
    let head_h = rows.len() as f32 * ROW;

    let (rect, resp) = ui.allocate_exact_size(vec2(width, head_h + height), Sense::hover());
    let p = ui.painter_at(rect);

    // Units over their axes.
    p.text(
        pos2(rect.left(), rect.top() + 1.0),
        Align2::LEFT_TOP,
        g.left.unit,
        font.clone(),
        MUTED,
    );
    if let Some(r) = right_spec {
        p.text(
            pos2(rect.right(), rect.top() + 1.0),
            Align2::RIGHT_TOP,
            r.unit,
            font.clone(),
            MUTED,
        );
    }
    // Legend entries: the entry is the toggle.
    for (ri, row) in rows.iter().enumerate() {
        let span = if ri == 0 {
            (rect.left() + reserve_l, rect.right() - reserve_r)
        } else {
            (rect.left(), rect.right())
        };
        let row_w: f32 = row.iter().map(|&k| widths[k]).sum::<f32>() - 16.0;
        let mut x = (span.0 + span.1) / 2.0 - row_w / 2.0;
        for &k in row {
            let l = &g.lines[legend[k]];
            let on = vis[legend[k]];
            let y = rect.top() + ri as f32 * ROW;
            let entry = Rect::from_min_size(pos2(x - 2.0, y), vec2(widths[k] - 12.0, ROW - 1.0));
            let r = ui
                .interact(
                    entry,
                    ui.make_persistent_id(("legend", g.id, l.id)),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand);
            if r.clicked() {
                set_visible(&ctx, g.id, l.id, !on);
                ctx.request_repaint();
            }
            let hovered = r.hovered();
            r.on_hover_text(if on {
                "Click to hide this line"
            } else {
                "Click to show this line"
            });
            let (c, text_c) = if on {
                (l.color, TEXT)
            } else {
                (MUTED.gamma_multiply(0.6), MUTED.gamma_multiply(0.8))
            };
            let ly = y + (ROW - 1.0) / 2.0;
            let line = [pos2(x, ly), pos2(x + 20.0, ly)];
            if l.side == Side::Right {
                p.extend(Shape::dashed_line(&line, Stroke::new(1.5, c), 4.0, 3.0));
            } else {
                p.line_segment(line, Stroke::new(2.0, c));
            }
            let galley = galleys[k].clone();
            let tp = pos2(x + 24.0, y);
            let size = galley.size();
            p.galley(tp, galley, text_c);
            if !on {
                let sy = y + size.y / 2.0;
                p.line_segment(
                    [pos2(tp.x, sy), pos2(tp.x + size.x, sy)],
                    Stroke::new(1.0, text_c),
                );
            }
            if hovered {
                p.line_segment(
                    [pos2(tp.x, y + size.y), pos2(tp.x + size.x, y + size.y)],
                    Stroke::new(1.0, text_c),
                );
            }
            x += widths[k];
        }
    }

    let plot = Rect::from_min_max(
        pos2(rect.left() + 38.0, rect.top() + head_h + 4.0),
        pos2(
            rect.right() - if right_spec.is_some() { 44.0 } else { 4.0 },
            rect.bottom() - 20.0,
        ),
    );
    p.rect_filled(plot, 4.0, Color32::from_rgb(12, 12, 14));

    // Scales: one per axis, both from 0, from the lines that are shown.
    let max_of = |side: Side| {
        (0..g.lines.len())
            .filter(|&i| g.lines[i].side == side && shown(i))
            .flat_map(|i| g.lines[i].points.iter())
            .filter(|(t, _)| in_window(*t))
            .filter_map(|(_, v)| *v)
            .fold(0.0, f64::max)
    };
    let step_l = axis_step(max_of(Side::Left), g.left.floor);
    let step_r = right_spec.map_or(1.0, |r| axis_step(max_of(Side::Right), r.floor));
    let (top_l, top_r) = (step_l * 4.0, step_r * 4.0);
    let y_frac = |f: f64| plot.bottom() - f.clamp(0.0, 1.0) as f32 * plot.height();

    for i in 0..=4 {
        let f = i as f64 / 4.0;
        let y = y_frac(f);
        p.line_segment(
            [pos2(plot.left(), y), pos2(plot.right(), y)],
            Stroke::new(
                1.0,
                CARD_BORDER.gamma_multiply(if i == 0 { 1.0 } else { 0.7 }),
            ),
        );
        p.text(
            pos2(plot.left() - 5.0, y),
            Align2::RIGHT_CENTER,
            axis_label(f * top_l, step_l),
            font.clone(),
            MUTED,
        );
        if right_spec.is_some() {
            p.text(
                pos2(plot.right() + 5.0, y),
                Align2::LEFT_CENTER,
                axis_label(f * top_r, step_r),
                font.clone(),
                MUTED,
            );
        }
    }
    // time axis, as under the RSSI graph
    let ty = plot.bottom() + 3.0;
    for (x, align, text) in [
        (plot.left(), Align2::LEFT_TOP, "2 min ago"),
        (plot.center().x, Align2::CENTER_TOP, "1 min"),
        (plot.right(), Align2::RIGHT_TOP, "now"),
    ] {
        p.text(pos2(x, ty), align, text, font.clone(), MUTED);
    }

    let x_of = |t: TimestampMs| {
        plot.left()
            + ((t - (now - g.window_ms)) as f32 / g.window_ms as f32).clamp(0.0, 1.0) * plot.width()
    };
    let any_shown = (0..g.lines.len()).any(shown);
    if !any_shown {
        let msg = if (0..g.lines.len()).any(|i| has_data(&g.lines[i])) {
            "all lines hidden – click an entry above to show it"
        } else {
            g.unavailable.unwrap_or("waiting for samples …")
        };
        // a long reason wraps inside the plot instead of running out of it
        let galley = p.layout(
            msg.to_string(),
            font,
            MUTED,
            (plot.width() - 16.0).max(40.0),
        );
        let at = plot.center() - galley.size() / 2.0;
        p.galley(at, galley, MUTED);
        return;
    }

    // Right axis first (thin, dashed), the left axis over it.
    let pos_of = |side: Side, t: TimestampMs, v: f64| {
        let top = if side == Side::Left { top_l } else { top_r };
        pos2(x_of(t), y_frac(v / top))
    };
    for side in [Side::Right, Side::Left] {
        for i in (0..g.lines.len()).filter(|&i| g.lines[i].side == side && shown(i)) {
            let l = &g.lines[i];
            let window: Vec<_> = l
                .points
                .iter()
                .filter(|(t, _)| in_window(*t))
                .copied()
                .collect();
            for run in runs(&window) {
                let pts: Vec<Pos2> = run.iter().map(|&(t, v)| pos_of(side, t, v)).collect();
                match (pts.as_slice(), side) {
                    ([one], _) => {
                        p.circle_filled(*one, 2.5, l.color);
                    }
                    (_, Side::Right) => {
                        p.extend(Shape::dashed_line(
                            &pts,
                            Stroke::new(1.2, l.color.gamma_multiply(0.8)),
                            5.0,
                            3.0,
                        ));
                    }
                    _ => {
                        p.add(Shape::line(pts, Stroke::new(2.0, l.color)));
                    }
                }
            }
        }
    }

    // Hover: the tick nearest to the cursor, with the value of every line shown.
    let in_plot = resp.hover_pos().is_some_and(|h| plot.contains(h));
    let hovered: Option<TimestampMs> =
        resp.hover_pos()
            .filter(|h| plot.contains(*h))
            .and_then(|h| {
                (0..g.lines.len())
                    .filter(|&i| shown(i))
                    .flat_map(|i| g.lines[i].points.iter())
                    .filter(|(t, v)| v.is_some() && in_window(*t))
                    .map(|(t, _)| *t)
                    .min_by(|a, b| (x_of(*a) - h.x).abs().total_cmp(&(x_of(*b) - h.x).abs()))
            });
    let value_at = |l: &Line, t: TimestampMs| {
        l.points
            .iter()
            .find(|(pt, _)| *pt == t)
            .and_then(|(_, v)| *v)
    };
    if let Some(t) = hovered {
        let x = x_of(t);
        p.line_segment(
            [pos2(x, plot.top()), pos2(x, plot.bottom())],
            Stroke::new(1.0, TEXT.gamma_multiply(0.5)),
        );
        for i in (0..g.lines.len()).filter(|&i| shown(i)) {
            let l = &g.lines[i];
            if let Some(v) = value_at(l, t) {
                p.circle_stroke(pos_of(l.side, t, v), 4.5, Stroke::new(1.5, l.color));
            }
        }
    }
    if in_plot {
        let max = (ctx.content_rect().width() - 32.0).clamp(160.0, 380.0);
        resp.on_hover_ui_at_pointer(|ui| {
            ui.set_max_width(max);
            if let Some(t) = hovered {
                for i in (0..g.lines.len()).filter(|&i| shown(i)) {
                    let l = &g.lines[i];
                    let unit = match l.side {
                        Side::Left => g.left.unit,
                        Side::Right => g.right.map_or("", |r| r.unit),
                    };
                    let text = match value_at(l, t) {
                        Some(v) => format!("{} {} {unit}", l.label, value_text(v)),
                        None => format!("{} –", l.label),
                    };
                    ui.label(RichText::new(text).strong().color(l.color));
                }
                ui.label(muted(format!("{} s ago", (now - t).max(0) / 1000)));
                ui.separator();
            }
            ui.add(egui::Label::new(g.tip).wrap());
        });
    }
}

// ───────────────────────── The data-rate graph ─────────────────────────

/// Explains the data-rate graph (hint of its heading and hover text).
pub const RATE_TIP: &str = "Data rate of this adapter over the last 2 minutes, one point per reading, from its byte and packet counters \
(difference between two readings). All traffic of this computer on the adapter counts; it is not a speed test, and the graph is \
flat at 0 when idle. Passive: it creates no traffic of its own.\n\
Solid lines, left axis: Mbit/s – Down (received) and Up (sent). Dashed lines, right axis: packets per second. \
Both axes scale themselves to the highest value in the window. Click an entry above the graph to hide or show its line.\n\
Many small packets at a low Mbit/s (right axis high, left low) mean a chatty or busy network – acknowledgements, voice, \
broadcasts; few large ones mean bulk transfer. Packets are counted as the system counts them (including broadcast and multicast).";

const RATE_ID: &str = "rate";

/// The four lines of the data-rate graph: Down and Up in Mbit/s, their packets per second.
pub fn rate_lines(data: &VecDeque<RateSample>) -> Vec<Line> {
    let line = |id, label, color, side, get: &dyn Fn(&RateSample) -> Option<f64>| Line {
        id,
        label,
        color,
        side,
        points: data.iter().map(|s| (s.ts, get(s))).collect(),
    };
    vec![
        line("down", "Down", PASSIVE, Side::Left, &|s| {
            Some(s.rx_bps / 1e6)
        }),
        line("up", "Up", RATE_UP, Side::Left, &|s| Some(s.tx_bps / 1e6)),
        line("down_pkts", "Down pkts", PASSIVE, Side::Right, &|s| {
            s.rx_pps
        }),
        line("up_pkts", "Up pkts", RATE_UP, Side::Right, &|s| s.tx_pps),
    ]
}

/// `counted` = the platform has byte counters at all.
pub fn rate_graph(ui: &mut Ui, data: &VecDeque<RateSample>, counted: bool, height: f32) {
    let lines = rate_lines(data);
    line_graph(
        ui,
        &Graph {
            id: RATE_ID,
            window_ms: RATE_WINDOW_MS,
            left: AxisSpec {
                unit: "Mbit/s",
                floor: 0.5,
            },
            right: Some(AxisSpec {
                unit: "packets/s",
                floor: 10.0,
            }),
            lines: &lines,
            unavailable: (!counted).then_some("not measurable: no counters on this platform"),
            tip: RATE_TIP,
        },
        height,
    );
}

/// The latest reading, for the header of a collapsed section.
pub fn rate_summary(data: &VecDeque<RateSample>) -> Vec<(String, Color32)> {
    match data.back() {
        Some(s) => vec![
            (format!("Down {}", value_text(s.rx_bps / 1e6)), PASSIVE),
            (format!("Up {} Mbit/s", value_text(s.tx_bps / 1e6)), RATE_UP),
        ],
        None => vec![("no data yet".into(), MUTED)],
    }
}

/// The latest signal value, for the header of a collapsed section.
pub fn rssi_summary(data: &VecDeque<(TimestampMs, i16)>) -> Vec<(String, Color32)> {
    match data.back() {
        Some(&(_, v)) => vec![(format!("{v} dBm · {}", rssi_quality(v)), rssi_color(v))],
        None => vec![("no data yet".into(), MUTED)],
    }
}

// ───────────────────────── The errors graph ─────────────────────────

/// Explains the errors graph (hint of its heading and hover text).
pub const FAULT_TIP: &str = "How often the link had trouble, per second, over the last 2 minutes – from the adapter's counters, so passive. \
It is flat at 0 on a healthy link; look for spikes, and for what they line up with in the other graphs.\n\
Retries: frames the adapter had to send again because no acknowledgement came – the classic sign of a weak or disturbed radio link. \
Beacon loss: beacons from the access point that were missed. Errors and Drops: received and sent packets together that the \
adapter or the driver reported as faulty or threw away.\n\
Retries and beacon loss are counted by the kernel per association (Linux only) and start again after a roam: the tick of the roam \
has no value instead of a false one. Windows has no retry counter; Android has none of these counters. \
Click an entry above the graph to hide or show its line.";

const FAULT_ID: &str = "faults";

/// The lines of the errors graph. Retries stand on the left axis, the rarer events on the right
/// one – where the platform has no retry counter they all share the left axis.
pub fn fault_lines(data: &VecDeque<FaultRate>) -> Vec<Line> {
    let has_retries = data.iter().any(|s| s.retries.is_some());
    let rest = if has_retries { Side::Right } else { Side::Left };
    let line = |id, label, color, side, get: &dyn Fn(&FaultRate) -> Option<f64>| Line {
        id,
        label,
        color,
        side,
        points: data.iter().map(|s| (s.ts, get(s))).collect(),
    };
    vec![
        line("retries", "Retries", FAULT_RETRIES, Side::Left, &|s| {
            s.retries
        }),
        line("beacon_loss", "Beacon loss", FAULT_BEACON, rest, &|s| {
            s.beacon_loss
        }),
        line("errors", "Errors", FAULT_ERRORS, rest, &|s| s.errors),
        line("drops", "Drops", FAULT_DROPS, rest, &|s| s.drops),
    ]
}

/// `unavailable`: why there is nothing to show on this platform, if that is so.
pub fn fault_graph(
    ui: &mut Ui,
    data: &VecDeque<FaultRate>,
    unavailable: Option<&str>,
    height: f32,
) {
    let lines = fault_lines(data);
    let has_retries = data.iter().any(|s| s.retries.is_some());
    line_graph(
        ui,
        &Graph {
            id: FAULT_ID,
            window_ms: FAULT_WINDOW_MS,
            left: AxisSpec {
                unit: if has_retries { "retries/s" } else { "events/s" },
                floor: 1.0,
            },
            right: has_retries.then_some(AxisSpec {
                unit: "events/s",
                floor: 1.0,
            }),
            lines: &lines,
            unavailable,
            tip: FAULT_TIP,
        },
        height,
    );
}

/// The latest reading, for the header of a collapsed section.
pub fn fault_summary(data: &VecDeque<FaultRate>) -> Vec<(String, Color32)> {
    let Some(s) = data.back() else {
        return vec![("no data yet".into(), MUTED)];
    };
    let all = [
        ("Retries", s.retries, FAULT_RETRIES),
        ("Beacon loss", s.beacon_loss, FAULT_BEACON),
        ("Errors", s.errors, FAULT_ERRORS),
        ("Drops", s.drops, FAULT_DROPS),
    ];
    let mut out: Vec<_> = all
        .into_iter()
        .filter_map(|(name, v, c)| v.map(|v| (format!("{name} {}", value_text(v)), c)))
        .collect();
    match out.last_mut() {
        Some(last) => last.0 += " /s",
        None => out.push(("no data yet".into(), MUTED)),
    }
    out
}

// ───────────────────────── The TCP graph ─────────────────────────

/// Explains the TCP graph (hint of its heading and hover text).
pub const TCP_GRAPH_TIP: &str = "What the TCP connections of this computer over this adapter experience, over the last 2 minutes – \
from the operating system's own TCP statistics, so passive: nothing is sent for it.\n\
Round-trip time (left axis, solid): how long a packet and its acknowledgement need, the median of the connections that were active. \
It covers the whole path to the servers you use, not just the Wi-Fi hop – a rise together with the retries in the Errors graph points at the radio, \
a rise alone at the network behind it.\n\
Retransmissions (right axis, dashed): the share of the segments sent in the last 10 s that had to be sent again, in per cent; \
it only appears once there are at least 20 segments.\n\
A gap in a line means nothing was measurable at that moment (no TCP traffic). Click an entry above the graph to hide or show its line.";

const TCP_ID: &str = "tcp";

/// The two lines of the TCP graph: round-trip time (ms) and retransmissions (%).
pub fn tcp_lines(data: &VecDeque<TcpSample>) -> Vec<Line> {
    let line = |id, label, color, side, get: &dyn Fn(&TcpSample) -> Option<f64>| Line {
        id,
        label,
        color,
        side,
        points: data.iter().map(|s| (s.ts, get(s))).collect(),
    };
    vec![
        line("rtt", "Round trip", TCP_RTT, Side::Left, &|s| s.rtt_ms),
        line(
            "retrans",
            "Retransmissions",
            TCP_RETRANS,
            Side::Right,
            &|s| s.retrans_pct,
        ),
    ]
}

/// `unavailable`: why there is nothing to show, if the platform cannot measure it.
pub fn tcp_graph(ui: &mut Ui, data: &VecDeque<TcpSample>, unavailable: Option<&str>, height: f32) {
    let lines = tcp_lines(data);
    line_graph(
        ui,
        &Graph {
            id: TCP_ID,
            window_ms: TCP_WINDOW_MS,
            left: AxisSpec {
                unit: "ms",
                floor: 5.0,
            },
            right: Some(AxisSpec {
                unit: "%",
                floor: 0.5,
            }),
            lines: &lines,
            unavailable,
            tip: TCP_GRAPH_TIP,
        },
        height,
    );
}

/// The latest reading, for the header of a collapsed section.
pub fn tcp_summary(data: &VecDeque<TcpSample>, measurable: bool) -> Vec<(String, Color32)> {
    let Some(s) = data.back() else {
        return vec![("no data yet".into(), MUTED)];
    };
    if !measurable {
        return vec![("not measurable".into(), MUTED)];
    }
    let mut out = Vec::new();
    if let Some(v) = s.rtt_ms {
        out.push((format!("Round trip {} ms", value_text(v)), TCP_RTT));
    }
    if let Some(v) = s.retrans_pct {
        out.push((format!("Retransmissions {} %", value_text(v)), TCP_RETRANS));
    }
    if out.is_empty() {
        out.push(("no TCP traffic".into(), MUTED));
    }
    out
}

// ───────────────────────── The collapsible section ─────────────────────────

/// A heading with a triangle; clicking the triangle, the title or the values toggles the body.
/// While collapsed, `summary` (the latest values, in the colours of their lines) stands behind the
/// title, so a closed graph still tells its numbers. `tip` explains the title on hover.
pub fn section(
    ui: &mut Ui,
    id: &str,
    title: &str,
    tip: &str,
    default_open: bool,
    summary: &[(String, Color32)],
    body: impl FnOnce(&mut Ui),
) {
    let sid = ui.make_persistent_id(("graph_section", id));
    let mut state = CollapsingState::load_with_default_open(ui.ctx(), sid, default_open);
    let open = state.is_open();
    let mut clicked = false;
    ui.horizontal_wrapped(|ui| {
        let (rect, arrow) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::click());
        let c = rect.center();
        let t = state.openness(ui.ctx());
        // pointing right when closed, down when open
        let (a, b, d) = (vec2(-3.0, -4.5), vec2(-3.0, 4.5), vec2(4.5, 0.0));
        let (a2, b2, d2) = (vec2(-4.5, -3.0), vec2(4.5, -3.0), vec2(0.0, 4.5));
        let mix = |p: egui::Vec2, q: egui::Vec2| p + (q - p) * t;
        ui.painter().add(Shape::convex_polygon(
            vec![c + mix(a, a2), c + mix(b, b2), c + mix(d, d2)],
            MUTED,
            Stroke::NONE,
        ));
        clicked |= arrow.clicked();
        clicked |= hint_label_resp(ui, title, Some(tip)).clicked();
        if !open {
            for (text, color) in summary {
                clicked |= ui
                    .add(egui::Label::new(RichText::new(text).color(*color)).sense(Sense::click()))
                    .clicked();
            }
        }
    });
    if clicked {
        state.toggle(ui);
    }
    state.show_body_unindented(ui, body);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    /// Runs `add` in a 420-point-wide window for a few frames; the texts of the last frame.
    fn texts_of(ctx: &egui::Context, width: f32, mut add: impl FnMut(&mut Ui)) -> Vec<String> {
        let mut shapes = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 600.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| add(ui));
            out.textures_delta.clear();
            shapes = out.shapes;
        }
        drawn_texts(&shapes)
    }

    fn ctx() -> egui::Context {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        ctx
    }

    fn graph_texts(data: &VecDeque<RateSample>, counted: bool) -> Vec<String> {
        texts_of(&ctx(), 420.0, |ui| rate_graph(ui, data, counted, 110.0))
    }

    fn rates(n: i64, mbit: f64, pps: Option<f64>) -> VecDeque<RateSample> {
        let now = now_ms();
        (0..n)
            .map(|i| RateSample {
                ts: now - (n - 1 - i) * 500,
                rx_bps: mbit * 1e6,
                tx_bps: mbit * 0.25e6,
                rx_pps: pps,
                tx_pps: pps.map(|p| p / 4.0),
            })
            .collect()
    }

    fn has(t: &[String], want: &str) -> bool {
        t.iter().any(|x| x == want)
    }

    #[test]
    fn the_axes_of_the_rate_graph_are_round_numbers_from_zero() {
        // 4 Mbit/s and 600 packets/s: steps 1 and 200
        let t = graph_texts(&rates(20, 4.0, Some(600.0)), true);
        for want in ["0", "1", "2", "3", "4", "200", "400", "600", "800"] {
            assert!(has(&t, want), "{want} in {t:?}");
        }
        for want in ["Mbit/s", "packets/s", "Down", "Up", "Down pkts", "Up pkts"] {
            assert!(has(&t, want), "{want} in {t:?}");
        }
        // idle: the smallest axes, 0.5 Mbit/s and 10 packets/s per step
        let t = graph_texts(&rates(20, 0.0, Some(0.0)), true);
        for want in ["0.5", "1.0", "1.5", "2.0", "10", "20", "30", "40"] {
            assert!(has(&t, want), "{want} in {t:?}");
        }
    }

    #[test]
    fn without_packet_counters_the_right_axis_and_its_entries_are_gone() {
        let t = graph_texts(&rates(20, 4.0, None), true);
        assert!(
            has(&t, "Mbit/s") && has(&t, "Down") && has(&t, "Up"),
            "{t:?}"
        );
        assert!(!has(&t, "packets/s"), "{t:?}");
        assert!(!has(&t, "Down pkts") && !has(&t, "Up pkts"), "{t:?}");
    }

    #[test]
    fn the_rate_graph_says_why_it_is_empty() {
        let few = graph_texts(&rates(0, 4.0, Some(100.0)), true);
        assert!(has(&few, "waiting for samples …"), "{few:?}");
        let none = graph_texts(&VecDeque::new(), false);
        assert!(
            none.iter().any(|x| x.starts_with("not measurable")),
            "{none:?}"
        );
    }

    #[test]
    fn a_hidden_line_stays_in_the_legend_and_the_axes_follow_the_lines_that_are_shown() {
        let ctx = ctx();
        let data = rates(20, 4.0, Some(600.0));
        let before = texts_of(&ctx, 420.0, |ui| rate_graph(ui, &data, true, 110.0));
        assert!(has(&before, "4"), "{before:?}"); // 4 Mbit/s: the top of the left axis
        // hide Down (4 Mbit/s): Up peaks at 1 Mbit/s, so the axis shrinks to 0.5 per step
        set_visible(&ctx, RATE_ID, "down", false);
        let after = texts_of(&ctx, 420.0, |ui| rate_graph(ui, &data, true, 110.0));
        assert!(has(&after, "Down"), "the entry stays: {after:?}");
        assert!(!has(&after, "4"), "{after:?}");
        assert!(has(&after, "0.5") && has(&after, "2.0"), "{after:?}");
        // hide everything that has data: a note says how to get a line back
        for l in ["down", "up", "down_pkts", "up_pkts"] {
            set_visible(&ctx, RATE_ID, l, false);
        }
        let none = texts_of(&ctx, 420.0, |ui| rate_graph(ui, &data, true, 110.0));
        assert!(
            none.iter().any(|x| x.starts_with("all lines hidden")),
            "{none:?}"
        );
        assert!(has(&none, "Down") && has(&none, "Up pkts"), "{none:?}");
    }

    #[test]
    fn a_narrow_graph_wraps_its_legend_instead_of_dropping_it() {
        let data = rates(20, 4.0, Some(600.0));
        for width in [420.0, 230.0] {
            let t = texts_of(&ctx(), width, |ui| rate_graph(ui, &data, true, 110.0));
            for want in ["Down", "Up", "Down pkts", "Up pkts"] {
                assert!(has(&t, want), "{want} at {width}: {t:?}");
            }
        }
    }

    fn faults(n: i64, retries: Option<f64>) -> VecDeque<FaultRate> {
        let now = now_ms();
        (0..n)
            .map(|i| FaultRate {
                ts: now - (n - 1 - i) * 500,
                retries,
                beacon_loss: retries.map(|r| r / 100.0),
                errors: Some(2.0),
                drops: Some(0.0),
            })
            .collect()
    }

    fn fault_texts(data: &VecDeque<FaultRate>, unavailable: Option<&str>) -> Vec<String> {
        texts_of(&ctx(), 420.0, |ui| {
            fault_graph(ui, data, unavailable, 110.0)
        })
    }

    #[test]
    fn retries_have_their_own_axis_and_the_rarer_events_share_the_other_one() {
        let t = fault_texts(&faults(20, Some(40.0)), None);
        for want in [
            "retries/s",
            "events/s",
            "Retries",
            "Beacon loss",
            "Errors",
            "Drops",
        ] {
            assert!(has(&t, want), "{want} in {t:?}");
        }
        // retries peak at 40/s: steps of 10; the events peak at 2/s: steps of 1
        for want in ["10", "20", "30", "40", "1", "2", "3", "4"] {
            assert!(has(&t, want), "{want} in {t:?}");
        }
    }

    #[test]
    fn without_a_retry_counter_everything_shares_the_one_axis() {
        // Windows: errors and drops only
        let t = fault_texts(&faults(20, None), None);
        assert!(has(&t, "events/s") && !has(&t, "retries/s"), "{t:?}");
        assert!(has(&t, "Errors") && has(&t, "Drops"), "{t:?}");
        assert!(!has(&t, "Retries") && !has(&t, "Beacon loss"), "{t:?}");
        // one unit label: there is no right axis
        assert_eq!(t.iter().filter(|x| *x == "events/s").count(), 1, "{t:?}");
    }

    #[test]
    fn the_errors_graph_says_why_it_is_empty() {
        let t = fault_texts(&VecDeque::new(), Some("not measurable: none here"));
        assert!(has(&t, "not measurable: none here"), "{t:?}");
        let t = fault_texts(&VecDeque::new(), None);
        assert!(has(&t, "waiting for samples …"), "{t:?}");
    }

    #[test]
    fn the_summary_of_the_errors_names_what_is_there() {
        let s = fault_summary(&faults(3, Some(12.0)));
        let texts: Vec<_> = s.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Retries 12.0",
                "Beacon loss 0.12",
                "Errors 2.00",
                "Drops 0.00 /s"
            ]
        );
        let w = fault_summary(&faults(3, None));
        let texts: Vec<_> = w.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(texts, ["Errors 2.00", "Drops 0.00 /s"]);
        assert_eq!(fault_summary(&VecDeque::new())[0].0, "no data yet");
    }

    fn tcp(n: i64, rtt: Option<f64>, retrans: Option<f64>) -> VecDeque<TcpSample> {
        let now = now_ms();
        (0..n)
            .map(|i| TcpSample {
                ts: now - (n - 1 - i) * 500,
                rtt_ms: rtt,
                retrans_pct: retrans,
                connections: Some(3),
            })
            .collect()
    }

    fn tcp_texts(data: &VecDeque<TcpSample>, unavailable: Option<&str>) -> Vec<String> {
        texts_of(&ctx(), 420.0, |ui| tcp_graph(ui, data, unavailable, 110.0))
    }

    #[test]
    fn the_tcp_graph_has_milliseconds_on_the_left_and_per_cent_on_the_right() {
        // 23 ms → steps of 10 (floor 5, 23/4 = 5.75); 1.8 % → steps of 0.5
        let t = tcp_texts(&tcp(20, Some(23.0), Some(1.8)), None);
        for want in [
            "ms",
            "%",
            "Round trip",
            "Retransmissions",
            "10",
            "20",
            "30",
            "40",
            "0.5",
            "1.0",
            "1.5",
            "2.0",
        ] {
            assert!(has(&t, want), "{want} in {t:?}");
        }
    }

    #[test]
    fn a_tcp_line_without_values_is_not_in_the_legend() {
        // too little traffic for a percentage: only the round trip
        let t = tcp_texts(&tcp(20, Some(23.0), None), None);
        assert!(
            has(&t, "Round trip") && !has(&t, "Retransmissions"),
            "{t:?}"
        );
        assert!(!has(&t, "%"), "no right axis without a line on it: {t:?}");
    }

    #[test]
    fn the_tcp_graph_gives_the_reason_when_nothing_was_measurable() {
        let note = "Windows lets only administrators read the round-trip time and retransmits of TCP connections. \
Start wifi-wabbit with \"Run as administrator\" to measure them (nothing is sent either way).";
        let t = tcp_texts(&tcp(20, None, None), Some(note));
        assert!(has(&t, note), "{t:?}");
        let t = tcp_texts(&VecDeque::new(), Some("no TCP traffic in this window"));
        assert!(has(&t, "no TCP traffic in this window"), "{t:?}");
    }

    #[test]
    fn the_tcp_summary_names_the_latest_values_or_the_reason() {
        let s = tcp_summary(&tcp(3, Some(23.4), Some(0.5)), true);
        let t: Vec<_> = s.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(t, ["Round trip 23.4 ms", "Retransmissions 0.50 %"]);
        let s = tcp_summary(&tcp(3, None, None), true);
        assert_eq!(s[0].0, "no TCP traffic");
        assert_eq!(
            tcp_summary(&tcp(3, None, None), false)[0].0,
            "not measurable"
        );
        assert_eq!(tcp_summary(&VecDeque::new(), true)[0].0, "no data yet");
    }

    #[test]
    fn a_gap_in_the_tcp_values_is_not_bridged() {
        // the connection was idle for 5 ticks in the middle: two runs, not one line
        let pts: Vec<(TimestampMs, Option<f64>)> = (0..15)
            .map(|i| {
                (
                    i * 500,
                    if (5..10).contains(&i) {
                        None
                    } else {
                        Some(20.0)
                    },
                )
            })
            .collect();
        assert_eq!(runs(&pts).len(), 2);
    }

    #[test]
    fn an_axis_step_is_the_smallest_1_2_5_that_reaches_the_maximum() {
        assert_eq!(axis_step(0.0, 0.5), 0.5);
        assert_eq!(axis_step(2.0, 0.5), 0.5); // 4 × 0.5 = 2 reaches 2
        assert_eq!(axis_step(2.1, 0.5), 1.0);
        assert_eq!(axis_step(4.0, 0.5), 1.0);
        assert_eq!(axis_step(4.1, 0.5), 2.0);
        assert_eq!(axis_step(18.0, 0.5), 5.0);
        assert_eq!(axis_step(940.0, 0.5), 500.0);
        assert_eq!(axis_step(2400.0, 0.5), 1000.0);
        assert_eq!(axis_step(600.0, 10.0), 200.0);
        assert_eq!(axis_step(0.0, 10.0), 10.0);
        assert_eq!(axis_step(1e7, 10.0), 5e6);
    }

    #[test]
    fn a_missing_value_or_a_long_gap_ends_a_line() {
        let p = |t, v| (t, v);
        let pts = [
            p(0, Some(1.0)),
            p(500, Some(2.0)),
            p(1000, None),
            p(1500, Some(3.0)),
            p(2000, Some(4.0)),
            p(9000, Some(5.0)), // nothing was sampled for 7 s
        ];
        let r = runs(&pts);
        assert_eq!(
            r,
            vec![
                vec![(0, 1.0), (500, 2.0)],
                vec![(1500, 3.0), (2000, 4.0)],
                vec![(9000, 5.0)]
            ]
        );
        assert!(runs(&[]).is_empty());
        assert!(runs(&[p(0, None), p(500, None)]).is_empty());
        // a slow poll (5 s) is not a gap
        let slow = [p(0, Some(1.0)), p(5000, Some(2.0)), p(10_000, Some(3.0))];
        assert_eq!(runs(&slow).len(), 1);
    }

    #[test]
    fn legend_entries_wrap_into_rows() {
        // the first row is narrower (the units stand at its ends)
        assert_eq!(
            wrap_rows(&[80.0, 80.0, 80.0], 170.0, 250.0),
            vec![vec![0, 1], vec![2]]
        );
        assert_eq!(wrap_rows(&[80.0, 80.0], 250.0, 250.0), vec![vec![0, 1]]);
        // an entry wider than the row stands alone, nothing is lost
        assert_eq!(
            wrap_rows(&[300.0, 50.0], 100.0, 100.0),
            vec![vec![0], vec![1]]
        );
        assert_eq!(wrap_rows(&[], 100.0, 100.0), vec![Vec::<usize>::new()]);
    }

    #[test]
    fn the_summary_of_a_collapsed_section_is_the_latest_reading() {
        let s = rate_summary(&rates(5, 4.0, Some(600.0)));
        assert_eq!(s[0].0, "Down 4.00");
        assert_eq!(s[1].0, "Up 1.00 Mbit/s");
        assert_eq!((s[0].1, s[1].1), (PASSIVE, RATE_UP));
        assert_eq!(rate_summary(&VecDeque::new())[0].0, "no data yet");
        let r: VecDeque<_> = [(1, -61_i16)].into();
        assert_eq!(rssi_summary(&r)[0].0, "-61 dBm · fair");
        assert_eq!(rssi_summary(&VecDeque::new())[0].0, "no data yet");
    }

    #[test]
    fn a_collapsed_section_shows_its_values_and_not_its_body_an_open_one_the_body() {
        let summary = [("Down 4.00".to_string(), PASSIVE)];
        for (open, body_shown) in [(false, false), (true, true)] {
            let mut ran = false;
            let t = texts_of(&ctx(), 420.0, |ui| {
                ran = false;
                section(ui, "test", "Data rate", "tip", open, &summary, |ui| {
                    ran = true;
                    ui.label("BODY");
                });
            });
            assert_eq!(ran, body_shown, "open = {open}");
            assert_eq!(has(&t, "BODY"), body_shown, "{t:?}");
            assert!(has(&t, "Data rate"), "{t:?}");
            // the values stand behind the title only while the section is closed
            assert_eq!(has(&t, "Down 4.00"), !open, "open = {open}: {t:?}");
        }
    }

    /// Frames with a click at `pos`: move, press, release. Returns the shapes of the last frame.
    fn click(
        ctx: &egui::Context,
        pos: Pos2,
        mut add: impl FnMut(&mut Ui),
    ) -> Vec<egui::epaint::ClippedShape> {
        let mut last = Vec::new();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let frames = [
            vec![egui::Event::PointerMoved(pos)],
            vec![button(true)],
            vec![button(false)],
            vec![],
        ];
        for events in frames {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| add(ui));
            out.textures_delta.clear();
            last = out.shapes;
        }
        last
    }

    fn text_centre(shapes: &[egui::epaint::ClippedShape], text: &str) -> Pos2 {
        fn walk(s: &egui::Shape, text: &str) -> Option<Pos2> {
            match s {
                egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, text)),
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.pos + t.galley.size() / 2.0)
                }
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|c| walk(&c.shape, text))
            .unwrap_or_else(|| panic!("no text {text:?}"))
    }

    #[test]
    fn clicking_a_legend_entry_hides_the_line_and_clicking_it_again_shows_it() {
        let ctx = ctx();
        let data = rates(20, 4.0, Some(600.0));
        let draw = |ui: &mut Ui| rate_graph(ui, &data, true, 110.0);
        let first = texts_of(&ctx, 420.0, draw);
        assert!(has(&first, "4"));
        // find the entry on screen: draw once more and take the position of its text
        let shapes = click(&ctx, Pos2::ZERO, draw);
        let at = text_centre(&shapes, "Down");
        assert!(is_visible(&ctx, RATE_ID, "down"));
        click(&ctx, at, draw);
        assert!(!is_visible(&ctx, RATE_ID, "down"), "the click must hide it");
        let t = texts_of(&ctx, 420.0, draw);
        assert!(has(&t, "Down") && !has(&t, "4"), "{t:?}");
        click(&ctx, at, draw);
        assert!(
            is_visible(&ctx, RATE_ID, "down"),
            "the second click shows it"
        );
    }

    #[test]
    fn clicking_the_title_of_a_section_opens_and_closes_it() {
        use std::cell::Cell;
        let ctx = ctx();
        let body = Cell::new(false);
        let mut draw = |ui: &mut Ui| {
            body.set(false);
            section(ui, "toggle", "Errors", "tip", false, &[], |ui| {
                body.set(true);
                ui.label("BODY");
            });
        };
        let shapes = click(&ctx, Pos2::ZERO, &mut draw);
        let at = text_centre(&shapes, "Errors");
        assert!(!body.get());
        click(&ctx, at, &mut draw);
        assert!(body.get(), "one click opens it");
        click(&ctx, at, &mut draw);
        // the closing animation may still show the body for a few frames; give it time
        for _ in 0..30 {
            texts_of(&ctx, 420.0, &mut draw);
        }
        assert!(!body.get(), "the second click closes it");
    }
}
