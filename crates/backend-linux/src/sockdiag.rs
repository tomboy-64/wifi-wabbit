//! TCP round-trip time and retransmits from the kernel's socket diagnostics
//! (`NETLINK_SOCK_DIAG`, the interface `ss -ti` uses).
//!
//! Purely passive and without privileges: the kernel keeps `tcp_info` for every
//! established connection, we only read it. Connections are attributed to the
//! interface by their **local address**.
//!
//! * RTT: median of the smoothed RTT of all connections that received an ACK in
//!   the last 10 s (idle connections keep an old value that would be misleading).
//! * Retransmits: Σ Δretransmitted / Σ Δsent segments over a 10 s window, per
//!   connection (so long-lived connections do not count their whole history).

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

use crate::netlink;

const SOCK_DIAG_BY_FAMILY: u16 = 20;
const INET_DIAG_INFO: u16 = 2;
const TCP_ESTABLISHED: u32 = 1;
const INET_DIAG_REQ_LEN: usize = 56;
const INET_DIAG_MSG_LEN: usize = 72;

// Offsets in `struct tcp_info` (include/uapi/linux/tcp.h); the struct only ever grows.
const TI_LAST_ACK_RECV: usize = 56;
const TI_RTT: usize = 68;
const TI_TOTAL_RETRANS: usize = 100;
const TI_SEGS_OUT: usize = 136;

/// Window for the retransmit ratio.
pub const WINDOW: Duration = Duration::from_secs(10);
/// A connection counts as "active" if its last ACK is younger than this.
pub const ACTIVE_MS: u32 = 10_000;
/// Below this many segments in the window a percentage would be noise.
pub const MIN_SEGMENTS: u32 = 20;

/// One established TCP socket, reduced to what is used here.
#[derive(Clone, Debug, PartialEq)]
pub struct TcpSock {
    pub local: IpAddr,
    pub remote: IpAddr,
    pub lport: u16,
    pub rport: u16,
    pub cookie: u64,
    /// Smoothed RTT in µs (0 = not measured yet).
    pub rtt_us: Option<u32>,
    pub total_retrans: Option<u32>,
    pub segs_out: Option<u32>,
    pub last_ack_recv_ms: Option<u32>,
}

/// Request body for `SOCK_DIAG_BY_FAMILY`: all established TCP sockets of one family,
/// with `INET_DIAG_INFO` (`tcp_info`).
pub fn build_request(family: u8) -> Vec<u8> {
    let mut r = vec![0u8; INET_DIAG_REQ_LEN];
    r[0] = family;
    r[1] = libc::IPPROTO_TCP as u8;
    r[2] = 1 << (INET_DIAG_INFO - 1); // idiag_ext
    r[4..8].copy_from_slice(&(1u32 << TCP_ESTABLISHED).to_ne_bytes()); // idiag_states
    // The rest (inet_diag_sockid) stays 0 = wildcard for a dump.
    r
}

fn ip_from(family: u8, b: &[u8]) -> Option<IpAddr> {
    match family as i32 {
        libc::AF_INET => Some(IpAddr::V4(Ipv4Addr::from(
            <[u8; 4]>::try_from(b.get(..4)?).ok()?,
        ))),
        libc::AF_INET6 => {
            let v6 = Ipv6Addr::from(<[u8; 16]>::try_from(b.get(..16)?).ok()?);
            // Dual-stack sockets show IPv4 peers as ::ffff:a.b.c.d – that is IPv4 for us.
            Some(v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4))
        }
        _ => None,
    }
}

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

/// One `inet_diag_msg` (payload of a Netlink message) → socket.
pub fn parse_msg(p: &[u8]) -> Option<TcpSock> {
    if p.len() < INET_DIAG_MSG_LEN {
        return None;
    }
    let family = p[0];
    let lport = u16::from_be_bytes([p[4], p[5]]);
    let rport = u16::from_be_bytes([p[6], p[7]]);
    let local = ip_from(family, &p[8..24])?;
    let remote = ip_from(family, &p[24..40])?;
    let cookie = (u32_at(p, 48)? as u64) << 32 | u32_at(p, 44)? as u64;
    let info = netlink::find(&p[INET_DIAG_MSG_LEN..], INET_DIAG_INFO).map(|a| a.data);
    // Older kernels deliver a shorter tcp_info: missing fields are "unknown", not 0.
    let field = |off: usize| info.and_then(|i| u32_at(i, off));
    Some(TcpSock {
        local,
        remote,
        lport,
        rport,
        cookie,
        rtt_us: field(TI_RTT),
        total_retrans: field(TI_TOTAL_RETRANS),
        segs_out: field(TI_SEGS_OUT),
        last_ack_recv_ms: field(TI_LAST_ACK_RECV),
    })
}

/// All established TCP sockets (IPv4 and IPv6) of the network namespace.
#[cfg(target_os = "linux")]
pub fn established() -> std::io::Result<Vec<TcpSock>> {
    let mut out = Vec::new();
    let mut last_err = None;
    let mut ok = false;
    for family in [libc::AF_INET as u8, libc::AF_INET6 as u8] {
        match netlink::dump_raw(
            libc::NETLINK_SOCK_DIAG,
            SOCK_DIAG_BY_FAMILY,
            &build_request(family),
        ) {
            Ok(msgs) => {
                ok = true;
                out.extend(msgs.iter().filter_map(|(_, p)| parse_msg(p)));
            }
            Err(e) => last_err = Some(e),
        }
    }
    // IPv6 may be switched off (then only that family fails); both failing is an error.
    match (ok, last_err) {
        (false, Some(e)) => Err(e),
        _ => Ok(out),
    }
}

/// Sockets whose local address belongs to the interface.
pub fn on_addresses<'a>(
    socks: &'a [TcpSock],
    addrs: &'a [IpAddr],
) -> impl Iterator<Item = &'a TcpSock> {
    socks.iter().filter(move |s| addrs.contains(&s.local))
}

/// What the tracker derives from one snapshot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TcpStats {
    /// Median smoothed RTT of the active connections.
    pub rtt_ms: Option<f32>,
    /// `None` = too few segments in the window.
    pub retrans_pct: Option<f32>,
    /// Connections that received an ACK in the last 10 s and have an RTT.
    pub active: u32,
    pub window_segments: u32,
    pub window_retrans: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    cookie: u64,
    lport: u16,
    rport: u16,
}

/// Turns snapshots of cumulative counters into a windowed retransmit ratio.
#[derive(Default)]
pub struct Tracker {
    prev: HashMap<Key, (u32, u32)>,
    /// (when, Δretrans, Δsegments)
    ring: VecDeque<(Instant, u32, u32)>,
}

impl Tracker {
    pub fn reset(&mut self) {
        self.prev.clear();
        self.ring.clear();
    }

    /// `socks`: the sockets of **one** interface, taken at `now`.
    pub fn update<'a>(
        &mut self,
        now: Instant,
        socks: impl IntoIterator<Item = &'a TcpSock>,
    ) -> TcpStats {
        let mut rtts = Vec::new();
        let mut cur = HashMap::new();
        let (mut d_ret, mut d_seg) = (0u32, 0u32);
        for s in socks {
            if let (Some(us), Some(ack)) = (s.rtt_us, s.last_ack_recv_ms)
                && us > 0
                && ack < ACTIVE_MS
            {
                rtts.push(us as f32 / 1000.0);
            }
            if let (Some(r), Some(g)) = (s.total_retrans, s.segs_out) {
                let key = Key {
                    cookie: s.cookie,
                    lport: s.lport,
                    rport: s.rport,
                };
                // First sight of a connection only sets the baseline.
                if let Some(&(pr, pg)) = self.prev.get(&key) {
                    d_ret = d_ret.saturating_add(r.wrapping_sub(pr));
                    d_seg = d_seg.saturating_add(g.wrapping_sub(pg));
                }
                cur.insert(key, (r, g));
            }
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

/// Median (mean of the middle two for an even count); sorts `v`.
pub fn median(v: &mut [f32]) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    Some(if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netlink::put_attr;

    /// Builds an `inet_diag_msg` like the kernel does.
    fn diag_msg(
        local: [u8; 4],
        lport: u16,
        remote: [u8; 4],
        rport: u16,
        cookie: u64,
        info: Option<&[u8]>,
    ) -> Vec<u8> {
        let mut p = vec![0u8; INET_DIAG_MSG_LEN];
        p[0] = libc::AF_INET as u8;
        p[1] = 1; // TCP_ESTABLISHED
        p[4..6].copy_from_slice(&lport.to_be_bytes());
        p[6..8].copy_from_slice(&rport.to_be_bytes());
        p[8..12].copy_from_slice(&local);
        p[24..28].copy_from_slice(&remote);
        p[44..48].copy_from_slice(&(cookie as u32).to_ne_bytes());
        p[48..52].copy_from_slice(&((cookie >> 32) as u32).to_ne_bytes());
        if let Some(i) = info {
            put_attr(&mut p, INET_DIAG_INFO, i);
        }
        p
    }

    fn tcp_info(len: usize, rtt_us: u32, retrans: u32, segs: u32, last_ack: u32) -> Vec<u8> {
        let mut i = vec![0u8; len];
        for (off, v) in [
            (TI_LAST_ACK_RECV, last_ack),
            (TI_RTT, rtt_us),
            (TI_TOTAL_RETRANS, retrans),
            (TI_SEGS_OUT, segs),
        ] {
            if off + 4 <= len {
                i[off..off + 4].copy_from_slice(&v.to_ne_bytes());
            }
        }
        i
    }

    fn sock(cookie: u64, rtt_us: u32, retrans: u32, segs: u32, last_ack: u32) -> TcpSock {
        TcpSock {
            local: Ipv4Addr::new(192, 168, 1, 5).into(),
            remote: Ipv4Addr::new(93, 184, 216, 34).into(),
            lport: 40000 + cookie as u16,
            rport: 443,
            cookie,
            rtt_us: Some(rtt_us),
            total_retrans: Some(retrans),
            segs_out: Some(segs),
            last_ack_recv_ms: Some(last_ack),
        }
    }

    #[test]
    fn request_has_the_kernel_layout() {
        let r = build_request(libc::AF_INET as u8);
        assert_eq!(r.len(), 56);
        assert_eq!((r[0], r[1], r[2]), (2, 6, 2)); // AF_INET, IPPROTO_TCP, ext bit for INET_DIAG_INFO
        assert_eq!(u32::from_ne_bytes(r[4..8].try_into().unwrap()), 1 << 1); // ESTABLISHED only
        assert!(r[8..].iter().all(|b| *b == 0));
    }

    #[test]
    fn parses_a_diag_message_with_tcp_info() {
        let m = diag_msg(
            [192, 168, 1, 5],
            41234,
            [93, 184, 216, 34],
            443,
            0x1_0000_0002,
            Some(&tcp_info(232, 23_500, 3, 400, 120)),
        );
        let s = parse_msg(&m).unwrap();
        assert_eq!(s.local, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 5)));
        assert_eq!(s.remote, IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)));
        assert_eq!((s.lport, s.rport, s.cookie), (41234, 443, 0x1_0000_0002));
        assert_eq!(
            (s.rtt_us, s.total_retrans, s.segs_out, s.last_ack_recv_ms),
            (Some(23_500), Some(3), Some(400), Some(120))
        );
    }

    #[test]
    fn short_tcp_info_of_old_kernels_means_unknown_not_zero() {
        // 104 bytes: has rtt and total_retrans, but not segs_out (kernel < 4.2).
        let m = diag_msg(
            [10, 0, 0, 2],
            1,
            [10, 0, 0, 1],
            2,
            7,
            Some(&tcp_info(104, 5_000, 1, 0, 50)),
        );
        let s = parse_msg(&m).unwrap();
        assert_eq!(
            (s.rtt_us, s.total_retrans, s.segs_out),
            (Some(5_000), Some(1), None)
        );
        // No INET_DIAG_INFO at all:
        let s = parse_msg(&diag_msg([10, 0, 0, 2], 1, [10, 0, 0, 1], 2, 7, None)).unwrap();
        assert_eq!(
            (s.rtt_us, s.total_retrans, s.segs_out, s.last_ack_recv_ms),
            (None, None, None, None)
        );
        // Truncated header:
        assert_eq!(parse_msg(&[0u8; 40]), None);
    }

    #[test]
    fn ipv4_mapped_ipv6_is_ipv4() {
        let mut m = diag_msg([0; 4], 1, [0; 4], 2, 1, None);
        m[0] = libc::AF_INET6 as u8;
        m[8..24].copy_from_slice(&Ipv4Addr::new(192, 168, 1, 5).to_ipv6_mapped().octets());
        m[24..40].copy_from_slice(&"2001:db8::1".parse::<Ipv6Addr>().unwrap().octets());
        let s = parse_msg(&m).unwrap();
        assert_eq!(s.local, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 5)));
        assert_eq!(s.remote, IpAddr::V6("2001:db8::1".parse().unwrap()));
    }

    #[test]
    fn selects_sockets_by_local_address() {
        let a = sock(1, 1000, 0, 0, 0);
        let mut b = sock(2, 1000, 0, 0, 0);
        b.local = Ipv4Addr::new(10, 8, 0, 2).into(); // e.g. a VPN interface
        let socks = [a.clone(), b];
        let mine = [IpAddr::from(Ipv4Addr::new(192, 168, 1, 5))];
        let on: Vec<_> = on_addresses(&socks, &mine).collect();
        assert_eq!(on, vec![&a]);
    }

    #[test]
    fn median_of_odd_even_and_empty() {
        assert_eq!(median(&mut []), None);
        assert_eq!(median(&mut [3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&mut [4.0, 1.0, 2.0, 3.0]), Some(2.5));
    }

    #[test]
    fn rtt_uses_only_active_connections() {
        let t0 = Instant::now();
        let socks = [
            sock(1, 20_000, 0, 10, 100),     // active, 20 ms
            sock(2, 40_000, 0, 10, 2_000),   // active, 40 ms
            sock(3, 900_000, 0, 10, 60_000), // idle for a minute: stale RTT must not count
            sock(4, 0, 0, 10, 100),          // RTT not measured yet
        ];
        let st = Tracker::default().update(t0, &socks);
        assert_eq!(st.active, 2);
        assert_eq!(st.rtt_ms, Some(30.0));
    }

    #[test]
    fn no_connections_means_nothing_measured() {
        let st = Tracker::default().update(Instant::now(), []);
        assert_eq!((st.rtt_ms, st.retrans_pct, st.active), (None, None, 0));
    }

    #[test]
    fn retransmit_ratio_is_a_windowed_delta_per_connection() {
        let t0 = Instant::now();
        let mut tr = Tracker::default();
        // The connection already has a long history (5000 segments, 400 retransmits):
        // that must not show up.
        let st = tr.update(t0, [&sock(1, 20_000, 400, 5_000, 10)]);
        assert_eq!((st.retrans_pct, st.window_segments), (None, 0));
        // 100 more segments, 5 of them retransmitted ⇒ 5 %.
        let st = tr.update(
            t0 + Duration::from_secs(2),
            [&sock(1, 20_000, 405, 5_100, 10)],
        );
        assert_eq!((st.window_segments, st.window_retrans), (100, 5));
        assert_eq!(st.retrans_pct, Some(5.0));
        // A new connection only sets its baseline; the old one adds 100 clean segments.
        let st = tr.update(
            t0 + Duration::from_secs(4),
            [
                &sock(1, 20_000, 405, 5_200, 10),
                &sock(2, 9_000, 50, 900, 10),
            ],
        );
        assert_eq!((st.window_segments, st.window_retrans), (200, 5));
        // After the window the old samples are gone.
        let st = tr.update(
            t0 + Duration::from_secs(20),
            [
                &sock(1, 20_000, 405, 5_200, 10),
                &sock(2, 9_000, 50, 900, 10),
            ],
        );
        assert_eq!((st.window_segments, st.retrans_pct), (0, None));
    }

    #[test]
    fn too_few_segments_give_no_percentage() {
        let t0 = Instant::now();
        let mut tr = Tracker::default();
        tr.update(t0, [&sock(1, 1000, 0, 100, 0)]);
        // 1 of 10 would be "10 %" – from ten packets that is noise.
        let st = tr.update(t0 + Duration::from_secs(1), [&sock(1, 1000, 1, 110, 0)]);
        assert_eq!(
            (st.window_segments, st.window_retrans, st.retrans_pct),
            (10, 1, None)
        );
    }

    #[test]
    fn closed_connections_and_counter_wrap_do_not_break_the_ratio() {
        let t0 = Instant::now();
        let mut tr = Tracker::default();
        tr.update(
            t0,
            [
                &sock(1, 1000, 0, u32::MAX - 9, 0),
                &sock(2, 1000, 0, 100, 0),
            ],
        );
        // 1 closed; 2's counter wrapped: 30 segments sent in total.
        let st = tr.update(
            t0 + Duration::from_secs(1),
            [&sock(2, 1000, 0, 100, 0), &sock(1, 1000, 0, 20, 0)],
        );
        assert_eq!(st.window_segments, 30);
        let st = tr.update(t0 + Duration::from_secs(2), [&sock(1, 1000, 0, 20, 0)]);
        assert_eq!(st.window_segments, 30);
    }

    /// Real kernel: a loopback connection must show up with an RTT. (Skipped where
    /// sock_diag is not available, e.g. in restricted sandboxes.)
    #[test]
    fn real_kernel_reports_a_loopback_connection() {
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
        let mut b = [0u8; 1];
        for _ in 0..20 {
            c.write_all(b"ping").unwrap();
            c.read_exact(&mut b).unwrap();
        }
        let socks = match established() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("sock_diag not available here, skipped: {e}");
                return;
            }
        };
        let me = c.local_addr().unwrap();
        let mine = socks
            .iter()
            .find(|s| s.lport == me.port() && s.rport == port)
            .expect("own connection missing in the dump");
        assert_eq!(mine.local, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert!(
            mine.rtt_us.is_some() && mine.segs_out.unwrap_or(0) >= 20,
            "{mine:?}"
        );
        assert!(mine.last_ack_recv_ms.unwrap() < ACTIVE_MS);
        let lo = [IpAddr::from(Ipv4Addr::LOCALHOST)];
        let on: Vec<_> = on_addresses(&socks, &lo).collect();
        let st = Tracker::default().update(Instant::now(), on);
        assert!(st.active >= 1 && st.rtt_ms.is_some());
        drop(c);
        srv.join().unwrap();
    }
}
