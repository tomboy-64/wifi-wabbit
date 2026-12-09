//! Proxy configuration on Windows, from the two places that are readable without asking the
//! network anything:
//!
//! 1. the **current user's** settings (Internet Options / Settings ▸ Proxy):
//!    `WinHttpGetIEProxyConfigForCurrentUser` → manual proxy list, PAC script URL, "detect
//!    settings automatically";
//! 2. the **machine-wide WinHTTP** proxy (`netsh winhttp show proxy`):
//!    `WinHttpGetDefaultProxyConfiguration`.
//!
//! What is *not* visible: the PAC script that automatic detection would find (that needs an
//! active DHCP/DNS lookup), and anything an application configures for itself.

use wifi_wabbit_core::text::mask_userinfo;

/// Like the Linux backend: `proxy` follows the model's three-valued convention.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProxyInfo {
    pub proxy: Option<Option<String>>,
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IeConfig {
    pub auto_detect: bool,
    pub pac_url: Option<String>,
    pub proxy: Option<String>,
    pub bypass: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WinHttpDefault {
    pub proxy: Option<String>,
    pub bypass: Option<String>,
}

fn nonempty(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|t| !t.is_empty())
}

/// `http=a:80;https=b:80` or `a:80` → same, with credentials masked in every entry.
pub fn mask_list(list: &str) -> String {
    list.split([';', ' '])
        .filter(|e| !e.is_empty())
        .map(|e| match e.split_once('=') {
            Some((scheme, url)) => format!("{scheme}={}", mask_userinfo(url)),
            None => mask_userinfo(e),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn summarize(
    ie: Result<IeConfig, String>,
    winhttp: Result<WinHttpDefault, String>,
) -> ProxyInfo {
    let mut found: Vec<String> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut complete = true;

    match &ie {
        Ok(c) => {
            if let Some(p) = nonempty(&c.proxy) {
                found.push(format!("manual proxy: {}", mask_list(p)));
            }
            if let Some(u) = nonempty(&c.pac_url) {
                found.push(format!("PAC script: {}", mask_userinfo(u)));
            }
            if c.auto_detect {
                found.push("automatic proxy detection (WPAD): on".into());
            }
            let mut what = vec![
                format!(
                    "manual proxy {}",
                    if nonempty(&c.proxy).is_some() {
                        "set"
                    } else {
                        "not set"
                    }
                ),
                format!(
                    "PAC script {}",
                    if nonempty(&c.pac_url).is_some() {
                        "set"
                    } else {
                        "not set"
                    }
                ),
                format!(
                    "automatic detection {}",
                    if c.auto_detect { "on" } else { "off" }
                ),
            ];
            if let Some(b) = nonempty(&c.bypass) {
                what.push(format!("bypass list: {b}"));
            }
            lines.push(format!(
                "user settings (Internet Options): {}",
                what.join(", ")
            ));
        }
        Err(e) => {
            complete = false;
            lines.push(format!(
                "user settings (Internet Options): could not be read ({e})"
            ));
        }
    }
    match &winhttp {
        Ok(w) => match nonempty(&w.proxy) {
            Some(p) => {
                found.push(format!("WinHTTP (system-wide): {}", mask_list(p)));
                lines.push(format!("system-wide WinHTTP proxy: {}", mask_list(p)));
            }
            None => lines.push("system-wide WinHTTP proxy: direct access".into()),
        },
        Err(e) => {
            complete = false;
            lines.push(format!(
                "system-wide WinHTTP proxy: could not be read ({e})"
            ));
        }
    }

    let proxy = match (found.is_empty(), complete) {
        (false, _) => Some(Some(found.join("\n"))),
        (true, true) => Some(None),
        (true, false) => None, // nothing found, but not everything could be checked: unknown, not "none"
    };
    ProxyInfo {
        proxy,
        note: format!(
            "Checked:\n{}\nNot visible: the script that automatic detection would find (needs an active DHCP/DNS lookup) and proxies \
             that an application configures for itself.",
            lines
                .iter()
                .map(|l| format!("• {l}"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ie(proxy: Option<&str>, pac: Option<&str>, auto: bool) -> IeConfig {
        IeConfig {
            auto_detect: auto,
            pac_url: pac.map(Into::into),
            proxy: proxy.map(Into::into),
            bypass: None,
        }
    }

    #[test]
    fn nothing_configured_is_none_not_unknown() {
        let r = summarize(Ok(ie(None, None, false)), Ok(WinHttpDefault::default()));
        assert_eq!(r.proxy, Some(None));
        assert!(
            r.note.contains("automatic detection off") && r.note.contains("direct access"),
            "{}",
            r.note
        );
        // empty strings count as not set
        let r = summarize(
            Ok(ie(Some("  "), Some(""), false)),
            Ok(WinHttpDefault {
                proxy: Some(String::new()),
                bypass: None,
            }),
        );
        assert_eq!(r.proxy, Some(None));
    }

    #[test]
    fn everything_that_is_configured_is_listed_and_credentials_are_masked() {
        let r = summarize(
            Ok(ie(
                Some("http=alice:pw@px.example:8080;https=px.example:8443"),
                Some("http://pac.example/proxy.pac"),
                true,
            )),
            Ok(WinHttpDefault {
                proxy: Some("sys.example:3128".into()),
                bypass: None,
            }),
        );
        let p = r.proxy.unwrap().unwrap();
        assert!(
            p.contains("manual proxy: http=***@px.example:8080; https=px.example:8443"),
            "{p}"
        );
        assert!(
            p.contains("PAC script: http://pac.example/proxy.pac"),
            "{p}"
        );
        assert!(p.contains("automatic proxy detection (WPAD): on"), "{p}");
        assert!(p.contains("WinHTTP (system-wide): sys.example:3128"), "{p}");
        assert!(!p.contains("alice") && !r.note.contains("alice") && !r.note.contains("pw@"));
    }

    #[test]
    fn a_failed_lookup_is_never_reported_as_no_proxy() {
        // one place failed, the other is empty: unknown
        let r = summarize(Err("error 5".into()), Ok(WinHttpDefault::default()));
        assert_eq!(r.proxy, None);
        assert!(r.note.contains("could not be read (error 5)"));
        // one place failed, the other found something: that is still true
        let r = summarize(
            Err("error 5".into()),
            Ok(WinHttpDefault {
                proxy: Some("p:1".into()),
                bypass: None,
            }),
        );
        assert_eq!(r.proxy, Some(Some("WinHTTP (system-wide): p:1".into())));
        // both failed
        assert_eq!(summarize(Err("a".into()), Err("b".into())).proxy, None);
    }

    #[test]
    fn bypass_list_is_context_only() {
        let c = IeConfig {
            bypass: Some("*.corp;<local>".into()),
            ..ie(None, None, false)
        };
        let r = summarize(Ok(c), Ok(WinHttpDefault::default()));
        assert_eq!(r.proxy, Some(None));
        assert!(r.note.contains("bypass list: *.corp;<local>"));
    }
}
