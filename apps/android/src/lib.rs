//! Android-Einstieg (NativeActivity). Die gesamte UI ist `wifi-wabbit-ui` –
//! identisch zum Desktop; hier existiert nur der Start und (später) das
//! JNI-Backend, das *öffentliche* Android-APIs liest.
#![cfg(target_os = "android")]

use eframe::egui;
use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_ui::WabbitApp;
use winit::platform::android::activity::AndroidApp;

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    // TODO(backends): `SimBackend` durch `backend-android` ersetzen (JNI → WifiManager,
    // ConnectivityManager, TrafficStats, ScanResult.getInformationElements()).
    let sources = SimBackend::new(Profile::AndroidLike).sources();

    // App-privates Verzeichnis, ohne Zusatzberechtigung beschreibbar.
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
