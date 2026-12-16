//! Texts that say what a value is based on, or why it is missing. Pure, so the wording is tested.

pub const MAC_HIDDEN: &str = "hidden by Android (apps cannot read the adapter's MAC address)";

/// Shown as the reason for "not measurable" on the TCP values.
pub const NO_TCP: &str = "Android gives apps no public access to TCP statistics";

/// Why SSID and BSSID are hidden. `granted` = precise location permission, `location_on` =
/// the system location switch.
pub fn hidden(granted: bool, location_on: bool) -> String {
    match (granted, location_on) {
        (false, _) => "Android hides the Wi-Fi name and BSSID until the app may use your precise location. \
                       Allow \"Precise\" location for wifi-wabbit in the system settings (the app never reads your position)."
            .into(),
        (true, false) => "Android hides the Wi-Fi name and BSSID while the system location switch is off. \
                          Turn on Location in the quick settings (the app never reads your position)."
            .into(),
        (true, true) => "Android hides the Wi-Fi name and BSSID from this app although location is allowed and on \
                         (some versions need precise rather than approximate location)."
            .into(),
    }
}

/// `startScan()` answered `false` (the "Scan now!" button): Android limits the scans an app may
/// start and does not say which of its reasons applies.
pub fn scan_refused() -> &'static str {
    "Android did not start the scan: it allows an app 4 scans in 2 minutes (the limit can be \
     switched off under Developer options, Wi-Fi scan throttling), and none while Wi-Fi is off"
}

pub fn permission_denied() -> &'static str {
    "location permission is missing"
}

pub fn proxy(set: bool) -> String {
    let base = "Read from the proxy setting of the Wi-Fi network (LinkProperties.getHttpProxy). \
                Settings inside a browser or another app are not visible.";
    if set {
        base.into()
    } else {
        format!("{base} None is set on this network.")
    }
}

pub fn proxy_unreadable() -> &'static str {
    "The network's link properties could not be read, so whether a proxy is set is unknown."
}

pub fn dhcp(server_known: bool, lease_secs: Option<i32>) -> String {
    let mut s = String::from(
        "Android does not tell apps when a lease was obtained or when it expires, and it does not say whether the address is static. ",
    );
    if server_known {
        s.push_str("The DHCP server comes from the link properties / DhcpInfo, so the address was handed out by DHCP.");
    } else {
        s.push_str("No DHCP server was reported, so DHCP is neither confirmed nor ruled out.");
    }
    if let Some(l) = lease_secs {
        s.push_str(&format!(" Lease length reported: {l} s."));
    }
    s
}

pub fn wpad() -> &'static str {
    "Android does not give apps DHCP option 252 or the result of WPAD discovery. A PAC file the system uses appears under Proxy."
}

pub fn scan() -> &'static str {
    "The list is what Android has already scanned; wifi-wabbit starts one only when you press \"Scan now!\". Android scans every few minutes \
     (rarely with the screen off), so read the age of each entry."
}

pub fn traffic() -> &'static str {
    "Android does not expose per-interface counters. The byte counts are all non-cellular traffic of the device \
     (total minus mobile), which on Wi-Fi is the Wi-Fi traffic unless Ethernet or a tether is in use."
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_scan_names_the_limit_and_the_way_around_it() {
        let t = scan_refused();
        assert!(t.contains("4 scans in 2 minutes"));
        assert!(t.contains("Developer options"));
    }

    #[test]
    fn the_hidden_reason_names_what_to_do() {
        assert!(hidden(false, true).contains("Precise"));
        assert!(hidden(true, false).contains("Location"));
        assert!(hidden(true, true).contains("precise"));
        assert_ne!(hidden(false, false), hidden(true, false));
    }

    #[test]
    fn dhcp_note_is_careful_about_what_is_known() {
        assert!(dhcp(true, Some(86400)).contains("86400"));
        assert!(dhcp(false, None).contains("neither confirmed nor ruled out"));
        assert!(!dhcp(true, None).contains("Lease length"));
    }

    #[test]
    fn proxy_note_mentions_none_only_when_readable_and_unset() {
        assert!(proxy(false).contains("None is set"));
        assert!(!proxy(true).contains("None is set"));
    }
}
