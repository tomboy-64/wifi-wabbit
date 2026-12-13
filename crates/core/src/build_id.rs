//! How a build names itself. `build.rs` includes this file (it computes the name at compile time);
//! the tests run here, in the library.
//!
//! The name is the version, the pre-release label and the short commit: `0.9.0+a1b2c3d`,
//! `0.9.0-rc1+a1b2c3d`. It is the same everywhere the program shows it – the title bar of the
//! desktop window, the version label of the header (not on a phone, see `ui::app`), the first line
//! of the log and the `version` of the CSV table `sessions` (`wifi_wabbit_core::VERSION_ID`). A
//! **final release** – the build CI makes for a tag `vX.Y.Z` – is its bare version, `0.9.0`.
//!
//! CI names the release it builds in `WABBIT_RELEASE` (`0.9.0` or `0.9.0-rc1`, the tag without
//! the `v`); a build without it – `cargo run`, `makepkg` from source – is never a final release.

/// `version` is the one of `Cargo.toml`, `release` the release CI builds (if any), `commit` the
/// seven hex digits of the commit (if known). A release of another version is not ours: it is
/// ignored, and the build counts as one from source.
pub fn name(version: &str, release: Option<&str>, commit: Option<&str>) -> String {
    if release == Some(version) {
        return version.to_string();
    }
    let label = release
        .and_then(|r| r.strip_prefix(version))
        .and_then(|rest| rest.strip_prefix('-'))
        .filter(|l| !l.is_empty());
    let named = match label {
        Some(l) => format!("{version}-{l}"),
        None => version.to_string(),
    };
    match commit {
        Some(c) => format!("{named}+{c}"),
        None => named,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(release: Option<&str>, commit: Option<&str>) -> String {
        name("0.9.0", release, commit)
    }

    #[test]
    fn a_final_release_is_its_bare_version_whatever_commit_it_was_built_from() {
        assert_eq!(n(Some("0.9.0"), Some("a1b2c3d")), "0.9.0");
        assert_eq!(n(Some("0.9.0"), None), "0.9.0");
    }

    #[test]
    fn a_pre_release_shows_its_label_and_its_commit() {
        for label in ["pre1", "rc2"] {
            let release = format!("0.9.0-{label}");
            assert_eq!(
                n(Some(&release), Some("a1b2c3d")),
                format!("0.9.0-{label}+a1b2c3d")
            );
        }
        assert_eq!(n(Some("0.9.0-rc1"), None), "0.9.0-rc1");
    }

    #[test]
    fn a_build_from_source_is_never_final() {
        assert_eq!(n(None, Some("a1b2c3d")), "0.9.0+a1b2c3d");
        // no git, no release: the bare version
        assert_eq!(n(None, None), "0.9.0");
    }

    #[test]
    fn a_release_of_another_version_is_ignored() {
        for other in ["0.8.15", "0.9.1-rc1", "0.9.00", "", "-rc1", "0.9.0-"] {
            assert_eq!(
                n(Some(other), Some("a1b2c3d")),
                "0.9.0+a1b2c3d",
                "{other:?}"
            );
        }
    }
}
