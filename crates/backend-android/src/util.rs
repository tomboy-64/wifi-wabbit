//! Small, pure helpers for the values Android hands out.

use std::net::{IpAddr, Ipv4Addr};

use wifi_wabbit_core::models::{Bssid, WifiStandard};

/// `"aa:bb:cc:dd:ee:ff"` → bytes. Exactly six two-digit hex groups.
pub fn parse_bssid(s: &str) -> Option<Bssid> {
    let mut out = [0u8; 6];
    let mut parts = s.trim().split(':');
    for b in &mut out {
        let p = parts.next()?;
        if p.len() != 2 {
            return None;
        }
        *b = u8::from_str_radix(p, 16).ok()?;
    }
    parts.next().is_none().then_some(Bssid(out))
}

/// What Android puts in place of the BSSID when the app may not see it
/// (`WifiInfo.DEFAULT_MAC_ADDRESS`), and the all-zero address.
pub fn is_placeholder_bssid(b: &Bssid) -> bool {
    b.0 == [0x02, 0, 0, 0, 0, 0] || b.0 == [0; 6]
}

/// `WifiInfo.getSSID()` is the name in double quotes, or `<unknown ssid>` when Android hides it.
/// (A name that is not valid UTF-8 comes as unquoted hex; it is shown as it is.)
pub fn clean_ssid(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t == "<unknown ssid>" {
        return None;
    }
    let inner = t
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .unwrap_or(t);
    (!inner.is_empty()).then(|| inner.to_string())
}

/// `WifiInfo.getWifiStandard()` / `ScanResult.getWifiStandard()`; `None` = unknown (0), not
/// supported before API 30, or 802.11ad, which the model has no place for.
pub fn standard_from_android(v: i32) -> Option<WifiStandard> {
    match v {
        1 => Some(WifiStandard::Legacy),
        4 => Some(WifiStandard::Wifi4),
        5 => Some(WifiStandard::Wifi5),
        6 => Some(WifiStandard::Wifi6),
        8 => Some(WifiStandard::Wifi7),
        _ => None,
    }
}

/// Same scale as the other backends: -100 dBm = 0 %, -50 dBm = 100 %.
pub fn signal_pct(rssi_dbm: i16) -> u8 {
    ((rssi_dbm as i32 + 100) * 2).clamp(0, 100) as u8
}

/// `WifiInfo.getRssi()` is -127 when unknown.
pub fn valid_rssi(v: i32) -> Option<i16> {
    (-126..0).contains(&v).then_some(v as i16)
}

/// Frequencies below 1 GHz are Android's "unknown" (-1).
pub fn valid_freq(v: i32) -> Option<u32> {
    (v >= 1000).then_some(v as u32)
}

/// Link speed in Mbit/s; Android uses -1 for "unknown".
pub fn mbps(v: i32) -> Option<f32> {
    (v > 0).then_some(v as f32)
}

/// `DhcpInfo` addresses are an `int` holding the four octets in little-endian order.
pub fn ipv4_from_le_int(v: i32) -> Option<Ipv4Addr> {
    (v != 0).then_some(Ipv4Addr::from((v as u32).to_le_bytes()))
}

/// `InetAddress.getHostAddress()`; IPv6 may carry a scope (`fe80::1%wlan0`).
pub fn parse_ip(s: &str) -> Option<IpAddr> {
    s.trim().split('%').next()?.parse().ok()
}

pub fn prefix_to_mask(prefix: u32) -> Option<Ipv4Addr> {
    (prefix <= 32).then(|| Ipv4Addr::from(u32::MAX.checked_shl(32 - prefix).unwrap_or(0)))
}

/// `ScanResult.timestamp` is microseconds since boot of the last frame; `now_us` is
/// `SystemClock.elapsedRealtime()` in the same unit. Implausible values (0, in the future, older
/// than an hour) give `None` rather than a made-up age.
pub fn age_ms(timestamp_us: i64, now_us: i64) -> Option<u32> {
    if timestamp_us <= 0 || now_us <= 0 {
        return None;
    }
    let d = now_us - timestamp_us;
    (0..=3_600_000_000)
        .contains(&d)
        .then_some((d / 1000) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bssid_parsing() {
        assert_eq!(
            parse_bssid("00:1a:2B:3c:4d:5e"),
            Some(Bssid([0, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e]))
        );
        assert_eq!(parse_bssid("00:1a:2b:3c:4d"), None);
        assert_eq!(parse_bssid("00:1a:2b:3c:4d:5e:6f"), None);
        assert_eq!(parse_bssid("0:1a:2b:3c:4d:5e"), None);
        assert_eq!(parse_bssid("zz:1a:2b:3c:4d:5e"), None);
        assert!(is_placeholder_bssid(
            &parse_bssid("02:00:00:00:00:00").unwrap()
        ));
        assert!(!is_placeholder_bssid(
            &parse_bssid("02:00:00:00:00:01").unwrap()
        ));
    }

    #[test]
    fn ssid_cleaning() {
        assert_eq!(clean_ssid("\"Office\"").as_deref(), Some("Office"));
        assert_eq!(clean_ssid("<unknown ssid>"), None);
        assert_eq!(clean_ssid("\"\""), None);
        assert_eq!(clean_ssid(""), None);
        assert_eq!(
            clean_ssid("4f6666696365").as_deref(),
            Some("4f6666696365"),
            "unquoted (hex) names stay as they are"
        );
        assert_eq!(
            clean_ssid("\"a \"quoted\" name\"").as_deref(),
            Some("a \"quoted\" name")
        );
    }

    #[test]
    fn android_standards() {
        assert_eq!(standard_from_android(6), Some(WifiStandard::Wifi6));
        assert_eq!(standard_from_android(8), Some(WifiStandard::Wifi7));
        assert_eq!(standard_from_android(0), None);
        assert_eq!(standard_from_android(7), None);
    }

    #[test]
    fn signal_scale_and_validity() {
        assert_eq!(
            (
                signal_pct(-100),
                signal_pct(-75),
                signal_pct(-50),
                signal_pct(-30)
            ),
            (0, 50, 100, 100)
        );
        assert_eq!(valid_rssi(-127), None);
        assert_eq!(valid_rssi(0), None);
        assert_eq!(valid_rssi(-61), Some(-61));
        assert_eq!((valid_freq(-1), valid_freq(2412)), (None, Some(2412)));
        assert_eq!((mbps(-1), mbps(0), mbps(866)), (None, None, Some(866.0)));
    }

    #[test]
    fn dhcp_info_ints_are_little_endian() {
        // 192.168.1.1 → octets c0 a8 01 01 → stored with the first octet in the low byte
        let v = i32::from_le_bytes([192, 168, 1, 1]);
        assert_eq!(ipv4_from_le_int(v), Some(Ipv4Addr::new(192, 168, 1, 1)));
        assert_eq!(ipv4_from_le_int(0), None);
        // top bit set (octet ≥ 128) comes through as a negative int
        assert_eq!(
            ipv4_from_le_int(i32::from_le_bytes([10, 0, 0, 200])),
            Some(Ipv4Addr::new(10, 0, 0, 200))
        );
    }

    #[test]
    fn addresses_and_masks() {
        assert_eq!(parse_ip("fe80::1%wlan0"), Some("fe80::1".parse().unwrap()));
        assert_eq!(
            parse_ip("192.168.0.7"),
            Some("192.168.0.7".parse().unwrap())
        );
        assert_eq!(parse_ip("nonsense"), None);
        assert_eq!(prefix_to_mask(24), Some(Ipv4Addr::new(255, 255, 255, 0)));
        assert_eq!(prefix_to_mask(0), Some(Ipv4Addr::UNSPECIFIED));
        assert_eq!(prefix_to_mask(32), Some(Ipv4Addr::BROADCAST));
        assert_eq!(prefix_to_mask(33), None);
    }

    #[test]
    fn scan_age() {
        assert_eq!(age_ms(9_000_000, 12_500_000), Some(3500));
        assert_eq!(age_ms(0, 12_500_000), None);
        assert_eq!(age_ms(13_000_000, 12_500_000), None, "in the future");
        assert_eq!(age_ms(1, 4_000_000_000_000), None, "older than an hour");
    }
}
