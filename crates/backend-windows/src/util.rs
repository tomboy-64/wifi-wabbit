//! Small conversions between what Windows hands out and what the core models use.
//! Pure functions – tested on every host.

#![allow(unsafe_code)] // reads NUL-terminated wide strings the OS returned

use windows_sys::Win32::NetworkManagement::WiFi::{
    DOT11_AUTH_ALGO_80211_OPEN, DOT11_AUTH_ALGO_80211_SHARED_KEY, DOT11_AUTH_ALGO_OWE,
    DOT11_AUTH_ALGO_RSNA, DOT11_AUTH_ALGO_RSNA_PSK, DOT11_AUTH_ALGO_WPA, DOT11_AUTH_ALGO_WPA_PSK,
    DOT11_AUTH_ALGO_WPA3, DOT11_AUTH_ALGO_WPA3_ENT, DOT11_AUTH_ALGO_WPA3_SAE,
    DOT11_CIPHER_ALGO_CCMP, DOT11_CIPHER_ALGO_CCMP_256, DOT11_CIPHER_ALGO_GCMP,
    DOT11_CIPHER_ALGO_GCMP_256, DOT11_CIPHER_ALGO_NONE, DOT11_CIPHER_ALGO_TKIP,
    DOT11_CIPHER_ALGO_WEP, DOT11_CIPHER_ALGO_WEP40, DOT11_CIPHER_ALGO_WEP104, DOT11_SSID,
    dot11_phy_type_eht, dot11_phy_type_he, dot11_phy_type_ht, dot11_phy_type_vht,
};
use windows_sys::core::GUID;

use wifi_wabbit_core::models::{AssocFacts, WifiStandard};

// ───────────────────────── GUID (adapter id) ─────────────────────────

/// `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}`, upper case – the spelling `GetAdaptersAddresses`
/// and `GetAdaptersInfo` use for `AdapterName`, and the adapter id in the model.
pub fn guid_to_string(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7]
    )
}

/// Accepts `{…}` or bare, any case.
pub fn guid_from_str(s: &str) -> Option<GUID> {
    let t = s.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = t.split('-').collect();
    let [a, b, c, d, e] = parts[..] else {
        return None;
    };
    if (a.len(), b.len(), c.len(), d.len(), e.len()) != (8, 4, 4, 4, 12) {
        return None;
    }
    // `from_str_radix` also takes a leading `+`; a GUID has hex digits only
    if ![a, b, c, d, e]
        .iter()
        .all(|part| part.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    let tail = format!("{d}{e}");
    let mut data4 = [0u8; 8];
    for (i, byte) in data4.iter_mut().enumerate() {
        *byte = u8::from_str_radix(tail.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(GUID {
        data1: u32::from_str_radix(a, 16).ok()?,
        data2: u16::from_str_radix(b, 16).ok()?,
        data3: u16::from_str_radix(c, 16).ok()?,
        data4,
    })
}

pub fn same_guid(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

// ───────────────────────── Strings ─────────────────────────

/// UTF-16 up to the first NUL (a fixed-size array like `strProfileName`).
pub fn wide_to_string(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

/// # Safety
/// `p` is null or points to a NUL-terminated UTF-16 string that stays valid for the call.
pub unsafe fn wide_ptr_to_string(p: *const u16) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let mut n = 0usize;
    // SAFETY: the caller guarantees NUL termination; we stop at the first NUL.
    while unsafe { *p.add(n) } != 0 {
        n += 1;
        if n > 1 << 16 {
            break; // not a sane string – do not run off into memory
        }
    }
    // SAFETY: `n` elements were just read successfully.
    Some(String::from_utf16_lossy(unsafe {
        std::slice::from_raw_parts(p, n)
    }))
}

/// # Safety
/// `p` is null or points to a NUL-terminated ANSI string that stays valid for the call.
pub unsafe fn ansi_ptr_to_string(p: *const u8) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let mut n = 0usize;
    // SAFETY: the caller guarantees NUL termination; we stop at the first NUL.
    while unsafe { *p.add(n) } != 0 {
        n += 1;
        if n > 1 << 16 {
            break; // not a sane string – do not run off into memory
        }
    }
    // SAFETY: `n` bytes were just read successfully.
    Some(String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(p, n) }).into_owned())
}

/// NUL-terminated ANSI (`[i8; N]` as in `IP_ADAPTER_INFO`).
pub fn c_chars_to_string(c: &[i8]) -> String {
    let bytes: Vec<u8> = c
        .iter()
        .take_while(|&&b| b != 0)
        .map(|&b| b as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// SSID bytes. Length 0 or only NULs = hidden network ⇒ `None`.
pub fn ssid_to_string(s: &DOT11_SSID) -> Option<String> {
    let n = (s.uSSIDLength as usize).min(s.ucSSID.len());
    let b = &s.ucSSID[..n];
    if b.iter().all(|&c| c == 0) {
        return None;
    }
    Some(String::from_utf8_lossy(b).into_owned())
}

pub fn fmt_mac(m: &[u8]) -> String {
    m.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

// ───────────────────────── Radio ─────────────────────────

/// PHY type of the connection / BSS (`DOT11_PHY_TYPE`) as generation. Types that
/// say nothing about the generation (OFDM, ERP, "unknown", …) give `None`.
pub fn phy_standard(phy: i32) -> Option<WifiStandard> {
    match phy {
        p if p == dot11_phy_type_ht => Some(WifiStandard::Wifi4),
        p if p == dot11_phy_type_vht => Some(WifiStandard::Wifi5),
        p if p == dot11_phy_type_he => Some(WifiStandard::Wifi6),
        p if p == dot11_phy_type_eht => Some(WifiStandard::Wifi7),
        _ => None,
    }
}

// ───────────────────────── Security ─────────────────────────

/// What the connection's `WLAN_SECURITY_ATTRIBUTES` say (`DOT11_AUTH_ALGORITHM`,
/// `DOT11_CIPHER_ALGORITHM`), in the names of the other platforms (IEEE, see
/// `ie_parser::akm_name`). Windows names the algorithm, not the suite: an FT or SHA-256 variant is
/// not told apart from the plain one, and WPA (not WPA2) keeps its own names. An algorithm or a
/// cipher that says nothing about this link (a management cipher, "use the group cipher", a
/// vendor value) leaves its field empty. PMF and FT are not reported.
pub fn security_facts(auth: i32, cipher: i32) -> AssocFacts {
    let akm = match auth {
        a if a == DOT11_AUTH_ALGO_80211_OPEN => Some("none"),
        a if a == DOT11_AUTH_ALGO_80211_SHARED_KEY => Some("shared-key"),
        a if a == DOT11_AUTH_ALGO_WPA => Some("WPA-802.1X"),
        a if a == DOT11_AUTH_ALGO_WPA_PSK => Some("WPA-PSK"),
        a if a == DOT11_AUTH_ALGO_RSNA => Some("802.1X"),
        a if a == DOT11_AUTH_ALGO_RSNA_PSK => Some("PSK"),
        // WPA3-Enterprise 192-bit (the name `DOT11_AUTH_ALGO_WPA3_ENT_192` has the same value)
        a if a == DOT11_AUTH_ALGO_WPA3 => Some("802.1X-SuiteB-192"),
        a if a == DOT11_AUTH_ALGO_WPA3_SAE => Some("SAE"),
        a if a == DOT11_AUTH_ALGO_OWE => Some("OWE"),
        a if a == DOT11_AUTH_ALGO_WPA3_ENT => Some("802.1X"),
        _ => None,
    };
    let cipher = match cipher {
        c if c == DOT11_CIPHER_ALGO_NONE => Some("none"),
        c if c == DOT11_CIPHER_ALGO_WEP40 => Some("WEP-40"),
        c if c == DOT11_CIPHER_ALGO_WEP104 => Some("WEP-104"),
        c if c == DOT11_CIPHER_ALGO_WEP => Some("WEP"),
        c if c == DOT11_CIPHER_ALGO_TKIP => Some("TKIP"),
        c if c == DOT11_CIPHER_ALGO_CCMP => Some("CCMP-128"),
        c if c == DOT11_CIPHER_ALGO_CCMP_256 => Some("CCMP-256"),
        c if c == DOT11_CIPHER_ALGO_GCMP => Some("GCMP-128"),
        c if c == DOT11_CIPHER_ALGO_GCMP_256 => Some("GCMP-256"),
        _ => None,
    };
    AssocFacts {
        akm: akm.map(Into::into),
        cipher: cipher.map(Into::into),
        ..AssocFacts::default()
    }
}

/// Windows reports the centre frequency in **kHz**.
pub fn khz_to_mhz(khz: u32) -> u32 {
    khz.saturating_add(500) / 1000 // 2_412_000 → 2412; rounds to the nearest MHz
}

/// Frequency of a channel number when only the number is known (`wlan_intf_opcode_channel_number`).
/// 6 GHz channels overlap the 5 GHz numbers, so 5 GHz wins for 36–177: a guess that is only used
/// when the BSS cache has no entry for the current AP.
pub fn freq_of_channel(ch: u32) -> Option<u32> {
    match ch {
        1..=13 => Some(2407 + 5 * ch),
        14 => Some(2484),
        32..=177 => Some(5000 + 5 * ch),
        _ => None,
    }
}

/// 0–100 → dBm, the usual linear mapping (0 % = −100 dBm, 100 % = −50 dBm). Only for display
/// when Windows gives no dBm at all; the caller says so.
pub fn quality_to_dbm(q: u32) -> i16 {
    (q.min(100) as i16) / 2 - 100
}

/// The value `IP_UNICAST_IF` / `IPV6_UNICAST_IF` expects: the interface index in **network byte
/// order for IPv4**, in host order for IPv6.
pub fn unicast_if_value(ipv6: bool, if_index: u32) -> u32 {
    if ipv6 { if_index } else { if_index.to_be() }
}

// ───────────────────────── Time ─────────────────────────

const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000; // 1601 → 1970 in 100 ns
/// 2000-01-01 as FILETIME. Anything below is not a FILETIME for sure.
const FILETIME_Y2000: u64 = 125_911_584_000_000_000;
const MAX_PLAUSIBLE_AGE_MS: u64 = 24 * 3600 * 1000;

/// Age of a BSS entry from `ullHostTimestamp`.
///
/// Windows documents the value only as "host timestamp"; in practice it is a FILETIME (100 ns
/// since 1601). That is **checked, not assumed**: if the value does not look like a recent
/// FILETIME the age is `None` (unknown) rather than a made-up number.
pub fn age_ms(host_timestamp: u64, now_unix_ms: i64) -> Option<u32> {
    if host_timestamp < FILETIME_Y2000 {
        return None;
    }
    let now_ft = (now_unix_ms.max(0) as u64)
        .checked_mul(10_000)?
        .checked_add(FILETIME_UNIX_EPOCH)?;
    let diff_ms = now_ft.checked_sub(host_timestamp)? / 10_000;
    (diff_ms <= MAX_PLAUSIBLE_AGE_MS).then_some(diff_ms as u32)
}

/// `time_t` seconds (as in `IP_ADAPTER_INFO::LeaseObtained`) → Unix ms. 0 = "no lease time".
pub fn time_t_to_ms(t: i64) -> Option<i64> {
    (t > 0).then(|| t.saturating_mul(1000))
}

// ───────────────────────── Statistics ─────────────────────────

/// Median (mean of the middle two for an even count); sorts `v`.
pub fn median(v: &mut [f32]) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    Some(if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_round_trip_and_spelling() {
        let s = "{3F2504E0-4F89-11D3-9A0C-0305E82C3301}";
        let g = guid_from_str(s).unwrap();
        assert_eq!((g.data1, g.data2, g.data3), (0x3F2504E0, 0x4F89, 0x11D3));
        assert_eq!(g.data4, [0x9A, 0x0C, 0x03, 0x05, 0xE8, 0x2C, 0x33, 0x01]);
        assert_eq!(guid_to_string(&g), s);
        // lower case and without braces are accepted, output is always the canonical spelling
        assert_eq!(
            guid_to_string(&guid_from_str("3f2504e0-4f89-11d3-9a0c-0305e82c3301").unwrap()),
            s
        );
        for bad in [
            "",
            "wlan0",
            "{3F2504E0-4F89-11D3-9A0C}",
            "{3F2504E0-4F89-11D3-9A0C-0305E82C33ZZ}",
            "{3F2504E0-4F89-11D3-9A0C-0305E82C330}",
            // a sign is no hex digit (from_str_radix would take it), nor is a multibyte character
            "{+F2504E0-4F89-11D3-9A0C-0305E82C3301}",
            "{3F2504E0-+F89-11D3-9A0C-0305E82C3301}",
            "{3F2504E0-4F89-11D3-9A0C-+305E82C3301}",
            "{3F2504E0-4F89-11D3-9A0C-0305E82C33é}",
        ] {
            assert!(guid_from_str(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn wide_strings_stop_at_nul() {
        let mut w = [0u16; 8];
        for (i, c) in "Wi-Fi".encode_utf16().enumerate() {
            w[i] = c;
        }
        assert_eq!(wide_to_string(&w), "Wi-Fi");
        assert_eq!(wide_to_string(&[]), "");
        let full: Vec<u16> = "abc".encode_utf16().collect();
        assert_eq!(wide_to_string(&full), "abc"); // no terminator at all
        let z: Vec<u16> = "Büro\0".encode_utf16().collect();
        // SAFETY: `z` is NUL-terminated and alive.
        assert_eq!(
            unsafe { wide_ptr_to_string(z.as_ptr()) }.as_deref(),
            Some("Büro")
        );
        // SAFETY: null is allowed.
        assert_eq!(unsafe { wide_ptr_to_string(std::ptr::null()) }, None);
    }

    #[test]
    fn ansi_pointers_stop_at_nul_and_are_capped() {
        let z = b"{ABC}-\xFF\0tail\0";
        // SAFETY: `z` is NUL-terminated and alive.
        assert_eq!(
            unsafe { ansi_ptr_to_string(z.as_ptr()) }.as_deref(),
            Some("{ABC}-\u{FFFD}") // a byte that is not UTF-8 is replaced, not an error
        );
        // SAFETY: null is allowed.
        assert_eq!(unsafe { ansi_ptr_to_string(std::ptr::null()) }, None);
        // a "string" with no terminator for 100 000 bytes: the read stops at the cap, far short of
        // the end of the allocation (the NUL at the end only keeps this test itself in bounds)
        let mut long = vec![b'a'; 100_000];
        long.push(0);
        // SAFETY: `long` is NUL-terminated and alive.
        let got = unsafe { ansi_ptr_to_string(long.as_ptr()) }.unwrap();
        assert_eq!(got.len(), (1 << 16) + 1);
        // an empty string
        // SAFETY: a lone NUL.
        assert_eq!(
            unsafe { ansi_ptr_to_string(c"".as_ptr().cast()) }.as_deref(),
            Some("")
        );
    }

    #[test]
    fn ssid_hidden_and_utf8() {
        let mut s = DOT11_SSID {
            uSSIDLength: 4,
            ucSSID: [0; 32],
        };
        s.ucSSID[..4].copy_from_slice(b"Corp");
        assert_eq!(ssid_to_string(&s).as_deref(), Some("Corp"));
        assert_eq!(
            ssid_to_string(&DOT11_SSID {
                uSSIDLength: 0,
                ucSSID: [0; 32]
            }),
            None
        );
        assert_eq!(
            ssid_to_string(&DOT11_SSID {
                uSSIDLength: 3,
                ucSSID: [0; 32]
            }),
            None
        ); // only NULs
        // a length beyond the array must not panic
        assert!(
            ssid_to_string(&DOT11_SSID {
                uSSIDLength: 99,
                ucSSID: [b'x'; 32]
            })
            .is_some_and(|t| t.len() == 32)
        );
        assert_eq!(
            c_chars_to_string(&[b'{' as i8, b'A' as i8, 0, b'Z' as i8]),
            "{A"
        );
    }

    #[test]
    fn standards_from_phy_type() {
        assert_eq!(phy_standard(7), Some(WifiStandard::Wifi4));
        assert_eq!(phy_standard(8), Some(WifiStandard::Wifi5));
        assert_eq!(phy_standard(10), Some(WifiStandard::Wifi6));
        assert_eq!(phy_standard(11), Some(WifiStandard::Wifi7));
        assert_eq!(phy_standard(4), None); // OFDM says nothing about the generation
        assert_eq!(phy_standard(0), None);
    }

    #[test]
    fn frequencies_and_channels() {
        assert_eq!(khz_to_mhz(2_412_000), 2412);
        assert_eq!(khz_to_mhz(5_180_000), 5180);
        assert_eq!(khz_to_mhz(0), 0);
        assert_eq!(freq_of_channel(6), Some(2437));
        assert_eq!(freq_of_channel(14), Some(2484));
        assert_eq!(freq_of_channel(36), Some(5180));
        assert_eq!(freq_of_channel(0), None);
        assert_eq!(freq_of_channel(500), None);
        assert_eq!(
            (
                quality_to_dbm(0),
                quality_to_dbm(100),
                quality_to_dbm(60),
                quality_to_dbm(250)
            ),
            (-100, -50, -70, -50)
        );
    }

    #[test]
    fn age_is_only_given_for_a_plausible_filetime() {
        let now_ms = 1_800_000_000_000i64; // some day in 2027
        let ft = |ms_ago: u64| (now_ms as u64 * 10_000 + FILETIME_UNIX_EPOCH) - ms_ago * 10_000;
        assert_eq!(age_ms(ft(0), now_ms), Some(0));
        assert_eq!(age_ms(ft(4_500), now_ms), Some(4_500));
        // in the future (clock skew): unknown, not 0
        assert_eq!(age_ms(ft(0) + 50_000_000, now_ms), None);
        // older than a day: the entry is not "recent" evidence – unknown
        assert_eq!(age_ms(ft(2 * 24 * 3600 * 1000), now_ms), None);
        // not a FILETIME at all (a tick count, a TSF timer, 0)
        for v in [0u64, 123_456_789, 98_765_432_100_000] {
            assert_eq!(age_ms(v, now_ms), None, "{v}");
        }
        assert_eq!(time_t_to_ms(0), None);
        assert_eq!(time_t_to_ms(1_700_000_000), Some(1_700_000_000_000));
    }

    #[test]
    fn unicast_if_index_byte_order() {
        // index 12 = 0x0000000C: IPv4 wants the bytes 00 00 00 0C in memory (big endian)
        assert_eq!(unicast_if_value(false, 12).to_ne_bytes(), [0, 0, 0, 12]);
        assert_eq!(unicast_if_value(true, 12), 12);
    }

    #[test]
    fn median_of_odd_and_even() {
        assert_eq!(median(&mut []), None);
        assert_eq!(median(&mut [3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&mut [4.0, 1.0, 2.0, 3.0]), Some(2.5));
    }

    #[test]
    fn security_names_follow_the_other_platforms() {
        let f = |a, c| {
            let s = security_facts(a, c);
            (s.akm, s.cipher)
        };
        let some = |a: &str, c: &str| (Some(a.to_string()), Some(c.to_string()));
        assert_eq!(
            f(DOT11_AUTH_ALGO_RSNA_PSK, DOT11_CIPHER_ALGO_CCMP),
            some("PSK", "CCMP-128")
        );
        assert_eq!(
            f(DOT11_AUTH_ALGO_WPA3_SAE, DOT11_CIPHER_ALGO_CCMP),
            some("SAE", "CCMP-128")
        );
        assert_eq!(
            f(DOT11_AUTH_ALGO_WPA3_SAE, DOT11_CIPHER_ALGO_GCMP_256),
            some("SAE", "GCMP-256")
        );
        assert_eq!(
            f(DOT11_AUTH_ALGO_RSNA, DOT11_CIPHER_ALGO_CCMP),
            some("802.1X", "CCMP-128")
        );
        assert_eq!(
            f(DOT11_AUTH_ALGO_WPA3, DOT11_CIPHER_ALGO_GCMP_256),
            some("802.1X-SuiteB-192", "GCMP-256")
        );
        assert_eq!(
            f(DOT11_AUTH_ALGO_OWE, DOT11_CIPHER_ALGO_CCMP),
            some("OWE", "CCMP-128")
        );
        assert_eq!(
            f(DOT11_AUTH_ALGO_WPA_PSK, DOT11_CIPHER_ALGO_TKIP),
            some("WPA-PSK", "TKIP")
        );
        // an open network: no suite, no cipher – the names the `ap_akm` column uses for it
        assert_eq!(
            f(DOT11_AUTH_ALGO_80211_OPEN, DOT11_CIPHER_ALGO_NONE),
            some("none", "none")
        );
        assert_eq!(
            f(DOT11_AUTH_ALGO_80211_OPEN, DOT11_CIPHER_ALGO_WEP104),
            some("none", "WEP-104")
        );
        // 192-bit WPA3 has two names in windows-sys, one value
        assert_eq!(
            DOT11_AUTH_ALGO_WPA3,
            windows_sys::Win32::NetworkManagement::WiFi::DOT11_AUTH_ALGO_WPA3_ENT_192
        );
        // what says nothing about the link stays empty: a management cipher, "use the group
        // cipher" (0x100), a vendor algorithm
        assert_eq!(f(-1, 256), (None, None));
        assert_eq!(f(DOT11_AUTH_ALGO_RSNA_PSK, 6), (Some("PSK".into()), None));
        // PMF and FT are not reported
        let s = security_facts(DOT11_AUTH_ALGO_WPA3_SAE, DOT11_CIPHER_ALGO_CCMP);
        assert_eq!((s.pmf, s.ft), (None, None));
    }
}
