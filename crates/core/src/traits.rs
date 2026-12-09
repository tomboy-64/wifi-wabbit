//! Trait-Vertrag zwischen `core` und den Plattform-Backends.
//!
//! Bewusst **synchron** (Threads + `std::sync::mpsc`): kein Async-Runtime-
//! Zwang im Kern, trivial auf Android einzubinden, und egui als
//! Immediate-Mode-UI liest ohnehin einen geteilten Zustand.
//!
//! `Err(BackendError::Unsupported(..))` ist ein **reguläres Ergebnis** und
//! bedeutet „auf dieser Plattform nicht messbar“ – die UI zeigt das so an.

use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use crate::events::DiagEvent;
use crate::models::*;

#[derive(Debug, Clone)]
pub enum BackendError {
    /// Plattform bietet keine öffentliche Quelle dafür.
    Unsupported(&'static str),
    /// Berechtigung fehlt (Location, Admin, CAP_NET_ADMIN, …).
    PermissionDenied(String),
    Io(String),
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackendError::Unsupported(w) => write!(f, "nicht messbar: {w}"),
            BackendError::PermissionDenied(w) => write!(f, "Berechtigung fehlt: {w}"),
            BackendError::Io(w) => write!(f, "E/A-Fehler: {w}"),
        }
    }
}
impl std::error::Error for BackendError {}

pub type BResult<T> = Result<T, BackendError>;

/// Weckt die UI (bei egui: `ctx.request_repaint()`), ohne dass `core`
/// von egui weiß.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub trait AdapterSource: Send + Sync {
    fn list(&self) -> BResult<Vec<AdapterInfo>>;
}

pub trait ConnectionMonitor: Send + Sync {
    fn current(&self, iface: &str) -> BResult<Option<ConnectionInfo>>;
    fn details(&self, iface: &str) -> BResult<NetworkDetails>;
}

/// Passiver Scan: liest die **vom OS bereits gesammelten** Ergebnisse.
/// Löst selbst keinen Scan aus (ein aktiver Scan würde das Roaming-
/// Verhalten verfälschen – genau das will NetHawk vermeiden).
/// Liefert Einträge inkl. bereits via `ie_parser` ausgewerteter Capabilities.
pub trait WifiScanner: Send + Sync {
    fn cached_results(&self, iface: &str) -> BResult<Vec<ApEntry>>;
}

/// Push-basierte Ereignisse (Roam, Disconnect, …).
pub trait EventSource: Send + Sync {
    fn subscribe(&self, iface: &str) -> BResult<Receiver<DiagEvent>>;
}

pub trait LinkStatsSource: Send + Sync {
    fn read(&self, iface: &str) -> BResult<LinkStats>;
}

pub trait PerformanceSource: Send + Sync {
    fn sample(&self, iface: &str) -> BResult<PerformanceSample>;
}

/// Bewusst **aktiv** und getrennt. Muss an den gewählten Adapter gebunden
/// sein (Linux `SO_BINDTODEVICE`, Windows `IP_UNICAST_IF`, Android
/// `Network.bindSocket`), sonst misst man evtl. über Mobilfunk.
pub trait ActiveProbe: Send + Sync {
    fn probe(&self, iface: &str, url: &str) -> ProbeOutcome;
}

/// Alles, was der `Monitor` braucht.
#[derive(Clone)]
pub struct Sources {
    /// Anzeigename, z. B. „Simulation“ oder „Linux (nl80211)“.
    pub label: String,
    pub simulated: bool,
    pub adapters: Arc<dyn AdapterSource>,
    pub connection: Arc<dyn ConnectionMonitor>,
    pub scanner: Arc<dyn WifiScanner>,
    pub events: Option<Arc<dyn EventSource>>,
    pub link_stats: Arc<dyn LinkStatsSource>,
    pub performance: Arc<dyn PerformanceSource>,
    pub probe: Arc<dyn ActiveProbe>,
}
