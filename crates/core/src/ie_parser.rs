//! 802.11 Information Element parser for k/v/r.
//!
//! Input: raw IE bytes (TLV sequence) from a beacon/probe response –
//! Windows `WLAN_BSS_ENTRY` (ulIeOffset/ulIeSize), Linux nl80211
//! (`NL80211_BSS_INFORMATION_ELEMENTS` / `NL80211_BSS_BEACON_IES`),
//! Android `ScanResult.getInformationElements()` (API 30+, empty on some
//! devices → then `NotMeasurable`).
//!
//! The result is a **measurement** (`Feature::Supported/NotSupported`),
//! not an estimate.

use crate::channel_plan;
use crate::models::{
    AssocFacts, Band, CountryInfo, Feature, NetworkCapabilities, RadioInfo, RsnInfo, WifiStandard,
};

const EID_RSN: u8 = 48;
const EID_MOBILITY_DOMAIN: u8 = 54;
const EID_FAST_BSS_TRANSITION: u8 = 55;
const EID_SSID: u8 = 0;
const EID_COUNTRY: u8 = 7;
const EID_HT_OPERATION: u8 = 61;
const EID_VHT_OPERATION: u8 = 192;
const EXT_HE_OPERATION: u8 = 36;
const EXT_EHT_OPERATION: u8 = 106;
const EID_HT_CAPS: u8 = 45;
const EID_RM_ENABLED_CAPS: u8 = 70;
const EID_VHT_CAPS: u8 = 191;
const EID_EXTENSION: u8 = 255;
const EXT_HE_CAPS: u8 = 35;
const EXT_EHT_CAPS: u8 = 108;
const EID_EXT_CAPS: u8 = 127;

/// OUI 00-0F-AC, suite types with Fast Transition (IEEE 802.11-2020, Table 9-190):
/// 3 FT-802.1X, 4 FT-PSK, 9 FT-SAE, 13 FT-802.1X-SHA384, 16/17 FT-FILS,
/// 19 FT-PSK-SHA384, 25 FT-SAE-EXT-KEY.
const FT_AKM_TYPES: [u8; 8] = [3, 4, 9, 13, 16, 17, 19, 25];

/// Iterates over TLVs; stops cleanly at truncated elements.
pub fn iter_ies(mut data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    std::iter::from_fn(move || {
        if data.len() < 2 {
            return None;
        }
        let (id, len) = (data[0], data[1] as usize);
        if data.len() < 2 + len {
            return None; // truncated → ignore
        }
        let body = &data[2..2 + len];
        data = &data[2 + len..];
        Some((id, body))
    })
}

fn bit(bytes: &[u8], bit_index: usize) -> bool {
    bytes
        .get(bit_index / 8)
        .map(|b| b & (1 << (bit_index % 8)) != 0)
        .unwrap_or(false) // bits beyond the element length are 0 according to the standard
}

fn rsn_has_ft_akm(body: &[u8]) -> Option<bool> {
    // Version(2) Group-Cipher(4) PW-Count(2) PW-List(4*n) AKM-Count(2) AKM-List(4*m)
    if body.len() < 8 {
        return None;
    }
    let pw_count = u16::from_le_bytes([body[6], body[7]]) as usize;
    let akm_off = 8 + 4 * pw_count;
    let akm_count = u16::from_le_bytes([*body.get(akm_off)?, *body.get(akm_off + 1)?]) as usize;
    let list = body.get(akm_off + 2..akm_off + 2 + 4 * akm_count)?;
    Some(
        list.as_chunks::<4>()
            .0
            .iter()
            .any(|s| s[..3] == [0x00, 0x0F, 0xAC] && FT_AKM_TYPES.contains(&s[3])),
    )
}

/// Name of a key management suite (IEEE 802.11-2020, Table 9-190; OUI 00-0F-AC). Other OUIs and
/// types the table does not know show as `oui:type`, e.g. `00-50-f2:2`.
pub fn akm_name(s: [u8; 4]) -> String {
    if s[..3] == [0x00, 0x0F, 0xAC] {
        let n = match s[3] {
            1 => "802.1X",
            2 => "PSK",
            3 => "FT-802.1X",
            4 => "FT-PSK",
            5 => "802.1X-SHA256",
            6 => "PSK-SHA256",
            8 => "SAE",
            9 => "FT-SAE",
            11 => "802.1X-SuiteB",
            12 => "802.1X-SuiteB-192",
            13 => "FT-802.1X-SHA384",
            14 => "FILS-SHA256",
            15 => "FILS-SHA384",
            16 => "FT-FILS-SHA256",
            17 => "FT-FILS-SHA384",
            18 => "OWE",
            19 => "FT-PSK-SHA384",
            20 => "PSK-SHA384",
            24 => "SAE-EXT",
            25 => "FT-SAE-EXT",
            _ => "",
        };
        if !n.is_empty() {
            return n.into();
        }
    }
    suite_oui_type(s)
}

/// Name of a cipher suite (IEEE 802.11-2020, Table 9-188; OUI 00-0F-AC), see [`akm_name`].
pub fn cipher_name(s: [u8; 4]) -> String {
    if s[..3] == [0x00, 0x0F, 0xAC] {
        let n = match s[3] {
            1 => "WEP-40",
            2 => "TKIP",
            4 => "CCMP-128",
            5 => "WEP-104",
            6 => "BIP-CMAC-128",
            8 => "GCMP-128",
            9 => "GCMP-256",
            10 => "CCMP-256",
            11 => "BIP-GMAC-128",
            12 => "BIP-GMAC-256",
            13 => "BIP-CMAC-256",
            _ => "",
        };
        if !n.is_empty() {
            return n.into();
        }
    }
    suite_oui_type(s)
}

fn suite_oui_type(s: [u8; 4]) -> String {
    format!("{:02x}-{:02x}-{:02x}:{}", s[0], s[1], s[2], s[3])
}

/// The RSN element: Version(2) Group cipher(4) Pairwise count(2) Pairwise(4·n) AKM count(2)
/// AKM(4·m) Capabilities(2). `None` if the suite lists are cut off; missing capabilities count
/// as 0 (the standard allows the element to end after the AKM list).
pub fn parse_rsn(body: &[u8]) -> Option<RsnInfo> {
    let le = |at: usize| Some(u16::from_le_bytes([*body.get(at)?, *body.get(at + 1)?]) as usize);
    let suites = |from: usize, n: usize| -> Option<&[u8]> { body.get(from..from + 4 * n) };
    let pw_n = le(6)?;
    let pairwise = suites(8, pw_n)?;
    let akm_at = 8 + 4 * pw_n;
    let akm_n = le(akm_at)?;
    let akms = suites(akm_at + 2, akm_n)?;
    let caps = le(akm_at + 2 + 4 * akm_n).unwrap_or(0);
    let names = |l: &[u8], f: fn([u8; 4]) -> String| -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for c in l.as_chunks::<4>().0 {
            let n = f(*c);
            if !v.contains(&n) {
                v.push(n);
            }
        }
        v
    };
    Some(RsnInfo {
        akms: names(akms, akm_name),
        pairwise: names(pairwise, cipher_name),
        mfpc: caps & 0x80 != 0,
        mfpr: caps & 0x40 != 0,
    })
}

/// A Fast BSS Transition element that is **in use**: Fast Transition (not only the first
/// association inside a mobility domain, whose FT element carries the key holder IDs but a
/// zero MIC). Layout: MIC control(2) MIC(16) ANonce(32) SNonce(32) …
fn ftie_in_use(body: &[u8]) -> bool {
    body.get(2..18)
        .is_some_and(|mic| mic.iter().any(|b| *b != 0))
}

/// What the IEs of an association request or response say about the exchange. Both carry the
/// RSN element (a response only for Fast Transition) and the FT element, so one reader serves
/// both. `ft` is `Some` as soon as there are IEs: a successful exchange without an FT element
/// that has a MIC was no Fast Transition.
pub fn parse_assoc_ies(ies: &[u8]) -> AssocFacts {
    let mut f = AssocFacts::default();
    if ies.is_empty() {
        return f;
    }
    let mut ft = false;
    for (id, body) in iter_ies(ies) {
        match id {
            // A request names the one suite it chose; a list of several is no choice.
            EID_RSN => {
                if let Some(r) = parse_rsn(body) {
                    if let [a] = r.akms.as_slice() {
                        f.akm = Some(a.clone());
                    }
                    if let [c] = r.pairwise.as_slice() {
                        f.cipher = Some(c.clone());
                    }
                }
            }
            EID_FAST_BSS_TRANSITION => ft |= ftie_in_use(body),
            _ => {}
        }
    }
    f.ft = Some(ft);
    f
}

/// SSID from tag 0. Empty or only null bytes = hidden SSID ⇒ `None`.
pub fn parse_ssid(ies: &[u8]) -> Option<String> {
    let (_, body) = iter_ies(ies).find(|(id, _)| *id == EID_SSID)?;
    if body.iter().all(|b| *b == 0) {
        return None;
    }
    Some(String::from_utf8_lossy(body).into_owned())
}

/// Highest advertised PHY generation from the capability IEs:
/// HT (45) ⇒ Wi-Fi 4, VHT (191) ⇒ 5, HE (Ext 35) ⇒ 6, EHT (Ext 108) ⇒ 7.
/// Wi-Fi 8 is provided for in the model but not yet detected here.
pub fn parse_standard(ies: &[u8]) -> WifiStandard {
    let mut s = WifiStandard::Legacy;
    for (id, body) in iter_ies(ies) {
        let g = match id {
            EID_HT_CAPS => WifiStandard::Wifi4,
            EID_VHT_CAPS => WifiStandard::Wifi5,
            EID_EXTENSION => match body.first() {
                Some(&EXT_HE_CAPS) => WifiStandard::Wifi6,
                Some(&EXT_EHT_CAPS) => WifiStandard::Wifi7,
                _ => continue,
            },
            _ => continue,
        };
        s = s.max(g);
    }
    s
}

pub fn parse_capabilities(ies: &[u8]) -> NetworkCapabilities {
    if ies.is_empty() {
        return NetworkCapabilities::default(); // everything NotMeasurable
    }

    let mut caps = NetworkCapabilities {
        // Empty/missing IEs are excluded above: from here on, "not
        // present = not offered" applies.
        k: Feature::NotSupported,
        v: Feature::NotSupported,
        r: Feature::NotSupported,
        ..Default::default()
    };

    let mut mde: Option<(u16, u8)> = None;
    let mut ft_akm: Option<bool> = None;

    for (id, body) in iter_ies(ies) {
        match id {
            // 802.11k – RM Enabled Capabilities, octet 0:
            // bit 1 Neighbor Report, bit 4 Beacon Passive, bit 5 Beacon Active
            EID_RM_ENABLED_CAPS if !body.is_empty() => {
                let nr = bit(body, 1);
                let beacon = bit(body, 4) || bit(body, 5);
                caps.k_neighbor_report = Some(nr);
                caps.k_beacon_report = Some(beacon);
                if nr || beacon {
                    caps.k = Feature::Supported;
                }
            }
            // 802.11v – Extended Capabilities: bit 19 BSS Transition,
            // bit 17 WNM sleep mode (bit 22 would be "Multiple BSSID"!)
            EID_EXT_CAPS => {
                let bss_transition = bit(body, 19);
                if bss_transition {
                    caps.v = Feature::Supported;
                }
                caps.v_bss_transition = Some(bss_transition);
                caps.v_wnm_sleep = Some(bit(body, 17));
            }
            // 802.11r – Mobility Domain: MDID(2) + FT Capability and Policy(1)
            EID_MOBILITY_DOMAIN if body.len() >= 3 => {
                mde = Some((u16::from_le_bytes([body[0], body[1]]), body[2]));
            }
            EID_RSN => ft_akm = rsn_has_ft_akm(body),
            _ => {}
        }
    }

    if let Some((mdid, policy)) = mde {
        caps.mdid = Some(mdid);
        caps.r_over_ds = Some(policy & 0x01 != 0);
        // MDE alone is not enough (e.g. "Adaptive 11r"): the AP must offer an
        // FT AKM in the RSN.
        if ft_akm == Some(true) {
            caps.r = Feature::Supported;
        }
    }
    caps
}

/// Country element (ID 7): code, environment and the channels of its sub-band triplets.
/// Triplets with a first byte of 201 or more are operating classes (6 GHz) and carry no
/// channel list.
fn parse_country(body: &[u8]) -> Option<CountryInfo> {
    let code = body.get(..2)?;
    if !code.iter().all(u8::is_ascii_alphabetic) {
        return None;
    }
    let environment = match body.get(2) {
        Some(b'I') => 'I',
        Some(b'O') => 'O',
        _ => ' ',
    };
    let mut channels: Vec<u16> = Vec::new();
    for t in body.get(3..).unwrap_or_default().as_chunks::<3>().0 {
        let (first, count) = (u16::from(t[0]), u16::from(t[1]));
        if first == 0 || first >= 201 {
            continue;
        }
        // Up to 14 the channels are 1 apart (2.4 GHz), above they are 4 apart.
        let step = if first <= 14 { 1 } else { 4 };
        channels.extend((0..count.min(64)).map(|i| first + step * i));
    }
    channels.sort_unstable();
    channels.dedup();
    Some(CountryInfo {
        code: String::from_utf8_lossy(code).to_ascii_uppercase(),
        environment,
        channels,
    })
}

/// Channel width in MHz from the HE Operation element's 6 GHz Operation Information
/// (Ext 36): `[ext id, params(3), BSS colour, basic MCS(2), …]`. Also returns the
/// two centre channel numbers.
fn he_6ghz_width(body: &[u8]) -> Option<(u16, [u16; 2])> {
    let params = u32::from_le_bytes([*body.get(1)?, *body.get(2)?, *body.get(3)?, 0]);
    let mut off = 7;
    if params & (1 << 14) != 0 {
        off += 3; // VHT Operation Information
    }
    if params & (1 << 15) != 0 {
        off += 1; // Max Co-Hosted BSSID Indicator
    }
    if params & (1 << 17) == 0 {
        return None; // no 6 GHz Operation Information: a 2.4/5 GHz AP
    }
    let info = body.get(off..off + 5)?; // primary, control, CCFS0, CCFS1, min rate
    let (c0, c1) = (info[2], info[3]);
    let w = match info[1] & 3 {
        0 => 20,
        1 => 40,
        2 => 80,
        // 160 MHz, or 80+80 when the two segments are not neighbours
        _ if c1 != 0 && c0.abs_diff(c1) > 8 => 80,
        _ => 160,
    };
    Some((w, [u16::from(c0), u16::from(c1)]))
}

/// Channel width from the EHT Operation element (Ext 106): `[ext id, params, basic
/// EHT-MCS(4), control, CCFS0, CCFS1, …]`; the operation information is optional.
fn eht_width(body: &[u8]) -> Option<(u16, [u16; 2])> {
    if body.get(1)? & 1 == 0 {
        return None;
    }
    let info = body.get(6..9)?;
    let w = match info[0] & 7 {
        0 => 20,
        1 => 40,
        2 => 80,
        3 => 160,
        4 => 320,
        _ => return None,
    };
    Some((w, [u16::from(info[1]), u16::from(info[2])]))
}

/// Country and occupied channel block of the AP, from its beacon IEs. `freq_mhz` is the
/// primary channel's frequency (it decides the band and the block). Empty IEs give
/// nothing (not measurable); IEs without any operation element mean a 20 MHz AP.
pub fn parse_radio(ies: &[u8], freq_mhz: u32) -> RadioInfo {
    if ies.is_empty() {
        return RadioInfo::default();
    }
    let band = Band::from_freq_mhz(freq_mhz);
    let primary = band.channel_of(freq_mhz);
    let mut width: u16 = 20;
    let mut sec_above: Option<bool> = None;
    let mut hints: Vec<u16> = Vec::new();
    let mut country = None;
    let mut rsn = None;
    for (id, body) in iter_ies(ies) {
        match id {
            EID_COUNTRY => country = parse_country(body),
            EID_RSN => rsn = parse_rsn(body),
            // HT Operation: primary channel, then bits 0-1 secondary channel offset
            // (1 above, 3 below), bit 2 "any channel width" (40 MHz allowed).
            EID_HT_OPERATION => {
                if let Some(&b) = body.get(1) {
                    let off = b & 3;
                    if b & 4 != 0 && (off == 1 || off == 3) {
                        width = width.max(40);
                        sec_above = Some(off == 1);
                    }
                }
            }
            // VHT Operation: width 0 = 20/40 (HT decides), 1 = 80 (160 when the second
            // centre is 8 channels away), 2 = 160, 3 = 80+80 (counted as 80).
            EID_VHT_OPERATION => {
                if let [w, c0, c1, ..] = *body {
                    width = width.max(match w {
                        1 if c1 != 0 && c0.abs_diff(c1) == 8 => 160,
                        1 | 3 => 80,
                        2 => 160,
                        _ => 20,
                    });
                }
            }
            EID_EXTENSION => {
                let found = match body.first() {
                    Some(&EXT_HE_OPERATION) => he_6ghz_width(body),
                    Some(&EXT_EHT_OPERATION) => eht_width(body),
                    _ => None,
                };
                if let Some((w, h)) = found {
                    width = width.max(w);
                    hints.extend(h.into_iter().filter(|c| *c != 0));
                }
            }
            _ => {}
        }
    }
    RadioInfo {
        country,
        span: channel_plan::span(band, primary, width, sec_above, &hints),
        rsn,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tlv(id: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![id, body.len() as u8];
        v.extend_from_slice(body);
        v
    }

    fn rsn(akms: &[u8]) -> Vec<u8> {
        let mut b = vec![1, 0]; // Version
        b.extend([0x00, 0x0F, 0xAC, 4]); // Group CCMP
        b.extend([1, 0, 0x00, 0x0F, 0xAC, 4]); // 1 Pairwise CCMP
        b.extend([akms.len() as u8, 0]);
        for a in akms {
            b.extend([0x00, 0x0F, 0xAC, *a]);
        }
        b.extend([0, 0]); // RSN Capabilities
        tlv(EID_RSN, &b)
    }

    #[test]
    fn leer_ist_nicht_messbar() {
        let c = parse_capabilities(&[]);
        assert_eq!(c.k, Feature::NotMeasurable);
        assert_eq!(c.v, Feature::NotMeasurable);
        assert_eq!(c.r, Feature::NotMeasurable);
    }

    #[test]
    fn k_neighbor_report() {
        let ies = tlv(EID_RM_ENABLED_CAPS, &[0b0000_0010, 0, 0, 0, 0]);
        let c = parse_capabilities(&ies);
        assert_eq!(c.k, Feature::Supported);
        assert_eq!(c.k_neighbor_report, Some(true));
        assert_eq!(c.v, Feature::NotSupported);
    }

    #[test]
    fn v_bss_transition_ist_bit_19_nicht_22() {
        // Bit 19 = octet 2, bit 3
        let c = parse_capabilities(&tlv(EID_EXT_CAPS, &[0, 0, 0b0000_1000]));
        assert_eq!(c.v, Feature::Supported);
        assert_eq!(c.v_wnm_sleep, Some(false));
        // Bit 22 (Multiple BSSID) must NOT count as 11v
        let c = parse_capabilities(&tlv(EID_EXT_CAPS, &[0, 0, 0b0100_0000]));
        assert_eq!(c.v, Feature::NotSupported);
        // WNM sleep = bit 17 = octet 2, bit 1
        let c = parse_capabilities(&tlv(EID_EXT_CAPS, &[0, 0, 0b0000_0010]));
        assert_eq!(c.v_wnm_sleep, Some(true));
    }

    #[test]
    fn kurze_ext_caps_sind_nicht_unterstuetzt() {
        let c = parse_capabilities(&tlv(EID_EXT_CAPS, &[0x04]));
        assert_eq!(c.v, Feature::NotSupported);
    }

    #[test]
    fn r_braucht_mde_und_ft_akm() {
        let mut ies = tlv(EID_MOBILITY_DOMAIN, &[0x34, 0x12, 0x01]);
        ies.extend(rsn(&[2, 4])); // PSK + FT-PSK
        let c = parse_capabilities(&ies);
        assert_eq!(c.r, Feature::Supported);
        assert_eq!(c.mdid, Some(0x1234));
        assert_eq!(c.r_over_ds, Some(true));

        // MDE without FT AKM → not "Supported"
        let mut ies = tlv(EID_MOBILITY_DOMAIN, &[0x34, 0x12, 0x00]);
        ies.extend(rsn(&[2]));
        assert_eq!(parse_capabilities(&ies).r, Feature::NotSupported);
    }

    #[test]
    fn k_and_v_keep_the_bits_they_decide_on() {
        // beacon report passive only: k is supported, the neighbor report is not
        let c = parse_capabilities(&tlv(EID_RM_ENABLED_CAPS, &[0b0001_0000, 0, 0, 0, 0]));
        assert_eq!(c.k, Feature::Supported);
        assert_eq!(
            (c.k_neighbor_report, c.k_beacon_report),
            (Some(false), Some(true))
        );
        let c = parse_capabilities(&tlv(EID_RM_ENABLED_CAPS, &[0, 0, 0, 0, 0]));
        assert_eq!(c.k, Feature::NotSupported);
        assert_eq!(
            (c.k_neighbor_report, c.k_beacon_report),
            (Some(false), Some(false))
        );
        // v: BSS transition is what counts, WNM sleep alone is not v
        let c = parse_capabilities(&tlv(EID_EXT_CAPS, &[0, 0, 0b0000_0010]));
        assert_eq!(
            (c.v, c.v_bss_transition, c.v_wnm_sleep),
            (Feature::NotSupported, Some(false), Some(true))
        );
        let c = parse_capabilities(&tlv(EID_EXT_CAPS, &[0, 0, 0b0000_1000]));
        assert_eq!(c.v_bss_transition, Some(true));
        // no element, no statement
        let c = parse_capabilities(&tlv(EID_SSID, b"x"));
        assert_eq!((c.k_beacon_report, c.v_bss_transition), (None, None));
    }

    #[test]
    fn abgeschnittene_ies_paniken_nicht() {
        let mut ies = tlv(EID_EXT_CAPS, &[0, 0, 0b1000]);
        ies.extend([EID_RSN, 200, 1, 2, 3]); // length points beyond the end
        let c = parse_capabilities(&ies);
        assert_eq!(c.v, Feature::Supported);
    }

    #[test]
    fn ssid_und_versteckt() {
        assert_eq!(
            parse_ssid(&tlv(0, b"Corp-WiFi")).as_deref(),
            Some("Corp-WiFi")
        );
        assert_eq!(parse_ssid(&tlv(0, b"")), None);
        assert_eq!(parse_ssid(&tlv(0, &[0, 0, 0])), None);
        assert_eq!(parse_ssid(&tlv(1, b"x")), None);
    }

    #[test]
    fn standard_aus_ies() {
        assert_eq!(parse_standard(&[]), WifiStandard::Legacy);
        assert_eq!(parse_standard(&tlv(45, &[0; 26])), WifiStandard::Wifi4);
        let mut v = tlv(45, &[0; 26]);
        v.extend(tlv(191, &[0; 12]));
        assert_eq!(parse_standard(&v), WifiStandard::Wifi5);
        v.extend(tlv(255, &[35, 0, 0]));
        assert_eq!(parse_standard(&v), WifiStandard::Wifi6);
        v.extend(tlv(255, &[108, 0, 0]));
        assert_eq!(parse_standard(&v), WifiStandard::Wifi7);
        // other extension IEs change nothing
        assert_eq!(parse_standard(&tlv(255, &[36, 0])), WifiStandard::Legacy);
    }

    // ───── parse_radio ─────

    #[test]
    fn country_element_gives_code_environment_and_channels() {
        // DE, indoor+outdoor: 1-13, 36-48 (4 channels), 100-140 (11 channels), plus padding
        let body = [b'D', b'E', b' ', 1, 13, 20, 36, 4, 23, 100, 11, 30, 0];
        let c = parse_country(&body).unwrap();
        assert_eq!(c.code, "DE");
        assert_eq!(c.environment, ' ');
        assert_eq!(c.channels.len(), 13 + 4 + 11);
        assert!(c.channels.contains(&13) && c.channels.contains(&48) && c.channels.contains(&140));
        assert!(!c.channels.contains(&52) && !c.channels.contains(&14));
        // indoor, and an operating-class triplet (201, class, coverage) adds no channels
        let body = [b'u', b's', b'I', 201, 131, 0];
        let c = parse_country(&body).unwrap();
        assert_eq!((c.code.as_str(), c.environment), ("US", 'I'));
        assert!(c.channels.is_empty());
        // junk
        assert!(parse_country(&[0, 0, b' ']).is_none());
        assert!(parse_country(b"D").is_none());
    }

    #[test]
    fn radio_from_an_ap_without_operation_elements_is_20_mhz() {
        let r = parse_radio(&tlv(EID_SSID, b"x"), 5180);
        let s = r.span.unwrap();
        assert_eq!(
            (s.width_mhz, s.first, s.last, s.center_mhz),
            (20, 36, 36, 5180)
        );
        assert!(r.country.is_none());
        assert_eq!(parse_radio(&[], 5180), RadioInfo::default());
    }

    #[test]
    fn ht40_on_2_4_ghz_follows_the_secondary_channel() {
        // primary 6, secondary above, any width
        let r = parse_radio(&tlv(EID_HT_OPERATION, &[6, 0b101, 0, 0, 0]), 2437);
        let s = r.span.unwrap();
        assert_eq!(
            (s.width_mhz, s.first, s.last, s.center_mhz),
            (40, 6, 10, 2447)
        );
        // secondary below
        let r = parse_radio(&tlv(EID_HT_OPERATION, &[11, 0b111, 0, 0, 0]), 2462);
        assert_eq!(r.span.map(|s| (s.first, s.last)), Some((7, 11)));
        // 40 MHz not allowed (bit 2 clear) → 20 MHz
        let r = parse_radio(&tlv(EID_HT_OPERATION, &[6, 0b001, 0, 0, 0]), 2437);
        assert_eq!(r.span.map(|s| s.width_mhz), Some(20));
    }

    #[test]
    fn vht_widths_on_5_ghz() {
        let mut ies = tlv(EID_HT_OPERATION, &[44, 0b101, 0, 0, 0]);
        ies.extend(tlv(EID_VHT_OPERATION, &[1, 42, 0, 0, 0]));
        let s = parse_radio(&ies, 5220).span.unwrap();
        assert_eq!(
            (s.width_mhz, s.first, s.last, s.center_mhz),
            (80, 36, 48, 5210)
        );
        // 160 MHz announced as width 1 with the second centre 8 channels away
        let mut ies = tlv(EID_HT_OPERATION, &[36, 0b101, 0, 0, 0]);
        ies.extend(tlv(EID_VHT_OPERATION, &[1, 42, 50, 0, 0]));
        let s = parse_radio(&ies, 5180).span.unwrap();
        assert_eq!((s.width_mhz, s.first, s.last), (160, 36, 64));
        // width 0 leaves it to HT: 40 MHz, 36+40
        let mut ies = tlv(EID_HT_OPERATION, &[36, 0b101, 0, 0, 0]);
        ies.extend(tlv(EID_VHT_OPERATION, &[0, 0, 0, 0, 0]));
        let s = parse_radio(&ies, 5180).span.unwrap();
        assert_eq!(
            (s.width_mhz, s.first, s.last, s.center_mhz),
            (40, 36, 40, 5190)
        );
        // a 160 MHz block would have to bond across the DFS gap (channel 132 up): not claimed
        let ies = tlv(EID_VHT_OPERATION, &[2, 114, 0, 0, 0]);
        assert!(parse_radio(&ies, 5660).span.is_none());
    }

    fn he_operation(params: u32, rest: &[u8]) -> Vec<u8> {
        let mut b = vec![EXT_HE_OPERATION];
        b.extend(&params.to_le_bytes()[..3]);
        b.extend([0, 0, 0]); // BSS colour, basic HE-MCS
        b.extend(rest);
        tlv(EID_EXTENSION, &b)
    }

    #[test]
    fn he_6ghz_operation_information() {
        // 6 GHz op info present (bit 17): primary 5, control 80 MHz, CCFS0 7
        let ies = he_operation(1 << 17, &[5, 2, 7, 0, 0]);
        let s = parse_radio(&ies, 5975).span.unwrap();
        assert_eq!((s.width_mhz, s.first, s.last), (80, 1, 13));
        // VHT info (bit 14) and co-hosted (bit 15) in front shift the offset: 160 MHz
        let ies = he_operation(
            (1 << 17) | (1 << 14) | (1 << 15),
            &[0, 0, 0, 0, 5, 3, 7, 15, 0],
        );
        let s = parse_radio(&ies, 5975).span.unwrap();
        assert_eq!((s.width_mhz, s.first, s.last), (160, 1, 29));
        // 5 GHz AP: no 6 GHz info, HE adds nothing
        let ies = he_operation(0, &[]);
        assert_eq!(parse_radio(&ies, 5180).span.map(|s| s.width_mhz), Some(20));
        // truncated: nothing, no panic
        let ies = he_operation(1 << 17, &[5, 2]);
        assert_eq!(parse_radio(&ies, 5975).span.map(|s| s.width_mhz), Some(20));
    }

    #[test]
    fn eht_320_uses_the_centres_to_pick_the_alignment() {
        let eht = |ccfs0: u8, ccfs1: u8| {
            let mut b = vec![EXT_EHT_OPERATION, 1, 0, 0, 0, 0, 4, ccfs0, ccfs1];
            b.extend([0, 0]);
            tlv(EID_EXTENSION, &b)
        };
        // primary channel 37 (5 GHz-like 6 GHz freq 6135): 320-1 has centre 31, 320-2 centre 63
        let s = parse_radio(&eht(47, 63), 6135).span.unwrap();
        assert_eq!((s.width_mhz, s.first, s.last), (320, 33, 93));
        let s = parse_radio(&eht(15, 31), 6135).span.unwrap();
        assert_eq!((s.width_mhz, s.first, s.last), (320, 1, 61));
        // without operation information the width stays 20
        let ies = tlv(EID_EXTENSION, &[EXT_EHT_OPERATION, 0, 0, 0, 0, 0]);
        assert_eq!(parse_radio(&ies, 6135).span.map(|s| s.width_mhz), Some(20));
    }

    #[test]
    fn radio_keeps_country_and_survives_truncated_ies() {
        let mut ies = tlv(EID_COUNTRY, &[b'D', b'E', b' ', 36, 4, 23, 0]);
        ies.extend([EID_HT_OPERATION, 200, 1]); // length beyond the end
        let r = parse_radio(&ies, 5180);
        assert_eq!(r.country.map(|c| c.code), Some("DE".to_string()));
        assert_eq!(r.span.map(|s| s.width_mhz), Some(20));
    }
    /// An RSN element with the given AKM and pairwise suite types (all OUI 00-0F-AC) and caps.
    fn rsn_with(pairwise: &[u8], akms: &[u8], caps: Option<u16>) -> Vec<u8> {
        let mut b = vec![1, 0];
        b.extend([0x00, 0x0F, 0xAC, 4]);
        b.extend([pairwise.len() as u8, 0]);
        for p in pairwise {
            b.extend([0x00, 0x0F, 0xAC, *p]);
        }
        b.extend([akms.len() as u8, 0]);
        for a in akms {
            b.extend([0x00, 0x0F, 0xAC, *a]);
        }
        if let Some(c) = caps {
            b.extend(c.to_le_bytes());
        }
        tlv(EID_RSN, &b)
    }

    /// A Fast BSS Transition element with the given MIC byte (the MIC is 16 bytes).
    fn ftie(mic: u8) -> Vec<u8> {
        let mut b = vec![0, 3];
        b.extend([mic; 16]);
        b.extend([7; 64]); // ANonce, SNonce
        tlv(EID_FAST_BSS_TRANSITION, &b)
    }

    #[test]
    fn suites_get_their_ieee_names_and_unknown_ones_show_oui_and_type() {
        assert_eq!(akm_name([0x00, 0x0F, 0xAC, 8]), "SAE");
        assert_eq!(akm_name([0x00, 0x0F, 0xAC, 4]), "FT-PSK");
        assert_eq!(akm_name([0x00, 0x0F, 0xAC, 18]), "OWE");
        assert_eq!(akm_name([0x00, 0x0F, 0xAC, 7]), "00-0f-ac:7");
        assert_eq!(akm_name([0x00, 0x50, 0xF2, 2]), "00-50-f2:2");
        assert_eq!(cipher_name([0x00, 0x0F, 0xAC, 4]), "CCMP-128");
        assert_eq!(cipher_name([0x00, 0x0F, 0xAC, 9]), "GCMP-256");
        assert_eq!(cipher_name([0x00, 0x0F, 0xAC, 3]), "00-0f-ac:3");
    }

    #[test]
    fn a_beacon_lists_what_the_ap_offers_and_its_pmf_policy() {
        // WPA2/WPA3 transition mode: PSK, SAE, FT-PSK; PMF capable, not required
        let ies = rsn_with(&[4, 4], &[2, 8, 4], Some(0x0080));
        let r = parse_radio(&ies, 5180).rsn.unwrap();
        assert_eq!(r.akms, ["PSK", "SAE", "FT-PSK"]);
        assert_eq!(
            r.pairwise,
            ["CCMP-128"],
            "the same suite twice is listed once"
        );
        assert_eq!((r.mfpc, r.mfpr), (true, false));
        let r = parse_radio(&rsn_with(&[4], &[8], Some(0x00C0)), 5180)
            .rsn
            .unwrap();
        assert_eq!((r.mfpc, r.mfpr), (true, true));
        // an element that ends after the AKM list has no capabilities: PMF off, not an error
        let r = parse_radio(&rsn_with(&[4], &[2], None), 5180).rsn.unwrap();
        assert_eq!(
            (r.akms.as_slice(), r.mfpc, r.mfpr),
            (&["PSK".to_string()][..], false, false)
        );
        // no RSN element (open network) or one that is cut off: nothing to say
        assert_eq!(parse_radio(&tlv(EID_COUNTRY, b"DE "), 5180).rsn, None);
        let mut cut = rsn_with(&[4], &[2, 8], Some(0));
        cut.truncate(cut.len() - 6);
        cut[1] = (cut.len() - 2) as u8;
        assert_eq!(parse_radio(&cut, 5180).rsn, None);
    }

    #[test]
    fn a_request_names_the_one_suite_it_chose() {
        let f = parse_assoc_ies(&rsn_with(&[4], &[8], Some(0x00C0)));
        assert_eq!(
            (f.akm.as_deref(), f.cipher.as_deref()),
            (Some("SAE"), Some("CCMP-128"))
        );
        // a list of several is an offer, not a choice
        let f = parse_assoc_ies(&rsn_with(&[4, 2], &[2, 8], Some(0)));
        assert_eq!((f.akm, f.cipher), (None, None));
        // no IEs at all: nothing is known, in particular not "no FT"
        assert!(parse_assoc_ies(&[]).is_empty());
        // the SSID element alone (an open network): no suite, but a measured "no FT"
        let f = parse_assoc_ies(&tlv(EID_SSID, b"net"));
        assert_eq!((f.akm, f.ft), (None, Some(false)));
    }

    #[test]
    fn fast_transition_is_proven_by_a_mic_not_by_the_element() {
        let mut roam = rsn_with(&[4], &[4], Some(0));
        roam.extend(tlv(EID_MOBILITY_DOMAIN, &[0x12, 0x34, 0x01]));
        roam.extend(ftie(0xAB));
        let f = parse_assoc_ies(&roam);
        assert_eq!((f.ft, f.akm.as_deref()), (Some(true), Some("FT-PSK")));
        // the first association inside a mobility domain carries the element with a zero MIC
        let mut first = rsn_with(&[4], &[4], Some(0));
        first.extend(ftie(0));
        assert_eq!(parse_assoc_ies(&first).ft, Some(false));
        // a cut-off element proves nothing
        let mut cut = Vec::new();
        cut.extend([EID_FAST_BSS_TRANSITION, 4, 0, 3, 9, 9]);
        assert_eq!(parse_assoc_ies(&cut).ft, Some(false));
    }
}
