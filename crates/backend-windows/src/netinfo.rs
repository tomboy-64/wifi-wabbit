//! IP configuration of an adapter from `GetAdaptersAddresses` (addresses, gateways, DNS
//! servers, DHCP server) and `GetAdaptersInfo` (DHCP lease times).
//!
//! Both calls return a linked list in one block of memory. The walkers are `unsafe` (they follow
//! raw pointers the OS wrote) but bounded: a list is cut off after [`MAX_NODES`] entries, so a
//! cyclic or corrupt list cannot hang the program. The tests build such lists in memory.

#![allow(unsafe_code)] // walks the lists GetAdaptersAddresses/GetAdaptersInfo wrote

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use windows_sys::Win32::NetworkManagement::IpHelper::{
    IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_DHCP_ENABLED, IP_ADAPTER_INFO, IP_ADDR_STRING,
};
use windows_sys::Win32::Networking::WinSock::SOCKET_ADDRESS;

use wifi_wabbit_core::models::TimestampMs;

use crate::util::{
    c_chars_to_string, fmt_mac, guid_from_str, same_guid, time_t_to_ms, wide_ptr_to_string,
};

const MAX_NODES: usize = 512;
const AF_INET: u16 = 2;
const AF_INET6: u16 = 23;

/// What Windows knows about one adapter's IP configuration.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AdapterNet {
    /// `{GUID}` as in `AdapterName`.
    pub guid: String,
    pub friendly_name: String,
    pub description: String,
    pub mac: String,
    pub if_index: u32,
    pub ipv4: Vec<(Ipv4Addr, u8)>,
    pub ipv6: Vec<Ipv6Addr>,
    pub gateways: Vec<IpAddr>,
    pub dns: Vec<IpAddr>,
    pub dhcp_enabled: bool,
    pub dhcp_server: Option<IpAddr>,
}

impl AdapterNet {
    pub fn matches(&self, guid: &str) -> bool {
        match (guid_from_str(&self.guid), guid_from_str(guid)) {
            (Some(a), Some(b)) => same_guid(&a, &b),
            _ => self.guid.eq_ignore_ascii_case(guid),
        }
    }
}

/// `/24` → `255.255.255.0`.
pub fn prefix_to_mask(prefix: u8) -> Ipv4Addr {
    let p = u32::from(prefix.min(32));
    Ipv4Addr::from(if p == 0 { 0 } else { u32::MAX << (32 - p) })
}

/// `sockaddr_in` / `sockaddr_in6` bytes → address. Anything else (or too short) ⇒ `None`.
pub fn ip_from_sockaddr(b: &[u8]) -> Option<IpAddr> {
    let family = u16::from_le_bytes(b.get(0..2)?.try_into().ok()?);
    match family {
        AF_INET => Some(IpAddr::V4(Ipv4Addr::from(
            <[u8; 4]>::try_from(b.get(4..8)?).ok()?,
        ))),
        AF_INET6 => Some(IpAddr::V6(Ipv6Addr::from(
            <[u8; 16]>::try_from(b.get(8..24)?).ok()?,
        ))),
        _ => None,
    }
}

/// # Safety
/// `sa.lpSockaddr` is null or points to `sa.iSockaddrLength` readable bytes.
unsafe fn ip_from_socket_address(sa: &SOCKET_ADDRESS) -> Option<IpAddr> {
    if sa.lpSockaddr.is_null() || sa.iSockaddrLength <= 0 || sa.iSockaddrLength > 128 {
        return None;
    }
    // SAFETY: guaranteed by the caller; the length was bounded above.
    let b = unsafe {
        std::slice::from_raw_parts(sa.lpSockaddr as *const u8, sa.iSockaddrLength as usize)
    };
    ip_from_sockaddr(b)
}

/// # Safety
/// `head` is null or the first node of a list returned by `GetAdaptersAddresses` (with
/// `GAA_FLAG_INCLUDE_GATEWAYS`), and the whole block is still alive.
pub unsafe fn parse_addresses(head: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<AdapterNet> {
    let mut out = Vec::new();
    let mut p = head;
    for _ in 0..MAX_NODES {
        // SAFETY: `p` is non-null here (checked below) and points into the live block.
        let Some(a) = (unsafe { p.as_ref() }) else {
            break;
        };
        let mut n = AdapterNet {
            // SAFETY: `AdapterName` is a NUL-terminated ANSI string inside the block.
            guid: if a.AdapterName.is_null() {
                String::new()
            } else {
                String::from_utf8_lossy(
                    unsafe { std::ffi::CStr::from_ptr(a.AdapterName as *const _) }.to_bytes(),
                )
                .into_owned()
            },
            // SAFETY: NUL-terminated UTF-16 strings inside the block (or null).
            friendly_name: unsafe { wide_ptr_to_string(a.FriendlyName) }.unwrap_or_default(),
            description: unsafe { wide_ptr_to_string(a.Description) }.unwrap_or_default(),
            mac: fmt_mac(&a.PhysicalAddress[..(a.PhysicalAddressLength as usize).min(8)]),
            // SAFETY: reading a plain u32 variant of a union.
            if_index: unsafe { a.Anonymous1.Anonymous.IfIndex },
            // SAFETY: as above.
            dhcp_enabled: unsafe { a.Anonymous2.Flags } & IP_ADAPTER_DHCP_ENABLED != 0,
            // SAFETY: `Dhcpv4Server` is a SOCKET_ADDRESS inside the block (empty if none).
            dhcp_server: unsafe { ip_from_socket_address(&a.Dhcpv4Server) },
            ..AdapterNet::default()
        };
        let mut u = a.FirstUnicastAddress;
        for _ in 0..MAX_NODES {
            // SAFETY: list node inside the block, or null.
            let Some(ua) = (unsafe { u.as_ref() }) else {
                break;
            };
            // SAFETY: the address buffer belongs to the node.
            match unsafe { ip_from_socket_address(&ua.Address) } {
                Some(IpAddr::V4(v4)) => n.ipv4.push((v4, ua.OnLinkPrefixLength)),
                Some(IpAddr::V6(v6)) => n.ipv6.push(v6),
                None => {}
            }
            u = ua.Next;
        }
        let mut g = a.FirstGatewayAddress;
        for _ in 0..MAX_NODES {
            // SAFETY: as above.
            let Some(ga) = (unsafe { g.as_ref() }) else {
                break;
            };
            // SAFETY: as above.
            n.gateways
                .extend(unsafe { ip_from_socket_address(&ga.Address) });
            g = ga.Next;
        }
        let mut d = a.FirstDnsServerAddress;
        for _ in 0..MAX_NODES {
            // SAFETY: as above.
            let Some(da) = (unsafe { d.as_ref() }) else {
                break;
            };
            // SAFETY: as above.
            n.dns.extend(unsafe { ip_from_socket_address(&da.Address) });
            d = da.Next;
        }
        out.push(n);
        p = a.Next;
    }
    out
}

// ───────────────────────── DHCP lease ─────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lease {
    pub dhcp_enabled: bool,
    pub server: Option<IpAddr>,
    pub obtained: Option<TimestampMs>,
    pub expires: Option<TimestampMs>,
}

fn parse_v4(s: &str) -> Option<Ipv4Addr> {
    s.trim()
        .parse::<Ipv4Addr>()
        .ok()
        .filter(|a| !a.is_unspecified())
}

/// # Safety
/// `head` is null or the first node of a list returned by `GetAdaptersInfo`, still alive.
pub unsafe fn parse_adapter_info(head: *const IP_ADAPTER_INFO, guid: &str) -> Option<Lease> {
    let want = guid_from_str(guid)?;
    let mut p = head;
    for _ in 0..MAX_NODES {
        // SAFETY: `p` points into the live block, or is null.
        let a = unsafe { p.as_ref() }?;
        if guid_from_str(&c_chars_to_string(&a.AdapterName)).is_some_and(|g| same_guid(&g, &want)) {
            let enabled = a.DhcpEnabled != 0;
            let server: &IP_ADDR_STRING = &a.DhcpServer;
            return Some(Lease {
                dhcp_enabled: enabled,
                server: enabled
                    .then(|| parse_v4(&c_chars_to_string(&server.IpAddress.String)))
                    .flatten()
                    .map(IpAddr::V4),
                obtained: enabled.then(|| time_t_to_ms(a.LeaseObtained)).flatten(),
                expires: enabled.then(|| time_t_to_ms(a.LeaseExpires)).flatten(),
            });
        }
        p = a.Next;
    }
    None
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)] // building FFI structs field by field is clearer here
mod tests {
    use super::*;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        IP_ADAPTER_DNS_SERVER_ADDRESS_XP, IP_ADAPTER_GATEWAY_ADDRESS_LH,
        IP_ADAPTER_UNICAST_ADDRESS_LH,
    };
    use windows_sys::Win32::Networking::WinSock::SOCKADDR;

    const GUID_A: &str = "{3F2504E0-4F89-11D3-9A0C-0305E82C3301}";
    const GUID_B: &str = "{AAAAAAAA-4F89-11D3-9A0C-0305E82C3302}";

    fn sa4(ip: [u8; 4]) -> Vec<u8> {
        let mut v = vec![0u8; 16];
        v[0] = 2;
        v[4..8].copy_from_slice(&ip);
        v
    }

    fn sa6(ip: [u8; 16]) -> Vec<u8> {
        let mut v = vec![0u8; 28];
        v[0] = 23;
        v[8..24].copy_from_slice(&ip);
        v
    }

    fn addr(buf: &[u8]) -> SOCKET_ADDRESS {
        SOCKET_ADDRESS {
            lpSockaddr: buf.as_ptr() as *mut SOCKADDR,
            iSockaddrLength: buf.len() as i32,
        }
    }

    #[test]
    fn socket_addresses_and_masks() {
        assert_eq!(
            ip_from_sockaddr(&sa4([192, 168, 1, 7])),
            Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 7)))
        );
        let v6 = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1);
        assert_eq!(ip_from_sockaddr(&sa6(v6.octets())), Some(IpAddr::V6(v6)));
        assert_eq!(ip_from_sockaddr(&[2, 0, 0]), None); // too short
        assert_eq!(ip_from_sockaddr(&[17, 0, 0, 0, 1, 2, 3, 4]), None); // other family
        assert_eq!(ip_from_sockaddr(&[]), None);
        assert_eq!(prefix_to_mask(24), Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(prefix_to_mask(20), Ipv4Addr::new(255, 255, 240, 0));
        assert_eq!(
            (prefix_to_mask(0), prefix_to_mask(32), prefix_to_mask(99)),
            (
                Ipv4Addr::UNSPECIFIED,
                Ipv4Addr::BROADCAST,
                Ipv4Addr::BROADCAST
            )
        );
    }

    #[test]
    fn adapter_list_is_walked_completely() {
        let (ip4, ip6, gw, dns1, dns2, dhcp) = (
            sa4([192, 168, 1, 7]),
            sa6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 7).octets()),
            sa4([192, 168, 1, 1]),
            sa4([192, 168, 1, 1]),
            sa4([9, 9, 9, 9]),
            sa4([192, 168, 1, 254]),
        );
        let mut u6 = IP_ADAPTER_UNICAST_ADDRESS_LH::default();
        u6.Address = addr(&ip6);
        let mut u4 = IP_ADAPTER_UNICAST_ADDRESS_LH::default();
        u4.Address = addr(&ip4);
        u4.OnLinkPrefixLength = 24;
        u4.Next = &mut u6;
        let mut g = IP_ADAPTER_GATEWAY_ADDRESS_LH::default();
        g.Address = addr(&gw);
        let mut d2 = IP_ADAPTER_DNS_SERVER_ADDRESS_XP::default();
        d2.Address = addr(&dns2);
        let mut d1 = IP_ADAPTER_DNS_SERVER_ADDRESS_XP::default();
        d1.Address = addr(&dns1);
        d1.Next = &mut d2;

        let name_a = std::ffi::CString::new(GUID_A).unwrap();
        let name_b = std::ffi::CString::new(GUID_B).unwrap();
        let friendly: Vec<u16> = "Wi-Fi\0".encode_utf16().collect();
        let descr: Vec<u16> = "Intel(R) Wi-Fi 6 AX201\0".encode_utf16().collect();

        let mut b = IP_ADAPTER_ADDRESSES_LH::default();
        b.AdapterName = name_b.as_ptr() as *mut u8;
        let mut a = IP_ADAPTER_ADDRESSES_LH::default();
        a.AdapterName = name_a.as_ptr() as *mut u8;
        a.FriendlyName = friendly.as_ptr() as *mut u16;
        a.Description = descr.as_ptr() as *mut u16;
        a.PhysicalAddress = [0xa4, 0xc3, 0xf0, 0x11, 0x22, 0x33, 0, 0];
        a.PhysicalAddressLength = 6;
        a.Anonymous1.Anonymous.IfIndex = 12;
        a.Anonymous2.Flags = IP_ADAPTER_DHCP_ENABLED;
        a.Dhcpv4Server = addr(&dhcp);
        a.FirstUnicastAddress = &mut u4;
        a.FirstGatewayAddress = &mut g;
        a.FirstDnsServerAddress = &mut d1;
        a.Next = &mut b;

        // SAFETY: the list lives on this stack frame, every pointer is valid, the list is finite.
        let v = unsafe { parse_addresses(&a) };
        assert_eq!(v.len(), 2);
        let n = &v[0];
        assert!(n.matches("{3f2504e0-4f89-11d3-9a0c-0305e82c3301}") && !n.matches(GUID_B));
        assert_eq!(
            (
                n.friendly_name.as_str(),
                n.description.as_str(),
                n.mac.as_str(),
                n.if_index
            ),
            ("Wi-Fi", "Intel(R) Wi-Fi 6 AX201", "a4:c3:f0:11:22:33", 12)
        );
        assert_eq!(n.ipv4, vec![(Ipv4Addr::new(192, 168, 1, 7), 24)]);
        assert_eq!(n.ipv6, vec![Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 7)]);
        assert_eq!(n.gateways, vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))]);
        assert_eq!(
            n.dns,
            vec![
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
                IpAddr::V4(Ipv4Addr::new(9, 9, 9, 9))
            ]
        );
        assert!(n.dhcp_enabled);
        assert_eq!(
            n.dhcp_server,
            Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 254)))
        );
        // the bare second adapter: nothing invented
        let n = &v[1];
        assert!(
            n.matches(GUID_B) && n.ipv4.is_empty() && n.gateways.is_empty() && n.dns.is_empty()
        );
        assert!(!n.dhcp_enabled && n.dhcp_server.is_none());
        // an empty list
        // SAFETY: null is allowed.
        assert!(unsafe { parse_addresses(std::ptr::null()) }.is_empty());
    }

    #[test]
    fn a_cyclic_list_ends() {
        let mut a = IP_ADAPTER_ADDRESSES_LH::default();
        a.Next = &mut a; // points to itself
        // SAFETY: the node is alive; the walker is bounded, which is exactly what is tested here.
        assert_eq!(unsafe { parse_addresses(&a) }.len(), MAX_NODES);
    }

    fn info(guid: &str, dhcp: u32, server: &str, obtained: i64, expires: i64) -> IP_ADAPTER_INFO {
        let mut i = IP_ADAPTER_INFO::default();
        for (k, c) in guid.bytes().enumerate() {
            i.AdapterName[k] = c as i8;
        }
        i.DhcpEnabled = dhcp;
        for (k, c) in server.bytes().enumerate() {
            i.DhcpServer.IpAddress.String[k] = c as i8;
        }
        i.LeaseObtained = obtained;
        i.LeaseExpires = expires;
        i
    }

    #[test]
    fn lease_comes_from_the_matching_adapter_only() {
        let mut second = info(GUID_A, 1, "192.168.1.254", 1_700_000_000, 1_700_003_600);
        let mut first = info(GUID_B, 1, "10.0.0.1", 5, 6);
        first.Next = &mut second;
        // SAFETY: both nodes live on this frame, the list is finite.
        let l = unsafe { parse_adapter_info(&first, GUID_A) }.unwrap();
        assert_eq!(
            l,
            Lease {
                dhcp_enabled: true,
                server: Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 254))),
                obtained: Some(1_700_000_000_000),
                expires: Some(1_700_003_600_000)
            }
        );
        // SAFETY: as above.
        assert!(
            unsafe { parse_adapter_info(&first, "{00000000-0000-0000-0000-000000000000}") }
                .is_none()
        );
        // SAFETY: as above.
        assert!(unsafe { parse_adapter_info(&first, "not a guid") }.is_none());
    }

    #[test]
    fn static_configuration_is_reported_as_such_without_lease_data() {
        let st = info(GUID_A, 0, "255.255.255.255", 123, 456);
        // SAFETY: single node, no `Next`.
        let l = unsafe { parse_adapter_info(&st, GUID_A) }.unwrap();
        assert_eq!(
            l,
            Lease {
                dhcp_enabled: false,
                server: None,
                obtained: None,
                expires: None
            }
        );
        // DHCP on but the lease has not been filled in (0.0.0.0 / 0): unknown, not 1970
        let blank = info(GUID_A, 1, "0.0.0.0", 0, 0);
        // SAFETY: as above.
        let l = unsafe { parse_adapter_info(&blank, GUID_A) }.unwrap();
        assert_eq!(
            l,
            Lease {
                dhcp_enabled: true,
                server: None,
                obtained: None,
                expires: None
            }
        );
    }
}
