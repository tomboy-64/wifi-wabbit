//! Desktop entry point (Windows, Linux).
//!
//! Where the logs go: `WIFI_WABBIT_LOG_DIR` if set; on Windows `%LOCALAPPDATA%\wifi-wabbit\logs`
//! (the installed program may not write next to itself – Program Files), unless a file
//! `portable.txt` lies next to the program: then, like on Linux, `./wifi-wabbit-logs` beside it.
//!
//! Invocations:
//!   wifi-wabbit                    # Linux: nl80211, Windows: Native Wifi; otherwise simulation
//!   wifi-wabbit --sim              # simulation, desktop profile
//!   wifi-wabbit --android-profile  # simulation with Android gaps ("not measurable")
//!   wifi-wabbit --size 400x800     # initial window size in points (layout checks, screenshots)

// Release build on Windows: a window program, no console box next to it. (Debug builds keep the
// console for `cargo run`.) Errors then go to a message box – see `show_fatal`.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use eframe::egui;
use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::traits::Sources;
use wifi_wabbit_ui::WabbitApp;

/// Decides the log folder; kept free of I/O so every platform's rule is tested everywhere.
/// `local_app_data` is only given on Windows.
fn choose_log_dir(
    env_override: Option<std::path::PathBuf>,
    exe_dir: Option<std::path::PathBuf>,
    portable: bool,
    local_app_data: Option<std::path::PathBuf>,
) -> std::path::PathBuf {
    if let Some(p) = env_override {
        return p;
    }
    if let (false, Some(base)) = (portable, local_app_data) {
        return base.join("wifi-wabbit").join("logs");
    }
    match exe_dir {
        Some(d) => d.join("wifi-wabbit-logs"),
        None => "wifi-wabbit-logs".into(),
    }
}

fn log_dir() -> std::path::PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.to_path_buf()));
    let portable = exe_dir
        .as_ref()
        .is_some_and(|d| d.join("portable.txt").exists());
    let local_app_data = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from)
    } else {
        None
    };
    choose_log_dir(
        std::env::var_os("WIFI_WABBIT_LOG_DIR").map(std::path::PathBuf::from),
        exe_dir,
        portable,
        local_app_data,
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

/// Starts the program again (after "Restart" in the UI), with the same arguments.
/// Runs only after the window is closed, so every file has been closed properly.
fn relaunch() {
    match std::env::current_exe().and_then(|exe| {
        std::process::Command::new(exe)
            .args(std::env::args_os().skip(1))
            .spawn()
    }) {
        Ok(_) => {}
        Err(e) => eprintln!("wifi-wabbit: restart failed: {e} – please start it again by hand"),
    }
}

fn main() -> eframe::Result {
    // Linux: if the program was started with CAP_NET_RAW (see README, "DNS latency"), open the DNS
    // socket now and drop the capability again. Must run before any thread exists.
    #[cfg(target_os = "linux")]
    let _ = wifi_wabbit_backend_linux::early_init();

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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(concat!("wifi-wabbit ", env!("CARGO_PKG_VERSION")))
            .with_inner_size(size)
            .with_min_inner_size([300.0, 300.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "wifi-wabbit",
        options,
        Box::new(move |cc| Ok(Box::new(WabbitApp::new(cc, sources, log_dir())))),
    );
    if wifi_wabbit_core::lifecycle::restart_requested() {
        relaunch();
    }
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
    use super::choose_log_dir;
    use std::path::PathBuf;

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
    fn an_installed_windows_program_logs_below_local_app_data() {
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
    }

    #[test]
    fn a_portable_marker_keeps_the_logs_next_to_the_program() {
        let d = choose_log_dir(None, p("/d/tools/w"), true, p("/c/Users/u/AppData/Local"));
        assert_eq!(d, PathBuf::from("/d/tools/w/wifi-wabbit-logs"));
    }

    #[test]
    fn without_local_app_data_the_logs_stay_next_to_the_program() {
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
}
