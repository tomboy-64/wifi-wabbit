//! 802.11-Information-Element-Parser für k/v/r.
//!
//! Eingabe: rohe IE-Bytes (TLV-Folge) aus einem Beacon/Probe-Response –
//! Windows `WLAN_BSS_ENTRY` (ulIeOffset/ulIeSize), Linux nl80211
//! (`NL80211_BSS_INFORMATION_ELEMENTS` / `NL80211_BSS_BEACON_IES`),
//! Android `ScanResult.getInformationElements()` (API 30+, auf einigen
//! Geräten leer → dann `NotMeasurable`).
//!
//! Das Ergebnis ist eine **Messung** (`Feature::Supported/NotSupported`),
//! keine Schätzung.

use crate::models::{Feature, NetworkCapabilities, WifiStandard};

const EID_RSN: u8 = 48;
const EID_MOBILITY_DOMAIN: u8 = 54;
const EID_SSID: u8 = 0;
const EID_HT_CAPS: u8 = 45;
const EID_RM_ENABLED_CAPS: u8 = 70;
const EID_VHT_CAPS: u8 = 191;
const EID_EXTENSION: u8 = 255;
const EXT_HE_CAPS: u8 = 35;
const EXT_EHT_CAPS: u8 = 108;
const EID_EXT_CAPS: u8 = 127;

/// OUI 00-0F-AC, Suite-Typen mit Fast Transition (IEEE 802.11-2020, Tab. 9-190):
/// 3 FT-802.1X, 4 FT-PSK, 9 FT-SAE, 13 FT-802.1X-SHA384, 16/17 FT-FILS,
/// 19 FT-PSK-SHA384, 25 FT-SAE-EXT-KEY.
const FT_AKM_TYPES: [u8; 8] = [3, 4, 9, 13, 16, 17, 19, 25];

/// Iteriert über TLVs; bricht bei abgeschnittenen Elementen sauber ab.
pub fn iter_ies(mut data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    std::iter::from_fn(move || {
        if data.len() < 2 {
            return None;
        }
        let (id, len) = (data[0], data[1] as usize);
        if data.len() < 2 + len {
            return None; // abgeschnitten → ignorieren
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
        .unwrap_or(false) // Bits jenseits der Elementlänge sind laut Standard 0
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
        list.chunks_exact(4)
            .any(|s| s[..3] == [0x00, 0x0F, 0xAC] && FT_AKM_TYPES.contains(&s[3])),
    )
}


/// SSID aus Tag 0. Leer oder nur Nullbytes = versteckte SSID ⇒ `None`.
pub fn parse_ssid(ies: &[u8]) -> Option<String> {
    let (_, body) = iter_ies(ies).find(|(id, _)| *id == EID_SSID)?;
    if body.iter().all(|b| *b == 0) {
        return None;
    }
    Some(String::from_utf8_lossy(body).into_owned())
}

/// Höchste angekündigte PHY-Generation aus den Capability-IEs:
/// HT (45) ⇒ Wi-Fi 4, VHT (191) ⇒ 5, HE (Ext 35) ⇒ 6, EHT (Ext 108) ⇒ 7.
/// Wi-Fi 8 ist im Modell vorgesehen, wird hier noch nicht erkannt.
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
        return NetworkCapabilities::default(); // alles NotMeasurable
    }

    let mut caps = NetworkCapabilities {
        // Leere/fehlende IEs sind oben ausgeschlossen: ab hier gilt „nicht
        // vorhanden = nicht angeboten“.
        k: Feature::NotSupported,
        v: Feature::NotSupported,
        r: Feature::NotSupported,
        ..Default::default()
    };

    let mut mde: Option<(u16, u8)> = None;
    let mut ft_akm: Option<bool> = None;

    for (id, body) in iter_ies(ies) {
        match id {
            // 802.11k – RM Enabled Capabilities, Oktett 0:
            // Bit 1 Neighbor Report, Bit 4 Beacon Passive, Bit 5 Beacon Active
            EID_RM_ENABLED_CAPS if !body.is_empty() => {
                let nr = bit(body, 1);
                caps.k_neighbor_report = Some(nr);
                if nr || bit(body, 4) || bit(body, 5) {
                    caps.k = Feature::Supported;
                }
            }
            // 802.11v – Extended Capabilities: Bit 19 BSS Transition,
            // Bit 17 WNM-Sleep-Mode (Bit 22 wäre „Multiple BSSID“!)
            EID_EXT_CAPS => {
                if bit(body, 19) {
                    caps.v = Feature::Supported;
                }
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
        // MDE allein genügt nicht (u. a. „Adaptive 11r“): der AP muss einen
        // FT-AKM in der RSN anbieten.
        if ft_akm == Some(true) {
            caps.r = Feature::Supported;
        }
    }
    caps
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
        // Bit 19 = Oktett 2, Bit 3
        let c = parse_capabilities(&tlv(EID_EXT_CAPS, &[0, 0, 0b0000_1000]));
        assert_eq!(c.v, Feature::Supported);
        assert_eq!(c.v_wnm_sleep, Some(false));
        // Bit 22 (Multiple BSSID) darf NICHT als 11v zählen
        let c = parse_capabilities(&tlv(EID_EXT_CAPS, &[0, 0, 0b0100_0000]));
        assert_eq!(c.v, Feature::NotSupported);
        // WNM-Sleep = Bit 17 = Oktett 2, Bit 1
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

        // MDE ohne FT-AKM → nicht „Supported“
        let mut ies = tlv(EID_MOBILITY_DOMAIN, &[0x34, 0x12, 0x00]);
        ies.extend(rsn(&[2]));
        assert_eq!(parse_capabilities(&ies).r, Feature::NotSupported);
    }

    #[test]
    fn abgeschnittene_ies_paniken_nicht() {
        let mut ies = tlv(EID_EXT_CAPS, &[0, 0, 0b1000]);
        ies.extend([EID_RSN, 200, 1, 2, 3]); // Länge zeigt über das Ende
        let c = parse_capabilities(&ies);
        assert_eq!(c.v, Feature::Supported);
    }

    #[test]
    fn ssid_und_versteckt() {
        assert_eq!(parse_ssid(&tlv(0, b"Corp-WLAN")).as_deref(), Some("Corp-WLAN"));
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
        // andere Extension-IEs ändern nichts
        assert_eq!(parse_standard(&tlv(255, &[36, 0])), WifiStandard::Legacy);
    }
}
