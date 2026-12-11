//! Active HTTP check bound to the selected adapter. The protocol part is `core::http_probe`;
//! this file opens the socket.
//!
//! * The TCP socket is bound with **`IP_UNICAST_IF`** (`IPV6_UNICAST_IF`): Windows then picks the
//!   route through that interface. Binding to the adapter's source address alone would not do –
//!   with the weak-host model Windows may still send the packet out of another interface.
//!   The index is passed in **network byte order for IPv4** and host order for IPv6.
//! * **DNS runs through the system resolver** and cannot be bound to an interface.
//! * **`http://` only** (see `core::http_probe`).

#![allow(unsafe_code)] // one setsockopt call (IP_UNICAST_IF)

use std::io;
use std::net::{IpAddr, SocketAddr, TcpStream, UdpSocket};
use std::os::windows::io::AsRawSocket;

use socket2::{Domain, Protocol, Socket, Type};
use windows_sys::Win32::Networking::WinSock::{
    IP_UNICAST_IF, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF, SOCKET, setsockopt,
};

use wifi_wabbit_core::dns_probe::{self, DnsCheck};
use wifi_wabbit_core::http_probe::{self, TIMEOUT};
use wifi_wabbit_core::models::ProbeOutcome;
use wifi_wabbit_core::traits::{ActiveProbe, ProbeReport};

use crate::{iphlp, util};

pub struct HttpProbe;

fn bind_to_interface(s: &Socket, ipv6: bool, if_index: u32) -> io::Result<()> {
    let (level, opt) = if ipv6 {
        (IPPROTO_IPV6, IPV6_UNICAST_IF)
    } else {
        (IPPROTO_IP, IP_UNICAST_IF)
    };
    let value = util::unicast_if_value(ipv6, if_index);
    // SAFETY: valid socket handle; `value` is a 4-byte DWORD that lives across the call.
    let rc = unsafe {
        setsockopt(
            s.as_raw_socket() as SOCKET,
            level,
            opt,
            &value as *const u32 as *const u8,
            4,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn connect(addr: SocketAddr, if_index: u32) -> io::Result<TcpStream> {
    let s = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    bind_to_interface(&s, addr.is_ipv6(), if_index)?;
    s.connect_timeout(&addr.into(), TIMEOUT)?;
    Ok(s.into())
}

/// UDP socket to a DNS server, bound to the adapter the same way as the TCP connection.
fn udp(server: SocketAddr, if_index: u32) -> io::Result<UdpSocket> {
    let s = Socket::new(
        Domain::for_address(server),
        Type::DGRAM,
        Some(Protocol::UDP),
    )?;
    bind_to_interface(&s, server.is_ipv6(), if_index)?;
    s.connect(&server.into())?;
    Ok(s.into())
}

fn run_report(iface: &str, url: &str) -> (ProbeOutcome, Option<u32>) {
    // An adapter we cannot resolve is a failure – never a measurement over some other adapter.
    let Some(guid) = util::guid_from_str(iface) else {
        return (ProbeOutcome::TcpRefused { duration_ms: 0 }, None);
    };
    let Ok(if_index) = iphlp::if_index(&guid) else {
        return (ProbeOutcome::TcpRefused { duration_ms: 0 }, None);
    };
    http_probe::run_report(&|addr| connect(addr, if_index), url)
}

impl ActiveProbe for HttpProbe {
    fn probe(&self, iface: &str, url: &str) -> ProbeOutcome {
        run_report(iface, url).0
    }

    fn probe_report(&self, iface: &str, url: &str) -> ProbeReport {
        let (outcome, dns_ms) = run_report(iface, url);
        ProbeReport { outcome, dns_ms }
    }

    fn dns_check_with(
        &self,
        iface: &str,
        servers: &[IpAddr],
        domain: &str,
        opts: dns_probe::DnsOptions,
    ) -> DnsCheck {
        // An adapter we cannot resolve is a failure – never a measurement over some other adapter.
        let Some(guid) = util::guid_from_str(iface) else {
            return DnsCheck::nothing(domain, "adapter not found");
        };
        let Ok(if_index) = iphlp::if_index(&guid) else {
            return DnsCheck::nothing(domain, "adapter not found");
        };
        dns_probe::run_ips_opts(&|addr| udp(addr, if_index), servers, domain, opts)
    }
}
