//! Trait contract between `core` and the platform backends.
//!
//! Deliberately **synchronous** (threads + `std::sync::mpsc`): no async-runtime
//! requirement in the core, trivial to embed on Android, and egui as an
//! immediate-mode UI reads shared state anyway.
//!
//! `Err(BackendError::Unsupported(..))` is a **regular result** and
//! means "not measurable on this platform" – the UI displays it that way.

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use crate::dns_probe::{DnsCheck, DnsOptions};
use crate::events::DiagEvent;
use crate::models::*;

#[derive(Debug, Clone)]
pub enum BackendError {
    /// Platform offers no public source for this.
    Unsupported(&'static str),
    /// Permission missing (location, admin, CAP_NET_ADMIN, …).
    PermissionDenied(String),
    Io(String),
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackendError::Unsupported(w) => write!(f, "not measurable: {w}"),
            BackendError::PermissionDenied(w) => write!(f, "permission denied: {w}"),
            BackendError::Io(w) => write!(f, "I/O error: {w}"),
        }
    }
}
impl std::error::Error for BackendError {}

pub type BResult<T> = Result<T, BackendError>;

/// Wakes the UI (with egui: `ctx.request_repaint()`) without `core`
/// knowing about egui.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub trait AdapterSource: Send + Sync {
    fn list(&self) -> BResult<Vec<AdapterInfo>>;
}

pub trait ConnectionMonitor: Send + Sync {
    fn current(&self, iface: &str) -> BResult<Option<ConnectionInfo>>;
    fn details(&self, iface: &str) -> BResult<NetworkDetails>;

    /// What the **current** association negotiated, as far as the platform shows it
    /// (`AssocFacts`; every part `None` where it does not). Asked once per association, a
    /// moment after it started, and merged with what the events said. Default: nothing.
    fn association(&self, _iface: &str) -> BResult<AssocFacts> {
        Ok(AssocFacts::default())
    }
}

/// Passive scan: reads the results **already collected by the OS**.
/// Triggers no scan itself (an active scan would distort the roaming
/// behavior – exactly what NetHawk wants to avoid).
/// Returns entries including capabilities already evaluated via `ie_parser`.
pub trait WifiScanner: Send + Sync {
    fn cached_results(&self, iface: &str) -> BResult<Vec<ApEntry>>;
}

/// Push-based events (roam, disconnect, …).
pub trait EventSource: Send + Sync {
    fn subscribe(&self, iface: &str) -> BResult<Receiver<DiagEvent>>;
}

pub trait LinkStatsSource: Send + Sync {
    fn read(&self, iface: &str) -> BResult<LinkStats>;
}

pub trait PerformanceSource: Send + Sync {
    fn sample(&self, iface: &str) -> BResult<PerformanceSample>;

    /// The helper that measures with administrator rights for the unelevated program, on a
    /// platform where TCP statistics need them (Windows); `None` everywhere else, and where the
    /// program has those rights itself.
    fn helper(&self) -> Option<&crate::tcp_helper::TcpHelper> {
        None
    }
}

/// Deliberately **active** and separate. Must be bound to the selected
/// adapter (Linux `SO_BINDTODEVICE`, Windows `IP_UNICAST_IF`, Android
/// `Network.bindSocket`), otherwise the measurement may run over cellular.
pub trait ActiveProbe: Send + Sync {
    fn probe(&self, iface: &str, url: &str) -> ProbeOutcome;

    /// Like [`ActiveProbe::probe`], plus the time the name resolution took (where the
    /// probe resolved a host name). Backends that cannot tell keep the default.
    fn probe_report(&self, iface: &str, url: &str) -> ProbeReport {
        ProbeReport {
            outcome: self.probe(iface, url),
            dns_ms: None,
        }
    }

    /// The active DNS check (cached vs. uncached, see `dns_probe`): asks the given DNS servers
    /// **directly**, through the selected adapter. All three queries, normal time limits.
    fn dns_check(&self, iface: &str, servers: &[IpAddr], domain: &str) -> DnsCheck {
        self.dns_check_with(iface, servers, domain, DnsOptions::FULL)
    }

    /// [`ActiveProbe::dns_check`] with options (what is asked, how long to wait) – the series
    /// after a connect asks only the uncached name and waits 1 s. This is what a backend
    /// implements; those that cannot bind a UDP socket to the adapter keep the default and say so.
    fn dns_check_with(
        &self,
        _iface: &str,
        _servers: &[IpAddr],
        domain: &str,
        _opts: DnsOptions,
    ) -> DnsCheck {
        DnsCheck::nothing(domain, "not available on this platform")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProbeReport {
    pub outcome: ProbeOutcome,
    /// Name resolution time as the application experiences it; `None` = not
    /// resolved (IP literal) or not measured.
    pub dns_ms: Option<u32>,
}

/// Everything the `Monitor` needs.
#[derive(Clone)]
pub struct Sources {
    /// Display name, e.g. "Simulation" or "Linux (nl80211)".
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
