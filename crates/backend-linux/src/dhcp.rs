//! DHCP lease data on Linux.
//!
//! The kernel has no API for this: the lease lives in the DHCP client of the
//! distribution. Sources, tried in this order (the first that matches the
//! interface's *current* IPv4 address wins):
//!
//! 1. **systemd-networkd** – `/run/systemd/netif/leases/<ifindex>` (world-readable).
//! 2. **NetworkManager** – `nmcli -t device show <if>` (`DHCP4.OPTION[…]`;
//!    works without root, also covers option 252 = WPAD).
//! 3. **ISC dhclient** lease files (`dhclient*.lease(s)`).
//!
//! Everything else (dhcpcd, udhcpc, static configuration, unreadable files)
//! yields `None` = "not measurable". The lease file formats are private to
//! their clients (systemd even writes "Do not parse" into its file), so the
//! parsers are deliberately tolerant and every field is optional.
//!
//! Verification note: the parsers are tested against sample texts; a run
//! against real NetworkManager/networkd installations is still pending.

use std::fs;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use wifi_wabbit_core::models::TimestampMs;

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
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "ADDRESS" => l.address = v.parse().ok(),
            "SERVER_ADDRESS" => l.server = v.parse().ok(),
            "LIFETIME" => lifetime = v.parse::<u64>().ok(),
            _ => {}
        }
    }
    l.address?;
    l.obtained = Some(saved_at);
    if let Some(s) = lifetime
        && s < u64::from(u32::MAX) // 0xffffffff = infinite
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
        let Some(rest) = line.strip_prefix("DHCP4.OPTION[") else { continue };
        let Some((_, kv)) = rest.split_once("]:") else { continue };
        let kv = unescape_terse(kv);
        if let Some((k, v)) = kv.split_once(" = ") {
            opt.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    let address: Ipv4Addr = opt.get("ip_address")?.parse().ok()?;
    let lifetime: Option<i64> = opt.get("dhcp_lease_time").and_then(|v| v.parse().ok());
    // `expiry` is an absolute Unix time (seconds). Anything implausible
    // (e.g. a relative value) is ignored instead of guessed.
    let expiry = opt.get("expiry").and_then(|v| v.parse::<i64>().ok()).filter(|e| (1_000_000_000..10_000_000_000).contains(e));
    Some(Lease {
        address: Some(address),
        server: opt.get("dhcp_server_identifier").and_then(|v| v.parse().ok()),
        expires: expiry.map(|e| e * 1000),
        obtained: expiry.zip(lifetime).map(|(e, l)| (e - l) * 1000),
        wpad: opt.get("wpad").filter(|w| !w.is_empty()).cloned(),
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
                *lease_time = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("expire ") {
                // "4 2024/12/05 00:00:00" (weekday, date, time – UTC) or "never"
                l.expires = parse_dhclient_time(v);
            }
        }
    }
    best
}

/// `"4 2024/12/05 00:00:00"` → Unix time in ms (the weekday is ignored).
fn parse_dhclient_time(s: &str) -> Option<TimestampMs> {
    let mut it = s.split_whitespace();
    let _weekday = it.next()?;
    let mut d = it.next()?.split('/');
    let (y, m, day): (i64, i64, i64) = (d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
    let mut t = it.next()?.split(':');
    let (h, mi, sec): (i64, i64, i64) = (t.next()?.parse().ok()?, t.next()?.parse().ok()?, t.next()?.parse().ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || h > 23 || mi > 59 || sec > 60 {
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

const CMD_TIMEOUT: Duration = Duration::from_secs(2);

/// Looks for the lease of `iface` whose address equals `ipv4` (the address
/// currently configured on the interface – protects against stale files).
pub fn find(iface: &str, ifindex: u32, ipv4: Ipv4Addr, now: TimestampMs) -> Option<Lease> {
    let fits = |l: &Lease| l.address.is_none_or(|a| a == ipv4);
    from_networkd(ifindex, now)
        .filter(fits)
        .or_else(|| from_nmcli(iface).filter(fits))
        .or_else(|| from_dhclient(iface).filter(fits))
}

fn from_networkd(ifindex: u32, now: TimestampMs) -> Option<Lease> {
    let path = format!("/run/systemd/netif/leases/{ifindex}");
    let text = fs::read_to_string(&path).ok()?;
    let saved = fs::metadata(&path).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as TimestampMs;
    parse_systemd(&text, saved, now)
}

fn from_nmcli(iface: &str) -> Option<Lease> {
    // A name starting with '-' would be read as an option.
    if iface.starts_with('-') {
        return None;
    }
    let mut child = Command::new("nmcli")
        .args(["-t", "device", "show", iface])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?; // nmcli not installed: not an error
    let t0 = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => break,
            Ok(None) if t0.elapsed() < CMD_TIMEOUT => thread::sleep(Duration::from_millis(15)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    parse_nmcli(&out)
}

fn from_dhclient(iface: &str) -> Option<Lease> {
    let mut files: Vec<(std::time::SystemTime, PathBuf, bool)> = Vec::new();
    for dir in ["/var/lib/NetworkManager", "/var/lib/dhcp", "/var/lib/dhclient"] {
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
    files.sort_by_key(|f| std::cmp::Reverse(f.0)); // newest first
    files.into_iter().find_map(|(_, path, specific)| {
        let text = fs::read_to_string(path).ok()?;
        parse_dhclient(&text, if specific { None } else { Some(iface) })
    })
}

/// Is `name` a dhclient lease file for `iface`? `Some(true)` = file is
/// interface-specific, `Some(false)` = shared file (filter by block).
fn dhclient_file_for(name: &str, iface: &str) -> Option<bool> {
    let stem = name.strip_suffix(".leases").or_else(|| name.strip_suffix(".lease"))?;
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
        assert_eq!(parse_dhclient(DHCLIENT, Some("eth0")).unwrap().address, Some(Ipv4Addr::new(10, 9, 9, 9)));
        assert!(parse_dhclient(DHCLIENT, Some("wwan0")).is_none());
        // interface-specific file: last block wins whatever it says
        assert_eq!(parse_dhclient(DHCLIENT, None).unwrap().address, Some(Ipv4Addr::new(192, 168, 1, 50)));
    }

    #[test]
    fn dhclient_never_and_garbage() {
        let l = parse_dhclient("lease {\n fixed-address 1.2.3.4;\n expire never;\n}\n", None).unwrap();
        assert_eq!(l.expires, None);
        assert!(parse_dhclient("lease {\n expire 4 2024/13/45 99:00:00;\n}\n", None).is_none());
        assert!(parse_dhclient("", None).is_none());
    }

    #[test]
    fn calendar_arithmetic() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(parse_dhclient_time("4 2024/12/05 00:00:00"), Some(1_733_356_800_000));
        assert_eq!(parse_dhclient_time("0 2024/02/29 23:59:59"), Some(1_709_251_199_000));
        assert_eq!(parse_dhclient_time("x"), None);
    }

    #[test]
    fn dhclient_file_names() {
        assert_eq!(dhclient_file_for("dhclient.leases", "wlan0"), Some(false));
        assert_eq!(dhclient_file_for("dhclient-8f1e-wlan0.lease", "wlan0"), Some(true));
        assert_eq!(dhclient_file_for("dhclient.wlan0.leases", "wlan0"), Some(true));
        assert_eq!(dhclient_file_for("dhclient-wlan0.leases", "wlan0"), Some(true));
        assert_eq!(dhclient_file_for("dhclient-8f1e-wlan01.lease", "wlan0"), None); // not a prefix match
        assert_eq!(dhclient_file_for("internal-8f1e-wlan0.lease", "wlan0"), None);
        assert_eq!(dhclient_file_for("dhclient.conf", "wlan0"), None);
    }

    #[test]
    fn find_without_any_client_is_none() {
        // no lease file/nmcli for a nonexistent interface
        assert_eq!(find("no-such-iface", 999_999, Ipv4Addr::new(192, 0, 2, 1), NOW), None);
    }
}
