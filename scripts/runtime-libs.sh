#!/usr/bin/env bash
# Run-time libraries of the Linux binary, as package names for the .deb and the Arch package.
# The knowledge lives in packaging/runtime-libs.tsv (why: the program loads the windowing and
# OpenGL libraries itself with dlopen, so neither ldd nor dpkg-shlibdeps can see them).
#
#   runtime-libs.sh check-table      table is well formed                                (no binary needed)
#   runtime-libs.sh check BINARY     drift guard: table == libraries the binary really uses
#   runtime-libs.sh deb              "pkg, pkg" for the .deb: only the dlopen rows (linked ones: dpkg-shlibdeps)
#   runtime-libs.sh arch             "pkg pkg" for the Arch package: all rows, once each
#   runtime-libs.sh installed        after installing a package: every library of the table can be found
set -euo pipefail
cd "$(dirname "$0")/.."
table=packaging/runtime-libs.tsv

die() { printf 'ERROR: %s\n' "$*" >&2; exit 1; }

rows() { grep -Ev '^[[:space:]]*(#|$)' "$table"; }

check_table() {
  [[ -f $table ]] || die "$table is missing"
  local bad
  bad=$(rows | awk -F'\t' '
    NF != 4                                                    { print "not 4 tab-separated columns: " $0; next }
    $1 !~ /^lib[A-Za-z0-9_+-]+\.so\.[0-9]+$/                   { print "bad soname: " $1 }
    $2 != "linked" && $2 != "dlopen"                           { print "kind must be linked or dlopen: " $0 }
    $3 !~ /^[a-z0-9][a-z0-9+.-]+$/ || $4 !~ /^[a-z0-9@._+-]+$/ { print "bad package name: " $0 }')
  [[ -z $bad ]] || die "$table:"$'\n'"$bad"
  local dup
  dup=$(rows | cut -f1 | sort | uniq -d)
  [[ -z $dup ]] || die "$table: soname listed twice: $dup"
}

# versioned sonames written into the binary (what dlopen() will be asked for) / what the linker needs
embedded() { grep -aoE 'lib[A-Za-z0-9_+-]+\.so\.[0-9]+(\.[0-9]+)*' "$1" | sort -u; }
needed()   { readelf -d "$1" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | sort -u; }

case ${1:-} in
  check-table)
    check_table
    echo "runtime-libs: table ok ($(rows | wc -l) libraries)"
    ;;
  check)
    bin=${2:?usage: runtime-libs.sh check BINARY}
    [[ -f $bin ]] || die "$bin: no such file"
    check_table
    status=0
    # 1. everything the binary asks for is in the table, and nothing else is in it
    diff_out=$(diff <(rows | cut -f1 | sort -u) <(embedded "$bin") || true)
    if [[ -n $diff_out ]]; then
      status=1
      echo "ERROR: $table and the libraries named inside $bin differ:" >&2
      echo "$diff_out" | sed -n 's/^< \(.*\)/  only in the table (no longer used - remove the row): \1/p; s/^> \(.*\)/  only in the binary (add a row with its package names): \1/p' >&2
    fi
    # 2. "linked" rows are exactly the libraries in the ELF headers
    diff_out=$(diff <(rows | awk -F'\t' '$2 == "linked" { print $1 }' | sort -u) <(needed "$bin") || true)
    if [[ -n $diff_out ]]; then
      status=1
      echo "ERROR: the 'linked' rows differ from the NEEDED entries of $bin:" >&2
      echo "$diff_out" | sed -n 's/^< \(.*\)/  marked linked, but not NEEDED: \1/p; s/^> \(.*\)/  NEEDED, but not marked linked: \1/p' >&2
    fi
    (( status == 0 )) || exit 1
    echo "runtime-libs: $bin uses exactly the $(rows | wc -l) libraries of the table"
    ;;
  deb)
    check_table
    rows | awk -F'\t' '$2 == "dlopen" { print $3 }' | sort -u | paste -sd, | sed 's/,/, /g'
    ;;
  arch)
    check_table
    rows | cut -f4 | sort -u | paste -sd' '
    ;;
  installed)
    check_table
    missing=0
    cache=$(ldconfig -p | awk 'NF > 1 { print $1 }')   # first column: the sonames the loader knows
    while IFS=$'\t' read -r soname _; do
      if grep -Fxq "$soname" <<< "$cache"; then
        echo "  found    $soname"
      else
        echo "  MISSING  $soname" >&2
        missing=1
      fi
    done < <(rows)
    (( missing == 0 )) || die "libraries missing after the installation (dependency list incomplete?)"
    if command -v wifi-wabbit > /dev/null; then
      if ldd "$(command -v wifi-wabbit)" | grep -F 'not found' >&2; then die "ldd reports missing libraries"; fi
    fi
    echo "runtime-libs: all libraries of the table are installed"
    ;;
  *)
    sed -n '2,11p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
    ;;
esac
