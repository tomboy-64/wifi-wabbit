//! Tooltip texts that say what a performance value is based on, or why it is missing.
//! Pure, so the wording is tested.

use wifi_wabbit_core::tcp_helper::TcpHelperStatus;

use crate::tcpstats::{self, TcpStats};

pub fn tcp_needs_admin() -> String {
    "Windows lets only administrators read the round-trip time and retransmits of TCP connections. \
     Use \"Enable TCP statistics\" below the counters (a helper with administrator rights does the \
     measuring), or start wifi-wabbit with \"Run as administrator\". Nothing is sent either way."
        .into()
}

/// Why there are no TCP values while the program is not an administrator, by what the helper is
/// doing.
pub fn tcp_without_helper(status: &TcpHelperStatus) -> String {
    match status {
        TcpHelperStatus::Starting => {
            "Waiting for Windows' prompt: answer it to switch TCP statistics on.".into()
        }
        TcpHelperStatus::Active => {
            "The administrator helper is running; its first reading for this adapter follows in a \
             moment."
                .into()
        }
        TcpHelperStatus::Declined => format!(
            "Windows' prompt was answered with No. {}",
            tcp_needs_admin()
        ),
        TcpHelperStatus::Failed(why) => {
            format!(
                "The administrator helper stopped ({why}). {}",
                tcp_needs_admin()
            )
        }
        TcpHelperStatus::Idle | TcpHelperStatus::NotNeeded => tcp_needs_admin(),
    }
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
        assert!(tcp_needs_admin().contains("Enable TCP statistics"));
    }
    #[test]
    fn without_administrator_rights_the_note_follows_what_the_helper_is_doing() {
        let n = |s: TcpHelperStatus| tcp_without_helper(&s);
        assert!(n(TcpHelperStatus::Idle).contains("Enable TCP statistics"));
        assert!(n(TcpHelperStatus::Starting).contains("Waiting for Windows' prompt"));
        assert!(n(TcpHelperStatus::Active).contains("first reading"));
        let declined = n(TcpHelperStatus::Declined);
        assert!(
            declined.contains("answered with No") && declined.contains("Enable TCP statistics")
        );
        let failed = n(TcpHelperStatus::Failed("boom".into()));
        assert!(failed.contains("(boom)") && failed.contains("Run as administrator"));
    }
}
