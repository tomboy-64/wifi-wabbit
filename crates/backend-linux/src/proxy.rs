//! Proxy configuration on Linux.
//!
//! Linux has no single system-wide proxy setting. What exists, and what is read:
//!
//! 1. **Environment variables** (`http_proxy`, `https_proxy`, `ftp_proxy`,
//!    `all_proxy`, either case) – of *this* process.
//! 2. **GNOME** (also Cinnamon, MATE, many GTK desktops) –
//!    `gsettings list-recursive org.gnome.system.proxy`: mode `none` / `manual` /
//!    `auto` (PAC URL, or WPAD auto-detection when the URL is empty).
//! 3. **KDE** – `[Proxy Settings]` in `~/.config/kioslaverc`: `ProxyType` 0 none,
//!    1 manual, 2 PAC script, 3 WPAD auto-detection, 4 environment variables.
//!
//! "None" is reported when all of these look empty. That is a statement about
//! these places only: a proxy configured inside a single application (e.g. the
//! browser's own settings) is not visible here, and the tooltip says so.
//! Credentials in proxy URLs are masked (`user:pw@` → `***@`).

use std::fs;
use std::path::PathBuf;

use crate::exec::{self, ExecError};

/// Result of the lookup: `proxy` follows the model's three-valued convention
/// (`Some(None)` = checked, none configured; `Some(Some(text))` = configured).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProxyInfo {
    pub proxy: Option<Option<String>>,
    /// Every place consulted and what it said – shown as a tooltip.
    pub note: String,
}

const ENV_NAMES: [&str; 4] = ["http_proxy", "https_proxy", "ftp_proxy", "all_proxy"];

// ───────────────────────── Pure parsers ─────────────────────────

pub use wifi_wabbit_core::text::mask_userinfo;

/// Environment proxies, `get` returns the value of a variable.
pub fn env_proxies(get: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let mut out = Vec::new();
    for name in ENV_NAMES {
        let value = get(name)
            .or_else(|| get(&name.to_uppercase()))
            .filter(|v| !v.trim().is_empty());
        if let Some(v) = value {
            out.push(format!("{name}={}", mask_userinfo(v.trim())));
        }
    }
    out
}

/// Output of `gsettings list-recursive org.gnome.system.proxy` →
/// `(mode, proxies configured by it)`.
pub fn parse_gsettings(text: &str) -> Option<(String, Vec<String>)> {
    let mut val = std::collections::HashMap::new();
    for line in text.lines() {
        let mut it = line.splitn(3, ' ');
        if let (Some(schema), Some(key), Some(v)) = (it.next(), it.next(), it.next()) {
            val.insert(
                (schema.to_string(), key.to_string()),
                v.trim().trim_matches('\'').to_string(),
            );
        }
    }
    let get = |schema: &str, key: &str| {
        val.get(&(schema.to_string(), key.to_string()))
            .map(String::as_str)
            .unwrap_or("")
    };
    let mode = val
        .get(&("org.gnome.system.proxy".to_string(), "mode".to_string()))?
        .clone();
    let mut found = Vec::new();
    match mode.as_str() {
        "manual" => {
            for (sub, scheme) in [
                ("http", "http"),
                ("https", "https"),
                ("ftp", "ftp"),
                ("socks", "socks"),
            ] {
                let schema = format!("org.gnome.system.proxy.{sub}");
                let host = get(&schema, "host");
                if !host.is_empty() {
                    found.push(format!("{scheme}://{host}:{}", get(&schema, "port")));
                }
            }
        }
        "auto" => {
            let url = get("org.gnome.system.proxy", "autoconfig-url");
            found.push(if url.is_empty() {
                "automatic detection (WPAD)".to_string()
            } else {
                format!("PAC script {}", mask_userinfo(url))
            });
        }
        _ => {}
    }
    Some((mode, found))
}

/// `[Proxy Settings]` of KDE's `kioslaverc` → `(ProxyType, proxies configured by it)`.
pub fn parse_kioslaverc(text: &str) -> Option<(u8, Vec<String>)> {
    let mut in_section = false;
    let mut kv = std::collections::HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line == "[Proxy Settings]";
        } else if in_section && let Some((k, v)) = line.split_once('=') {
            kv.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    let ty: u8 = kv.get("ProxyType")?.parse().ok()?;
    let mut found = Vec::new();
    match ty {
        1 => {
            for key in ["httpProxy", "httpsProxy", "ftpProxy", "socksProxy"] {
                if let Some(v) = kv.get(key).filter(|v| !v.is_empty()) {
                    found.push(mask_userinfo(v));
                }
            }
        }
        2 => {
            if let Some(v) = kv.get("Proxy Config Script").filter(|v| !v.is_empty()) {
                found.push(format!("PAC script {}", mask_userinfo(v)));
            }
        }
        3 => found.push("automatic detection (WPAD)".to_string()),
        _ => {} // 0 none, 4 environment (already covered above)
    }
    Some((ty, found))
}

fn kde_type_name(ty: u8) -> &'static str {
    match ty {
        0 => "none",
        1 => "manual",
        2 => "PAC script",
        3 => "automatic detection (WPAD)",
        4 => "environment variables",
        _ => "unknown type",
    }
}

// ───────────────────────── I/O ─────────────────────────

fn kioslaverc_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("kioslaverc"))
}

/// Looks at environment, GNOME and KDE settings (see module docs).
pub fn detect() -> ProxyInfo {
    let mut found: Vec<String> = Vec::new();
    let mut lines: Vec<String> = Vec::new();

    let env = env_proxies(&|n| std::env::var(n).ok());
    lines.push(if env.is_empty() {
        "environment variables: none set".to_string()
    } else {
        format!("environment variables: {}", env.join(", "))
    });
    found.extend(env);

    match exec::run(
        "gsettings",
        &["list-recursive", "org.gnome.system.proxy"],
        exec::DEFAULT_TIMEOUT,
    ) {
        Ok(text) => match parse_gsettings(&text) {
            Some((mode, f)) => {
                lines.push(format!("GNOME settings: mode '{mode}'"));
                found.extend(f);
            }
            None => lines.push("GNOME settings: unexpected output".to_string()),
        },
        Err(ExecError::NotInstalled) => {
            lines.push("GNOME settings: gsettings not installed".to_string())
        }
        Err(e) => lines.push(format!(
            "GNOME settings: {e} (schema org.gnome.system.proxy not installed?)"
        )),
    }

    match kioslaverc_path().and_then(|p| fs::read_to_string(p).ok()) {
        Some(text) => match parse_kioslaverc(&text) {
            Some((ty, f)) => {
                lines.push(format!(
                    "KDE settings: ProxyType {ty} ({})",
                    kde_type_name(ty)
                ));
                found.extend(f);
            }
            None => lines.push(
                "KDE settings: kioslaverc has no proxy type (nothing configured)".to_string(),
            ),
        },
        None => lines.push("KDE settings: no kioslaverc".to_string()),
    }

    let proxy = if found.is_empty() {
        None
    } else {
        Some(found.join("\n"))
    };
    ProxyInfo {
        proxy: Some(proxy),
        note: format!(
            "Checked:\n{}\nA proxy set inside a single application (e.g. the browser's own settings) is not visible here.",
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

    #[test]
    fn credentials_are_masked() {
        assert_eq!(
            mask_userinfo("http://alice:s3cret@proxy.example:3128"),
            "http://***@proxy.example:3128"
        );
        assert_eq!(
            mask_userinfo("http://proxy.example:3128"),
            "http://proxy.example:3128"
        );
        assert_eq!(mask_userinfo("proxy.example:3128"), "proxy.example:3128");
        // an '@' in the path is not userinfo
        assert_eq!(mask_userinfo("http://proxy/pac@v2"), "http://proxy/pac@v2");
        assert_eq!(
            mask_userinfo("socks5://u:p@h:1080/"),
            "socks5://***@h:1080/"
        );
    }

    #[test]
    fn environment() {
        let get = |n: &str| match n {
            "http_proxy" => Some("http://u:pw@gw.example:8080".to_string()),
            "HTTPS_PROXY" => Some("http://gw.example:8080".to_string()),
            "ftp_proxy" => Some("  ".to_string()), // blank = not set
            _ => None,
        };
        assert_eq!(
            env_proxies(&get),
            vec![
                "http_proxy=http://***@gw.example:8080",
                "https_proxy=http://gw.example:8080"
            ]
        );
        assert!(env_proxies(&|_| None).is_empty());
    }

    const GS_NONE: &str = "org.gnome.system.proxy autoconfig-url ''\n\
org.gnome.system.proxy ignore-hosts ['localhost', '127.0.0.0/8', '::1']\n\
org.gnome.system.proxy mode 'none'\n\
org.gnome.system.proxy use-same-proxy true\n\
org.gnome.system.proxy.http host ''\n\
org.gnome.system.proxy.http port 8080\n";

    #[test]
    fn gnome_modes() {
        assert_eq!(parse_gsettings(GS_NONE), Some(("none".into(), vec![])));

        let manual = GS_NONE
            .replace("mode 'none'", "mode 'manual'")
            .replace("http host ''", "http host 'proxy.corp'");
        assert_eq!(
            parse_gsettings(&manual),
            Some(("manual".into(), vec!["http://proxy.corp:8080".into()]))
        );

        // manual without any host configures nothing
        let empty = GS_NONE.replace("mode 'none'", "mode 'manual'");
        assert_eq!(parse_gsettings(&empty), Some(("manual".into(), vec![])));

        let pac = GS_NONE.replace("mode 'none'", "mode 'auto'").replace(
            "autoconfig-url ''",
            "autoconfig-url 'http://wpad.corp/wpad.dat'",
        );
        assert_eq!(
            parse_gsettings(&pac).unwrap().1,
            vec!["PAC script http://wpad.corp/wpad.dat"]
        );

        // auto + empty URL = WPAD auto-detection
        let wpad = GS_NONE.replace("mode 'none'", "mode 'auto'");
        assert_eq!(
            parse_gsettings(&wpad).unwrap().1,
            vec!["automatic detection (WPAD)"]
        );

        assert_eq!(parse_gsettings("garbage"), None);
    }

    #[test]
    fn kde_types() {
        let ini = |body: &str| {
            format!("[General]\nfoo=bar\n\n[Proxy Settings]\n{body}\n\n[Other]\nProxyType=1\n")
        };
        assert_eq!(parse_kioslaverc(&ini("ProxyType=0")), Some((0, vec![])));
        assert_eq!(
            parse_kioslaverc(&ini(
                "ProxyType=1\nhttpProxy=http://p.corp:3128\nhttpsProxy=\nsocksProxy=socks://u:pw@s:1080"
            )),
            Some((
                1,
                vec!["http://p.corp:3128".into(), "socks://***@s:1080".into()]
            ))
        );
        assert_eq!(
            parse_kioslaverc(&ini(
                "ProxyType=2\nProxy Config Script=http://wpad.corp/wpad.dat"
            )),
            Some((2, vec!["PAC script http://wpad.corp/wpad.dat".into()]))
        );
        assert_eq!(
            parse_kioslaverc(&ini("ProxyType=3")),
            Some((3, vec!["automatic detection (WPAD)".into()]))
        );
        assert_eq!(parse_kioslaverc(&ini("ProxyType=4")), Some((4, vec![])));
        // the ProxyType of another section must not leak in
        assert_eq!(parse_kioslaverc("[Other]\nProxyType=1\n"), None);
        assert_eq!(parse_kioslaverc(""), None);
    }

    #[test]
    fn detect_always_answers_and_explains() {
        let i = detect();
        assert!(i.proxy.is_some(), "environment is always readable");
        assert!(
            i.note.contains("environment variables")
                && i.note.contains("GNOME")
                && i.note.contains("KDE"),
            "{}",
            i.note
        );
    }
}
