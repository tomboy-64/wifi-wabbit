"""Generate all wifi-wabbit icon sizes from the master SVG.

Usage:  python3 make_icons.py wifi-wabbit.svg out/wifi-wabbit-icons
Needs:  rsvg-convert, Python with Pillow and numpy.
Output: linux/hicolor, windows/*.ico, android/res (legacy + adaptive + monochrome),
        png/, svg/ (tile, foreground, background, monochrome, round).
"""
import re, subprocess, os, shutil, sys, tempfile
import numpy as np
from PIL import Image

SRC = sys.argv[1]   # master SVG (wifi-wabbit.svg)
OUT = sys.argv[2]   # output directory (is recreated)
TMP = tempfile.mkdtemp()
shutil.rmtree(OUT, ignore_errors=True)

s = open(SRC).read()
defs = re.search(r'<defs>.*?</defs>', s, re.S).group(0)
inner = re.search(r'<!-- ears \(rabbit-ears antenna\) -->(.*)\n  </g>\n</svg>', s, re.S).group(1)
HEAD = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">\n'

def svg(body, title):
    return HEAD + f'  <title>{title}</title>\n  {defs}\n{body}\n</svg>\n'

def render(svg_text, size, path):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = os.path.join(TMP, 'r.svg')
    open(tmp, 'w').write(svg_text)
    subprocess.run(['rsvg-convert', '-w', str(size), '-h', str(size), tmp, '-o', path], check=True)

# --- measure artwork (no tile) to fit it into the adaptive-icon safe zone
probe = svg('<g>' + inner + '</g>', 'probe')
render(probe, 1024, os.path.join(TMP, 'probe.png'))
a = np.array(Image.open(os.path.join(TMP, 'probe.png')).convert('RGBA'))[:, :, 3]
ys, xs = np.nonzero(a > 8)
cx, cy = (xs.min() + xs.max()) / 2, (ys.min() + ys.max()) / 2
rmax = np.sqrt((xs - cx) ** 2 + (ys - cy) ** 2).max()
print('art bbox', xs.min(), xs.max(), ys.min(), ys.max(), 'center', cx, cy, 'rmax', rmax)

def placed(radius):
    k = radius / rmax
    return f'<g transform="translate(512 512) scale({k:.4f}) translate({-cx:.2f} {-cy:.2f})">{inner}</g>'

SAFE_R = 0.94 * 33 / 108 * 1024  # inside the 66dp adaptive-icon safe circle, with a little air
LEGACY_R = 0.42 * 1024            # legacy/round icons: art may be larger

bg_rect = '<rect width="1024" height="1024" fill="url(#bg)"/>'
tile = '<rect width="1024" height="1024" rx="230" fill="url(#bg)"/>'

tile_svg = s  # the delivered master
fg_svg = svg(placed(SAFE_R), 'wifi-wabbit foreground')
bg_svg = svg(bg_rect, 'wifi-wabbit background')
round_svg = svg('<clipPath id="c"><circle cx="512" cy="512" r="512"/></clipPath>\n<g clip-path="url(#c)">' + bg_rect + placed(LEGACY_R) + '</g>', 'wifi-wabbit round')

# monochrome (Android 13 themed icon): silhouette with face cut out
mono_inner = f'''
  <mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="1024" height="1024">
    <rect width="1024" height="1024" fill="#000"/>
    <g fill="#fff" stroke="none">
      <g transform="translate(402 600) rotate(-20)"><rect x="-58" y="-420" width="116" height="470" rx="58"/></g>
      <g transform="translate(622 600) rotate(20)"><rect x="-58" y="-420" width="116" height="470" rx="58"/></g>
      <ellipse cx="512" cy="705" rx="280" ry="232"/>
      <circle cx="512" cy="448" r="30"/>
    </g>
    <g fill="none" stroke="#fff" stroke-width="38" stroke-linecap="round">
      <path d="M 462.2 391.4 A 80 80 0 0 1 561.8 391.4"/>
      <path d="M 424.3 341.9 A 140 140 0 0 1 599.7 341.9"/>
      <path d="M 386.5 292.3 A 200 200 0 0 1 637.5 292.3"/>
    </g>
    <g fill="#000">
      <g transform="translate(402 600) rotate(-20)"><rect x="-24" y="-372" width="48" height="340" rx="24"/></g>
      <g transform="translate(622 600) rotate(20)"><rect x="-24" y="-372" width="48" height="340" rx="24"/></g>
      <ellipse cx="418" cy="690" rx="27" ry="34"/>
      <ellipse cx="606" cy="690" rx="27" ry="34"/>
      <path d="M 484 750 Q 512 738 540 750 Q 512 786 484 750 Z"/>
    </g>
    <path d="M 450 800 Q 481 836 512 800 Q 543 836 574 800" fill="none" stroke="#000" stroke-width="12" stroke-linecap="round" stroke-linejoin="round"/>
  </mask>
  <rect width="1024" height="1024" fill="#000" mask="url(#m)"/>'''
# fit mono the same way as the foreground (same bbox as inner)
k = SAFE_R / rmax
mono_svg = (HEAD + '  <title>wifi-wabbit monochrome</title>\n  <g transform="translate(512 512) scale(%.4f) translate(%.2f %.2f)">%s\n  </g>\n</svg>\n' % (k, -cx, -cy, mono_inner))

# ---- write vector sources
def w(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    open(path, 'w').write(text)

w(f'{OUT}/svg/wifi-wabbit.svg', tile_svg)
w(f'{OUT}/svg/wifi-wabbit-foreground.svg', fg_svg)
w(f'{OUT}/svg/wifi-wabbit-background.svg', bg_svg)
w(f'{OUT}/svg/wifi-wabbit-monochrome.svg', mono_svg)
w(f'{OUT}/svg/wifi-wabbit-round.svg', round_svg)

# ---- Linux hicolor
for n in (16, 22, 24, 32, 48, 64, 128, 256, 512):
    render(tile_svg, n, f'{OUT}/linux/hicolor/{n}x{n}/apps/wifi-wabbit.png')
w(f'{OUT}/linux/hicolor/scalable/apps/wifi-wabbit.svg', tile_svg)

# ---- generic PNGs + Windows ICO
for n in (16, 32, 48, 64, 128, 256, 512, 1024):
    render(tile_svg, n, f'{OUT}/png/wifi-wabbit-{n}.png')
big = Image.open(f'{OUT}/png/wifi-wabbit-1024.png').convert('RGBA')
os.makedirs(f'{OUT}/windows', exist_ok=True)
big.save(f'{OUT}/windows/wifi-wabbit.ico', sizes=[(16,16),(24,24),(32,32),(48,48),(64,64),(128,128),(256,256)])

# ---- Android
dens = {'mdpi': (48, 108), 'hdpi': (72, 162), 'xhdpi': (96, 216), 'xxhdpi': (144, 324), 'xxxhdpi': (192, 432)}
for d, (legacy, adaptive) in dens.items():
    base = f'{OUT}/android/res/mipmap-{d}'
    render(tile_svg, legacy, f'{base}/ic_launcher.png')
    render(round_svg, legacy, f'{base}/ic_launcher_round.png')
    render(fg_svg, adaptive, f'{base}/ic_launcher_foreground.png')
    render(bg_svg, adaptive, f'{base}/ic_launcher_background.png')
    render(mono_svg, adaptive, f'{base}/ic_launcher_monochrome.png')
render(tile_svg, 512, f'{OUT}/android/play-store-512.png')

adaptive_xml = '''<?xml version="1.0" encoding="utf-8"?>
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@mipmap/ic_launcher_background"/>
    <foreground android:drawable="@mipmap/ic_launcher_foreground"/>
    <monochrome android:drawable="@mipmap/ic_launcher_monochrome"/>
</adaptive-icon>
'''
w(f'{OUT}/android/res/mipmap-anydpi-v26/ic_launcher.xml', adaptive_xml)
w(f'{OUT}/android/res/mipmap-anydpi-v26/ic_launcher_round.xml', adaptive_xml)
print('done')
