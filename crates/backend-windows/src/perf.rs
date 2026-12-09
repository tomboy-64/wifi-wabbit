//! Passive performance values on Windows: TCP round-trip time and retransmits from the TCP
//! extended statistics (administrator only, see [`crate::estats`]) and DNS latency from the DNS
//! client's event log ([`crate::dnsevt`]). Both report independently; the one that is missing says
//! **why** in its note.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;

use wifi_wabbit_core::models::PerformanceSample;
use wifi_wabbit_core::traits::{BResult, BackendError, PerformanceSource};

use crate::{dnsevt, elevate, estats, evt, iphlp, notes, tcpstats, util};

/// The monitor asks about once a second; reading more often gains nothing.
const MIN_INTERVAL: Duration = Duration::from_millis(900);
/// While the DNS log is off or unreadable, look again this often.
const CHANNEL_RECHECK: Duration = Duration::from_secs(5);
const OPEN_RETRY: Duration = Duration::from_secs(30);

enum DnsState {
    Unknown,
    Listening,
    ChannelOff,
    Denied,
    Failed(u32),
}

struct State {
    iface: String,
    tcp: tcpstats::Tracker,
    dns_tracker: Arc<Mutex<dnsevt::Tracker>>,
    dns_sub: Option<evt::Subscription>,
    dns_state: DnsState,
    dns_recheck_at: Option<Instant>,
    last: Option<(Instant, PerformanceSample)>,
}

pub struct Perf {
    min_interval: Duration,
    elevated: bool,
    st: Mutex<State>,
}

impl Default for Perf {
    fn default() -> Self {
        Self::new()
    }
}

impl Perf {
    pub fn new() -> Self {
        Self {
            min_interval: MIN_INTERVAL,
            elevated: elevate::is_elevated(),
            st: Mutex::new(State {
                iface: String::new(),
                tcp: tcpstats::Tracker::default(),
                dns_tracker: Arc::new(Mutex::new(dnsevt::Tracker::default())),
                dns_sub: None,
                dns_state: DnsState::Unknown,
                dns_recheck_at: None,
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

    fn dns_part(&self, st: &mut State, now: Instant, out: &mut PerformanceSample) {
        if st.dns_sub.is_none() && st.dns_recheck_at.is_none_or(|t| now >= t) {
            match evt::channel_enabled() {
                Some(false) => {
                    st.dns_state = DnsState::ChannelOff;
                    st.dns_recheck_at = Some(now + CHANNEL_RECHECK);
                }
                _ => match evt::Subscription::start(st.dns_tracker.clone()) {
                    Ok(sub) => {
                        st.dns_sub = Some(sub);
                        st.dns_state = DnsState::Listening;
                    }
                    Err(ERROR_ACCESS_DENIED) => {
                        st.dns_state = DnsState::Denied;
                        st.dns_recheck_at = Some(now + OPEN_RETRY);
                    }
                    Err(c) => {
                        st.dns_state = DnsState::Failed(c);
                        st.dns_recheck_at = Some(now + OPEN_RETRY);
                    }
                },
            }
        }
        match &st.dns_state {
            DnsState::Listening => {
                let s = st
                    .dns_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .stats(now);
                out.dns_samples = Some(s.samples);
                out.dns_latency_ms = s.median_ms;
                out.dns_note = Some(notes::dns_note(&s));
            }
            DnsState::ChannelOff => {
                out.dns_setup = Some(notes::dns_offer());
                out.dns_note = Some(notes::dns_channel_off());
            }
            DnsState::Denied => out.dns_note = Some(notes::dns_denied()),
            DnsState::Failed(c) => out.dns_note = Some(notes::dns_failed(*c)),
            DnsState::Unknown => {}
        }
    }
}

impl PerformanceSource for Perf {
    fn sample(&self, iface: &str) -> BResult<PerformanceSample> {
        if util::guid_from_str(iface).is_none() {
            return Err(BackendError::Io(format!(
                "invalid adapter id '{iface}' (expected an interface GUID)"
            )));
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
        self.dns_part(&mut st, now, &mut out);
        st.last = Some((now, out.clone()));
        Ok(out)
    }

    fn run_setup(&self) -> Result<String, String> {
        // Not under the lock: this waits for a person to answer the approval prompt.
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let exe = format!("{root}\\System32\\wevtutil.exe");
        let params = format!("sl {} /e:true", dnsevt::CHANNEL);
        match elevate::run_elevated(&exe, &params, Duration::from_secs(120))? {
            0 => {
                let mut st = self.lock();
                st.dns_recheck_at = None; // look at the channel again right away
                st.last = None;
                Ok("The Windows DNS client log is switched on; lookup times appear as soon as programs resolve names.".into())
            }
            c => Err(format!("wevtutil reported error {c}")),
        }
    }
}
