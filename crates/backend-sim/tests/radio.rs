//! The simulated beacons carry real Country and operation elements, so the parser, the
//! channel plan and the tooltips get the same input as from a real scan.

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::models::{ApEntry, Band};
use wifi_wabbit_core::traits::{ConnectionMonitor, WifiScanner};

fn scan(profile: Profile) -> Vec<ApEntry> {
    SimBackend::new(profile).cached_results("wlan0").unwrap()
}

#[test]
fn desktop_beacons_announce_germany_and_their_width() {
    let aps = scan(Profile::Desktop);
    assert!(!aps.is_empty());
    for a in &aps {
        let c = a.radio.country.as_ref().expect("country element");
        assert_eq!(c.code, "DE");
        assert!(a.radio.span.is_some(), "{:?}", a.bssid);
    }
    // Wi-Fi 6 on 5 GHz channel 36: 80 MHz block 36–48
    let a = aps.iter().find(|a| a.channel == 36).unwrap();
    let s = a.radio.span.unwrap();
    assert_eq!((s.width_mhz, s.first, s.last), (80, 36, 48));
    // Wi-Fi 4 on 2.4 GHz: 20 MHz
    let a = aps.iter().find(|a| a.band == Band::Ghz2_4).unwrap();
    assert_eq!(a.radio.span.unwrap().width_mhz, 20);
    // the 6 GHz AP: 160 MHz, announced as an operating class (no channel list)
    let a = aps.iter().find(|a| a.band == Band::Ghz6).unwrap();
    let s = a.radio.span.unwrap();
    assert_eq!((s.width_mhz, s.first, s.last), (160, 33, 61));
    assert!(a.radio.country.as_ref().unwrap().channels.is_empty());
}

#[test]
fn an_android_scan_without_ies_says_nothing_instead_of_guessing() {
    let aps = scan(Profile::AndroidLike);
    let empty: Vec<_> = aps.iter().filter(|a| a.radio.span.is_none()).collect();
    assert!(!empty.is_empty());
    assert!(empty.iter().all(|a| a.radio.country.is_none()));
}

#[test]
fn only_the_desktop_profile_lists_the_adapter_channels() {
    let d = SimBackend::new(Profile::Desktop).details("wlan0").unwrap();
    let ac = d.adapter_channels.expect("desktop lists them");
    assert_eq!(ac.regdomain.as_deref(), Some("DE"));
    assert!(ac.channels.iter().any(|c| c.radar));
    assert!(ac.channels.iter().any(|c| c.disabled));
    let a = SimBackend::new(Profile::AndroidLike)
        .details("wlan0")
        .unwrap();
    assert!(a.adapter_channels.is_none());
    // the phone profile answers like WifiManager: 5 GHz yes, 6 GHz no, 2.4 GHz not asked
    assert_eq!(
        a.adapter_bands,
        vec![(Band::Ghz5, true), (Band::Ghz6, false)]
    );
    assert!(d.adapter_bands.is_empty());
}
