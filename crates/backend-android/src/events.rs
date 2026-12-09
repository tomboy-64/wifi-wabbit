//! Roams, connects and disconnects from the sequence of `WifiInfo` snapshots.
//!
//! Android's push callbacks (`NetworkCallback`, broadcast receivers) need a Java class, and this
//! app is pure Rust with no Java code. The snapshots are therefore **polled** (every 250 ms).
//! What that costs, honestly: an access point change is seen as soon as it has happened, but
//!
//! * the **roam duration** is not known (resolution 250 ms – too coarse for the FT heuristic),
//! * a **reason code** is not known (Android gives no reason to the app),
//! * two changes within one poll interval collapse into one.

use wifi_wabbit_core::events::DiagEvent;
use wifi_wabbit_core::models::{Bssid, TimestampMs};

use crate::wifi::WifiState;

/// A drop shorter than this that ends on another access point is a roam; ending on the same
/// one it is a blip and not reported.
const GAP_MS: i64 = 1500;

#[derive(Debug)]
struct Left {
    ts: TimestampMs,
    bssid: Bssid,
}

#[derive(Debug, Default)]
pub struct Decoder {
    cur: Option<(Bssid, String)>,
    left: Option<Left>,
    last_name: Option<String>,
}

impl Decoder {
    /// Already connected when observation starts: no "connect" event for that.
    pub fn seed(&mut self, bssid: Bssid, ssid: String) {
        self.cur = Some((bssid, ssid));
    }

    pub fn observe(&mut self, ts: TimestampMs, state: &WifiState) -> Vec<DiagEvent> {
        let mut out = Vec::new();

        // A drop that lasted long enough is a real disconnect.
        if let Some(l) = &self.left
            && ts - l.ts >= GAP_MS
        {
            let l = self.left.take().unwrap();
            out.push(DiagEvent::Disconnect {
                ts: l.ts,
                bssid: Some(l.bssid),
                reason: None,
                locally_generated: None,
            });
        }

        let name = state.name().to_string();
        if self.last_name.as_deref().is_some_and(|p| p != name) && name != "COMPLETED" {
            out.push(DiagEvent::SupplicantState {
                ts,
                state: format!("Supplicant state: {name}"),
            });
        }
        self.last_name = Some(name);

        match state {
            WifiState::Connected(l) => {
                let ssid = l.ssid.clone().unwrap_or_default();
                match (self.left.take(), self.cur.take()) {
                    // came back after a short drop
                    (Some(gone), _) => {
                        if gone.bssid != l.bssid {
                            out.push(DiagEvent::Roam {
                                ts,
                                from: gone.bssid,
                                to: l.bssid,
                                reason: None,
                                duration_ms: None,
                            });
                        }
                    }
                    // still associated, but to another access point
                    (None, Some((b, _))) if b != l.bssid => {
                        out.push(DiagEvent::Roam {
                            ts,
                            from: b,
                            to: l.bssid,
                            reason: None,
                            duration_ms: None,
                        });
                    }
                    (None, Some(_)) => {}
                    (None, None) => out.push(DiagEvent::Connect {
                        ts,
                        bssid: l.bssid,
                        ssid: ssid.clone(),
                    }),
                }
                self.cur = Some((l.bssid, ssid));
            }
            // Android keeps nothing from us: no BSSID, no decision.
            WifiState::Hidden { .. } => {}
            WifiState::Connecting(_) | WifiState::Disconnected(_) => {
                if let Some((b, _)) = self.cur.take() {
                    self.left = Some(Left { ts, bssid: b });
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wifi::Link;

    const A: Bssid = Bssid([0, 1, 2, 3, 4, 0xaa]);
    const B: Bssid = Bssid([0, 1, 2, 3, 4, 0xbb]);

    fn on(b: Bssid) -> WifiState {
        WifiState::Connected(Link {
            ssid: Some("Office".into()),
            bssid: b,
            rssi_dbm: Some(-60),
            freq_mhz: Some(5180),
            standard: None,
            tx_mbps: None,
            rx_mbps: None,
        })
    }
    fn off() -> WifiState {
        WifiState::Disconnected("DISCONNECTED".into())
    }
    fn kinds(ev: &[DiagEvent]) -> Vec<&'static str> {
        ev.iter().map(|e| e.kind()).collect()
    }

    #[test]
    fn first_connection_is_a_connect_and_a_seeded_one_is_not() {
        let mut d = Decoder::default();
        assert_eq!(kinds(&d.observe(0, &on(A))), ["connect"]);
        assert!(d.observe(250, &on(A)).is_empty());

        let mut d = Decoder::default();
        d.seed(A, "Office".into());
        assert!(d.observe(0, &on(A)).is_empty());
    }

    #[test]
    fn a_direct_change_of_access_point_is_a_roam() {
        let mut d = Decoder::default();
        d.seed(A, "Office".into());
        let ev = d.observe(1000, &on(B));
        assert_eq!(
            ev,
            [DiagEvent::Roam {
                ts: 1000,
                from: A,
                to: B,
                reason: None,
                duration_ms: None
            }]
        );
        assert!(d.observe(1250, &on(B)).is_empty());
    }

    #[test]
    fn a_short_gap_ending_elsewhere_is_a_roam_with_no_duration_claimed() {
        let mut d = Decoder::default();
        d.seed(A, "Office".into());
        assert!(d.observe(-250, &on(A)).is_empty());
        let ev = d.observe(0, &WifiState::Connecting("ASSOCIATING".into()));
        assert_eq!(kinds(&ev), ["supplicant_state"]);
        assert!(
            d.observe(250, &WifiState::Connecting("FOUR_WAY_HANDSHAKE".into()))
                .len()
                == 1
        );
        let ev = d.observe(500, &on(B));
        assert_eq!(
            ev,
            [DiagEvent::Roam {
                ts: 500,
                from: A,
                to: B,
                reason: None,
                duration_ms: None
            }]
        );
    }

    #[test]
    fn a_short_gap_ending_on_the_same_access_point_is_a_blip() {
        let mut d = Decoder::default();
        d.seed(A, "Office".into());
        d.observe(0, &off());
        let ev = d.observe(750, &on(A));
        assert!(
            !ev.iter().any(|e| matches!(
                e,
                DiagEvent::Roam { .. } | DiagEvent::Disconnect { .. } | DiagEvent::Connect { .. }
            )),
            "{ev:?}"
        );
    }

    #[test]
    fn a_long_gap_is_a_disconnect_stamped_when_it_began_and_the_return_a_connect() {
        let mut d = Decoder::default();
        d.seed(A, "Office".into());
        d.observe(10_000, &off());
        assert!(d.observe(11_000, &off()).is_empty());
        let ev = d.observe(11_600, &off());
        assert_eq!(
            ev,
            [DiagEvent::Disconnect {
                ts: 10_000,
                bssid: Some(A),
                reason: None,
                locally_generated: None
            }]
        );
        assert!(d.observe(12_000, &off()).is_empty(), "reported once");
        assert_eq!(kinds(&d.observe(20_000, &on(B))), ["connect"]);
    }

    #[test]
    fn coming_back_after_the_gap_is_both_disconnect_and_connect_not_a_roam() {
        let mut d = Decoder::default();
        d.seed(A, "Office".into());
        d.observe(0, &off());
        let ev = d.observe(2000, &on(B));
        assert_eq!(kinds(&ev), ["disconnect", "connect"]);
    }

    #[test]
    fn supplicant_state_changes_are_logged_but_not_completed() {
        let mut d = Decoder::default();
        assert!(
            d.observe(0, &off()).is_empty(),
            "the first observation is not a change"
        );
        let ev = d.observe(250, &WifiState::Connecting("ASSOCIATING".into()));
        assert!(
            matches!(&ev[..], [DiagEvent::SupplicantState { state, .. }] if state.contains("ASSOCIATING")),
            "{ev:?}"
        );
        assert!(
            d.observe(500, &WifiState::Connecting("ASSOCIATING".into()))
                .is_empty(),
            "same state: nothing new"
        );
        assert_eq!(
            kinds(&d.observe(750, &on(A))),
            ["connect"],
            "COMPLETED is the connect itself"
        );
    }

    #[test]
    fn hidden_values_decide_nothing() {
        let mut d = Decoder::default();
        d.seed(A, "Office".into());
        assert!(
            d.observe(
                0,
                &WifiState::Hidden {
                    rssi_dbm: Some(-60)
                }
            )
            .is_empty()
        );
        assert!(d.observe(250, &on(A)).is_empty());
    }
}
