#!/usr/bin/env bash
# Local gate before `git push`: the cheap checks of the CI job "sanity", plus repairs of what can be repaired.
#   scripts/pre-push-check.sh --install   once per clone: git config core.hooksPath .githooks
#   scripts/pre-push-check.sh --run       run the check by hand against HEAD (the hook does the same on every push)
# Emergency exit: git push --no-verify.   PRE_PUSH_NO_AMEND=1: repair the files, but never amend HEAD.
#
# Order:
#   1. no uncommitted changes to tracked files (the check looks at HEAD, repairs would sweep them in)
#   2. the subject of HEAD may start with a new version, "vX.Y.Z ..." (the commit style of this repository)
#      - lower than Cargo.toml: abort (typo?)
#      - higher: becomes the version of everything below
#   3. README.md and README-de.md must have the status heading and the changelog row for that version.
#      Written by hand, so a miss aborts the push - before anything is touched.
#   4. scripts/sync-version.sh: Cargo.toml, Cargo.lock, packaging/arch/PKGBUILD (pkgver, pkgrel, depends)
#   5. scripts/sanity.sh (what CI runs first; for a pushed tag vX.Y.Z at HEAD it also demands tag == version),
#      cargo fmt --check, and - when installed - shellcheck, desktop-file-validate, actionlint
#   6. if step 4 changed files and step 5 passed: HEAD is amended with them (not if HEAD is already on a remote
#      branch or PRE_PUSH_NO_AMEND is set - then the files stay modified for you to commit). Either way the
#      push is aborted once, because the commit that was about to be pushed is not the corrected one:
#      push again.
set -uo pipefail

case ${1:-} in
  --install)
    cd "$(git rev-parse --show-toplevel)" || exit 1
    chmod +x .githooks/pre-push scripts/*.sh
    git config core.hooksPath .githooks
    echo "pre-push check enabled (core.hooksPath = .githooks). Run it by hand: scripts/pre-push-check.sh --run"
    exit 0
    ;;
  --run) manual=1 ;;
  *) manual=0 ;;
esac

cd "$(git rev-parse --show-toplevel)" || exit 1

say()  { printf 'pre-push: %s\n' "$*" >&2; }
die()  { printf 'pre-push: PUSH ABORTED - %s\n' "$*" >&2; exit 1; }

# ---- what is being pushed (git hands over one line per ref on stdin: <local ref> <local sha> <remote ref> <remote sha>)
head_sha=$(git rev-parse HEAD) || die "no commit yet"
tags=()
if (( ! manual )); then
  pushed=0 head_pushed=0
  while read -r lref lsha _ _; do
    [[ $lsha =~ ^0+$ ]] && continue          # deleting a remote ref
    pushed=1
    peeled=$(git rev-parse --verify --quiet "$lsha^{commit}" || true)
    if [[ $peeled == "$head_sha" ]]; then
      head_pushed=1
      [[ $lref =~ ^refs/tags/(v[0-9]+\.[0-9]+\.[0-9]+)$ ]] && tags+=("${BASH_REMATCH[1]}")
    fi
  done
  (( pushed )) || exit 0
  (( head_pushed )) || { say "HEAD is not part of this push - nothing checked here (CI runs the same checks for the release tag)"; exit 0; }
fi

# ---- 1. clean tree
dirty=$(git status --porcelain --untracked-files=no)
[[ -z $dirty ]] || die "uncommitted changes to tracked files - commit or stash them first:"$'\n'"$dirty"

# ---- 2. version named by the commit message
subject=$(git log -1 --format=%s)
cur=$(scripts/version.sh) || die "cannot read the version from Cargo.toml"
msgver=""
if [[ $subject =~ ^v([0-9]+\.[0-9]+\.[0-9]+)([[:space:]:]|$) ]]; then
  msgver=${BASH_REMATCH[1]}
  if [[ $msgver != "$cur" && $(printf '%s\n' "$msgver" "$cur" | sort -V | head -n 1) == "$cur" ]]; then
    say "new version $msgver (Cargo.toml: $cur)"
  elif [[ $msgver != "$cur" ]]; then
    die "the commit says v$msgver, but Cargo.toml is already at $cur - fix the commit message (git commit --amend) or the version"
  fi
fi
ver=${msgver:-$cur}

# ---- 3. READMEs
missing=()
esc=${ver//./\\.}
grep -q "^## 0\. Status (version $esc)" README.md    || missing+=("README.md: heading '## 0. Status (version $ver)'")
grep -q "^## 0\. Status (Version $esc)" README-de.md || missing+=("README-de.md: heading '## 0. Status (Version $ver)'")
grep -q "^| $esc |" README.md                        || missing+=("README.md: changelog row '| $ver | ...' (newest row first)")
grep -q "^| $esc |" README-de.md                     || missing+=("README-de.md: changelog row '| $ver | ...' (newest row first)")
if (( ${#missing[@]} )); then
  list=$(printf '  - %s\n' "${missing[@]}")
  die "the READMEs lack the entry for version $ver (the CI check \"sanity\" would fail):"$'\n'"$list"
fi

# ---- 4. repairs
out=$(scripts/sync-version.sh "${msgver:-}" 2>&1) || { printf '%s\n' "$out" >&2; die "scripts/sync-version.sh failed"; }
printf '%s\n' "$out" | sed 's/^/pre-push: /' >&2
fixed=$(git status --porcelain --untracked-files=no)

# ---- 5. checks
fail=0
scripts/sanity.sh "${tags[0]:-}" >&2 || fail=1
if command -v cargo > /dev/null; then
  cargo fmt --all --check > /dev/null 2>&1 || { say "cargo fmt --check fails - run: cargo fmt --all"; fail=1; }
else
  say "cargo not found - formatting not checked"
fi
if command -v shellcheck > /dev/null; then
  shellcheck scripts/*.sh .githooks/pre-push packaging/arch/PKGBUILD >&2 || fail=1
fi
if command -v desktop-file-validate > /dev/null; then
  desktop-file-validate packaging/linux/wifi-wabbit.desktop >&2 || fail=1
fi
if command -v actionlint > /dev/null; then
  actionlint -color=false >&2 || fail=1
fi
if (( fail )); then
  [[ -z $fixed ]] || say "files corrected in the working tree (not committed): $(printf '%s' "$fixed" | awk '{print $2}' | tr '\n' ' ')"
  die "a check failed (see above)"
fi

# ---- 6. result
if [[ -z $fixed ]]; then
  say "ok - version $ver, packaging, Cargo.lock and READMEs consistent"
  exit 0
fi
files=$(printf '%s' "$fixed" | awk '{print $2}' | tr '\n' ' ')
published=$(git branch -r --contains HEAD 2> /dev/null | head -n 1)
if [[ -n ${PRE_PUSH_NO_AMEND:-} || -n $published ]]; then
  reason="HEAD is already on a remote branch"
  [[ -z ${PRE_PUSH_NO_AMEND:-} ]] || reason="PRE_PUSH_NO_AMEND is set"
  die "corrected: $files- not committed ($reason). Commit them, then push again."
fi
if ! { git add -u && git commit --amend --no-edit --allow-empty --quiet; }; then
  die "could not amend HEAD; the corrected files are in the working tree: $files"
fi
die "corrected $files- HEAD was amended ($(git rev-parse --short HEAD)). Push again."
