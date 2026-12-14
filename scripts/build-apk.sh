#!/usr/bin/env bash
# Build the Android APK (cargo-apk2, NativeActivity).
#
#   scripts/build-apk.sh doctor    checks tools and paths, changes nothing
#   scripts/build-apk.sh setup     installs SDK parts via sdkmanager (asks for licenses)
#   scripts/build-apk.sh debug     build APK (debug signature ~/.android/debug.keystore)
#   scripts/build-apk.sh release   build APK (needs your own keystore, see below)
#   scripts/build-apk.sh run       build, install on a USB device, launch
#
# Release signing (never check into the repo):
#   keytool -genkeypair -v -keystore ~/wabbit-release.jks -alias wabbit \
#           -keyalg RSA -keysize 4096 -validity 10000
#   export CARGO_APK_RELEASE_KEYSTORE=~/wabbit-release.jks
#   export CARGO_APK_RELEASE_KEYSTORE_PASSWORD=...
#
# Paths are auto-detected (ANDROID_HOME, JAVA_HOME, ANDROID_NDK_ROOT can be
# overridden from outside). When started from RustRover the script does NOT
# inherit the variables from ~/.bashrc – hence the detection below.
set -euo pipefail
cd "$(dirname "$0")/.."

PKG=wifi-wabbit-android
API=35                       # = target_sdk_version in apps/android/Cargo.toml
BUILD_TOOLS=35.0.0
NDK_VERSION=27.3.13750724    # NDK r27d
RUST_TARGET=aarch64-linux-android

die() { printf 'ERROR: %s\n' "$*" >&2; exit 1; }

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

# The checks of `doctor`. Each one is a command with its arguments, run as it is: a value (ANDROID_HOME,
# JAVA_HOME …) is only ever an argument and is never read as shell text.
has_dir() { [[ -d $1 ]]; }
has_file() { [[ -f $1 ]]; }
has_exe() { [[ -x $1 ]]; }
has_command() { command -v "$1"; }
has_rust_target() { rustup target list --installed | grep -qx -- "$RUST_TARGET"; }

MISSING=0
check() { # description, hint, then the command and its arguments
  local what=$1 hint=$2
  shift 2
  if "$@" >/dev/null 2>&1; then printf '  ok      %s\n' "$what"
  else printf '  MISSING %s\n          -> %s\n' "$what" "$hint"; MISSING=1; fi
}

doctor() {
  detect_env
  MISSING=0
  echo "ANDROID_HOME     = $ANDROID_HOME"
  echo "ANDROID_NDK_ROOT = ${ANDROID_NDK_ROOT:-<not found>}"
  echo "JAVA_HOME        = ${JAVA_HOME:-<not found>}"
  check "cargo"                  "install rustup (sudo pacman -S rustup && rustup default stable)" has_command cargo
  check "cargo-apk2"             "cargo install cargo-apk2" has_command cargo-apk2
  if command -v rustup >/dev/null 2>&1; then
    check "Rust-Target $RUST_TARGET" "rustup target add $RUST_TARGET" has_rust_target
  fi
  check "JDK (keytool)"          "sudo pacman -S jdk17-openjdk" has_exe "${JAVA_HOME:-/nonexistent}/bin/keytool"
  check "Android SDK folder"     "scripts/build-apk.sh setup (after installing sdkmanager)" has_dir "$ANDROID_HOME"
  check "Platform android-$API" "scripts/build-apk.sh setup" has_file "$ANDROID_HOME/platforms/android-$API/android.jar"
  check "Build-Tools"            "scripts/build-apk.sh setup" compgen -G "$ANDROID_HOME/build-tools/*"
  check "NDK"                    "scripts/build-apk.sh setup" has_file "${ANDROID_NDK_ROOT:-/nonexistent}/source.properties"
  check "adb (only for 'run')"    "sudo pacman -S android-tools   (or platform-tools via setup)" has_command adb
  return $MISSING
}

setup() {
  detect_env
  local sdkm=""
  for c in "$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" /opt/android-sdk/cmdline-tools/latest/bin/sdkmanager; do
    if [[ -x $c ]]; then sdkm=$c; break; fi
  done
  if [[ -z $sdkm ]]; then sdkm=$(command -v sdkmanager || true); fi
  [[ -n $sdkm ]] || die "sdkmanager is missing. AUR: yay -S android-sdk-cmdline-tools-latest (or unpack Google's 'Command line tools')."
  [[ -n "${JAVA_HOME:-}" ]] || die "no JDK found: sudo pacman -S jdk17-openjdk"
  mkdir -p "$ANDROID_HOME" 2>/dev/null || die "$ANDROID_HOME is not writable – set ANDROID_HOME to a folder of your own (e.g. ~/Android/Sdk)"
  [[ -w $ANDROID_HOME ]] || die "$ANDROID_HOME is not writable – set ANDROID_HOME to a folder of your own (e.g. ~/Android/Sdk)"
  echo "Installing to $ANDROID_HOME. sdkmanager asks for the Android SDK licenses itself – please read and confirm."
  "$sdkm" --sdk_root="$ANDROID_HOME" "platform-tools" "platforms;android-$API" "build-tools;$BUILD_TOOLS" "ndk;$NDK_VERSION"
}

MANIFEST=apps/android/Cargo.toml
restore_manifest() { mv -f "$MANIFEST.release" "$MANIFEST"; }

build() { # debug|release|run
  doctor || die "Prerequisites missing (see above)."
  local args=(-p "$PKG")
  # A pre-release (WABBIT_RELEASE=0.9.0-rc1, set by CI) is built as the app "wifiwabbit.app.pre", labelled
  # "wifi-wabbit (rc1)": it installs next to the release instead of replacing it, and keeps its recordings in a
  # folder of its own. Only the manifest changes, and the original is put back when the script ends.
  if [[ ${WABBIT_RELEASE:-} =~ ^[0-9]+\.[0-9]+\.[0-9]+-((pre|rc)[0-9]+)$ ]]; then
    local label=${BASH_REMATCH[1]}
    cp "$MANIFEST" "$MANIFEST.release"
    trap restore_manifest EXIT
    sed -i -e 's/^package = "wifiwabbit\.app"$/package = "wifiwabbit.app.pre"/' \
      -e "s/^label = \"wifi-wabbit\"\$/label = \"wifi-wabbit ($label)\"/" "$MANIFEST"
    if ! { grep -q '^package = "wifiwabbit\.app\.pre"$' "$MANIFEST" && grep -q "^label = \"wifi-wabbit ($label)\"\$" "$MANIFEST"; }; then
      die "$MANIFEST: could not rename the app for the pre-release $WABBIT_RELEASE"
    fi
    echo "pre-release $WABBIT_RELEASE: building the app wifiwabbit.app.pre (wifi-wabbit ($label))"
  fi
  case $1 in
    release)
      args+=(--release)
      [[ -n "${CARGO_APK_RELEASE_KEYSTORE:-}" && -n "${CARGO_APK_RELEASE_KEYSTORE_PASSWORD:-}" ]] \
        || die "Release needs CARGO_APK_RELEASE_KEYSTORE and CARGO_APK_RELEASE_KEYSTORE_PASSWORD (header of this script: keytool command)."
      ;;
  esac
  if [[ $1 == run ]]; then cargo apk2 run "${args[@]}"; else cargo apk2 build "${args[@]}"; fi
  echo; echo "APK file(s):"
  find target -path '*/apk/*.apk' -newer Cargo.toml 2>/dev/null | sort || true
}

case "${1:-}" in
  doctor)  doctor ;;
  setup)   setup ;;
  debug|release|run) build "$1" ;;
  *) sed -n '2,12p' "$0"; exit 2 ;;
esac
