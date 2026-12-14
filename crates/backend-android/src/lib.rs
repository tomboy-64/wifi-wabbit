//! Android backend: the *public* Android APIs through JNI – `WifiManager`, `ConnectivityManager`,
//! `TrafficStats` – plus a probe bound to the Wi-Fi network.
//!
//! **Only the calls are `cfg(target_os = "android")`.** Everything that *interprets* what Android
//! returns – scan results and their information elements, `WifiInfo`, link properties, the event
//! decoder – is plain Rust and unit-tested on every host. The calls themselves are type-checked
//! against the JNI API (`cargo check --target aarch64-linux-android`), but **have not been run on
//! a phone yet** – see docs/ARCHITECTURE.md for the list of things to check there.
//!
//! Design limits (see docs/ARCHITECTURE.md): no Java code, therefore no push callbacks – events are derived from
//! polling; no per-interface counters, TCP statistics or DNS timing exist for apps.

pub mod events;
pub mod ie;
pub mod net;
pub mod notes;
pub mod scan;
pub mod util;
pub mod wifi;

#[cfg(unix)]
pub mod addrinfo;

#[cfg(target_os = "android")]
mod backend;
#[cfg(target_os = "android")]
mod conn_api;
#[cfg(target_os = "android")]
pub mod export;
#[cfg(target_os = "android")]
mod jni_util;
#[cfg(target_os = "android")]
mod perm;
#[cfg(target_os = "android")]
mod probe;
#[cfg(target_os = "android")]
mod wifi_api;

#[cfg(target_os = "android")]
pub use backend::Android;

/// Forgets the activity registered by [`sources`]; call it when the app's main loop has ended.
/// The polling threads keep running until the process ends, and from now on they use only the
/// application `Context`; the calls that need the activity then fail with an error.
#[cfg(target_os = "android")]
pub fn forget_activity() {
    jni_util::clear_activity();
}

/// Ready-wired sources for the `Monitor`. `activity` is `AndroidApp::activity_as_ptr()`: the
/// backend needs the `Activity` to show the location permission dialog and the share sheet (the
/// JVM and the application `Context` for everything else come from `ndk-context`, which
/// `android-activity` fills before `android_main` runs). The pointer is borrowed – it must stay
/// valid as long as the `AndroidApp` lives, and [`forget_activity`] must be called when the app
/// ends.
#[cfg(target_os = "android")]
pub fn sources(activity: *mut std::ffi::c_void) -> wifi_wabbit_core::traits::Sources {
    use std::sync::Arc;
    jni_util::set_activity(activity);
    let a = Arc::new(Android::new());
    wifi_wabbit_core::traits::Sources {
        label: "Android (WifiManager)".into(),
        simulated: false,
        adapters: a.clone(),
        connection: a.clone(),
        scanner: a.clone(),
        events: Some(a.clone()),
        link_stats: a.clone(),
        performance: a.clone(),
        probe: Arc::new(probe::HttpProbe),
    }
}
