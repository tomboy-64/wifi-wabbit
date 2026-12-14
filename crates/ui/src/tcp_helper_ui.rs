//! The controls of the TCP statistics helper (Windows without administrator rights): one line
//! that says what the state is, one button, and the dialog that explains what happens and asks
//! the question *before* Windows asks its own.
//!
//! Nothing is shown where no helper is needed ([`TcpHelperStatus::NotNeeded`]).

use eframe::egui::{self, Color32, Id, RichText, Ui};
use wifi_wabbit_core::tcp_helper::TcpHelperStatus;

use crate::panels::SharedSettings;
use crate::theme::{BAD, MUTED, WARN};

/// The title of the dialog – the question itself.
pub const DIALOG_TITLE: &str = "Measure TCP statistics with administrator rights?";
/// What the answer "Yes" leads to.
pub const YES: &str = "Yes, continue to Windows' prompt";
pub const NO: &str = "No, not now";

/// The paragraphs of the dialog, in order. The last one repeats the question in plain words.
pub const DIALOG_TEXT: [&str; 5] = [
    "Windows shows the round-trip time and retransmissions of TCP connections only to programs \
     with administrator rights. wifi-wabbit itself stays a normal program. It would start a small \
     helper (a second copy of itself) that has those rights and does only this one job.",
    "What the helper does: it switches on Windows' TCP statistics for the established \
     connections on this Wi-Fi adapter – those of every program, not only of wifi-wabbit – and \
     reads them once a second. It hands the numbers to wifi-wabbit on this computer only; it \
     does not send anything over the network and does not read what is in your traffic.",
    "What happens next: Windows opens its own prompt (\"Do you want to allow this app to make \
     changes to your device?\"). Answer Yes there to switch TCP statistics on, No to leave them \
     off. Windows words its prompt itself and may call the program \"unknown publisher\".",
    "The helper ends when you click Stop or close wifi-wabbit; the next start asks again. \
     Nothing is installed. Windows keeps the statistics switched on for each connection that was \
     measured until that connection closes, also after the helper has ended. They only make \
     Windows count; they change no connection.",
    "Do you want to start the helper and answer Windows' prompt?",
];

fn open_id() -> Id {
    Id::unique("tcp_helper_dialog_open")
}

fn is_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(open_id())).unwrap_or(false)
}

fn set_open(ctx: &egui::Context, open: bool) {
    ctx.data_mut(|d| d.insert_temp(open_id(), open));
}

fn request(settings: &SharedSettings, on: bool) {
    settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tcp_helper_request = Some(on);
}

/// The sentence for the state, and its colour. `None` = nothing to say.
pub fn status_text(s: &TcpHelperStatus) -> Option<(String, Color32)> {
    Some(match s {
        TcpHelperStatus::NotNeeded => return None,
        TcpHelperStatus::Idle => (
            "TCP statistics are off: Windows allows them only with administrator rights.".into(),
            MUTED,
        ),
        TcpHelperStatus::Starting => (
            "Waiting for Windows' prompt … answer it to switch TCP statistics on.".into(),
            WARN,
        ),
        TcpHelperStatus::Active => (
            "TCP statistics are on – measured by the administrator helper.".into(),
            MUTED,
        ),
        TcpHelperStatus::Declined => (
            "Windows' prompt was answered with No – TCP statistics stay off.".into(),
            MUTED,
        ),
        TcpHelperStatus::Failed(why) => (
            format!("TCP statistics are off: the helper could not run ({why})."),
            BAD,
        ),
    })
}

/// The label of the one button for the state, and whether it ends the helper.
pub fn button(s: &TcpHelperStatus) -> Option<(&'static str, bool)> {
    match s {
        TcpHelperStatus::NotNeeded => None,
        TcpHelperStatus::Idle => Some(("Enable TCP statistics …", false)),
        TcpHelperStatus::Declined | TcpHelperStatus::Failed(_) => Some(("Try again …", false)),
        TcpHelperStatus::Starting => Some(("Cancel", true)),
        TcpHelperStatus::Active => Some(("Stop", true)),
    }
}

/// The status line and its button. "Enable" does not start anything: it opens the dialog.
/// "Stop" and "Cancel" act at once.
pub fn controls(ui: &mut Ui, s: &TcpHelperStatus, settings: &SharedSettings) {
    let (Some((text, color)), Some((label, ends))) = (status_text(s), button(s)) else {
        return;
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(text).color(color));
        if ui.button(label).clicked() {
            if ends {
                request(settings, false);
            } else {
                set_open(ui.ctx(), true);
            }
        }
    });
}

/// The dialog, while it is open. Call it once per frame, anywhere. "Yes" asks the monitor to
/// start the helper (Windows' own prompt follows); "No" and Escape close it and change nothing.
pub fn dialog(ctx: &egui::Context, s: &TcpHelperStatus, settings: &SharedSettings) {
    if !is_open(ctx) {
        return;
    }
    // The state moved on while the dialog was open (the helper is on, or the platform needs none).
    if matches!(
        s,
        TcpHelperStatus::NotNeeded | TcpHelperStatus::Starting | TcpHelperStatus::Active
    ) {
        set_open(ctx, false);
        return;
    }
    let mut answer = None;
    let modal = egui::Modal::new(Id::unique("tcp_helper_modal")).show(ctx, |ui| {
        ui.set_max_width(440.0);
        ui.heading(DIALOG_TITLE);
        ui.add_space(8.0);
        for (i, p) in DIALOG_TEXT.iter().enumerate() {
            let text = if i == DIALOG_TEXT.len() - 1 {
                RichText::new(*p).strong()
            } else {
                RichText::new(*p)
            };
            ui.add(egui::Label::new(text).wrap());
            ui.add_space(6.0);
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button(YES).clicked() {
                answer = Some(true);
            }
            if ui.button(NO).clicked() {
                answer = Some(false);
            }
        });
    });
    if modal.should_close() {
        answer = Some(false);
    }
    if let Some(yes) = answer {
        set_open(ctx, false);
        if yes {
            request(settings, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Pos2, Rect, vec2};
    use std::sync::{Arc, Mutex};
    use wifi_wabbit_core::monitor::Settings;

    type Shapes = Vec<egui::epaint::ClippedShape>;

    fn ctx() -> egui::Context {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        ctx
    }

    fn settings() -> SharedSettings {
        Arc::new(Mutex::new(Settings::default()))
    }

    fn texts(shapes: &Shapes) -> Vec<String> {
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

    fn shows(shapes: &Shapes, text: &str) -> bool {
        texts(shapes).iter().any(|t| t == text)
    }

    fn centre(shapes: &Shapes, text: &str) -> Pos2 {
        fn walk(s: &egui::Shape, text: &str) -> Option<Pos2> {
            match s {
                egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, text)),
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.pos + t.galley.rect.center().to_vec2())
                }
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|c| walk(&c.shape, text))
            .unwrap_or_else(|| panic!("{text:?} is not on screen: {:?}", texts(shapes)))
    }

    /// One frame with the given events, drawing what the cards draw.
    fn frame(
        ctx: &egui::Context,
        status: &TcpHelperStatus,
        s: &SharedSettings,
        events: Vec<egui::Event>,
    ) -> Shapes {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640.0, 700.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            controls(ui, status, s);
            dialog(ui.ctx(), status, s);
        });
        out.textures_delta.clear();
        out.shapes
    }

    /// Moves to `at`, presses and releases, and shows a last frame with the result.
    fn click(
        ctx: &egui::Context,
        status: &TcpHelperStatus,
        s: &SharedSettings,
        at: Pos2,
    ) -> Shapes {
        let b = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(ctx, status, s, vec![egui::Event::PointerMoved(at)]);
        frame(ctx, status, s, vec![b(true)]);
        frame(ctx, status, s, vec![b(false)]);
        frame(ctx, status, s, vec![]);
        frame(ctx, status, s, vec![])
    }

    #[test]
    fn each_state_says_what_it_is_and_offers_the_one_fitting_button() {
        use TcpHelperStatus::*;
        assert_eq!(status_text(&NotNeeded), None);
        assert_eq!(button(&NotNeeded), None);
        let cases = [
            (Idle, "off", "Enable TCP statistics …", false),
            (Starting, "Waiting for Windows' prompt", "Cancel", true),
            (Active, "are on", "Stop", true),
            (Declined, "answered with No", "Try again …", false),
            (Failed("it broke".into()), "it broke", "Try again …", false),
        ];
        for (s, text, label, ends) in cases {
            let (t, _) = status_text(&s).unwrap();
            assert!(t.contains(text), "{s:?}: {t}");
            assert_eq!(button(&s), Some((label, ends)), "{s:?}");
        }
    }

    #[test]
    fn the_dialog_explains_and_ends_in_a_question_with_two_clear_answers() {
        assert!(DIALOG_TITLE.ends_with('?'));
        assert!(DIALOG_TEXT.last().unwrap().ends_with('?'));
        let all = DIALOG_TEXT.join(" ");
        for want in [
            "administrator",
            "second copy of itself",
            "Windows opens its own prompt",
            "Answer Yes there",
            "does not send anything over the network",
            "ends when you click Stop or close wifi-wabbit",
            "those of every program",
            "until that connection closes, also after the helper has ended",
        ] {
            assert!(all.contains(want), "{want}");
        }
        assert!(YES.starts_with("Yes") && NO.starts_with("No"));
    }

    #[test]
    fn nothing_is_drawn_where_no_helper_is_needed() {
        let shapes = frame(&ctx(), &TcpHelperStatus::NotNeeded, &settings(), vec![]);
        assert!(texts(&shapes).is_empty(), "{:?}", texts(&shapes));
    }

    #[test]
    fn enable_opens_the_dialog_without_requesting_anything_and_yes_requests_once() {
        let (ctx, s, st) = (ctx(), settings(), TcpHelperStatus::Idle);
        let shapes = frame(&ctx, &st, &s, vec![]);
        assert!(!shows(&shapes, DIALOG_TITLE));
        let enable = centre(&shapes, "Enable TCP statistics …");

        let shapes = click(&ctx, &st, &s, enable);
        assert!(shows(&shapes, DIALOG_TITLE), "{:?}", texts(&shapes));
        assert!(shows(&shapes, YES) && shows(&shapes, NO));
        assert_eq!(
            s.lock().unwrap().tcp_helper_request,
            None,
            "opening the dialog asks for nothing"
        );

        let shapes = click(&ctx, &st, &s, centre(&shapes, YES));
        assert_eq!(s.lock().unwrap().tcp_helper_request, Some(true));
        assert!(!shows(&shapes, DIALOG_TITLE), "the dialog closes");
    }

    #[test]
    fn no_and_escape_close_the_dialog_and_ask_for_nothing() {
        for by_key in [false, true] {
            let (ctx, s, st) = (ctx(), settings(), TcpHelperStatus::Idle);
            set_open(&ctx, true);
            frame(&ctx, &st, &s, vec![]);
            let shapes = frame(&ctx, &st, &s, vec![]);
            assert!(shows(&shapes, DIALOG_TITLE));
            let shapes = if by_key {
                frame(
                    &ctx,
                    &st,
                    &s,
                    vec![egui::Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Default::default(),
                    }],
                );
                frame(&ctx, &st, &s, vec![])
            } else {
                click(&ctx, &st, &s, centre(&shapes, NO))
            };
            assert!(!shows(&shapes, DIALOG_TITLE), "closed (key: {by_key})");
            assert_eq!(s.lock().unwrap().tcp_helper_request, None, "key: {by_key}");
        }
    }

    #[test]
    fn stop_and_cancel_act_at_once_without_a_dialog() {
        for st in [TcpHelperStatus::Active, TcpHelperStatus::Starting] {
            let (ctx, s) = (ctx(), settings());
            let shapes = frame(&ctx, &st, &s, vec![]);
            let at = centre(&shapes, button(&st).unwrap().0);
            let shapes = click(&ctx, &st, &s, at);
            assert_eq!(s.lock().unwrap().tcp_helper_request, Some(false), "{st:?}");
            assert!(!shows(&shapes, DIALOG_TITLE), "{st:?}");
        }
    }

    #[test]
    fn a_dialog_left_open_closes_when_the_state_no_longer_offers_it() {
        let (ctx, s) = (ctx(), settings());
        set_open(&ctx, true);
        let shapes = frame(&ctx, &TcpHelperStatus::Active, &s, vec![]);
        assert!(!shows(&shapes, DIALOG_TITLE));
        assert!(!is_open(&ctx));
    }
}
