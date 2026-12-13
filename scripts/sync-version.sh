#!/usr/bin/env bash
# Makes every file that carries the program version agree with it.
#   scripts/sync-version.sh 0.9.0   set the version, then bring the derived files in line
#   scripts/sync-version.sh         keep the version of Cargo.toml and repair what has drifted
#
# Touches (and prints each file it really changed):
#   Cargo.toml               [workspace.package] version - the one source
#   Cargo.lock               the own crates (cargo update --workspace; offline if possible)
#   packaging/arch/PKGBUILD  pkgver (pkgrel back to 1 on a new version) and depends (from packaging/runtime-libs.tsv)
# It does NOT touch docs/ARCHITECTURE.md / docs/CHANGELOG.md: the status heading and the changelog heading are written by hand
# (scripts/sanity.sh and the pre-push check insist on them).
set -euo pipefail
cd "$(dirname "$0")/.."

new=${1:-}   # an empty argument counts as none
if [[ -n $new && ! $new =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "usage: scripts/sync-version.sh [X.Y.Z]" >&2
  exit 2
fi
cur=$(scripts/version.sh)
[[ -n $cur ]] || { echo "ERROR: no version found in [workspace.package] of Cargo.toml" >&2; exit 1; }
ver=${new:-$cur}

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
changed() { echo "changed: $1"; }

# 1. Cargo.toml - rewritten through a temporary file so that the file mode stays what it is
if [[ $ver != "$cur" ]]; then
  awk -v v="$ver" '
    /^\[workspace\.package\]/ { p = 1; print; next }
    /^\[/                     { p = 0 }
    p && !done && /^version[[:space:]]*=/ { print "version = \"" v "\""; done = 1; next }
    { print }' Cargo.toml > "$tmp"
  cat "$tmp" > Cargo.toml
  changed Cargo.toml
fi

# 2. Cargo.lock
command -v cargo > /dev/null || { echo "ERROR: cargo not found - cannot bring Cargo.lock up to date" >&2; exit 1; }
cp Cargo.lock "$tmp"
cargo update --workspace --offline > /dev/null 2>&1 || cargo update --workspace > /dev/null
cmp -s Cargo.lock "$tmp" || changed Cargo.lock

# 3. Arch PKGBUILD
pkgbuild=packaging/arch/PKGBUILD
old_ver=$(sed -n 's/^pkgver=//p' "$pkgbuild")
if [[ $old_ver != "$ver" ]]; then
  sed "s/^pkgver=.*/pkgver=$ver/; s/^pkgrel=.*/pkgrel=1/" "$pkgbuild" > "$tmp"
  cat "$tmp" > "$pkgbuild"
  changed "$pkgbuild"
  pkgbuild_done=1
fi
deps=$(scripts/runtime-libs.sh arch)
old_deps=$(sed -n 's/^depends=(\(.*\))$/\1/p' "$pkgbuild")
if [[ $old_deps != "$deps" ]]; then
  sed "s/^depends=(.*)\$/depends=($deps)/" "$pkgbuild" > "$tmp"
  cat "$tmp" > "$pkgbuild"
  [[ -n ${pkgbuild_done:-} ]] || changed "$pkgbuild"
fi
[[ -z $(sed -n 's/^depends=(\(.*\))$/\1/p' "$pkgbuild" | grep -vxF "$deps" || true) ]] \
  || { echo "ERROR: could not rewrite the depends line of $pkgbuild (is it still one line 'depends=(...)'?)" >&2; exit 1; }

echo "version $ver: Cargo.toml, Cargo.lock and $pkgbuild agree"
