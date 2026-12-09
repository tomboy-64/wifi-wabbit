//! One app for all platforms. The layout is responsive:
//! * wide (desktop, tablet landscape): NetHawk-style dashboard with side panel
//! * narrow (phone): tabs  Live · Roaming · Scan · Active · Log

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, RichText};
use wifi_wabbit_core::monitor::{Monitor, Settings, UiState};
use wifi_wabbit_core::traits::{Sources, Waker};

use crate::panels::{self, SharedSettings};
use crate::theme::{self, ACTIVE, BAD, MUTED, PASSIVE};

const WIDE_BREAKPOINT: f32 = 980.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Live,
    Roaming,
    Scan,
    Active,
    Log,
}

impl Tab {
    const ALL: [(Tab, &'static str); 5] = [
        (Tab::Live, "Live"),
        (Tab::Roaming, "Roaming"),
        (Tab::Scan, "Scan"),
        (Tab::Active, "Active"),
        (Tab::Log, "Log"),
    ];
}

pub struct WabbitApp {
    monitor: Monitor,
    tab: Tab,
    side_open: bool,
    url_edit: String,
}

impl WabbitApp {
    pub fn new(cc: &eframe::CreationContext<'_>, sources: Sources, log_dir: PathBuf) -> Self {
        theme::apply(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let waker: Waker = Arc::new(move || ctx.request_repaint());
        let monitor = Monitor::spawn(sources, log_dir, waker);
        let url_edit = monitor.settings.lock().map(|s| s.probe_url.clone()).unwrap_or_default();
        Self { monitor, tab: Tab::Live, side_open: true, url_edit }
    }

    fn settings(&self) -> SharedSettings {
        self.monitor.settings.clone()
    }

    fn with_settings<R>(&self, f: impl FnOnce(&mut Settings) -> R) -> R {
        f(&mut self.monitor.settings.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn header(&mut self, ui: &mut egui::Ui, st: &UiState, wide: bool) {
        let cfg = self.with_settings(|s| s.clone());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("wifi-wabbit").strong().size(18.0).color(PASSIVE));
            ui.label(theme::muted(concat!("v", env!("CARGO_PKG_VERSION"))).small());

            // 2 · Adapter selection and isolation
            let current = st
                .adapters
                .iter()
                .find(|a| Some(&a.id) == cfg.adapter_id.as_ref())
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "Select adapter".into());
            egui::ComboBox::from_id_salt("adapter").selected_text(current).width(if wide { 280.0 } else { 160.0 }).show_ui(ui, |ui| {
                for a in &st.adapters {
                    let mut sel = cfg.adapter_id.clone();
                    if ui.selectable_value(&mut sel, Some(a.id.clone()), format!("{}  ({})", a.name, a.id)).clicked() {
                        self.with_settings(|s| s.adapter_id = sel.clone());
                    }
                }
            });

            let rec_label = if cfg.recording { RichText::new("Stop").color(BAD) } else { RichText::new("Record") };
            if ui.button(rec_label).clicked() {
                self.with_settings(|s| s.recording = !s.recording);
            }
            if wide && ui.button(if self.side_open { "Hide network profile" } else { "Show network profile" }).clicked() {
                self.side_open = !self.side_open;
            }
            if st.simulated {
                theme::badge(ui, &st.source_label.to_uppercase(), ACTIVE);
            }
        });
    }

    // ───────── wide dashboard ─────────
    fn dashboard(&mut self, ui: &mut egui::Ui, st: &UiState) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            panels::timeline(ui, st);
            ui.add_space(8.0);
            ui.columns(2, |cols| {
                panels::connection(&mut cols[0], st);
                cols[0].add_space(8.0);
                panels::findings(&mut cols[0], st);

                panels::own_ssid_aps(&mut cols[1], st);
                cols[1].add_space(8.0);
                panels::other_networks(&mut cols[1], st);
            });
        });
    }

    fn side_panel(&mut self, ui: &mut egui::Ui, st: &UiState) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            panels::network_details(ui, st);
            ui.add_space(8.0);
            let settings = self.settings();
            panels::active_probe(ui, st, &settings, &mut self.url_edit);
        });
    }

    // ───────── narrow tab view ─────────
    fn tabs(&mut self, ui: &mut egui::Ui, st: &UiState) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.tab {
            Tab::Live => {
                panels::connection(ui, st);
                ui.add_space(8.0);
                panels::network_details(ui, st);
            }
            Tab::Roaming => {
                panels::timeline(ui, st);
                ui.add_space(8.0);
                panels::findings(ui, st);
            }
            Tab::Scan => {
                panels::own_ssid_aps(ui, st);
                ui.add_space(8.0);
                panels::other_networks(ui, st);
            }
            Tab::Active => {
                let settings = self.settings();
                panels::active_probe(ui, st, &settings, &mut self.url_edit);
            }
            Tab::Log => {
                let rec = self.with_settings(|s| s.recording);
                theme::card(ui, "Log & recording", None, |ui| {
                    panels::recording_info(ui, st, rec);
                    ui.add_space(4.0);
                    panels::log(ui, st, 420.0);
                });
            }
        });
    }
}

impl eframe::App for WabbitApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let st: UiState = self.monitor.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let wide = ctx.content_rect().width() >= WIDE_BREAKPOINT;

        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(4.0);
            self.header(ui, &st, wide);
            ui.add_space(4.0);
        });

        if wide {
            let rec = self.with_settings(|s| s.recording);
            egui::Panel::bottom("log_panel").resizable(true).default_size(150.0).show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Log & recording").strong());
                    panels::recording_info(ui, &st, rec);
                });
                panels::log(ui, &st, f32::INFINITY);
            });
            if self.side_open {
                egui::Panel::right("side").resizable(true).default_size(360.0).show(ui, |ui| {
                    ui.add_space(6.0);
                    self.side_panel(ui, &st);
                });
            }
            egui::CentralPanel::default().show(ui, |ui| self.dashboard(ui, &st));
        } else {
            egui::Panel::bottom("tabbar").show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 4.0 * ui.spacing().item_spacing.x) / Tab::ALL.len() as f32;
                    for (t, label) in Tab::ALL {
                        let active = self.tab == t;
                        let accent = if t == Tab::Active { ACTIVE } else { PASSIVE };
                        let text = RichText::new(label).strong().color(if active { accent } else { MUTED });
                        if ui.add_sized([w, 38.0], egui::Button::selectable(active, text)).clicked() {
                            self.tab = t;
                        }
                    }
                });
                ui.add_space(4.0);
            });
            egui::CentralPanel::default().show(ui, |ui| self.tabs(ui, &st));
        }

        // Safety net in case the worker ticks slower than expected.
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}
