//! Passive performance values on Linux: TCP RTT and retransmits from the kernel
//! ([`sockdiag`]) and DNS latency from the DNS traffic on the wire ([`dnsmon`]).
//!
//! Both parts report independently: if one is unavailable (e.g. no `CAP_NET_RAW` for
//! the DNS listener) the other still delivers, and the missing one says **why** in its note.

use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use wifi_wabbit_core::models::PerformanceSample;
use wifi_wabbit_core::traits::{BResult, BackendError, PerformanceSource};

use crate::dnsmon::{self, DnsStats};
use crate::sockdiag::{self, TcpStats};
use crate::{setup, sysnet};

/// The monitor asks about once a second; reading sockets more often gains nothing.
const MIN_INTERVAL: Duration = Duration::from_millis(900);
/// A failed start of the DNS listener is retried this often (permissions or interface may change).
const DNS_RETRY: Duration = Duration::from_secs(30);

pub struct Perf {
    min_interval: Duration,
    /// When the program started – tells "capability granted meanwhile" from "never took effect".
    started: SystemTime,
    st: Mutex<State>,
}

#[derive(Default)]
struct State {
    iface: String,
    ifindex: u32,
    tcp: sockdiag::Tracker,
    dns: Option<dnsmon::Monitor>,
    /// When the DNS listener last failed to start, the explanation, and whether it was a
    /// missing permission (then a setup may be offered).
    dns_failed: Option<(Instant, String, bool)>,
    last: Option<(Instant, PerformanceSample)>,
}

impl Default for Perf {
    fn default() -> Self {
        Self::with_interval(MIN_INTERVAL)
    }
}

impl Perf {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_interval(min_interval: Duration) -> Self {
        Self {
            min_interval,
            started: SystemTime::now(),
            st: Mutex::new(State::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Explanation for the TCP values (tooltip).
pub fn tcp_note(iface: &str, s: &TcpStats) -> String {
    if s.active == 0 {
        return format!(
            "No established TCP connection on {iface} received an ACK in the last 10 s, so there is no round-trip time to read \
             (kernel tcp_info via sock_diag; nothing is sent)."
        );
    }
    let ratio = match (s.retrans_pct, s.window_segments) {
        (Some(_), g) => format!(
            "{} of {g} segments sent in the last 10 s were retransmissions",
            s.window_retrans
        ),
        (None, g) => format!(
            "only {g} segments were sent in the last 10 s – too few for a percentage (needs {})",
            sockdiag::MIN_SEGMENTS
        ),
    };
    format!(
        "Median smoothed round-trip time of {} established TCP connection(s) on {iface} that received an ACK in the last 10 s \
         (kernel tcp_info via sock_diag; nothing is sent). Retransmits: {ratio}.",
        s.active
    )
}

/// Explanation for the DNS value (tooltip).
pub fn dns_note(iface: &str, s: &DnsStats) -> String {
    if s.samples == 0 {
        format!(
            "Listening for DNS on {iface}, but no unencrypted DNS query was answered in the last 60 s \
             (encrypted DNS – DoH/DoT – cannot be seen)."
        )
    } else {
        format!(
            "Median query-to-answer time of {} DNS answer(s) seen on {iface} in the last 60 s \
             (passive: UDP port 53 only, encrypted DNS cannot be seen; nothing is sent).",
            s.samples
        )
    }
}

impl PerformanceSource for Perf {
    fn sample(&self, iface: &str) -> BResult<PerformanceSample> {
        if !sysnet::valid_iface(iface) {
            return Err(BackendError::Io(format!(
                "invalid interface name '{iface}'"
            )));
        }
        let ifindex = sysnet::ifindex(iface)
            .ok_or_else(|| BackendError::Io(format!("interface '{iface}' not found")))?;
        let mut st = self.lock();
        if st.iface != iface || st.ifindex != ifindex {
            // Another adapter (or the same name re-created): old history and listener are void.
            *st = State {
                iface: iface.to_string(),
                ifindex,
                ..State::default()
            };
        }
        let now = Instant::now();
        if let Some((t, s)) = &st.last
            && now.duration_since(*t) < self.min_interval
        {
            return Ok(s.clone());
        }
        let mut out = PerformanceSample::default();

        // ── TCP ──
        match sockdiag::established() {
            Ok(socks) => {
                let addrs: Vec<IpAddr> = sysnet::ipv4_addrs(iface)
                    .into_iter()
                    .map(|(ip, _)| IpAddr::V4(ip))
                    .chain(sysnet::ipv6_addrs(iface).into_iter().map(IpAddr::V6))
                    .collect();
                let stats = st.tcp.update(now, sockdiag::on_addresses(&socks, &addrs));
                out.tcp_active = Some(stats.active);
                out.tcp_rtt_ms = stats.rtt_ms;
                out.tcp_retrans_pct = stats.retrans_pct;
                out.tcp_note = Some(tcp_note(iface, &stats));
            }
            Err(e) => {
                st.tcp.reset();
                out.tcp_note = Some(format!(
                    "The kernel's socket list (sock_diag) could not be read: {e}."
                ));
            }
        }

        // ── DNS ──
        if st.dns.as_ref().is_some_and(|m| !m.is_alive()) {
            st.dns = None;
            st.dns_failed = Some((
                now,
                "The DNS listener stopped (interface gone?); trying again shortly.".into(),
                false,
            ));
        }
        if st.dns.is_none()
            && st
                .dns_failed
                .as_ref()
                .is_none_or(|(t, ..)| now.duration_since(*t) >= DNS_RETRY)
        {
            match dnsmon::Monitor::start(ifindex) {
                Ok(m) => {
                    st.dns = Some(m);
                    st.dns_failed = None;
                }
                Err(e) => {
                    let denied = e.kind() == std::io::ErrorKind::PermissionDenied;
                    let why = if denied {
                        dnsmon::permission_hint()
                    } else {
                        format!("The DNS listener could not be started: {e}.")
                    };
                    st.dns_failed = Some((now, why, denied));
                }
            }
        }
        match (&st.dns, &st.dns_failed) {
            (Some(m), _) => {
                let s = m.stats();
                out.dns_samples = Some(s.samples);
                out.dns_latency_ms = s.median_ms;
                out.dns_note = Some(dns_note(iface, &s));
            }
            (None, Some((_, why, denied))) => {
                let mut note = why.clone();
                if *denied {
                    // Evaluated on every sample (not cached): after the setup the offer turns into "restart".
                    let a = setup::assess_here(self.started);
                    out.dns_setup = a.offer;
                    if let Some(extra) = a.note {
                        note = format!("{note}\n\n{extra}");
                    }
                }
                out.dns_note = Some(note);
            }
            (None, None) => {}
        }

        st.last = Some((now, out.clone()));
        Ok(out)
    }

    fn run_setup(&self) -> Result<String, String> {
        // Not under the lock: this waits for a person to type a password.
        setup::run_here()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tcp(active: u32, retrans: Option<f32>, seg: u32, ret: u32) -> TcpStats {
        TcpStats {
            rtt_ms: (active > 0).then_some(20.0),
            retrans_pct: retrans,
            active,
            window_segments: seg,
            window_retrans: ret,
        }
    }

    #[test]
    fn tcp_note_says_what_the_numbers_are_based_on() {
        let n = tcp_note("wlan0", &tcp(3, Some(2.0), 200, 4));
        assert!(
            n.contains("3 established TCP connection(s) on wlan0")
                && n.contains("4 of 200 segments"),
            "{n}"
        );
        let n = tcp_note("wlan0", &tcp(1, None, 7, 0));
        assert!(
            n.contains("only 7 segments") && n.contains("needs 20"),
            "{n}"
        );
        let n = tcp_note("wlan0", &tcp(0, None, 0, 0));
        assert!(
            n.starts_with("No established TCP connection on wlan0 received an ACK"),
            "{n}"
        );
    }

    #[test]
    fn dns_note_distinguishes_silence_from_data() {
        assert!(
            dns_note(
                "wlan0",
                &DnsStats {
                    median_ms: None,
                    samples: 0
                }
            )
            .contains("no unencrypted DNS query")
        );
        let n = dns_note(
            "wlan0",
            &DnsStats {
                median_ms: Some(12.0),
                samples: 9,
            },
        );
        assert!(
            n.contains("9 DNS answer(s) seen on wlan0") && n.contains("nothing is sent"),
            "{n}"
        );
    }

    #[test]
    fn invalid_or_unknown_interfaces_are_errors_not_zeros() {
        let p = Perf::new();
        assert!(matches!(p.sample("../etc"), Err(BackendError::Io(_))));
        assert!(matches!(p.sample("nonexistent0"), Err(BackendError::Io(_))));
    }

    #[test]
    fn loopback_connection_gives_rtt_and_every_missing_value_explains_itself() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut b = [0u8; 64];
            while c.read(&mut b).map(|n| n > 0).unwrap_or(false) {
                let _ = c.write_all(&b[..1]);
            }
        });
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut ping = |n: usize| {
            let mut b = [0u8; 1];
            for _ in 0..n {
                c.write_all(b"ping").unwrap();
                c.read_exact(&mut b).unwrap();
            }
        };
        let p = Perf::with_interval(Duration::ZERO);
        ping(30);
        let first = p.sample("lo").unwrap();
        ping(60);
        let second = p.sample("lo").unwrap();
        for s in [&first, &second] {
            match s.tcp_active {
                Some(n) => {
                    assert!(n >= 1, "{s:?}");
                    assert!(
                        s.tcp_rtt_ms.is_some_and(|r| (0.0..1000.0).contains(&r)),
                        "{s:?}"
                    );
                }
                None => assert!(
                    s.tcp_note
                        .as_deref()
                        .is_some_and(|n| n.contains("sock_diag")),
                    "{s:?}"
                ),
            }
            assert!(s.tcp_note.is_some());
            // DNS: either listening (count + note) or an explanation – never a bare nothing.
            assert!(s.dns_note.is_some(), "{s:?}");
            assert_eq!(
                s.dns_samples.is_some(),
                s.dns_latency_ms.is_some() || s.dns_samples == Some(0)
            );
        }
        // 60 more round trips ⇒ ≥ 60 new segments in the window ⇒ a percentage exists (0 % on loopback).
        if second.tcp_active.is_some() {
            assert!(
                second
                    .tcp_retrans_pct
                    .is_some_and(|r| (0.0..=100.0).contains(&r)),
                "{second:?}"
            );
        }
        drop(c);
        srv.join().unwrap();
    }

    #[test]
    fn calls_within_the_interval_return_the_same_sample() {
        let p = Perf::with_interval(Duration::from_secs(60));
        let a = p.sample("lo").unwrap();
        let b = p.sample("lo").unwrap();
        assert_eq!(a, b);
    }
}
