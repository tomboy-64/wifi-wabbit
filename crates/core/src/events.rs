//! Einheitliches Ereignisschema. Entworfen gegen die reichhaltigste Quelle
//! (Linux nl80211); ärmere Plattformen lassen Felder `None`.

use crate::models::{Bssid, ReasonCode, TimestampMs};

#[derive(Clone, Debug, PartialEq)]
pub enum DiagEvent {
    Connect {
        ts: TimestampMs,
        bssid: Bssid,
        ssid: String,
    },
    Disconnect {
        ts: TimestampMs,
        bssid: Option<Bssid>,
        reason: Option<ReasonCode>,
        locally_generated: Option<bool>,
    },
    Roam {
        ts: TimestampMs,
        from: Bssid,
        to: Bssid,
        reason: Option<ReasonCode>,
        /// Zeit zwischen Verlassen des alten und Abschluss am neuen AP.
        duration_ms: Option<u32>,
    },
    SupplicantState {
        ts: TimestampMs,
        state: String,
    },
    Dhcp {
        ts: TimestampMs,
        detail: String,
    },
    DnsFailure {
        ts: TimestampMs,
        detail: String,
    },
    BeaconLoss {
        ts: TimestampMs,
    },
    LinkState {
        ts: TimestampMs,
        up: bool,
    },
}

impl DiagEvent {
    pub fn ts(&self) -> TimestampMs {
        match self {
            DiagEvent::Connect { ts, .. }
            | DiagEvent::Disconnect { ts, .. }
            | DiagEvent::Roam { ts, .. }
            | DiagEvent::SupplicantState { ts, .. }
            | DiagEvent::Dhcp { ts, .. }
            | DiagEvent::DnsFailure { ts, .. }
            | DiagEvent::BeaconLoss { ts }
            | DiagEvent::LinkState { ts, .. } => *ts,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            DiagEvent::Connect { .. } => "connect",
            DiagEvent::Disconnect { .. } => "disconnect",
            DiagEvent::Roam { .. } => "roam",
            DiagEvent::SupplicantState { .. } => "supplicant_state",
            DiagEvent::Dhcp { .. } => "dhcp",
            DiagEvent::DnsFailure { .. } => "dns_failure",
            DiagEvent::BeaconLoss { .. } => "beacon_loss",
            DiagEvent::LinkState { .. } => "link_state",
        }
    }
}
