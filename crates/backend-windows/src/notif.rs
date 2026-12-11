//! Native Wifi notifications (`WlanRegisterNotification`) → [`DiagEvent`].
//!
//! Two steps, both pure and tested on every host:
//!
//! 1. [`decode`] turns the raw callback data (`source`, `code`, payload bytes) into a [`Notif`].
//! 2. [`Decoder`] is a small state machine that turns the stream of notifications into the
//!    platform-neutral events: connect, roam (with the time between Windows' *roaming start*
//!    and *roaming end*), disconnect (with the WLAN reason code), and the connection phases as
//!    text.
//!
//! Windows reports **which** AP a roam ended on only indirectly, so the decoder asks the caller
//! (`current`) for the connected BSSID when a connection completes or a roam ends.

#![allow(unsafe_code)] // copies plain-data WLAN structs from and to byte buffers

use std::mem::size_of;

use windows_sys::Win32::NetworkManagement::WiFi::{
    WLAN_CONNECTION_NOTIFICATION_DATA, WLAN_MSM_NOTIFICATION_DATA, WLAN_NOTIFICATION_SOURCE_ACM,
    WLAN_NOTIFICATION_SOURCE_MSM, wlan_notification_acm_connection_attempt_fail,
    wlan_notification_acm_connection_complete, wlan_notification_acm_connection_start,
    wlan_notification_acm_disconnected, wlan_notification_msm_adapter_removal,
    wlan_notification_msm_associated, wlan_notification_msm_associating,
    wlan_notification_msm_authenticating, wlan_notification_msm_disconnected,
    wlan_notification_msm_link_degraded, wlan_notification_msm_link_improved,
    wlan_notification_msm_roaming_end, wlan_notification_msm_roaming_start,
};

use wifi_wabbit_core::events::DiagEvent;
use wifi_wabbit_core::models::{Bssid, ReasonCode, ReasonDomain, TimestampMs};

use crate::util::ssid_to_string;

/// What the decoder needs to know. Only the notifications that matter are represented.
#[derive(Clone, Debug, PartialEq)]
pub enum Notif {
    ConnectionStart { ssid: Option<String> },
    ConnectionComplete { ssid: Option<String>, reason: u32 },
    ConnectionFailed { ssid: Option<String>, reason: u32 },
    Disconnected { ssid: Option<String>, reason: u32 },
    Associating { bssid: Bssid },
    Authenticating { bssid: Bssid },
    Associated { bssid: Bssid },
    RoamingStart,
    RoamingEnd,
    MsmDisconnected { bssid: Bssid, reason: u32 },
    LinkDegraded,
    LinkImproved,
    AdapterRemoved,
}

/// Copies at most `size_of::<T>()` bytes into a zeroed `T` – a payload that is a little
/// short (the variable-length tail of the struct) is still readable, a longer one is cut.
fn read_prefix<T: Copy>(data: &[u8]) -> T {
    // SAFETY: `T` is one of the plain-data WLAN structs (integers/arrays); all-zero is valid.
    let mut v: T = unsafe { std::mem::zeroed() };
    let n = data.len().min(size_of::<T>());
    // SAFETY: `n` bytes are in bounds of both the source slice and the destination struct.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), &mut v as *mut T as *mut u8, n) };
    v
}

/// `None` = a notification that is of no interest (or whose payload is too short to read).
pub fn decode(source: u32, code: u32, data: &[u8]) -> Option<Notif> {
    let code = code as i32;
    if source == WLAN_NOTIFICATION_SOURCE_ACM {
        let conn = || {
            (data.len() >= size_of::<WLAN_CONNECTION_NOTIFICATION_DATA>() - 2)
                .then(|| read_prefix::<WLAN_CONNECTION_NOTIFICATION_DATA>(data))
        };
        return match code {
            c if c == wlan_notification_acm_connection_start => Some(Notif::ConnectionStart {
                ssid: conn().and_then(|d| ssid_to_string(&d.dot11Ssid)),
            }),
            c if c == wlan_notification_acm_connection_complete => {
                let d = conn()?;
                Some(Notif::ConnectionComplete {
                    ssid: ssid_to_string(&d.dot11Ssid),
                    reason: d.wlanReasonCode,
                })
            }
            c if c == wlan_notification_acm_connection_attempt_fail => {
                let d = conn()?;
                Some(Notif::ConnectionFailed {
                    ssid: ssid_to_string(&d.dot11Ssid),
                    reason: d.wlanReasonCode,
                })
            }
            c if c == wlan_notification_acm_disconnected => {
                let d = conn()?;
                Some(Notif::Disconnected {
                    ssid: ssid_to_string(&d.dot11Ssid),
                    reason: d.wlanReasonCode,
                })
            }
            _ => None,
        };
    }
    if source == WLAN_NOTIFICATION_SOURCE_MSM {
        let msm = || {
            (data.len() >= size_of::<WLAN_MSM_NOTIFICATION_DATA>())
                .then(|| read_prefix::<WLAN_MSM_NOTIFICATION_DATA>(data))
        };
        let peer = || msm().map(|d| Bssid(d.dot11MacAddr));
        return match code {
            c if c == wlan_notification_msm_associating => {
                Some(Notif::Associating { bssid: peer()? })
            }
            c if c == wlan_notification_msm_authenticating => {
                Some(Notif::Authenticating { bssid: peer()? })
            }
            c if c == wlan_notification_msm_associated => {
                Some(Notif::Associated { bssid: peer()? })
            }
            c if c == wlan_notification_msm_roaming_start => Some(Notif::RoamingStart),
            c if c == wlan_notification_msm_roaming_end => Some(Notif::RoamingEnd),
            c if c == wlan_notification_msm_disconnected => {
                let d = msm()?;
                Some(Notif::MsmDisconnected {
                    bssid: Bssid(d.dot11MacAddr),
                    reason: d.wlanReasonCode,
                })
            }
            c if c == wlan_notification_msm_link_degraded => Some(Notif::LinkDegraded),
            c if c == wlan_notification_msm_link_improved => Some(Notif::LinkImproved),
            c if c == wlan_notification_msm_adapter_removal => Some(Notif::AdapterRemoved),
            _ => None,
        };
    }
    None
}

// ───────────────────────── State machine ─────────────────────────

/// How long a disconnect waits for the (more informative) connection-manager notification
/// that normally follows the media-specific one.
const DISC_GRACE_MS: i64 = 1500;

fn reason(v: u32) -> Option<ReasonCode> {
    (v != 0).then_some(ReasonCode {
        domain: ReasonDomain::WindowsWlan,
        value: v,
    })
}

fn quoted(ssid: &Option<String>) -> String {
    ssid.as_deref()
        .map(|s| format!("\"{s}\""))
        .unwrap_or_else(|| "a hidden network".into())
}

struct PendingDisc {
    ts: TimestampMs,
    bssid: Option<Bssid>,
    reason: u32,
}

#[derive(Default)]
pub struct Decoder {
    bssid: Option<Bssid>,
    ssid: String,
    connected: bool,
    roam_start: Option<TimestampMs>,
    pending: Option<PendingDisc>,
}

/// The connected AP as the caller can read it right now: `(BSSID, SSID)`.
pub type Current<'a> = &'a mut dyn FnMut() -> Option<(Bssid, String)>;

impl Decoder {
    /// Initial state on subscribing (the AP the adapter is connected to right now, if any).
    pub fn seed(&mut self, bssid: Bssid, ssid: String) {
        self.bssid = Some(bssid);
        self.ssid = ssid;
        self.connected = true;
    }

    fn disconnect(&mut self, p: PendingDisc, acm_reason: u32) -> DiagEvent {
        let code = if acm_reason != 0 {
            acm_reason
        } else {
            p.reason
        };
        let ev = DiagEvent::Disconnect {
            ts: p.ts,
            bssid: p.bssid.or(self.bssid),
            reason: reason(code),
            locally_generated: None,
        };
        self.connected = false;
        self.bssid = None;
        self.roam_start = None;
        ev
    }

    /// Call regularly (about once a second) so a disconnect whose follow-up notification never
    /// came is not held back for ever.
    pub fn tick(&mut self, now: TimestampMs) -> Vec<DiagEvent> {
        match self.pending.take() {
            Some(p) if now - p.ts >= DISC_GRACE_MS => vec![self.disconnect(p, 0)],
            other => {
                self.pending = other;
                Vec::new()
            }
        }
    }

    pub fn feed(&mut self, ts: TimestampMs, n: Notif, current: Current<'_>) -> Vec<DiagEvent> {
        let mut out = Vec::new();
        // A new notification settles an unfinished disconnect first (keeps the order right).
        if !matches!(n, Notif::Disconnected { .. })
            && let Some(p) = self.pending.take_if(|p| {
                ts - p.ts >= DISC_GRACE_MS || matches!(n, Notif::ConnectionComplete { .. })
            })
        {
            out.push(self.disconnect(p, 0));
        }
        let state = |text: String| DiagEvent::SupplicantState { ts, state: text };
        match n {
            Notif::ConnectionStart { ssid } => {
                out.push(state(format!("Connecting to {}", quoted(&ssid))))
            }
            Notif::ConnectionFailed { ssid, reason: r } => {
                out.push(state(format!(
                    "Connection to {} failed ({})",
                    quoted(&ssid),
                    ReasonCode {
                        domain: ReasonDomain::WindowsWlan,
                        value: r
                    }
                    .describe()
                )));
            }
            Notif::ConnectionComplete { ssid, reason: r } if r != 0 => {
                out.push(state(format!(
                    "Connection to {} failed ({})",
                    quoted(&ssid),
                    ReasonCode {
                        domain: ReasonDomain::WindowsWlan,
                        value: r
                    }
                    .describe()
                )));
            }
            Notif::ConnectionComplete { ssid, .. } => match current() {
                Some((bssid, cur_ssid)) => {
                    let name = if cur_ssid.is_empty() {
                        ssid.unwrap_or_default()
                    } else {
                        cur_ssid
                    };
                    self.bssid = Some(bssid);
                    self.ssid = name.clone();
                    self.connected = true;
                    self.roam_start = None;
                    out.push(DiagEvent::Connect {
                        ts,
                        bssid,
                        ssid: name,
                    });
                }
                None => {
                    self.connected = true;
                    out.push(state(format!(
                        "Connected to {} (access point could not be read)",
                        quoted(&ssid)
                    )));
                }
            },
            Notif::Associating { bssid } => out.push(state(format!("Associating with {bssid}"))),
            Notif::Authenticating { bssid } => {
                out.push(state(format!("Authenticating with {bssid}")))
            }
            Notif::Associated { bssid } => out.push(state(format!("Associated with {bssid}"))),
            Notif::RoamingStart => {
                self.roam_start = Some(ts);
                out.push(state("Roaming started".into()));
            }
            Notif::RoamingEnd => {
                let started = self.roam_start.take();
                let duration_ms = started.map(|t| (ts - t).clamp(0, u32::MAX as i64) as u32);
                match (current(), self.bssid) {
                    (Some((to, ssid)), Some(from)) if to != from => {
                        self.bssid = Some(to);
                        if !ssid.is_empty() {
                            self.ssid = ssid;
                        }
                        self.connected = true;
                        out.push(DiagEvent::Roam {
                            ts,
                            from,
                            to,
                            reason: None,
                            duration_ms,
                        });
                    }
                    (Some((to, ssid)), None) => {
                        // Roam without a known starting point (subscribed in the middle of it).
                        self.bssid = Some(to);
                        self.ssid = ssid.clone();
                        self.connected = true;
                        out.push(DiagEvent::Connect {
                            ts,
                            bssid: to,
                            ssid,
                        });
                    }
                    (Some(_), Some(_)) => {
                        out.push(state("Roaming ended on the same access point".into()))
                    }
                    (None, _) => out.push(state(
                        "Roaming ended (access point could not be read)".into(),
                    )),
                }
            }
            Notif::MsmDisconnected { bssid, reason: r } => {
                if self.connected && self.pending.is_none() {
                    self.pending = Some(PendingDisc {
                        ts,
                        bssid: self.bssid.or(Some(bssid)),
                        reason: r,
                    });
                }
            }
            Notif::Disconnected { reason: r, .. } => {
                if let Some(p) = self.pending.take() {
                    out.push(self.disconnect(p, r));
                } else if self.connected {
                    let p = PendingDisc {
                        ts,
                        bssid: self.bssid,
                        reason: r,
                    };
                    out.push(self.disconnect(p, r));
                }
                // else: a duplicate of a disconnect that was already reported
            }
            Notif::LinkDegraded => out.push(state("Link quality degraded".into())),
            Notif::LinkImproved => out.push(state("Link quality improved".into())),
            Notif::AdapterRemoved => {
                self.connected = false;
                self.bssid = None;
                out.push(DiagEvent::LinkState { ts, up: false });
            }
        }
        out
    }
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)] // building FFI structs field by field is clearer here
mod tests {
    use super::*;
    use windows_sys::Win32::NetworkManagement::WiFi::{
        DOT11_SSID, wlan_notification_msm_signal_quality_change,
    };

    const A: Bssid = Bssid([0, 1, 2, 3, 4, 0xaa]);
    const B: Bssid = Bssid([0, 1, 2, 3, 4, 0xbb]);

    fn ssid(s: &str) -> DOT11_SSID {
        let mut d = DOT11_SSID {
            uSSIDLength: s.len() as u32,
            ucSSID: [0; 32],
        };
        d.ucSSID[..s.len()].copy_from_slice(s.as_bytes());
        d
    }

    fn bytes_of<T>(v: &T) -> Vec<u8> {
        // SAFETY: reading the bytes of a plain-data struct.
        unsafe { std::slice::from_raw_parts(v as *const T as *const u8, size_of::<T>()) }.to_vec()
    }

    fn conn_data(s: &str, reason: u32) -> Vec<u8> {
        let mut d = WLAN_CONNECTION_NOTIFICATION_DATA::default();
        d.dot11Ssid = ssid(s);
        d.wlanReasonCode = reason;
        bytes_of(&d)
    }

    fn msm_data(mac: [u8; 6], reason: u32) -> Vec<u8> {
        let mut d = WLAN_MSM_NOTIFICATION_DATA::default();
        d.dot11MacAddr = mac;
        d.wlanReasonCode = reason;
        bytes_of(&d)
    }

    fn feed(d: &mut Decoder, ts: i64, n: Notif, cur: Option<(Bssid, &str)>) -> Vec<DiagEvent> {
        let mut f = || cur.map(|(b, s)| (b, s.to_string()));
        d.feed(ts, n, &mut f)
    }

    #[test]
    fn raw_payloads_are_decoded() {
        let n = decode(
            WLAN_NOTIFICATION_SOURCE_ACM,
            wlan_notification_acm_connection_complete as u32,
            &conn_data("Corp", 0),
        );
        assert_eq!(
            n,
            Some(Notif::ConnectionComplete {
                ssid: Some("Corp".into()),
                reason: 0
            })
        );
        let n = decode(
            WLAN_NOTIFICATION_SOURCE_ACM,
            wlan_notification_acm_disconnected as u32,
            &conn_data("Corp", 0x38001),
        );
        assert_eq!(
            n,
            Some(Notif::Disconnected {
                ssid: Some("Corp".into()),
                reason: 0x38001
            })
        );
        let n = decode(
            WLAN_NOTIFICATION_SOURCE_MSM,
            wlan_notification_msm_associated as u32,
            &msm_data(A.0, 0),
        );
        assert_eq!(n, Some(Notif::Associated { bssid: A }));
        assert_eq!(
            decode(
                WLAN_NOTIFICATION_SOURCE_MSM,
                wlan_notification_msm_roaming_start as u32,
                &[]
            ),
            Some(Notif::RoamingStart)
        );
        assert_eq!(
            decode(
                WLAN_NOTIFICATION_SOURCE_MSM,
                wlan_notification_msm_roaming_end as u32,
                &[]
            ),
            Some(Notif::RoamingEnd)
        );
        // notifications nobody asked for, other sources, payloads that are too short
        assert_eq!(
            decode(
                WLAN_NOTIFICATION_SOURCE_MSM,
                wlan_notification_msm_signal_quality_change as u32,
                &[60, 0, 0, 0]
            ),
            None
        );
        assert_eq!(decode(999, 1, &[]), None);
        assert_eq!(
            decode(
                WLAN_NOTIFICATION_SOURCE_ACM,
                wlan_notification_acm_connection_complete as u32,
                &[1, 2, 3]
            ),
            None
        );
        assert_eq!(
            decode(
                WLAN_NOTIFICATION_SOURCE_MSM,
                wlan_notification_msm_associated as u32,
                &[0; 5]
            ),
            None
        );
        // the connection payload may be a little shorter than the struct (variable tail): still readable
        let short = conn_data("Corp", 7);
        assert!(
            decode(
                WLAN_NOTIFICATION_SOURCE_ACM,
                wlan_notification_acm_connection_complete as u32,
                &short[..short.len() - 2]
            )
            .is_some()
        );
    }

    #[test]
    fn connect_asks_for_the_access_point() {
        let mut d = Decoder::default();
        let ev = feed(
            &mut d,
            1000,
            Notif::ConnectionComplete {
                ssid: Some("Corp".into()),
                reason: 0,
            },
            Some((A, "Corp")),
        );
        assert_eq!(
            ev,
            vec![DiagEvent::Connect {
                ts: 1000,
                bssid: A,
                ssid: "Corp".into()
            }]
        );
        // access point unreadable: no invented BSSID
        let mut d = Decoder::default();
        let ev = feed(
            &mut d,
            1000,
            Notif::ConnectionComplete {
                ssid: Some("Corp".into()),
                reason: 0,
            },
            None,
        );
        assert!(
            matches!(&ev[..], [DiagEvent::SupplicantState { state, .. }] if state.contains("could not be read")),
            "{ev:?}"
        );
        // a "complete" with a failure reason is a failure
        let ev = feed(
            &mut d,
            2000,
            Notif::ConnectionComplete {
                ssid: Some("Corp".into()),
                reason: 0x30001,
            },
            Some((A, "Corp")),
        );
        assert!(
            matches!(&ev[..], [DiagEvent::SupplicantState { state, .. }] if state.contains("failed") && state.contains("0x00030001")),
            "{ev:?}"
        );
    }

    #[test]
    fn roam_has_both_access_points_and_the_windows_roaming_time() {
        let mut d = Decoder::default();
        d.seed(A, "Corp".into());
        let ev = feed(&mut d, 10_000, Notif::RoamingStart, None);
        assert!(matches!(&ev[..], [DiagEvent::SupplicantState { .. }]));
        let ev = feed(&mut d, 10_180, Notif::RoamingEnd, Some((B, "Corp")));
        assert_eq!(
            ev,
            vec![DiagEvent::Roam {
                ts: 10_180,
                from: A,
                to: B,
                reason: None,
                duration_ms: Some(180)
            }]
        );
        // the next roam starts from B
        feed(&mut d, 20_000, Notif::RoamingStart, None);
        let ev = feed(&mut d, 20_050, Notif::RoamingEnd, Some((A, "Corp")));
        assert_eq!(
            ev,
            vec![DiagEvent::Roam {
                ts: 20_050,
                from: B,
                to: A,
                reason: None,
                duration_ms: Some(50)
            }]
        );
    }

    #[test]
    fn roaming_edge_cases_never_invent_an_ap() {
        // ended on the same AP: text, not a roam
        let mut d = Decoder::default();
        d.seed(A, "Corp".into());
        feed(&mut d, 1, Notif::RoamingStart, None);
        let ev = feed(&mut d, 2, Notif::RoamingEnd, Some((A, "Corp")));
        assert!(
            matches!(&ev[..], [DiagEvent::SupplicantState { state, .. }] if state.contains("same access point")),
            "{ev:?}"
        );
        // end without a start: still a roam, but no duration
        let ev = feed(&mut d, 3, Notif::RoamingEnd, Some((B, "Corp")));
        assert_eq!(
            ev,
            vec![DiagEvent::Roam {
                ts: 3,
                from: A,
                to: B,
                reason: None,
                duration_ms: None
            }]
        );
        // unknown starting point: a connect, not a roam from nowhere
        let mut d = Decoder::default();
        let ev = feed(&mut d, 4, Notif::RoamingEnd, Some((B, "Corp")));
        assert_eq!(
            ev,
            vec![DiagEvent::Connect {
                ts: 4,
                bssid: B,
                ssid: "Corp".into()
            }]
        );
        // unreadable AP
        let mut d = Decoder::default();
        d.seed(A, "Corp".into());
        let ev = feed(&mut d, 5, Notif::RoamingEnd, None);
        assert!(
            matches!(&ev[..], [DiagEvent::SupplicantState { state, .. }] if state.contains("could not be read")),
            "{ev:?}"
        );
    }

    #[test]
    fn disconnect_waits_for_the_reason_from_the_connection_manager() {
        let mut d = Decoder::default();
        d.seed(A, "Corp".into());
        // media-specific notification first: nothing reported yet
        assert!(
            feed(
                &mut d,
                5_000,
                Notif::MsmDisconnected {
                    bssid: A,
                    reason: 0
                },
                None
            )
            .is_empty()
        );
        // then the ACM one carries the reason
        let ev = feed(
            &mut d,
            5_020,
            Notif::Disconnected {
                ssid: Some("Corp".into()),
                reason: 0x38001,
            },
            None,
        );
        assert_eq!(
            ev,
            vec![DiagEvent::Disconnect {
                ts: 5_000,
                bssid: Some(A),
                reason: Some(ReasonCode {
                    domain: ReasonDomain::WindowsWlan,
                    value: 0x38001
                }),
                locally_generated: None
            }]
        );
        // a duplicate afterwards is ignored
        assert!(
            feed(
                &mut d,
                5_030,
                Notif::Disconnected {
                    ssid: None,
                    reason: 0x38001
                },
                None
            )
            .is_empty()
        );
        assert!(
            feed(
                &mut d,
                5_040,
                Notif::MsmDisconnected {
                    bssid: A,
                    reason: 0
                },
                None
            )
            .is_empty()
        );
        assert!(d.tick(9_000).is_empty());
    }

    #[test]
    fn disconnect_without_follow_up_is_reported_by_tick() {
        let mut d = Decoder::default();
        d.seed(A, "Corp".into());
        feed(
            &mut d,
            5_000,
            Notif::MsmDisconnected {
                bssid: A,
                reason: 7,
            },
            None,
        );
        assert!(d.tick(5_500).is_empty()); // still waiting
        let ev = d.tick(6_600);
        assert_eq!(
            ev,
            vec![DiagEvent::Disconnect {
                ts: 5_000,
                bssid: Some(A),
                reason: Some(ReasonCode {
                    domain: ReasonDomain::WindowsWlan,
                    value: 7
                }),
                locally_generated: None
            }]
        );
        assert!(d.tick(9_000).is_empty());
    }

    #[test]
    fn acm_disconnect_alone_is_reported_and_zero_means_no_reason() {
        let mut d = Decoder::default();
        d.seed(A, "Corp".into());
        let ev = feed(
            &mut d,
            1,
            Notif::Disconnected {
                ssid: None,
                reason: 0,
            },
            None,
        );
        assert_eq!(
            ev,
            vec![DiagEvent::Disconnect {
                ts: 1,
                bssid: Some(A),
                reason: None,
                locally_generated: None
            }]
        );
    }

    #[test]
    fn a_reconnect_settles_the_pending_disconnect_first() {
        let mut d = Decoder::default();
        d.seed(A, "Corp".into());
        feed(
            &mut d,
            1_000,
            Notif::MsmDisconnected {
                bssid: A,
                reason: 0,
            },
            None,
        );
        let ev = feed(
            &mut d,
            1_300,
            Notif::ConnectionComplete {
                ssid: Some("Corp".into()),
                reason: 0,
            },
            Some((B, "Corp")),
        );
        assert!(
            matches!(&ev[..], [DiagEvent::Disconnect { .. }, DiagEvent::Connect { bssid, .. }] if *bssid == B),
            "{ev:?}"
        );
    }

    #[test]
    fn phases_and_adapter_removal_are_text_and_link_state() {
        let mut d = Decoder::default();
        let ev = feed(&mut d, 1, Notif::Associating { bssid: A }, None);
        assert!(
            matches!(&ev[..], [DiagEvent::SupplicantState { state, .. }] if state == "Associating with 00:01:02:03:04:aa"),
            "{ev:?}"
        );
        let ev = feed(&mut d, 2, Notif::ConnectionStart { ssid: None }, None);
        assert!(
            matches!(&ev[..], [DiagEvent::SupplicantState { state, .. }] if state.contains("hidden")),
            "{ev:?}"
        );
        assert_eq!(
            feed(&mut d, 3, Notif::AdapterRemoved, None),
            vec![DiagEvent::LinkState { ts: 3, up: false }]
        );
        assert!(matches!(
            &feed(&mut d, 4, Notif::LinkDegraded, None)[..],
            [DiagEvent::SupplicantState { .. }]
        ));
    }
}
