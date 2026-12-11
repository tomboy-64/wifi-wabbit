//! Passive performance values on Windows: TCP round-trip time and retransmits from the TCP
//! extended statistics (administrator only, see [`crate::estats`]). Nothing is sent; a missing
//! value says **why** in its note.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use wifi_wabbit_core::models::PerformanceSample;
use wifi_wabbit_core::tcp_helper::TcpHelper;
use wifi_wabbit_core::traits::{BResult, BackendError, PerformanceSource};

use crate::{elevate, estats, helper, iphlp, notes, tcpstats, util};

/// The monitor asks about once a second; reading more often gains nothing.
const MIN_INTERVAL: Duration = Duration::from_millis(900);

struct State {
    iface: String,
    tcp: tcpstats::Tracker,
    last: Option<(Instant, PerformanceSample)>,
}

pub struct Perf {
    min_interval: Duration,
    elevated: bool,
    /// Where the program is not an administrator: the helper that measures for it, once the user
    /// has enabled it. `None` where the program measures itself.
    helper: Option<TcpHelper>,
    st: Mutex<State>,
}

impl Default for Perf {
    fn default() -> Self {
        Self::new()
    }
}

impl Perf {
    /// For the program: measures itself when it is an administrator, otherwise through the helper
    /// (started only when the user asks).
    pub fn new() -> Self {
        let mut p = Self::local();
        if !p.elevated {
            p.helper = Some(TcpHelper::new(helper::launch_elevated));
        }
        p
    }

    /// Measures in this process and never starts a helper (the helper process itself).
    pub fn local() -> Self {
        Self {
            min_interval: MIN_INTERVAL,
            elevated: elevate::is_elevated(),
            helper: None,
            st: Mutex::new(State {
                iface: String::new(),
                tcp: tcpstats::Tracker::default(),
                last: None,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn tcp_part(&self, st: &mut State, iface: &str, now: Instant, out: &mut PerformanceSample) {
        if !self.elevated {
            out.tcp_note = Some(notes::tcp_needs_admin());
            return;
        }
        let nets = match iphlp::adapters() {
            Ok(n) => n,
            Err(_) => {
                out.tcp_note = Some(notes::adapter_missing());
                return;
            }
        };
        let Some(net) = nets.iter().find(|n| n.matches(iface)) else {
            out.tcp_note = Some(notes::adapter_missing());
            return;
        };
        let v4: Vec<_> = net.ipv4.iter().map(|(a, _)| *a).collect();
        match estats::read(&v4, &net.ipv6) {
            Ok(r) => {
                let s = st.tcp.update(now, &r.conns);
                out.tcp_active = Some(s.active);
                out.tcp_rtt_ms = s.rtt_ms;
                out.tcp_retrans_pct = s.retrans_pct;
                out.tcp_note = Some(notes::tcp_note(&s, r.enabled, r.unreadable));
            }
            Err(estats::Error::AccessDenied) => {
                st.tcp.reset();
                out.tcp_note = Some(notes::tcp_denied_although_elevated());
            }
            Err(estats::Error::Other(c)) => {
                st.tcp.reset();
                out.tcp_note = Some(notes::tcp_failed(c));
            }
        }
    }
}

impl PerformanceSource for Perf {
    fn helper(&self) -> Option<&TcpHelper> {
        self.helper.as_ref()
    }

    fn sample(&self, iface: &str) -> BResult<PerformanceSample> {
        if util::guid_from_str(iface).is_none() {
            return Err(BackendError::Io(format!(
                "invalid adapter id '{iface}' (expected an interface GUID)"
            )));
        }
        if let Some(h) = &self.helper {
            // The helper's reading, or the reason there is none; it asks for the adapter itself.
            return Ok(h.sample(iface).unwrap_or_else(|| PerformanceSample {
                tcp_note: Some(notes::tcp_without_helper(&h.status())),
                ..Default::default()
            }));
        }
        let mut st = self.lock();
        let now = Instant::now();
        if st.iface != iface {
            st.iface = iface.to_string();
            st.tcp.reset();
            st.last = None;
        }
        if let Some((t, s)) = &st.last
            && now.duration_since(*t) < self.min_interval
        {
            return Ok(s.clone());
        }
        let mut out = PerformanceSample::default();
        self.tcp_part(&mut st, iface, now, &mut out);
        st.last = Some((now, out.clone()));
        Ok(out)
    }
}
