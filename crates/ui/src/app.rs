//! One app for all platforms, one **continuous responsive layout**.
//!
//! There is no "wide mode" and no "phone mode" and no panel that disappears:
//!
//! * The number of columns follows the window width in steps of [`MIN_COL`]
//!   points: 1, 2 or 3 columns. At one column the whole page is a single
//!   scrolling list, so every card is reachable on any screen size.
//! * Every card adapts to *its own* width (see `panels.rs`), so a narrow column
//!   in a wide window is as readable as a phone screen.
//! * At one column a jump bar (Live · Roaming · Scan · Active · Log) scrolls to
//!   the section – navigation, not hiding.
//! * Short windows (landscape phone): the header scrolls with the page and the
//!   log is a card instead of a docked panel, so the content gets all the height.
//! * Text size is never fixed: the `A−`/`A+` buttons (and Ctrl +/− on desktop)
//!   zoom everything; the layout then simply reflows into fewer columns.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Align, RichText};
use wifi_wabbit_core::monitor::{Monitor, Settings, UiState};
use wifi_wabbit_core::traits::{Sources, Waker};

use crate::panels::{self, SharedSettings};
use crate::theme::{self, ACTIVE, BAD, PASSIVE};

/// Minimum width of one column in points (before the page margins).
const MIN_COL: f32 = 380.0;
/// Gap between columns = `item_spacing.x` (see `theme::apply`).
const GAP: f32 = 8.0;
/// Horizontal page margin on each side of the central panel.
const PAGE_MARGIN: f32 = 8.0;
/// From this window height on (and with ≥ 2 columns) the log is docked at the bottom.
const DOCK_LOG_MIN_HEIGHT: f32 = 880.0;
/// Below this height the header scrolls with the content instead of staying pinned.
const COMPACT_HEIGHT: f32 = 480.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Card {
    Timeline,
    Connection,
    Profile,
    Findings,
    Probe,
    OwnAps,
    OtherAps,
    Log,
}

/// Targets of the jump bar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Live,
    Roaming,
    Scan,
    Active,
    Log,
}

impl Section {
    const ALL: [(Section, &'static str); 5] = [
        (Section::Live, "Live"),
        (Section::Roaming, "Roaming"),
        (Section::Scan, "Scan"),
        (Section::Active, "Active"),
        (Section::Log, "Log"),
    ];
}

/// The card a section starts with (only relevant in the single-column order).
fn section_start(c: Card) -> Option<Section> {
    match c {
        Card::Connection => Some(Section::Live),
        Card::Timeline => Some(Section::Roaming),
        Card::OwnAps => Some(Section::Scan),
        Card::Probe => Some(Section::Active),
        Card::Log => Some(Section::Log),
        _ => None,
    }
}

/// Number of columns for a window of `width` points.
fn columns_for(width: f32) -> usize {
    (((width - 2.0 * PAGE_MARGIN + GAP) / (MIN_COL + GAP)).floor() as usize).clamp(1, 3)
}

/// Which cards go where: full-width cards above, then the columns (top to bottom).
/// The log comes last (or is docked at the bottom, see `DOCK_LOG_MIN_HEIGHT`).
fn layout(cols: usize) -> (&'static [Card], &'static [&'static [Card]]) {
    use Card::*;
    match cols {
        1 => (
            &[],
            &[&[
                Connection, Profile, Timeline, Findings, OwnAps, OtherAps, Probe,
            ]],
        ),
        2 => (
            &[Timeline],
            &[&[Connection, Findings, Probe], &[Profile, OwnAps, OtherAps]],
        ),
        _ => (
            &[Timeline],
            &[
                &[Connection, Findings],
                &[Profile, Probe],
                &[OwnAps, OtherAps],
            ],
        ),
    }
}

pub struct WabbitApp {
    monitor: Monitor,
    url_edit: String,
    domain_edit: String,
    /// Set by the jump bar, consumed when the section's first card is drawn.
    jump: Option<Section>,
}

impl WabbitApp {
    pub fn new(cc: &eframe::CreationContext<'_>, sources: Sources, log_dir: PathBuf) -> Self {
        theme::apply(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let waker: Waker = Arc::new(move || ctx.request_repaint());
        let monitor = Monitor::spawn(sources, log_dir, waker);
        let url_edit = monitor
            .settings
            .lock()
            .map(|s| s.probe_url.clone())
            .unwrap_or_default();
        let domain_edit = monitor
            .settings
            .lock()
            .map(|s| s.dns_domain.clone())
            .unwrap_or_default();
        Self {
            monitor,
            url_edit,
            domain_edit,
            jump: None,
        }
    }

    fn settings(&self) -> SharedSettings {
        self.monitor.settings.clone()
    }

    fn with_settings<R>(&self, f: impl FnOnce(&mut Settings) -> R) -> R {
        f(&mut self
            .monitor
            .settings
            .lock()
            .unwrap_or_else(|e| e.into_inner()))
    }

    fn header(&mut self, ui: &mut egui::Ui, st: &UiState) {
        let cfg = self.with_settings(|s| s.clone());
        let ctx = ui.ctx().clone();
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("wifi-wabbit")
                    .strong()
                    .size(theme::HEADING)
                    .color(PASSIVE),
            );
            ui.label(theme::muted(concat!("v", env!("CARGO_PKG_VERSION"))).small());

            // 2 · Adapter selection and isolation
            let current = st
                .adapters
                .iter()
                .find(|a| Some(&a.id) == cfg.adapter_id.as_ref())
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "Select adapter".into());
            let combo_w = (ui.available_width() - 16.0).clamp(150.0, 300.0);
            egui::ComboBox::from_id_salt("adapter")
                .selected_text(current)
                .width(combo_w)
                .show_ui(ui, |ui| {
                    for a in &st.adapters {
                        let mut sel = cfg.adapter_id.clone();
                        if ui
                            .selectable_value(
                                &mut sel,
                                Some(a.id.clone()),
                                format!("{}  ({})", a.name, a.id),
                            )
                            .clicked()
                        {
                            self.with_settings(|s| s.adapter_id = sel.clone());
                        }
                    }
                });

            let rec_label = if cfg.recording {
                RichText::new("Stop").color(BAD)
            } else {
                RichText::new("Record")
            };
            if ui.button(rec_label).clicked() {
                self.with_settings(|s| s.recording = !s.recording);
            }

            // Text size: the escape hatch for any screen. Desktop also has Ctrl +/− /0.
            if ui.button("A-").on_hover_text("Smaller text").clicked() {
                egui::gui_zoom::zoom_out(&ctx);
            }
            let zoom = format!("{:.0} %", ctx.zoom_factor() * 100.0);
            if ui
                .button(zoom)
                .on_hover_text("Text size – click to reset to 100 %")
                .clicked()
            {
                ctx.set_zoom_factor(1.0);
            }
            if ui.button("A+").on_hover_text("Larger text").clicked() {
                egui::gui_zoom::zoom_in(&ctx);
            }

            if st.simulated {
                let text = st.source_label.to_uppercase();
                theme::badge(ui, &text, ACTIVE);
            }
        });
    }

    /// Jump bar for the single-column layout. Natural-width buttons that wrap
    /// if the screen is extremely narrow (nothing gets cut off).
    fn jump_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for (sec, label) in Section::ALL {
                let accent = if sec == Section::Active {
                    ACTIVE
                } else {
                    PASSIVE
                };
                let button = egui::Button::new(RichText::new(label).strong().color(accent))
                    .min_size(egui::vec2(0.0, 34.0));
                if ui.add(button).clicked() {
                    self.jump = Some(sec);
                }
            }
        });
        ui.add_space(4.0);
    }

    // ───────── cards ─────────

    fn draw(&mut self, ui: &mut egui::Ui, st: &UiState, c: Card) {
        if let Some(sec) = section_start(c)
            && self.jump == Some(sec)
        {
            ui.scroll_to_cursor(Some(Align::TOP));
            self.jump = None;
        }
        match c {
            Card::Timeline => panels::timeline(ui, st),
            Card::Connection => {
                let settings = self.settings();
                panels::connection(ui, st, &settings);
            }
            Card::Profile => panels::network_details(ui, st),
            Card::Findings => panels::findings(ui, st),
            Card::OwnAps => panels::own_ssid_aps(ui, st),
            Card::OtherAps => panels::other_networks(ui, st),
            Card::Probe => {
                let settings = self.settings();
                panels::active_probe(ui, st, &settings, &mut self.url_edit, &mut self.domain_edit);
            }
            Card::Log => {
                let rec = self.with_settings(|s| s.recording);
                theme::card(ui, "Log & recording", None, |ui| {
                    panels::recording_info(ui, st, rec);
                    ui.add_space(4.0);
                    panels::log(ui, st, 280.0);
                });
            }
        }
    }

    /// Cards side by side; each list is one column, top to bottom.
    fn columns(&mut self, ui: &mut egui::Ui, st: &UiState, layout: &[&[Card]]) {
        ui.columns(layout.len(), |cols| {
            for (i, list) in layout.iter().enumerate() {
                for &c in *list {
                    self.draw(&mut cols[i], st, c);
                    cols[i].add_space(8.0);
                }
            }
        });
    }

    fn page(&mut self, ui: &mut egui::Ui, st: &UiState, cols: usize, dock_log: bool) {
        let (top, columns) = layout(cols);
        for &c in top {
            self.draw(ui, st, c);
            ui.add_space(8.0);
        }
        if let [only] = columns {
            // Single column: plain vertical flow (= the jump bar's reading order).
            for &c in *only {
                self.draw(ui, st, c);
                ui.add_space(8.0);
            }
        } else {
            self.columns(ui, st, columns);
        }
        if !dock_log {
            self.draw(ui, st, Card::Log);
            ui.add_space(8.0);
        }
    }
}

impl eframe::App for WabbitApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let st: UiState = self
            .monitor
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let screen = ctx.content_rect();
        let cols = columns_for(screen.width());
        let compact = screen.height() < COMPACT_HEIGHT;
        let dock_log = cols >= 2 && screen.height() >= DOCK_LOG_MIN_HEIGHT;

        if !compact {
            egui::Panel::top("header").show(ui, |ui| {
                ui.add_space(4.0);
                self.header(ui, &st);
                ui.add_space(4.0);
            });
        }
        if cols == 1 {
            egui::Panel::bottom("jumpbar").show(ui, |ui| self.jump_bar(ui));
        }
        if dock_log {
            let rec = self.with_settings(|s| s.recording);
            egui::Panel::bottom("log_panel")
                .resizable(true)
                .default_size(150.0)
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Log & recording").strong());
                        panels::recording_info(ui, &st, rec);
                    });
                    panels::log(ui, &st, f32::INFINITY);
                });
        }
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if compact {
                        self.header(ui, &st);
                        ui.separator();
                    }
                    self.page(ui, &st, cols, dock_log);
                });
        });

        // Safety net in case the worker ticks slower than expected.
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_count_follows_width() {
        // Phones and anything narrower than two columns: one column.
        for w in [200.0, 320.0, 400.0, 600.0, 780.0] {
            assert_eq!(columns_for(w), 1, "{w}");
        }
        assert_eq!(columns_for(800.0), 2);
        assert_eq!(columns_for(1100.0), 2);
        assert_eq!(columns_for(1200.0), 3);
        assert_eq!(columns_for(3840.0), 3); // capped
    }

    #[test]
    fn every_card_appears_exactly_once_in_every_layout() {
        use Card::*;
        for cols in 1..=3 {
            let (top, columns) = layout(cols);
            let mut drawn: Vec<Card> = top
                .iter()
                .copied()
                .chain(columns.iter().flat_map(|c| c.iter().copied()))
                .collect();
            drawn.push(Log); // drawn after the columns (or docked)
            for card in [
                Timeline, Connection, Profile, Findings, Probe, OwnAps, OtherAps, Log,
            ] {
                assert_eq!(
                    drawn.iter().filter(|&&c| c == card).count(),
                    1,
                    "{cols} columns"
                );
            }
            assert_eq!(drawn.len(), 8);
        }
    }

    #[test]
    fn every_jump_target_exists_in_the_single_column() {
        let (top, columns) = layout(1);
        let mut drawn: Vec<Card> = top.iter().chain(columns[0].iter()).copied().collect();
        drawn.push(Card::Log);
        for (sec, _) in Section::ALL {
            assert!(drawn.iter().any(|&c| section_start(c) == Some(sec)));
        }
    }
}
