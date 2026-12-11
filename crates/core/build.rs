//! Puts the build's identity into the program: the version with the short commit it was built
//! from, `0.8.15+a1b2c3d` (`WABBIT_VERSION_ID`, see `wifi_wabbit_core::VERSION_ID`). The commit
//! comes from `WABBIT_COMMIT` (a build outside a checkout, e.g. from a source archive), else
//! `GITHUB_SHA` (CI), else `git rev-parse HEAD`. Seven hex digits; without any of them the
//! version stands alone. Nothing here can fail a build.

use std::path::Path;
use std::process::Command;

fn main() {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let commit = from_env("WABBIT_COMMIT")
        .or_else(|| from_env("GITHUB_SHA"))
        .or_else(|| git(&["rev-parse", "HEAD"]).and_then(|h| short(&h)));
    let id = match commit {
        Some(c) => format!("{version}+{c}"),
        None => version,
    };
    println!("cargo:rustc-env=WABBIT_VERSION_ID={id}");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=WABBIT_COMMIT");
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    // a new commit moves HEAD or the branch it names; only files that exist are listed (a missing
    // one would make cargo rerun this script, and rebuild the crate, every time)
    let mut watched = vec!["HEAD".to_string(), "packed-refs".to_string()];
    if let Some(r) = git(&["symbolic-ref", "-q", "HEAD"]) {
        watched.push(r);
    }
    for w in watched {
        if let Some(p) = git(&["rev-parse", "--git-path", &w])
            && Path::new(&p).exists()
        {
            println!("cargo:rerun-if-changed={p}");
        }
    }
}

/// The first seven hex digits of a commit id, lower case; anything else is no commit id.
fn short(s: &str) -> Option<String> {
    let s = s.trim();
    (s.len() >= 7 && s.is_char_boundary(7) && s.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| s[..7].to_ascii_lowercase())
}

fn from_env(name: &str) -> Option<String> {
    std::env::var(name).ok().and_then(|v| short(&v))
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}
