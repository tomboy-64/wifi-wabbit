//! Shared look. Color separates the two axes (ARCHITECTURE.md H1):
//! **blue = passive** (observes only), **orange = active** (generates traffic).
//!
//! Readability rules (ARCHITECTURE.md H1 "Responsive layout"):
//! * No text below [`SMALL`] points. egui's own `Small` style is 9 pt, which is
//!   why [`apply`] replaces the whole type scale; `.small()` is therefore safe to use.
//! * Content adapts to the width of the *card* it sits in (see [`kv_table`]),
//!   not to the window, so it also works in a narrow column of a wide window.

use std::collections::VecDeque;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, Pos2,
    Rect, Response, RichText, Sense, Shape, Stroke, TextStyle, Ui, pos2, vec2,
};
use wifi_wabbit_core::models::{Feature, TimestampMs, now_ms};
use wifi_wabbit_core::monitor::{ProbeState, RATE_WINDOW_MS, RSSI_WINDOW_MS, RateSample};

pub const BG: Color32 = Color32::from_rgb(17, 17, 17); // like NetHawk theme-color #111111
pub const CARD: Color32 = Color32::from_rgb(28, 30, 34);
pub const CARD_BORDER: Color32 = Color32::from_rgb(52, 56, 64);
pub const TEXT: Color32 = Color32::from_rgb(226, 228, 232);
pub const MUTED: Color32 = Color32::from_rgb(140, 146, 156);
pub const PASSIVE: Color32 = Color32::from_rgb(86, 168, 255);
pub const ACTIVE: Color32 = Color32::from_rgb(255, 166, 64);
pub const OK: Color32 = Color32::from_rgb(76, 200, 120);
pub const BAD: Color32 = Color32::from_rgb(235, 80, 80);
pub const WARN: Color32 = Color32::from_rgb(240, 192, 64);
/// Download (rx) is [`PASSIVE`] blue, upload (tx) this pink: two lines that stay apart for
/// everyone, and neither is a status colour.
pub const RATE_UP: Color32 = Color32::from_rgb(232, 138, 214);

// ───────────────────────── Type scale (points) ─────────────────────────

/// Smallest text anywhere (table headers, axis labels, hints).
pub const SMALL: f32 = 13.5;
pub const BODY: f32 = 15.0;
pub const MONO: f32 = 14.5;
pub const HEADING: f32 = 20.0;

/// Key/value lists switch from two columns to stacked rows below this card width.
const KV_STACK_BELOW: f32 = 300.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Passive,
    Active,
}

pub fn apply(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.extreme_bg_color = Color32::from_rgb(12, 12, 14);
    v.override_text_color = Some(TEXT);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, CARD_BORDER);
    v.selection.bg_fill = Color32::from_rgb(40, 90, 150);
    ctx.set_visuals(v);

    ctx.global_style_mut(|s| {
        s.text_styles = [
            (
                TextStyle::Small,
                FontId::new(SMALL, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(BODY, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(BODY, FontFamily::Proportional),
            ),
            (
                TextStyle::Heading,
                FontId::new(HEADING, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(MONO, FontFamily::Monospace),
            ),
        ]
        .into();
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.interact_size.y = 30.0; // finger-friendly on Android
        s.spacing.button_padding = vec2(10.0, 6.0);
    });
}

pub fn card(ui: &mut Ui, title: &str, axis: Option<Axis>, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, CARD_BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(title).strong().size(16.0));
                match axis {
                    Some(Axis::Passive) => badge(ui, "PASSIVE", PASSIVE),
                    Some(Axis::Active) => badge(ui, "ACTIVE", ACTIVE),
                    None => {}
                }
            });
            ui.add_space(4.0);
            add(ui);
        });
}

/// Pill label. A single allocated widget, so a wrapping row moves it to the next
/// line as a whole instead of clipping it at the window edge; if even a full row is
/// too narrow, its own text wraps (still fully visible).
pub fn badge(ui: &mut Ui, text: &str, color: Color32) {
    const PAD_X: f32 = 7.0;
    const PAD_Y: f32 = 2.0;
    let wrap = (ui.max_rect().width() - 2.0 * PAD_X - 4.0).max(40.0);
    let galley = ui.painter().layout(
        text.to_string(),
        FontId::new(SMALL, FontFamily::Proportional),
        color,
        wrap,
    );
    let size = galley.size() + vec2(2.0 * PAD_X, 2.0 * PAD_Y);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0, color),
        egui::StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.min + vec2(PAD_X, PAD_Y), galley, color);
}

pub fn dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 4.5, color);
}

pub fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).color(MUTED)
}

/// Placeholder for values that are **not measurable** on this platform.
pub fn na() -> RichText {
    RichText::new("not measurable").italics().color(MUTED)
}

/// A value that was measured and is empty ("none"). Deliberately not italic,
/// so it looks different from [`na`]. `warn` = the absence is a problem.
pub fn none(warn: bool) -> RichText {
    RichText::new("none").color(if warn { WARN } else { MUTED })
}

// ───────────────────────── Key/value lists ─────────────────────────

/// One row of a [`kv_table`]. The value is drawn by a closure so it can be a
/// plain text, a progress bar, chips …
pub struct Row<'a> {
    key: &'a str,
    tip: Option<&'a str>,
    add: Box<dyn FnOnce(&mut Ui) + 'a>,
}

impl<'a> Row<'a> {
    pub fn new(key: &'a str, add: impl FnOnce(&mut Ui) + 'a) -> Self {
        Self {
            key,
            tip: None,
            add: Box::new(add),
        }
    }

    /// Plain (wrapping) text value.
    pub fn text(key: &'a str, v: RichText) -> Self {
        Self::new(key, move |ui| {
            ui.add(egui::Label::new(v).wrap());
        })
    }

    /// `None` → "not measurable".
    pub fn opt(key: &'a str, v: Option<String>) -> Self {
        Self::text(key, v.map(RichText::new).unwrap_or_else(na))
    }

    /// Explanation on hover over the key (dotted underline + help cursor as a hint).
    pub fn tip(mut self, tip: &'a str) -> Self {
        self.tip = Some(tip);
        self
    }

    /// Like [`Row::tip`], for a tooltip that may not exist (e.g. a backend without notes).
    pub fn tip_opt(self, tip: Option<&'a str>) -> Self {
        match tip {
            Some(t) => self.tip(t),
            None => self,
        }
    }
}

/// Muted label; with a `tip` it gets a dotted underline and a help cursor.
pub fn hint_label(ui: &mut Ui, key: &str, tip: Option<&str>) {
    let r = ui.label(muted(key));
    if let Some(t) = tip {
        // Underline exactly the text (a label's rect may be wider than its text).
        let text_w = ui
            .painter()
            .layout_no_wrap(
                key.to_string(),
                FontId::new(BODY, FontFamily::Proportional),
                MUTED,
            )
            .size()
            .x;
        let y = r.rect.bottom() - 1.0;
        ui.painter().extend(Shape::dotted_line(
            &[pos2(r.rect.left(), y), pos2(r.rect.left() + text_w, y)],
            MUTED,
            3.0,
            0.7,
        ));
        tip_ui(r.on_hover_cursor(egui::CursorIcon::Help), t);
    }
}

/// Key/value list that adapts to the **width of its container**:
/// two aligned columns normally, stacked (key above value) when narrow.
pub fn kv_table(ui: &mut Ui, id: &str, rows: Vec<Row<'_>>) {
    let w = ui.available_width();
    if w >= KV_STACK_BELOW {
        egui::Grid::new(id)
            .num_columns(2)
            .spacing([16.0, 6.0])
            .min_row_height(SMALL + 8.0)
            .max_col_width(w * 0.64)
            .show(ui, |ui| {
                for r in rows {
                    // Top-aligned cells: a multi-line value (DNS servers …) starts level with its key.
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        hint_label(ui, r.key, r.tip)
                    });
                    ui.with_layout(Layout::top_down(Align::Min), |ui| (r.add)(ui));
                    ui.end_row();
                }
            });
    } else {
        for r in rows {
            ui.vertical(|ui| {
                hint_label(ui, r.key, r.tip);
                (r.add)(ui);
            });
            ui.add_space(4.0);
        }
    }
}

/// Tooltip with a readable width (never wider than the screen).
pub fn tip_ui(r: Response, text: &str) -> Response {
    let max = (r.ctx.content_rect().width() - 32.0).clamp(160.0, 380.0);
    r.on_hover_ui(|ui| {
        ui.set_max_width(max);
        ui.add(egui::Label::new(text).wrap());
    })
}

// ───────────────────────── Signal strength ─────────────────────────

pub const RSSI_TIP: &str = "RSSI – Received Signal Strength Indicator.\n\
How strongly the adapter receives the access point's signal, in dBm. The values are negative: \
the closer to 0, the stronger (-50 dBm is very strong, -90 dBm is barely there). \
Every 3 dB less means half the power.\n\
Rule of thumb: -60 dBm or better = good (green), -61 to -70 = fair (yellow), below -70 = poor (red). \
Around -80 dBm connections become unstable.\n\
RSSI is signal power only: noise and interference are not included, and chipsets are calibrated \
differently, so compare values from the same adapter.";

pub fn rssi_color(dbm: i16) -> Color32 {
    match dbm {
        -60..=0 => OK,
        -70..=-61 => WARN,
        _ => BAD,
    }
}

/// Word for the zone the value is in (same thresholds as [`rssi_color`]).
pub fn rssi_quality(dbm: i16) -> &'static str {
    match dbm {
        -60..=0 => "good",
        -70..=-61 => "fair",
        _ => "poor",
    }
}

pub fn probe_color(p: &ProbeState) -> Color32 {
    match p {
        ProbeState::Off => MUTED,
        ProbeState::Pending => WARN,
        ProbeState::Done(o) if o.is_ok() => OK,
        // an answer with another code: the server (or a proxy of the network) was reached
        ProbeState::Done(o) if o.is_response() => WARN,
        ProbeState::Done(_) => BAD,
    }
}

/// Rolling RSSI graph: dBm axis, good/fair/poor zones, time axis, marker with the
/// current value, hover shows the value under the cursor plus the RSSI explanation.
/// Samples are placed by their timestamp, so gaps stay gaps.
pub fn rssi_graph(ui: &mut Ui, data: &VecDeque<(TimestampMs, i16)>, height: f32) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let p = ui.painter_at(rect);
    let font = FontId::new(SMALL, FontFamily::Proportional);

    let plot = Rect::from_min_max(
        pos2(rect.left() + 38.0, rect.top() + 4.0),
        pos2(rect.right() - 4.0, rect.bottom() - 20.0),
    );
    p.rect_filled(plot, 4.0, Color32::from_rgb(12, 12, 14));
    let (lo, hi) = (-95.0_f32, -30.0_f32);
    let y_of = |dbm: f32| plot.bottom() - (dbm.clamp(lo, hi) - lo) / (hi - lo) * plot.height();

    // Zones, same thresholds as the colors everywhere else.
    for (from, to, c) in [(-60.0, hi, OK), (-70.0, -60.0, WARN), (lo, -70.0, BAD)] {
        let zone = Rect::from_min_max(pos2(plot.left(), y_of(to)), pos2(plot.right(), y_of(from)));
        p.rect_filled(zone, 0.0, c.gamma_multiply(0.11));
    }
    // dBm axis
    for g in [-40.0_f32, -60.0, -70.0, -90.0] {
        let y = y_of(g);
        p.line_segment(
            [pos2(plot.left(), y), pos2(plot.right(), y)],
            Stroke::new(1.0, CARD_BORDER.gamma_multiply(0.7)),
        );
        p.text(
            pos2(plot.left() - 5.0, y),
            Align2::RIGHT_CENTER,
            format!("{g:.0}"),
            font.clone(),
            MUTED,
        );
    }
    // time axis
    let ty = plot.bottom() + 3.0;
    p.text(
        pos2(plot.left(), ty),
        Align2::LEFT_TOP,
        "2 min ago",
        font.clone(),
        MUTED,
    );
    p.text(
        pos2(plot.center().x, ty),
        Align2::CENTER_TOP,
        "1 min",
        font.clone(),
        MUTED,
    );
    p.text(
        pos2(plot.right(), ty),
        Align2::RIGHT_TOP,
        "now",
        font.clone(),
        MUTED,
    );

    let now = now_ms();
    let x_of = |t: TimestampMs| {
        plot.left()
            + ((t - (now - RSSI_WINDOW_MS)) as f32 / RSSI_WINDOW_MS as f32).clamp(0.0, 1.0)
                * plot.width()
    };
    let pts: Vec<_> = data
        .iter()
        .filter(|(t, _)| now - *t <= RSSI_WINDOW_MS)
        .map(|&(t, v)| pos2(x_of(t), y_of(v as f32)))
        .collect();

    if pts.len() < 2 {
        p.text(
            plot.center(),
            Align2::CENTER_CENTER,
            "waiting for samples …",
            font,
            MUTED,
        );
    } else {
        p.add(Shape::line(pts.clone(), Stroke::new(2.0, PASSIVE)));
    }

    // Marker + label for the current value
    if let (Some(&pt), Some(&(_, v))) = (pts.last(), data.back()) {
        p.circle_filled(pt, 4.5, rssi_color(v));
        let g = p.layout_no_wrap(
            format!("{v} dBm"),
            FontId::new(SMALL, FontFamily::Proportional),
            rssi_color(v),
        );
        let mut r = Align2::RIGHT_BOTTOM.anchor_size(pos2(pt.x - 8.0, pt.y - 4.0), g.size());
        if r.top() < plot.top() {
            r = r.translate(vec2(0.0, plot.top() - r.top() + 8.0));
        }
        p.rect_filled(r.expand(2.0), 3.0, Color32::from_black_alpha(190));
        p.galley(r.min, g, rssi_color(v));
    }

    // Hover: sample under the cursor
    let hovered = resp
        .hover_pos()
        .filter(|h| plot.contains(*h))
        .and_then(|h| {
            data.iter()
                .filter(|(t, _)| now - *t <= RSSI_WINDOW_MS)
                .min_by(|a, b| (x_of(a.0) - h.x).abs().total_cmp(&(x_of(b.0) - h.x).abs()))
                .copied()
        });
    if let Some((t, v)) = hovered {
        let (x, y) = (x_of(t), y_of(v as f32));
        p.line_segment(
            [pos2(x, plot.top()), pos2(x, plot.bottom())],
            Stroke::new(1.0, TEXT.gamma_multiply(0.5)),
        );
        p.circle_stroke(pos2(x, y), 5.0, Stroke::new(1.5, TEXT));
    }
    let max = (ui.ctx().content_rect().width() - 32.0).clamp(160.0, 380.0);
    resp.on_hover_ui_at_pointer(|ui| {
        ui.set_max_width(max);
        if let Some((t, v)) = hovered {
            let ago = (now - t).max(0) / 1000;
            ui.label(
                RichText::new(format!("{v} dBm · {} · {ago} s ago", rssi_quality(v)))
                    .strong()
                    .color(rssi_color(v)),
            );
            ui.separator();
        }
        ui.add(egui::Label::new(RSSI_TIP).wrap());
    });
}

/// Explains the throughput graph (hint of its heading and hover text).
pub const RATE_TIP: &str = "Data rate of this adapter over the last 2 minutes, one point per reading, from its byte and packet counters \
(difference between two readings). All traffic of this computer on the adapter counts; it is not a speed test, and the graph is \
flat at 0 when idle. Passive: it creates no traffic of its own.\n\
Solid lines, left axis: Mbit/s – Down (received) and Up (sent). Dashed lines, right axis: packets per second. \
Both axes scale themselves to the highest value in the window.\n\
Many small packets at a low Mbit/s (right axis high, left low) mean a chatty or busy network – acknowledgements, voice, \
broadcasts; few large ones mean bulk transfer. Packets are counted as the system counts them (including broadcast and multicast).";

/// The step of a 4-interval axis that reaches `max`: the smallest 1 · 2 · 5 × 10ⁿ that is at least
/// `max / 4`, but not below `floor`. The axis then runs from 0 to `4 · step` and every line of the
/// grid is a round number.
pub fn axis_step(max: f64, floor: f64) -> f64 {
    let need = (max / 4.0).max(floor);
    let mut base = 10f64.powf(need.log10().floor());
    // The mantissa of `need` is in [1, 10): pick the next of 1, 2, 5, 10.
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

/// `1234` → `1234`, `12.345` → `12.3`, `0.04` → `0.04`: a rate with as many digits as it can use.
fn rate_text(v: f64) -> String {
    match v {
        v if v >= 100.0 => format!("{v:.0}"),
        v if v >= 10.0 => format!("{v:.1}"),
        v => format!("{v:.2}"),
    }
}

/// Rolling graph of the data rate: Mbit/s on the left axis (Down solid, Up solid), packets/s on
/// the right axis (dashed, same colours). Both axes start at 0 and scale to the highest value of the
/// window. `counted` = the platform has byte counters at all. Samples are placed by their
/// timestamp, like the RSSI graph.
pub fn rate_graph(ui: &mut Ui, data: &VecDeque<RateSample>, counted: bool, height: f32) {
    const HEAD: f32 = 17.0;
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), height + HEAD), Sense::hover());
    let p = ui.painter_at(rect);
    let font = FontId::new(SMALL, FontFamily::Proportional);
    let now = now_ms();
    let window: Vec<&RateSample> = data
        .iter()
        .filter(|s| now - s.ts <= RATE_WINDOW_MS)
        .collect();
    let has_packets = window
        .iter()
        .any(|s| s.rx_pps.is_some() || s.tx_pps.is_some());

    let plot = Rect::from_min_max(
        pos2(rect.left() + 38.0, rect.top() + HEAD + 4.0),
        pos2(
            rect.right() - if has_packets { 44.0 } else { 4.0 },
            rect.bottom() - 20.0,
        ),
    );
    p.rect_filled(plot, 4.0, Color32::from_rgb(12, 12, 14));

    // Scales: one per axis, both from 0.
    let max_mbit = window
        .iter()
        .map(|s| s.rx_bps.max(s.tx_bps))
        .fold(0.0, f64::max)
        / 1e6;
    let max_pps = window
        .iter()
        .map(|s| s.rx_pps.unwrap_or(0.0).max(s.tx_pps.unwrap_or(0.0)))
        .fold(0.0, f64::max);
    let (step_l, step_r) = (axis_step(max_mbit, 0.5), axis_step(max_pps, 10.0));
    let (top_l, top_r) = (step_l * 4.0, step_r * 4.0);
    let y_frac = |f: f64| plot.bottom() - f as f32 * plot.height();

    // Header: the units over their axes, the legend between them if it fits.
    let head_y = rect.top() + 1.0;
    p.text(
        pos2(rect.left(), head_y),
        Align2::LEFT_TOP,
        "Mbit/s",
        font.clone(),
        MUTED,
    );
    if has_packets {
        p.text(
            pos2(rect.right(), head_y),
            Align2::RIGHT_TOP,
            "packets/s",
            font.clone(),
            MUTED,
        );
    }
    let legend: Vec<(&str, Color32, bool)> = if has_packets {
        vec![
            ("Down", PASSIVE, false),
            ("Up", RATE_UP, false),
            ("dashed: packets", MUTED, true),
        ]
    } else {
        vec![("Down", PASSIVE, false), ("Up", RATE_UP, false)]
    };
    let galleys: Vec<_> = legend
        .iter()
        .map(|(t, c, _)| p.layout_no_wrap(t.to_string(), font.clone(), *c))
        .collect();
    let legend_w: f32 = galleys.iter().map(|g| g.size().x + 30.0).sum();
    let free = rect.width() - 2.0 * 76.0;
    if legend_w <= free {
        let mut x = rect.center().x - legend_w / 2.0;
        for ((_, c, dashed), g) in legend.iter().zip(galleys) {
            let y = head_y + g.size().y / 2.0;
            let line = [pos2(x, y), pos2(x + 20.0, y)];
            if *dashed {
                p.extend(Shape::dashed_line(&line, Stroke::new(1.5, *c), 4.0, 3.0));
            } else {
                p.line_segment(line, Stroke::new(2.0, *c));
            }
            p.galley(pos2(x + 24.0, head_y), g.clone(), *c);
            x += g.size().x + 30.0;
        }
    }

    // Grid and both axes.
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
        if has_packets {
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
            + ((t - (now - RATE_WINDOW_MS)) as f32 / RATE_WINDOW_MS as f32).clamp(0.0, 1.0)
                * plot.width()
    };
    if window.len() < 2 {
        let msg = if counted {
            "waiting for samples …"
        } else {
            "not measurable: no counters on this platform"
        };
        p.text(plot.center(), Align2::CENTER_CENTER, msg, font, MUTED);
        return;
    }

    // Packets first (thin, dashed), the Mbit/s lines over them.
    let pps_line = |get: &dyn Fn(&RateSample) -> Option<f64>| -> Vec<Pos2> {
        window
            .iter()
            .filter_map(|s| get(s).map(|v| pos2(x_of(s.ts), y_frac((v / top_r).clamp(0.0, 1.0)))))
            .collect()
    };
    if has_packets {
        for (pts, c) in [
            (pps_line(&|s| s.rx_pps), PASSIVE),
            (pps_line(&|s| s.tx_pps), RATE_UP),
        ] {
            if pts.len() >= 2 {
                p.extend(Shape::dashed_line(
                    &pts,
                    Stroke::new(1.2, c.gamma_multiply(0.8)),
                    5.0,
                    3.0,
                ));
            }
        }
    }
    let bps_line = |get: &dyn Fn(&RateSample) -> f64| -> Vec<Pos2> {
        window
            .iter()
            .map(|s| pos2(x_of(s.ts), y_frac((get(s) / 1e6 / top_l).clamp(0.0, 1.0))))
            .collect()
    };
    p.add(Shape::line(
        bps_line(&|s| s.rx_bps),
        Stroke::new(2.0, PASSIVE),
    ));
    p.add(Shape::line(
        bps_line(&|s| s.tx_bps),
        Stroke::new(2.0, RATE_UP),
    ));

    // Hover: the reading under the cursor
    let hovered = resp
        .hover_pos()
        .filter(|h| plot.contains(*h))
        .and_then(|h| {
            window
                .iter()
                .min_by(|a, b| {
                    (x_of(a.ts) - h.x)
                        .abs()
                        .total_cmp(&(x_of(b.ts) - h.x).abs())
                })
                .copied()
        });
    if let Some(s) = hovered {
        let x = x_of(s.ts);
        p.line_segment(
            [pos2(x, plot.top()), pos2(x, plot.bottom())],
            Stroke::new(1.0, TEXT.gamma_multiply(0.5)),
        );
        for (v, c) in [(s.rx_bps, PASSIVE), (s.tx_bps, RATE_UP)] {
            p.circle_stroke(
                pos2(x, y_frac((v / 1e6 / top_l).clamp(0.0, 1.0))),
                4.5,
                Stroke::new(1.5, c),
            );
        }
    }
    let max = (ui.ctx().content_rect().width() - 32.0).clamp(160.0, 380.0);
    resp.on_hover_ui_at_pointer(|ui| {
        ui.set_max_width(max);
        if let Some(s) = hovered {
            let ago = (now - s.ts).max(0) / 1000;
            let line = |name: &str, bps: f64, pps: Option<f64>| {
                let mut t = format!("{name} {} Mbit/s", rate_text(bps / 1e6));
                if let Some(v) = pps {
                    t += &format!(" · {} packets/s", rate_text(v));
                }
                t
            };
            ui.label(
                RichText::new(line("Down", s.rx_bps, s.rx_pps))
                    .strong()
                    .color(PASSIVE),
            );
            ui.label(
                RichText::new(line("Up", s.tx_bps, s.tx_pps))
                    .strong()
                    .color(RATE_UP),
            );
            ui.label(muted(format!("{ago} s ago")));
            ui.separator();
        }
        ui.add(egui::Label::new(RATE_TIP).wrap());
    });
}

/// What follows the letter of a k/v/r chip.
enum Mark {
    Check,
    Cross,
    Question,
    Nothing,
}

/// k/v/r chip: the letter in the regular grey text of the row (proportional font, like the
/// channel and the standard next to it), then a bold mark – a green check = offered (read from
/// the beacon), a red cross = the beacon was read and does not offer it, a blue `?` = could not
/// be determined. The letter itself stays neutral, so the meaning does not rest on red against
/// green. A dotted underline says that there is a tooltip. `explain` says what the feature
/// does; `detail` is the bit-level evidence.
pub fn cap_chip(ui: &mut Ui, letter: &str, f: Feature, explain: &str, detail: Option<&str>) {
    let (tilde, mark, status) = match f {
        Feature::Supported => (
            None,
            Mark::Check,
            "Offered by this AP – read directly from its beacon.",
        ),
        Feature::NotSupported => (
            None,
            Mark::Cross,
            "Not offered by this AP – its beacon was read and does not announce it.",
        ),
        Feature::Inferred(true) => (
            Some(WARN),
            Mark::Nothing,
            "INFERENCE: probably used (not a measurement).",
        ),
        Feature::Inferred(false) => (
            Some(MUTED),
            Mark::Nothing,
            "INFERENCE: probably not used (not a measurement).",
        ),
        Feature::NotMeasurable => (
            None,
            Mark::Question,
            "Unknown – the beacon could not be read on this platform / with this data.",
        ),
    };
    let mut tip = format!("{explain}\n\n{status}");
    if let Some(d) = detail {
        tip.push('\n');
        tip.push_str(d);
    }

    // egui ships no bold font: a second pass one physical pixel to the right thickens the
    // strokes (the check and the cross are drawn as lines with a thicker stroke).
    let smear = 1.0 / ui.ctx().pixels_per_point();
    let font = FontId::new(MONO, FontFamily::Monospace);
    let lay = |t: &str, c: Color32| ui.painter().layout_no_wrap(t.to_string(), font.clone(), c);
    let tilde_g = tilde.map(|c| (lay("~", c), c));
    // the letter is ordinary text of the row: body font, muted, not smeared
    let letter_g = ui.painter().layout_no_wrap(
        letter.to_string(),
        egui::TextStyle::Body.resolve(ui.style()),
        MUTED,
    );
    let question_g = matches!(mark, Mark::Question).then(|| lay("?", PASSIVE));
    const GAP: f32 = 3.0;
    const SHAPE: f32 = 8.0; // width and height of the check and the cross
    let mark_w = match mark {
        Mark::Check | Mark::Cross => SHAPE,
        Mark::Question => question_g.as_ref().map_or(0.0, |g| g.size().x),
        Mark::Nothing => 0.0,
    };
    let tilde_w = tilde_g.as_ref().map_or(0.0, |(g, _)| g.size().x);
    let w = tilde_w + letter_g.size().x + if mark_w > 0.0 { GAP + mark_w } else { 0.0 } + smear;
    let (rect, r) = ui.allocate_exact_size(vec2(w, letter_g.size().y), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let bold = |pos: egui::Pos2, g: &std::sync::Arc<egui::Galley>, c: Color32| {
            p.galley(pos, g.clone(), c);
            p.galley(pos + vec2(smear, 0.0), g.clone(), c);
        };
        let mut x = rect.left();
        if let Some((g, c)) = &tilde_g {
            bold(pos2(x, rect.top()), g, *c);
            x += g.size().x;
        }
        p.galley(pos2(x, rect.top()), letter_g.clone(), MUTED);
        x += letter_g.size().x + GAP;
        // The shapes sit on the lower part of the line, like lower-case letters.
        let cy = rect.center().y + 1.5;
        let half = SHAPE / 2.0;
        match mark {
            Mark::Check => {
                p.add(Shape::line(
                    vec![
                        pos2(x, cy + 0.5),
                        pos2(x + 0.38 * SHAPE, cy + half),
                        pos2(x + SHAPE, cy - half),
                    ],
                    Stroke::new(2.4, OK),
                ));
            }
            Mark::Cross => {
                let s = Stroke::new(2.4, BAD);
                p.line_segment(
                    [pos2(x + 0.5, cy - half), pos2(x + SHAPE - 0.5, cy + half)],
                    s,
                );
                p.line_segment(
                    [pos2(x + 0.5, cy + half), pos2(x + SHAPE - 0.5, cy - half)],
                    s,
                );
            }
            Mark::Question => {
                if let Some(g) = &question_g {
                    bold(pos2(x, rect.top()), g, PASSIVE);
                }
            }
            Mark::Nothing => {}
        }
        dotted_underline(ui, rect, MUTED);
    }
    tip_ui(r.on_hover_cursor(egui::CursorIcon::Help), &tip);
}

/// The dotted line under a text that has a tooltip (same look as [`hint_label`]); `rect` is
/// the rect of the text.
pub fn dotted_underline(ui: &Ui, rect: Rect, color: Color32) {
    let y = rect.bottom() - 1.0;
    ui.painter().extend(Shape::dotted_line(
        &[pos2(rect.left(), y), pos2(rect.right(), y)],
        color,
        3.0,
        0.7,
    ));
}

/// A text that carries a tooltip: dotted underline, help cursor and the tooltip itself.
pub fn tip_text(ui: &Ui, r: Response, color: Color32, tip: &str) -> Response {
    dotted_underline(ui, r.rect, color);
    tip_ui(r.on_hover_cursor(egui::CursorIcon::Help), tip)
}
