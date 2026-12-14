//! The platform-neutral part of the active HTTP check (DNS → TCP → HTTP/1.1).
//!
//! Everything except **how the TCP connection is opened** lives here: URL parsing, name
//! resolution with a time limit, the request, reading the status line, and classifying the
//! answer. A backend supplies the one platform-specific step – a connector that opens the
//! socket *bound to the selected adapter* (Linux `SO_BINDTODEVICE`, Windows `IP_UNICAST_IF`)
//! – and calls [`run_report`].
//!
//! * **DNS runs through the system resolver** (`getaddrinfo`) and cannot be bound to an
//!   interface; with a differing default route, name resolution may take another path.
//! * **`http://` only.** HTTPS would mean a TLS stack (e.g. rustls); until then `https://`
//!   is honestly reported as "not implemented".

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::models::ProbeOutcome;

pub const TIMEOUT: Duration = Duration::from_secs(5);

/// Opens a TCP connection to `addr` (with [`TIMEOUT`]) – bound to the adapter under test.
pub type Connector<'a> = &'a dyn Fn(SocketAddr) -> io::Result<TcpStream>;

/// Resolves a host name. Backends whose platform can resolve *on a given network* (Android:
/// `android_getaddrinfofornetwork`) pass one; without it the system resolver is used.
pub type Resolver = Arc<dyn Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + Sync>;

/// Connector that does not bind to anything (loopback tests only).
pub fn connect_unbound(addr: SocketAddr) -> io::Result<TcpStream> {
    TcpStream::connect_timeout(&addr, TIMEOUT)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Url {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

/// Splits `http://host[:port][/path][?query][#fragment]`. The authority ends at the first of `/`,
/// `?` and `#`; `path` is what the request line carries – the path and the query, `/` when both
/// are missing (`http://host?x=1` asks for `/?x=1`); a fragment is never sent. A control
/// character or a space in the host or the path is refused, so nothing of the URL can end a line
/// of the request.
pub fn parse_url(u: &str) -> Option<Url> {
    let (https, rest) = if let Some(r) = u.strip_prefix("http://") {
        (false, r)
    } else {
        (true, u.strip_prefix("https://")?)
    };
    let rest = rest
        .split_once('#')
        .map_or(rest, |(before, _fragment)| before);
    let (auth, tail) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let path = if tail.starts_with('/') {
        tail.to_string()
    } else {
        format!("/{tail}") // nothing, or a query right behind the host
    };
    let default = if https { 443 } else { 80 };
    let (host, port) = if let Some(v6) = auth.strip_prefix('[') {
        let (h, tail) = v6.split_once(']')?;
        (
            h,
            tail.strip_prefix(':')
                .map_or(Some(default), |p| p.parse().ok())?,
        )
    } else if let Some((h, p)) = auth.rsplit_once(':') {
        (h, p.parse().ok()?)
    } else {
        (auth, default)
    };
    if host.is_empty()
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
        || path.chars().any(|c| c == ' ' || c.is_control())
    {
        return None; // prevents header injection via the URL
    }
    Some(Url {
        https,
        host: host.into(),
        port,
        path,
    })
}

/// The request for `u`. `Host` is the authority as a client writes it: the port unless it is the
/// default one, an IPv6 address in brackets (`[::1]:8080`, as in the URL).
fn build_request(u: &Url) -> String {
    let host = if u.host.contains(':') {
        format!("[{}]", u.host)
    } else {
        u.host.clone()
    };
    let host_hdr = if u.port == 80 {
        host
    } else {
        format!("{host}:{}", u.port)
    };
    format!(
        "GET {} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: wifi-wabbit\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        u.path
    )
}

fn ms(t: Instant) -> u32 {
    t.elapsed().as_millis().min(u32::MAX as u128) as u32
}

/// DNS with a hard time limit (getaddrinfo itself has none).
pub fn resolve(host: &str, port: u16) -> Result<Vec<SocketAddr>, bool /* true = Timeout */> {
    resolve_with(None, host, port)
}

/// [`resolve`] with an optional platform resolver instead of the system one.
pub fn resolve_with(
    resolver: Option<&Resolver>,
    host: &str,
    port: u16,
) -> Result<Vec<SocketAddr>, bool /* true = Timeout */> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let (tx, rx) = mpsc::channel();
    let h = host.to_string();
    let r = resolver.cloned();
    thread::spawn(move || {
        let found = match r {
            Some(f) => f(&h, port),
            // (host, port) tuple: a bare `&str` would be parsed as "host:port" and always fail.
            None => (h.as_str(), port)
                .to_socket_addrs()
                .map(|i| i.collect::<Vec<_>>()),
        };
        let _ = tx.send(found);
    });
    match rx.recv_timeout(TIMEOUT) {
        Ok(Ok(mut v)) if !v.is_empty() => {
            v.sort_by_key(|a| a.is_ipv6()); // IPv4 first: many Wi-Fi networks have no v6 route
            Ok(v)
        }
        Ok(_) => Err(false),
        Err(_) => Err(true),
    }
}

pub fn run(connect: Connector<'_>, url: &str) -> ProbeOutcome {
    run_report(connect, url).0
}

/// Like [`run`], plus how long the name resolution took (system resolver, i.e. what an
/// application would experience, caches included). `None` for an IP literal or a failed lookup.
pub fn run_report(connect: Connector<'_>, url: &str) -> (ProbeOutcome, Option<u32>) {
    run_report_with(connect, None, url)
}

/// [`run_report`] with a platform resolver (see [`Resolver`]).
pub fn run_report_with(
    connect: Connector<'_>,
    resolver: Option<&Resolver>,
    url: &str,
) -> (ProbeOutcome, Option<u32>) {
    let mut dns_ms = None;
    let outcome = run_inner(connect, resolver, url, &mut dns_ms);
    (outcome, dns_ms)
}

fn run_inner(
    connect: Connector<'_>,
    resolver: Option<&Resolver>,
    url: &str,
    dns_ms: &mut Option<u32>,
) -> ProbeOutcome {
    let t0 = Instant::now();
    let Some(u) = parse_url(url) else {
        return ProbeOutcome::HttpError {
            status: 0,
            rtt_ms: 0,
        }; // 0 = invalid URL
    };
    if u.https {
        return ProbeOutcome::TlsError {
            duration_ms: 0,
            detail: "HTTPS not implemented in this build".into(),
        };
    }
    let t_dns = Instant::now();
    let resolved = resolve_with(resolver, &u.host, u.port);
    if resolved.is_ok() && u.host.parse::<IpAddr>().is_err() {
        *dns_ms = Some(ms(t_dns));
    }
    let addrs = match resolved {
        Ok(a) => a,
        Err(true) => return ProbeOutcome::Timeout { after_ms: ms(t0) },
        Err(false) => {
            return ProbeOutcome::DnsError {
                duration_ms: ms(t0),
            };
        }
    };
    let mut last = None;
    let mut stream = None;
    for a in addrs {
        match connect(a) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last = Some(e),
        }
    }
    let Some(mut s) = stream else {
        return match last.map(|e| e.kind()) {
            Some(io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                ProbeOutcome::Timeout { after_ms: ms(t0) }
            }
            _ => ProbeOutcome::TcpRefused {
                duration_ms: ms(t0),
            },
        };
    };
    let _ = s.set_read_timeout(Some(TIMEOUT));
    let _ = s.set_write_timeout(Some(TIMEOUT));
    let req = build_request(&u);
    if s.write_all(req.as_bytes()).is_err() {
        return ProbeOutcome::HttpError {
            status: 0,
            rtt_ms: ms(t0),
        };
    }
    // Only the status line matters – do not load the body.
    let mut buf = [0u8; 256];
    let mut n = 0;
    while n < 12 && !buf[..n].contains(&b'\n') {
        match s.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                return ProbeOutcome::Timeout { after_ms: ms(t0) };
            }
            Err(_) => {
                return ProbeOutcome::HttpError {
                    status: 0,
                    rtt_ms: ms(t0),
                };
            }
        }
    }
    let rtt_ms = ms(t0);
    let Some(status) = parse_status(&buf[..n]) else {
        return ProbeOutcome::HttpError { status: 0, rtt_ms };
    };
    classify(status, &u.path, rtt_ms)
}

pub fn parse_status(head: &[u8]) -> Option<u16> {
    let line = std::str::from_utf8(head).ok()?;
    let rest = line.strip_prefix("HTTP/1.")?;
    let code = rest.get(2..5)?; // "1 204" → from index 2
    if !rest.get(1..2)?.eq(" ") {
        return None;
    }
    code.parse().ok()
}

/// The status a healthy network answers with: `204` for `…/generate_204`, `200` otherwise.
pub fn expected_status(path: &str) -> u16 {
    if path.ends_with("generate_204") {
        204
    } else {
        200
    }
}

/// Every HTTP answer is a result – the server, or a transparent proxy of the network, was
/// reached. Only the expected status is `Ok`; any other one (a redirect, `418`, `504`, a captive
/// portal's `200` on `generate_204`) is a [`ProbeOutcome::Response`] that carries its code.
pub fn classify(status: u16, path: &str, rtt_ms: u32) -> ProbeOutcome {
    if status == expected_status(path) {
        ProbeOutcome::Ok { rtt_ms, status }
    } else {
        ProbeOutcome::Response { status, rtt_ms }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn go(url: &str) -> ProbeOutcome {
        run(&connect_unbound, url)
    }

    #[test]
    fn url_parser() {
        let u = parse_url("http://connectivitycheck.gstatic.com/generate_204").unwrap();
        assert_eq!(
            (u.https, u.host.as_str(), u.port, u.path.as_str()),
            (false, "connectivitycheck.gstatic.com", 80, "/generate_204")
        );
        let u = parse_url("http://10.0.0.1:8080").unwrap();
        assert_eq!((u.port, u.path.as_str()), (8080, "/"));
        let u = parse_url("http://[::1]:81/x").unwrap();
        assert_eq!((u.host.as_str(), u.port), ("::1", 81));
        assert!(parse_url("https://example.org/").unwrap().https);
        for bad in [
            "ftp://x",
            "example.org",
            "http://",
            "http://h:99999/",
            "http://a b/",
            "http://h/p\r\nX: y",
        ] {
            assert!(parse_url(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn the_authority_ends_at_the_path_the_query_or_the_fragment() {
        let p = |u: &str| {
            let u = parse_url(u).unwrap();
            (u.host, u.port, u.path)
        };
        let t = |h: &str, port, path: &str| (h.to_string(), port, path.to_string());
        // a query or a fragment right behind the host is no part of the host
        assert_eq!(p("http://example.com?x=1"), t("example.com", 80, "/?x=1"));
        assert_eq!(
            p("http://example.com:8080?x=1"),
            t("example.com", 8080, "/?x=1")
        );
        assert_eq!(p("http://example.com#top"), t("example.com", 80, "/"));
        assert_eq!(p("http://[::1]:81?x"), t("::1", 81, "/?x"));
        // the path keeps its query; the fragment is never sent, with or without them
        assert_eq!(p("http://h/a/b?x=1&y=2"), t("h", 80, "/a/b?x=1&y=2"));
        assert_eq!(p("http://h/a?x=1#frag"), t("h", 80, "/a?x=1"));
        assert_eq!(p("http://h/#frag?x=1/y"), t("h", 80, "/"));
        assert_eq!(p("http://h?x=1#frag"), t("h", 80, "/?x=1"));
        // a fragment is not looked at: its content cannot make a URL invalid
        assert_eq!(p("http://h/a#b c\td"), t("h", 80, "/a"));
        // an empty host stays an error, whatever follows
        for bad in ["http://?x=1", "http://#x", "http:///a", "http://:80/"] {
            assert!(parse_url(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn no_control_character_or_space_gets_into_the_request() {
        for bad in [
            "http://h/a\tb",
            "http://h/a\0b",
            "http://h/a\x7fb",
            "http://h/a\x1bb",
            "http://h/a\u{85}b",
            "http://h?x=1\ty",
            "http://h?x= 1",
            "http://h/a\rb",
            "http://h/a\nb",
            "http://h\t/",
            "http://h\0/",
        ] {
            assert!(parse_url(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn the_host_header_has_the_port_unless_it_is_80_and_brackets_around_an_ipv6_address() {
        let host_line = |url: &str| {
            let req = build_request(&parse_url(url).unwrap());
            assert!(req.starts_with("GET "), "{req:?}");
            assert!(req.ends_with("\r\n\r\n"), "{req:?}");
            req.split("\r\n")
                .find(|l| l.starts_with("Host: "))
                .unwrap()
                .to_string()
        };
        assert_eq!(host_line("http://example.com/x"), "Host: example.com");
        assert_eq!(host_line("http://example.com:80/x"), "Host: example.com");
        assert_eq!(
            host_line("http://example.com:8080/x"),
            "Host: example.com:8080"
        );
        assert_eq!(host_line("http://10.0.0.1:8080"), "Host: 10.0.0.1:8080");
        assert_eq!(host_line("http://[::1]/x"), "Host: [::1]");
        assert_eq!(host_line("http://[::1]:8080/x"), "Host: [::1]:8080");
        assert_eq!(host_line("http://[fe80::1]:81/x"), "Host: [fe80::1]:81");
        // the request line carries the path with the query and without the fragment
        let req = build_request(&parse_url("http://h?x=1#top").unwrap());
        assert!(
            req.starts_with("GET /?x=1 HTTP/1.1\r\nHost: h\r\n"),
            "{req:?}"
        );
    }

    #[test]
    fn status_line() {
        assert_eq!(parse_status(b"HTTP/1.1 204 No Content\r\n"), Some(204));
        assert_eq!(parse_status(b"HTTP/1.0 302 Found\r\n"), Some(302));
        assert_eq!(parse_status(b"SSH-2.0-OpenSSH\r\n"), None);
        assert_eq!(parse_status(b"HTTP/1.1 2"), None);
        assert_eq!(parse_status(b""), None);
    }

    #[test]
    fn only_the_expected_status_is_ok_every_other_answer_keeps_its_code() {
        assert_eq!(expected_status("/generate_204"), 204);
        assert_eq!(expected_status("/"), 200);
        assert!(classify(204, "/generate_204", 5).is_ok());
        assert!(classify(200, "/", 5).is_ok());
        // a captive portal answers the 204 URL with a 200 – reached, but not what a healthy
        // network says
        assert_eq!(
            classify(200, "/generate_204", 5),
            ProbeOutcome::Response {
                status: 200,
                rtt_ms: 5
            }
        );
        // 204 is no success for another URL, and redirects are an answer with a code, too
        for (status, path) in [(204, "/"), (302, "/"), (418, "/"), (504, "/generate_204")] {
            let o = classify(status, path, 5);
            assert_eq!(o, ProbeOutcome::Response { status, rtt_ms: 5 });
            assert!(o.is_response() && !o.is_ok());
            assert_eq!(o.code(), "response");
            assert_eq!(o.http_status(), Some(status));
        }
    }

    #[test]
    fn a_change_of_status_is_a_change_of_result_a_change_of_time_is_not() {
        let r = |status, rtt_ms| ProbeOutcome::Response { status, rtt_ms };
        assert!(r(504, 10).same_result(&r(504, 900)));
        assert!(!r(504, 10).same_result(&r(503, 10)));
        assert!(!r(504, 10).same_result(&ProbeOutcome::Timeout { after_ms: 1000 }));
        assert!(
            !ProbeOutcome::DnsError { duration_ms: 5 }
                .same_result(&ProbeOutcome::Timeout { after_ms: 5 })
        );
        assert!(
            ProbeOutcome::Timeout { after_ms: 1 }
                .same_result(&ProbeOutcome::Timeout { after_ms: 2 })
        );
    }

    fn serve_once(reply: &'static [u8], pin_host_to_ip: bool) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        thread::spawn(move || {
            if let Ok((mut c, _)) = l.accept() {
                let mut b = [0u8; 512];
                let n = c.read(&mut b).unwrap_or(0);
                if pin_host_to_ip {
                    // the request must be built correctly
                    assert!(
                        std::str::from_utf8(&b[..n])
                            .unwrap()
                            .starts_with("GET /generate_204 HTTP/1.1\r\nHost: 127.0.0.1:")
                    );
                }
                let _ = c.write_all(reply);
            }
        });
        port
    }

    #[test]
    fn end_to_end_against_a_local_server() {
        let p = serve_once(
            b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n",
            true,
        );
        assert!(go(&format!("http://127.0.0.1:{p}/generate_204")).is_ok());
        let p = serve_once(b"HTTP/1.1 200 OK\r\n\r\nPlease log in", true);
        assert!(matches!(
            go(&format!("http://127.0.0.1:{p}/generate_204")),
            ProbeOutcome::Response { status: 200, .. }
        ));
    }

    #[test]
    fn the_connector_is_what_opens_the_socket() {
        use std::cell::Cell;
        let p = serve_once(b"HTTP/1.1 204 No Content\r\n\r\n", true);
        let calls = Cell::new(0);
        let o = run(
            &|a| {
                calls.set(calls.get() + 1);
                connect_unbound(a)
            },
            &format!("http://127.0.0.1:{p}/generate_204"),
        );
        assert!(o.is_ok(), "{o:?}");
        assert_eq!(calls.get(), 1);
        // a connector that fails is reported as such, never as a measurement
        let refused = |_| Err(io::Error::from(io::ErrorKind::ConnectionRefused));
        assert!(matches!(
            run(&refused, "http://127.0.0.1:9/"),
            ProbeOutcome::TcpRefused { .. }
        ));
        let slow = |_| Err(io::Error::from(io::ErrorKind::TimedOut));
        assert!(matches!(
            run(&slow, "http://127.0.0.1:9/"),
            ProbeOutcome::Timeout { .. }
        ));
    }

    #[test]
    fn host_name_resolution() {
        // Regression: a bare hostname used to fail every time (no port given to getaddrinfo).
        let v = resolve("localhost", 8080).expect("localhost must resolve");
        assert!(v.iter().all(|a| a.port() == 8080));
        assert!(v.first().is_some_and(|a| a.ip().is_loopback()));
        // IP literals bypass DNS entirely.
        assert_eq!(
            resolve("192.0.2.1", 80).unwrap(),
            vec![SocketAddr::new("192.0.2.1".parse().unwrap(), 80)]
        );
        // Not resolvable: DNS error (false), not timeout. `.invalid` is reserved by RFC 2606.
        assert_eq!(resolve("nope.invalid", 80), Err(false));
    }

    #[test]
    fn end_to_end_with_host_name() {
        let p = serve_once(b"HTTP/1.1 204 No Content\r\n\r\n", false);
        assert!(go(&format!("http://localhost:{p}/generate_204")).is_ok());
    }

    #[test]
    fn dns_time_is_reported_for_host_names_only() {
        // host name: the lookup time is reported
        let p = serve_once(b"HTTP/1.1 204 No Content\r\n\r\n", false);
        let (o, dns) = run_report(
            &connect_unbound,
            &format!("http://localhost:{p}/generate_204"),
        );
        assert!(o.is_ok(), "{o:?}");
        assert!(dns.is_some_and(|ms| ms < 5000), "{dns:?}");
        // IP literal: no lookup, so no DNS time (not "0 ms")
        let p = serve_once(b"HTTP/1.1 204 No Content\r\n\r\n", true);
        let (o, dns) = run_report(
            &connect_unbound,
            &format!("http://127.0.0.1:{p}/generate_204"),
        );
        assert!(o.is_ok(), "{o:?}");
        assert_eq!(dns, None);
        // failed lookup: no value either
        let (o, dns) = run_report(&connect_unbound, "http://nope.invalid/");
        assert!(matches!(o, ProbeOutcome::DnsError { .. }), "{o:?}");
        assert_eq!(dns, None);
    }

    #[test]
    fn a_platform_resolver_replaces_the_system_one() {
        let p = serve_once(b"HTTP/1.1 204 No Content\r\n\r\n", false);
        // `.invalid` can never resolve through the system resolver; this one pins it to loopback.
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        let r: Resolver = Arc::new(move |host, port| {
            log.lock().unwrap().push(host.to_string());
            Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
        });
        let (o, dns) = run_report_with(
            &connect_unbound,
            Some(&r),
            &format!("http://wifi-only.invalid:{p}/generate_204"),
        );
        assert!(o.is_ok(), "{o:?}");
        assert!(dns.is_some(), "a looked-up name reports its time");
        assert_eq!(*seen.lock().unwrap(), vec!["wifi-only.invalid".to_string()]);
        // a failing platform resolver is a DNS error, like a failing system one
        let bad: Resolver = Arc::new(|_, _| Err(io::Error::other("no such host")));
        let (o, dns) = run_report_with(&connect_unbound, Some(&bad), "http://nope.invalid/");
        assert!(matches!(o, ProbeOutcome::DnsError { .. }), "{o:?}");
        assert_eq!(dns, None);
    }

    #[test]
    fn closed_port_is_tcp_refused() {
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        }; // listener is closed here
        assert!(matches!(
            go(&format!("http://127.0.0.1:{port}/")),
            ProbeOutcome::TcpRefused { .. }
        ));
    }

    #[test]
    fn https_and_broken_urls_are_reported_honestly() {
        assert!(matches!(
            go("https://example.org/"),
            ProbeOutcome::TlsError { .. }
        ));
        assert!(matches!(
            go("kaputt"),
            ProbeOutcome::HttpError { status: 0, .. }
        ));
    }
}
