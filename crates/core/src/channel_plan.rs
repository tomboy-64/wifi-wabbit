//! The 802.11 channel grid: which 20 MHz channels a band has, how they bond to
//! 40/80/160/320 MHz blocks, which ones need radar detection (DFS) and what the
//! regulatory area allows. Pure functions; the UI turns them into tooltip text.
//!
//! Channel numbers are the 20 MHz numbers of the IEEE grid (2.4 GHz: 1–14, 5 GHz:
//! 36–177, 6 GHz: 1, 5, 9 … 233 plus 2).

use crate::models::{Band, ChannelSpan, CountryInfo};

/// Contiguous runs of 5 GHz channels. Blocks never bond across the gaps between them.
const RUNS_5: [(u16, u16); 3] = [(36, 64), (100, 144), (149, 177)];
/// Highest 6 GHz channel number of the grid (5 GHz and 6 GHz channels are 4 apart).
const TOP_6: u16 = 233;

/// Centre frequency of a 20 MHz channel.
pub fn freq_mhz(band: Band, ch: u16) -> u32 {
    let ch = u32::from(ch);
    match band {
        Band::Ghz2_4 if ch == 14 => 2484,
        Band::Ghz2_4 => 2407 + 5 * ch,
        Band::Ghz5 => 5000 + 5 * ch,
        Band::Ghz6 => 5950 + 5 * ch,
    }
}

/// The generic plan of a band: every 20 MHz channel the grid has (2.4 GHz without
/// channel 14, which only Japan allows).
pub fn channels(band: Band) -> Vec<u16> {
    match band {
        Band::Ghz2_4 => (1..=13).collect(),
        Band::Ghz5 => RUNS_5
            .iter()
            .flat_map(|&(a, b)| (a..=b).step_by(4))
            .collect(),
        Band::Ghz6 => (1..=TOP_6).step_by(4).collect(),
    }
}

/// Distance between neighbouring channel numbers of a band.
pub fn step(band: Band) -> u16 {
    match band {
        Band::Ghz2_4 => 1,
        _ => 4,
    }
}

/// 5 GHz channels 52–144 share the spectrum with radar and need DFS (radar detection;
/// the AP has to leave the channel when radar shows up).
pub fn is_dfs(band: Band, ch: u16) -> bool {
    band == Band::Ghz5 && (52..=144).contains(&ch)
}

/// 2.4 GHz: the channels a 20 MHz channel overlaps with (neighbours closer than 5 numbers).
pub fn overlap_2g(ch: u16) -> (u16, u16) {
    (ch.saturating_sub(4).max(1), (ch + 4).min(13))
}

fn block_at(first: u16, k: u16) -> (u16, u16) {
    (first, first + 4 * (k - 1))
}

/// The first channels of all aligned blocks of `k` 20 MHz channels, and the last
/// channel any block may end on.
fn block_starts(band: Band, k: u16) -> Vec<(u16, u16)> {
    let mut v = Vec::new();
    if k == 0 {
        return v; // a block of no channel has no start (and the loops below would never end)
    }
    match band {
        Band::Ghz2_4 => {}
        Band::Ghz5 => {
            for &(a, b) in &RUNS_5 {
                let mut first = a;
                while first + 4 * (k - 1) <= b {
                    v.push(block_at(first, k));
                    first += 4 * k;
                }
            }
        }
        Band::Ghz6 => {
            // 20 MHz channels 1, 5 … 233. 320 MHz blocks come in two alignments
            // (320-1 from channel 1, 320-2 shifted by 160 MHz = 32 channels numbers).
            let offsets: &[u16] = if k == 16 { &[1, 33] } else { &[1] };
            for &o in offsets {
                let mut first = o;
                while first + 4 * (k - 1) <= TOP_6 {
                    v.push(block_at(first, k));
                    first += 4 * k;
                }
            }
            v.sort_unstable();
        }
    }
    v
}

/// All aligned blocks of `width_mhz` (40, 80, 160, 320) in the band whose 20 MHz
/// channels are all in `allowed`. 2.4 GHz has no fixed grid: empty.
pub fn blocks(band: Band, width_mhz: u16, allowed: &[u16]) -> Vec<(u16, u16)> {
    let k = width_mhz / 20;
    if k < 2 || !k.is_power_of_two() {
        return Vec::new();
    }
    block_starts(band, k)
        .into_iter()
        .filter(|&(a, b)| (a..=b).step_by(4).all(|c| allowed.contains(&c)))
        .collect()
}

/// The block an AP occupies: its primary channel, the width from its operation
/// elements and, for 2.4 GHz, the secondary-channel direction of HT40. `hints`
/// are the centre channel numbers from the elements; they only decide the 320 MHz
/// alignment, which is ambiguous on the grid alone. `None` where the data does
/// not fit the grid (then no block is claimed).
pub fn span(
    band: Band,
    primary: u16,
    width_mhz: u16,
    sec_above: Option<bool>,
    hints: &[u16],
) -> Option<ChannelSpan> {
    let (first, last) = match (band, width_mhz) {
        (_, 20) => (primary, primary),
        (Band::Ghz2_4, 40) => {
            if sec_above? {
                (primary, primary + 4)
            } else {
                (primary.checked_sub(4).filter(|c| *c >= 1)?, primary)
            }
        }
        (Band::Ghz2_4, _) => return None,
        (_, w) => {
            // only the widths of the grid: 40, 80, 160, 320 (as in `blocks`)
            let k = w / 20;
            if w % 20 != 0 || k < 2 || !k.is_power_of_two() {
                return None;
            }
            let found: Vec<(u16, u16)> = block_starts(band, k)
                .into_iter()
                .filter(|&(a, b)| (a..=b).contains(&primary) && (primary - a).is_multiple_of(4))
                .collect();
            match found.as_slice() {
                [one] => *one,
                [] => return None,
                several => *several
                    .iter()
                    .find(|&&(a, b)| hints.contains(&((a + b) / 2)))?,
            }
        }
    };
    // The block is centred between its first and last channel (HT40 on 2.4 GHz: 1 + 5 = 2422 MHz).
    let center_mhz = (freq_mhz(band, first) + freq_mhz(band, last)) / 2;
    Some(ChannelSpan {
        width_mhz,
        first,
        last,
        center_mhz,
    })
}

/// 6 GHz: the highest channel the area allows, where this app knows the rule.
/// `Some(93)` = the lower 6 GHz band only (5925/5945–6425 MHz, as in the EU, the
/// EFTA states and the UK), `Some(233)` = the whole band (to 7125 MHz). Other areas: `None`.
pub fn six_ghz_top(country: &str) -> Option<u16> {
    const LOWER: [&str; 33] = [
        "AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "HU", "IE", "IT",
        "LV", "LT", "LU", "MT", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE", "IS", "LI", "NO",
        "CH", "GB", "UK",
    ];
    const FULL: [&str; 3] = ["US", "CA", "KR"];
    let c = country.to_ascii_uppercase();
    if LOWER.contains(&c.as_str()) {
        Some(93)
    } else if FULL.contains(&c.as_str()) {
        Some(233)
    } else {
        None
    }
}

/// Where the list of allowed channels comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The Country element of the AP's own beacon.
    Announced,
    /// A rule for the country code (6 GHz only).
    CountryRule,
    /// Nothing known about the area: the generic plan of the band.
    Generic,
}

/// The channels of `band` that the area of the AP allows: what its Country element
/// announces for the band, else the 6 GHz rule of its country code, else the generic plan.
pub fn allowed(band: Band, country: Option<&CountryInfo>) -> (Vec<u16>, Source) {
    let generic = channels(band);
    let Some(c) = country else {
        return (generic, Source::Generic);
    };
    match band {
        Band::Ghz6 => match six_ghz_top(&c.code) {
            Some(top) => (
                generic.into_iter().filter(|ch| *ch <= top).collect(),
                Source::CountryRule,
            ),
            None => (generic, Source::Generic),
        },
        _ => {
            let own: Vec<u16> = c
                .channels
                .iter()
                .copied()
                .filter(|ch| generic.contains(ch))
                .collect();
            if own.is_empty() {
                (generic, Source::Generic)
            } else {
                (own, Source::Announced)
            }
        }
    }
}

/// Runs of neighbouring channels: `[36, 40, 44, 48, 100]` → `[(36, 48), (100, 100)]`.
pub fn runs(band: Band, chs: &[u16]) -> Vec<(u16, u16)> {
    let step = step(band);
    let mut out: Vec<(u16, u16)> = Vec::new();
    for &c in chs {
        match out.last_mut() {
            Some((_, last)) if c == *last + step => *last = c,
            _ => out.push((c, c)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_plans() {
        assert_eq!(channels(Band::Ghz2_4), (1..=13).collect::<Vec<_>>());
        let five = channels(Band::Ghz5);
        assert_eq!(five.first(), Some(&36));
        assert!(five.contains(&144) && !five.contains(&68) && !five.contains(&148));
        assert!(five.contains(&149) && five.contains(&177));
        assert_eq!(five.len(), 8 + 12 + 8);
        let six = channels(Band::Ghz6);
        assert_eq!(
            (six.first(), six.last(), six.len()),
            (Some(&1), Some(&233), 59)
        );
    }

    #[test]
    fn frequencies() {
        assert_eq!(freq_mhz(Band::Ghz2_4, 6), 2437);
        assert_eq!(freq_mhz(Band::Ghz2_4, 14), 2484);
        assert_eq!(freq_mhz(Band::Ghz5, 36), 5180);
        assert_eq!(freq_mhz(Band::Ghz6, 1), 5955);
        assert_eq!(freq_mhz(Band::Ghz6, 233), 7115);
    }

    #[test]
    fn dfs_is_52_to_144_in_5_ghz() {
        assert!(!is_dfs(Band::Ghz5, 48) && is_dfs(Band::Ghz5, 52) && is_dfs(Band::Ghz5, 144));
        assert!(!is_dfs(Band::Ghz5, 149) && !is_dfs(Band::Ghz6, 53));
    }

    #[test]
    fn overlap_of_2_4_ghz() {
        assert_eq!(overlap_2g(6), (2, 10));
        assert_eq!(overlap_2g(1), (1, 5));
        assert_eq!(overlap_2g(13), (9, 13));
    }

    #[test]
    fn blocks_of_5_ghz() {
        let all = channels(Band::Ghz5);
        let b80 = blocks(Band::Ghz5, 80, &all);
        assert_eq!(
            b80,
            vec![
                (36, 48),
                (52, 64),
                (100, 112),
                (116, 128),
                (132, 144),
                (149, 161),
                (165, 177)
            ]
        );
        let b160 = blocks(Band::Ghz5, 160, &all);
        assert_eq!(b160, vec![(36, 64), (100, 128), (149, 177)]);
        assert_eq!(blocks(Band::Ghz5, 40, &all).len(), 14);
        assert!(blocks(Band::Ghz2_4, 40, &channels(Band::Ghz2_4)).is_empty());
        assert!(blocks(Band::Ghz5, 20, &all).is_empty());
    }

    #[test]
    fn blocks_need_all_their_channels_allowed() {
        // an area without 149 and up (and without 144)
        let allowed: Vec<u16> = channels(Band::Ghz5)
            .into_iter()
            .filter(|c| *c < 149 && *c != 144)
            .collect();
        let b80 = blocks(Band::Ghz5, 80, &allowed);
        assert_eq!(b80, vec![(36, 48), (52, 64), (100, 112), (116, 128)]);
        assert_eq!(
            blocks(Band::Ghz5, 160, &allowed),
            vec![(36, 64), (100, 128)]
        );
    }

    #[test]
    fn blocks_of_6_ghz() {
        let all = channels(Band::Ghz6);
        assert_eq!(blocks(Band::Ghz6, 80, &all).first(), Some(&(1, 13)));
        assert_eq!(blocks(Band::Ghz6, 160, &all).first(), Some(&(1, 29)));
        let b320 = blocks(Band::Ghz6, 320, &all);
        assert_eq!(
            b320,
            vec![
                (1, 61),
                (33, 93),
                (65, 125),
                (97, 157),
                (129, 189),
                (161, 221)
            ]
        );
    }

    #[test]
    fn span_of_an_ap() {
        // 20 MHz
        let s = span(Band::Ghz5, 36, 20, None, &[]).unwrap();
        assert_eq!((s.first, s.last, s.center_mhz), (36, 36, 5180));
        // 80 MHz on 5 GHz: channel 44 sits in the block 36–48 (centre channel 42 = 5210 MHz)
        let s = span(Band::Ghz5, 44, 80, None, &[]).unwrap();
        assert_eq!(
            (s.first, s.last, s.center_mhz, s.width_mhz),
            (36, 48, 5210, 80)
        );
        // 160 MHz: 100–128, centre channel 114 = 5570 MHz
        let s = span(Band::Ghz5, 108, 160, None, &[]).unwrap();
        assert_eq!((s.first, s.last, s.center_mhz), (100, 128, 5570));
        // 40 MHz on 2.4 GHz follows the secondary channel: 1 + 5 = 2422 MHz centre
        let s = span(Band::Ghz2_4, 1, 40, Some(true), &[]).unwrap();
        assert_eq!((s.first, s.last, s.center_mhz), (1, 5, 2422));
        let s = span(Band::Ghz2_4, 11, 40, Some(false), &[]).unwrap();
        assert_eq!((s.first, s.last), (7, 11));
        assert!(span(Band::Ghz2_4, 11, 40, None, &[]).is_none());
        assert!(span(Band::Ghz2_4, 11, 80, Some(true), &[]).is_none());
        // 6 GHz 80 MHz: channel 5 is in 1–13 (centre channel 7 = 5985 MHz)
        let s = span(Band::Ghz6, 5, 80, None, &[]).unwrap();
        assert_eq!((s.first, s.last, s.center_mhz), (1, 13, 5985));
    }

    #[test]
    fn a_5_ghz_block_never_bonds_across_a_gap() {
        // 64 and 100 are in different runs; 144 and 149 too
        assert!(span(Band::Ghz5, 132, 160, None, &[]).is_none());
        assert!(span(Band::Ghz5, 144, 160, None, &[]).is_none());
        assert_eq!(
            span(Band::Ghz5, 165, 80, None, &[]).map(|s| (s.first, s.last)),
            Some((165, 177))
        );
    }

    #[test]
    fn a_width_that_is_not_on_the_grid_has_no_span() {
        // below 20 MHz a block has no channel: this used to run into an endless loop
        for w in [0, 5, 10, 19, 30, 50, 100, 120, 640] {
            for band in [Band::Ghz2_4, Band::Ghz5, Band::Ghz6] {
                assert!(span(band, 36, w, None, &[]).is_none(), "{band:?} {w}");
            }
        }
        assert!(block_starts(Band::Ghz5, 0).is_empty());
        assert!(block_starts(Band::Ghz6, 0).is_empty());
        assert!(blocks(Band::Ghz5, 10, &[36, 40]).is_empty());
    }

    #[test]
    fn the_320_alignment_needs_a_hint() {
        // channel 37 is in both 1–61 (centre 31) and 33–93 (centre 63)
        assert!(span(Band::Ghz6, 37, 320, None, &[]).is_none());
        let a = span(Band::Ghz6, 37, 320, None, &[31]).unwrap();
        assert_eq!((a.first, a.last), (1, 61));
        let b = span(Band::Ghz6, 37, 320, None, &[47, 63]).unwrap();
        assert_eq!((b.first, b.last), (33, 93));
        // channel 5 is only in the first alignment
        let c = span(Band::Ghz6, 5, 320, None, &[]).unwrap();
        assert_eq!((c.first, c.last), (1, 61));
    }

    fn country(code: &str, channels: Vec<u16>) -> CountryInfo {
        CountryInfo {
            code: code.into(),
            environment: ' ',
            channels,
        }
    }

    #[test]
    fn allowed_channels_prefer_what_the_ap_announces() {
        let de = country(
            "DE",
            (1..=13)
                .chain((36..=64).step_by(4))
                .chain((100..=140).step_by(4))
                .collect(),
        );
        let (c, src) = allowed(Band::Ghz5, Some(&de));
        assert_eq!(src, Source::Announced);
        assert_eq!(runs(Band::Ghz5, &c), vec![(36, 64), (100, 140)]);
        let (c, src) = allowed(Band::Ghz2_4, Some(&de));
        assert_eq!((c.len(), src), (13, Source::Announced));
        // nothing announced for the band → generic
        let only_2g = country("DE", vec![1, 6, 11]);
        assert_eq!(allowed(Band::Ghz5, Some(&only_2g)).1, Source::Generic);
        assert_eq!(allowed(Band::Ghz5, None).1, Source::Generic);
    }

    #[test]
    fn six_ghz_follows_the_country_rule() {
        let de = country("DE", vec![]);
        let (c, src) = allowed(Band::Ghz6, Some(&de));
        assert_eq!((src, c.last()), (Source::CountryRule, Some(&93)));
        let us = country("US", vec![]);
        assert_eq!(allowed(Band::Ghz6, Some(&us)).0.last(), Some(&233));
        let other = country("ZZ", vec![]);
        assert_eq!(allowed(Band::Ghz6, Some(&other)).1, Source::Generic);
        assert_eq!(six_ghz_top("gb"), Some(93));
    }

    #[test]
    fn runs_split_at_gaps() {
        assert_eq!(runs(Band::Ghz2_4, &[1, 2, 3, 7, 8]), vec![(1, 3), (7, 8)]);
        assert_eq!(
            runs(Band::Ghz5, &[36, 40, 44, 48, 52, 100, 104, 149]),
            vec![(36, 52), (100, 104), (149, 149)]
        );
        assert!(runs(Band::Ghz5, &[]).is_empty());
    }
}
