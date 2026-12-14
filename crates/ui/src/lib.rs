//! `wifi-wabbit-ui` – the **one** UI for Windows, Linux and Android.
//! Only the entry point (`apps/*`) and the backends are platform-specific.

#![forbid(unsafe_code)]

mod about;
mod app;
mod graphs;
mod panels;
mod recording_save;
mod tcp_helper_ui;
mod theme;

pub use app::WabbitApp;
pub use recording_save::{ExportAction, SaveDialog, ZipExport};
