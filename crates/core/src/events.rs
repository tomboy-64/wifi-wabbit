//! Unified event schema. Designed against the richest source
//! (Linux nl80211); poorer platforms leave fields `None`.

use crate::models::{AssocFacts, Bssid, ReasonCode, TimestampMs};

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
    /// What the (re)association with `bssid` negotiated. Comes **just before** the `Connect` or
    /// `Roam` it belongs to and is no event of its own: the monitor files it under the
    /// association (`associations` table) and writes no `events` row and no log line for it.
    Association {
        ts: TimestampMs,
        bssid: Bssid,
        facts: AssocFacts,
    },
    Roam {
        ts: TimestampMs,
        from: Bssid,
        to: Bssid,
        reason: Option<ReasonCode>,
        /// Time between leaving the old AP and completion at the new AP.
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
            | DiagEvent::Association { ts, .. }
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
            DiagEvent::Association { .. } => "association",
            DiagEvent::SupplicantState { .. } => "supplicant_state",
            DiagEvent::Dhcp { .. } => "dhcp",
            DiagEvent::DnsFailure { .. } => "dns_failure",
            DiagEvent::BeaconLoss { .. } => "beacon_loss",
            DiagEvent::LinkState { .. } => "link_state",
        }
    }
}
