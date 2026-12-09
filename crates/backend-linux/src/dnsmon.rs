//! Passive DNS latency: watches the DNS traffic that is on the wire anyway and
//! measures the time from query to response. **Nothing is sent.**
//!
//! A packet socket (`AF_PACKET`, `SOCK_DGRAM`) bound to the interface and a tiny kernel
//! BPF filter (UDP port 53, IPv4 and IPv6) so that only DNS packets are ever copied to
//! user space. Opening a packet socket needs `CAP_NET_RAW`; without it the caller
//! gets `PermissionDenied` and says so (see [`permission_hint`]).
//!
//! What is *not* visible: encrypted DNS (DoH/DoT), DNS over TCP, and queries to a stub
//! resolver on `lo` (systemd-resolved) – on the Wi-Fi interface we see the stub's
//! queries to the upstream server, which is the latency that matters there.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::sockdiag::median;

/// Answers older than this are forgotten.
pub const WINDOW: Duration = Duration::from_secs(60);
/// A query without answer is dropped after this long.
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PENDING: usize = 512;
const MAX_SAMPLES: usize = 2000;

// ───────────────────────── BPF ─────────────────────────

const LD_B_ABS: u16 = 0x30;
const LD_H_ABS: u16 = 0x28;
const LD_H_IND: u16 = 0x48;
const LDX_MSH: u16 = 0xb1; // X = 4 * (P[k] & 0xf)
const RSH_K: u16 = 0x74;
const JEQ_K: u16 = 0x15;
const JSET_K: u16 = 0x45;
const RET_K: u16 = 0x06;

/// Classic BPF, seen from the network header (a `SOCK_DGRAM` packet socket strips the
/// link layer): accepts unfragmented UDP over IPv4, and UDP directly after the fixed IPv6
/// header, with source or destination port 53.
pub fn bpf_program() -> Vec<libc::sock_filter> {
    // (code, jt, jf, k) with jt/jf as absolute instruction numbers, made relative below.
    const NO: usize = usize::MAX;
    let p: [(u16, usize, usize, u32); 21] = [
        /*  0 */ (LD_B_ABS, NO, NO, 0), // A = version/IHL byte
        /*  1 */ (RSH_K, NO, NO, 4), // A = version
        /*  2 */ (JEQ_K, 3, 12, 4), // IPv4?
        /*  3 */ (LD_B_ABS, NO, NO, 9), // protocol
        /*  4 */ (JEQ_K, 5, 20, 17), // UDP?
        /*  5 */ (LD_H_ABS, NO, NO, 6), // flags + fragment offset
        /*  6 */ (JSET_K, 20, 7, 0x1fff), // fragment ⇒ no UDP header guaranteed
        /*  7 */ (LDX_MSH, NO, NO, 0), // X = header length
        /*  8 */ (LD_H_IND, NO, NO, 0), // source port
        /*  9 */ (JEQ_K, 19, 10, 53),
        /* 10 */ (LD_H_IND, NO, NO, 2), // destination port
        /* 11 */ (JEQ_K, 19, 20, 53),
        /* 12 */ (JEQ_K, 13, 20, 6), // IPv6?
        /* 13 */ (LD_B_ABS, NO, NO, 6), // next header
        /* 14 */ (JEQ_K, 15, 20, 17), // UDP (no extension headers)?
        /* 15 */ (LD_H_ABS, NO, NO, 40), // source port
        /* 16 */ (JEQ_K, 19, 17, 53),
        /* 17 */ (LD_H_ABS, NO, NO, 42), // destination port
        /* 18 */ (JEQ_K, 19, 20, 53),
        /* 19 */ (RET_K, NO, NO, 0xffff), // accept
        /* 20 */ (RET_K, NO, NO, 0), // reject
    ];
    p.iter()
        .enumerate()
        .map(|(i, &(code, jt, jf, k))| {
            let rel = |t: usize| if t == NO { 0 } else { (t - i - 1) as u8 };
            libc::sock_filter {
                code,
                jt: rel(jt),
                jf: rel(jf),
                k,
            }
        })
        .collect()
}

// ───────────────────────── Packets ─────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct DnsPacket {
    pub client: IpAddr,
    pub client_port: u16,
    pub server: IpAddr,
    pub txid: u16,
    pub is_response: bool,
}

/// A packet starting at the IP header → DNS query/response, if it is one.
pub fn parse_packet(pkt: &[u8]) -> Option<DnsPacket> {
    let (src, dst, udp) = match pkt.first()? >> 4 {
        4 => {
            let ihl = (pkt[0] & 0xf) as usize * 4;
            if ihl < 20
                || *pkt.get(9)? != 17
                || pkt
                    .get(6..8)
                    .is_none_or(|f| u16::from_be_bytes([f[0], f[1]]) & 0x1fff != 0)
            {
                return None;
            }
            let s = Ipv4Addr::from(<[u8; 4]>::try_from(pkt.get(12..16)?).ok()?);
            let d = Ipv4Addr::from(<[u8; 4]>::try_from(pkt.get(16..20)?).ok()?);
            (IpAddr::V4(s), IpAddr::V4(d), pkt.get(ihl..)?)
        }
        6 => {
            if *pkt.get(6)? != 17 {
                return None;
            }
            let s = Ipv6Addr::from(<[u8; 16]>::try_from(pkt.get(8..24)?).ok()?);
            let d = Ipv6Addr::from(<[u8; 16]>::try_from(pkt.get(24..40)?).ok()?);
            (IpAddr::V6(s), IpAddr::V6(d), pkt.get(40..)?)
        }
        _ => return None,
    };
    if udp.len() < 8 + 12 {
        return None;
    }
    let (sport, dport) = (
        u16::from_be_bytes([udp[0], udp[1]]),
        u16::from_be_bytes([udp[2], udp[3]]),
    );
    let dns = &udp[8..];
    let txid = u16::from_be_bytes([dns[0], dns[1]]);
    let qr = dns[2] & 0x80 != 0;
    match (qr, sport, dport) {
        (false, _, 53) => Some(DnsPacket {
            client: src,
            client_port: sport,
            server: dst,
            txid,
            is_response: false,
        }),
        (true, 53, _) => Some(DnsPacket {
            client: dst,
            client_port: dport,
            server: src,
            txid,
            is_response: true,
        }),
        _ => None,
    }
}

// ───────────────────────── Pairing ─────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct DnsStats {
    /// Median query→response time in the window.
    pub median_ms: Option<f32>,
    pub samples: u32,
}

type Key = (IpAddr, u16, IpAddr, u16);

#[derive(Default)]
pub struct Tracker {
    pending: HashMap<Key, Instant>,
    samples: VecDeque<(Instant, f32)>,
}

impl Tracker {
    /// Hands over one packet seen on the interface at `now`.
    pub fn feed(&mut self, now: Instant, pkt: &[u8]) {
        let Some(p) = parse_packet(pkt) else { return };
        let key = (p.client, p.client_port, p.server, p.txid);
        if !p.is_response {
            // A retransmitted query keeps its first timestamp: that is what the user waited.
            if self.pending.len() >= MAX_PENDING {
                self.pending
                    .retain(|_, t| now.duration_since(*t) < QUERY_TIMEOUT);
                if self.pending.len() >= MAX_PENDING {
                    self.pending.clear();
                }
            }
            match self.pending.get(&key) {
                Some(t) if now.duration_since(*t) < QUERY_TIMEOUT => {}
                _ => {
                    self.pending.insert(key, now);
                }
            }
        } else if let Some(t0) = self.pending.remove(&key) {
            let waited = now.saturating_duration_since(t0);
            // An answer after the timeout belongs to some other, long forgotten query.
            if waited < QUERY_TIMEOUT {
                if self.samples.len() >= MAX_SAMPLES {
                    self.samples.pop_front();
                }
                self.samples.push_back((now, waited.as_secs_f32() * 1000.0));
            }
        }
    }

    pub fn stats(&mut self, now: Instant) -> DnsStats {
        while self
            .samples
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > WINDOW)
        {
            self.samples.pop_front();
        }
        let mut v: Vec<f32> = self.samples.iter().map(|(_, ms)| *ms).collect();
        DnsStats {
            median_ms: median(&mut v),
            samples: v.len() as u32,
        }
    }
}

// ───────────────────────── Packet socket ─────────────────────────

fn cvt(r: libc::c_int) -> io::Result<libc::c_int> {
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

/// Packet socket with the filter attached but **not bound yet** (protocol 0: it receives
/// nothing, so the filter is in place before the first packet). Creating the socket is the
/// only step that needs `CAP_NET_RAW`; attaching a filter and binding do not.
fn open_unbound() -> io::Result<OwnedFd> {
    // SAFETY: plain syscalls with valid arguments; the fd is owned (RAII) right away.
    let fd = unsafe {
        let raw = cvt(libc::socket(
            libc::AF_PACKET,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
            0,
        ))?;
        OwnedFd::from_raw_fd(raw)
    };
    let prog = bpf_program();
    let fprog = libc::sock_fprog {
        len: prog.len() as u16,
        filter: prog.as_ptr() as *mut libc::sock_filter,
    };
    // SAFETY: `fprog` points to `prog`, which outlives the call; the kernel copies the program.
    cvt(unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_ATTACH_FILTER,
            &fprog as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::sock_fprog>() as libc::socklen_t,
        )
    })?;
    // Short timeout: the capture thread notices "stop" quickly and hands the socket back.
    let tv = libc::timeval {
        tv_sec: 0,
        tv_usec: 200_000,
    };
    // SAFETY: valid pointer/length of a timeval.
    cvt(unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            &tv as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        )
    })?;
    Ok(fd)
}

/// (Re)binds the socket to an interface: from now on it sees that interface's DNS traffic.
fn bind_to(fd: &OwnedFd, ifindex: u32) -> io::Result<()> {
    // SAFETY: sockaddr_ll is plain data; all-zero is a valid starting value.
    let mut sll: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
    sll.sll_family = libc::AF_PACKET as u16;
    sll.sll_protocol = (libc::ETH_P_ALL as u16).to_be();
    sll.sll_ifindex = ifindex as i32;
    // SAFETY: `sll` is valid for the given length.
    cvt(unsafe {
        libc::bind(
            fd.as_raw_fd(),
            &sll as *const _ as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_ll>() as libc::socklen_t,
        )
    })?;
    Ok(())
}

// ── The socket opened at program start ──
//
// With a file capability the program starts with `CAP_NET_RAW`, opens the socket **once**,
// and drops the capability (see `caps`). That one socket is then lent to one `Monitor` at a
// time; a new `Monitor` (other adapter) rebinds it. Without an early socket (no capability at
// start, or `early_open` never called) every `Monitor` opens its own.

enum Early {
    Unused,
    Held(OwnedFd),
    /// Lent to a running monitor; comes back when its thread ends.
    Taken,
    /// Opening at start failed (kind and text are reported to the person).
    Failed(io::ErrorKind, String),
}

/// The place where the early socket waits between two monitors.
struct Slot {
    st: Mutex<Early>,
    back: Condvar,
}

static EARLY: Slot = Slot::new();

impl Slot {
    const fn new() -> Self {
        Self {
            st: Mutex::new(Early::Unused),
            back: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Early> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Opens the socket with `open` and keeps it. Idempotent.
    fn open_with(&self, open: impl FnOnce() -> io::Result<OwnedFd>) -> io::Result<()> {
        let mut g = self.lock();
        match &*g {
            Early::Unused => match open() {
                Ok(fd) => {
                    *g = Early::Held(fd);
                    Ok(())
                }
                Err(e) => {
                    *g = Early::Failed(e.kind(), e.to_string());
                    Err(e)
                }
            },
            Early::Failed(kind, msg) => Err(io::Error::new(*kind, msg.clone())),
            Early::Held(_) | Early::Taken => Ok(()),
        }
    }

    /// A socket for a new monitor; `true` if it is the early one (to be handed back).
    fn acquire(
        &self,
        wait: Duration,
        open: impl FnOnce() -> io::Result<OwnedFd>,
    ) -> io::Result<(OwnedFd, bool)> {
        let deadline = Instant::now() + wait;
        let mut g = self.lock();
        loop {
            match &*g {
                Early::Unused => {
                    drop(g);
                    return open().map(|fd| (fd, false));
                }
                Early::Failed(kind, msg) => return Err(io::Error::new(*kind, msg.clone())),
                Early::Held(_) => {
                    if let Early::Held(fd) = std::mem::replace(&mut *g, Early::Taken) {
                        return Ok((fd, true));
                    }
                }
                Early::Taken => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "the DNS listener is still in use",
                        ));
                    }
                    g = self
                        .back
                        .wait_timeout(g, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
            }
        }
    }

    fn give_back(&self, fd: OwnedFd) {
        *self.lock() = Early::Held(fd);
        self.back.notify_all();
    }
}

/// Opens the DNS socket now and keeps it for later. Call it at program start, **before**
/// dropping `CAP_NET_RAW`. Idempotent; the error says why the listener cannot work.
pub fn early_open() -> io::Result<()> {
    EARLY.open_with(open_unbound)
}

/// Watches DNS on one interface in a background thread until dropped.
pub struct Monitor {
    shared: Arc<Mutex<Tracker>>,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
}

impl Monitor {
    /// `PermissionDenied` without `CAP_NET_RAW` (at start, or now if no early socket exists).
    pub fn start(ifindex: u32) -> io::Result<Self> {
        let (fd, is_early) = EARLY.acquire(Duration::from_secs(2), open_unbound)?;
        Self::start_with(fd, is_early.then_some(&EARLY), ifindex)
    }

    /// `home`: where the socket goes back when the monitor ends (`None` = just close it).
    fn start_with(fd: OwnedFd, home: Option<&'static Slot>, ifindex: u32) -> io::Result<Self> {
        if let Err(e) = bind_to(&fd, ifindex) {
            if let Some(h) = home {
                h.give_back(fd);
            }
            return Err(e);
        }
        let shared = Arc::new(Mutex::new(Tracker::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let (sh, st, al) = (shared.clone(), stop.clone(), alive.clone());
        let spawned = std::thread::Builder::new()
            .name("dns-monitor".into())
            .spawn(move || {
                let mut buf = [0u8; 600]; // headers + start of the DNS message are enough
                while !st.load(Ordering::Relaxed) {
                    // SAFETY: `buf` is valid for `buf.len()` bytes.
                    let n = unsafe {
                        libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0)
                    };
                    if n > 0 {
                        let now = Instant::now();
                        sh.lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .feed(now, &buf[..n as usize]);
                    } else if n < 0 {
                        let e = io::Error::last_os_error();
                        if !matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock
                                | io::ErrorKind::TimedOut
                                | io::ErrorKind::Interrupted
                        ) {
                            break; // e.g. the interface is gone: the owner starts a new monitor
                        }
                    }
                }
                al.store(false, Ordering::Relaxed);
                if let Some(h) = home {
                    h.give_back(fd);
                }
            });
        if let Err(e) = spawned {
            // The closure (and with it the socket) is gone; an early socket cannot be recovered.
            if let Some(h) = home {
                *h.lock() = Early::Failed(e.kind(), format!("could not start the DNS thread: {e}"));
            }
            return Err(e);
        }
        Ok(Self {
            shared,
            stop,
            alive,
        })
    }

    pub fn stats(&self) -> DnsStats {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stats(Instant::now())
    }

    /// `false` once the capture thread has ended (error).
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Tooltip text for "cannot listen": what is missing and how to grant it.
pub fn permission_hint() -> String {
    let exe = std::env::current_exe()
        .ok()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<path of wifi-wabbit>".into());
    format!(
        "Passive DNS measurement needs the capability CAP_NET_RAW (to listen for DNS packets; nothing is sent). \
         Grant it once with: sudo setcap cap_net_raw+ep {exe} – it is lost whenever the file is replaced (e.g. by a rebuild)."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── packet builders ──

    fn dns(txid: u16, response: bool) -> Vec<u8> {
        let mut d = txid.to_be_bytes().to_vec();
        d.extend_from_slice(&[
            if response { 0x81 } else { 0x01 },
            0x80,
            0,
            1,
            0,
            0,
            0,
            0,
            0,
            0,
        ]);
        d.extend_from_slice(b"\x07example\x03com\x00\x00\x01\x00\x01");
        d
    }

    fn udp(sport: u16, dport: u16, payload: &[u8]) -> Vec<u8> {
        let mut u = sport.to_be_bytes().to_vec();
        u.extend_from_slice(&dport.to_be_bytes());
        u.extend_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
        u.extend_from_slice(&[0, 0]);
        u.extend_from_slice(payload);
        u
    }

    /// IPv4 packet; `opts` adds 4 bytes of IP options (IHL 6), `frag` is the fragment-offset field.
    fn ip4(src: [u8; 4], dst: [u8; 4], proto: u8, opts: bool, frag: u16, body: &[u8]) -> Vec<u8> {
        let ihl = if opts { 6 } else { 5 };
        let mut p = vec![0x40 | ihl, 0];
        p.extend_from_slice(&((ihl as usize * 4 + body.len()) as u16).to_be_bytes());
        p.extend_from_slice(&[0, 1]);
        p.extend_from_slice(&frag.to_be_bytes());
        p.extend_from_slice(&[64, proto, 0, 0]);
        p.extend_from_slice(&src);
        p.extend_from_slice(&dst);
        if opts {
            p.extend_from_slice(&[1, 1, 1, 0]);
        }
        p.extend_from_slice(body);
        p
    }

    fn ip6(src: &str, dst: &str, next: u8, body: &[u8]) -> Vec<u8> {
        let mut p = vec![0x60, 0, 0, 0];
        p.extend_from_slice(&(body.len() as u16).to_be_bytes());
        p.extend_from_slice(&[next, 64]);
        p.extend_from_slice(&src.parse::<Ipv6Addr>().unwrap().octets());
        p.extend_from_slice(&dst.parse::<Ipv6Addr>().unwrap().octets());
        p.extend_from_slice(body);
        p
    }

    const CLIENT: [u8; 4] = [192, 168, 1, 5];
    const SERVER: [u8; 4] = [192, 168, 1, 1];

    fn query4(txid: u16, sport: u16) -> Vec<u8> {
        ip4(
            CLIENT,
            SERVER,
            17,
            false,
            0,
            &udp(sport, 53, &dns(txid, false)),
        )
    }
    fn response4(txid: u16, sport: u16) -> Vec<u8> {
        ip4(
            SERVER,
            CLIENT,
            17,
            false,
            0,
            &udp(53, sport, &dns(txid, true)),
        )
    }

    // ── a minimal classic-BPF interpreter: checks the real program without privileges ──

    fn bpf_run(prog: &[libc::sock_filter], pkt: &[u8]) -> u32 {
        let (mut a, mut x, mut pc) = (0u32, 0u32, 0usize);
        let byte = |o: usize| pkt.get(o).map(|b| *b as u32);
        let half = |o: usize| Some(u16::from_be_bytes([*pkt.get(o)?, *pkt.get(o + 1)?]) as u32);
        loop {
            let i = &prog[pc];
            pc += 1;
            match i.code {
                LD_B_ABS => {
                    a = match byte(i.k as usize) {
                        Some(v) => v,
                        None => return 0,
                    }
                }
                LD_H_ABS => {
                    a = match half(i.k as usize) {
                        Some(v) => v,
                        None => return 0,
                    }
                }
                LD_H_IND => {
                    a = match half((x + i.k) as usize) {
                        Some(v) => v,
                        None => return 0,
                    }
                }
                LDX_MSH => {
                    x = match byte(i.k as usize) {
                        Some(v) => (v & 0xf) * 4,
                        None => return 0,
                    }
                }
                RSH_K => a >>= i.k,
                JEQ_K => pc += if a == i.k { i.jt } else { i.jf } as usize,
                JSET_K => pc += if a & i.k != 0 { i.jt } else { i.jf } as usize,
                RET_K => return i.k,
                c => panic!("opcode {c:#x} not covered by the test interpreter"),
            }
        }
    }

    #[test]
    fn filter_accepts_dns_over_udp_v4_and_v6() {
        let f = bpf_program();
        assert_eq!(f.len(), 21);
        assert_ne!(bpf_run(&f, &query4(1, 40000)), 0);
        assert_ne!(bpf_run(&f, &response4(1, 40000)), 0);
        // IP options move the UDP header: the program must use the real header length.
        assert_ne!(
            bpf_run(
                &f,
                &ip4(CLIENT, SERVER, 17, true, 0, &udp(40000, 53, &dns(1, false)))
            ),
            0
        );
        assert_ne!(
            bpf_run(
                &f,
                &ip4(SERVER, CLIENT, 17, true, 0, &udp(53, 40000, &dns(1, true)))
            ),
            0
        );
        assert_ne!(
            bpf_run(
                &f,
                &ip6("fe80::5", "fe80::1", 17, &udp(40000, 53, &dns(1, false)))
            ),
            0
        );
        assert_ne!(
            bpf_run(
                &f,
                &ip6("fe80::1", "fe80::5", 17, &udp(53, 40000, &dns(1, true)))
            ),
            0
        );
    }

    #[test]
    fn filter_rejects_everything_else() {
        let f = bpf_program();
        let d = dns(1, false);
        // other port, TCP, ICMP, fragment (offset ≠ 0), IPv6 with another next header, garbage, empty
        assert_eq!(
            bpf_run(
                &f,
                &ip4(CLIENT, SERVER, 17, false, 0, &udp(40000, 5353, &d))
            ),
            0
        );
        assert_eq!(
            bpf_run(&f, &ip4(CLIENT, SERVER, 6, false, 0, &udp(40000, 53, &d))),
            0
        );
        assert_eq!(
            bpf_run(&f, &ip4(CLIENT, SERVER, 1, false, 0, &[8, 0, 0, 0])),
            0
        );
        assert_eq!(
            bpf_run(
                &f,
                &ip4(CLIENT, SERVER, 17, false, 185, &udp(40000, 53, &d))
            ),
            0
        );
        assert_eq!(
            bpf_run(&f, &ip6("fe80::5", "fe80::1", 6, &udp(40000, 53, &d))),
            0
        );
        assert_eq!(
            bpf_run(&f, &ip6("fe80::5", "fe80::1", 0, &udp(40000, 53, &d))),
            0
        ); // hop-by-hop header first
        assert_eq!(bpf_run(&f, &[0x10, 2, 3]), 0);
        assert_eq!(bpf_run(&f, &[]), 0);
        // Unfragmented, but the first fragment (offset 0, MF set) still carries the UDP header: accepted.
        assert_ne!(
            bpf_run(
                &f,
                &ip4(CLIENT, SERVER, 17, false, 0x2000, &udp(40000, 53, &d))
            ),
            0
        );
    }

    #[test]
    fn parses_queries_and_responses_from_both_directions() {
        let q = parse_packet(&query4(0xbeef, 40000)).unwrap();
        assert_eq!(
            (q.client, q.client_port, q.server, q.txid, q.is_response),
            (
                Ipv4Addr::from(CLIENT).into(),
                40000,
                Ipv4Addr::from(SERVER).into(),
                0xbeef,
                false
            )
        );
        let r = parse_packet(&response4(0xbeef, 40000)).unwrap();
        assert_eq!(
            (r.client, r.client_port, r.server, r.txid, r.is_response),
            (q.client, 40000, q.server, 0xbeef, true)
        );
        let q6 = parse_packet(&ip6(
            "fe80::5",
            "fe80::1",
            17,
            &udp(41000, 53, &dns(7, false)),
        ))
        .unwrap();
        assert_eq!(
            (q6.client, q6.txid),
            ("fe80::5".parse::<Ipv6Addr>().unwrap().into(), 7)
        );
        // not DNS: wrong ports/direction, too short, fragment
        assert_eq!(
            parse_packet(&ip4(
                CLIENT,
                SERVER,
                17,
                false,
                0,
                &udp(40000, 5353, &dns(1, false))
            )),
            None
        );
        assert_eq!(
            parse_packet(&ip4(
                SERVER,
                CLIENT,
                17,
                false,
                0,
                &udp(53, 40000, &dns(1, false))
            )),
            None
        ); // "response" without QR bit
        assert_eq!(
            parse_packet(&ip4(
                CLIENT,
                SERVER,
                17,
                false,
                0,
                &udp(40000, 53, &[1, 2, 3])
            )),
            None
        );
        assert_eq!(
            parse_packet(&ip4(
                CLIENT,
                SERVER,
                17,
                false,
                185,
                &udp(40000, 53, &dns(1, false))
            )),
            None
        );
        assert_eq!(parse_packet(&[]), None);
    }

    #[test]
    fn pairs_query_and_response_into_a_latency() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.feed(t0, &query4(1, 40000));
        t.feed(t0 + Duration::from_millis(12), &response4(1, 40000));
        t.feed(t0 + Duration::from_millis(100), &query4(2, 40001));
        t.feed(t0 + Duration::from_millis(130), &response4(2, 40001));
        t.feed(t0 + Duration::from_millis(200), &query4(3, 40002));
        t.feed(t0 + Duration::from_millis(290), &response4(3, 40002));
        let s = t.stats(t0 + Duration::from_secs(1));
        assert_eq!(s.samples, 3);
        assert!((s.median_ms.unwrap() - 30.0).abs() < 0.5, "{s:?}");
    }

    #[test]
    fn unmatched_duplicate_and_wrong_peer_packets_do_not_distort_the_value() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        // response without query, response with another txid / port
        t.feed(t0, &response4(9, 40000));
        t.feed(t0, &query4(1, 40000));
        t.feed(t0 + Duration::from_millis(5), &response4(2, 40000));
        t.feed(t0 + Duration::from_millis(5), &response4(1, 40001));
        assert_eq!(t.stats(t0 + Duration::from_secs(1)).samples, 0);
        // a retransmitted query keeps the first timestamp (that is what the user waited);
        // the second copy of the response finds nothing to pair with
        let t1 = t0 + Duration::from_millis(1000);
        t.feed(t1, &query4(5, 40000));
        t.feed(t1 + Duration::from_millis(500), &query4(5, 40000));
        t.feed(t1 + Duration::from_millis(540), &response4(5, 40000));
        t.feed(t1 + Duration::from_millis(541), &response4(5, 40000));
        let s = t.stats(t0 + Duration::from_secs(3));
        assert_eq!(s.samples, 1);
        assert!((s.median_ms.unwrap() - 540.0).abs() < 0.5, "{s:?}");
    }

    #[test]
    fn an_answer_after_the_query_timeout_is_not_a_latency() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.feed(t0, &query4(1, 40000));
        t.feed(t0 + Duration::from_secs(8), &response4(1, 40000));
        assert_eq!(t.stats(t0 + Duration::from_secs(9)).samples, 0);
        // …and the same txid can be used again later (fresh query replaces the stale one)
        t.feed(t0 + Duration::from_secs(10), &query4(1, 40000));
        t.feed(
            t0 + Duration::from_secs(10) + Duration::from_millis(25),
            &response4(1, 40000),
        );
        let s = t.stats(t0 + Duration::from_secs(11));
        assert_eq!(s.samples, 1);
        assert!((s.median_ms.unwrap() - 25.0).abs() < 0.5, "{s:?}");
    }

    #[test]
    fn answers_age_out_of_the_window() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.feed(t0, &query4(1, 40000));
        t.feed(t0 + Duration::from_millis(20), &response4(1, 40000));
        assert_eq!(t.stats(t0 + Duration::from_secs(30)).samples, 1);
        let s = t.stats(t0 + Duration::from_secs(90));
        assert_eq!((s.samples, s.median_ms), (0, None));
    }

    #[test]
    fn unanswered_queries_cannot_grow_without_bound() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        for i in 0..5000u32 {
            t.feed(
                t0 + Duration::from_millis(i as u64),
                &query4(i as u16, 20000 + (i / 100) as u16),
            );
        }
        assert!(t.pending.len() <= MAX_PENDING);
    }

    #[test]
    fn permission_hint_names_capability_and_command() {
        let h = permission_hint();
        assert!(
            h.contains("CAP_NET_RAW") && h.contains("setcap cap_net_raw+ep /"),
            "{h}"
        );
    }

    // ── real kernel on `lo` ──

    /// Only one test at a time may own 127.0.0.1:53.
    static PORT_53: Mutex<()> = Mutex::new(());

    /// Runs three DNS exchanges (server answers after 40 ms) while a monitor created by `make`
    /// (on its own thread, so that capability changes stay local to it) listens on `lo`.
    /// `None` = cannot run here (no port 53 / no packet socket) – the caller skips.
    fn exchange_on_loopback(
        make: impl FnOnce(u32) -> io::Result<Monitor> + Send + 'static,
    ) -> Option<(DnsStats, bool)> {
        use std::net::UdpSocket;
        let _port = PORT_53.lock().unwrap_or_else(|e| e.into_inner());
        let server = match UdpSocket::bind("127.0.0.1:53") {
            Ok(s) => s,
            Err(e) => {
                eprintln!("port 53 not available here, skipped: {e}");
                return None;
            }
        };
        let ifindex = crate::sysnet::ifindex("lo").unwrap_or(1);
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let mon = make(ifindex)?;
            let _ = done_tx.send(()); // listening
            let _ = go_rx.recv(); // exchanges finished
            std::thread::sleep(Duration::from_millis(100)); // the capture thread may lag slightly
            Ok::<_, io::Error>((mon.stats(), mon.is_alive()))
        });
        if done_rx.recv_timeout(Duration::from_secs(5)).is_err() {
            let e = worker
                .join()
                .unwrap()
                .expect_err("monitor started but never reported");
            eprintln!("packet socket not available here, skipped: {e}");
            return None;
        }
        let srv = std::thread::spawn(move || {
            server
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut b = [0u8; 512];
            for _ in 0..3 {
                let Ok((n, from)) = server.recv_from(&mut b) else {
                    return;
                };
                std::thread::sleep(Duration::from_millis(40));
                let mut r = b[..n].to_vec();
                r[2] |= 0x80; // QR
                let _ = server.send_to(&r, from);
            }
        });
        let c = UdpSocket::bind("127.0.0.1:0").unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        for txid in [0x1111u16, 0x2222, 0x3333] {
            c.send_to(&dns(txid, false), "127.0.0.1:53").unwrap();
            let mut b = [0u8; 512];
            c.recv_from(&mut b).unwrap();
        }
        srv.join().unwrap();
        let _ = go_tx.send(());
        worker.join().unwrap().ok()
    }

    fn assert_forty_ms(r: Option<(DnsStats, bool)>) {
        let Some((s, alive)) = r else { return };
        assert!(alive);
        assert!(s.samples >= 3, "{s:?}");
        let ms = s.median_ms.unwrap();
        assert!((38.0..120.0).contains(&ms), "{s:?}");
    }

    /// Real kernel on `lo`: a DNS exchange with a 40 ms server must come out as ≈ 40 ms.
    #[test]
    fn real_kernel_measures_a_delayed_answer_on_loopback() {
        assert_forty_ms(exchange_on_loopback(|i| {
            Monitor::start_with(open_unbound()?, None, i)
        }));
    }

    /// The point of opening early: after `CAP_NET_RAW` is gone, the socket opened before
    /// still binds and captures – while opening a new one is refused.
    #[test]
    fn socket_opened_before_dropping_the_capability_keeps_working() {
        assert_forty_ms(exchange_on_loopback(|i| {
            let fd = open_unbound()?;
            crate::caps::drop_cap(crate::caps::CAP_NET_RAW)?;
            assert_eq!(
                open_unbound().unwrap_err().kind(),
                io::ErrorKind::PermissionDenied,
                "capability should be gone"
            );
            Monitor::start_with(fd, None, i)
        }));
    }

    // ── the slot that lends the early socket ──

    fn some_fd() -> OwnedFd {
        // any fd will do for the bookkeeping tests
        OwnedFd::from(std::fs::File::open("/dev/null").unwrap())
    }

    #[test]
    fn slot_lends_one_socket_and_takes_it_back() {
        let slot: &'static Slot = Box::leak(Box::new(Slot::new()));
        slot.open_with(|| Ok(some_fd())).unwrap();
        slot.open_with(|| panic!("opened twice")).unwrap(); // idempotent
        let (fd, early) = slot
            .acquire(Duration::from_millis(50), || {
                panic!("must use the early socket")
            })
            .unwrap();
        assert!(early);
        // second monitor while the first one runs: waits, then reports "in use"
        let t0 = Instant::now();
        let busy = slot
            .acquire(Duration::from_millis(100), || panic!("no"))
            .unwrap_err();
        assert_eq!(busy.kind(), io::ErrorKind::WouldBlock);
        assert!(t0.elapsed() >= Duration::from_millis(90));
        // …but it gets the socket as soon as the first one gives it back
        let back = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            slot.give_back(fd);
        });
        let (_fd, early) = slot
            .acquire(Duration::from_secs(2), || panic!("no"))
            .unwrap();
        assert!(early);
        back.join().unwrap();
    }

    #[test]
    fn slot_without_early_socket_opens_one_per_monitor_and_remembers_a_refusal() {
        let slot = Slot::new();
        let (_a, early_a) = slot.acquire(Duration::ZERO, || Ok(some_fd())).unwrap();
        let (_b, early_b) = slot.acquire(Duration::ZERO, || Ok(some_fd())).unwrap();
        assert!(!early_a && !early_b);
        // Refused at start (no capability): stays refused, nobody retries blindly.
        let refused = Slot::new();
        let e = refused
            .open_with(|| Err(io::Error::from(io::ErrorKind::PermissionDenied)))
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            refused
                .acquire(Duration::ZERO, || panic!("no retry"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            refused.open_with(|| panic!("no retry")).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}
