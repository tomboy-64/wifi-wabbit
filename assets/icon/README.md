# wifi-wabbit app icon

## Concept
- Name pun: **Wi-Fi + "wabbit"** (Elmer-Fudd pronunciation of "rabbit", R→W) → W-W alliteration.
- Rabbit ears double as a classic **rabbit-ears antenna**; Wi-Fi arcs radiate between them.
- Nod to the original tool **NetHawk**: the hawk became a rabbit.
- The mouth is a small "w". The artwork is original (no existing character).

## Design
- 1024×1024 viewBox, dark rounded tile (rx 230), outside the tile is transparent.
- Palette: tile `#1e293b → #0b1220`, fur `#ffffff → #cbd5e1`, signal `#67e8f9 → #06b6d4`, inner ear `#0e7490` (55 %), nose `#f97316`, eyes/mouth `#0f172a`.

## Files
| Path | Purpose |
|---|---|
| `wifi-wabbit.svg` | **Master** (tile + artwork). The only file to edit by hand. |
| `make_icons.py` | Generates every size/variant from the master |
| `generated/` | The result, checked in because the builds need it (no rsvg/Pillow on the CI runners) |

`generated/` layout:
- `linux/hicolor/{16,22,24,32,48,64,128,256,512}x…/apps/wifi-wabbit.png` + `scalable/apps/wifi-wabbit.svg`
- `windows/wifi-wabbit.ico` (16–256 px)
- `android/res/mipmap-{m,h,xh,xxh,xxxh}dpi/` with `ic_launcher`, `ic_launcher_round` (legacy 48–192 px) and `ic_launcher_foreground|background|monochrome` (adaptive, 108–432 px); `mipmap-anydpi-v26/ic_launcher(_round).xml`; `play-store-512.png`
- `png/wifi-wabbit-{16…1024}.png`
- `svg/` tile, foreground, background, monochrome, round

## Where it is used
| Platform | What | Where |
|---|---|---|
| all desktops | window icon (title bar, taskbar), compiled in | `apps/desktop/src/main.rs` → `png/wifi-wabbit-256.png` |
| Linux | `.deb` and Arch package: all `hicolor` sizes and the SVG; menu entry `Icon=wifi-wabbit` | `scripts/build-deb.sh`, `packaging/arch/PKGBUILD`, `packaging/linux/wifi-wabbit.desktop` |
| Windows | icon inside `wifi-wabbit.exe` | `apps/desktop/build.rs` (`winresource`) → `windows/wifi-wabbit.ico` |
| Windows | icon of setup.exe / Uninstall.exe, installed `wifi-wabbit.ico` for the shortcuts and Add/Remove Programs | `installer/wifi-wabbit.nsi` |
| Android | launcher icon (adaptive, monochrome for themed icons) | `apps/android/Cargo.toml` (`resources`, `icon`) → `android/res` |

## Regenerate all sizes
Needs `rsvg-convert` (librsvg) and Python with Pillow and numpy. After changing `wifi-wabbit.svg`, from the repository root:

```bash
scripts/make-icons.sh            # rewrites assets/icon/generated/
scripts/make-icons.sh --check    # changes nothing; fails if generated/ is not what the master produces
```

The result is byte-identical for the same tool versions; `--check` compares the pictures, not the bytes.

## Android notes
- Adaptive foreground is scaled into the 66 dp safe circle (94 % of it, a little air).
- Monochrome layer (Android 13 themed icons): silhouette with eyes, nose, mouth and inner ears cut out.
- Legacy `ic_launcher` is the rounded tile, `ic_launcher_round` a circle crop. cargo-apk2 cannot set `android:roundIcon`; the round files are generated for completeness and are not referenced.
