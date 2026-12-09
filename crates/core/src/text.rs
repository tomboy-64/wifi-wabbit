//! Small text helpers shared by the backends.

/// `scheme://user:secret@host:port` → `scheme://***@host:port`. Credentials must never reach the
/// log or the CSV files.
pub fn mask_userinfo(url: &str) -> String {
    let (scheme, rest) = match url.split_once("://") {
        Some((s, r)) => (format!("{s}://"), r),
        None => (String::new(), url),
    };
    let auth_end = rest.find('/').unwrap_or(rest.len());
    match rest[..auth_end].rfind('@') {
        Some(at) => format!("{scheme}***@{}", &rest[at + 1..]),
        None => url.to_string(),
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
}
