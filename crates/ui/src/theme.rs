//! Shared look. Color separates the two axes (docs/ARCHITECTURE.md H1):
//! **blue = passive** (observes only), **orange = active** (generates traffic).
//!
//! Readability rules (docs/ARCHITECTURE.md H1 "Responsive layout"):
//! * No text below [`SMALL`] points. egui's own `Small` style is 9 pt, which is
//!   why [`apply`] replaces the whole type scale; `.small()` is therefore safe to use.
//! * Content adapts to the width of the *card* it sits in (see [`kv_table`]),
//!   not to the window, so it also works in a narrow column of a wide window.

use std::collections::VecDeque;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, Rect,
    Response, RichText, Sense, Shape, Stroke, TextStyle, Ui, pos2, vec2,
};
use wifi_wabbit_core::models::{Feature, TimestampMs, now_ms};
use wifi_wabbit_core::monitor::{ProbeState, RSSI_WINDOW_MS};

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
/// The lines of the errors graph. Retries are the amber of a warning, errors the red of a fault;
/// beacon loss and drops get two colours that are neither, and apart from the blue and pink of the
/// data-rate graph.
pub const FAULT_RETRIES: Color32 = WARN;
pub const FAULT_BEACON: Color32 = Color32::from_rgb(176, 148, 255);
pub const FAULT_ERRORS: Color32 = BAD;
pub const FAULT_DROPS: Color32 = Color32::from_rgb(90, 210, 170);
/// The two lines of the TCP graph.
pub const TCP_RTT: Color32 = Color32::from_rgb(190, 225, 100);
pub const TCP_RETRANS: Color32 = Color32::from_rgb(255, 128, 96);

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
    card_with(ui, title, axis, |_| {}, |_| {}, add);
}

/// A card whose header carries more after the axis badge (`header`, e.g. a timer) and, at the
/// top right, an `action` (a button for something the card can be told to do).
///
/// The action is laid out first, from the right edge, and the title row wraps in the width that
/// is left of it – a wrapping row of one row's height to start with, as `horizontal_wrapped`
/// makes it, so its items are centred in the row and not in the height of the whole card.
pub fn card_with(
    ui: &mut Ui,
    title: &str,
    axis: Option<Axis>,
    header: impl FnOnce(&mut Ui),
    action: impl FnOnce(&mut Ui),
    add: impl FnOnce(&mut Ui),
) {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, CARD_BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                action(ui);
                let row = vec2(ui.available_width(), ui.spacing().interact_size.y);
                ui.allocate_ui_with_layout(
                    row,
                    Layout::left_to_right(Align::Center).with_main_wrap(true),
                    |ui| {
                        ui.label(RichText::new(title).strong().size(16.0));
                        match axis {
                            Some(Axis::Passive) => badge(ui, "PASSIVE", PASSIVE),
                            Some(Axis::Active) => badge(ui, "ACTIVE", ACTIVE),
                            None => {}
                        }
                        header(ui);
                    },
                );
            });
            ui.add_space(4.0);
            add(ui);
        });
}

/// A button for something the program **does** – sends traffic, asks the system for a scan: the
/// orange border of the active axis (the badge, the "Online check" results), so it is not taken
/// for one more way of looking at what is already there.
pub fn active_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text)).stroke(Stroke::new(1.5, ACTIVE))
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
    hint_label_resp(ui, key, tip);
}

/// [`hint_label`] that gives the label's response back (it senses clicks, so a caller can make the
/// text a toggle).
pub fn hint_label_resp(ui: &mut Ui, key: &str, tip: Option<&str>) -> Response {
    let r = ui.add(egui::Label::new(muted(key)).sense(Sense::click()));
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
        return tip_ui(r.on_hover_cursor(egui::CursorIcon::Help), t);
    }
    r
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

/// Like [`tip_ui`], but the tooltip is built again at every frame it is shown (a countdown
/// goes on while the pointer rests) and it is shown on a greyed-out widget too, which
/// `on_hover_ui` alone does not do.
pub fn tip_live(r: Response, add: impl Fn(&mut Ui)) -> Response {
    let max = (r.ctx.content_rect().width() - 32.0).clamp(160.0, 380.0);
    let r = r.on_hover_ui(|ui| {
        ui.set_max_width(max);
        add(ui);
    });
    r.on_disabled_hover_ui(|ui| {
        ui.set_max_width(max);
        add(ui);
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
        // an answer with another code, or a TLS handshake that was not accepted: the server (or a
        // proxy of the network) was reached, the time is a result
        ProbeState::Done(o) if o.is_answer() => WARN,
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
