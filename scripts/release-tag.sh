#!/usr/bin/env bash
# Release tags: vX.Y.Z is a release, vX.Y.Z-preN and vX.Y.Z-rcN (N = 1, 2, …) are pre-releases of X.Y.Z.
#   scripts/release-tag.sh TAG        prints base=, label=, release=, prerelease= (exit 1: no release tag)
#       v0.9.0      base=0.9.0  label=      release=0.9.0      prerelease=false
#       v0.9.0-rc1  base=0.9.0  label=rc1   release=0.9.0-rc1  prerelease=true
#   git tag -l 'v*' | scripts/release-tag.sh --check TAG VERSION
#                                     TAG against the workspace VERSION and the tags that exist (on stdin)
# Order of a version's tags: pre1 < pre2 < … < rc1 < rc2 < … < the release. A pre-release must be newer than
# every other pre-release of its version, and no pre-release is made of a version that is already released
# (the packages sort them the same way: 0.9.0~pre1 < 0.9.0~rc1 < 0.9.0 in dpkg, 0.9.0pre1 < 0.9.0rc1 < 0.9.0 in pacman).
set -euo pipefail

re='^v([0-9]+\.[0-9]+\.[0-9]+)(-(pre|rc)([1-9][0-9]{0,5}))?$'

# sets base, kind (pre|rc|empty), num
parse() {
  [[ $1 =~ $re ]] || return 1
  base=${BASH_REMATCH[1]} kind=${BASH_REMATCH[3]} num=${BASH_REMATCH[4]}
}

# pre < rc, then the number
key() { echo $(( ($( [[ $1 == pre ]] && echo 1 || echo 2 ) << 20) + $2 )); }

case ${1:-} in
  --check)
    tag=${2:?TAG} version=${3:?VERSION}
    parse "$tag" || { echo "ERROR: tag '$tag' is not vX.Y.Z, vX.Y.Z-preN or vX.Y.Z-rcN" >&2; exit 1; }
    if [[ $base != "$version" ]]; then
      echo "ERROR: tag '$tag' does not match the workspace version $version (expected v$version, v$version-preN or v$version-rcN)" >&2
      exit 1
    fi
    [[ -n $kind ]] || exit 0                      # a release: the order against other releases is sanity.sh's
    mine=$(key "$kind" "$num") fail=0
    while IFS= read -r t; do
      [[ -n $t && $t != "$tag" ]] || continue
      if [[ $t == "v$version" ]]; then
        echo "ERROR: v$version is already released - a pre-release ($tag) of it makes no sense" >&2
        fail=1
        continue
      fi
      # base/kind/num are overwritten by every parse: only the other tag is looked at from here on
      parse "$t" && [[ $base == "$version" && -n $kind ]] || continue
      if (( $(key "$kind" "$num") >= mine )); then
        echo "ERROR: $tag is not newer than the existing pre-release $t (order: pre1 < pre2 < … < rc1 < rc2 < …)" >&2
        fail=1
      fi
    done
    exit "$fail"
    ;;
  "") echo "usage: $0 TAG | --check TAG VERSION" >&2; exit 2 ;;
  *)
    parse "$1" || { echo "ERROR: '$1' is not a release tag (vX.Y.Z, vX.Y.Z-preN or vX.Y.Z-rcN)" >&2; exit 1; }
    label=${kind:+$kind$num}
    printf 'base=%s\nlabel=%s\nrelease=%s\nprerelease=%s\n' "$base" "$label" "$base${label:+-$label}" "$([[ -n $label ]] && echo true || echo false)"
    ;;
esac
