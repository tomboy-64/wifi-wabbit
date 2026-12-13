//! Desktop entry point (Windows, Linux).
//!
//! Where the logs go: `WIFI_WABBIT_LOG_DIR` if set. Otherwise next to the program
//! (`./wifi-wabbit-logs`: unpacked archive, `cargo run`) – except where the program is installed
//! and may not write next to itself:
//!   Windows  `%LOCALAPPDATA%\wifi-wabbit\logs`, unless a file `portable.txt` lies next to the program
//!   Linux    `$XDG_DATA_HOME/wifi-wabbit/logs` (`~/.local/share/...`) when the program lies below `/usr`
//!            (packages, `/usr/local`)
//!
//! Invocations:
//!   wifi-wabbit                    # Linux: nl80211, Windows: Native Wifi; otherwise simulation
//!   wifi-wabbit --sim              # simulation, desktop profile
//!   wifi-wabbit --android-profile  # simulation with Android gaps ("not measurable")
//!   wifi-wabbit --size 400x800     # initial window size in points (layout checks, screenshots)
//!   wifi-wabbit --tcp-helper PORT TOKEN
//!                                  # Windows only, started by wifi-wabbit itself with administrator
//!                                  # rights (the user confirmed the prompt): measures TCP statistics
//!                                  # for the window program over a loopback connection, no window

// Release build on Windows: a window program, no console box next to it. (Debug builds keep the
// console for `cargo run`.) Errors then go to a message box – see `show_fatal`.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

use std::sync::Arc;

use eframe::egui;
use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::traits::Sources;
use wifi_wabbit_ui::{SaveDialog, WabbitApp};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Os {
    Windows,
    Linux,
    Other,
}

const OS: Os = if cfg!(windows) {
    Os::Windows
} else if cfg!(target_os = "linux") {
    Os::Linux
} else {
    Os::Other
};

/// The operating system's "Save as" dialog (the zip of a recording). It blocks until it is closed,
/// so the window program runs it on a thread of its own.
struct NativeSaveDialog;

impl SaveDialog for NativeSaveDialog {
    fn ask_zip_path(&self, suggested_name: &str) -> Option<std::path::PathBuf> {
        rfd::FileDialog::new()
            .set_title("Save the recording as")
            .set_file_name(suggested_name)
            .add_filter("Zip archive", &["zip"])
            .save_file()
    }
}

/// Do the logs stay next to the program? Pure, so every platform's rule is tested everywhere.
fn keep_beside_exe(os: Os, exe_dir: Option<&std::path::Path>, portable_marker: bool) -> bool {
    match os {
        Os::Windows => portable_marker,
        // `Path::starts_with` compares whole components: `/usr/bin` and `/usr/local/bin` match, `/usrx` does not
        Os::Linux => !exe_dir.is_some_and(|d| d.starts_with("/usr")),
        Os::Other => true,
    }
}

/// Decides the log folder. `per_user_data` is the user's data folder of the platform
/// (`%LOCALAPPDATA%`, `$XDG_DATA_HOME`), `None` where there is none.
fn choose_log_dir(
    env_override: Option<std::path::PathBuf>,
    exe_dir: Option<std::path::PathBuf>,
    keep_beside_exe: bool,
    per_user_data: Option<std::path::PathBuf>,
) -> std::path::PathBuf {
    if let Some(p) = env_override {
        return p;
    }
    if let (false, Some(base)) = (keep_beside_exe, per_user_data) {
        return base.join("wifi-wabbit").join("logs");
    }
    match exe_dir {
        Some(d) => d.join("wifi-wabbit-logs"),
        None => "wifi-wabbit-logs".into(),
    }
}

/// The user's data folder: `%LOCALAPPDATA%`; on Linux `$XDG_DATA_HOME` (only if absolute, as the
/// XDG specification says) or `~/.local/share`.
fn per_user_data(os: Os) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    match os {
        Os::Windows => std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        Os::Linux => std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share"))
            }),
        Os::Other => None,
    }
}

fn log_dir() -> std::path::PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.to_path_buf()));
    let marker = exe_dir
        .as_ref()
        .is_some_and(|d| d.join("portable.txt").exists());
    choose_log_dir(
        std::env::var_os("WIFI_WABBIT_LOG_DIR").map(std::path::PathBuf::from),
        exe_dir.clone(),
        keep_beside_exe(OS, exe_dir.as_deref(), marker),
        per_user_data(OS),
    )
}

/// A window program has no console: show what went wrong in a message box (Windows only).
#[cfg(windows)]
fn show_fatal(text: &str) {
    wifi_wabbit_backend_windows::msgbox::error("wifi-wabbit", text);
}

/// Real backend of the platform – or `None` where there is none yet.
fn real_sources() -> Option<Sources> {
    #[cfg(target_os = "linux")]
    {
        Some(wifi_wabbit_backend_linux::sources())
    }
    #[cfg(windows)]
    {
        Some(wifi_wabbit_backend_windows::sources())
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        None
    }
}

/// The window icon (title bar, taskbar, Alt-Tab), compiled into the program from `assets/icon`. On Wayland the
/// compositor takes the icon from the desktop file instead (`packaging/linux`), the app id is `wifi-wabbit`.
fn window_icon() -> Option<egui::IconData> {
    eframe::icon_data::from_png_bytes(include_bytes!(
        "../../../assets/icon/generated/png/wifi-wabbit-256.png"
    ))
    .ok()
}

/// `--size WxH` (points): initial window size.
fn window_size() -> Option<[f32; 2]> {
    let mut args = std::env::args();
    while let Some(a) = args.next() {
        if a == "--size" {
            let v = args.next()?;
            let (w, h) = v.split_once('x')?;
            return Some([w.parse().ok()?, h.parse().ok()?]);
        }
    }
    None
}

fn main() -> eframe::Result {
    // The second copy that wifi-wabbit starts with administrator rights to measure TCP statistics
    // (after the user said yes to Windows' prompt): no window, no panic box, nothing else.
    #[cfg(windows)]
    if let Some((port, token)) = wifi_wabbit_core::tcp_helper::parse_args(std::env::args()) {
        std::process::exit(wifi_wabbit_backend_windows::helper::run_helper(
            port, &token,
        ));
    }

    // Release builds abort on a panic and have no console: say why before the process ends.
    #[cfg(windows)]
    {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            previous(info);
            show_fatal(&format!(
                "wifi-wabbit stopped because of an internal error:\n\n{info}"
            ));
        }));
    }

    let has = |f: &str| std::env::args().any(|a| a == f);
    let sources = if has("--android-profile") {
        SimBackend::new(Profile::AndroidLike).sources()
    } else if has("--sim") {
        SimBackend::new(Profile::Desktop).sources()
    } else {
        real_sources().unwrap_or_else(|| SimBackend::new(Profile::Desktop).sources())
    };

    let size = window_size().unwrap_or([1280.0, 820.0]);
    let mut viewport = egui::ViewportBuilder::default()
        // the build, in full: a pre-release says so and every build but a final release names its commit
        .with_title(format!("wifi-wabbit {}", wifi_wabbit_core::VERSION_TITLE))
        .with_inner_size(size)
        .with_min_inner_size([300.0, 300.0]);
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        "wifi-wabbit",
        options,
        Box::new(move |cc| {
            Ok(Box::new(
                WabbitApp::new(cc, sources, log_dir()).with_save_dialog(Arc::new(NativeSaveDialog)),
            ))
        }),
    );
    #[cfg(windows)]
    if let Err(e) = &result {
        show_fatal(&format!(
            "wifi-wabbit could not open its window:\n\n{e}\n\n\
             A possible reason is a missing OpenGL driver (virtual machine, remote session)."
        ));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{Os, choose_log_dir, keep_beside_exe, window_icon};
    use std::path::{Path, PathBuf};

    #[test]
    fn the_window_icon_is_compiled_in_and_has_a_rounded_transparent_tile() {
        let icon = window_icon().expect("the embedded PNG must decode");
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
        let alpha = |x: usize, y: usize| icon.rgba[(y * 256 + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0, "the tile corner is transparent");
        assert_eq!(alpha(128, 128), 255, "the middle is opaque");
    }

    fn p(s: &str) -> Option<PathBuf> {
        Some(PathBuf::from(s))
    }

    #[test]
    fn the_environment_variable_wins_everywhere() {
        let d = choose_log_dir(
            p("/x/logs"),
            p("/opt/w"),
            false,
            p("/c/Users/u/AppData/Local"),
        );
        assert_eq!(d, PathBuf::from("/x/logs"));
    }

    #[test]
    fn an_installed_program_logs_below_the_users_data_folder() {
        let d = choose_log_dir(
            None,
            p("/c/Program Files/w"),
            false,
            p("/c/Users/u/AppData/Local"),
        );
        assert_eq!(
            d,
            PathBuf::from("/c/Users/u/AppData/Local/wifi-wabbit/logs")
        );
        let d = choose_log_dir(None, p("/usr/bin"), false, p("/home/u/.local/share"));
        assert_eq!(d, PathBuf::from("/home/u/.local/share/wifi-wabbit/logs"));
    }

    #[test]
    fn a_program_that_keeps_its_logs_beside_itself_does_so() {
        let d = choose_log_dir(None, p("/d/tools/w"), true, p("/c/Users/u/AppData/Local"));
        assert_eq!(d, PathBuf::from("/d/tools/w/wifi-wabbit-logs"));
    }

    #[test]
    fn without_a_data_folder_the_logs_stay_beside_the_program() {
        let d = choose_log_dir(None, p("/opt/w"), false, None);
        assert_eq!(d, PathBuf::from("/opt/w/wifi-wabbit-logs"));
    }

    #[test]
    fn without_any_location_the_folder_is_relative() {
        assert_eq!(
            choose_log_dir(None, None, false, None),
            PathBuf::from("wifi-wabbit-logs")
        );
    }

    #[test]
    fn on_windows_only_the_marker_file_keeps_the_logs_beside_the_program() {
        let d = Some(Path::new("C:/Program Files/wifi-wabbit"));
        assert!(!keep_beside_exe(Os::Windows, d, false));
        assert!(keep_beside_exe(Os::Windows, d, true));
    }

    #[test]
    fn on_linux_programs_below_usr_are_installed_programs() {
        assert!(!keep_beside_exe(
            Os::Linux,
            Some(Path::new("/usr/bin")),
            false
        ));
        assert!(!keep_beside_exe(
            Os::Linux,
            Some(Path::new("/usr/local/bin")),
            false
        ));
        // an unpacked archive, a build folder, and a look-alike name
        assert!(keep_beside_exe(
            Os::Linux,
            Some(Path::new("/home/u/wifi-wabbit")),
            false
        ));
        assert!(keep_beside_exe(
            Os::Linux,
            Some(Path::new("/home/u/code/target/debug")),
            false
        ));
        assert!(keep_beside_exe(
            Os::Linux,
            Some(Path::new("/usrx/bin")),
            false
        ));
        assert!(keep_beside_exe(Os::Linux, None, false));
    }

    #[test]
    fn other_systems_keep_the_old_behaviour() {
        assert!(keep_beside_exe(
            Os::Other,
            Some(Path::new("/usr/bin")),
            false
        ));
    }
}
