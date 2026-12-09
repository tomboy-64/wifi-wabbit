#!/usr/bin/env bash
# Android-APK bauen (cargo-apk2, NativeActivity).
#
#   scripts/build-apk.sh doctor    prüft Werkzeuge und Pfade, ändert nichts
#   scripts/build-apk.sh setup     installiert SDK-Teile per sdkmanager (fragt nach Lizenzen)
#   scripts/build-apk.sh debug     APK bauen (Debug-Signatur ~/.android/debug.keystore)
#   scripts/build-apk.sh release   APK bauen (braucht eigenen Keystore, siehe unten)
#   scripts/build-apk.sh run       bauen, auf USB-Gerät installieren, starten
#
# Release-Signatur (nie ins Repo einchecken):
#   keytool -genkeypair -v -keystore ~/wabbit-release.jks -alias wabbit \
#           -keyalg RSA -keysize 4096 -validity 10000
#   export CARGO_APK_RELEASE_KEYSTORE=~/wabbit-release.jks
#   export CARGO_APK_RELEASE_KEYSTORE_PASSWORD=...
#
# Pfade werden erkannt (ANDROID_HOME, JAVA_HOME, ANDROID_NDK_ROOT lassen sich
# von außen überschreiben). Aus RustRover gestartet erbt das Skript NICHT die
# Variablen aus ~/.bashrc – darum die Erkennung unten.
set -euo pipefail
cd "$(dirname "$0")/.."

PKG=wifi-wabbit-android
API=35                       # = target_sdk_version in apps/android/Cargo.toml
BUILD_TOOLS=35.0.0
NDK_VERSION=27.3.13750724    # NDK r27d
RUST_TARGET=aarch64-linux-android

die() { printf 'FEHLER: %s\n' "$*" >&2; exit 1; }

detect_env() {
  if [[ -z "${ANDROID_HOME:-}" ]]; then
    for d in "$HOME/Android/Sdk" /opt/android-sdk; do
      if [[ -d $d ]]; then ANDROID_HOME=$d; break; fi
    done
  fi
  export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"

  if [[ -z "${JAVA_HOME:-}" ]]; then
    for d in /usr/lib/jvm/java-17-openjdk /usr/lib/jvm/java-21-openjdk /usr/lib/jvm/default; do
      if [[ -x $d/bin/keytool ]]; then export JAVA_HOME=$d; break; fi
    done
  fi

  if [[ -z "${JAVA_HOME:-}" ]] && command -v keytool >/dev/null 2>&1; then
    JAVA_HOME=$(dirname "$(dirname "$(readlink -f "$(command -v keytool)")")"); export JAVA_HOME
  fi

  if [[ -z "${ANDROID_NDK_ROOT:-}" ]]; then
    local n
    n=$(printf '%s\n' "$ANDROID_HOME"/ndk/*/ | sort -V | tail -n1)
    n=${n%/}
    if [[ ! -f $n/source.properties && -f /opt/android-ndk/source.properties ]]; then n=/opt/android-ndk; fi
    if [[ -f $n/source.properties ]]; then export ANDROID_NDK_ROOT=$n; fi
  fi
  export PATH="$ANDROID_HOME/platform-tools:$HOME/.cargo/bin:$PATH"
}

MISSING=0
check() { # Beschreibung, Befehl (als String), Hinweis
  if eval "$2" >/dev/null 2>&1; then printf '  ok      %s\n' "$1"
  else printf '  FEHLT   %s\n          -> %s\n' "$1" "$3"; MISSING=1; fi
}

doctor() {
  detect_env
  MISSING=0
  echo "ANDROID_HOME     = $ANDROID_HOME"
  echo "ANDROID_NDK_ROOT = ${ANDROID_NDK_ROOT:-<nicht gefunden>}"
  echo "JAVA_HOME        = ${JAVA_HOME:-<nicht gefunden>}"
  check "cargo"                  "command -v cargo"       "rustup installieren (sudo pacman -S rustup && rustup default stable)"
  check "cargo-apk2"             "command -v cargo-apk2"  "cargo install cargo-apk2"
  if command -v rustup >/dev/null 2>&1; then
    check "Rust-Target $RUST_TARGET" "rustup target list --installed | grep -qx $RUST_TARGET" "rustup target add $RUST_TARGET"
  fi
  check "JDK (keytool)"          "[[ -x \"${JAVA_HOME:-/nonexistent}/bin/keytool\" ]]" "sudo pacman -S jdk17-openjdk"
  check "Android-SDK-Ordner"     "[[ -d \"$ANDROID_HOME\" ]]" "scripts/build-apk.sh setup (nach Installation von sdkmanager)"
  check "Plattform android-$API" "[[ -f \"$ANDROID_HOME/platforms/android-$API/android.jar\" ]]" "scripts/build-apk.sh setup"
  check "Build-Tools"            "compgen -G \"$ANDROID_HOME/build-tools/*\"" "scripts/build-apk.sh setup"
  check "NDK"                    "[[ -f \"${ANDROID_NDK_ROOT:-/nonexistent}/source.properties\" ]]" "scripts/build-apk.sh setup"
  check "adb (nur für 'run')"    "command -v adb" "sudo pacman -S android-tools   (oder platform-tools per setup)"
  return $MISSING
}

setup() {
  detect_env
  local sdkm=""
  for c in "$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" /opt/android-sdk/cmdline-tools/latest/bin/sdkmanager; do
    if [[ -x $c ]]; then sdkm=$c; break; fi
  done
  if [[ -z $sdkm ]]; then sdkm=$(command -v sdkmanager || true); fi
  [[ -n $sdkm ]] || die "sdkmanager fehlt. AUR: yay -S android-sdk-cmdline-tools-latest (oder Google-'Command line tools' entpacken)."
  [[ -n "${JAVA_HOME:-}" ]] || die "kein JDK gefunden: sudo pacman -S jdk17-openjdk"
  mkdir -p "$ANDROID_HOME" 2>/dev/null || die "$ANDROID_HOME nicht beschreibbar – ANDROID_HOME auf einen eigenen Ordner setzen (z. B. ~/Android/Sdk)"
  [[ -w $ANDROID_HOME ]] || die "$ANDROID_HOME nicht beschreibbar – ANDROID_HOME auf einen eigenen Ordner setzen (z. B. ~/Android/Sdk)"
  echo "Installiere nach $ANDROID_HOME. sdkmanager fragt die Android-SDK-Lizenzen selbst ab – bitte lesen und bestätigen."
  "$sdkm" --sdk_root="$ANDROID_HOME" "platform-tools" "platforms;android-$API" "build-tools;$BUILD_TOOLS" "ndk;$NDK_VERSION"
}

build() { # debug|release|run
  doctor || die "Voraussetzungen fehlen (siehe oben)."
  local args=(-p "$PKG")
  case $1 in
    release)
      args+=(--release)
      [[ -n "${CARGO_APK_RELEASE_KEYSTORE:-}" && -n "${CARGO_APK_RELEASE_KEYSTORE_PASSWORD:-}" ]] \
        || die "Release braucht CARGO_APK_RELEASE_KEYSTORE und CARGO_APK_RELEASE_KEYSTORE_PASSWORD (Kopfzeilen dieses Skripts: keytool-Befehl)."
      ;;
  esac
  if [[ $1 == run ]]; then cargo apk2 run "${args[@]}"; else cargo apk2 build "${args[@]}"; fi
  echo; echo "APK-Datei(en):"
  find target -path '*/apk/*.apk' -newer Cargo.toml 2>/dev/null | sort || true
}

case "${1:-}" in
  doctor)  doctor ;;
  setup)   setup ;;
  debug|release|run) build "$1" ;;
  *) sed -n '2,12p' "$0"; exit 2 ;;
esac
