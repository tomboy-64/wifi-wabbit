//! The active online check, bound to the Wi-Fi network: the socket is attached to it with
//! `android_setsocknetwork` and names are resolved on it with `android_getaddrinfofornetwork`
//! (both NDK, API 23+). Without that binding Android would send the check over mobile data
//! whenever the Wi-Fi network has no validated internet – exactly the case under test.

use std::ffi::CString;
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::os::fd::AsRawFd;
use std::os::raw::{c_char, c_int};
use std::sync::Arc;

use socket2::{Domain, Protocol, Socket, Type};

use wifi_wabbit_core::http_probe::{self, Resolver, TIMEOUT};
use wifi_wabbit_core::models::ProbeOutcome;
use wifi_wabbit_core::traits::{ActiveProbe, ProbeReport};

use crate::addrinfo;
use crate::conn_api::wifi_network;
use crate::jni_util::with_env;
use crate::wifi_api::sdk_int;

#[link(name = "android")]
unsafe extern "C" {
    fn android_setsocknetwork(network: u64, fd: c_int) -> c_int;
    fn android_getaddrinfofornetwork(
        network: u64,
        node: *const c_char,
        service: *const c_char,
        hints: *const libc::addrinfo,
        res: *mut *mut libc::addrinfo,
    ) -> c_int;
}

fn connect(addr: SocketAddr, handle: u64) -> io::Result<TcpStream> {
    let domain = if addr.is_ipv4() {
        Domain::IPV4
    } else {
        Domain::IPV6
    };
    let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
    // SAFETY: valid, open socket; the call only attaches it to a network.
    if unsafe { android_setsocknetwork(handle, sock.as_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    sock.connect_timeout(&addr.into(), TIMEOUT)?;
    Ok(sock.into())
}

fn resolve(handle: u64, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let node = CString::new(host)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "host name with a NUL"))?;
    // SAFETY: an all-zero `addrinfo` is a valid "no preference" hint; the fields below are set.
    let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
    hints.ai_family = libc::AF_UNSPEC;
    hints.ai_socktype = libc::SOCK_STREAM;
    let mut res: *mut libc::addrinfo = std::ptr::null_mut();
    // SAFETY: valid C string and hints; `res` receives a list that is freed below.
    let rc = unsafe {
        android_getaddrinfofornetwork(handle, node.as_ptr(), std::ptr::null(), &hints, &mut res)
    };
    if rc != 0 {
        return Err(io::Error::other(format!("getaddrinfo failed ({rc})")));
    }
    // SAFETY: `res` is the list the call just returned; freed exactly once.
    let addrs = unsafe {
        let a = addrinfo::collect(res, port);
        libc::freeaddrinfo(res);
        a
    };
    if addrs.is_empty() {
        Err(io::Error::other("no address"))
    } else {
        Ok(addrs)
    }
}

pub struct HttpProbe;

impl ActiveProbe for HttpProbe {
    fn probe(&self, iface: &str, url: &str) -> ProbeOutcome {
        self.probe_report(iface, url).outcome
    }

    fn probe_report(&self, _iface: &str, url: &str) -> ProbeReport {
        let handle = with_env(|env, act| {
            let sdk = sdk_int(env)?;
            Ok(wifi_network(env, act, sdk, false)?.map(|n| n.handle))
        });
        let Ok(Some(handle)) = handle else {
            // No Wi-Fi network to bind to: report it as a refused connection rather than
            // quietly using another network.
            return ProbeReport {
                outcome: ProbeOutcome::TcpRefused { duration_ms: 0 },
                dns_ms: None,
            };
        };
        let resolver: Resolver = Arc::new(move |host, port| resolve(handle, host, port));
        let (outcome, dns_ms) =
            http_probe::run_report_with(&|a| connect(a, handle), Some(&resolver), url);
        ProbeReport { outcome, dns_ms }
    }
}
