//! DHCP lease data on Linux.
//!
//! The kernel has no "DHCP lease" API: the lease lives in the DHCP client of the
//! distribution. Two kinds of sources are combined:
//!
//! * **Kernel address lifetime** ([`crate::rtnl`]) – client-independent. A
//!   finite `valid_lft` on the IPv4 address means a lease-managing client
//!   installed it; it gives *expires* (now + remaining lifetime) and *obtained*
//!   (last time the lifetime was set = last grant/renewal). Without it the
//!   lease times of an unknown client would be unreadable.
//! * **Client sources**, tried in this order, first match for the interface's
//!   *current* IPv4 address wins; they add the DHCP *server* and option 252 (WPAD):
//!   1. systemd-networkd – `/run/systemd/netif/leases/<ifindex>` (world-readable)
//!   2. NetworkManager – `nmcli -t device show <if>` (`DHCP4.OPTION[…]`, no root)
//!   3. dhcpcd – `dhcpcd -U <if>`
//!   4. ISC dhclient lease files
//!
//! Every source reports *why* it had nothing (not installed, no file, address
//! mismatch, …); [`Found::note`] collects that for the UI tooltip, so a
//! "not measurable" is never silent. Lease file formats are private to their
//! clients (systemd even writes "Do not parse"), so the parsers are tolerant
//! and every field is optional. Static configuration is never claimed: no
//! lifetime and no client ⇒ unknown.
//!
//! Verification note: parsers are tested on sample texts and the kernel part
//! against the real kernel; a run against real NetworkManager/networkd/dhcpcd
//! installations is still pending.

use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

use wifi_wabbit_core::models::TimestampMs;

use crate::exec::{self, ExecError};
use crate::rtnl;

/// What could be read about the current DHCP lease. Every field is optional.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lease {
    /// Leased address – used to discard stale lease files.
    pub address: Option<Ipv4Addr>,
    pub server: Option<IpAddr>,
    /// When the client stored/obtained this lease (renewals may not update it).
    pub obtained: Option<TimestampMs>,
    pub expires: Option<TimestampMs>,
    /// DHCP option 252 (only where the client exposes it).
    pub wpad: Option<String>,
    /// The source tells whether option 252 was requested/announced, so a missing
    /// `wpad` means "not announced" rather than "unknown".
    pub wpad_checked: bool,
    /// Where the values come from (for the tooltip).
    pub source: &'static str,
}

// ───────────────────────── Pure parsers ─────────────────────────

/// systemd-networkd lease file (`KEY=value` lines). `saved_at` = file mtime.
///
/// The file has no timestamps, only `LIFETIME` (seconds). If `saved_at +
/// LIFETIME` already lies in the past while the address is still configured,
/// the lease was renewed since – the real expiry is then unknown (`None`)
/// instead of a wrong time in the past.
pub fn parse_systemd(text: &str, saved_at: TimestampMs, now: TimestampMs) -> Option<Lease> {
    let mut l = Lease::default();
    let mut lifetime = None;
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "ADDRESS" => l.address = v.parse().ok(),
            "SERVER_ADDRESS" => l.server = v.parse().ok(),
            "LIFETIME" => lifetime = v.parse::<u64>().ok(),
            _ => {}
        }
    }
    l.address?;
    l.source = "systemd-networkd";
    l.obtained = Some(saved_at);
    if let Some(s) = lifetime
        && s < u64::from(u32::MAX)
    // 0xffffffff = infinite
    {
        let exp = saved_at + (s as i64) * 1000;
        if exp > now {
            l.expires = Some(exp);
        }
    }
    Some(l)
}

/// `nmcli -t device show <if>`: the `DHCP4.OPTION[n]:name = value` lines.
/// `None` if there are none (static configuration, not connected, IPv6 only).
pub fn parse_nmcli(text: &str) -> Option<Lease> {
    let mut opt = std::collections::HashMap::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("DHCP4.OPTION[") else {
            continue;
        };
        let Some((_, kv)) = rest.split_once("]:") else {
            continue;
        };
        let kv = unescape_terse(kv);
        if let Some((k, v)) = kv.split_once(" = ") {
            opt.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    let address: Ipv4Addr = opt.get("ip_address")?.parse().ok()?;
    let lifetime = opt.get("dhcp_lease_time").and_then(|v| lease_secs(v));
    // `expiry` is an absolute Unix time (seconds). Anything implausible
    // (e.g. a relative value) is ignored instead of guessed.
    let expiry = opt
        .get("expiry")
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|e| (1_000_000_000..10_000_000_000).contains(e));
    Some(Lease {
        address: Some(address),
        server: opt
            .get("dhcp_server_identifier")
            .and_then(|v| v.parse().ok()),
        expires: expiry.map(|e| e * 1000),
        obtained: expiry.zip(lifetime).map(|(e, l)| (e - l) * 1000),
        wpad: opt.get("wpad").filter(|w| !w.is_empty()).cloned(),
        // NetworkManager lists `requested_wpad = 1` when it asked for option 252.
        wpad_checked: opt.contains_key("requested_wpad"),
        source: "NetworkManager (nmcli)",
    })
}

/// `dhcpcd -U <if>`: `key=value` / `key='value'` lines of the current lease.
pub fn parse_dhcpcd(text: &str) -> Option<Lease> {
    let mut m = std::collections::HashMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            m.insert(
                k.trim().to_string(),
                v.trim().trim_matches('\'').to_string(),
            );
        }
    }
    let address: Ipv4Addr = m.get("ip_address")?.parse().ok()?;
    let lifetime = m.get("dhcp_lease_time").and_then(|v| lease_secs(v));
    // `leasedfrom` = Unix time the lease was obtained (absent in some versions).
    let from = m
        .get("leasedfrom")
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|e| (1_000_000_000..10_000_000_000).contains(e));
    Some(Lease {
        address: Some(address),
        server: m.get("dhcp_server_identifier").and_then(|v| v.parse().ok()),
        obtained: from.map(|f| f * 1000),
        expires: from.zip(lifetime).map(|(f, l)| (f + l) * 1000),
        wpad: m.get("wpad").filter(|w| !w.is_empty()).cloned(),
        wpad_checked: false,
        source: "dhcpcd",
    })
}

/// nmcli's terse mode escapes `:` and `\` with a backslash.
fn unescape_terse(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some(n) => out.push(n),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// ISC dhclient lease file: the **last** `lease { … }` block of the interface wins.
/// `iface = None` accepts blocks of any interface (file already specific).
pub fn parse_dhclient(text: &str, iface: Option<&str>) -> Option<Lease> {
    let mut best = None;
    let mut cur: Option<(Lease, Option<String>, Option<i64>)> = None; // lease, interface, lease-time
    for raw in text.lines() {
        let line = raw.trim().trim_end_matches(';').trim();
        if line.starts_with("lease") && line.ends_with('{') {
            cur = Some((Lease::default(), None, None));
        } else if line == "}" {
            if let Some((mut l, ifname, lease_time)) = cur.take() {
                let iface_ok = match (iface, ifname.as_deref()) {
                    (Some(want), Some(have)) => want == have,
                    _ => true,
                };
                if iface_ok && l.address.is_some() {
                    l.obtained = l.expires.zip(lease_time).map(|(e, t)| e - t * 1000);
                    l.source = "ISC dhclient";
                    best = Some(l);
                }
            }
        } else if let Some((l, ifname, lease_time)) = cur.as_mut() {
            if let Some(v) = line.strip_prefix("interface ") {
                *ifname = Some(v.trim().trim_matches('"').to_string());
            } else if let Some(v) = line.strip_prefix("fixed-address ") {
                l.address = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("option dhcp-server-identifier ") {
                l.server = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("option dhcp-lease-time ") {
                *lease_time = lease_secs(v);
            } else if let Some(v) = line.strip_prefix("expire ") {
                // "4 2024/12/05 00:00:00" (weekday, date, time – UTC) or "never"
                l.expires = parse_dhclient_time(v);
            }
        }
    }
    best
}

/// A lease time in seconds as the DHCP option has it: 32 bits, `0xffffffff` = infinite. Any other
/// number in a lease file is damage, not a lease time.
fn lease_secs(v: &str) -> Option<i64> {
    v.trim()
        .parse::<i64>()
        .ok()
        .filter(|s| (0..=i64::from(u32::MAX)).contains(s))
}

/// `"4 2024/12/05 00:00:00"` → Unix time in ms (the weekday is ignored).
fn parse_dhclient_time(s: &str) -> Option<TimestampMs> {
    let mut it = s.split_whitespace();
    let _weekday = it.next()?;
    let mut d = it.next()?.split('/');
    let (y, m, day): (i64, i64, i64) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    let mut t = it.next()?.split(':');
    let (h, mi, sec): (i64, i64, i64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
    );
    // a lease file with other numbers is damaged; the range also keeps the arithmetic below far
    // from overflowing
    if !(1970..=2200).contains(&y)
        || !(1..=12).contains(&m)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&h)
        || !(0..=59).contains(&mi)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    Some(((days_from_civil(y, m, day) * 24 + h) * 60 + mi) * 60_000 + sec * 1000)
}

/// Days since 1970-01-01 (proleptic Gregorian calendar).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12; // March = 0
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

// ───────────────────────── I/O ─────────────────────────

/// Result of the lookup: the lease (if anything is known) and a human-readable
/// account of every source consulted – shown as a tooltip in the UI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub lease: Option<Lease>,
    pub note: String,
}

type Probe = Result<Lease, String>;

/// Looks for the DHCP lease of `iface`. `local` = IPv4 addresses currently
/// configured on it; a client's lease only counts if its address is one of
/// them (protects against stale files).
pub fn find(iface: &str, ifindex: u32, local: &[Ipv4Addr], now: TimestampMs) -> Found {
    let mut lines: Vec<String> = Vec::new();
    let kernel = from_kernel(ifindex, local, now, &mut lines);

    let mut client: Option<Lease> = None;
    let attempts: [(&str, &dyn Fn() -> Probe); 4] = [
        ("systemd-networkd", &|| from_networkd(ifindex, now)),
        ("NetworkManager (nmcli)", &|| from_nmcli(iface)),
        ("dhcpcd", &|| from_dhcpcd(iface)),
        ("dhclient", &|| from_dhclient(iface)),
    ];
    for (name, probe) in attempts {
        match probe() {
            Ok(l) if l.address.is_none_or(|a| local.contains(&a)) => {
                lines.push(format!(
                    "{name}: lease for {}",
                    l.address.map_or("?".into(), |a| a.to_string())
                ));
                client = Some(l);
                break; // first match wins; do not start further helpers
            }
            Ok(l) => lines.push(format!(
                "{name}: lease is for {} but the interface has {} – ignored",
                l.address.map_or("?".into(), |a| a.to_string()),
                join_addrs(local)
            )),
            Err(why) => lines.push(format!("{name}: {why}")),
        }
    }

    let lease = match (client, kernel) {
        (Some(c), k) => Some(Lease {
            obtained: c.obtained.or(k.as_ref().and_then(|k| k.obtained)),
            expires: c.expires.or(k.as_ref().and_then(|k| k.expires)),
            ..c
        }),
        (None, k) => k,
    };
    let head = match &lease {
        Some(l) => format!("Source: {}.", l.source),
        None => "No DHCP information could be read.".to_string(),
    };
    Found {
        lease,
        note: format!(
            "{head}\n{}",
            lines
                .iter()
                .map(|l| format!("• {l}"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    }
}

fn join_addrs(a: &[Ipv4Addr]) -> String {
    if a.is_empty() {
        "no IPv4 address".into()
    } else {
        a.iter()
            .map(|x| x.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// `4h 12m` style, for the tooltip.
fn fmt_secs(s: u32) -> String {
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min", s / 60),
        3600..86_400 => format!("{} h {} min", s / 3600, s % 3600 / 60),
        _ => format!("{} d {} h", s / 86_400, s % 86_400 / 3600),
    }
}

/// Lease times from the kernel's address lifetime (see [`crate::rtnl`]).
fn from_kernel(
    ifindex: u32,
    local: &[Ipv4Addr],
    now: TimestampMs,
    lines: &mut Vec<String>,
) -> Option<Lease> {
    let all = match rtnl::dump_ipv4() {
        Ok(v) => v,
        Err(e) => {
            lines.push(format!("kernel address lifetime: {e}"));
            return None;
        }
    };
    let mine: Vec<&rtnl::Addr4> = all
        .iter()
        .filter(|a| a.ifindex == ifindex && local.contains(&a.addr))
        .collect();
    let Some(a) = mine
        .iter()
        .filter(|a| a.valid_secs.is_some())
        .min_by_key(|a| a.secondary)
    else {
        lines.push(if mine.is_empty() {
            "kernel address lifetime: no IPv4 address on the interface".to_string()
        } else {
            "kernel address lifetime: none – static configuration or an infinite lease (cannot be told apart)".to_string()
        });
        return None;
    };
    let valid = a.valid_secs.unwrap_or(0);
    // tstamp is in 1/100 s since boot and wraps after ~497 days: use modular arithmetic.
    let obtained = a
        .tstamp_cs
        .zip(rtnl::uptime_cs())
        .map(|(t, up)| now - i64::from((up as u32).wrapping_sub(t)) * 10);
    lines.push(format!(
        "kernel address lifetime: {} has {} left – a finite lifetime means a client leased it",
        a.addr,
        fmt_secs(valid)
    ));
    Some(Lease {
        address: Some(a.addr),
        expires: Some(now + i64::from(valid) * 1000),
        obtained,
        source: "kernel address lifetime (a client leased this address)",
        ..Default::default()
    })
}

fn from_networkd(ifindex: u32, now: TimestampMs) -> Probe {
    let path = format!("/run/systemd/netif/leases/{ifindex}");
    let text = fs::read_to_string(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            format!("no lease file {path} (interface not managed by networkd)")
        }
        _ => format!("{path}: {e}"),
    })?;
    let saved = fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as TimestampMs)
        .ok_or_else(|| format!("{path}: no modification time"))?;
    parse_systemd(&text, saved, now).ok_or_else(|| format!("{path} has no ADDRESS"))
}

fn from_nmcli(iface: &str) -> Probe {
    // A name starting with '-' would be read as an option.
    if iface.starts_with('-') {
        return Err("invalid interface name".into());
    }
    let out = exec::run(
        "nmcli",
        &["-t", "device", "show", iface],
        exec::DEFAULT_TIMEOUT,
    )
    .map_err(|e| match e {
        ExecError::Failed(s) => format!("{s} (device unknown to NetworkManager?)"),
        other => other.to_string(),
    })?;
    parse_nmcli(&out).ok_or_else(|| {
        "no DHCP4 options (static, not managed by NetworkManager, or not connected)".to_string()
    })
}

fn from_dhcpcd(iface: &str) -> Probe {
    if iface.starts_with('-') {
        return Err("invalid interface name".into());
    }
    let out =
        exec::run("dhcpcd", &["-U", iface], exec::DEFAULT_TIMEOUT).map_err(|e| e.to_string())?;
    parse_dhcpcd(&out).ok_or_else(|| "no lease for this interface".to_string())
}

fn from_dhclient(iface: &str) -> Probe {
    const DIRS: [&str; 3] = [
        "/var/lib/NetworkManager",
        "/var/lib/dhcp",
        "/var/lib/dhclient",
    ];
    let mut files: Vec<(std::time::SystemTime, PathBuf, bool)> = Vec::new();
    for dir in DIRS {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(specific) = dhclient_file_for(&name, iface)
                && let Ok(mtime) = e.metadata().and_then(|m| m.modified())
            {
                files.push((mtime, e.path(), specific));
            }
        }
    }
    if files.is_empty() {
        return Err(format!("no lease file for {iface} in {}", DIRS.join(", ")));
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.0)); // newest first
    let mut unreadable = 0;
    for (_, path, specific) in &files {
        match fs::read_to_string(path) {
            Ok(text) => {
                if let Some(l) = parse_dhclient(&text, if *specific { None } else { Some(iface) }) {
                    return Ok(l);
                }
            }
            Err(_) => unreadable += 1,
        }
    }
    Err(format!(
        "{} lease file(s) found, none usable ({unreadable} unreadable – permissions?)",
        files.len()
    ))
}

/// Is `name` a dhclient lease file for `iface`? `Some(true)` = file is
/// interface-specific, `Some(false)` = shared file (filter by block).
fn dhclient_file_for(name: &str, iface: &str) -> Option<bool> {
    let stem = name
        .strip_suffix(".leases")
        .or_else(|| name.strip_suffix(".lease"))?;
    if !stem.starts_with("dhclient") {
        return None;
    }
    if stem == "dhclient" {
        return Some(false); // Debian: /var/lib/dhcp/dhclient.leases (all interfaces)
    }
    // NetworkManager: dhclient-<uuid>-<iface>.lease, Debian: dhclient.<iface>.leases,
    // Fedora: dhclient-<iface>.leases
    (stem.ends_with(&format!("-{iface}")) || stem.ends_with(&format!(".{iface}"))).then_some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: TimestampMs = 1_733_400_000_000; // 2024-12-05 12:00:00 UTC

    #[test]
    fn systemd_lease() {
        let t = "# This is private data. Do not parse.\nADDRESS=192.168.1.50\nNETMASK=255.255.255.0\nROUTER=192.168.1.1\nSERVER_ADDRESS=192.168.1.1\nT1=21600\nT2=37800\nLIFETIME=43200\nDNS=192.168.1.1\n";
        let saved = NOW - 3_600_000;
        let l = parse_systemd(t, saved, NOW).unwrap();
        assert_eq!(l.address, Some(Ipv4Addr::new(192, 168, 1, 50)));
        assert_eq!(l.server, Some("192.168.1.1".parse().unwrap()));
        assert_eq!(l.obtained, Some(saved));
        assert_eq!(l.expires, Some(saved + 43_200_000));
    }

    #[test]
    fn systemd_lease_expiry_in_the_past_means_renewed() {
        // mtime + LIFETIME < now, address still configured ⇒ renewed meanwhile; expiry unknown
        let t = "ADDRESS=10.0.0.5\nSERVER_ADDRESS=10.0.0.1\nLIFETIME=3600\n";
        let l = parse_systemd(t, NOW - 7_200_000, NOW).unwrap();
        assert_eq!(l.expires, None);
        assert_eq!(l.obtained, Some(NOW - 7_200_000));
        // infinite lease
        let l = parse_systemd("ADDRESS=10.0.0.5\nLIFETIME=4294967295\n", NOW, NOW).unwrap();
        assert_eq!(l.expires, None);
        // no address ⇒ no lease
        assert!(parse_systemd("SERVER_ADDRESS=10.0.0.1\n", NOW, NOW).is_none());
        assert!(parse_systemd("", NOW, NOW).is_none());
    }

    #[test]
    fn nmcli_dhcp4() {
        let t = "GENERAL.DEVICE:wlan0\nIP4.ADDRESS[1]:192.168.1.50/24\n\
DHCP4.OPTION[1]:dhcp_lease_time = 86400\n\
DHCP4.OPTION[2]:dhcp_server_identifier = 192.168.1.1\n\
DHCP4.OPTION[3]:expiry = 1733443200\n\
DHCP4.OPTION[4]:ip_address = 192.168.1.50\n\
DHCP4.OPTION[5]:wpad = http\\://wpad.example.org/wpad.dat\n\
IP6.ADDRESS[1]:fe80::1/64\n";
        let l = parse_nmcli(t).unwrap();
        assert_eq!(l.address, Some(Ipv4Addr::new(192, 168, 1, 50)));
        assert_eq!(l.server, Some("192.168.1.1".parse().unwrap()));
        assert_eq!(l.expires, Some(1_733_443_200_000));
        assert_eq!(l.obtained, Some((1_733_443_200 - 86_400) * 1000));
        assert_eq!(l.wpad.as_deref(), Some("http://wpad.example.org/wpad.dat")); // `\:` unescaped
    }

    #[test]
    fn nmcli_without_dhcp_or_with_implausible_expiry() {
        assert!(parse_nmcli("GENERAL.DEVICE:wlan0\nIP4.ADDRESS[1]:10.0.0.2/24\n").is_none()); // static
        assert!(parse_nmcli("").is_none());
        // relative/implausible "expiry" is dropped, the rest stays
        let l = parse_nmcli("DHCP4.OPTION[1]:ip_address = 10.0.0.2\nDHCP4.OPTION[2]:expiry = 3600\nDHCP4.OPTION[3]:dhcp_lease_time = 7200\n").unwrap();
        assert_eq!((l.expires, l.obtained, l.server), (None, None, None));
    }

    const DHCLIENT: &str = r#"lease {
  interface "eth0";
  fixed-address 10.9.9.9;
  option dhcp-server-identifier 10.9.9.1;
  option dhcp-lease-time 600;
  expire 4 2024/12/05 00:10:00;
}
lease {
  interface "wlan0";
  fixed-address 192.168.1.50;
  option subnet-mask 255.255.255.0;
  option dhcp-lease-time 86400;
  option dhcp-server-identifier 192.168.1.1;
  renew 3 2024/12/04 12:00:00;
  expire 4 2024/12/05 00:00:00;
}
"#;

    #[test]
    fn dhclient_picks_block_of_the_interface() {
        let l = parse_dhclient(DHCLIENT, Some("wlan0")).unwrap();
        assert_eq!(l.address, Some(Ipv4Addr::new(192, 168, 1, 50)));
        assert_eq!(l.server, Some("192.168.1.1".parse().unwrap()));
        assert_eq!(l.expires, Some(1_733_356_800_000)); // 2024-12-05 00:00:00 UTC
        assert_eq!(l.obtained, Some(1_733_356_800_000 - 86_400_000));
        assert_eq!(
            parse_dhclient(DHCLIENT, Some("eth0")).unwrap().address,
            Some(Ipv4Addr::new(10, 9, 9, 9))
        );
        assert!(parse_dhclient(DHCLIENT, Some("wwan0")).is_none());
        // interface-specific file: last block wins whatever it says
        assert_eq!(
            parse_dhclient(DHCLIENT, None).unwrap().address,
            Some(Ipv4Addr::new(192, 168, 1, 50))
        );
    }

    #[test]
    fn dhclient_never_and_garbage() {
        let l = parse_dhclient(
            "lease {\n fixed-address 1.2.3.4;\n expire never;\n}\n",
            None,
        )
        .unwrap();
        assert_eq!(l.expires, None);
        assert!(parse_dhclient("lease {\n expire 4 2024/13/45 99:00:00;\n}\n", None).is_none());
        assert!(parse_dhclient("", None).is_none());
    }

    #[test]
    fn calendar_arithmetic() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(
            parse_dhclient_time("4 2024/12/05 00:00:00"),
            Some(1_733_356_800_000)
        );
        assert_eq!(
            parse_dhclient_time("0 2024/02/29 23:59:59"),
            Some(1_709_251_199_000)
        );
        assert_eq!(parse_dhclient_time("x"), None);
    }

    #[test]
    fn numbers_that_are_no_lease_times_or_dates_are_dropped_not_calculated_with() {
        const HUGE: &str = "9223372036854775807";
        // nmcli and dhcpcd: the lease time is dropped, the lease stays
        let l = parse_nmcli(&format!(
            "DHCP4.OPTION[1]:ip_address = 10.0.0.2\nDHCP4.OPTION[2]:expiry = 1733443200\nDHCP4.OPTION[3]:dhcp_lease_time = {HUGE}\n"
        ))
        .unwrap();
        assert_eq!((l.expires, l.obtained), (Some(1_733_443_200_000), None));
        let l = parse_dhcpcd(&format!(
            "ip_address=10.0.0.2\nleasedfrom=1733443200\ndhcp_lease_time={HUGE}\n"
        ))
        .unwrap();
        assert_eq!((l.obtained, l.expires), (Some(1_733_443_200_000), None));
        let l = parse_dhcpcd("ip_address=10.0.0.2\nleasedfrom=1733443200\ndhcp_lease_time=-5\n")
            .unwrap();
        assert_eq!(l.expires, None);
        // dhclient: same for the lease time; a date outside 1970..=2200 or with a negative field is no date
        let l = parse_dhclient(
            &format!("lease {{\n fixed-address 1.2.3.4;\n option dhcp-lease-time {HUGE};\n expire 4 2024/12/05 00:00:00;\n}}\n"),
            None,
        )
        .unwrap();
        assert_eq!((l.expires, l.obtained), (Some(1_733_356_800_000), None));
        for bad in [
            "4 9223372036854775807/12/05 00:00:00",
            "4 -9223372036854775808/12/05 00:00:00",
            "4 1969/12/31 23:59:59",
            "4 2201/01/01 00:00:00",
            "4 2024/12/05 -1:00:00",
            "4 2024/12/05 00:-1:00",
            "4 2024/12/05 00:00:-1",
            "4 2024/0/05 00:00:00",
            "4 2024/12/0 00:00:00",
        ] {
            assert_eq!(parse_dhclient_time(bad), None, "{bad}");
        }
        // the ends of the range work
        assert!(parse_dhclient_time("0 1970/01/01 00:00:00").is_some());
        assert!(parse_dhclient_time("0 2200/12/31 23:59:59").is_some());
        // the largest real lease time (infinite) is still a lease time
        assert_eq!(lease_secs("4294967295"), Some(4_294_967_295));
        assert_eq!(lease_secs("4294967296"), None);
    }

    #[test]
    fn dhclient_file_names() {
        assert_eq!(dhclient_file_for("dhclient.leases", "wlan0"), Some(false));
        assert_eq!(
            dhclient_file_for("dhclient-8f1e-wlan0.lease", "wlan0"),
            Some(true)
        );
        assert_eq!(
            dhclient_file_for("dhclient.wlan0.leases", "wlan0"),
            Some(true)
        );
        assert_eq!(
            dhclient_file_for("dhclient-wlan0.leases", "wlan0"),
            Some(true)
        );
        assert_eq!(
            dhclient_file_for("dhclient-8f1e-wlan01.lease", "wlan0"),
            None
        ); // not a prefix match
        assert_eq!(
            dhclient_file_for("internal-8f1e-wlan0.lease", "wlan0"),
            None
        );
        assert_eq!(dhclient_file_for("dhclient.conf", "wlan0"), None);
    }

    #[test]
    fn nmcli_reports_whether_wpad_was_requested() {
        let asked = "DHCP4.OPTION[1]:ip_address = 10.0.0.2\nDHCP4.OPTION[2]:requested_wpad = 1\n";
        let l = parse_nmcli(asked).unwrap();
        assert!(l.wpad_checked && l.wpad.is_none()); // asked, nothing announced ⇒ "none"
        assert!(
            !parse_nmcli("DHCP4.OPTION[1]:ip_address = 10.0.0.2\n")
                .unwrap()
                .wpad_checked
        ); // unknown
    }

    #[test]
    fn dhcpcd_dump() {
        let t = "broadcast_address=192.168.1.255\ndhcp_lease_time=86400\ndhcp_server_identifier=192.168.1.1\n\
domain_name_servers='192.168.1.1'\nip_address=192.168.1.50\nleasedfrom=1733356800\nsubnet_mask=255.255.255.0\n";
        let l = parse_dhcpcd(t).unwrap();
        assert_eq!(l.address, Some(Ipv4Addr::new(192, 168, 1, 50)));
        assert_eq!(l.server, Some("192.168.1.1".parse().unwrap()));
        assert_eq!(l.obtained, Some(1_733_356_800_000));
        assert_eq!(l.expires, Some((1_733_356_800 + 86_400) * 1000));
        // without leasedfrom the times stay unknown instead of guessed
        let l = parse_dhcpcd("ip_address='10.1.1.1'\ndhcp_lease_time=600\n").unwrap();
        assert_eq!((l.obtained, l.expires), (None, None));
        assert!(parse_dhcpcd("").is_none());
    }

    #[test]
    fn durations_for_the_tooltip() {
        assert_eq!(fmt_secs(45), "45 s");
        assert_eq!(fmt_secs(600), "10 min");
        assert_eq!(fmt_secs(15_120), "4 h 12 min");
        assert_eq!(fmt_secs(200_000), "2 d 7 h");
    }

    #[test]
    fn find_without_any_client_says_why() {
        // nonexistent interface: no lease, but every source explains itself
        let f = find(
            "no-such-iface",
            999_999,
            &[Ipv4Addr::new(192, 0, 2, 1)],
            NOW,
        );
        assert_eq!(f.lease, None);
        for name in [
            "kernel address lifetime",
            "systemd-networkd",
            "NetworkManager",
            "dhcpcd",
            "dhclient",
        ] {
            assert!(f.note.contains(name), "{name} missing in:\n{}", f.note);
        }
    }
}
