//! Tooltip texts that say what a performance value is based on, or why it is missing.
//! Pure, so the wording is tested.

use wifi_wabbit_core::models::SetupOffer;

use crate::dnsevt::{self, CHANNEL, DnsStats};
use crate::tcpstats::{self, TcpStats};

pub fn tcp_needs_admin() -> String {
    "Windows lets only administrators read the round-trip time and retransmits of TCP connections. \
     Start wifi-wabbit with \"Run as administrator\" to measure them (nothing is sent either way)."
        .into()
}

pub fn tcp_note(s: &TcpStats, switched_on: u32, unreadable: u32) -> String {
    let mut extra = String::new();
    if switched_on > 0 {
        extra.push_str(&format!(" {switched_on} connection(s) were just switched on for measuring; their values follow on the next sample."));
    }
    if unreadable > 0 {
        extra.push_str(&format!(" {unreadable} connection(s) could not be read."));
    }
    if s.active == 0 {
        return format!(
            "No established TCP connection on this adapter has taken a new round-trip sample in the last 10 s, so there is no round-trip time to read \
             (Windows TCP extended statistics; nothing is sent).{extra}"
        );
    }
    let ratio = match (s.retrans_pct, s.window_segments) {
        (Some(_), g) => format!(
            "{} of {g} segments sent in the last 10 s were retransmissions",
            s.window_retrans
        ),
        (None, g) => format!(
            "only {g} segments were sent in the last 10 s – too few for a percentage (needs {})",
            tcpstats::MIN_SEGMENTS
        ),
    };
    format!(
        "Median smoothed round-trip time of {} established TCP connection(s) on this adapter that took a new round-trip sample in the last 10 s \
         (Windows TCP extended statistics; nothing is sent). Retransmits: {ratio}.{extra}",
        s.active
    )
}

pub fn adapter_missing() -> String {
    "The adapter's IP addresses could not be read, so its TCP connections cannot be told apart from other adapters'.".into()
}

pub fn tcp_failed(code: u32) -> String {
    format!("The TCP statistics could not be read (Windows error {code}).")
}

pub fn tcp_denied_although_elevated() -> String {
    "Windows refused access to the TCP statistics even though the program runs as administrator."
        .into()
}

pub fn dns_note(s: &DnsStats) -> String {
    let cache = if s.cached > 0 {
        format!(
            " {} answer(s) came from the local DNS cache and are not counted.",
            s.cached
        )
    } else {
        String::new()
    };
    if s.samples == 0 {
        format!(
            "Listening to the Windows DNS client log, but no lookup that went to the network was completed in the last 60 s.{cache} \
             Covers all adapters; encrypted DNS (DoH) is included as far as Windows logs it."
        )
    } else {
        format!(
            "Median call-to-answer time of {} DNS lookup(s) in the last 60 s, from the Windows DNS client log (nothing is sent). \
             Covers all adapters, not only this one.{cache}",
            s.samples
        )
    }
}

pub fn dns_channel_off() -> String {
    format!(
        "The Windows DNS client log ({CHANNEL}) is switched off, so lookup times are not recorded. \
         Switching it on needs administrator approval once."
    )
}

pub fn dns_denied() -> String {
    format!(
        "Windows does not let this user read the DNS client log ({CHANNEL}). Run wifi-wabbit as administrator, \
         or add the user to the \"Event Log Readers\" group."
    )
}

pub fn dns_failed(code: u32) -> String {
    format!("The DNS client log could not be opened (Windows error {code}); trying again shortly.")
}

pub fn dns_offer() -> SetupOffer {
    SetupOffer::Apply {
        label: "Enable DNS measurement".into(),
        detail: format!(
            "Switches on the Windows event log channel {CHANNEL} (wevtutil). Windows asks for administrator approval once. \
             The program then reads lookup times from the log – nothing is sent. Lookups that complete in under {} ms are treated as cache hits and ignored.",
            dnsevt::MIN_WIRE_MS
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(active: u32, pct: Option<f32>, seg: u32, ret: u32) -> TcpStats {
        TcpStats {
            rtt_ms: (active > 0).then_some(20.0),
            retrans_pct: pct,
            active,
            window_segments: seg,
            window_retrans: ret,
        }
    }

    #[test]
    fn tcp_notes_say_what_the_numbers_are_based_on() {
        let n = tcp_note(&st(3, Some(2.0), 200, 4), 0, 0);
        assert!(
            n.contains("3 established TCP connection(s)") && n.contains("4 of 200 segments"),
            "{n}"
        );
        let n = tcp_note(&st(1, None, 7, 0), 0, 0);
        assert!(
            n.contains("only 7 segments") && n.contains("needs 20"),
            "{n}"
        );
        let n = tcp_note(&st(0, None, 0, 0), 2, 1);
        assert!(
            n.starts_with("No established TCP connection")
                && n.contains("2 connection(s) were just switched on")
                && n.contains("1 connection(s) could not be read"),
            "{n}"
        );
        assert!(tcp_needs_admin().contains("Run as administrator"));
    }

    #[test]
    fn dns_notes_distinguish_silence_from_data_and_mention_the_cache() {
        let n = dns_note(&DnsStats {
            median_ms: None,
            samples: 0,
            cached: 0,
        });
        assert!(n.contains("no lookup that went to the network"), "{n}");
        let n = dns_note(&DnsStats {
            median_ms: Some(12.0),
            samples: 9,
            cached: 4,
        });
        assert!(
            n.contains("9 DNS lookup(s)")
                && n.contains("4 answer(s) came from the local DNS cache")
                && n.contains("all adapters"),
            "{n}"
        );
        assert!(
            dns_channel_off().contains("switched off")
                && dns_denied().contains("Event Log Readers")
        );
        assert!(
            matches!(dns_offer(), SetupOffer::Apply { detail, .. } if detail.contains("1 ms") && detail.contains("wevtutil"))
        );
    }
}
