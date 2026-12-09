//! `LinkProperties` and `DhcpInfo` of the Wi-Fi network → the details card.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use wifi_wabbit_core::models::NetworkDetails;
use wifi_wabbit_core::text::mask_userinfo;

use crate::notes;
use crate::util::{ipv4_from_le_int, parse_ip, prefix_to_mask};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawProxy {
    /// `ProxyInfo.getHost()`; empty for a PAC-only setting.
    pub host: String,
    pub port: i32,
    /// `ProxyInfo.getPacFileUrl()`; empty if none.
    pub pac_url: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawRoute {
    pub is_default: bool,
    /// `RouteInfo.getGateway().getHostAddress()`, `None` for an on-link route.
    pub gateway: Option<String>,
}

/// The parts of one `android.net.LinkProperties` that are used.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawLink {
    pub iface: Option<String>,
    /// `(host address, prefix length)` of every `LinkAddress`.
    pub addresses: Vec<(String, u32)>,
    pub routes: Vec<RawRoute>,
    pub dns: Vec<String>,
    /// `getDhcpServerAddress()` (API 30+).
    pub dhcp_server: Option<String>,
    /// `getHttpProxy()`; `None` = no proxy set.
    pub proxy: Option<RawProxy>,
}

/// `WifiManager.getDhcpInfo()` (deprecated, but still the only public lease length).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawDhcp {
    pub server: i32,
    pub lease_secs: i32,
}

pub fn ipv4_list(link: &RawLink) -> Vec<Ipv4Addr> {
    link.addresses
        .iter()
        .filter_map(|(a, _)| match parse_ip(a)? {
            IpAddr::V4(v) => Some(v),
            _ => None,
        })
        .collect()
}

pub fn ipv6_list(link: &RawLink) -> Vec<Ipv6Addr> {
    link.addresses
        .iter()
        .filter_map(|(a, _)| match parse_ip(a)? {
            IpAddr::V6(v) => Some(v),
            _ => None,
        })
        .collect()
}

fn proxy_text(p: &RawProxy) -> Option<String> {
    let pac = p.pac_url.trim();
    if !pac.is_empty() {
        return Some(format!("PAC {}", mask_userinfo(pac)));
    }
    let host = p.host.trim();
    (!host.is_empty()).then(|| {
        if p.port > 0 {
            format!("{}:{}", mask_userinfo(host), p.port)
        } else {
            mask_userinfo(host)
        }
    })
}

/// `link` = what `LinkProperties` said (`None` = could not be read); `dhcp` likewise.
pub fn details(link: Option<&RawLink>, dhcp: Option<RawDhcp>) -> NetworkDetails {
    let mut d = NetworkDetails {
        mac: notes::MAC_HIDDEN.into(),
        ..Default::default()
    };

    if let Some(l) = link {
        d.ipv4 = ipv4_list(l);
        d.ipv6 = ipv6_list(l);
        d.subnet_mask = l
            .addresses
            .iter()
            .find(|(a, _)| matches!(parse_ip(a), Some(IpAddr::V4(_))))
            .and_then(|(_, p)| prefix_to_mask(*p));
        d.gateways = l
            .routes
            .iter()
            .filter(|r| r.is_default)
            .filter_map(|r| parse_ip(r.gateway.as_deref()?))
            .filter(|g| !g.is_unspecified())
            .collect();
        d.dns = l.dns.iter().filter_map(|a| parse_ip(a)).collect();
        // Three-valued: a readable LinkProperties without a proxy really means "none".
        d.proxy = Some(l.proxy.as_ref().and_then(proxy_text));
        d.proxy_note = Some(format!(
            "{} {}",
            notes::proxy(l.proxy.is_some()),
            notes::wpad()
        ));
    } else {
        d.proxy_note = Some(format!("{} {}", notes::proxy_unreadable(), notes::wpad()));
    }

    let server = link
        .and_then(|l| l.dhcp_server.as_deref())
        .and_then(parse_ip)
        .or_else(|| {
            dhcp.and_then(|x| ipv4_from_le_int(x.server))
                .map(IpAddr::V4)
        });
    d.dhcp_server = server;
    // A DHCP server that answered proves DHCP. Without one, a static address is just as possible.
    d.dhcp_enabled = server.map(|_| true);
    d.dhcp_note = Some(notes::dhcp(
        server.is_some(),
        dhcp.map(|x| x.lease_secs).filter(|s| *s > 0),
    ));
    // `wpad` stays `None` (not measurable): Android gives no access to DHCP option 252.
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> RawLink {
        RawLink {
            iface: Some("wlan0".into()),
            addresses: vec![
                ("fe80::2%wlan0".into(), 64),
                ("192.168.10.23".into(), 24),
                ("2001:db8::7".into(), 64),
            ],
            routes: vec![
                RawRoute {
                    is_default: false,
                    gateway: None,
                },
                RawRoute {
                    is_default: true,
                    gateway: Some("192.168.10.1".into()),
                },
                RawRoute {
                    is_default: true,
                    gateway: Some("fe80::1%wlan0".into()),
                },
                RawRoute {
                    is_default: true,
                    gateway: Some("0.0.0.0".into()),
                },
            ],
            dns: vec!["192.168.10.1".into(), "8.8.8.8".into(), "nonsense".into()],
            dhcp_server: Some("192.168.10.1".into()),
            proxy: None,
        }
    }

    #[test]
    fn addresses_gateways_and_dns() {
        let d = details(Some(&link()), None);
        assert_eq!(d.ipv4, [Ipv4Addr::new(192, 168, 10, 23)]);
        assert_eq!(
            d.ipv6,
            [
                "fe80::2".parse::<Ipv6Addr>().unwrap(),
                "2001:db8::7".parse().unwrap()
            ]
        );
        assert_eq!(d.subnet_mask, Some(Ipv4Addr::new(255, 255, 255, 0)));
        assert_eq!(
            d.gateways,
            [
                "192.168.10.1".parse::<IpAddr>().unwrap(),
                "fe80::1".parse().unwrap()
            ],
            "no unspecified gateway"
        );
        assert_eq!(d.dns.len(), 2, "unparsable entries are left out");
    }

    #[test]
    fn dhcp_from_the_link_properties_or_from_dhcp_info() {
        let d = details(Some(&link()), None);
        assert_eq!(
            (d.dhcp_server, d.dhcp_enabled),
            (Some("192.168.10.1".parse().unwrap()), Some(true))
        );
        let mut l = link();
        l.dhcp_server = None;
        let info = RawDhcp {
            server: i32::from_le_bytes([192, 168, 10, 254]),
            lease_secs: 3600,
        };
        let d = details(Some(&l), Some(info));
        assert_eq!(d.dhcp_server, Some("192.168.10.254".parse().unwrap()));
        assert!(d.dhcp_note.unwrap().contains("3600"));
    }

    #[test]
    fn no_dhcp_server_is_not_proof_of_a_static_address() {
        let mut l = link();
        l.dhcp_server = None;
        let d = details(Some(&l), Some(RawDhcp::default()));
        assert_eq!((d.dhcp_server, d.dhcp_enabled), (None, None));
        assert!(
            d.lease_obtained.is_none() && d.lease_expires.is_none(),
            "Android does not say when a lease began or ends"
        );
    }

    #[test]
    fn proxy_is_three_valued() {
        let mut l = link();
        assert_eq!(
            details(Some(&l), None).proxy,
            Some(None),
            "readable, no proxy: really none"
        );
        assert_eq!(
            details(None, None).proxy,
            None,
            "unreadable: not measurable, never \"none\""
        );
        l.proxy = Some(RawProxy {
            host: "proxy.corp".into(),
            port: 3128,
            pac_url: String::new(),
        });
        assert_eq!(
            details(Some(&l), None).proxy,
            Some(Some("proxy.corp:3128".into()))
        );
        l.proxy = Some(RawProxy {
            host: String::new(),
            port: -1,
            pac_url: "http://user:secret@wpad.corp/proxy.pac".into(),
        });
        let p = details(Some(&l), None).proxy.unwrap().unwrap();
        assert!(p.starts_with("PAC http://") && !p.contains("secret"), "{p}");
    }

    #[test]
    fn wpad_and_mac_are_never_invented() {
        let d = details(Some(&link()), None);
        assert_eq!(d.wpad, None);
        assert!(d.mac.contains("Android"));
    }

    #[test]
    fn everything_unreadable_gives_an_empty_but_honest_card() {
        let d = details(None, None);
        assert!(d.ipv4.is_empty() && d.gateways.is_empty() && d.dns.is_empty());
        assert_eq!((d.dhcp_enabled, d.proxy, d.wpad), (None, None, None));
    }
}
