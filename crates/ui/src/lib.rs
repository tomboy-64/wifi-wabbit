//! `wifi-wabbit-ui` – the **one** UI for Windows, Linux and Android.
//! Only the entry point (`apps/*`) and the backends are platform-specific.

#![forbid(unsafe_code)]

mod app;
mod graphs;
mod panels;
mod tcp_helper_ui;
mod theme;

pub use app::WabbitApp;
