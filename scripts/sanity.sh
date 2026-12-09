#!/usr/bin/env bash
# Checks that need no compiler (CI job "sanity"; works locally as well):
#   scripts/sanity.sh          workspace version vs. both READMEs and member crates, stray key files
#   scripts/sanity.sh v0.7.0   additionally: the tag must match the workspace version
# On GitHub it also writes "version=<x.y.z>" to $GITHUB_OUTPUT for the later jobs.
set -euo pipefail
cd "$(dirname "$0")/.."

tag=${1:-}
fail=0
err() { printf 'ERROR: %s\n' "$*" >&2; fail=1; }

# first `version = "…"` inside [workspace.package]
version=$(awk '
  /^\[workspace\.package\]/ { p = 1; next }
  /^\[/                     { p = 0 }
  p && /^version[[:space:]]*=/ { gsub(/.*=[[:space:]]*"|".*/, ""); print; exit }' Cargo.toml)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { err "no x.y.z version in [workspace.package] of Cargo.toml (found: '${version}')"; exit 1; }

# every crate takes the workspace version
for f in crates/*/Cargo.toml apps/*/Cargo.toml; do
  grep -q '^version\.workspace[[:space:]]*=[[:space:]]*true' "$f" || err "$f: needs 'version.workspace = true'"
done

# both READMEs name the current version (status heading + changelog row)
starts_with() { awk -v p="$2" 'index($0, p) == 1 { f = 1 } END { exit !f }' "$1"; }
starts_with README.md    "## 0. Status (version $version)" || err "README.md: heading '## 0. Status (version $version)' is missing"
starts_with README-de.md "## 0. Status (Version $version)" || err "README-de.md: heading '## 0. Status (Version $version)' is missing"
for f in README.md README-de.md; do
  starts_with "$f" "| $version |" || err "$f: no changelog row for $version"
done

# tag build: v<version> must match
if [[ -n $tag && $tag != "v$version" ]]; then
  err "tag '$tag' does not match the workspace version $version (expected v$version)"
fi

# no keys / packages in the repository
if git rev-parse --git-dir >/dev/null 2>&1; then
  stray=$(git ls-files -- '*.jks' '*.keystore' '*.p12' '*.pfx' '*.apk' '*.aab' '.env')
  [[ -z $stray ]] || err "files that must not be checked in: $(echo "$stray" | tr '\n' ' ')"
fi

(( fail == 0 )) || exit 1
printf 'sanity: version %s, docs and crates consistent\n' "$version"
printf 'version=%s\n' "$version" >> "${GITHUB_OUTPUT:-/dev/null}"
