//! Passive performance values on Linux: TCP RTT and retransmits from the kernel
//! ([`sockdiag`]). Nothing is sent; a missing value says **why** in its note.

use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use wifi_wabbit_core::models::PerformanceSample;
use wifi_wabbit_core::traits::{BResult, BackendError, PerformanceSource};

use crate::sockdiag::{self, TcpStats};
use crate::sysnet;

/// The monitor asks about once a second; reading sockets more often gains nothing.
const MIN_INTERVAL: Duration = Duration::from_millis(900);

pub struct Perf {
    min_interval: Duration,
    st: Mutex<State>,
}

#[derive(Default)]
struct State {
    iface: String,
    ifindex: u32,
    tcp: sockdiag::Tracker,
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

        st.last = Some((now, out.clone()));
        Ok(out)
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
