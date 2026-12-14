//! The active DNS check: how fast does the resolver of *this network* answer a name it has
//! cached, and how fast one it cannot have?
//!
//! Why: real traffic is mostly popular names the router or company resolver has cached –
//! 3–5 ms says how far the resolver is, not how long a lookup takes when it has to ask the
//! internet. So the check asks for a name nobody has cached, and for one just asked.
//!
//! Per DNS server of the adapter (queried directly over UDP, **bound to the adapter**):
//!
//! 1. **uncached** – `wabbit-<random>.<domain>`: a name that cannot be in any cache. The
//!    resolver has to recurse; the answer is `NXDOMAIN`, which is just as good for timing.
//! 2. a warm-up query for `<domain>` (may or may not be a miss; not reported), then
//! 3. **cached** – `<domain>` again: a positive answer every resolver has just cached.
//!
//! The difference is the time the resolver needs upstream. The domain is configurable; it must
//! have an `A` record at its apex, no wildcard, and an **unsigned** zone with fast name
//! servers (in a signed zone a validating resolver may synthesise the `NXDOMAIN` from cached
//! `NSEC` records – "aggressive negative caching" – and the miss would look like a hit).
//!
//! The protocol part lives here; a backend only supplies a [`Binder`] that opens the UDP socket
//! *bound to the selected adapter* and connected to the server.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

pub const DNS_PORT: u16 = 53;
/// Per query. No retry: a lost packet is a result, not something to hide.
pub const TIMEOUT: Duration = Duration::from_secs(2);
/// Large, stable, **unsigned** zone with fast anycast name servers and no wildcard.
pub const DEFAULT_DOMAIN: &str = "google.com";
/// More servers than this are listed but not measured.
pub const MAX_SERVERS: usize = 3;

/// Opens a UDP socket to the server, bound to the adapter under test.
pub type Binder<'a> = &'a (dyn Fn(SocketAddr) -> io::Result<UdpSocket> + Sync);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rcode {
    NoError,
    FormErr,
    ServFail,
    NxDomain,
    NotImp,
    Refused,
    Other(u8),
}

impl Rcode {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Rcode::NoError,
            1 => Rcode::FormErr,
            2 => Rcode::ServFail,
            3 => Rcode::NxDomain,
            4 => Rcode::NotImp,
            5 => Rcode::Refused,
            n => Rcode::Other(n),
        }
    }

    pub fn label(self) -> String {
        match self {
            Rcode::NoError => "NOERROR".into(),
            Rcode::FormErr => "FORMERR".into(),
            Rcode::ServFail => "SERVFAIL".into(),
            Rcode::NxDomain => "NXDOMAIN".into(),
            Rcode::NotImp => "NOTIMP".into(),
            Rcode::Refused => "REFUSED".into(),
            Rcode::Other(n) => format!("rcode {n}"),
        }
    }

    /// An answer that says something about lookup time (the resolver did its job).
    pub fn is_usable(self) -> bool {
        matches!(self, Rcode::NoError | Rcode::NxDomain)
    }
}

/// What came back for one query.
#[derive(Clone, Debug, PartialEq)]
pub enum DnsReply {
    Answer {
        rtt_ms: f32,
        rcode: Rcode,
        /// Number of answer records (`ANCOUNT`).
        answers: u16,
    },
    Timeout,
    /// Could not even ask (no route through the adapter, refused, …).
    Failed(String),
    /// The query was not part of this round (the series after a connect asks only the
    /// uncached name). Not a failure, and no number: an empty cell in the CSV.
    NotAsked,
}

impl DnsReply {
    /// Time in ms, only for an answer that says something about lookup time.
    pub fn rtt_ms(&self) -> Option<f32> {
        match self {
            DnsReply::Answer { rtt_ms, rcode, .. } if rcode.is_usable() => Some(*rtt_ms),
            _ => None,
        }
    }

    /// For the screen: "3.2 ms", "SERVFAIL", "timeout", "error: …".
    pub fn short(&self) -> String {
        match self {
            DnsReply::Answer { rtt_ms, rcode, .. } if rcode.is_usable() => {
                format!("{rtt_ms:.1} ms")
            }
            DnsReply::Answer { rcode, .. } => rcode.label(),
            DnsReply::Timeout => "timeout".into(),
            DnsReply::Failed(e) => format!("error: {e}"),
            DnsReply::NotAsked => "not asked".into(),
        }
    }

    /// For the CSV: the response code, `timeout` or `error`; empty if the query was not asked.
    pub fn code(&self) -> String {
        match self {
            DnsReply::Answer { rcode, .. } => rcode.label(),
            DnsReply::Timeout => "timeout".into(),
            DnsReply::Failed(_) => "error".into(),
            DnsReply::NotAsked => String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ServerCheck {
    pub server: IpAddr,
    pub cached: DnsReply,
    pub uncached: DnsReply,
}

impl ServerCheck {
    /// What the resolver needed on top of a cached answer.
    pub fn recursion_ms(&self) -> Option<f32> {
        Some((self.uncached.rtt_ms()? - self.cached.rtt_ms()?).max(0.0))
    }

    /// Every query that was asked got a usable answer and there is no reason to doubt the numbers.
    pub fn succeeded(&self) -> bool {
        let cached_ok = matches!(self.cached, DnsReply::NotAsked) || self.cached.rtt_ms().is_some();
        cached_ok && self.uncached.rtt_ms().is_some() && self.note().is_none()
    }

    /// The intended answer of the series after a connect: the uncached name got a usable
    /// reply (`NXDOMAIN`, or `NOERROR` from a resolver that rewrites). `SERVFAIL`, `REFUSED`,
    /// a timeout or a local error do not count.
    pub fn answered(&self) -> bool {
        self.uncached.rtt_ms().is_some()
    }

    /// A reason not to trust the numbers, if there is one – the uncached answer is looked at
    /// first, then the cached one (asked in a manual check only). One reason is given.
    pub fn note(&self) -> Option<&'static str> {
        let uncached = match &self.uncached {
            // The name cannot exist, yet the resolver found an address for it.
            DnsReply::Answer {
                rcode: Rcode::NoError,
                answers,
                ..
            } if *answers > 0 => Some(
                "answers a name that cannot exist (NXDOMAIN rewriting by the resolver, or a wildcard in the zone)",
            ),
            DnsReply::Answer { rcode, .. } if !rcode.is_usable() => {
                Some("the resolver refused or failed the lookup")
            }
            _ => None,
        };
        uncached.or(match &self.cached {
            // The check domain exists and has an address; a resolver that denies or empties it –
            // a typo in the domain, a filter, a split-horizon or captive resolver, a broken
            // forwarder – makes the "cached" time no cache hit of an address.
            DnsReply::Answer {
                rcode: Rcode::NxDomain,
                ..
            } => Some(
                "the check domain itself is not found (NXDOMAIN): a typo in the domain, a filter or a broken resolver; the cached time is no cache hit of an address",
            ),
            DnsReply::Answer {
                rcode: Rcode::NoError,
                answers: 0,
                ..
            } => Some(
                "the check domain has no address at this server (empty answer): the cached time is no cache hit of an address",
            ),
            _ => None,
        })
    }

    /// For the CSV column `note`: [`note`](Self::note) plus the reason of every query that could
    /// not even be sent – its `error` code alone says nothing about what went wrong.
    pub fn csv_note(&self) -> String {
        let mut parts: Vec<String> = self.note().map(String::from).into_iter().collect();
        let one_line = |e: &str| e.replace(['\r', '\n'], " ");
        match (&self.cached, &self.uncached) {
            // A local failure ends the check after one query and is reported for both.
            (DnsReply::Failed(c), DnsReply::Failed(u)) if c == u => {
                parts.push(format!("queries failed: {}", one_line(u)));
            }
            (cached, uncached) => {
                if let DnsReply::Failed(e) = cached {
                    parts.push(format!("cached query failed: {}", one_line(e)));
                }
                if let DnsReply::Failed(e) = uncached {
                    parts.push(format!("uncached query failed: {}", one_line(e)));
                }
            }
        }
        parts.join("; ")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DnsCheck {
    pub domain: String,
    pub servers: Vec<ServerCheck>,
    /// Servers that were not measured, with the reason.
    pub skipped: Vec<(IpAddr, &'static str)>,
    /// Why there is nothing to show at all.
    pub note: Option<String>,
}

impl DnsCheck {
    pub fn nothing(domain: &str, note: impl Into<String>) -> Self {
        DnsCheck {
            domain: domain.into(),
            servers: Vec::new(),
            skipped: Vec::new(),
            note: Some(note.into()),
        }
    }

    /// One line for the log.
    pub fn summary(&self) -> String {
        if self.servers.is_empty() {
            return self
                .note
                .clone()
                .unwrap_or_else(|| "no server measured".into());
        }
        self.servers
            .iter()
            .map(|s| match s.cached {
                DnsReply::NotAsked => format!("{}: uncached {}", s.server, s.uncached.short()),
                _ => format!(
                    "{}: cached {}, uncached {}",
                    s.server,
                    s.cached.short(),
                    s.uncached.short()
                ),
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

// ───────────────────────── Wire format (pure) ─────────────────────────

/// A domain we are willing to put on the wire: 1–63 characters per label from `[A-Za-z0-9-]`,
/// no leading or trailing hyphen, at most 200 characters (room for the random label).
/// Returns it without a trailing dot.
pub fn valid_domain(d: &str) -> Option<&str> {
    let d = d.trim().trim_end_matches('.');
    if d.is_empty() || d.len() > 200 {
        return None;
    }
    let ok = d.split('.').all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    ok.then_some(d)
}

/// A query for the `A` record of `name`, recursion desired, no EDNS.
pub fn build_query(id: u16, name: &str) -> Option<Vec<u8>> {
    let name = valid_domain(name)?;
    let mut q = Vec::with_capacity(18 + name.len());
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&0x0100u16.to_be_bytes()); // RD
    q.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    q.extend_from_slice(&[0; 6]); // AN, NS, AR
    for label in name.split('.') {
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&1u16.to_be_bytes()); // QTYPE A
    q.extend_from_slice(&1u16.to_be_bytes()); // QCLASS IN
    Some(q)
}

/// `(response code, answer count)` of a reply to the query with `id`; `None` if it is not
/// one (too short, a query, another id) – the caller keeps waiting.
pub fn parse_reply(buf: &[u8], id: u16) -> Option<(Rcode, u16)> {
    if buf.len() < 12 || u16::from_be_bytes([buf[0], buf[1]]) != id {
        return None;
    }
    if buf[2] & 0x80 == 0 {
        return None; // QR = 0: a query, not a response
    }
    Some((
        Rcode::from_u8(buf[3] & 0x0f),
        u16::from_be_bytes([buf[6], buf[7]]),
    ))
}

fn random_u64() -> u64 {
    let mut h = RandomState::new().build_hasher();
    h.write_u64(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64),
    );
    h.finish()
}

/// A name no cache can hold, under `domain`.
pub fn unique_name(domain: &str) -> String {
    format!("wabbit-{:012x}.{domain}", random_u64() & 0xffff_ffff_ffff)
}

// ───────────────────────── Measurement ─────────────────────────

fn ms(t: Instant) -> f32 {
    t.elapsed().as_secs_f32() * 1000.0
}

/// One query: new socket (new source port), send, wait for the matching reply.
fn query(binder: Binder<'_>, server: SocketAddr, name: &str, timeout: Duration) -> DnsReply {
    let id = random_u64() as u16;
    let Some(packet) = build_query(id, name) else {
        return DnsReply::Failed("invalid domain name".into());
    };
    let sock = match binder(server) {
        Ok(s) => s,
        Err(e) => return DnsReply::Failed(e.to_string()),
    };
    let t0 = Instant::now();
    if let Err(e) = sock.send(&packet) {
        return DnsReply::Failed(e.to_string());
    }
    let mut buf = [0u8; 1500];
    loop {
        let Some(left) = timeout.checked_sub(t0.elapsed()).filter(|d| !d.is_zero()) else {
            return DnsReply::Timeout;
        };
        if let Err(e) = sock.set_read_timeout(Some(left)) {
            return DnsReply::Failed(e.to_string());
        }
        match sock.recv(&mut buf) {
            Ok(n) => {
                if let Some((rcode, answers)) = parse_reply(&buf[..n], id) {
                    return DnsReply::Answer {
                        rtt_ms: ms(t0),
                        rcode,
                        answers,
                    };
                }
                // not ours (stale or foreign packet): keep waiting for the rest of the time
            }
            Err(e) => match e.kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
                    return DnsReply::Timeout;
                }
                io::ErrorKind::Interrupted => {}
                io::ErrorKind::ConnectionRefused => {
                    return DnsReply::Failed("nothing listens on port 53".into());
                }
                _ => return DnsReply::Failed(e.to_string()),
            },
        }
    }
}

/// What one round of the check asks and how long it waits for each query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DnsOptions {
    pub timeout: Duration,
    /// Only the uncached name (a random one under the domain); the cached queries stay out.
    pub uncached_only: bool,
}

impl DnsOptions {
    /// The manual check: all three queries per server, up to 2 s each.
    pub const FULL: DnsOptions = DnsOptions {
        timeout: TIMEOUT,
        uncached_only: false,
    };
    /// One round of the series after a connect or roam: just the uncached name, up to 1 s.
    pub const SETTLE: DnsOptions = DnsOptions {
        timeout: Duration::from_secs(1),
        uncached_only: true,
    };
}

/// The queries for one server (see the module text and [`DnsOptions`]).
fn check_server(
    binder: Binder<'_>,
    server: SocketAddr,
    domain: &str,
    opts: DnsOptions,
) -> ServerCheck {
    let timeout = opts.timeout;
    let uncached = query(binder, server, &unique_name(domain), timeout);
    if opts.uncached_only {
        return ServerCheck {
            server: server.ip(),
            cached: DnsReply::NotAsked,
            uncached,
        };
    }
    // A local failure (no route through the adapter, …) will not get better: stop here.
    if matches!(uncached, DnsReply::Failed(_)) {
        return ServerCheck {
            server: server.ip(),
            cached: uncached.clone(),
            uncached,
        };
    }
    let warm = query(binder, server, domain, timeout);
    let cached = if matches!(warm, DnsReply::Timeout | DnsReply::Failed(_)) {
        warm
    } else {
        query(binder, server, domain, timeout)
    };
    ServerCheck {
        server: server.ip(),
        cached,
        uncached,
    }
}

fn skip_reason(ip: &IpAddr) -> Option<&'static str> {
    match ip {
        ip if ip.is_loopback() => Some("local stub resolver, not reachable through the adapter"),
        ip if ip.is_unspecified() => Some("not a usable address"),
        IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80 => {
            Some("link-local IPv6 address (needs a scope)")
        }
        _ => None,
    }
}

/// Which of the adapter's DNS servers are asked (the first [`MAX_SERVERS`] that can be reached
/// through the adapter) and which are not, with the reason.
pub fn plan(servers: &[IpAddr]) -> (Vec<IpAddr>, Vec<(IpAddr, &'static str)>) {
    let mut wanted: Vec<IpAddr> = Vec::new();
    let mut skipped = Vec::new();
    for ip in servers {
        if wanted.contains(ip) || skipped.iter().any(|(s, _)| s == ip) {
            continue;
        }
        if let Some(why) = skip_reason(ip) {
            skipped.push((*ip, why));
        } else if wanted.len() >= MAX_SERVERS {
            skipped.push((*ip, "only the first three servers are measured"));
        } else {
            wanted.push(*ip);
        }
    }
    (wanted, skipped)
}

/// Why there is nothing to ask, for the log and the CSV `note`.
pub const NO_SERVER: &str = "no DNS server of this adapter can be asked directly";

/// The whole check for the DNS servers of an adapter. The servers are asked **in parallel**
/// (each one its own three queries in a row), so the worst case is three timeouts, not nine.
pub fn run_ips(binder: Binder<'_>, servers: &[IpAddr], domain: &str) -> DnsCheck {
    run_ips_opts(binder, servers, domain, DnsOptions::FULL)
}

#[cfg(test)]
fn run_ips_with(
    binder: Binder<'_>,
    servers: &[IpAddr],
    domain: &str,
    timeout: Duration,
) -> DnsCheck {
    let opts = DnsOptions {
        timeout,
        uncached_only: false,
    };
    run_ips_opts(binder, servers, domain, opts)
}

/// [`run_ips`] with options: what is asked and how long to wait.
pub fn run_ips_opts(
    binder: Binder<'_>,
    servers: &[IpAddr],
    domain: &str,
    opts: DnsOptions,
) -> DnsCheck {
    let Some(domain) = valid_domain(domain) else {
        return DnsCheck::nothing(domain, "the domain name is not valid");
    };
    let (wanted, skipped) = plan(servers);
    if wanted.is_empty() {
        let mut c = DnsCheck::nothing(domain, NO_SERVER);
        c.skipped = skipped;
        return c;
    }
    let results: Vec<ServerCheck> = thread::scope(|s| {
        let handles: Vec<_> = wanted
            .iter()
            .map(|ip| {
                let addr = SocketAddr::new(*ip, DNS_PORT);
                s.spawn(move || check_server(binder, addr, domain, opts))
            })
            .collect();
        handles
            .into_iter()
            .zip(&wanted)
            .map(|(h, ip)| {
                h.join().unwrap_or_else(|_| {
                    let failed = DnsReply::Failed("internal error".into());
                    ServerCheck {
                        server: *ip,
                        cached: failed.clone(),
                        uncached: failed,
                    }
                })
            })
            .collect()
    });
    DnsCheck {
        domain: domain.into(),
        servers: results,
        skipped,
        note: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn a_server_succeeded_only_with_two_usable_answers_and_nothing_doubtful() {
        let ans = |rcode, answers| DnsReply::Answer {
            rtt_ms: 5.0,
            rcode,
            answers,
        };
        let s = |cached, uncached| ServerCheck {
            server: "10.0.0.1".parse().unwrap(),
            cached,
            uncached,
        };
        assert!(s(ans(Rcode::NoError, 1), ans(Rcode::NxDomain, 0)).succeeded());
        // the name cannot exist, yet it resolved: the numbers cannot be trusted
        assert!(!s(ans(Rcode::NoError, 1), ans(Rcode::NoError, 1)).succeeded());
        assert!(!s(ans(Rcode::NoError, 1), DnsReply::Timeout).succeeded());
        assert!(!s(ans(Rcode::ServFail, 0), ans(Rcode::NxDomain, 0)).succeeded());
    }

    /// Unbound UDP socket connected to `server` (loopback tests).
    fn unbound(server: SocketAddr) -> io::Result<UdpSocket> {
        let s = UdpSocket::bind(if server.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        })?;
        s.connect(server)?;
        Ok(s)
    }

    /// The name asked for, from a query packet.
    fn qname(p: &[u8]) -> String {
        let (mut i, mut out) = (12, Vec::new());
        while i < p.len() && p[i] != 0 {
            let l = p[i] as usize;
            out.push(String::from_utf8_lossy(&p[i + 1..i + 1 + l]).into_owned());
            i += 1 + l;
        }
        out.join(".")
    }

    /// Reply to a query: echo it, set QR and the response code, append `answers` A records.
    fn reply(q: &[u8], rcode: u8, answers: u16) -> Vec<u8> {
        let mut r = q.to_vec();
        r[2] = 0x81;
        r[3] = 0x80 | rcode;
        r[6..8].copy_from_slice(&answers.to_be_bytes());
        for _ in 0..answers {
            r.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 1, 0x2c, 0, 4, 192, 0, 2, 1]);
        }
        r
    }

    struct Fake {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    /// A DNS server on loopback. `behave(name, nth_query_for_that_name, query)` → delay and
    /// reply (`None` = stay silent).
    fn fake(
        behave: impl Fn(&str, usize, &[u8]) -> Option<(Duration, Vec<u8>)> + Send + 'static,
    ) -> Fake {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let addr = sock.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        thread::spawn(move || {
            let mut seen: std::collections::HashMap<String, usize> = Default::default();
            let mut buf = [0u8; 512];
            while !st.load(Ordering::Relaxed) {
                let Ok((n, from)) = sock.recv_from(&mut buf) else {
                    continue;
                };
                let name = qname(&buf[..n]);
                let nth = seen.entry(name.clone()).or_default();
                *nth += 1;
                if let Some((delay, r)) = behave(&name, *nth, &buf[..n]) {
                    // Answer from a thread of its own: a slow answer must not hold up the others.
                    let out = sock.try_clone().unwrap();
                    thread::spawn(move || {
                        thread::sleep(delay);
                        let _ = out.send_to(&r, from);
                    });
                }
            }
        });
        Fake { addr, stop }
    }

    const MS: fn(u64) -> Duration = Duration::from_millis;
    fn full(t: Duration) -> DnsOptions {
        DnsOptions {
            timeout: t,
            uncached_only: false,
        }
    }

    #[test]
    fn the_query_has_the_wire_format() {
        let q = build_query(0xbeef, "Example.org.").unwrap();
        assert_eq!(&q[..4], &[0xbe, 0xef, 0x01, 0x00], "id, RD");
        assert_eq!(&q[4..6], &[0, 1], "one question");
        assert_eq!(&q[12..], b"\x07Example\x03org\x00\x00\x01\x00\x01");
        assert!(build_query(1, "bad name").is_none());
        assert!(build_query(1, "").is_none());
    }

    #[test]
    fn only_matching_responses_count() {
        let q = build_query(7, "a.example").unwrap();
        let r = reply(&q, 3, 0);
        assert_eq!(parse_reply(&r, 7), Some((Rcode::NxDomain, 0)));
        assert_eq!(parse_reply(&reply(&q, 0, 2), 7), Some((Rcode::NoError, 2)));
        assert_eq!(parse_reply(&r, 8), None, "another id");
        assert_eq!(parse_reply(&q, 7), None, "a query is not a response");
        assert_eq!(parse_reply(&r[..11], 7), None, "too short");
    }

    #[test]
    fn domains_are_checked_before_they_go_on_the_wire() {
        assert_eq!(valid_domain(" google.com. "), Some("google.com"));
        assert_eq!(valid_domain("a-b.c1"), Some("a-b.c1"));
        for bad in [
            "", ".", "a..b", "-a.com", "a-.com", "a b.com", "ä.de", "a_b.com",
        ] {
            assert_eq!(valid_domain(bad), None, "{bad:?}");
        }
        assert_eq!(valid_domain(&"a".repeat(64)), None, "label too long");
        assert_eq!(
            valid_domain(&format!("{0}.{0}.{0}.{0}", "a".repeat(60))),
            None,
            "name too long"
        );
    }

    #[test]
    fn the_random_name_is_new_every_time_and_valid() {
        let (a, b) = (unique_name("google.com"), unique_name("google.com"));
        assert_ne!(a, b);
        assert!(a.starts_with("wabbit-") && a.ends_with(".google.com"));
        assert!(valid_domain(&a).is_some());
        assert!(build_query(1, &a).is_some());
    }

    #[test]
    fn measures_cached_and_uncached_against_a_real_socket() {
        // Unknown names take 150 ms (recursion); the apex answers at once once it is "cached".
        let srv = fake(|name, nth, q| {
            if name.starts_with("wabbit-") {
                Some((MS(150), reply(q, 3, 0)))
            } else if nth == 1 {
                Some((MS(150), reply(q, 0, 1)))
            } else {
                Some((MS(0), reply(q, 0, 1)))
            }
        });
        let c = check_server(&unbound, srv.addr, "example.test", full(MS(1500)));
        let (u, h) = (c.uncached.rtt_ms().unwrap(), c.cached.rtt_ms().unwrap());
        assert!(u >= 140.0, "uncached {u}");
        assert!(h < 100.0, "cached {h}");
        assert!(c.recursion_ms().unwrap() > 40.0);
        assert_eq!(c.note(), None);
        assert_eq!(c.uncached.code(), "NXDOMAIN");
        assert_eq!(c.cached.code(), "NOERROR");
    }

    #[test]
    fn a_silent_server_is_a_timeout_not_a_number() {
        let srv = fake(|_, _, _| None);
        let c = check_server(&unbound, srv.addr, "example.test", full(MS(120)));
        assert_eq!(c.uncached, DnsReply::Timeout);
        assert_eq!(c.cached, DnsReply::Timeout);
        assert_eq!(c.recursion_ms(), None);
        assert_eq!(c.cached.code(), "timeout");
        assert_eq!(c.cached.short(), "timeout");
    }

    #[test]
    fn nxdomain_rewriting_is_called_out() {
        // Answers every name with an address – also the one that cannot exist.
        let srv = fake(|_, _, q| Some((MS(0), reply(q, 0, 1))));
        let c = check_server(&unbound, srv.addr, "example.test", full(MS(1500)));
        assert!(c.note().unwrap().contains("cannot exist"), "{:?}", c.note());
    }

    #[test]
    fn a_check_domain_that_is_not_found_is_called_out() {
        let ans = |rcode, answers| DnsReply::Answer {
            rtt_ms: 2.0,
            rcode,
            answers,
        };
        let s = |cached, uncached| ServerCheck {
            server: "10.0.0.1".parse().unwrap(),
            cached,
            uncached,
        };
        // the domain itself is denied: a note, so no success – but the server did answer
        let denied = s(ans(Rcode::NxDomain, 0), ans(Rcode::NxDomain, 0));
        assert!(
            denied
                .note()
                .unwrap()
                .contains("check domain itself is not found")
        );
        assert!(denied.csv_note().contains("NXDOMAIN"));
        assert!(!denied.succeeded());
        assert!(
            denied.answered(),
            "the readiness rule looks at the uncached answer only"
        );
        // an empty answer for the domain
        let empty = s(ans(Rcode::NoError, 0), ans(Rcode::NxDomain, 0));
        assert!(empty.note().unwrap().contains("no address"));
        // the normal case, and the series (the cached name is not asked): nothing doubtful
        assert_eq!(
            s(ans(Rcode::NoError, 1), ans(Rcode::NxDomain, 0)).note(),
            None
        );
        assert_eq!(s(DnsReply::NotAsked, ans(Rcode::NxDomain, 0)).note(), None);
        // a cached query that failed or timed out has its own text in the CSV, no second note
        assert_eq!(s(DnsReply::Timeout, ans(Rcode::NxDomain, 0)).note(), None);
        // one reason: the uncached answer is judged first
        let both = s(ans(Rcode::NxDomain, 0), ans(Rcode::NoError, 1));
        assert!(both.note().unwrap().contains("cannot exist"));
    }

    #[test]
    fn a_failing_resolver_is_shown_as_such() {
        let srv = fake(|_, _, q| Some((MS(0), reply(q, 5, 0)))); // REFUSED
        let c = check_server(&unbound, srv.addr, "example.test", full(MS(1500)));
        assert_eq!(c.uncached.short(), "REFUSED");
        assert_eq!(c.uncached.rtt_ms(), None, "a refusal is no latency");
        assert!(c.note().is_some());
    }

    #[test]
    fn a_local_failure_stops_after_one_attempt() {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let binder = |_: SocketAddr| -> io::Result<UdpSocket> {
            calls.fetch_add(1, Ordering::Relaxed);
            Err(io::Error::other("no route"))
        };
        let c = check_server(
            &binder,
            "192.0.2.1:53".parse().unwrap(),
            "example.test",
            full(MS(100)),
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(c.uncached, DnsReply::Failed("no route".into()));
        assert_eq!(c.cached.code(), "error");
        // the CSV keeps the reason that the `error` code leaves out
        assert_eq!(c.csv_note(), "queries failed: no route");
    }

    #[test]
    fn the_csv_note_carries_what_went_wrong() {
        let ans = |rcode, answers| DnsReply::Answer {
            rtt_ms: 5.0,
            rcode,
            answers,
        };
        let s = |cached, uncached| ServerCheck {
            server: "10.0.0.1".parse().unwrap(),
            cached,
            uncached,
        };
        // nothing to say: empty cell
        assert_eq!(
            s(ans(Rcode::NoError, 1), ans(Rcode::NxDomain, 0)).csv_note(),
            ""
        );
        // the existing doubt stays, a timeout has no text of its own
        assert!(
            s(ans(Rcode::NoError, 1), ans(Rcode::NoError, 1))
                .csv_note()
                .starts_with("answers a name that cannot exist")
        );
        assert_eq!(s(DnsReply::Timeout, DnsReply::Timeout).csv_note(), "");
        // one query failed: say which; text is kept on one line
        let c = s(
            DnsReply::Failed("socket\nclosed".into()),
            ans(Rcode::NxDomain, 0),
        );
        assert_eq!(c.csv_note(), "cached query failed: socket closed");
    }

    #[test]
    fn servers_are_filtered_and_asked_in_parallel() {
        let a = fake(|_, _, q| Some((MS(200), reply(q, 3, 0))));
        // `run_ips` asks port 53, so route every server to the fake through the binder.
        let target = a.addr;
        let binder = move |_: SocketAddr| unbound(target);
        let ips: Vec<IpAddr> = [
            "127.0.0.1", // loopback: skipped
            "fe80::1",   // link-local v6: skipped
            "192.0.2.1",
            "192.0.2.2",
            "192.0.2.1", // duplicate
            "192.0.2.3",
            "192.0.2.4", // fourth: not measured
        ]
        .iter()
        .map(|s| s.parse().unwrap())
        .collect();
        let t0 = Instant::now();
        let c = run_ips_with(&binder, &ips, "example.test", MS(2000));
        assert_eq!(c.servers.len(), 3);
        assert_eq!(c.skipped.len(), 3, "{:?}", c.skipped);
        assert_eq!(c.note, None);
        // Three servers × (unknown name 200 ms + apex 200 ms + apex 200 ms) in a row would be 1.8 s.
        assert!(t0.elapsed() < MS(1500), "{:?}", t0.elapsed());
        assert!(c.summary().contains("192.0.2.1: cached"));
    }

    #[test]
    fn nothing_to_ask_says_why() {
        let nope = |_: SocketAddr| -> io::Result<UdpSocket> { unreachable!() };
        let loopback: IpAddr = "127.0.0.53".parse().unwrap();
        let c = run_ips(&nope, &[loopback], "google.com");
        assert!(c.servers.is_empty() && c.note.is_some() && c.skipped.len() == 1);
        let c = run_ips(&nope, &[], "google.com");
        assert!(c.servers.is_empty() && c.note.is_some());
        let c = run_ips(&nope, &["192.0.2.1".parse().unwrap()], "not a domain");
        assert_eq!(c.note.as_deref(), Some("the domain name is not valid"));
    }
}
