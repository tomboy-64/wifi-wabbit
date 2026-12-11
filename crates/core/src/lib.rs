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
pub mod sink;
pub mod text;
pub mod traits;

pub use models::*;
