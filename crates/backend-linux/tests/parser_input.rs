//! The parsers of what the kernel and the system files hand over – netlink messages and attributes,
//! nl80211, sock_diag, rtnetlink, `/proc`, `resolv.conf`, DHCP lease files, proxy settings – are
//! fed with generated input: no panic, whatever arrives. A release build aborts the whole
//! program on a panic.
//!
//! The input is generated from a fixed seed (the same on every run, no extra crate); tests build
//! with overflow checks, so an unchecked calculation fails here although the release build would
//! only wrap. For a longer run: `WABBIT_FUZZ_N=2000000 cargo test -p wifi-wabbit-backend-linux
//! --test parser_input`; another sequence: `WABBIT_FUZZ_SEED=<number>`. A failure names the test,
//! the number of the input and the input itself.

#![cfg(target_os = "linux")]

use std::fmt::Debug;
use std::panic::{AssertUnwindSafe, catch_unwind};

use wifi_wabbit_backend_linux::{dhcp, netlink, nl80211, proxy, rtnl, sockdiag, sysnet};

// ───────────────────────── Generator ─────────────────────────

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1) // xorshift must not start at 0
    }
    fn step(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// 0 … n-1
    fn below(&mut self, n: usize) -> usize {
        (self.step() % n.max(1) as u64) as usize
    }
    fn byte(&mut self) -> u8 {
        self.step() as u8
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
    /// Length fields and counts live at these values.
    fn edge(&mut self) -> u8 {
        *self.pick(&[0, 1, 2, 3, 4, 7, 8, 15, 16, 31, 32, 127, 128, 254, 255])
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n)
            .map(|_| {
                if self.below(4) == 0 {
                    self.edge()
                } else {
                    self.byte()
                }
            })
            .collect()
    }
    /// Some of the tokens, one after the other.
    fn text(&mut self, tokens: &[&str], most: usize) -> String {
        let n = self.below(most + 1);
        (0..n).map(|_| *self.pick(tokens)).collect()
    }
}

fn runs() -> u32 {
    std::env::var("WABBIT_FUZZ_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000)
}

fn seed() -> u64 {
    std::env::var("WABBIT_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x5eed)
}

/// Generates `runs()` inputs and calls `run` with each; a panic fails the test and names the input.
fn check<T: Debug>(name: &str, gen_input: impl Fn(&mut Rng) -> T, run: impl Fn(&T)) {
    let mut rng = Rng::new(seed());
    for i in 0..runs() {
        let input = gen_input(&mut rng);
        if catch_unwind(AssertUnwindSafe(|| run(&input))).is_err() {
            panic!(
                "{name}: panic on input #{i} (seed {}): {input:02x?}",
                seed()
            );
        }
    }
}

// ───────────────────────── Netlink ─────────────────────────

/// Attributes (type, length, data) with mostly consistent lengths, nested `depth` levels, and
/// now and then a wrong length or a cut at the end.
fn attributes(r: &mut Rng, depth: u32) -> Vec<u8> {
    // the attribute numbers the parsers look for, and others
    const TYPES: [u16; 24] = [
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 21, 33, 38, 45, 47, 53, 59, 68,
    ];
    let mut v = Vec::new();
    for _ in 0..=r.below(8) {
        let mut ty = if r.below(3) == 0 {
            r.below(300) as u16
        } else {
            *r.pick(&TYPES)
        };
        if r.below(5) == 0 {
            ty |= 0x8000; // NLA_F_NESTED
        }
        let body = if depth > 0 && r.below(2) == 0 {
            attributes(r, depth - 1)
        } else {
            let n = if r.below(5) == 0 {
                usize::from(r.edge())
            } else {
                r.below(40)
            };
            r.bytes(n)
        };
        let mut len = 4 + body.len();
        if r.below(8) == 0 {
            len = r.below(70); // a length that is not the data's
        }
        v.extend((len as u16).to_ne_bytes());
        v.extend(ty.to_ne_bytes());
        v.extend(body);
        while !v.len().is_multiple_of(4) {
            v.push(0);
        }
    }
    if r.below(6) == 0 {
        let cut = r.below(v.len() + 1);
        v.truncate(cut);
    }
    v
}

/// Reads every attribute and what is inside it, in every way the accessors offer.
fn walk(buf: &[u8], depth: u32) {
    for a in netlink::attrs(buf) {
        let _ = (a.u16(), a.u32(), a.i32(), a.u64(), a.cstr(), a.mac());
        if depth > 0 {
            walk(a.data, depth - 1);
        }
    }
}

#[test]
fn netlink_attributes_nested_and_broken() {
    check(
        "netlink attributes",
        |r| {
            let ty = r.below(60) as u16;
            (attributes(r, 3), ty)
        },
        |(attrs, ty)| {
            walk(attrs, 3);
            let _ = netlink::find(attrs, *ty);
        },
    );
}

#[test]
fn netlink_messages_as_random_bytes() {
    check(
        "netlink messages (random bytes)",
        |r| {
            let n = r.below(200);
            r.bytes(n)
        },
        |buf| {
            for m in netlink::messages(buf) {
                walk(m.payload, 2);
            }
        },
    );
}

#[test]
fn netlink_messages_with_consistent_headers() {
    check(
        "netlink messages (consistent headers)",
        |r| {
            let mut buf = Vec::new();
            for _ in 0..=r.below(4) {
                let payload = attributes(r, 2);
                let mut len = 16 + payload.len();
                if r.below(6) == 0 {
                    len -= r.below(payload.len() + 1); // shorter than what follows
                }
                buf.extend((len as u32).to_ne_bytes());
                buf.extend(r.bytes(12));
                buf.extend(payload);
            }
            buf
        },
        |buf| {
            for m in netlink::messages(buf) {
                walk(m.payload, 2);
            }
            let _ = rtnl::parse_dump(buf);
        },
    );
}

// ───────────────────────── nl80211, sock_diag, rtnetlink ─────────────────────────

#[test]
fn nl80211_attribute_lists() {
    check(
        "nl80211",
        |r| attributes(r, 4),
        |attrs| {
            let _ = nl80211::parse_iface(attrs);
            let _ = nl80211::parse_bss(attrs);
            let _ = nl80211::parse_station(attrs);
            let _ = nl80211::parse_wiphy_channels(attrs);
            let _ = nl80211::wiphy_index(attrs);
            let _ = nl80211::parse_reg_alpha2(attrs);
        },
    );
}

#[test]
fn ieee_802_11_frames_of_any_length() {
    check(
        "802.11 frames",
        |r| {
            let n = r.below(60);
            r.bytes(n)
        },
        |frame| {
            let _ = nl80211::frame_sa_bssid(frame);
            let _ = nl80211::frame_reason(frame);
            let _ = nl80211::assoc_resp_status(frame);
        },
    );
}

#[test]
fn sock_diag_messages() {
    check(
        "sock_diag",
        |r| {
            // a full header with address family 2 (IPv4), 10 (IPv6) or anything, then attributes
            let n = 72 + r.below(40);
            let mut msg = r.bytes(n);
            let any = r.byte();
            msg[0] = *r.pick(&[2, 10, any]);
            if r.below(2) == 0 {
                msg.extend(attributes(r, 1));
            }
            // and a short one now and then
            if r.below(4) == 0 {
                let n = r.below(80);
                msg = r.bytes(n);
            }
            msg
        },
        |msg| {
            let _ = sockdiag::parse_msg(msg);
        },
    );
}

#[test]
fn the_median_of_any_numbers() {
    check(
        "median",
        |r| {
            let n = r.below(6);
            (0..n)
                .map(|_| *r.pick(&[f32::NAN, 0.0, 1.5, f32::INFINITY, -2.0]))
                .collect::<Vec<f32>>()
        },
        |values| {
            let mut v = values.clone();
            let _ = sockdiag::median(&mut v);
        },
    );
}

#[test]
fn rtnetlink_address_messages() {
    check(
        "rtnetlink",
        |r| {
            let n = 8 + r.below(20);
            let mut msg = r.bytes(n);
            let any = r.byte();
            msg[0] = *r.pick(&[2, any]); // AF_INET or anything
            msg.extend(attributes(r, 1));
            if r.below(4) == 0 {
                let n = r.below(16);
                msg = r.bytes(n);
            }
            msg
        },
        |msg| {
            let _ = rtnl::parse_newaddr(msg);
        },
    );
}

// ───────────────────────── Text of the system ─────────────────────────

/// Lines of `/proc/net/if_inet6` and `/proc/net/route` in their real shape, with fields that are
/// short, long, not hexadecimal or not ASCII.
fn proc_lines(r: &mut Rng) -> String {
    const ADDRESS: [&str; 7] = [
        "fe80000000000000021122fffe334455",
        "20010db8000000000000000000000042",
        "0000000000000000000000000000000z",
        "éééééééééééééééé",
        "aéééééééééééééééa",
        "ffff",
        "",
    ];
    const NUMBER: [&str; 6] = ["00", "01", "80", "zz", "4294967296", "é"];
    const HEX: [&str; 6] = ["00000000", "0100A8C0", "0003", "FFFFFFFF", "zzzzzzzz", "é"];
    let mut s = String::new();
    for _ in 0..=r.below(5) {
        let iface = *r.pick(&["wlan0", "eth0", "lo", "é"]);
        if r.below(2) == 0 {
            // address, index, prefix, scope, flags, interface
            let (a, i, p, c, f) = (
                *r.pick(&ADDRESS),
                *r.pick(&NUMBER),
                *r.pick(&NUMBER),
                *r.pick(&NUMBER),
                *r.pick(&NUMBER),
            );
            s.push_str(&format!("{a} {i} {p} {c} {f} {iface}\n"));
        } else {
            // interface, destination, gateway, flags, …
            let (d, g, f) = (*r.pick(&HEX), *r.pick(&HEX), *r.pick(&HEX));
            s.push_str(&format!("{iface}\t{d}\t{g}\t{f}\t0\t0\t100\t00000000\n"));
        }
    }
    s
}

#[test]
fn proc_files_in_their_real_shape_with_damaged_fields() {
    check("/proc lines", proc_lines, |text| {
        for iface in ["wlan0", "eth0"] {
            let _ = sysnet::parse_if_inet6(text, iface);
            let _ = sysnet::parse_proc_route(text, iface);
        }
    });
}

#[test]
fn proc_and_resolv_text_with_multibyte_characters() {
    const TOKENS: [&str; 20] = [
        "eth0",
        "wlan0",
        " ",
        "\t",
        "\n",
        "00000000",
        "0100A8C0",
        "0003",
        "é",
        "fe80",
        "0",
        "f",
        "00000000000000000000000000000001",
        "nameserver ",
        "::1",
        "1.1.1.1",
        // 32 bytes that are not 32 characters
        "éééééééééééééééé",
        "aéééééééééééééééa",
        "ä",
        "%",
    ];
    check(
        "/proc and resolv.conf",
        |r| r.text(&TOKENS, 25),
        |text| {
            let _ = sysnet::parse_if_inet6(text, "wlan0");
            let _ = sysnet::parse_proc_route(text, "eth0");
            let _ = sysnet::parse_resolv(text);
        },
    );
}

/// A lease file of one of the four kinds the parsers read, with real keys and values that
/// are far outside what a lease holds.
fn lease_text(r: &mut Rng) -> String {
    const VALUES: [&str; 16] = [
        "10.0.0.2",
        "192.168.1.1",
        "1733443200",
        "86400",
        "4294967295",
        "4294967296",
        "9223372036854775807",
        "-9223372036854775808",
        "-5",
        "0",
        "",
        "é",
        "4 2024/12/05 00:00:00",
        "4 9223372036854775807/12/05 00:00:00",
        "4 2024/12/05 -1:00:00",
        "never",
    ];
    // systemd-networkd, NetworkManager (nmcli), dhcpcd, ISC dhclient
    const KEYS: [&[&str]; 4] = [
        &["ADDRESS", "SERVER_ADDRESS", "LIFETIME"],
        &[
            "ip_address",
            "dhcp_lease_time",
            "expiry",
            "dhcp_server_identifier",
            "wpad",
            "requested_wpad",
        ],
        &[
            "ip_address",
            "dhcp_lease_time",
            "leasedfrom",
            "dhcp_server_identifier",
            "wpad",
        ],
        &[
            "fixed-address",
            "option dhcp-lease-time",
            "option dhcp-server-identifier",
            "expire",
            "renew",
            "interface",
        ],
    ];
    let kind = r.below(4);
    let mut s = String::new();
    if kind == 3 {
        s.push_str("lease {\n");
    }
    // the address first, most of the time: the parsers give up early without one
    let mut first = r.below(4) != 0;
    for _ in 0..=r.below(10) {
        let key = if first {
            first = false;
            KEYS[kind][0] // the address key of the kind
        } else {
            *r.pick(KEYS[kind])
        };
        let is_address = key.ends_with("address") || key.ends_with("ADDRESS");
        let value = if is_address {
            *r.pick(&VALUES[..2])
        } else {
            *r.pick(&VALUES)
        };
        s.push_str(&match kind {
            0 => format!("{key}={value}\n"),
            1 => format!("DHCP4.OPTION[1]:{key} = {value}\n"),
            2 => format!("{key}='{value}'\n"),
            _ => format!("  {key} {value};\n"),
        });
    }
    if kind == 3 && r.below(5) != 0 {
        s.push_str("}\n");
    }
    s
}

#[test]
fn dhcp_lease_files_with_extreme_numbers() {
    check(
        "dhcp lease files",
        |r| (lease_text(r), (r.step() >> 2) as i64),
        |(text, saved_at)| {
            let _ = dhcp::parse_systemd(text, *saved_at, 1_700_000_000_000);
            let _ = dhcp::parse_nmcli(text);
            let _ = dhcp::parse_dhcpcd(text);
            let _ = dhcp::parse_dhclient(text, Some("w"));
            let _ = dhcp::parse_dhclient(text, None);
        },
    );
}

#[test]
fn proxy_settings_text() {
    const TOKENS: [&str; 19] = [
        "('",
        "')",
        "'",
        "[",
        "]",
        ",",
        "manual",
        "none",
        "auto",
        "host",
        "ProxyType=",
        "httpProxy=",
        "http://",
        " ",
        "\n",
        "é",
        "@",
        ":",
        "3128",
    ];
    check(
        "proxy settings",
        |r| r.text(&TOKENS, 25),
        |text| {
            let _ = proxy::parse_gsettings(text);
            let _ = proxy::parse_kioslaverc(text);
        },
    );
}
