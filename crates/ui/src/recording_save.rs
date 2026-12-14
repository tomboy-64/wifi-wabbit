//! "Save as" for recordings: the current recording – the last one when none is running – as one
//! zip file, wherever the user wants it.
//!
//! The file dialog belongs to the platform ([`SaveDialog`]); the desktop app brings the native one.
//! Android has no such dialog for a program without Java code: it brings [`ZipExport`] instead –
//! the zip is written to a scratch file and handed to the system (Downloads folder, share sheet),
//! one button per way. Where a platform brings neither, no button is drawn. The dialog or the
//! hand-over and the zip run on a thread of their own: the window stays alive, and the monitor
//! never waits for either.
//!
//! A recording that is still running can be saved, with a warning first: the zip then ends where
//! the recording is now (see `core::recording`). A name typed without an extension gets `.zip`;
//! when a file of that name exists, the program asks before it replaces it (the native dialog could
//! not: it saw the name without the extension).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Id, RichText, Ui};
use wifi_wabbit_core::monitor::UiState;
use wifi_wabbit_core::recording::{self, ZipSummary};

use crate::theme::{BAD, MUTED, OK};

/// The platform's "Save as" dialog.
pub trait SaveDialog: Send + Sync {
    /// Asks where to put the zip, `suggested_name` pre-filled; waits until the dialog is closed.
    /// `None`: cancelled.
    fn ask_zip_path(&self, suggested_name: &str) -> Option<PathBuf>;
    /// What to do when the dialog never opens (a platform whose dialog may be missing says so);
    /// it is added to the tooltip of the button. `None`: nothing to add.
    fn hint(&self) -> Option<&str> {
        None
    }
}

/// One way a platform takes the zip without a file dialog (a button each).
pub struct ExportAction {
    /// The button.
    pub label: &'static str,
    /// What the result next to the button says once it worked ("Saved", "Shared").
    pub done: &'static str,
    /// The button's tooltip.
    pub tip: &'static str,
}

/// What a platform without a file dialog does with the finished zip.
pub trait ZipExport: Send + Sync {
    /// The ways to hand the zip over, in button order.
    fn actions(&self) -> &'static [ExportAction];
    /// A folder the program may write the zip to for the moment of the hand-over.
    fn scratch_dir(&self) -> PathBuf;
    /// Hands `zip` (named `name`) over. Returns where it went, for the tooltip of the result, or
    /// why it did not work. The scratch file is deleted afterwards.
    fn export(&self, action: usize, zip: &Path, name: &str) -> Result<String, String>;
}

pub const BUTTON: &str = "Save as …";
pub const BUTTON_BUSY: &str = "Saving …";
const BUTTON_TIP: &str = "Save the current recording as one zip file – the last one when no \
recording is running. The zip holds the CSV files of that recording (see docs/CSV.md).";
const BUTTON_TIP_NONE: &str = "Nothing has been recorded yet.";

pub const WARN_TITLE: &str = "The recording is still running";
pub const WARN_TEXT: [&str; 2] = [
    "The zip will contain only what has been recorded until now. Everything recorded afterwards \
     is missing from it, and the last rows of the files may be cut off at the moment of saving.",
    "For a complete recording, stop it first and save it afterwards.",
];
pub const WARN_YES: &str = "Save anyway";
pub const WARN_NO: &str = "Cancel";

pub const REPLACE_TITLE: &str = "Replace the existing file?";
pub const REPLACE_TEXT: &str = "The name had no extension, so .zip was added – and a file of that name exists already. \
     Saving replaces it; what it holds is gone.";
pub const REPLACE_YES: &str = "Replace";
pub const REPLACE_NO: &str = "Cancel";

/// How long the result stays next to the button.
const RESULT_SHOWN: Duration = Duration::from_secs(12);
/// How often the folder is looked at for the last recording (no recording of this run yet).
const RESCAN: Duration = Duration::from_secs(3);

/// What became of a save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The dialog was cancelled: nothing happened.
    Cancelled,
    Saved {
        path: PathBuf,
        summary: ZipSummary,
    },
    /// Handed over by a [`ZipExport`]: `place` says where it went.
    Exported {
        done: &'static str,
        place: String,
        summary: ZipSummary,
    },
    Failed(String),
    /// The name got `.zip` from us and a file of that name exists: nothing was written, the
    /// person is asked first.
    Exists(PathBuf),
}

/// Packs the recording into `dest`. Blocking.
pub fn pack(source: &Path, dest: &Path) -> Outcome {
    match recording::zip_recording(source, dest) {
        Ok(summary) => Outcome::Saved {
            path: dest.to_path_buf(),
            summary,
        },
        Err(e) => Outcome::Failed(format!("Could not save {}: {e}", dest.display())),
    }
}

/// The whole job: look at the recording, ask where to put it, pack it. Blocking.
pub fn run_job(dialog: &dyn SaveDialog, source: &Path) -> Outcome {
    if !recording::has_files(source) {
        return Outcome::Failed("The recording has no files yet.".into());
    }
    let Some(mut dest) = dialog.ask_zip_path(&recording::suggested_zip_name(source)) else {
        return Outcome::Cancelled;
    };
    // a name typed without an extension is still a zip. The dialog asked about the name it saw:
    // a file that has the name with the extension was not asked about – that is ours to ask
    // (a folder of that name is no question: packing it fails with the reason)
    if dest.extension().is_none() {
        dest.set_extension("zip");
        if dest.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
            return Outcome::Exists(dest);
        }
    }
    pack(source, &dest)
}

/// The whole job of a platform without a file dialog: pack the recording into the scratch folder,
/// hand it over, remove the scratch file. Blocking.
pub fn run_export(export: &dyn ZipExport, action: usize, source: &Path) -> Outcome {
    let Some(act) = export.actions().get(action) else {
        return Outcome::Failed("No such action.".into());
    };
    if !recording::has_files(source) {
        return Outcome::Failed("The recording has no files yet.".into());
    }
    let name = recording::suggested_zip_name(source);
    let scratch = export.scratch_dir();
    if let Err(e) = std::fs::create_dir_all(&scratch) {
        return Outcome::Failed(format!("Could not prepare {}: {e}", scratch.display()));
    }
    let zip = scratch.join(&name);
    let summary = match recording::zip_recording(source, &zip) {
        Ok(s) => s,
        Err(e) => {
            let _ = std::fs::remove_file(&zip);
            return Outcome::Failed(format!("Could not pack the recording: {e}"));
        }
    };
    let handed = export.export(action, &zip, &name);
    let _ = std::fs::remove_file(&zip);
    match handed {
        Ok(place) => Outcome::Exported {
            done: act.done,
            place,
            summary,
        },
        Err(why) => Outcome::Failed(why),
    }
}

/// The folder to save: this run's recording (running, or the last one), else the newest one in
/// the log directory – from an earlier start of the program.
pub fn source_of(st: &UiState) -> Option<PathBuf> {
    st.recording_span
        .as_ref()
        .map(|s| s.dir.clone())
        .filter(|d| d.is_dir())
        .or_else(|| recording::latest_recording(&st.log_dir))
}

enum Phase {
    Idle,
    Working,
    /// Waiting for the answer to "replace the existing file?": the file, and the recording for it.
    Replace(PathBuf, PathBuf),
    Done(Outcome, Instant),
}

/// What the platform brings.
#[derive(Clone)]
enum Target {
    Dialog(Arc<dyn SaveDialog>),
    Export(Arc<dyn ZipExport>),
}

/// The state of the buttons, the warning and the running job.
pub struct SaveAs {
    target: Target,
    phase: Arc<Mutex<Phase>>,
    /// The warning is open.
    warn: bool,
    /// The button the warning was opened by (the action that follows a "Save anyway").
    action: usize,
    /// The last recording found in the folder, and when we looked.
    found: Option<(Instant, Option<PathBuf>)>,
}

impl SaveAs {
    pub fn new(dialog: Arc<dyn SaveDialog>) -> Self {
        Self::with_target(Target::Dialog(dialog))
    }

    /// For a platform without a file dialog: a button per [`ZipExport::actions`].
    pub fn with_export(export: Arc<dyn ZipExport>) -> Self {
        Self::with_target(Target::Export(export))
    }

    fn with_target(target: Target) -> Self {
        Self {
            target,
            phase: Arc::new(Mutex::new(Phase::Idle)),
            warn: false,
            action: 0,
            found: None,
        }
    }

    fn phase(&self) -> std::sync::MutexGuard<'_, Phase> {
        self.phase.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn busy(&self) -> bool {
        matches!(*self.phase(), Phase::Working)
    }

    /// A job runs or a question about its result is open: no second one starts.
    fn locked(&self) -> bool {
        matches!(*self.phase(), Phase::Working | Phase::Replace(..))
    }

    /// The tooltip of the "Save as" button: what it does, and the platform's hint for a dialog
    /// that does not open.
    fn dialog_tip(&self) -> String {
        match &self.target {
            Target::Dialog(d) => match d.hint() {
                Some(h) => format!("{BUTTON_TIP}\n\n{h}"),
                None => BUTTON_TIP.to_string(),
            },
            Target::Export(_) => String::new(),
        }
    }

    /// [`source_of`] without looking at the disk every frame.
    fn source(&mut self, st: &UiState) -> Option<PathBuf> {
        if let Some(s) = st.recording_span.as_ref().filter(|s| s.dir.is_dir()) {
            return Some(s.dir.clone());
        }
        let stale = self
            .found
            .as_ref()
            .is_none_or(|(t, _)| t.elapsed() > RESCAN);
        if stale {
            self.found = Some((Instant::now(), source_of(st)));
        }
        self.found.as_ref().and_then(|f| f.1.clone())
    }

    /// Opens the dialog (or hands the zip over: `action`) and packs the recording, on a thread.
    fn start(&mut self, ctx: &egui::Context, source: PathBuf, action: usize) {
        let target = self.target.clone();
        let job_source = source.clone();
        self.spawn(ctx, source, move || match &target {
            Target::Dialog(d) => run_job(d.as_ref(), &job_source),
            Target::Export(e) => run_export(e.as_ref(), action, &job_source),
        });
    }

    /// Runs `job` on a thread and files its outcome: nothing for a cancel, the question for an
    /// existing file (`source` is what the answer packs), else the result next to the button.
    fn spawn(
        &mut self,
        ctx: &egui::Context,
        source: PathBuf,
        job: impl FnOnce() -> Outcome + Send + 'static,
    ) {
        *self.phase() = Phase::Working;
        let (phase, ctx) = (self.phase.clone(), ctx.clone());
        std::thread::Builder::new()
            .name("wabbit-save-zip".into())
            .spawn(move || {
                let outcome = job();
                *phase.lock().unwrap_or_else(|e| e.into_inner()) = match outcome {
                    Outcome::Cancelled => Phase::Idle,
                    Outcome::Exists(dest) => Phase::Replace(dest, source),
                    o => Phase::Done(o, Instant::now()),
                };
                ctx.request_repaint();
            })
            .map_err(|e| {
                *self.phase() = Phase::Done(
                    Outcome::Failed(format!("Could not start saving: {e}")),
                    Instant::now(),
                );
            })
            .ok();
    }

    /// The buttons and, for a while after a save, what came of it. `recording`: one is running.
    pub fn controls(&mut self, ui: &mut Ui, st: &UiState, recording: bool) {
        let source = self.source(st);
        let busy = self.busy();
        let locked = self.locked();
        let buttons: Vec<(&str, String)> = match &self.target {
            Target::Dialog(_) => vec![(BUTTON, self.dialog_tip())],
            Target::Export(e) => e
                .actions()
                .iter()
                .map(|a| (a.label, a.tip.to_string()))
                .collect(),
        };
        for (i, (label, tip)) in buttons.into_iter().enumerate() {
            let label = if busy { BUTTON_BUSY } else { label };
            let r = ui.add_enabled(source.is_some() && !locked, egui::Button::new(label));
            let r = r.on_hover_text(if source.is_some() {
                tip.as_str()
            } else {
                BUTTON_TIP_NONE
            });
            if r.clicked()
                && let Some(source) = source.clone()
            {
                if recording {
                    self.warn = true;
                    self.action = i;
                } else {
                    self.start(ui.ctx(), source, i);
                }
            }
        }
        let shown = match &*self.phase() {
            Phase::Done(o, at) if at.elapsed() < RESULT_SHOWN => Some((o.clone(), *at)),
            _ => None,
        };
        if let Some((outcome, at)) = shown {
            let (text, color, tip) = result_text(&outcome);
            ui.label(RichText::new(text).color(color))
                .on_hover_text(tip);
            ui.ctx()
                .request_repaint_after(RESULT_SHOWN.saturating_sub(at.elapsed()));
        }
    }

    /// The warning and the question about an existing file, while they are open. Call it once per
    /// frame.
    pub fn dialog(&mut self, ctx: &egui::Context, st: &UiState, recording: bool) {
        self.warning(ctx, st, recording);
        self.replace_question(ctx);
    }

    /// "Replace the existing file?": Replace packs into it, Cancel (or Escape) leaves it alone.
    fn replace_question(&mut self, ctx: &egui::Context) {
        let dest = match &*self.phase() {
            Phase::Replace(d, _) => d.clone(),
            _ => return,
        };
        let mut answer = None;
        let modal = egui::Modal::new(Id::unique("replace_zip_modal")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading(REPLACE_TITLE);
            ui.add_space(8.0);
            ui.add(egui::Label::new(RichText::new(dest.display().to_string()).strong()).wrap());
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(REPLACE_TEXT)).wrap());
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button(REPLACE_YES).clicked() {
                    answer = Some(true);
                }
                if ui.button(REPLACE_NO).clicked() {
                    answer = Some(false);
                }
            });
        });
        if modal.should_close() {
            answer = Some(false);
        }
        if let Some(yes) = answer {
            self.answer_replace(ctx, yes);
        }
    }

    /// The answer to the question about an existing file: `true` packs into it, `false` leaves it.
    fn answer_replace(&mut self, ctx: &egui::Context, yes: bool) {
        // the lock is held only inside this block: `spawn` takes it again
        let asked = {
            let mut phase = self.phase();
            match &*phase {
                Phase::Replace(dest, source) => {
                    let asked = (dest.clone(), source.clone());
                    *phase = Phase::Idle;
                    Some(asked)
                }
                _ => None, // no question was open: nothing changes
            }
        };
        if let (true, Some((dest, source))) = (yes, asked) {
            self.spawn(ctx, source.clone(), move || pack(&source, &dest));
        }
    }

    fn warning(&mut self, ctx: &egui::Context, st: &UiState, recording: bool) {
        if !self.warn {
            return;
        }
        // the recording ended while the question was open: the warning is moot, nothing is saved
        if !recording {
            self.warn = false;
            return;
        }
        let mut answer = None;
        let modal = egui::Modal::new(Id::unique("save_recording_modal")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading(WARN_TITLE);
            ui.add_space(8.0);
            for p in WARN_TEXT {
                ui.add(egui::Label::new(RichText::new(p)).wrap());
                ui.add_space(6.0);
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button(WARN_YES).clicked() {
                    answer = Some(true);
                }
                if ui.button(WARN_NO).clicked() {
                    answer = Some(false);
                }
            });
        });
        if modal.should_close() {
            answer = Some(false);
        }
        if let Some(yes) = answer {
            self.warn = false;
            if yes && let Some(source) = self.source(st) {
                self.start(ctx, source, self.action);
            }
        }
    }
}

/// The words, colour and tooltip for the result of a save. [`Outcome::Cancelled`] and
/// [`Outcome::Exists`] never reach it.
fn result_text(o: &Outcome) -> (String, egui::Color32, String) {
    match o {
        Outcome::Saved { path, summary } => (
            "Saved".into(),
            OK,
            format!(
                "{}\n{} file{} in the zip",
                path.display(),
                summary.files,
                if summary.files == 1 { "" } else { "s" }
            ),
        ),
        Outcome::Exported {
            done,
            place,
            summary,
        } => (
            (*done).into(),
            OK,
            format!(
                "{place}\n{} file{} in the zip",
                summary.files,
                if summary.files == 1 { "" } else { "s" }
            ),
        ),
        Outcome::Failed(why) => ("Not saved".into(), BAD, why.clone()),
        Outcome::Cancelled | Outcome::Exists(_) => (String::new(), MUTED, String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wifi_wabbit_core::monitor::RecordingSpan;

    /// A dialog that answers with a fixed path (or cancels) and remembers what it was asked.
    struct Fake {
        answer: Option<PathBuf>,
        asked: Mutex<Vec<String>>,
        calls: AtomicUsize,
    }

    impl Fake {
        fn new(answer: Option<PathBuf>) -> Self {
            Self {
                answer,
                asked: Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl SaveDialog for Fake {
        fn ask_zip_path(&self, suggested_name: &str) -> Option<PathBuf> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.asked.lock().unwrap().push(suggested_name.to_string());
            self.answer.clone()
        }
    }

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("wabbit_save_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// A log directory with one recording folder holding one file.
    fn log_dir_with_recording(name: &str, folder: &str) -> (PathBuf, PathBuf) {
        let base = tmp(name);
        let dir = base.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{folder}_001_link.csv")), "ts_ms\n1\n").unwrap();
        (base, dir)
    }

    /// A dialog that has a hint for the tooltip.
    struct Hinting;

    impl SaveDialog for Hinting {
        fn ask_zip_path(&self, _: &str) -> Option<PathBuf> {
            None
        }
        fn hint(&self) -> Option<&str> {
            Some("If nothing opens, install a file dialog.")
        }
    }

    #[test]
    fn the_tooltip_of_the_button_carries_the_hint_of_the_platform_when_it_has_one() {
        let s = SaveAs::new(Arc::new(Fake::new(None)));
        assert_eq!(s.dialog_tip(), BUTTON_TIP);
        let s = SaveAs::new(Arc::new(Hinting));
        let tip = s.dialog_tip();
        assert!(
            tip.starts_with(BUTTON_TIP)
                && tip.ends_with("If nothing opens, install a file dialog."),
            "{tip}"
        );
        assert!(tip.contains("\n\n"));
    }

    #[test]
    fn the_job_asks_with_the_start_time_in_the_name_and_writes_the_zip() {
        let (base, dir) = log_dir_with_recording("job", "20261212_003012");
        let dest = base.join("mine.zip");
        let fake = Fake::new(Some(dest.clone()));
        let o = run_job(&fake, &dir);
        assert_eq!(
            *fake.asked.lock().unwrap(),
            vec!["wifi-wabbit-20261212_003012.zip".to_string()]
        );
        match o {
            Outcome::Saved { path, summary } => {
                assert_eq!((path, summary.files), (dest.clone(), 1));
            }
            o => panic!("{o:?}"),
        }
        assert!(dest.is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_name_without_extension_becomes_a_zip_and_a_cancel_changes_nothing() {
        let (base, dir) = log_dir_with_recording("ext", "20261212_003012");
        let o = run_job(&Fake::new(Some(base.join("typed"))), &dir);
        assert!(
            matches!(&o, Outcome::Saved { path, .. } if path == &base.join("typed.zip")),
            "{o:?}"
        );
        assert!(base.join("typed.zip").is_file() && !base.join("typed").exists());
        let o = run_job(&Fake::new(None), &dir);
        assert_eq!(o, Outcome::Cancelled);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_existing_file_that_only_got_the_extension_from_us_is_asked_about_first() {
        let (base, dir) = log_dir_with_recording("exists", "20261212_003012");
        std::fs::write(base.join("typed.zip"), "old report").unwrap();
        // typed without extension: `typed.zip` is not what the dialog saw – we ask, nothing is written
        let o = run_job(&Fake::new(Some(base.join("typed"))), &dir);
        assert_eq!(o, Outcome::Exists(base.join("typed.zip")));
        assert_eq!(
            std::fs::read_to_string(base.join("typed.zip")).unwrap(),
            "old report"
        );
        // typed with the extension: the dialog asked about that name already, so it is written
        let o = run_job(&Fake::new(Some(base.join("typed.zip"))), &dir);
        assert!(matches!(&o, Outcome::Saved { .. }), "{o:?}");
        assert_ne!(
            std::fs::read(base.join("typed.zip")).unwrap(),
            b"old report"
        );
        // a folder of that name is no question: packing fails with the reason
        std::fs::create_dir(base.join("folder.zip")).unwrap();
        let o = run_job(&Fake::new(Some(base.join("folder"))), &dir);
        assert!(
            matches!(&o, Outcome::Failed(m) if m.contains("folder.zip")),
            "{o:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn nothing_recorded_or_an_unwritable_place_is_said_not_swallowed() {
        let base = tmp("fail");
        let empty = base.join("20261212_003012");
        std::fs::create_dir_all(&empty).unwrap();
        // no file yet: no dialog at all
        let fake = Fake::new(Some(base.join("x.zip")));
        let o = run_job(&fake, &empty);
        assert!(
            matches!(&o, Outcome::Failed(m) if m.contains("no files yet")),
            "{o:?}"
        );
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
        // a place that cannot be written
        std::fs::write(empty.join("20261212_003012_001_a.csv"), "x").unwrap();
        let bad = base.join("missing-folder").join("x.zip");
        let o = run_job(&Fake::new(Some(bad.clone())), &empty);
        assert!(
            matches!(&o, Outcome::Failed(m) if m.contains("Could not save") && m.contains("missing-folder")),
            "{o:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    static ACTIONS: [ExportAction; 2] = [
        ExportAction {
            label: "Save",
            done: "Saved",
            tip: "tip one",
        },
        ExportAction {
            label: "Share …",
            done: "Shared",
            tip: "tip two",
        },
    ];

    /// Takes the zip the way Android does: remembers what it saw (action, name, file there), can refuse.
    struct FakeExport {
        scratch: PathBuf,
        refuse: bool,
        seen: Mutex<Vec<(usize, String, bool)>>,
    }

    impl ZipExport for FakeExport {
        fn actions(&self) -> &'static [ExportAction] {
            &ACTIONS
        }
        fn scratch_dir(&self) -> PathBuf {
            self.scratch.clone()
        }
        fn export(&self, action: usize, zip: &Path, name: &str) -> Result<String, String> {
            self.seen
                .lock()
                .unwrap()
                .push((action, name.to_string(), zip.is_file()));
            if self.refuse {
                Err("no space left".into())
            } else {
                Ok(format!("Download/wifi-wabbit/{name}"))
            }
        }
    }

    fn fake_export(base: &Path, refuse: bool) -> FakeExport {
        FakeExport {
            scratch: base.join("scratch"),
            refuse,
            seen: Mutex::new(Vec::new()),
        }
    }

    #[test]
    fn the_export_job_packs_hands_over_and_leaves_no_scratch_file() {
        let (base, dir) = log_dir_with_recording("export", "20261212_003012");
        let fake = fake_export(&base, false);
        let o = run_export(&fake, 1, &dir);
        match &o {
            Outcome::Exported {
                done,
                place,
                summary,
            } => {
                assert_eq!(*done, "Shared");
                assert_eq!(
                    place,
                    "Download/wifi-wabbit/wifi-wabbit-20261212_003012.zip"
                );
                assert_eq!(summary.files, 1);
            }
            o => panic!("{o:?}"),
        }
        // the zip existed while it was handed over, and is gone afterwards
        assert_eq!(
            *fake.seen.lock().unwrap(),
            vec![(1, "wifi-wabbit-20261212_003012.zip".to_string(), true)]
        );
        assert_eq!(std::fs::read_dir(&fake.scratch).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_refused_hand_over_or_an_empty_recording_is_said_and_leaves_nothing_behind() {
        let (base, dir) = log_dir_with_recording("export_fail", "20261212_003012");
        let fake = fake_export(&base, true);
        let o = run_export(&fake, 0, &dir);
        assert_eq!(o, Outcome::Failed("no space left".into()));
        assert_eq!(std::fs::read_dir(&fake.scratch).unwrap().count(), 0);
        // no such action: nothing is packed
        let o = run_export(&fake, 7, &dir);
        assert!(matches!(&o, Outcome::Failed(_)), "{o:?}");
        assert_eq!(fake.seen.lock().unwrap().len(), 1);
        // a folder without files is not handed over
        let empty = base.join("20261212_010101");
        std::fs::create_dir_all(&empty).unwrap();
        let o = run_export(&fake, 0, &empty);
        assert!(
            matches!(&o, Outcome::Failed(m) if m.contains("no files yet")),
            "{o:?}"
        );
        assert_eq!(fake.seen.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_export_platform_gets_one_button_per_action_and_no_save_as() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let base = tmp("export_buttons");
        let mut s = SaveAs::with_export(Arc::new(fake_export(&base, false)));
        let st = UiState::default();
        let shapes = frame(&ctx, |ui| s.controls(ui, &st, false));
        let t = texts(&shapes);
        assert!(
            t.contains(&"Save".to_string()) && t.contains(&"Share …".to_string()),
            "{t:?}"
        );
        assert!(!t.contains(&BUTTON.to_string()), "{t:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_result_of_a_hand_over_names_where_it_went() {
        let o = Outcome::Exported {
            done: "Saved",
            place: "Download/wifi-wabbit/a.zip".into(),
            summary: ZipSummary { files: 1, bytes: 5 },
        };
        let (text, color, tip) = result_text(&o);
        assert_eq!((text.as_str(), color), ("Saved", OK));
        assert!(
            tip.contains("Download/wifi-wabbit/a.zip") && tip.contains("1 file in"),
            "{tip}"
        );
    }

    #[test]
    fn the_source_is_this_runs_recording_else_the_newest_one_on_disk() {
        let (base, newest) = log_dir_with_recording("src", "20261212_003012");
        let older = base.join("20261201_100000");
        std::fs::create_dir_all(&older).unwrap();
        let mut st = UiState {
            log_dir: base.clone(),
            ..Default::default()
        };
        // no recording in this run: the newest folder, from an earlier start
        assert_eq!(source_of(&st), Some(newest.clone()));
        // this run recorded in an older folder (a clock set back, say): that one – it is "the current"
        st.recording_span = Some(RecordingSpan {
            from: 1,
            to: None,
            dir: older.clone(),
        });
        assert_eq!(source_of(&st), Some(older));
        // its folder is gone: back to what is on disk
        st.recording_span = Some(RecordingSpan {
            from: 1,
            to: Some(2),
            dir: base.join("20200101_000000"),
        });
        assert_eq!(source_of(&st), Some(newest));
        // nothing at all
        assert_eq!(source_of(&UiState::default()), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_result_next_to_the_button_names_the_file_or_the_reason_in_its_tooltip() {
        let saved = Outcome::Saved {
            path: PathBuf::from("/tmp/a.zip"),
            summary: ZipSummary {
                files: 3,
                bytes: 10,
            },
        };
        let (text, color, tip) = result_text(&saved);
        assert_eq!((text.as_str(), color), ("Saved", OK));
        assert!(
            tip.contains("/tmp/a.zip") && tip.contains("3 files"),
            "{tip}"
        );
        let (text, color, tip) = result_text(&Outcome::Failed("disk full".into()));
        assert_eq!(
            (text.as_str(), color, tip.as_str()),
            ("Not saved", BAD, "disk full")
        );
    }

    type Shapes = Vec<egui::epaint::ClippedShape>;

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

    fn frame(ctx: &egui::Context, f: impl FnMut(&mut Ui)) -> Shapes {
        let mut f = f;
        let mut shapes = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, &mut f);
            out.textures_delta.clear();
            shapes = out.shapes;
        }
        shapes
    }

    #[test]
    fn the_button_is_there_but_off_until_something_was_recorded() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let mut s = SaveAs::new(Arc::new(Fake::new(None)));
        let st = UiState::default(); // no log dir, no recording
        let shapes = frame(&ctx, |ui| s.controls(ui, &st, false));
        assert!(
            texts(&shapes).contains(&BUTTON.to_string()),
            "{:?}",
            texts(&shapes)
        );
        assert_eq!(s.source(&st), None);
        // a recording in the folder: the source is found
        let (base, dir) = log_dir_with_recording("button", "20261212_003012");
        let st = UiState {
            log_dir: base.clone(),
            ..Default::default()
        };
        s.found = None;
        assert_eq!(s.source(&st), Some(dir));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_warning_names_what_is_missing_and_asks_before_saving() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let (base, _dir) = log_dir_with_recording("warn", "20261212_003012");
        let st = UiState {
            log_dir: base.clone(),
            ..Default::default()
        };
        let fake = Arc::new(Fake::new(None));
        let mut s = SaveAs::new(fake.clone());
        // closed: nothing drawn
        let shapes = frame(&ctx, |_| s.dialog(&ctx, &st, true));
        assert!(!texts(&shapes).contains(&WARN_TITLE.to_string()));
        // open while recording: the question and both answers
        s.warn = true;
        let shapes = frame(&ctx, |_| s.dialog(&ctx, &st, true));
        let t = texts(&shapes);
        for want in [WARN_TITLE, WARN_TEXT[0], WARN_TEXT[1], WARN_YES, WARN_NO] {
            assert!(t.contains(&want.to_string()), "{want}: {t:?}");
        }
        assert!(s.warn);
        // the warning alone saves nothing
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
        // the recording ended meanwhile: the warning is gone, still nothing saved
        let _ = frame(&ctx, |_| s.dialog(&ctx, &st, false));
        assert!(!s.warn);
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    fn wait_until_not_working(s: &SaveAs) {
        let t0 = Instant::now();
        while s.busy() && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!s.busy(), "the job did not finish in time");
    }

    #[test]
    fn the_question_about_an_existing_file_names_it_and_replace_or_cancel_decides() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let st = UiState::default();
        let (base, dir) = log_dir_with_recording("replace", "20261212_003012");
        let old = base.join("typed.zip");
        std::fs::write(&old, "old report").unwrap();
        let mut s = SaveAs::new(Arc::new(Fake::new(Some(base.join("typed")))));
        // no question open: nothing drawn
        let shapes = frame(&ctx, |_| s.dialog(&ctx, &st, false));
        assert!(!texts(&shapes).contains(&REPLACE_TITLE.to_string()));
        // the job found the file: nothing written, the question is open, no second save can start
        s.start(&ctx, dir.clone(), 0);
        wait_until_not_working(&s);
        assert!(matches!(&*s.phase(), Phase::Replace(d, _) if *d == old));
        assert!(s.locked() && !s.busy());
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "old report");
        // the question names the file and both answers
        let shapes = frame(&ctx, |_| s.dialog(&ctx, &st, false));
        let t = texts(&shapes);
        for want in [
            REPLACE_TITLE,
            REPLACE_TEXT,
            REPLACE_YES,
            REPLACE_NO,
            &old.display().to_string(),
        ] {
            assert!(t.contains(&want.to_string()), "{want}: {t:?}");
        }
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "old report");
        // Cancel: the old file stays, the button is free again, no result is shown
        s.answer_replace(&ctx, false);
        assert!(matches!(&*s.phase(), Phase::Idle) && !s.locked());
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "old report");
        // a second try, now answered with Replace: the zip is written over it
        s.start(&ctx, dir, 0);
        wait_until_not_working(&s);
        s.answer_replace(&ctx, true);
        wait_until_not_working(&s);
        assert!(
            matches!(&*s.phase(), Phase::Done(Outcome::Saved { path, .. }, _) if *path == old),
            "not replaced"
        );
        assert_eq!(&std::fs::read(&old).unwrap()[..2], b"PK");
        // an answer without a question changes nothing
        s.answer_replace(&ctx, true);
        assert!(matches!(&*s.phase(), Phase::Done(..)));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn saving_on_the_thread_ends_in_the_phase_the_button_shows() {
        let ctx = egui::Context::default();
        let (base, dir) = log_dir_with_recording("thread", "20261212_003012");
        let mut s = SaveAs::new(Arc::new(Fake::new(Some(base.join("t.zip")))));
        s.start(&ctx, dir, 0);
        let t0 = Instant::now();
        while s.busy() && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            matches!(&*s.phase(), Phase::Done(Outcome::Saved { .. }, _)),
            "not saved in time"
        );
        assert!(base.join("t.zip").is_file());
        let _ = std::fs::remove_dir_all(&base);
        // a cancelled dialog leaves the button as it was
        let (base, dir) = log_dir_with_recording("thread2", "20261212_003012");
        let mut s = SaveAs::new(Arc::new(Fake::new(None)));
        s.start(&ctx, dir, 0);
        let t0 = Instant::now();
        while s.busy() && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(&*s.phase(), Phase::Idle));
        let _ = std::fs::remove_dir_all(&base);
    }
}
