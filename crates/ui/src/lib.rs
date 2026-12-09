//! `wifi-wabbit-ui` – die **eine** UI für Windows, Linux und Android.
//! Plattformspezifisch sind nur Einstiegspunkt (`apps/*`) und Backends.

mod app;
mod panels;
mod theme;

pub use app::WabbitApp;
