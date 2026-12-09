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
    /// Length of the network prefix (`/24` = 24).
    pub prefix_len: u8,
    /// `IFA_F_SECONDARY` set (not the interface's primary address).
    pub secondary: bool,
    /// Remaining valid lifetime in seconds; `None` = infinite (static, or an infinite lease).
    pub valid_secs: Option<u32>,
    /// Time of the last lifetime update, 1/100 s since boot.
    pub tstamp_cs: Option<u32>,
}

impl Addr4 {
    /// The prefix as a netmask (`/24` → `255.255.255.0`).
    pub fn netmask(&self) -> Ipv4Addr {
        let bits = u32::from(self.prefix_len.min(32));
        Ipv4Addr::from(u32::MAX.checked_shl(32 - bits).unwrap_or(0))
    }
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
            IFA_LOCAL => {
                local = a
                    .data
                    .get(..4)
                    .and_then(|b| <[u8; 4]>::try_from(b).ok())
                    .map(Ipv4Addr::from)
            }
            IFA_ADDRESS => {
                address = a
                    .data
                    .get(..4)
                    .and_then(|b| <[u8; 4]>::try_from(b).ok())
                    .map(Ipv4Addr::from)
            }
            IFA_FLAGS => flags = a.u32().unwrap_or(hdr_flags),
            IFA_CACHEINFO if a.data.len() >= 16 => {
                // struct ifa_cacheinfo { prefered, valid, cstamp, tstamp }
                let word = |i: usize| {
                    u32::from_ne_bytes(a.data[i * 4..i * 4 + 4].try_into().unwrap_or([0; 4]))
                };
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
    Some(Addr4 {
        ifindex,
        addr,
        prefix_len: payload[1],
        secondary: flags & IFA_F_SECONDARY != 0,
        valid_secs,
        tstamp_cs: tstamp,
    })
}

/// All messages of a dump reply → addresses.
pub fn parse_dump(buf: &[u8]) -> Vec<Addr4> {
    messages(buf)
        .filter(|m| m.ty == RTM_NEWADDR)
        .filter_map(|m| parse_newaddr(m.payload))
        .collect()
}

/// Time since boot in 1/100 s (same clock family as the kernel's address timestamps).
#[cfg(target_os = "linux")]
pub fn uptime_cs() -> Option<u64> {
    let ts = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    Some(ts.tv_sec as u64 * 100 + ts.tv_nsec as u64 / 10_000_000)
}

/// Dumps all IPv4 addresses of the system (no root needed).
#[cfg(target_os = "linux")]
pub fn dump_ipv4() -> std::io::Result<Vec<Addr4>> {
    const RTM_GETADDR: u16 = 22;
    // ifaddrmsg(family = AF_INET), rest zero
    let msgs = crate::netlink::dump_raw(
        libc::NETLINK_ROUTE,
        RTM_GETADDR,
        &[AF_INET, 0, 0, 0, 0, 0, 0, 0],
    )?;
    Ok(msgs
        .iter()
        .filter(|(ty, _)| *ty == RTM_NEWADDR)
        .filter_map(|(_, p)| parse_newaddr(p))
        .collect())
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

    #[test]
    fn prefix_becomes_netmask() {
        let mask = |p: u8| {
            let mut a = parse_newaddr(&newaddr(1, [10, 0, 0, 5], 100, 1, 0)).unwrap();
            a.prefix_len = p;
            a.netmask()
        };
        assert_eq!(mask(24), Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(mask(8), Ipv4Addr::new(255, 0, 0, 0));
        assert_eq!(mask(31), Ipv4Addr::new(255, 255, 255, 254));
        assert_eq!(mask(32), Ipv4Addr::new(255, 255, 255, 255));
        assert_eq!(mask(0), Ipv4Addr::new(0, 0, 0, 0));
        assert_eq!(mask(99), Ipv4Addr::new(255, 255, 255, 255), "clamped");
        let a = parse_newaddr(&newaddr(1, [10, 0, 0, 5], 100, 1, 0)).unwrap();
        assert_eq!(a.prefix_len, 24, "taken from ifaddrmsg");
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
        assert!(
            parse_newaddr(&newaddr(2, [10, 0, 0, 3], 100, 5, IFA_F_SECONDARY))
                .unwrap()
                .secondary
        );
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
        let lo = all
            .iter()
            .find(|a| a.addr == Ipv4Addr::LOCALHOST)
            .expect("127.0.0.1 on lo");
        assert_eq!(lo.valid_secs, None); // loopback is permanent
        assert!(uptime_cs().unwrap() > 0);
    }
}
