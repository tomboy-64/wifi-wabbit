//! The "Scan now!" request – the one active call of this backend.
//!
//! `NL80211_CMD_TRIGGER_SCAN` on the adapter (all channels, no SSID) needs `CAP_NET_ADMIN`. A
//! program that runs as an ordinary user does not have it, so then NetworkManager is asked to do
//! the same (`nmcli device wifi rescan`; it lets the logged-in user and rate-limits it by
//! itself). A scan that is running already counts as taken (`EBUSY`). Nothing is waited for: the
//! results come through the BSS list when the kernel has them.

use std::io;
use std::time::Duration;

use crate::exec::{self, ExecError};

const NMCLI_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the button waits after a request: NetworkManager refuses a rescan that comes soon
/// after its previous scan ("Scanning not allowed immediately following previous scan"; its
/// limit is 8 to 10 s, by version and state, and its own periodic scans start it over too). The
/// kernel itself has no limit – a scan that is running is `EBUSY` – but a scan takes a few
/// seconds, so the pause fits both.
pub const PAUSE: Duration = Duration::from_secs(10);

/// What the kernel's error to `TRIGGER_SCAN` means for the button.
#[derive(Debug, PartialEq, Eq)]
pub enum Trigger {
    /// A scan is running (`EBUSY`): the one that was asked for, or an earlier one. Its results
    /// come all the same.
    Taken,
    /// `CAP_NET_ADMIN` is missing.
    NeedsRights,
    Failed(String),
}

pub fn outcome(e: &io::Error) -> Trigger {
    match e.raw_os_error() {
        Some(libc::EBUSY) => Trigger::Taken,
        Some(libc::EPERM | libc::EACCES) => Trigger::NeedsRights,
        _ => Trigger::Failed(e.to_string()),
    }
}

pub fn nmcli_args(iface: &str) -> [&str; 5] {
    ["device", "wifi", "rescan", "ifname", iface]
}

/// `nmcli device wifi rescan ifname <iface>`; `Err` says why it did not start a scan.
pub fn rescan_with_nmcli(iface: &str) -> Result<(), String> {
    explain(exec::run("nmcli", &nmcli_args(iface), NMCLI_TIMEOUT))
}

fn explain(r: Result<String, ExecError>) -> Result<(), String> {
    match r {
        Ok(_) => Ok(()),
        Err(ExecError::NotInstalled) => Err("nmcli is not installed".into()),
        Err(ExecError::Timeout) => Err("nmcli did not answer".into()),
        // a rescan right after another one is refused by NetworkManager (exit status 1)
        Err(ExecError::Failed(why)) => Err(format!("nmcli: {why}")),
    }
}

/// The error when neither way started a scan.
pub fn refusal(why: &str) -> String {
    format!("a scan needs CAP_NET_ADMIN, and NetworkManager did not start one either ({why})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernels_answers_mean_taken_needs_rights_or_failed() {
        let os = io::Error::from_raw_os_error;
        assert_eq!(outcome(&os(libc::EBUSY)), Trigger::Taken);
        assert_eq!(outcome(&os(libc::EPERM)), Trigger::NeedsRights);
        assert_eq!(outcome(&os(libc::EACCES)), Trigger::NeedsRights);
        assert!(matches!(outcome(&os(libc::ENETDOWN)), Trigger::Failed(_)));
        assert!(matches!(
            outcome(&io::Error::new(io::ErrorKind::TimedOut, "slow")),
            Trigger::Failed(_)
        ));
    }

    #[test]
    fn networkmanager_is_asked_for_that_adapter_only() {
        assert_eq!(
            nmcli_args("wlan0"),
            ["device", "wifi", "rescan", "ifname", "wlan0"]
        );
    }

    #[test]
    fn what_nmcli_did_is_told_in_words() {
        assert_eq!(explain(Ok(String::new())), Ok(()));
        assert_eq!(
            explain(Err(ExecError::NotInstalled)),
            Err("nmcli is not installed".into())
        );
        assert_eq!(
            explain(Err(ExecError::Failed("exit status 1".into()))),
            Err("nmcli: exit status 1".into())
        );
        assert_eq!(
            explain(Err(ExecError::Timeout)),
            Err("nmcli did not answer".into())
        );
        let text = refusal("nmcli is not installed");
        assert!(text.contains("CAP_NET_ADMIN") && text.contains("nmcli is not installed"));
    }
}
