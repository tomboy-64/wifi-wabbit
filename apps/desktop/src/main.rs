//! Desktop entry point (Windows, Linux). Portable: logs go next to the executable
//! by default (`./wifi-wabbit-logs`), no installation needed.
//!
//! Invocations:
//!   wifi-wabbit                    # Linux: nl80211, Windows: Native Wifi; otherwise simulation
//!   wifi-wabbit --sim              # simulation, desktop profile
//!   wifi-wabbit --android-profile  # simulation with Android gaps ("not measurable")
//!   wifi-wabbit --size 400x800     # initial window size in points (layout checks, screenshots)

use eframe::egui;
use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::traits::Sources;
use wifi_wabbit_ui::WabbitApp;

fn log_dir() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("WIFI_WABBIT_LOG_DIR") {
        return p.into();
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.join("wifi-wabbit-logs")))
        .unwrap_or_else(|| "wifi-wabbit-logs".into())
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
    result
}
