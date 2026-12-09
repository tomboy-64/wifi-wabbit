//! Active HTTP check (DNS → TCP → HTTP/1.1), bound to the interface.
//!
//! * TCP is bound to the selected adapter via `SO_BINDTODEVICE`
//!   (without root from kernel 5.7, otherwise `CAP_NET_RAW`) – otherwise the
//!   measurement could run over Ethernet/cellular.
//! * **DNS runs through the system resolver** (`getaddrinfo`) and cannot be
//!   bound to an interface; with a differing default route, name
//!   resolution may therefore take another path.
//! * **`http://` only.** HTTPS would mean a TLS stack (e.g. rustls);
//!   until then `https://` is honestly reported as "not implemented".

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};
use wifi_wabbit_core::models::ProbeOutcome;
use wifi_wabbit_core::traits::{ActiveProbe, ProbeReport};

const TIMEOUT: Duration = Duration::from_secs(5);

pub struct HttpProbe;

impl ActiveProbe for HttpProbe {
    fn probe(&self, iface: &str, url: &str) -> ProbeOutcome {
        run(Some(iface), url)
    }

    fn probe_report(&self, iface: &str, url: &str) -> ProbeReport {
        let (outcome, dns_ms) = run_report(Some(iface), url);
        ProbeReport { outcome, dns_ms }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Url {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub fn parse_url(u: &str) -> Option<Url> {
    let (https, rest) = if let Some(r) = u.strip_prefix("http://") {
        (false, r)
    } else {
        (true, u.strip_prefix("https://")?)
    };
    let (auth, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let default = if https { 443 } else { 80 };
    let (host, port) = if let Some(v6) = auth.strip_prefix('[') {
        let (h, tail) = v6.split_once(']')?;
        (h, tail.strip_prefix(':').map_or(Some(default), |p| p.parse().ok())?)
    } else if let Some((h, p)) = auth.rsplit_once(':') {
        (h, p.parse().ok()?)
    } else {
        (auth, default)
    };
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) || path.contains(['\r', '\n', ' ']) {
        return None; // prevents header injection via the URL
    }
    Some(Url { https, host: host.into(), port, path: path.into() })
}

fn ms(t: Instant) -> u32 {
    t.elapsed().as_millis().min(u32::MAX as u128) as u32
}

/// DNS with a hard time limit (getaddrinfo itself has none).
fn resolve(host: &str, port: u16) -> Result<Vec<SocketAddr>, bool /* true = Timeout */> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let (tx, rx) = mpsc::channel();
    let h = host.to_string();
    thread::spawn(move || {
        // (host, port) tuple: a bare `&str` would be parsed as "host:port" and always fail.
        let _ = tx.send((h.as_str(), port).to_socket_addrs().map(|i| i.collect::<Vec<_>>()));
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

fn connect(addr: SocketAddr, iface: Option<&str>) -> std::io::Result<TcpStream> {
    let s = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    if let Some(i) = iface {
        s.bind_device(Some(i.as_bytes()))?;
    }
    s.connect_timeout(&addr.into(), TIMEOUT)?;
    Ok(s.into())
}

/// `iface = None` does not bind (only for tests against loopback).
pub fn run(iface: Option<&str>, url: &str) -> ProbeOutcome {
    run_report(iface, url).0
}

/// Like [`run`], plus how long the name resolution took (system resolver, i.e. what an
/// application would experience, caches included). `None` for an IP literal or a failed lookup.
pub fn run_report(iface: Option<&str>, url: &str) -> (ProbeOutcome, Option<u32>) {
    let mut dns_ms = None;
    let outcome = run_inner(iface, url, &mut dns_ms);
    (outcome, dns_ms)
}

fn run_inner(iface: Option<&str>, url: &str, dns_ms: &mut Option<u32>) -> ProbeOutcome {
    let t0 = Instant::now();
    let Some(u) = parse_url(url) else {
        return ProbeOutcome::HttpError { status: 0, rtt_ms: 0 }; // 0 = invalid URL
    };
    if u.https {
        return ProbeOutcome::TlsError { duration_ms: 0, detail: "HTTPS not implemented in this build".into() };
    }
    let t_dns = Instant::now();
    let resolved = resolve(&u.host, u.port);
    if resolved.is_ok() && u.host.parse::<IpAddr>().is_err() {
        *dns_ms = Some(ms(t_dns));
    }
    let addrs = match resolved {
        Ok(a) => a,
        Err(true) => return ProbeOutcome::Timeout { after_ms: ms(t0) },
        Err(false) => return ProbeOutcome::DnsError { duration_ms: ms(t0) },
    };
    let mut last = None;
    let mut stream = None;
    for a in addrs {
        match connect(a, iface) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last = Some(e),
        }
    }
    let Some(mut s) = stream else {
        return match last.map(|e| e.kind()) {
            Some(std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => ProbeOutcome::Timeout { after_ms: ms(t0) },
            _ => ProbeOutcome::TcpRefused { duration_ms: ms(t0) },
        };
    };
    let _ = s.set_read_timeout(Some(TIMEOUT));
    let _ = s.set_write_timeout(Some(TIMEOUT));
    let host_hdr = if u.port == 80 { u.host.clone() } else { format!("{}:{}", u.host, u.port) };
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: wifi-wabbit\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        u.path
    );
    if s.write_all(req.as_bytes()).is_err() {
        return ProbeOutcome::HttpError { status: 0, rtt_ms: ms(t0) };
    }
    // Only the status line matters – do not load the body.
    let mut buf = [0u8; 256];
    let mut n = 0;
    while n < 12 && !buf[..n].contains(&b'\n') {
        match s.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
                return ProbeOutcome::Timeout { after_ms: ms(t0) };
            }
            Err(_) => return ProbeOutcome::HttpError { status: 0, rtt_ms: ms(t0) },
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

/// 2xx/3xx = reachable. Exception `…/generate_204`: there anything other than 204
/// indicates a captive portal or an intercepting proxy.
pub fn classify(status: u16, path: &str, rtt_ms: u32) -> ProbeOutcome {
    let ok = if path.ends_with("generate_204") { status == 204 } else { (200..400).contains(&status) };
    if ok { ProbeOutcome::Ok { rtt_ms } } else { ProbeOutcome::HttpError { status, rtt_ms } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn url_parser() {
        let u = parse_url("http://connectivitycheck.gstatic.com/generate_204").unwrap();
        assert_eq!((u.https, u.host.as_str(), u.port, u.path.as_str()), (false, "connectivitycheck.gstatic.com", 80, "/generate_204"));
        let u = parse_url("http://10.0.0.1:8080").unwrap();
        assert_eq!((u.port, u.path.as_str()), (8080, "/"));
        let u = parse_url("http://[::1]:81/x").unwrap();
        assert_eq!((u.host.as_str(), u.port), ("::1", 81));
        assert!(parse_url("https://example.org/").unwrap().https);
        for bad in ["ftp://x", "example.org", "http://", "http://h:99999/", "http://a b/", "http://h/p\r\nX: y"] {
            assert!(parse_url(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn statuszeile() {
        assert_eq!(parse_status(b"HTTP/1.1 204 No Content\r\n"), Some(204));
        assert_eq!(parse_status(b"HTTP/1.0 302 Found\r\n"), Some(302));
        assert_eq!(parse_status(b"SSH-2.0-OpenSSH\r\n"), None);
        assert_eq!(parse_status(b"HTTP/1.1 2"), None);
        assert_eq!(parse_status(b""), None);
    }

    #[test]
    fn captive_portal_erkennung() {
        assert!(classify(204, "/generate_204", 5).is_ok());
        assert_eq!(classify(200, "/generate_204", 5), ProbeOutcome::HttpError { status: 200, rtt_ms: 5 });
        assert!(classify(200, "/", 5).is_ok());
        assert!(classify(302, "/", 5).is_ok());
        assert_eq!(classify(503, "/", 5), ProbeOutcome::HttpError { status: 503, rtt_ms: 5 });
    }

    fn serve_once(reply: &'static [u8]) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        thread::spawn(move || {
            if let Ok((mut c, _)) = l.accept() {
                let mut b = [0u8; 512];
                let n = c.read(&mut b).unwrap_or(0);
                // the request must be built correctly
                assert!(std::str::from_utf8(&b[..n]).unwrap().starts_with("GET /generate_204 HTTP/1.1\r\nHost: 127.0.0.1:"));
                let _ = c.write_all(reply);
            }
        });
        port
    }

    #[test]
    fn ende_zu_ende_gegen_lokalen_server() {
        let p = serve_once(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n");
        assert!(run(None, &format!("http://127.0.0.1:{p}/generate_204")).is_ok());
        let p = serve_once(b"HTTP/1.1 200 OK\r\n\r\nPlease log in");
        assert!(matches!(
            run(None, &format!("http://127.0.0.1:{p}/generate_204")),
            ProbeOutcome::HttpError { status: 200, .. }
        ));
        // With SO_BINDTODEVICE on "lo" (root or kernel ≥ 5.7)
        let p = serve_once(b"HTTP/1.1 204 No Content\r\n\r\n");
        let o = run(Some("lo"), &format!("http://127.0.0.1:{p}/generate_204"));
        assert!(o.is_ok(), "{o:?}");
    }

    #[test]
    fn hostname_aufloesung() {
        // Regression: a bare hostname used to fail every time (no port given to getaddrinfo).
        let v = resolve("localhost", 8080).expect("localhost must resolve");
        assert!(v.iter().all(|a| a.port() == 8080));
        assert!(v.first().is_some_and(|a| a.ip().is_loopback()));
        // IP literals bypass DNS entirely.
        assert_eq!(resolve("192.0.2.1", 80).unwrap(), vec![SocketAddr::new("192.0.2.1".parse().unwrap(), 80)]);
        // Not resolvable: DNS error (false), not timeout. `.invalid` is reserved by RFC 2606.
        assert_eq!(resolve("nope.invalid", 80), Err(false));
    }

    #[test]
    fn ende_zu_ende_mit_hostname() {
        let p = serve_once_host(b"HTTP/1.1 204 No Content\r\n\r\n");
        assert!(run(None, &format!("http://localhost:{p}/generate_204")).is_ok());
    }

    #[test]
    fn dns_time_is_reported_for_host_names_only() {
        // host name: the lookup time is reported
        let p = serve_once_host(b"HTTP/1.1 204 No Content\r\n\r\n");
        let (o, dns) = run_report(None, &format!("http://localhost:{p}/generate_204"));
        assert!(o.is_ok(), "{o:?}");
        assert!(dns.is_some_and(|ms| ms < 5000), "{dns:?}");
        // IP literal: no lookup, so no DNS time (not "0 ms")
        let p = serve_once(b"HTTP/1.1 204 No Content\r\n\r\n");
        let (o, dns) = run_report(None, &format!("http://127.0.0.1:{p}/generate_204"));
        assert!(o.is_ok(), "{o:?}");
        assert_eq!(dns, None);
        // failed lookup: no value either
        let (o, dns) = run_report(None, "http://nope.invalid/");
        assert!(matches!(o, ProbeOutcome::DnsError { .. }), "{o:?}");
        assert_eq!(dns, None);
    }

    #[test]
    fn the_trait_hands_the_dns_time_through() {
        let p = serve_once_host(b"HTTP/1.1 204 No Content\r\n\r\n");
        let r: ProbeReport = HttpProbe.probe_report("lo", &format!("http://localhost:{p}/generate_204"));
        assert!(r.outcome.is_ok(), "{r:?}");
        assert!(r.dns_ms.is_some(), "{r:?}");
    }

    /// Like `serve_once`, but does not pin the Host header to an IP.
    fn serve_once_host(reply: &'static [u8]) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        thread::spawn(move || {
            if let Ok((mut c, _)) = l.accept() {
                let mut b = [0u8; 512];
                let _ = c.read(&mut b);
                let _ = c.write_all(reply);
            }
        });
        port
    }

    #[test]
    fn geschlossener_port_ist_tcp_refused() {
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        }; // listener is closed here
        assert!(matches!(run(None, &format!("http://127.0.0.1:{port}/")), ProbeOutcome::TcpRefused { .. }));
    }

    #[test]
    fn https_und_kaputte_url_sind_ehrlich() {
        assert!(matches!(run(None, "https://example.org/"), ProbeOutcome::TlsError { .. }));
        assert!(matches!(run(None, "kaputt"), ProbeOutcome::HttpError { status: 0, .. }));
    }
}
