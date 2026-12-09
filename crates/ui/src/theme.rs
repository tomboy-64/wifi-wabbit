//! Shared look. Color separates the two axes (README H1):
//! **blue = passive** (observes only), **orange = active** (generates traffic).

use std::collections::VecDeque;

use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Sense, Shape, Stroke, Ui, vec2};
use wifi_wabbit_core::models::Feature;
use wifi_wabbit_core::monitor::ProbeState;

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
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.interact_size.y = 30.0; // finger-friendly on Android
        s.spacing.button_padding = vec2(10.0, 6.0);
    });
}

pub fn card(ui: &mut Ui, title: &str, axis: Option<Axis>, add: impl FnOnce(&mut Ui)) {
    let border = match axis {
        Some(Axis::Active) => ACTIVE.gamma_multiply(0.7),
        _ => CARD_BORDER,
    };
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).strong().size(15.0));
                match axis {
                    Some(Axis::Passive) => badge(ui, "PASSIVE", PASSIVE),
                    Some(Axis::Active) => badge(ui, "ACTIVE · generates traffic", ACTIVE),
                    None => {}
                }
            });
            ui.add_space(4.0);
            add(ui);
        });
}

pub fn badge(ui: &mut Ui, text: &str, color: Color32) {
    Frame::new()
        .stroke(Stroke::new(1.0, color))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(7, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.5).color(color));
        });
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

pub fn kv(ui: &mut Ui, k: &str, v: RichText) {
    ui.label(muted(k));
    ui.label(v);
    ui.end_row();
}

/// Like [`kv`], with an explanation on hover over the key (help cursor as a hint).
pub fn kv_tip(ui: &mut Ui, k: &str, tip: &str, v: RichText) {
    ui.label(muted(k)).on_hover_cursor(egui::CursorIcon::Help).on_hover_text(tip);
    ui.label(v);
    ui.end_row();
}

pub fn kv_opt(ui: &mut Ui, k: &str, v: Option<String>) {
    kv(ui, k, v.map(RichText::new).unwrap_or_else(na));
}

pub fn rssi_color(dbm: i16) -> Color32 {
    match dbm {
        -60..=0 => OK,
        -70..=-61 => WARN,
        _ => BAD,
    }
}

pub fn probe_color(p: &ProbeState) -> Color32 {
    match p {
        ProbeState::Off => MUTED,
        ProbeState::Pending => WARN,
        ProbeState::Done(o) if o.is_ok() => OK,
        ProbeState::Done(_) => BAD,
    }
}

/// RSSI history without an extra crate.
pub fn sparkline(ui: &mut Ui, data: &VecDeque<i16>, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 4.0, Color32::from_rgb(12, 12, 14));
    let (lo, hi) = (-95.0_f32, -30.0_f32);
    for g in [-40.0_f32, -60.0, -80.0] {
        let y = rect.bottom() - (g - lo) / (hi - lo) * rect.height();
        p.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            Stroke::new(1.0, CARD_BORDER.gamma_multiply(0.6)),
        );
    }
    if data.len() < 2 {
        return;
    }
    let n = data.len().max(2) as f32 - 1.0;
    let pts: Vec<_> = data
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = rect.left() + i as f32 / n * rect.width();
            let y = rect.bottom() - ((v as f32).clamp(lo, hi) - lo) / (hi - lo) * rect.height();
            egui::pos2(x, y)
        })
        .collect();
    p.add(Shape::line(pts, Stroke::new(1.6, PASSIVE)));
}

/// k/v/r chip. Honestly three-valued: measured / inference / not measurable.
pub fn cap_chip(ui: &mut Ui, letter: &str, f: Feature, extra: Option<&str>) {
    let (text, color, tip) = match f {
        Feature::Supported => (letter.to_string(), OK, "supported – read directly from the IEs"),
        Feature::NotSupported => (format!("{letter}\u{2212}"), MUTED, "not offered – read directly from the IEs"),
        Feature::Inferred(true) => (format!("~{letter}"), WARN, "INFERENCE: probably used (not a measurement)"),
        Feature::Inferred(false) => (format!("~{letter}\u{2212}"), MUTED, "INFERENCE: probably not used (not a measurement)"),
        Feature::NotMeasurable => (format!("{letter}?"), MUTED, "not measurable on this platform / with this data"),
    };
    let tip = match extra {
        Some(e) => format!("{tip}\n{e}"),
        None => tip.to_string(),
    };
    ui.label(RichText::new(text).monospace().strong().color(color)).on_hover_text(tip);
}
