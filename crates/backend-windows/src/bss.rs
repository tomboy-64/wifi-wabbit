//! `WlanGetNetworkBssList` result → [`ApEntry`] list.
//!
//! The OS returns one block of memory: a header (`dwTotalSize`, `dwNumberOfItems`), the
//! `WLAN_BSS_ENTRY` array, and behind it the raw information elements of every entry
//! (`ulIeOffset` is relative to the start of **its own** entry). The block is read as a byte
//! slice with every offset and length checked, so a damaged or truncated block gives fewer
//! entries – never an out-of-bounds read.

#![allow(unsafe_code)] // reads and copies the plain-data WLAN_BSS_ENTRY from byte buffers

use std::mem::size_of;

use windows_sys::Win32::NetworkManagement::WiFi::WLAN_BSS_ENTRY;

use wifi_wabbit_core::ie_parser::{parse_capabilities, parse_radio, parse_standard};
use wifi_wabbit_core::models::{ApEntry, Band, Bssid, WifiStandard};

use crate::util::{age_ms, khz_to_mhz, phy_standard, ssid_to_string};

const HEADER: usize = 8; // dwTotalSize + dwNumberOfItems
/// Position of `bInRegDomain` in the entry: the one field that is a Rust `bool` (see `split`).
const IN_REG_DOMAIN: usize = std::mem::offset_of!(WLAN_BSS_ENTRY, bInRegDomain);
/// Sanity bound: a real cache holds a few dozen entries.
const MAX_ENTRIES: usize = 4096;

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

/// One BSS entry plus its IE blob.
pub struct RawBss {
    pub entry: WLAN_BSS_ENTRY,
    pub ies: Vec<u8>,
}

/// Splits the block into entries. `block` is what `WlanGetNetworkBssList` returned
/// (`dwTotalSize` bytes, or less if the caller could not know the size).
pub fn split(block: &[u8]) -> Vec<RawBss> {
    let Some(total) = u32_at(block, 0) else {
        return Vec::new();
    };
    let Some(count) = u32_at(block, 4) else {
        return Vec::new();
    };
    // Trust the smaller of "what the header claims" and "what we actually have".
    let block = &block[..block.len().min(total as usize)];
    let esz = size_of::<WLAN_BSS_ENTRY>();
    let mut out = Vec::new();
    for i in 0..(count as usize).min(MAX_ENTRIES) {
        let start = HEADER + i * esz;
        let Some(raw) = block.get(start..start + esz) else {
            break;
        };
        // `bInRegDomain` is a `bool` in `windows-sys`, and only 0 and 1 are valid values of that
        // type: whatever the OS (or a damaged block) holds there becomes 0 or 1 first. Nothing
        // reads the field; this keeps the copy below valid for every possible input.
        let mut bytes = [0u8; size_of::<WLAN_BSS_ENTRY>()];
        bytes.copy_from_slice(raw);
        if let Some(b) = bytes.get_mut(IN_REG_DOMAIN) {
            *b = u8::from(*b != 0);
        }
        // SAFETY: `bytes` holds exactly `size_of::<WLAN_BSS_ENTRY>()` bytes. Every field is an
        // integer or an array of integers (the enumerations are `i32` aliases) except
        // `bInRegDomain`, which is 0 or 1 now, so every field is valid; `read_unaligned` needs no
        // alignment.
        let entry: WLAN_BSS_ENTRY =
            unsafe { std::ptr::read_unaligned(bytes.as_ptr() as *const WLAN_BSS_ENTRY) };
        let ies = (|| {
            let (off, len) = (entry.ulIeOffset as usize, entry.ulIeSize as usize);
            if len == 0 {
                return None;
            }
            let from = start.checked_add(off)?;
            block.get(from..from.checked_add(len)?)
        })();
        out.push(RawBss {
            entry,
            ies: ies.map(<[u8]>::to_vec).unwrap_or_default(),
        });
    }
    out
}

impl RawBss {
    pub fn bssid(&self) -> Bssid {
        Bssid(self.entry.dot11Bssid)
    }

    pub fn freq_mhz(&self) -> u32 {
        khz_to_mhz(self.entry.ulChCenterFrequency)
    }

    /// `None` = no usable signal value (the entry is skipped; nothing is invented).
    pub fn to_ap_entry(&self, now_unix_ms: i64) -> Option<ApEntry> {
        let e = &self.entry;
        let freq_mhz = self.freq_mhz();
        if freq_mhz == 0 || e.lRssi == 0 {
            return None; // 0 dBm / 0 Hz is "not filled in", not a measurement
        }
        let band = Band::from_freq_mhz(freq_mhz);
        let ssid = ssid_to_string(&e.dot11Ssid)
            .or_else(|| wifi_wabbit_core::ie_parser::parse_ssid(&self.ies));
        // What the AP advertises in its IEs; the PHY type Windows derived is the fallback when
        // the IEs are missing (then k/v/r stay "not measurable" – see `parse_capabilities`).
        let standard = match (parse_standard(&self.ies), phy_standard(e.dot11BssPhyType)) {
            (WifiStandard::Legacy, Some(p)) => p,
            (s, Some(p)) => s.max(p),
            (s, None) => s,
        };
        Some(ApEntry {
            bssid: self.bssid(),
            ssid,
            rssi_dbm: e.lRssi.clamp(-127, 0) as i16,
            channel: band.channel_of(freq_mhz),
            freq_mhz,
            band,
            standard,
            caps: parse_capabilities(&self.ies),
            radio: parse_radio(&self.ies, freq_mhz),
            seen_ms_ago: age_ms(e.ullHostTimestamp, now_unix_ms),
        })
    }
}

pub fn to_ap_entries(block: &[u8], now_unix_ms: i64) -> Vec<ApEntry> {
    split(block)
        .iter()
        .filter_map(|b| b.to_ap_entry(now_unix_ms))
        .collect()
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)] // building FFI structs field by field is clearer here
pub mod tests {
    use super::*;
    use wifi_wabbit_core::models::Feature;
    use windows_sys::Win32::NetworkManagement::WiFi::{
        DOT11_SSID, dot11_phy_type_he, dot11_phy_type_ofdm,
    };

    pub fn tlv(id: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![id, body.len() as u8];
        v.extend_from_slice(body);
        v
    }

    /// IEs of a Wi-Fi 5 AP with 802.11k (RM caps bit 1) and 11v (Ext. caps bit 19 = BSS transition).
    pub fn ies_corp() -> Vec<u8> {
        let mut v = tlv(0, b"Corp");
        v.extend(tlv(191, &[0; 12])); // VHT capabilities
        v.extend(tlv(70, &[0b0000_0010, 0, 0, 0, 0])); // RM enabled capabilities: neighbor report
        v.extend(tlv(127, &[0, 0, 0b0000_1000, 0, 0, 0, 0, 0])); // extended capabilities: bit 19
        v
    }

    pub struct Spec<'a> {
        pub bssid: [u8; 6],
        pub ssid: &'a [u8],
        pub rssi: i32,
        pub khz: u32,
        pub phy: i32,
        pub host_ts: u64,
        pub ies: Vec<u8>,
    }

    /// Builds the block the way `WlanGetNetworkBssList` lays it out.
    pub fn block(specs: &[Spec]) -> Vec<u8> {
        let esz = size_of::<WLAN_BSS_ENTRY>();
        let mut b = vec![0u8; HEADER + specs.len() * esz];
        let mut ie_area = Vec::new();
        for (i, s) in specs.iter().enumerate() {
            let start = HEADER + i * esz;
            let mut e = WLAN_BSS_ENTRY::default();
            e.dot11Bssid = s.bssid;
            e.dot11Ssid = DOT11_SSID {
                uSSIDLength: s.ssid.len() as u32,
                ucSSID: [0; 32],
            };
            e.dot11Ssid.ucSSID[..s.ssid.len()].copy_from_slice(s.ssid);
            e.lRssi = s.rssi;
            e.ulChCenterFrequency = s.khz;
            e.dot11BssPhyType = s.phy;
            e.ullHostTimestamp = s.host_ts;
            let ie_start_abs = HEADER + specs.len() * esz + ie_area.len();
            e.ulIeOffset = (ie_start_abs - start) as u32;
            e.ulIeSize = s.ies.len() as u32;
            ie_area.extend_from_slice(&s.ies);
            // SAFETY: copying a plain-data struct into a byte buffer of exactly its size.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    &e as *const _ as *const u8,
                    b[start..].as_mut_ptr(),
                    esz,
                )
            };
        }
        b.extend_from_slice(&ie_area);
        let total = b.len() as u32;
        b[0..4].copy_from_slice(&total.to_le_bytes());
        b[4..8].copy_from_slice(&(specs.len() as u32).to_le_bytes());
        b
    }

    const AP1: [u8; 6] = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55];
    const AP2: [u8; 6] = [0x00, 0x11, 0x22, 0x33, 0x44, 0x66];
    const NOW: i64 = 1_800_000_000_000;

    fn ft_ago(ms: u64) -> u64 {
        (NOW as u64 * 10_000 + 116_444_736_000_000_000) - ms * 10_000
    }

    #[test]
    fn entries_ies_and_capabilities_come_through() {
        let b = block(&[
            Spec {
                bssid: AP1,
                ssid: b"Corp",
                rssi: -63,
                khz: 5_500_000,
                phy: dot11_phy_type_ofdm,
                host_ts: ft_ago(3_000),
                ies: ies_corp(),
            },
            Spec {
                bssid: AP2,
                ssid: b"",
                rssi: -80,
                khz: 2_437_000,
                phy: dot11_phy_type_he,
                host_ts: 0,
                ies: vec![],
            },
        ]);
        let v = to_ap_entries(&b, NOW);
        assert_eq!(v.len(), 2);
        let a = &v[0];
        assert_eq!(a.ssid.as_deref(), Some("Corp"));
        assert_eq!(
            (a.rssi_dbm, a.channel, a.band, a.freq_mhz),
            (-63, 100, Band::Ghz5, 5500)
        );
        assert_eq!(a.standard, WifiStandard::Wifi5);
        assert_eq!(a.caps.k, Feature::Supported);
        assert_eq!(a.caps.v, Feature::Supported);
        assert_eq!(a.caps.r, Feature::NotSupported); // IEs were read, no mobility domain ⇒ "not offered"
        assert_eq!(a.seen_ms_ago, Some(3_000));
        let h = &v[1];
        // hidden SSID, no IEs: k/v/r are "not measurable", the generation comes from the PHY type
        assert_eq!(h.ssid, None);
        assert_eq!(
            (h.channel, h.band, h.standard),
            (6, Band::Ghz2_4, WifiStandard::Wifi6)
        );
        assert_eq!(
            (h.caps.k, h.caps.v, h.caps.r),
            (
                Feature::NotMeasurable,
                Feature::NotMeasurable,
                Feature::NotMeasurable
            )
        );
        assert_eq!(h.seen_ms_ago, None);
    }

    #[test]
    fn a_hidden_ssid_in_the_entry_is_read_from_the_beacon_ies() {
        let b = block(&[Spec {
            bssid: AP1,
            ssid: b"",
            rssi: -60,
            khz: 2_412_000,
            phy: 0,
            host_ts: 0,
            ies: tlv(0, b"FromIe"),
        }]);
        assert_eq!(to_ap_entries(&b, NOW)[0].ssid.as_deref(), Some("FromIe"));
    }

    #[test]
    fn entries_without_signal_or_frequency_are_skipped_not_invented() {
        let b = block(&[
            Spec {
                bssid: AP1,
                ssid: b"a",
                rssi: 0,
                khz: 2_412_000,
                phy: 0,
                host_ts: 0,
                ies: vec![],
            },
            Spec {
                bssid: AP2,
                ssid: b"b",
                rssi: -50,
                khz: 0,
                phy: 0,
                host_ts: 0,
                ies: vec![],
            },
        ]);
        assert!(to_ap_entries(&b, NOW).is_empty());
    }

    #[test]
    fn a_boolean_byte_other_than_0_or_1_is_read_as_a_valid_bool() {
        let spec = |bssid| Spec {
            bssid,
            ssid: b"x",
            rssi: -60,
            khz: 2_412_000,
            phy: 0,
            host_ts: 0,
            ies: vec![],
        };
        let mut b = block(&[spec(AP1), spec(AP2), spec([1, 2, 3, 4, 5, 6])]);
        let esz = size_of::<WLAN_BSS_ENTRY>();
        // the bytes of `bInRegDomain` in the three entries: 2, 0xFF, 0
        for (i, v) in [2u8, 0xFF, 0].into_iter().enumerate() {
            b[HEADER + i * esz + IN_REG_DOMAIN] = v;
        }
        let v = split(&b);
        assert_eq!(v.len(), 3);
        // `as u8` shows the stored byte: 1 for both "true" inputs, not the raw 2 and 255
        let seen: Vec<u8> = v.iter().map(|r| r.entry.bInRegDomain as u8).collect();
        assert_eq!(seen, [1, 1, 0]);
        // the rest of the entry is untouched
        assert_eq!(v[1].bssid(), Bssid(AP2));
        assert_eq!(v[1].entry.lRssi, -60);
    }

    #[test]
    fn damaged_blocks_never_read_out_of_bounds() {
        let good = block(&[
            Spec {
                bssid: AP1,
                ssid: b"Corp",
                rssi: -63,
                khz: 5_500_000,
                phy: 0,
                host_ts: 0,
                ies: ies_corp(),
            },
            Spec {
                bssid: AP2,
                ssid: b"Two",
                rssi: -70,
                khz: 5_180_000,
                phy: 0,
                host_ts: 0,
                ies: ies_corp(),
            },
        ]);
        // every possible truncation: no panic, never more than two entries
        for cut in 0..good.len() {
            assert!(to_ap_entries(&good[..cut], NOW).len() <= 2);
        }
        // the IE blob cut off: the entry survives, only without IEs (k/v/r "not measurable")
        let esz = size_of::<WLAN_BSS_ENTRY>();
        let v = to_ap_entries(&good[..HEADER + 2 * esz + 3], NOW);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].caps.k, Feature::NotMeasurable);
        // an entry count that is far too large
        let mut lying = good.clone();
        lying[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(to_ap_entries(&lying, NOW).len(), 2);
        // an IE offset pointing outside the block
        let mut wild = good.clone();
        wild[HEADER + esz - 8..HEADER + esz - 4].copy_from_slice(&u32::MAX.to_le_bytes()); // ulIeOffset of entry 0
        let v = to_ap_entries(&wild, NOW);
        assert_eq!(v[0].caps.k, Feature::NotMeasurable);
        assert_eq!(v[1].caps.k, Feature::Supported);
        assert!(to_ap_entries(&[], NOW).is_empty());
    }
}
