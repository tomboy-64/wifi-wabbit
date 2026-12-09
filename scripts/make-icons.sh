#!/usr/bin/env bash
# Regenerates every icon size from the master SVG (only needed after changing assets/icon/wifi-wabbit.svg).
#   scripts/make-icons.sh            rewrites assets/icon/generated/
#   scripts/make-icons.sh --check    changes nothing, fails if assets/icon/generated/ is not what the master produces
# Needs: rsvg-convert (librsvg), python3 with Pillow and numpy.
set -euo pipefail
cd "$(dirname "$0")/.."

mode=rewrite
case ${1:-} in
  "") ;;
  --check) mode=check ;;
  *) echo "usage: scripts/make-icons.sh [--check]" >&2; exit 2 ;;
esac

command -v rsvg-convert >/dev/null || { echo "ERROR: rsvg-convert not found (Debian/Ubuntu: librsvg2-bin, Arch: librsvg)" >&2; exit 1; }
python3 -c 'import PIL, numpy' 2>/dev/null || { echo "ERROR: python3 needs Pillow and numpy (pip install pillow numpy)" >&2; exit 1; }

out=assets/icon/generated
if [[ $mode == check ]]; then
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  out=$tmp/generated
fi

python3 -I assets/icon/make_icons.py assets/icon/wifi-wabbit.svg "$out" > /dev/null

if [[ $mode == check ]]; then
  # Compare the pictures, not the bytes: the PNG encoder of another librsvg/Pillow version may write other
  # (but identical-looking) files. File lists must match exactly.
  diff <(cd assets/icon/generated && find . -type f | sort) <(cd "$out" && find . -type f | sort) \
    || { echo "ERROR: assets/icon/generated has other files than the master produces (run scripts/make-icons.sh)" >&2; exit 1; }
  python3 -I - "$PWD/assets/icon/generated" "$out" <<'EOF'
import sys, pathlib
from PIL import Image, ImageChops
a, b = map(pathlib.Path, sys.argv[1:3])
bad = []
for f in sorted(p for p in a.rglob('*') if p.is_file()):
    g = b / f.relative_to(a)
    if f.suffix in ('.png', '.ico'):
        x, y = Image.open(f).convert('RGBA'), Image.open(g).convert('RGBA')
        if x.size != y.size or ImageChops.difference(x, y).getbbox():
            bad.append(str(f.relative_to(a)))
    elif f.read_bytes() != g.read_bytes():
        bad.append(str(f.relative_to(a)))
if bad:
    print('ERROR: differs from what the master SVG produces: ' + ', '.join(bad), file=sys.stderr)
    sys.exit(1)
print('icons: assets/icon/generated matches the master SVG')
EOF
else
  echo "icons: assets/icon/generated rewritten from assets/icon/wifi-wabbit.svg"
fi
