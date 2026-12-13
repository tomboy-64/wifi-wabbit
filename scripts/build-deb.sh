#!/usr/bin/env bash
# Builds the Debian/Ubuntu package from an already built release binary.
#   scripts/build-deb.sh [--verify] [-o OUTDIR] [BINARY]     (defaults: target/release/wifi-wabbit, dist/)
# Result: OUTDIR/wifi-wabbit_<version>-<revision>_<arch>.deb
#
# Dependencies of the package:
#   - libraries the binary is linked against: dpkg-shlibdeps (package names and minimal versions, e.g. libc6 (>= 2.34))
#   - libraries the binary loads itself (X11, Wayland, OpenGL): packaging/runtime-libs.tsv
# --verify installs the finished package with apt (needs root or sudo) and checks that every library can be found.
#
# Needs: dpkg-deb, dpkg-shlibdeps (package dpkg-dev), gzip, xz. No fakeroot: dpkg-deb --root-owner-group.
# Environment: PACKAGE_VERSION (default: workspace version), DEB_REVISION (1), DEB_MAINTAINER, HOMEPAGE,
#              SOURCE_DATE_EPOCH (default: time of the last commit, else now; makes the file reproducible)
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
[[ $(head -c 4 "$bin" | od -An -c | tr -d ' ') == '177ELF' ]] || { echo "ERROR: $bin is not an ELF file" >&2; exit 1; }
bin=$(realpath "$bin")
mkdir -p "$out"
out=$(realpath "$out")

version=${PACKAGE_VERSION:-$(scripts/version.sh)}
# A pre-release, 0.9.0-rc1, is the Debian version 0.9.0~rc1: the tilde sorts before the release
# (0.9.0~pre1 < 0.9.0~rc1 < 0.9.0); a hyphen would start the Debian revision.
version=$(printf '%s' "$version" | sed 's/-/~/')
# the file name keeps to letters, digits and .-_ (a release asset name with a tilde may be rewritten)
file_version=$(printf '%s' "$version" | tr '~' '-')
revision=${DEB_REVISION:-1}
maintainer=${DEB_MAINTAINER:-wifi-wabbit maintainers <noreply@wifi-wabbit.invalid>}
arch=$(dpkg --print-architecture)
epoch=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2> /dev/null || date +%s)}
export SOURCE_DATE_EPOCH=$epoch

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
umask 022
# dpkg-shlibdeps expects the layout of a source package: debian/control and debian/<package>/…
mkdir -p "$work/debian"
root=$work/debian/wifi-wabbit
printf 'Source: wifi-wabbit\n\nPackage: wifi-wabbit\nArchitecture: any\n' > "$work/debian/control"

install -D -m 755 "$bin" "$root/usr/bin/wifi-wabbit"
install -D -m 644 packaging/linux/wifi-wabbit.desktop "$root/usr/share/applications/wifi-wabbit.desktop"
# icons: every size in assets/icon/generated/linux/hicolor (PNG 16 to 512 px and the scalable SVG)
icons=assets/icon/generated/linux
[[ -f $icons/hicolor/scalable/apps/wifi-wabbit.svg ]] || { echo "ERROR: $icons/hicolor/scalable/apps/wifi-wabbit.svg not found (scripts/make-icons.sh makes the icons)" >&2; exit 1; }
while IFS= read -r f; do
  install -D -m 644 "$icons/$f" "$root/usr/share/icons/$f"
done < <(cd "$icons" && find hicolor -type f | sort)
doc=$root/usr/share/doc/wifi-wabbit
install -d -m 755 "$doc"
install -m 644 packaging/debian/copyright "$doc/copyright"
for f in README.md docs/CHANGELOG.md docs/CSV.md docs/THIRD-PARTY-LICENSES.md; do gzip -9n -c "$f" > "$doc/$(basename "$f").gz"; done
# a package of its own (not Debian-native) carries changelog.Debian.gz; the program's own history is in docs/CHANGELOG.md
{
  printf 'wifi-wabbit (%s-%s) unstable; urgency=medium\n\n' "$version" "$revision"
  printf '  * Release %s. The change history of the program is in CHANGELOG.md.\n\n' "$version"
  printf ' -- %s  %s\n' "$maintainer" "$(date -R -u -d "@$epoch")"
} | gzip -9n > "$doc/changelog.Debian.gz"
chmod 644 "$doc"/*

# dependencies
shlibs=$(cd "$work" && dpkg-shlibdeps -O -e"$root/usr/bin/wifi-wabbit" 2> /dev/null | sed -n 's/^shlibs:Depends=//p')
[[ -n $shlibs ]] || { echo "ERROR: dpkg-shlibdeps found no dependencies for $bin" >&2; exit 1; }
depends="$shlibs, $(scripts/runtime-libs.sh deb)"

# fixed timestamps (reproducible) and the file list with checksums
find "$root" -exec touch -h -d "@$epoch" {} +
install -d -m 755 "$root/DEBIAN"
(cd "$root" && find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
chmod 644 "$root/DEBIAN/md5sums"
size_kb=$(du -sk --exclude=DEBIAN "$root" | cut -f1)

{
  printf 'Package: wifi-wabbit\n'
  printf 'Version: %s-%s\n' "$version" "$revision"
  printf 'Architecture: %s\n' "$arch"
  printf 'Maintainer: %s\n' "$maintainer"
  printf 'Installed-Size: %s\n' "$size_kb"
  printf 'Depends: %s\n' "$depends"
  printf 'Suggests: network-manager, xdg-desktop-portal\n'
  printf 'Section: net\n'
  printf 'Priority: optional\n'
  [[ -z ${HOMEPAGE:-} ]] || printf 'Homepage: %s\n' "$HOMEPAGE"
  printf 'Description: Wi-Fi roaming and connection diagnostics\n'
  printf ' Shows what a Wi-Fi client really experiences: access point changes (roaming),\n'
  printf ' signal and rate, DHCP, proxy, DNS checks, 802.11k/v/r support and what the\n'
  printf ' connection check found after every roam. Inspired by NetHawk.\n'
} > "$root/DEBIAN/control"
chmod 644 "$root/DEBIAN/control"
touch -h -d "@$epoch" "$root/DEBIAN" "$root/DEBIAN/"*

deb="$out/wifi-wabbit_${file_version}-${revision}_${arch}.deb"
dpkg-deb --root-owner-group -Zxz --build "$root" "$deb" > /dev/null
echo "== $deb"
dpkg-deb --info "$deb"
dpkg-deb --contents "$deb"

if (( verify )); then
  echo "== installation test"
  sudo=""; [[ $EUID -eq 0 ]] || sudo=sudo
  export DEBIAN_FRONTEND=noninteractive
  $sudo apt-get update -qq
  $sudo apt-get install -y -qq --no-install-recommends desktop-file-utils
  # apt resolves "Depends" from the repositories: this fails if a package name is wrong or does not exist here
  $sudo apt-get install -y -qq --no-install-recommends "$deb"
  "$repo/scripts/runtime-libs.sh" installed
  desktop-file-validate /usr/share/applications/wifi-wabbit.desktop
  dpkg --verify wifi-wabbit
  $sudo apt-get remove -y -qq wifi-wabbit
  [[ ! -e /usr/bin/wifi-wabbit ]] || { echo "ERROR: the removal left /usr/bin/wifi-wabbit behind" >&2; exit 1; }
  echo "installation test: ok"
fi
