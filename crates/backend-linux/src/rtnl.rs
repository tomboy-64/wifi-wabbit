//! IPv4 address lifetimes straight from the kernel (`RTM_GETADDR`, NETLINK_ROUTE).
//!
//! Why: the DHCP lease lives in a client (NetworkManager, networkd, dhcpcd, …)
//! whose files and tools differ per distribution. The *address* the client
//! installed, however, carries the lease in the kernel: a DHCP client sets a
//! finite `valid_lft` (= remaining lease time) and refreshes it on renewal,
//! while a static address is `forever`. That works without root and without
//! knowing the client. Same data as `ip -s addr`.
//!
//! * `valid_secs` – **remaining** lifetime at dump time (`None` = forever).
//! * `tstamp_cs`  – when the lifetime was last set (≈ last grant/renewal), in
//!   1/100 s since boot (kernel `jiffies`, no suspend time).
//!
//! The parser is pure (testable without a socket); only [`dump_ipv4`] and
//! [`uptime_cs`] touch the system.

use std::net::Ipv4Addr;

use crate::netlink::{attrs, messages};

const RTM_NEWADDR: u16 = 20;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const IFA_CACHEINFO: u16 = 6;
const IFA_FLAGS: u16 = 8;
const IFA_F_SECONDARY: u32 = 0x01;
const INFINITY_LIFE_TIME: u32 = u32::MAX;
const IFADDRMSG_LEN: usize = 8;
const AF_INET: u8 = 2;

/// One IPv4 address of an interface with its lifetime information.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Addr4 {
    pub ifindex: u32,
    pub addr: Ipv4Addr,
    /// `IFA_F_SECONDARY` set (not the interface's primary address).
    pub secondary: bool,
    /// Remaining valid lifetime in seconds; `None` = infinite (static, or an infinite lease).
    pub valid_secs: Option<u32>,
    /// Time of the last lifetime update, 1/100 s since boot.
    pub tstamp_cs: Option<u32>,
}

/// Payload of one `RTM_NEWADDR` message (`struct ifaddrmsg` + attributes).
pub fn parse_newaddr(payload: &[u8]) -> Option<Addr4> {
    if payload.len() < IFADDRMSG_LEN || payload[0] != AF_INET {
        return None;
    }
    let hdr_flags = u32::from(payload[2]);
    let ifindex = u32::from_ne_bytes(payload[4..8].try_into().ok()?);
    let list = &payload[IFADDRMSG_LEN..];

    let mut local = None;
    let mut address = None;
    let mut flags = hdr_flags;
    let mut valid = None;
    let mut tstamp = None;
    for a in attrs(list) {
        match a.ty {
            IFA_LOCAL => local = a.data.get(..4).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(Ipv4Addr::from),
            IFA_ADDRESS => address = a.data.get(..4).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(Ipv4Addr::from),
            IFA_FLAGS => flags = a.u32().unwrap_or(hdr_flags),
            IFA_CACHEINFO if a.data.len() >= 16 => {
                // struct ifa_cacheinfo { prefered, valid, cstamp, tstamp }
                let word = |i: usize| u32::from_ne_bytes(a.data[i * 4..i * 4 + 4].try_into().unwrap_or([0; 4]));
                valid = Some(word(1));
                tstamp = Some(word(3));
            }
            _ => {}
        }
    }
    // For IPv4, IFA_LOCAL is the own address (IFA_ADDRESS is the peer on point-to-point links).
    let addr = local.or(address)?;
    // A finite lifetime is what a lease-managing client sets; 0xffffffff = forever.
    let valid_secs = valid.filter(|v| *v != INFINITY_LIFE_TIME);
    Some(Addr4 { ifindex, addr, secondary: flags & IFA_F_SECONDARY != 0, valid_secs, tstamp_cs: tstamp })
}

/// All messages of a dump reply → addresses.
pub fn parse_dump(buf: &[u8]) -> Vec<Addr4> {
    messages(buf).filter(|m| m.ty == RTM_NEWADDR).filter_map(|m| parse_newaddr(m.payload)).collect()
}

/// Time since boot in 1/100 s (same clock family as the kernel's address timestamps).
#[cfg(target_os = "linux")]
pub fn uptime_cs() -> Option<u64> {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: valid pointer to a timespec, CLOCK_MONOTONIC is always supported.
    let r = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (r == 0).then(|| ts.tv_sec as u64 * 100 + ts.tv_nsec as u64 / 10_000_000)
}

/// Dumps all IPv4 addresses of the system (no root needed).
#[cfg(target_os = "linux")]
pub fn dump_ipv4() -> std::io::Result<Vec<Addr4>> {
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    const RTM_GETADDR: u16 = 22;
    const NLMSG_DONE: u16 = 3;
    const NLMSG_ERROR: u16 = 2;
    const NLM_F_REQUEST: u16 = 0x1;
    const NLM_F_DUMP: u16 = 0x300;

    fn cvt(r: libc::c_int) -> io::Result<libc::c_int> {
        if r < 0 { Err(io::Error::last_os_error()) } else { Ok(r) }
    }

    // SAFETY: plain syscalls with valid arguments; the fd is owned (RAII) at once.
    let fd = cvt(unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_ROUTE) })?;
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut sa: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    sa.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    cvt(unsafe {
        libc::bind(fd.as_raw_fd(), (&sa as *const libc::sockaddr_nl).cast(), size_of::<libc::sockaddr_nl>() as libc::socklen_t)
    })?;
    let tv = libc::timeval { tv_sec: 2, tv_usec: 0 };
    cvt(unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&tv as *const libc::timeval).cast(),
            size_of::<libc::timeval>() as libc::socklen_t,
        )
    })?;

    // nlmsghdr + ifaddrmsg(family = AF_INET)
    let seq = 0x5741_4252u32; // "WABR": ours alone on a fresh socket
    let mut req = Vec::with_capacity(24);
    req.extend_from_slice(&24u32.to_ne_bytes());
    req.extend_from_slice(&RTM_GETADDR.to_ne_bytes());
    req.extend_from_slice(&(NLM_F_REQUEST | NLM_F_DUMP).to_ne_bytes());
    req.extend_from_slice(&seq.to_ne_bytes());
    req.extend_from_slice(&0u32.to_ne_bytes());
    req.extend_from_slice(&[AF_INET, 0, 0, 0, 0, 0, 0, 0]);
    let n = unsafe { libc::send(fd.as_raw_fd(), req.as_ptr().cast(), req.len(), 0) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }

    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        let chunk = &buf[..n as usize];
        for m in messages(chunk) {
            match m.ty {
                NLMSG_DONE => return Ok(out),
                NLMSG_ERROR => {
                    let errno = m.payload.get(..4).map(|b| i32::from_ne_bytes(b.try_into().unwrap_or([0; 4]))).unwrap_or(-libc::EPROTO);
                    return if errno == 0 { Ok(out) } else { Err(io::Error::from_raw_os_error(-errno)) };
                }
                _ => {}
            }
        }
        out.extend(parse_dump(chunk));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netlink::{put_attr, put_u32};

    const IFA_F_PERMANENT: u32 = 0x80;

    fn msg(ty: u16, payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&((16 + payload.len()) as u32).to_ne_bytes());
        v.extend_from_slice(&ty.to_ne_bytes());
        v.extend_from_slice(&2u16.to_ne_bytes());
        v.extend_from_slice(&1u32.to_ne_bytes());
        v.extend_from_slice(&0u32.to_ne_bytes());
        v.extend_from_slice(payload);
        while v.len() % 4 != 0 {
            v.push(0);
        }
        v
    }

    fn newaddr(ifindex: u32, ip: [u8; 4], valid: u32, tstamp: u32, flags: u32) -> Vec<u8> {
        let mut p = vec![AF_INET, 24, flags as u8, 0];
        p.extend_from_slice(&ifindex.to_ne_bytes());
        put_attr(&mut p, IFA_ADDRESS, &ip);
        put_attr(&mut p, IFA_LOCAL, &ip);
        let mut ci = Vec::new();
        for w in [valid, valid, tstamp, tstamp] {
            ci.extend_from_slice(&w.to_ne_bytes());
        }
        put_attr(&mut p, IFA_CACHEINFO, &ci);
        put_u32(&mut p, IFA_FLAGS, flags);
        p
    }

    #[test]
    fn dhcp_like_address_has_finite_lifetime() {
        let a = parse_newaddr(&newaddr(3, [192, 168, 1, 50], 43_000, 123_456, 0)).unwrap();
        assert_eq!(a.ifindex, 3);
        assert_eq!(a.addr, Ipv4Addr::new(192, 168, 1, 50));
        assert_eq!(a.valid_secs, Some(43_000));
        assert_eq!(a.tstamp_cs, Some(123_456));
        assert!(!a.secondary);
    }

    #[test]
    fn static_address_is_forever() {
        let a = parse_newaddr(&newaddr(2, [10, 0, 0, 2], u32::MAX, 5, IFA_F_PERMANENT)).unwrap();
        assert_eq!(a.valid_secs, None);
    }

    #[test]
    fn secondary_flag_and_garbage() {
        assert!(parse_newaddr(&newaddr(2, [10, 0, 0, 3], 100, 5, IFA_F_SECONDARY)).unwrap().secondary);
        assert!(parse_newaddr(&[]).is_none());
        assert!(parse_newaddr(&[10, 0, 0, 0, 0, 0, 0, 0]).is_none()); // AF_INET6 = 10
        // header without any attribute: no address
        assert!(parse_newaddr(&[AF_INET, 24, 0, 0, 1, 0, 0, 0]).is_none());
    }

    #[test]
    fn dump_skips_done_and_foreign_messages() {
        let mut buf = msg(RTM_NEWADDR, &newaddr(3, [192, 168, 1, 50], 100, 1, 0));
        buf.extend(msg(RTM_NEWADDR, &newaddr(4, [10, 1, 1, 1], 200, 2, 0)));
        buf.extend(msg(99, &[0; 8]));
        buf.extend(msg(3, &[0; 4])); // NLMSG_DONE
        let v = parse_dump(&buf);
        assert_eq!(v.iter().map(|a| a.ifindex).collect::<Vec<_>>(), vec![3, 4]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn real_kernel_knows_loopback() {
        let all = dump_ipv4().expect("RTM_GETADDR dump");
        let lo = all.iter().find(|a| a.addr == Ipv4Addr::LOCALHOST).expect("127.0.0.1 on lo");
        assert_eq!(lo.valid_secs, None); // loopback is permanent
        assert!(uptime_cs().unwrap() > 0);
    }
}
