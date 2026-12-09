//! TCP round-trip time and retransmits from the per-connection extended statistics
//! (`GetPerTcpConnectionEStats`, administrator only). This file holds the part that does not
//! need Windows: turning snapshots of cumulative counters into a median RTT and a windowed
//! retransmit ratio – same rules as the Linux backend (10 s window, at least 20 segments before
//! a percentage is shown, first sight of a connection only sets the baseline).

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use crate::util::median;

/// Window for the retransmit ratio and for "this connection is alive".
pub const WINDOW: Duration = Duration::from_secs(10);
/// Fewer segments than this in the window: too little for a percentage.
pub const MIN_SEGMENTS: u32 = 20;

/// local address, local port, remote address, remote port (host order)
pub type ConnKey = (IpAddr, u16, IpAddr, u16);

/// One established connection as read from the extended statistics.
#[derive(Clone, Debug, PartialEq)]
pub struct Conn {
    pub key: ConnKey,
    /// `SmoothedRtt` in ms; `None` = the connection has no RTT yet.
    pub rtt_ms: Option<f32>,
    /// `CountRtt`: number of RTT samples taken so far (grows while ACKs arrive).
    pub rtt_samples: u32,
    /// `PktsRetrans`
    pub retrans: u32,
    /// `DataSegsOut`
    pub segs_out: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TcpStats {
    /// Median smoothed RTT of the active connections.
    pub rtt_ms: Option<f32>,
    /// `None` = too few segments in the window.
    pub retrans_pct: Option<f32>,
    /// Connections with an RTT that took a new RTT sample in the last 10 s.
    pub active: u32,
    pub window_segments: u32,
    pub window_retrans: u32,
}

struct Prev {
    retrans: u32,
    segs: u64,
    samples: u32,
    last_change: Instant,
}

#[derive(Default)]
pub struct Tracker {
    prev: HashMap<ConnKey, Prev>,
    /// (when, Δretrans, Δsegments)
    ring: VecDeque<(Instant, u32, u32)>,
}

impl Tracker {
    pub fn reset(&mut self) {
        self.prev.clear();
        self.ring.clear();
    }

    /// `conns`: the connections of **one** adapter, read at `now`.
    pub fn update(&mut self, now: Instant, conns: &[Conn]) -> TcpStats {
        let mut rtts = Vec::new();
        let mut cur = HashMap::new();
        let (mut d_ret, mut d_seg) = (0u32, 0u32);
        for c in conns {
            let mut last_change = now.checked_sub(WINDOW).unwrap_or(now); // unknown until a change is seen
            if let Some(p) = self.prev.get(&c.key) {
                d_ret = d_ret.saturating_add(c.retrans.wrapping_sub(p.retrans));
                d_seg = d_seg
                    .saturating_add(c.segs_out.saturating_sub(p.segs).min(u32::MAX as u64) as u32);
                last_change = if c.rtt_samples != p.samples {
                    now
                } else {
                    p.last_change
                };
            }
            if let Some(r) = c.rtt_ms.filter(|r| *r > 0.0)
                && now.duration_since(last_change) < WINDOW
            {
                rtts.push(r);
            }
            cur.insert(
                c.key,
                Prev {
                    retrans: c.retrans,
                    segs: c.segs_out,
                    samples: c.rtt_samples,
                    last_change,
                },
            );
        }
        self.prev = cur;
        if d_ret > 0 || d_seg > 0 {
            self.ring.push_back((now, d_ret, d_seg));
        }
        while self
            .ring
            .front()
            .is_some_and(|(t, ..)| now.duration_since(*t) > WINDOW)
        {
            self.ring.pop_front();
        }
        let (window_retrans, window_segments) =
            self.ring.iter().fold((0u32, 0u32), |(r, g), (_, dr, dg)| {
                (r.saturating_add(*dr), g.saturating_add(*dg))
            });
        TcpStats {
            rtt_ms: median(&mut rtts),
            retrans_pct: (window_segments >= MIN_SEGMENTS)
                .then(|| (window_retrans as f32 / window_segments as f32 * 100.0).min(100.0)),
            active: rtts.len() as u32,
            window_segments,
            window_retrans,
        }
    }
}

// ───────────────────────── MIB_TCPROW fields ─────────────────────────

/// `dwLocalAddr` / `dwRemoteAddr`: the bytes in memory are the address in network order.
pub fn ipv4_from_row(dw: u32) -> Ipv4Addr {
    Ipv4Addr::from(dw.to_le_bytes())
}

/// `dwLocalPort` / `dwRemotePort`: network order in the low 16 bits.
pub fn port_from_row(dw: u32) -> u16 {
    u16::from_be_bytes([(dw & 0xFF) as u8, ((dw >> 8) & 0xFF) as u8])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(lport: u16) -> ConnKey {
        (
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 7)),
            lport,
            IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            443,
        )
    }

    fn conn(lport: u16, rtt: f32, samples: u32, retrans: u32, segs: u64) -> Conn {
        Conn {
            key: key(lport),
            rtt_ms: (rtt > 0.0).then_some(rtt),
            rtt_samples: samples,
            retrans,
            segs_out: segs,
        }
    }

    #[test]
    fn row_fields_are_converted_from_network_order() {
        // 192.168.1.7 stored the way Windows hands it out: bytes C0 A8 01 07 in memory
        assert_eq!(
            ipv4_from_row(u32::from_le_bytes([192, 168, 1, 7])),
            Ipv4Addr::new(192, 168, 1, 7)
        );
        // port 443 = 0x01BB, network order in memory: BB? no – 01 BB
        assert_eq!(port_from_row(u32::from_le_bytes([0x01, 0xBB, 0, 0])), 443);
        assert_eq!(port_from_row(u32::from_le_bytes([0x00, 0x50, 0, 0])), 80);
        assert_eq!(port_from_row(0), 0);
    }

    #[test]
    fn rtt_needs_a_connection_that_is_alive_and_the_ratio_needs_enough_segments() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        // first sight: baseline only – no RTT claimed from a connection we have not seen move
        let s = t.update(t0, &[conn(1, 20.0, 5, 0, 100)]);
        assert_eq!((s.rtt_ms, s.active, s.retrans_pct), (None, 0, None));
        // one second later new RTT samples arrived: alive; 10 retransmits of 50 segments = 20 %
        let s = t.update(t0 + Duration::from_secs(1), &[conn(1, 24.0, 9, 10, 150)]);
        assert_eq!((s.rtt_ms, s.active), (Some(24.0), 1));
        assert_eq!((s.window_segments, s.window_retrans), (50, 10));
        assert_eq!(s.retrans_pct, Some(20.0));
        // too few segments: counted, but no percentage
        let mut t = Tracker::default();
        t.update(t0, &[conn(1, 20.0, 5, 0, 100)]);
        let s = t.update(t0 + Duration::from_secs(1), &[conn(1, 20.0, 6, 1, 110)]);
        assert_eq!((s.window_segments, s.retrans_pct), (10, None));
    }

    #[test]
    fn an_idle_connection_stops_counting_after_the_window() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.update(t0, &[conn(1, 20.0, 5, 0, 100)]);
        let s = t.update(t0 + Duration::from_secs(1), &[conn(1, 20.0, 6, 0, 101)]);
        assert_eq!(s.active, 1);
        // no new RTT samples for 12 s: the stored RTT is history, not a measurement
        let s = t.update(t0 + Duration::from_secs(13), &[conn(1, 20.0, 6, 0, 101)]);
        assert_eq!((s.active, s.rtt_ms), (0, None));
    }

    #[test]
    fn median_over_connections_and_connections_without_rtt_are_left_out() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        let mk = |n: u32| {
            vec![
                conn(1, 10.0, n, 0, 0),
                conn(2, 30.0, n, 0, 0),
                conn(3, 20.0, n, 0, 0),
                conn(4, 0.0, n, 0, 0),
            ]
        };
        t.update(t0, &mk(1));
        let s = t.update(t0 + Duration::from_secs(1), &mk(2));
        assert_eq!((s.active, s.rtt_ms), (3, Some(20.0)));
    }

    #[test]
    fn closed_connections_and_counter_resets_do_not_produce_nonsense() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.update(t0, &[conn(1, 20.0, 5, 3, 1000), conn(2, 20.0, 5, 0, 100)]);
        // connection 1 is gone, 2 is new-looking (counter went backwards): no huge deltas
        let s = t.update(t0 + Duration::from_secs(1), &[conn(2, 20.0, 1, 0, 40)]);
        assert_eq!(s.window_segments, 0);
        assert_eq!(s.window_retrans, 0);
        t.reset();
        assert_eq!(
            t.update(t0 + Duration::from_secs(2), &[]),
            TcpStats::default()
        );
    }
}
