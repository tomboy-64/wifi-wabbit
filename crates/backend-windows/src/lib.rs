//! Windows backend: Native Wifi (`wlanapi`), IP Helper, WinHTTP and the event log.
//!
//! **Only the calls are `cfg(windows)`.** Everything that *interprets* what Windows returns – the
//! BSS list block, notification payloads, the adapter lists, proxy settings, TCP counters, the DNS
//! event XML – is plain Rust over the declarations in `windows-sys` and is unit-tested on every
//! host. The calls themselves are type-checked against the real Windows definitions
//! (`cargo check --target x86_64-pc-windows-gnu`), but **have not been run on a Windows machine
//! yet** – see the README for the list of things to verify there.

pub mod bss;
pub mod dnsevt;
pub mod netinfo;
pub mod notes;
pub mod notif;
pub mod proxy;
pub mod tcpstats;
pub mod util;

#[cfg(windows)]
mod backend;
#[cfg(windows)]
pub mod elevate;
#[cfg(windows)]
pub mod estats;
#[cfg(windows)]
pub mod evt;
#[cfg(windows)]
pub mod iphlp;
#[cfg(windows)]
pub mod msgbox;
#[cfg(windows)]
pub mod perf;
#[cfg(windows)]
pub mod probe;
#[cfg(windows)]
pub mod wlan;

#[cfg(windows)]
pub use backend::Windows;

/// Ready-wired sources for the `Monitor`.
#[cfg(windows)]
pub fn sources() -> wifi_wabbit_core::traits::Sources {
    use std::sync::Arc;
    let w = Arc::new(Windows::new());
    wifi_wabbit_core::traits::Sources {
        label: "Windows (Native Wifi)".into(),
        simulated: false,
        adapters: w.clone(),
        connection: w.clone(),
        scanner: w.clone(),
        events: Some(w.clone()),
        link_stats: w.clone(),
        performance: Arc::new(perf::Perf::new()),
        probe: Arc::new(probe::HttpProbe),
    }
}
