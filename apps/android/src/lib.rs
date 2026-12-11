//! Android entry point (NativeActivity). The entire UI is `wifi-wabbit-ui` –
//! identical to desktop; only the startup lives here. The data comes from
//! `wifi-wabbit-backend-android` (JNI → the *public* Android APIs).
#![cfg(target_os = "android")]

use eframe::egui;
use wifi_wabbit_ui::WabbitApp;
use winit::platform::android::activity::AndroidApp;

// `#[unsafe(no_mangle)]` is what makes this the entry point of the NativeActivity.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    // The backend reaches WifiManager, ConnectivityManager and TrafficStats through JNI. The
    // activity pointer is borrowed from `app`, which stays alive inside eframe below.
    let sources = wifi_wabbit_backend_android::sources(app.activity_as_ptr());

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
