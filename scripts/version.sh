#!/usr/bin/env bash
# Prints the program version: the first `version = "…"` inside [workspace.package] of Cargo.toml.
set -euo pipefail
cd "$(dirname "$0")/.."
awk '
  /^\[workspace\.package\]/ { p = 1; next }
  /^\[/                     { p = 0 }
  p && /^version[[:space:]]*=/ { gsub(/.*=[[:space:]]*"|".*/, ""); print; exit }' Cargo.toml
