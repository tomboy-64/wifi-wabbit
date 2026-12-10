//! Active HTTP check, bound to the interface. The protocol part (URL, DNS, request, status
//! line, classification) is `core::http_probe`; this file only opens the socket.
//!
//! * TCP is bound to the selected adapter via `SO_BINDTODEVICE`
//!   (without root from kernel 5.7, otherwise `CAP_NET_RAW`) – otherwise the
//!   measurement could run over Ethernet/cellular.
//! * **DNS runs through the system resolver** (`getaddrinfo`) and cannot be
//!   bound to an interface; with a differing default route, name
//!   resolution may therefore take another path.
//! * **`http://` only** (see `core::http_probe`).

use std::net::{IpAddr, SocketAddr, TcpStream, UdpSocket};

use socket2::{Domain, Protocol, Socket, Type};
use wifi_wabbit_core::dns_probe::{self, DnsCheck};
use wifi_wabbit_core::http_probe::{self, TIMEOUT};
use wifi_wabbit_core::models::ProbeOutcome;
use wifi_wabbit_core::traits::{ActiveProbe, ProbeReport};

pub struct HttpProbe;

impl ActiveProbe for HttpProbe {
    fn probe(&self, iface: &str, url: &str) -> ProbeOutcome {
        run(Some(iface), url)
    }

    fn probe_report(&self, iface: &str, url: &str) -> ProbeReport {
        let (outcome, dns_ms) = run_report(Some(iface), url);
        ProbeReport { outcome, dns_ms }
    }

    fn dns_check_with(
        &self,
        iface: &str,
        servers: &[IpAddr],
        domain: &str,
        opts: dns_probe::DnsOptions,
    ) -> DnsCheck {
        dns_probe::run_ips_opts(&|addr| udp(addr, Some(iface)), servers, domain, opts)
    }
}

/// UDP socket to a DNS server, bound to the adapter like the TCP connection of the HTTP check.
fn udp(server: SocketAddr, iface: Option<&str>) -> std::io::Result<UdpSocket> {
    let s = Socket::new(
        Domain::for_address(server),
        Type::DGRAM,
        Some(Protocol::UDP),
    )?;
    if let Some(i) = iface {
        s.bind_device(Some(i.as_bytes()))?;
    }
    s.connect(&server.into())?;
    Ok(s.into())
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

/// Like [`run`], plus how long the name resolution took (see `core::http_probe::run_report`).
pub fn run_report(iface: Option<&str>, url: &str) -> (ProbeOutcome, Option<u32>) {
    http_probe::run_report(&|addr| connect(addr, iface), url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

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
    fn udp_socket_bound_to_loopback_talks_to_a_local_server() {
        // SO_BINDTODEVICE on "lo" (root or kernel ≥ 5.7), like the TCP test below.
        let srv = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = srv.local_addr().unwrap();
        thread::spawn(move || {
            let mut b = [0u8; 64];
            if let Ok((n, from)) = srv.recv_from(&mut b) {
                let _ = srv.send_to(&b[..n], from);
            }
        });
        let s = udp(addr, Some("lo")).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        s.send(b"ping").unwrap();
        let mut b = [0u8; 64];
        let n = s.recv(&mut b).unwrap();
        assert_eq!(&b[..n], b"ping");
        // an interface that does not exist is an error, never an unbound socket
        assert!(udp(addr, Some("does-not-exist0")).is_err());
    }

    #[test]
    fn end_to_end_bound_to_loopback() {
        // SO_BINDTODEVICE on "lo" (root or kernel ≥ 5.7)
        let p = serve_once_host(b"HTTP/1.1 204 No Content\r\n\r\n");
        let o = run(Some("lo"), &format!("http://127.0.0.1:{p}/generate_204"));
        assert!(o.is_ok(), "{o:?}");
        // unbound works as well
        let p = serve_once_host(b"HTTP/1.1 204 No Content\r\n\r\n");
        assert!(run(None, &format!("http://127.0.0.1:{p}/generate_204")).is_ok());
    }

    #[test]
    fn the_trait_hands_the_dns_time_through() {
        let p = serve_once_host(b"HTTP/1.1 204 No Content\r\n\r\n");
        let r: ProbeReport =
            HttpProbe.probe_report("lo", &format!("http://localhost:{p}/generate_204"));
        assert!(r.outcome.is_ok(), "{r:?}");
        assert!(r.dns_ms.is_some(), "{r:?}");
    }

    #[test]
    fn an_unknown_interface_is_a_refusal_not_a_measurement() {
        let p = serve_once_host(b"HTTP/1.1 204 No Content\r\n\r\n");
        let o = run(
            Some("nonexistent0"),
            &format!("http://127.0.0.1:{p}/generate_204"),
        );
        assert!(!o.is_ok(), "{o:?}");
    }
}
