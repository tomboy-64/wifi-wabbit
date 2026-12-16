//! One app for all platforms, one **continuous responsive layout**.
//!
//! There is no "wide mode" and no "phone mode" and no panel that disappears:
//!
//! * The number of columns follows the window width in steps of [`MIN_COL`]
//!   points: 1, 2 or 3 columns. At one column the whole page is a single
//!   scrolling list, so every card is reachable on any screen size.
//! * Every card adapts to *its own* width (see `panels.rs`), so a narrow column
//!   in a wide window is as readable as a phone screen.
//! * At one column a jump bar (Live · Roaming · Scan · Active) scrolls to
//!   the section – navigation, not hiding – and has a Log button.
//! * The log is the one thing that is not on the page. The **Log** button at the
//!   top left of the title row opens it. From [`LOG_PANE_MIN_WINDOW`] on it is a
//!   panel on the left (at least a third of the window; the page keeps the rest
//!   and reflows into fewer columns); in a narrower window it is a pane of its
//!   own that replaces the page. The button, Esc and Android's Back close it.
//! * The **About** button is the top right corner of the title row. On the desktop it opens a
//!   window of its own; on Android a screen that replaces the page (see `about.rs`). Esc / Back
//!   close it.
//! * Short windows (landscape phone): the header scrolls with the page, so the
//!   content gets all the height.
//! * Text size is never fixed: the `A−`/`A+` buttons (and Ctrl +/− on desktop)
//!   zoom everything; the layout then simply reflows into fewer columns.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use std::collections::VecDeque;

use eframe::egui::{self, Align, Color32, Key, Layout, Modifiers, RichText};
use wifi_wabbit_core::models::TimestampMs;
use wifi_wabbit_core::monitor::{LogLevel, LogLine, Monitor, Settings, UiState};
use wifi_wabbit_core::traits::{Sources, Waker};

use crate::about::{self, About};
use crate::panels::{self, SharedSettings};
use crate::recording_save::{SaveAs, SaveDialog, ZipExport};
use crate::theme::{self, ACTIVE, BAD, PASSIVE, WARN};

/// Minimum width of one column in points (before the page margins).
const MIN_COL: f32 = 380.0;
/// Gap between columns = `item_spacing.x` (see `theme::apply`).
const GAP: f32 = 8.0;
/// Horizontal page margin on each side of the central panel.
const PAGE_MARGIN: f32 = 8.0;
/// From this window width on the open log is a panel on the left; in a narrower window it is
/// a pane of its own (a third of 960 points is 320 – about the least a log line needs).
const LOG_PANE_MIN_WINDOW: f32 = 960.0;
/// The log panel takes at least this share of the window width …
const LOG_MIN_SHARE: f32 = 1.0 / 3.0;
/// … and at most this share (the page keeps the rest).
const LOG_MAX_SHARE: f32 = 2.0 / 3.0;
/// Below this height the header scrolls with the content instead of staying pinned.
const COMPACT_HEIGHT: f32 = 480.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Card {
    Timeline,
    Connection,
    Profile,
    Findings,
    Probe,
    Networks,
}

/// Targets of the jump bar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Live,
    Roaming,
    Scan,
    Active,
}

impl Section {
    const ALL: [(Section, &'static str); 4] = [
        (Section::Live, "Live"),
        (Section::Roaming, "Roaming"),
        (Section::Scan, "Scan"),
        (Section::Active, "Active"),
    ];
}

/// The card a section starts with (only relevant in the single-column order).
fn section_start(c: Card) -> Option<Section> {
    match c {
        Card::Connection => Some(Section::Live),
        Card::Timeline => Some(Section::Roaming),
        Card::Networks => Some(Section::Scan),
        Card::Probe => Some(Section::Active),
        _ => None,
    }
}

/// Number of columns for a page `width` points wide (the window, or what the log panel leaves).
fn columns_for(width: f32) -> usize {
    (((width - 2.0 * PAGE_MARGIN + GAP) / (MIN_COL + GAP)).floor() as usize).clamp(1, 3)
}

/// Which cards go where: full-width cards above, then the columns (top to bottom).
/// The log is not a card (see [`LogView`]).
fn layout(cols: usize) -> (&'static [Card], &'static [&'static [Card]]) {
    use Card::*;
    match cols {
        1 => (
            &[],
            &[&[Connection, Profile, Timeline, Findings, Networks, Probe]],
        ),
        2 => (
            &[Timeline],
            &[&[Connection, Findings, Probe], &[Profile, Networks]],
        ),
        _ => (
            &[Timeline],
            &[&[Connection, Findings], &[Profile, Probe], &[Networks]],
        ),
    }
}

/// How the log is shown right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LogView {
    Hidden,
    /// A panel on the left; the page keeps the rest of the width.
    Side,
    /// A pane of its own that replaces the page (windows narrower than [`LOG_PANE_MIN_WINDOW`]).
    Full,
}

fn log_view(open: bool, window_width: f32) -> LogView {
    match (open, window_width >= LOG_PANE_MIN_WINDOW) {
        (false, _) => LogView::Hidden,
        (true, true) => LogView::Side,
        (true, false) => LogView::Full,
    }
}

/// Smallest and largest width of the log panel in a window `window_width` points wide.
fn log_width_range(window_width: f32) -> (f32, f32) {
    (window_width * LOG_MIN_SHARE, window_width * LOG_MAX_SHARE)
}

/// Warnings and errors that are newer than `seen` (the newest line the person has had in front
/// of them): `(warnings, errors)`.
fn unseen(log: &VecDeque<LogLine>, seen: TimestampMs) -> (usize, usize) {
    let count = |level| {
        log.iter()
            .filter(|l| l.ts > seen && l.level == level)
            .count()
    };
    (count(LogLevel::Warn), count(LogLevel::Error))
}

/// Text and colour of the Log button. Unseen warnings and errors are counted; a CSV error turns
/// it red even when nothing is new, because the recording is then broken.
fn log_badge(st: &UiState, seen: TimestampMs) -> (String, Option<Color32>) {
    let (w, e) = unseen(&st.log, seen);
    let csv = st.csv_error.is_some();
    let color = if e > 0 || csv {
        Some(BAD)
    } else if w > 0 {
        Some(WARN)
    } else {
        None
    };
    match w + e {
        0 if csv => ("Log · !".into(), color),
        0 => ("Log".into(), color),
        n => (format!("Log · {n}"), color),
    }
}

/// Whether the keys pressed in this frame close the open log (or the About screen). Back always
/// does. Esc belongs to a text field that has the focus, or to an open pop-up (the adapter list),
/// first.
fn closes_pane(esc: bool, back: bool, typing: bool, popup: bool) -> bool {
    back || (esc && !typing && !popup)
}

pub struct WabbitApp {
    monitor: Monitor,
    url_edit: String,
    domain_edit: String,
    /// Set by the jump bar, consumed when the section's first card is drawn.
    jump: Option<Section>,
    /// The log is open (closed at every start).
    log_open: bool,
    /// The list of the CSV files in the log pane is shown (starts shown; the button there folds it).
    csv_list_open: bool,
    /// Time of the newest log line seen while the log was open (see [`unseen`]).
    log_seen: TimestampMs,
    /// "Save as" for the recording, where the platform has a file dialog.
    save: Option<SaveAs>,
    /// The About page: a window on the desktop, a screen on Android.
    about: About,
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
            log_open: false,
            csv_list_open: true,
            log_seen: 0,
            save: None,
            about: About::new(cfg!(target_os = "android")),
        }
    }

    /// The icon of the About window (the desktop app passes the one of its main window).
    pub fn with_window_icon(mut self, icon: Arc<egui::IconData>) -> Self {
        self.about = self.about.with_icon(icon);
        self
    }

    /// Adds the button "Save as …" next to Record: the platform's file dialog asks where the zip
    /// of the recording goes. Without a dialog and without [`Self::with_zip_export`] there is no
    /// such button.
    pub fn with_save_dialog(mut self, dialog: Arc<dyn SaveDialog>) -> Self {
        self.save = Some(SaveAs::new(dialog));
        self
    }

    /// For a platform without a file dialog (Android): a button per way the platform takes the
    /// zip of the recording – saving it in a public folder, sharing it – next to Record.
    pub fn with_zip_export(mut self, export: Arc<dyn ZipExport>) -> Self {
        self.save = Some(SaveAs::with_export(export));
        self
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
        // The About button is the top right corner: it is laid out first, from the right edge, and
        // the rest of the row wraps in what is left of it. That part is a wrapping row as
        // `horizontal_wrapped` makes it (one row high to start with, so its items are centred in
        // the row and not in the height of the whole panel).
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            self.about_button(ui);
            let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(
                row,
                Layout::left_to_right(Align::Center).with_main_wrap(true),
                |ui| {
                    self.log_button(ui, st, false);
                    ui.label(
                        RichText::new("wifi-wabbit")
                            .strong()
                            .size(theme::HEADING)
                            .color(PASSIVE),
                    );
                    // The name of the build, as in the title bar of the window, the log and the CSV. On a
                    // phone it is the plain version: this label is the one place that shows it there – the
                    // app has no title bar – and the pre-release label and the commit would not fit its
                    // narrow screen. The full name is the first line of the log on every platform.
                    let version = if cfg!(target_os = "android") {
                        env!("CARGO_PKG_VERSION")
                    } else {
                        wifi_wabbit_core::VERSION_ID
                    };
                    ui.label(theme::muted(format!("v{version}")).small());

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
                    if let Some(save) = self.save.as_mut() {
                        save.controls(ui, st, cfg.recording);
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
                },
            );
        });
    }

    /// The About button: the top right corner of the title row.
    fn about_button(&mut self, ui: &mut egui::Ui) {
        let button = egui::Button::new("About").selected(self.about.view() == about::View::Screen);
        if ui
            .add(button)
            .on_hover_text("About wifi-wabbit: version, license, credits")
            .clicked()
        {
            self.about.click(ui.ctx());
            if self.about.view() == about::View::Screen {
                self.log_open = false;
            }
        }
    }

    /// The Log button: first item of the title row, and last of the jump bar. Shows what is new
    /// in the log while it is closed.
    fn log_button(&mut self, ui: &mut egui::Ui, st: &UiState, tall: bool) {
        let (label, color) = log_badge(st, self.log_seen);
        let mut text = RichText::new(label).strong();
        if let Some(c) = color {
            text = text.color(c);
        }
        let mut button = egui::Button::new(text).selected(self.log_open);
        if tall {
            button = button.min_size(egui::vec2(0.0, 34.0));
        }
        let (w, e) = unseen(&st.log, self.log_seen);
        let mut tip = String::from("Show or hide the log and the recording info.");
        if w + e > 0 {
            tip.push_str(&format!(
                "\nNew since you last looked: {w} warning(s), {e} error(s)."
            ));
        }
        if st.csv_error.is_some() {
            tip.push_str("\nA CSV file could not be written – see the log.");
        }
        tip.push_str("\nEsc (Back on Android) closes it.");
        if ui.add(button).on_hover_text(tip).clicked() {
            self.log_open = !self.log_open;
            self.about.leave_screen();
        }
    }

    /// Jump bar for the single-column layout. Natural-width buttons that wrap
    /// if the screen is extremely narrow (nothing gets cut off). A section button also closes a
    /// log or an About screen that has replaced the page.
    fn jump_bar(&mut self, ui: &mut egui::Ui, st: &UiState, view: LogView) {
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
                    if view == LogView::Full {
                        self.log_open = false;
                    }
                    self.about.leave_screen();
                }
            }
            self.log_button(ui, st, true);
        });
        ui.add_space(4.0);
    }

    /// The log with the recording info: the content of the panel on the left and of the pane that
    /// replaces the page. Has its own Close button – the title row may have scrolled away.
    fn log_pane(&mut self, ui: &mut egui::Ui, st: &UiState) {
        let rec = self.with_settings(|s| s.recording);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Log & recording").strong().size(16.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button("Close")
                    .on_hover_text("Close the log (Esc, or Back on Android)")
                    .clicked()
                {
                    self.log_open = false;
                }
            });
        });
        panels::recording_info(ui, st, rec, &mut self.csv_list_open);
        ui.separator();
        panels::log(ui, st, f32::INFINITY);
    }

    /// Esc and Back close the open log, or the About screen (see [`closes_pane`]): one of them
    /// at a time is open. Nothing is consumed unless they do. The About window is another
    /// viewport and takes its Esc itself.
    fn close_pane_on_key(&mut self, ctx: &egui::Context) {
        let about_screen = self.about.view() == about::View::Screen;
        if !self.log_open && !about_screen {
            return;
        }
        let (esc, back) =
            ctx.input(|i| (i.key_pressed(Key::Escape), i.key_pressed(Key::BrowserBack)));
        let typing = ctx.egui_wants_keyboard_input();
        let popup = egui::Popup::is_any_open(ctx);
        if closes_pane(esc, back, typing, popup) {
            ctx.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::Escape);
                i.consume_key(Modifiers::NONE, Key::BrowserBack);
            });
            if about_screen {
                self.about.back();
            } else {
                self.log_open = false;
            }
        }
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
            Card::Networks => {
                let settings = self.settings();
                panels::wifi_networks(ui, st, &settings);
            }
            Card::Probe => {
                let settings = self.settings();
                panels::active_probe(ui, st, &settings, &mut self.url_edit, &mut self.domain_edit);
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

    fn page(&mut self, ui: &mut egui::Ui, st: &UiState, cols: usize) {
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
        let compact = screen.height() < COMPACT_HEIGHT;

        self.close_pane_on_key(&ctx);
        let view = log_view(self.log_open, screen.width());
        if view != LogView::Hidden
            && let Some(newest) = st.log.back()
        {
            self.log_seen = self.log_seen.max(newest.ts);
        }

        if !compact {
            egui::Panel::top("header").show(ui, |ui| {
                ui.add_space(4.0);
                self.header(ui, &st);
                ui.add_space(4.0);
            });
        }
        if view == LogView::Side {
            let (min, max) = log_width_range(screen.width());
            egui::Panel::left("log_panel")
                .resizable(true)
                .default_size(min)
                .size_range(min..=max)
                .show(ui, |ui| self.log_pane(ui, &st));
        }
        // The page gets what the log panel leaves; the columns follow that width.
        let page_width = if view == LogView::Side {
            ui.available_width()
        } else {
            screen.width()
        };
        let cols = columns_for(page_width);
        if cols == 1 {
            egui::Panel::bottom("jumpbar").show(ui, |ui| self.jump_bar(ui, &st, view));
        }
        let info = about::Info {
            source: &st.source_label,
        };
        egui::CentralPanel::default().show(ui, |ui| {
            if self.about.view() == about::View::Screen {
                self.about.page(ui, &info);
                return;
            }
            if view == LogView::Full {
                self.log_pane(ui, &st);
                return;
            }
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if compact {
                        self.header(ui, &st);
                        ui.separator();
                    }
                    self.page(ui, &st, cols);
                });
        });

        self.about.show_window(&ctx, &info);

        let recording = self.with_settings(|s| s.recording);
        if let Some(save) = self.save.as_mut() {
            save.dialog(&ctx, &st, recording);
        }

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
            let drawn: Vec<Card> = top
                .iter()
                .copied()
                .chain(columns.iter().flat_map(|c| c.iter().copied()))
                .collect();
            for card in [Timeline, Connection, Profile, Findings, Probe, Networks] {
                assert_eq!(
                    drawn.iter().filter(|&&c| c == card).count(),
                    1,
                    "{cols} columns"
                );
            }
            assert_eq!(drawn.len(), 6);
        }
    }

    #[test]
    fn the_open_log_is_a_panel_from_960_points_and_a_pane_of_its_own_below() {
        assert_eq!(log_view(false, 400.0), LogView::Hidden);
        assert_eq!(log_view(false, 1600.0), LogView::Hidden);
        for w in [360.0, 700.0, 800.0, 959.0] {
            assert_eq!(log_view(true, w), LogView::Full, "{w}");
        }
        for w in [960.0, 1280.0, 3840.0] {
            assert_eq!(log_view(true, w), LogView::Side, "{w}");
        }
    }

    #[test]
    fn the_log_panel_is_between_a_third_and_two_thirds_and_leaves_a_column() {
        let (min, max) = log_width_range(1200.0);
        assert_eq!((min, max), (400.0, 800.0));
        // the page keeps a whole column even next to the widest panel from 960 points on
        for w in [960.0_f32, 1280.0, 1920.0] {
            let (_, max) = log_width_range(w);
            assert!(w - max >= 2.0 * PAGE_MARGIN + 300.0, "{w}");
        }
        // the columns follow what is left: three closed, two beside the smallest panel
        assert_eq!(columns_for(1200.0), 3);
        assert_eq!(columns_for(1200.0 - min), 2);
        assert_eq!(columns_for(1000.0 - 1000.0 * LOG_MIN_SHARE), 1);
    }

    fn line(ts: TimestampMs, level: LogLevel) -> LogLine {
        LogLine {
            ts,
            level,
            text: String::new(),
        }
    }

    #[test]
    fn the_log_button_counts_what_is_new_and_a_csv_error_makes_it_red() {
        let mut st = UiState::default();
        st.log.push_back(line(10, LogLevel::Info));
        st.log.push_back(line(20, LogLevel::Warn));
        st.log.push_back(line(30, LogLevel::Error));
        st.log.push_back(line(40, LogLevel::Warn));
        assert_eq!(unseen(&st.log, 0), (2, 1));
        assert_eq!(unseen(&st.log, 20), (1, 1)); // lines up to the seen time are not new
        assert_eq!(unseen(&st.log, 40), (0, 0));
        assert_eq!(log_badge(&st, 0), ("Log · 3".to_string(), Some(BAD)));
        assert_eq!(log_badge(&st, 30), ("Log · 1".to_string(), Some(WARN)));
        assert_eq!(log_badge(&st, 40), ("Log".to_string(), None));
        st.csv_error = Some("connection: disk full".into());
        assert_eq!(log_badge(&st, 40), ("Log · !".to_string(), Some(BAD)));
    }

    #[test]
    fn back_always_closes_the_log_and_esc_only_when_nothing_else_wants_it() {
        assert!(closes_pane(false, true, false, false));
        assert!(closes_pane(false, true, true, true));
        assert!(closes_pane(true, false, false, false));
        assert!(!closes_pane(true, false, true, false)); // typing in a text field
        assert!(!closes_pane(true, false, false, true)); // the adapter list is open
        assert!(!closes_pane(false, false, false, false));
    }

    #[test]
    fn every_jump_target_exists_in_the_single_column() {
        let (top, columns) = layout(1);
        let drawn: Vec<Card> = top.iter().chain(columns[0].iter()).copied().collect();
        for (sec, _) in Section::ALL {
            assert!(drawn.iter().any(|&c| section_start(c) == Some(sec)));
        }
    }
}
