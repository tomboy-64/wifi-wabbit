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

/// The version of this build with its pre-release label and the short commit it was built from
/// (`0.9.0+a1b2c3d`, `0.9.0-rc1+a1b2c3d`), or the bare version where the commit is not known
/// (`build.rs`). It is the first line of the log and the `version` of the CSV `sessions` table.
pub const VERSION_ID: &str = env!("WABBIT_VERSION_ID");

/// What the window title shows: [`VERSION_ID`], except for a final release (the build CI makes
/// for a tag `vX.Y.Z`), which shows its bare version.
pub const VERSION_TITLE: &str = env!("WABBIT_VERSION_TITLE");

#[cfg(test)]
mod build_id;
