#!/usr/bin/env bash
# Builds the Arch Linux package from an already built release binary (packaging/arch/PKGBUILD).
#   scripts/build-arch.sh [--verify] [-o OUTDIR] [BINARY]     (defaults: target/release/wifi-wabbit, dist/)
# Result: OUTDIR/wifi-wabbit-<version>-<pkgrel>-x86_64.pkg.tar.zst
#
# Run it on Arch or in a container:   docker run --rm -v "$PWD:/repo" -w /repo archlinux:base-devel \
#                                         bash scripts/build-arch.sh --verify target/release/wifi-wabbit
# (To build from source instead, use the PKGBUILD directly: cd packaging/arch && makepkg -si)
#
# makepkg refuses to run as root, so as root (container) a throw-away user does the work. The build happens in a
# copy of the needed files: the repository stays clean.
# --verify (root, network) installs the package with pacman, which also proves that every dependency name exists
# in the Arch repositories, and checks that all libraries can be found.
# Environment: SOURCE_DATE_EPOCH (default: time of the last commit, else now), WABBIT_URL (homepage), PACKAGER,
# WABBIT_RELEASE (a pre-release such as 0.9.0-rc1 becomes the package version 0.9.0rc1, which pacman sorts below 0.9.0).
set -euo pipefail
cd "$(dirname "$0")/.."
repo=$PWD

verify=0 out=dist bin=target/release/wifi-wabbit
while (( $# )); do
  case $1 in
    --verify) verify=1 ;;
    -o) out=${2:?-o needs a folder}; shift ;;
    -*) echo "unknown option: $1" >&2; exit 2 ;;
    *) bin=$1 ;;
  esac
  shift
done
[[ -f $bin ]] || { echo "ERROR: $bin not found (build it first: cargo build --release -p wifi-wabbit)" >&2; exit 1; }
command -v makepkg > /dev/null || { echo "ERROR: makepkg not found - run this on Arch or in an archlinux container" >&2; exit 1; }
mkdir -p "$out"
out=$(realpath "$out")
bin=$(realpath "$bin")

# pkgver must be the program version (sanity.sh checks it, this guards a manual run)
pkgver=$(sed -n "s/^pkgver=//p" packaging/arch/PKGBUILD)
[[ $pkgver == "$(scripts/version.sh)" ]] || { echo "ERROR: pkgver $pkgver differs from the program version $(scripts/version.sh)" >&2; exit 1; }

SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2> /dev/null || date +%s)}
export SOURCE_DATE_EPOCH
export PACKAGER=${PACKAGER:-wifi-wabbit maintainers <noreply@wifi-wabbit.invalid>}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/packaging" "$work/pkgs"
cp -r packaging/arch packaging/linux "$work/packaging/"
mkdir -p "$work/assets/icon/generated"
cp -r assets/icon/generated/linux "$work/assets/icon/generated/"
mkdir -p "$work/docs"
cp README.md LICENSE "$work/"
cp docs/CHANGELOG.md docs/CSV.md docs/THIRD-PARTY-LICENSES.md "$work/docs/"
cp "$bin" "$work/wifi-wabbit.bin"

as_builder=()
if [[ $EUID -eq 0 ]]; then
  id builder > /dev/null 2>&1 || useradd --create-home builder
  as_builder=(runuser -u builder --)
  chown -R builder "$work"
  chmod 755 "$work"   # mktemp -d makes it 0700
fi

# -d: no dependency check - the libraries are needed to run the program, not to pack a finished binary
(
  cd "$work/packaging/arch"
  "${as_builder[@]}" env WABBIT_PREBUILT="$work/wifi-wabbit.bin" PKGDEST="$work/pkgs" \
    SOURCE_DATE_EPOCH="$SOURCE_DATE_EPOCH" PACKAGER="$PACKAGER" WABBIT_RELEASE="${WABBIT_RELEASE:-}" \
    makepkg --force --nodeps --noconfirm --nocolor
)

shopt -s nullglob
pkgs=("$work"/pkgs/*.pkg.tar.*)
[[ ${#pkgs[@]} -eq 1 ]] || { echo "ERROR: expected one package, found ${#pkgs[@]}" >&2; exit 1; }
cp "${pkgs[0]}" "$out/"
pkg="$out/$(basename "${pkgs[0]}")"
echo "== $pkg"
if command -v pacman > /dev/null; then
  pacman -Qip "$pkg"
  pacman -Qlp "$pkg"
else
  tar -xOf "$pkg" .PKGINFO
  tar -tf "$pkg"
fi

if (( verify )); then
  echo "== installation test"
  [[ $EUID -eq 0 ]] || { echo "ERROR: --verify needs root (use a container)" >&2; exit 1; }
  pacman -Syu --noconfirm --noprogressbar
  pacman -U --noconfirm --noprogressbar "$pkg"
  "$repo/scripts/runtime-libs.sh" installed
  pacman -Qk wifi-wabbit
  echo "== namcap (informational)"
  if pacman -S --noconfirm --noprogressbar namcap > /dev/null; then namcap "$pkg" || true; fi
  pacman -Rs --noconfirm wifi-wabbit
  [[ ! -e /usr/bin/wifi-wabbit ]] || { echo "ERROR: the removal left /usr/bin/wifi-wabbit behind" >&2; exit 1; }
  echo "installation test: ok"
fi
