//! Interface info from `/sys` and `/proc` as well as `getifaddrs`.
//! The text parsers are pure functions (testable with sample texts).

use std::ffi::CStr;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

use wifi_wabbit_core::models::AdapterKind;

/// Protection against path tricks: interface names end up in `/sys/class/net/<name>/…`.
pub fn valid_iface(name: &str) -> bool {
    !name.is_empty()
        && name.len() < 16 // IFNAMSIZ
        && name != "."
        && name != ".."
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '@'))
}

fn sys(iface: &str, rest: &str) -> Option<String> {
    if !valid_iface(iface) {
        return None;
    }
    std::fs::read_to_string(Path::new("/sys/class/net").join(iface).join(rest))
        .ok()
        .map(|s| s.trim().to_string())
}

pub fn ifindex(iface: &str) -> Option<u32> {
    sys(iface, "ifindex")?.parse().ok()
}

pub fn mac(iface: &str) -> Option<String> {
    sys(iface, "address").map(|s| s.to_lowercase())
}

/// Cumulative counter from `/sys/class/net/<if>/statistics/<name>`.
pub fn stat(iface: &str, name: &str) -> Option<u64> {
    sys(iface, &format!("statistics/{name}"))?.parse().ok()
}

pub fn driver(iface: &str) -> Option<String> {
    if !valid_iface(iface) {
        return None;
    }
    let p = std::fs::read_link(
        Path::new("/sys/class/net")
            .join(iface)
            .join("device/driver"),
    )
    .ok()?;
    p.file_name().map(|n| n.to_string_lossy().into_owned())
}

/// USB stick? The resolved `device` path then contains `/usb<N>/`.
pub fn kind_from_device_path(p: &str) -> AdapterKind {
    if p.contains("/usb") {
        AdapterKind::UsbExternal
    } else {
        AdapterKind::Internal
    }
}

pub fn adapter_kind(iface: &str) -> AdapterKind {
    if !valid_iface(iface) {
        return AdapterKind::Unknown;
    }
    match std::fs::canonicalize(Path::new("/sys/class/net").join(iface).join("device")) {
        Ok(p) => kind_from_device_path(&p.to_string_lossy()),
        Err(_) => AdapterKind::Unknown,
    }
}

// ───────────────────────── Text-Parser ─────────────────────────

/// `/proc/net/route`: default gateways (destination 0.0.0.0, flag RTF_GATEWAY) of the interface.
/// The hex addresses are in host byte order.
pub fn parse_proc_route(text: &str, iface: &str) -> Vec<IpAddr> {
    let mut out = Vec::new();
    for l in text.lines().skip(1) {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 4 || f[0] != iface {
            continue;
        }
        let (Ok(dest), Ok(gw), Ok(flags)) = (
            u32::from_str_radix(f[1], 16),
            u32::from_str_radix(f[2], 16),
            u32::from_str_radix(f[3], 16),
        ) else {
            continue;
        };
        if dest == 0 && flags & 0x2 != 0 && gw != 0 {
            let ip = IpAddr::V4(Ipv4Addr::from(gw.to_ne_bytes()));
            if !out.contains(&ip) {
                out.push(ip);
            }
        }
    }
    out
}

/// `/proc/net/if_inet6`: `<32 Hex> <ifindex> <prefix> <scope> <flags> <name>`.
pub fn parse_if_inet6(text: &str, iface: &str) -> Vec<Ipv6Addr> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 6 || f[5] != iface || f[0].len() != 32 {
                return None;
            }
            let mut b = [0u8; 16];
            for (i, byte) in b.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&f[0][i * 2..i * 2 + 2], 16).ok()?;
            }
            Some(Ipv6Addr::from(b))
        })
        .collect()
}

/// `nameserver` lines (zone suffix `%if` is cut off).
pub fn parse_resolv(text: &str) -> Vec<IpAddr> {
    text.lines()
        .filter_map(|l| {
            let l = l.split('#').next()?.trim();
            let v = l.strip_prefix("nameserver")?.trim();
            v.split('%').next()?.parse().ok()
        })
        .collect()
}

pub fn gateways(iface: &str) -> Vec<IpAddr> {
    std::fs::read_to_string("/proc/net/route")
        .map(|t| parse_proc_route(&t, iface))
        .unwrap_or_default()
}

pub fn ipv6_addrs(iface: &str) -> Vec<Ipv6Addr> {
    std::fs::read_to_string("/proc/net/if_inet6")
        .map(|t| parse_if_inet6(&t, iface))
        .unwrap_or_default()
}

/// System-wide DNS servers. If `/etc/resolv.conf` points only to a local
/// stub (systemd-resolved: 127.0.0.53), the real upstream servers from
/// `/run/systemd/resolve/resolv.conf` are used instead – if present.
/// Per-interface DNS (resolved/NetworkManager) is therefore **not** covered.
pub fn dns_servers() -> Vec<IpAddr> {
    let main = std::fs::read_to_string("/etc/resolv.conf")
        .map(|t| parse_resolv(&t))
        .unwrap_or_default();
    if !main.is_empty()
        && main.iter().all(|ip| ip.is_loopback())
        && let Ok(t) = std::fs::read_to_string("/run/systemd/resolve/resolv.conf")
    {
        let up = parse_resolv(&t);
        if !up.is_empty() {
            return up;
        }
    }
    main
}

/// All IPv4 addresses (address, netmask) of the interface via `getifaddrs`.
pub fn ipv4_addrs(iface: &str) -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    let mut found = Vec::new();
    // SAFETY: getifaddrs fills a linked list that we only read and
    // then free with freeifaddrs; pointers are checked for null before
    // dereferencing, `sa_family` determines the cast to sockaddr_in.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return found;
        }
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            if !ifa.ifa_addr.is_null()
                && (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET
                && CStr::from_ptr(ifa.ifa_name).to_bytes() == iface.as_bytes()
            {
                let ip = u32::from_be(
                    (*(ifa.ifa_addr as *const libc::sockaddr_in))
                        .sin_addr
                        .s_addr,
                );
                let mask = if ifa.ifa_netmask.is_null() {
                    0
                } else {
                    u32::from_be(
                        (*(ifa.ifa_netmask as *const libc::sockaddr_in))
                            .sin_addr
                            .s_addr,
                    )
                };
                found.push((Ipv4Addr::from(ip), Ipv4Addr::from(mask)));
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(head);
    }
    found
}

/// First (primary) IPv4 address and netmask of the interface.
pub fn ipv4_of(iface: &str) -> Option<(Ipv4Addr, Ipv4Addr)> {
    ipv4_addrs(iface).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_adressen_loopback() {
        // `lo` always carries 127.0.0.1/8; an unknown interface has none.
        let lo = ipv4_addrs("lo");
        assert!(
            lo.contains(&(Ipv4Addr::new(127, 0, 0, 1), Ipv4Addr::new(255, 0, 0, 0))),
            "{lo:?}"
        );
        assert_eq!(ipv4_of("lo"), lo.first().copied());
        assert!(ipv4_addrs("does-not-exist0").is_empty());
    }

    #[test]
    fn iface_namen_validierung() {
        assert!(valid_iface("wlan0"));
        assert!(valid_iface("wlp3s0"));
        assert!(valid_iface("wlx00c0ca123456"));
        for bad in [
            "",
            ".",
            "..",
            "../etc",
            "a/b",
            "wlan0\0",
            "this_name_is_way_too_long",
            "a b",
        ] {
            assert!(!valid_iface(bad), "{bad:?}");
        }
        assert_eq!(stat("../../etc", "x"), None);
    }

    #[test]
    fn gateway_aus_proc_net_route() {
        let t = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
                 wlan0\t00000000\t0100A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
                 wlan0\t0000A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0\n\
                 eth0\t00000000\t0100000A\t0003\t0\t0\t100\t00000000\t0\t0\t0\n";
        // Only on little-endian hosts does 0100A8C0 correspond to the address 192.168.0.1
        if cfg!(target_endian = "little") {
            assert_eq!(
                parse_proc_route(t, "wlan0"),
                vec![IpAddr::V4(Ipv4Addr::new(192, 168, 0, 1))]
            );
            assert_eq!(
                parse_proc_route(t, "eth0"),
                vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]
            );
        }
        assert!(parse_proc_route(t, "wlan1").is_empty());
        assert!(parse_proc_route("", "wlan0").is_empty());
    }

    #[test]
    fn ipv6_aus_if_inet6() {
        let t = "fe80000000000000021122fffe334455 03 40 20 80 wlan0\n\
                 20010db8000000000000000000000042 03 40 00 80 wlan0\n\
                 00000000000000000000000000000001 01 80 10 80 lo\n";
        let v = parse_if_inet6(t, "wlan0");
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].to_string(), "fe80::211:22ff:fe33:4455");
        assert_eq!(v[1].to_string(), "2001:db8::42");
        assert_eq!(parse_if_inet6("too short 1 2 3 4 wlan0", "wlan0").len(), 0);
    }

    #[test]
    fn resolv_conf() {
        let t = "# comment\nnameserver 192.168.0.53  # internal\nnameserver fe80::1%wlan0\nsearch corp.example\nnameserver broken\n";
        let v = parse_resolv(t);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].to_string(), "192.168.0.53");
        assert_eq!(v[1].to_string(), "fe80::1");
    }

    #[test]
    fn usb_erkennung_aus_geraetepfad() {
        use AdapterKind::*;
        assert_eq!(
            kind_from_device_path("/sys/devices/pci0000:00/0000:00:14.3"),
            Internal
        );
        assert_eq!(
            kind_from_device_path("/sys/devices/pci0000:00/0000:00:14.0/usb1/1-1/1-1:1.0"),
            UsbExternal
        );
        assert_eq!(
            kind_from_device_path(
                "/sys/devices/platform/soc/fe300000.mmcnr/mmc_host/mmc1/mmc1:0001/mmc1:0001:1"
            ),
            Internal
        );
    }

    #[test]
    fn loopback_aus_dem_echten_system() {
        assert_eq!(
            ipv4_of("lo"),
            Some((Ipv4Addr::LOCALHOST, Ipv4Addr::new(255, 0, 0, 0)))
        );
        assert_eq!(ipv4_of("no-such-iface"), None);
        assert!(stat("lo", "rx_bytes").is_some());
        assert_eq!(ifindex("lo"), Some(1));
        assert_eq!(adapter_kind("no-such-iface"), AdapterKind::Unknown);
    }
}
