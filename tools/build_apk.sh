#!/usr/bin/env bash
# Build the Android APK (aarch64, debug-signed) from the Rust cdylib.
#
#   tools/build_apk.sh [output.apk]
#
# Requires: NDK (for the .so linker), SDK platform android-35, build-tools
# (aapt2/zipalign/apksigner). Locates them via $ANDROID_SDK_ROOT, $ANDROID_HOME,
# $ANDROID_NDK_ROOT/$ANDROID_NDK_HOME, or the defaults below — set any of these
# in CI / locally to override. Signing is debug-key only (installable sideload
# APK, not a Play Store upload).
set -euo pipefail
cd "$(dirname "$0")/.."

OUT="${1:-hunterstory.apk}"
SDK="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/Library/Android/sdk}}"
NDK="${ANDROID_NDK:-${ANDROID_NDK_ROOT:-${ANDROID_NDK_HOME:-}}}"
if [[ -z "$NDK" ]]; then
  NDK=$(ls -d "$SDK"/ndk/*/ 2>/dev/null | sort -V | tail -1 || true)
  NDK="${NDK%/}"
fi
BT=$(ls -d "$SDK"/build-tools/*/ 2>/dev/null | sort -V | tail -1 || true)
BT="${BT%/}"
PLATFORM="$SDK/platforms/android-35/android.jar"
[[ -f "$PLATFORM" ]] || { echo "error: platform jar missing: $PLATFORM (install with sdkmanager 'platforms;android-35')" >&2; exit 1; }
[[ -x "$BT/aapt2" ]] || { echo "error: aapt2 not found in $BT" >&2; exit 1; }

# Host triple for the NDK prebuilt dir (darwin on macOS, linux on Linux runners).
case "$(uname -s)" in
  Darwin) HOST_DIR=darwin-x86_64 ;;
  Linux)  HOST_DIR=linux-x86_64 ;;
  *) echo "error: unsupported host $(uname -s)" >&2; exit 1 ;;
esac
CLANG_DIR="$NDK/toolchains/llvm/prebuilt/$HOST_DIR/bin"
[[ -x "$CLANG_DIR/aarch64-linux-android30-clang" ]] \
  || { echo "error: NDK clang not found under $CLANG_DIR" >&2; exit 1; }

# .cargo/config.toml pins a machine-local clang; env vars take precedence,
# which is what makes this script work on CI runners.
export PATH="$CLANG_DIR:$PATH"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CLANG_DIR/aarch64-linux-android30-clang"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_AR="$CLANG_DIR/llvm-ar"
export CC_aarch64_linux_android="$CLANG_DIR/aarch64-linux-android30-clang"
export AR_aarch64_linux_android="$CLANG_DIR/llvm-ar"

echo ">> cargo build hs-mobile (aarch64-linux-android)"
CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-false}" \
  cargo build --release -p hs-mobile --target aarch64-linux-android
SO=target/aarch64-linux-android/release/libhs_mobile.so
[[ -f "$SO" ]] || { echo "error: $SO missing after build" >&2; exit 1; }

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/stage/lib/arm64-v8a"
cp "$SO" "$TMP/stage/lib/arm64-v8a/libhs_mobile.so"

echo ">> javac + d8 OAuth trampoline (classes.dex)"
JAVA_HOME="${JAVA_HOME:-}"
if [[ -z "$JAVA_HOME" ]]; then
  JAVA_HOME="$(/usr/libexec/java_home 2>/dev/null || true)"
fi
JAVAC="${JAVA_HOME:+$JAVA_HOME/bin/}javac"
command -v "$JAVAC" >/dev/null 2>&1 || command -v javac >/dev/null 2>&1 \
  || { echo "error: javac not found (set JAVA_HOME)" >&2; exit 1; }
command -v javac >/dev/null 2>&1 && [[ "$JAVAC" != */javac || -x "$JAVAC" ]] || JAVAC=javac
mkdir -p "$TMP/javac-out"
"$JAVAC" -source 8 -target 8 -cp "$PLATFORM" -d "$TMP/javac-out" tools/OAuthTrampoline.java
"$BT/d8" --lib "$PLATFORM" --output "$TMP/stage" "$TMP/javac-out/com/servepeak/hunterstory/OAuthTrampoline.class"

echo ">> aapt2 compile + link (manifest + icons)"
"$BT/aapt2" compile --dir android/res -o "$TMP/res.zip"
"$BT/aapt2" link -o "$TMP/unsigned.apk" -I "$PLATFORM" \
  --manifest android/AndroidManifest.xml \
  --auto-add-overlay \
  "$TMP/res.zip"

echo ">> insert .so + classes.dex, zipalign, debug-sign"
python3 - "$TMP/unsigned.apk" "$TMP/stage/lib/arm64-v8a/libhs_mobile.so" "$TMP/stage/classes.dex" "$TMP/withso.apk" <<'PY'
import sys, zipfile
src, so_path, dex_path, dst = sys.argv[1:5]
zin = zipfile.ZipFile(src)
zout = zipfile.ZipFile(dst, 'w', zipfile.ZIP_DEFLATED)
for item in zin.infolist():
    zout.writestr(item, zin.read(item.filename))
zout.write(so_path, 'lib/arm64-v8a/libhs_mobile.so')
zout.write(dex_path, 'classes.dex')
zout.close()
PY
"$BT/zipalign" -f 4 "$TMP/withso.apk" "$TMP/aligned.apk"
KEYSTORE="${ANDROID_KEYSTORE:-$HOME/.android/debug.keystore}"
if [[ ! -f "$KEYSTORE" ]]; then
  mkdir -p "$(dirname "$KEYSTORE")"
  keytool -genkeypair -v -keystore "$KEYSTORE" -storepass android -keypass android \
    -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 \
    -dname "CN=Android Debug,O=Android,C=US" >/dev/null 2>&1
fi
"$BT/apksigner" sign --ks "$KEYSTORE" --ks-pass pass:android --key-pass pass:android \
  --out "$OUT" "$TMP/aligned.apk"
"$BT/apksigner" verify "$OUT"
echo "ok: $OUT ($(du -h "$OUT" | cut -f1))"
