//! How a build names itself. `build.rs` includes this file (it computes the names at compile
//! time); the tests run here, in the library.
//!
//! * **id** – version, pre-release label and short commit: `0.9.0`, `0.9.0+a1b2c3d`,
//!   `0.9.0-rc1+a1b2c3d`. It is the first line of the log and the `version` of the CSV table
//!   `sessions` (`wifi_wabbit_core::VERSION_ID`).
//! * **title** – what the window title bar of the desktop program shows
//!   (`wifi_wabbit_core::VERSION_TITLE`): the id, except for a final release – the build that CI
//!   makes for a tag `vX.Y.Z` – which is its bare version.
//!
//! CI names the release it builds in `WABBIT_RELEASE` (`0.9.0` or `0.9.0-rc1`, the tag without
//! the `v`); a build without it – `cargo run`, `makepkg` from source – is never a final release.

/// The two names of a build.
#[derive(Debug, PartialEq, Eq)]
pub struct BuildNames {
    pub id: String,
    pub title: String,
}

/// `version` is the one of `Cargo.toml`, `release` the release CI builds (if any), `commit` the
/// seven hex digits of the commit (if known). A release of another version is not ours: it is
/// ignored, and the build counts as one from source.
pub fn names(version: &str, release: Option<&str>, commit: Option<&str>) -> BuildNames {
    let label = release
        .and_then(|r| r.strip_prefix(version))
        .and_then(|rest| rest.strip_prefix('-'))
        .filter(|l| !l.is_empty());
    let named = match label {
        Some(l) => format!("{version}-{l}"),
        None => version.to_string(),
    };
    let id = match commit {
        Some(c) => format!("{named}+{c}"),
        None => named,
    };
    let title = if release == Some(version) {
        version.to_string()
    } else {
        id.clone()
    };
    BuildNames { id, title }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(release: Option<&str>, commit: Option<&str>) -> (String, String) {
        let b = names("0.9.0", release, commit);
        (b.id, b.title)
    }

    #[test]
    fn a_final_release_is_its_bare_version_in_the_title_but_has_the_commit_in_its_id() {
        assert_eq!(
            n(Some("0.9.0"), Some("a1b2c3d")),
            ("0.9.0+a1b2c3d".into(), "0.9.0".into())
        );
        assert_eq!(n(Some("0.9.0"), None), ("0.9.0".into(), "0.9.0".into()));
    }

    #[test]
    fn a_pre_release_shows_its_label_and_its_commit_in_both() {
        for label in ["pre1", "rc2"] {
            let release = format!("0.9.0-{label}");
            let want = format!("0.9.0-{label}+a1b2c3d");
            assert_eq!(n(Some(&release), Some("a1b2c3d")), (want.clone(), want));
        }
        assert_eq!(
            n(Some("0.9.0-rc1"), None),
            ("0.9.0-rc1".into(), "0.9.0-rc1".into())
        );
    }

    #[test]
    fn a_build_from_source_is_never_final() {
        assert_eq!(
            n(None, Some("a1b2c3d")),
            ("0.9.0+a1b2c3d".into(), "0.9.0+a1b2c3d".into())
        );
        // no git, no release: the bare version, as it always was
        assert_eq!(n(None, None), ("0.9.0".into(), "0.9.0".into()));
    }

    #[test]
    fn a_release_of_another_version_is_ignored() {
        for other in ["0.8.15", "0.9.1-rc1", "0.9.00", "", "-rc1", "0.9.0-"] {
            assert_eq!(
                n(Some(other), Some("a1b2c3d")),
                ("0.9.0+a1b2c3d".into(), "0.9.0+a1b2c3d".into()),
                "{other:?}"
            );
        }
    }
}
