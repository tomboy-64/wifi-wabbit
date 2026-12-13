#!/usr/bin/env bash
# Checks that need no compiler (CI job "sanity", when a release tag is pushed; works locally as well):
#   scripts/sanity.sh          version consistency, release-tag order, script hygiene, stray key files,
#                              consistency of the Linux packaging files, format of the Android metadata, icon files,
#                              the `unsafe` fence (only listed files may contain unsafe code)
#   scripts/sanity.sh v0.7.0   the same for a tag build: the tag must also equal the workspace version; a pre-release
#                              tag, v0.7.0-pre1 or v0.7.0-rc1, belongs to that version (rules: scripts/release-tag.sh)
# On GitHub it also writes "version=<x.y.z>", "release=<x.y.z[-rcN]>" (the tag without its v) and
# "prerelease=<true|false>" to $GITHUB_OUTPUT for the later jobs.
#
# Where the version lives (single source: [workspace.package] in Cargo.toml):
#   - every crate inherits it                      checked here
#   - Cargo.lock (own crates)                      CI step "cargo update --workspace --locked"
#   - docs/ARCHITECTURE.md + docs/CHANGELOG.md headings  checked here
#   - Android versionName/versionCode              derived by cargo-apk2 (checked on the APK itself in CI)
#   - Windows installer                            receives it from the build (/DVERSION), no second copy
#   - .deb                                         receives it from the build, no second copy
#   - Arch PKGBUILD (pkgver)                       checked here (Arch wants a literal value)
#
# Where the licence lives: LICENSE (the text and the holder), `license` in [workspace.package] of Cargo.toml (the
# SPDX name, which every crate inherits), `license=` in the PKGBUILD and `License:` in packaging/debian/copyright
# must all name the same one (checked here).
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

# the docs name the current version: status heading in docs/ARCHITECTURE.md, heading in docs/CHANGELOG.md
starts_with() { awk -v p="$2" 'index($0, p) == 1 { f = 1 } END { exit !f }' "$1"; }
starts_with docs/ARCHITECTURE.md "## 0. Status (version $version)" || err "docs/ARCHITECTURE.md: heading '## 0. Status (version $version)' is missing"
grep -qxF "## $version" docs/CHANGELOG.md                        || err "docs/CHANGELOG.md: heading '## $version' is missing"

# tag build: v<version>, v<version>-preN or v<version>-rcN
release=$version prerelease=false
if [[ -n $tag ]]; then
  if info=$(scripts/release-tag.sh "$tag" 2>&1); then
    release=$(sed -n 's/^release=//p' <<< "$info") prerelease=$(sed -n 's/^prerelease=//p' <<< "$info")
    existing=""
    if git rev-parse --git-dir >/dev/null 2>&1; then existing=$(git tag -l 'v*'); fi
    msg=$(printf '%s\n' "$existing" | scripts/release-tag.sh --check "$tag" "$version" 2>&1) || err "${msg//ERROR: /}"
  else
    err "${info#ERROR: }"
  fi
fi

# cargo-apk2 packs the version into the Android versionCode as major<<16 | minor<<8 | patch
IFS=. read -r v_major v_minor v_patch <<< "$version"
for part in "$v_major" "$v_minor" "$v_patch"; do
  (( part <= 254 )) || err "version $version: major, minor and patch must be at most 254 (Android versionCode)"
done

# versions never go backwards: the workspace version may not be lower than the newest release tag
# (on a tag build the tag being built is left out, and then the version must be higher than all others)
if git rev-parse --git-dir >/dev/null 2>&1; then
  latest=""
  while IFS= read -r t; do
    [[ $t =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || continue
    [[ $t == "$tag" ]] && continue
    latest=$t   # ascending order: the last one is the newest
  done < <(git tag -l 'v*' | sort -V)
  if [[ -n $latest && ${latest#v} != "$version" ]]; then
    lowest=$(printf '%s\n' "${latest#v}" "$version" | sort -V | head -n 1)
    if [[ $lowest == "$version" ]]; then
      err "workspace version $version is lower than the existing release tag $latest"
    fi
  fi
fi

# Linux packages: PKGBUILD version, the dependency table, and the files the packages install
pkgver=$(sed -n 's/^pkgver=//p' packaging/arch/PKGBUILD)
[[ $pkgver == "$version" ]] || err "packaging/arch/PKGBUILD: pkgver is '$pkgver', the program version is $version"
if table_msg=$(scripts/runtime-libs.sh check-table 2>&1); then
  table_deps=$(scripts/runtime-libs.sh arch | tr ' ' '\n' | sort)
  pkgbuild_deps=$(bash -c 'source packaging/arch/PKGBUILD; printf "%s\n" "${depends[@]}"' | sort)
  [[ $table_deps == "$pkgbuild_deps" ]] \
    || err "packaging/arch/PKGBUILD: depends ($(echo "$pkgbuild_deps" | tr '\n' ' ')) differ from the Arch column of packaging/runtime-libs.tsv ($(echo "$table_deps" | tr '\n' ' '))"
else
  err "${table_msg#ERROR: }"
fi
# the licence: one name in Cargo.toml, the PKGBUILD and the Debian copyright file, and the text itself in LICENSE
license=$(awk '
  /^\[workspace\.package\]/ { p = 1; next }
  /^\[/                     { p = 0 }
  p && /^license[[:space:]]*=/ { gsub(/.*=[[:space:]]*"|".*/, ""); print; exit }' Cargo.toml)
[[ -n $license ]] || err "Cargo.toml: no license in [workspace.package]"
pkg_license=$(bash -c 'source packaging/arch/PKGBUILD; printf "%s" "${license[*]}"')
[[ $pkg_license == "$license" ]] || err "packaging/arch/PKGBUILD: license is '$pkg_license', Cargo.toml says '$license'"
deb_license=$(sed -n '1,/^$/!{/^License: /{s/^License: //p;q}}' packaging/debian/copyright)
[[ ${deb_license,,} == "${license,,}" ]] || err "packaging/debian/copyright: License is '$deb_license', Cargo.toml says '$license' (Debian writes BSD-2-clause, Cargo BSD-2-Clause: case is ignored)"
[[ -s LICENSE ]] || err "LICENSE is missing or empty"
grep -q 'Copyright (c) .* [A-Za-z]' LICENSE 2> /dev/null || err "LICENSE: no copyright line with a holder"
[[ -s docs/THIRD-PARTY-LICENSES.md ]] || err "docs/THIRD-PARTY-LICENSES.md is missing (python3 scripts/third-party-licenses.py writes it)"
# year and holder of the LICENSE line (2026 Markus Bossert) are named in the installer and the Debian file as well
holder=$(sed -n 's/^Copyright (c) //p' LICENSE | head -n 1)
for f in installer/wifi-wabbit.nsi packaging/debian/copyright; do
  grep -qF "$holder" "$f" || err "$f: does not name '$holder' (the copyright line of LICENSE)"
done
icon=$(sed -n 's/^Icon=//p' packaging/linux/wifi-wabbit.desktop)
[[ -f assets/icon/generated/linux/hicolor/scalable/apps/$icon.svg ]] \
  || err "packaging/linux/wifi-wabbit.desktop: Icon=$icon, but assets/icon/generated/linux/hicolor/scalable/apps/$icon.svg does not exist"
[[ -f assets/icon/generated/linux/hicolor/256x256/apps/$icon.png ]] \
  || err "packaging/linux/wifi-wabbit.desktop: Icon=$icon, but assets/icon/generated/linux/hicolor/256x256/apps/$icon.png does not exist"
exec_cmd=$(sed -n 's/^Exec=\([^ ]*\).*/\1/p' packaging/linux/wifi-wabbit.desktop)
[[ $exec_cmd == wifi-wabbit ]] || err "packaging/linux/wifi-wabbit.desktop: Exec must start with wifi-wabbit (found '$exec_cmd')"

# Android: cargo-apk2 reads `[package.metadata.android]` as a plain table and the activity as an array table
# (there is no default activity). Any other form makes `cargo apk2 build` abort while reading the file,
# or builds an app that has nothing to launch.
android=apps/android/Cargo.toml
grep -q '^\[package\.metadata\.android\]' "$android" \
  || err "$android: [package.metadata.android] must be a plain table"
if grep -q '^\[\[package\.metadata\.android\]\]' "$android"; then
  err "$android: [[package.metadata.android]] is an array - cargo-apk2 cannot read that, use [package.metadata.android]"
fi
grep -q '^\[\[package\.metadata\.android\.application\.activity\]\]' "$android" \
  || err "$android: the activity must be an array table, [[package.metadata.android.application.activity]] (cargo-apk2 has no default activity)"
if ! { grep -q '^package = "wifiwabbit\.app"$' "$android" && grep -q '^label = "wifi-wabbit"$' "$android"; }; then
  err "$android: needs the lines  package = \"wifiwabbit.app\"  and  label = \"wifi-wabbit\"  (scripts/build-apk.sh renames them for a pre-release)"
fi
grep -q 'android\.intent\.category\.LAUNCHER' "$android" \
  || err "$android: no LAUNCHER intent filter - the app would have nothing to start"

# icons: the master, and the generated files that the platforms use (Windows installer and exe, Android, window icon)
for f in assets/icon/wifi-wabbit.svg assets/icon/generated/windows/wifi-wabbit.ico assets/icon/generated/png/wifi-wabbit-256.png \
         assets/icon/generated/android/res/mipmap-anydpi-v26/ic_launcher.xml; do
  [[ -f $f ]] || err "$f is missing (scripts/make-icons.sh makes the generated icons from assets/icon/wifi-wabbit.svg)"
done
res=$(sed -n 's/^resources[[:space:]]*=[[:space:]]*"\(.*\)"/\1/p' apps/android/Cargo.toml)
if [[ -z $res ]]; then
  err "apps/android/Cargo.toml: no resources = \"...\" (the launcher icons) in [package.metadata.android]"
elif [[ ! -d apps/android/$res/mipmap-anydpi-v26 ]]; then
  err "apps/android/Cargo.toml: resources = \"$res\" does not lead to the Android icon folder"
fi
grep -q '^icon = "@mipmap/ic_launcher"' apps/android/Cargo.toml \
  || err 'apps/android/Cargo.toml: [package.metadata.android.application] needs icon = "@mipmap/ic_launcher"'

# `unsafe`: the workspace lint denies it; only the files below may contain it, each with its own
# `allow(unsafe_code)` and a one-line reason. A new entry is a decision, made in the same commit as the
# code. core, ui, sim and the desktop app forbid `unsafe` in their crate root.
# (Most of it is Win32/JNI/NDK calls and the walkers over what they return; the walkers are tested
# on every host, which is what makes them checkable with Miri: cargo +nightly miri test -p wifi-wabbit-backend-windows)
unsafe_allowed=(
  apps/android/src/lib.rs
  crates/backend-android/src/addrinfo.rs
  crates/backend-android/src/conn_api.rs
  crates/backend-android/src/jni_util.rs
  crates/backend-android/src/probe.rs
  crates/backend-linux/src/netlink.rs
  crates/backend-windows/src/bss.rs
  crates/backend-windows/src/elevate.rs
  crates/backend-windows/src/estats.rs
  crates/backend-windows/src/helper.rs
  crates/backend-windows/src/iphlp.rs
  crates/backend-windows/src/msgbox.rs
  crates/backend-windows/src/netinfo.rs
  crates/backend-windows/src/notif.rs
  crates/backend-windows/src/probe.rs
  crates/backend-windows/src/util.rs
  crates/backend-windows/src/wlan.rs
)
grep -q '^unsafe_code[[:space:]]*=[[:space:]]*"deny"' Cargo.toml \
  || err 'Cargo.toml: [workspace.lints.rust] must set unsafe_code = "deny"'
for f in crates/*/Cargo.toml apps/*/Cargo.toml; do
  awk '/^\[lints\]/ { l = 1; next } /^\[/ { l = 0 } l && /^workspace[[:space:]]*=[[:space:]]*true/ { ok = 1 } END { exit !ok }' "$f" \
    || err "$f: needs '[lints]' with 'workspace = true' (the unsafe_code lint of the workspace)"
done
for f in crates/core/src/lib.rs crates/ui/src/lib.rs crates/backend-sim/src/lib.rs apps/desktop/src/main.rs; do
  grep -q '^#!\[forbid(unsafe_code)\]' "$f" || err "$f: needs #![forbid(unsafe_code)] (this crate has no unsafe code)"
done
# real `unsafe` (blocks, fns, impls, extern blocks, attributes) – comment lines do not count
mapfile -t unsafe_found < <(grep -rnE --include='*.rs' 'unsafe[[:space:]]+(\{|fn[[:space:]]|impl[[:space:]<]|extern[[:space:]]|trait[[:space:]])|#\[unsafe\(' crates apps \
  | grep -vE '^[^:]+:[0-9]+:[[:space:]]*//' | cut -d: -f1 | sort -u)
for f in "${unsafe_found[@]}"; do
  printf '%s\n' "${unsafe_allowed[@]}" | grep -qxF "$f" \
    || err "$f: contains unsafe code but is not in unsafe_allowed in scripts/sanity.sh (add it there, with allow(unsafe_code) and the reason, if it is intended)"
done
for f in "${unsafe_allowed[@]}"; do
  printf '%s\n' "${unsafe_found[@]}" | grep -qxF "$f" \
    || err "$f: listed in unsafe_allowed, but has no unsafe code any more (remove it from the list and its allow(unsafe_code))"
  grep -q 'allow(unsafe_code)' "$f" || err "$f: unsafe code needs allow(unsafe_code) with a one-line reason"
done

# shell scripts, git hook and packaging text files: LF line endings (CRLF breaks the shebang on Linux, and PKGBUILD/tsv parsing)
for f in scripts/*.sh .githooks/pre-push packaging/arch/PKGBUILD packaging/runtime-libs.tsv packaging/linux/*.desktop packaging/debian/copyright; do
  if grep -q $'\r' "$f"; then err "$f: has CRLF line endings"; fi
done
if git rev-parse --git-dir >/dev/null 2>&1; then
  not_exec=$(git ls-files -s -- 'scripts/*.sh' '.githooks/*' | awk '$1 != "100755" { print $4 }')
  [[ -z $not_exec ]] || err "not executable in git (git update-index --chmod=+x): $(echo "$not_exec" | tr '\n' ' ')"
fi

# no keys / packages in the repository
if git rev-parse --git-dir >/dev/null 2>&1; then
  stray=$(git ls-files -- '*.jks' '*.keystore' '*.p12' '*.pfx' '*.apk' '*.aab' '.env')
  [[ -z $stray ]] || err "files that must not be checked in: $(echo "$stray" | tr '\n' ' ')"
fi

(( fail == 0 )) || exit 1
printf 'sanity: version %s%s, docs, crates and scripts consistent\n' "$version" "${tag:+ (tag $tag)}"
{
  printf 'version=%s\n' "$version"
  printf 'release=%s\n' "$release"
  printf 'prerelease=%s\n' "$prerelease"
} >> "${GITHUB_OUTPUT:-/dev/null}"
