//! `wifi-wabbit-core` – platform-neutral core (no UI, no OS dependencies).

#![forbid(unsafe_code)]

pub mod channel_plan;
pub mod correlator;
pub mod dns_probe;
pub mod events;
pub mod http_probe;
pub mod ie_parser;
pub mod models;
pub mod monitor;
pub mod recording;
pub mod sink;
pub mod tcp_helper;
pub mod text;
pub mod traits;

pub use models::*;

/// The version of this build with the short commit it was built from (`0.8.15+a1b2c3d`), or the
/// bare version where the commit is not known (`build.rs`). It is the `version` of the CSV
/// `sessions` table.
pub const VERSION_ID: &str = env!("WABBIT_VERSION_ID");
