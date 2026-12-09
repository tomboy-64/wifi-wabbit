//! Desktop-Einstieg (Windows, Linux). Portabel: Logs landen standardmäßig
//! neben der Programmdatei (`./wifi-wabbit-logs`), keine Installation nötig.
//!
//! Aufrufe:
//!   wifi-wabbit                    # Linux: echtes nl80211-Backend; sonst Simulation
//!   wifi-wabbit --sim              # Simulation, Desktop-Profil
//!   wifi-wabbit --android-profile  # Simulation mit Android-Lücken ("nicht messbar")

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

/// Echtes Backend der Plattform – oder `None`, wo es noch keines gibt.
fn real_sources() -> Option<Sources> {
    #[cfg(target_os = "linux")]
    {
        Some(wifi_wabbit_backend_linux::sources())
    }
    // TODO(backend-windows): WLAN-API (wlanapi) + ETW; bis dahin Simulation.
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn main() -> eframe::Result {
    let has = |f: &str| std::env::args().any(|a| a == f);
    let sources = if has("--android-profile") {
        SimBackend::new(Profile::AndroidLike).sources()
    } else if has("--sim") {
        SimBackend::new(Profile::Desktop).sources()
    } else {
        real_sources().unwrap_or_else(|| SimBackend::new(Profile::Desktop).sources())
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("wifi-wabbit")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([360.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "wifi-wabbit",
        options,
        Box::new(move |cc| Ok(Box::new(WabbitApp::new(cc, sources, log_dir())))),
    )
}
