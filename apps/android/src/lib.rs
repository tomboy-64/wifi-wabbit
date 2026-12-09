//! Android entry point (NativeActivity). The entire UI is `wifi-wabbit-ui` –
//! identical to desktop; only the startup and (later) the JNI backend that
//! reads *public* Android APIs live here.
#![cfg(target_os = "android")]

use eframe::egui;
use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_ui::WabbitApp;
use winit::platform::android::activity::AndroidApp;

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    // TODO(backends): replace `SimBackend` with `backend-android` (JNI → WifiManager,
    // ConnectivityManager, TrafficStats, ScanResult.getInformationElements()).
    let sources = SimBackend::new(Profile::AndroidLike).sources();

    // App-private directory, writable without an additional permission.
    let log_dir = app
        .internal_data_path()
        .map(|p| p.join("wifi-wabbit-logs"))
        .unwrap_or_else(|| "wifi-wabbit-logs".into());

    let options = eframe::NativeOptions {
        android_app: Some(app),
        viewport: egui::ViewportBuilder::default(),
        ..Default::default()
    };
    let _ = eframe::run_native(
        "wifi-wabbit",
        options,
        Box::new(move |cc| Ok(Box::new(WabbitApp::new(cc, sources, log_dir)))),
    );
}
