#!/usr/bin/env bash
# Checks Cargo.lock against the RustSec advisory database: does a crate we use have a known vulnerability?
#
#   scripts/cargo-audit.sh       CI (sanity job) and by hand; needs Linux x86_64, curl, tar, sha256sum and the network
#
# Runs the prebuilt cargo-audit of the RustSec project, a fixed version whose archive is compared with a fixed SHA-256
# before anything is unpacked: nothing is compiled, and a changed download is not run. The advisory database itself
# is fetched fresh every time (that is the point of the check), so a new advisory can turn a tag run red without any
# change of ours; the way out is to update the crate (cargo update -p <crate>) or, if no fix exists and the code is
# not affected, to list the advisory under [advisories] ignore in .cargo/audit.toml with the reason.
#
# Exit status: 0 no vulnerability found (notices such as "unmaintained" or "yanked" are printed, they do not fail),
# 1 cargo-audit failed (a vulnerability, or the database could not be fetched), 2 cargo-audit could not be started.
#
# Updating cargo-audit: take the new version from https://github.com/rustsec/rustsec/releases (tag cargo-audit/vX.Y.Z),
# download cargo-audit-x86_64-unknown-linux-musl-vX.Y.Z.tgz, run sha256sum on it and put both values below.
set -euo pipefail

version=0.23.0
sha256=4f01c74ed84b2dffd0b1d37012a62cdf2a92c96e25bdf8eec7fcc0d4d3eb7811

name=cargo-audit-x86_64-unknown-linux-musl-v$version
url=https://github.com/rustsec/rustsec/releases/download/cargo-audit/v$version/$name.tgz

if [[ $(uname -s) != Linux || $(uname -m) != x86_64 ]]; then
  echo "cargo-audit.sh: runs on Linux x86_64 only (the CI runner); elsewhere: cargo install --locked cargo-audit && cargo audit" >&2
  exit 2
fi

cd "$(dirname "$0")/.."

tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT

curl --proto '=https' --tlsv1.2 --fail --silent --show-error --location --retry 3 --output "$tmp/audit.tgz" "$url" \
  || { echo "cargo-audit.sh: download of cargo-audit $version failed" >&2; exit 2; }
echo "$sha256  $tmp/audit.tgz" | sha256sum --check --status \
  || { echo "cargo-audit.sh: the downloaded archive does not match the SHA-256 in this script – not run" >&2; exit 2; }
tar -xzf "$tmp/audit.tgz" -C "$tmp" "$name/cargo-audit"

"$tmp/$name/cargo-audit" --version
"$tmp/$name/cargo-audit" audit
