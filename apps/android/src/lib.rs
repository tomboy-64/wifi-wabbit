//! Android entry point (NativeActivity). The entire UI is `wifi-wabbit-ui` –
//! identical to desktop; only the startup lives here. The data comes from
//! `wifi-wabbit-backend-android` (JNI → the *public* Android APIs).
#![cfg(target_os = "android")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;
use wifi_wabbit_backend_android::export;
use wifi_wabbit_ui::{ExportAction, WabbitApp, ZipExport};
use winit::platform::android::activity::AndroidApp;

/// The two ways a recording leaves the phone. Both put the zip into `Download/wifi-wabbit/` (see
/// `backend-android::export`); "Share …" then opens the share sheet for that file.
static ACTIONS: [ExportAction; 2] = [
    ExportAction {
        label: "Save",
        done: "Saved",
        tip: "Save the current recording as one zip file in the Downloads folder (Download/wifi-wabbit) \
              – the last one when no recording is running. The zip holds the CSV files of that recording (see docs/CSV.md).",
    },
    ExportAction {
        label: "Share …",
        done: "Shared",
        tip: "Open the share sheet for the current recording as one zip file – the last one when no \
              recording is running (mail, a cloud drive, Quick Share …). The zip is also kept in the Downloads folder (Download/wifi-wabbit).",
    },
];

/// [`ZipExport`] for Android: the zip is packed into the app's cache, copied to Downloads through
/// `MediaStore`, and for "Share …" handed to the share sheet.
struct AndroidExport {
    scratch: PathBuf,
}

impl ZipExport for AndroidExport {
    fn actions(&self) -> &'static [ExportAction] {
        &ACTIONS
    }

    fn scratch_dir(&self) -> PathBuf {
        self.scratch.clone()
    }

    fn export(&self, action: usize, zip: &Path, name: &str) -> Result<String, String> {
        let saved = export::save_to_downloads(zip, name)
            .map_err(|e| format!("Could not save {name} in Downloads: {e}"))?;
        if action == 1 {
            export::share(&saved.uri, "Share the recording").map_err(|e| {
                format!("Saved in {}, but the share sheet failed: {e}", saved.place)
            })?;
        }
        Ok(saved.place)
    }
}

// `#[unsafe(no_mangle)]` is what makes this the entry point of the NativeActivity.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    // The backend reaches WifiManager, ConnectivityManager and TrafficStats through JNI (with the
    // application context). The activity pointer is only for the permission dialog and the share
    // sheet; it is borrowed from `app`, which stays alive inside eframe below, and forgotten
    // again when eframe returns.
    let sources = wifi_wabbit_backend_android::sources(app.activity_as_ptr());

    // The recordings go to the app's folder on the shared storage (`Android/data/<app>/files`):
    // writable without a permission, and a computer reaches it over USB (file transfer) or
    // `adb pull`. Where there is none (no storage mounted) the app-private folder is the fallback.
    let log_dir = app
        .external_data_path()
        .or_else(|| app.internal_data_path())
        .map(|p| p.join("wifi-wabbit-logs"))
        .unwrap_or_else(|| "wifi-wabbit-logs".into());
    // the zip waits here for the moment it is handed over (the app-private cache)
    let scratch = app
        .internal_data_path()
        .map(|p| p.join("export"))
        .unwrap_or_else(|| "export".into());

    let options = eframe::NativeOptions {
        android_app: Some(app),
        viewport: egui::ViewportBuilder::default(),
        ..Default::default()
    };
    // android-activity forwards stderr to logcat, so a failed start shows in `adb logcat`
    if let Err(e) = eframe::run_native(
        "wifi-wabbit",
        options,
        Box::new(move |cc| {
            let ui = WabbitApp::new(cc, sources, log_dir);
            // Save and Share need `MediaStore.Downloads` (Android 10); on older versions the
            // recordings are only in the folder above
            Ok(Box::new(if export::available() {
                ui.with_zip_export(Arc::new(AndroidExport { scratch }))
            } else {
                ui
            }))
        }),
    ) {
        eprintln!("wifi-wabbit: the app could not start or ended with an error: {e}");
    }
    // the activity is about to be destroyed; the polling threads go on without it
    wifi_wabbit_backend_android::forget_activity();
}
