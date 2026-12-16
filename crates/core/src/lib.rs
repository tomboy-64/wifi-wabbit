//! `wifi-wabbit-core` – platform-neutral core (no UI, no OS dependencies).

#![forbid(unsafe_code)]

pub mod channel_plan;
pub mod correlator;
pub mod dns_probe;
pub mod events;
pub mod http_probe;
pub mod ie_parser;
pub mod localtime;
pub mod models;
pub mod monitor;
pub mod recording;
pub mod scan_guard;
pub mod sink;
pub mod tcp_helper;
pub mod text;
pub mod traits;

pub use models::*;

/// The name of this build: the version with its pre-release label and the short commit it was
/// built from (`0.9.0+a1b2c3d`, `0.9.0-rc1+a1b2c3d`), or the bare version for a final release and
/// where the commit is not known (`build.rs`). The title bar of the window, the header, the first
/// line of the log and the `version` of the CSV `sessions` table all show it.
pub const VERSION_ID: &str = env!("WABBIT_VERSION_ID");

#[cfg(test)]
mod build_id;
