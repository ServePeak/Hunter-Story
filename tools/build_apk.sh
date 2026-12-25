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

echo ">> javac + d8 OAuth helper + Play-services auth (classes.dex)"
JAVA_HOME="${JAVA_HOME:-}"
if [[ -z "$JAVA_HOME" ]]; then
  JAVA_HOME="$(/usr/libexec/java_home 2>/dev/null || true)"
fi
JAVAC="${JAVA_HOME:+$JAVA_HOME/bin/}javac"
command -v "$JAVAC" >/dev/null 2>&1 || command -v javac >/dev/null 2>&1 \
  || { echo "error: javac not found (set JAVA_HOME)" >&2; exit 1; }
command -v javac >/dev/null 2>&1 && [[ "$JAVAC" != */javac || -x "$JAVAC" ]] || JAVAC=javac
# Native Google sign-in needs Play-services AuthorizationClient at
# runtime (Google rejects custom-scheme/loopback browser redirects
# for Android clients). Download the pinned GMS auth AAR closure +
# the androidx jars its classes reference, dex helper + libraries
# together into one classes.dex. Set HS_GMS_DEX_CACHE to a prefilled
DEX="$TMP/stage/classes.dex"
# AARs are needed in BOTH cases: classes for the dex, and res/ always
# (Play-services resolves its strings/drawables from the APP package
# resources at runtime; missing them fails AuthorizationClient).
MAVEN="https://dl.google.com/dl/android/maven2"
CENTRAL="https://repo1.maven.org/maven2"
download_aar() { # <group.path> <artifact> <version>
  local dest="$TMP/gms/$2-$3"
  mkdir -p "$dest"
  curl -fsSL -m 120 -o "$dest/pkg.aar" "$MAVEN/$1/$2/$3/$2-$3.aar"
  unzip -o -q "$dest/pkg.aar" -d "$dest"
}
download_jar() { # <destfile> <url>
  curl -fsSL -m 120 -o "$1" "$2"
}
# Pinned closure verified warning-free through d8 (only JVM-only
# kotlin-stdlib types remain undexed, never loaded on Android).
download_aar com/google/android/gms play-services-auth 22.0.0
download_aar com/google/android/gms play-services-auth-base 18.3.4
download_aar com/google/android/gms play-services-base 18.11.1
download_aar com/google/android/gms play-services-basement 18.12.1
download_aar com/google/android/gms play-services-tasks 18.4.1
download_aar androidx/fragment fragment 1.5.7
download_aar androidx/core core 1.12.0
download_aar androidx/loader loader 1.1.0
download_aar androidx/activity activity 1.8.0
download_aar androidx/lifecycle lifecycle-viewmodel 2.6.2
download_aar androidx/lifecycle lifecycle-livedata-core 2.6.2
download_aar androidx/lifecycle lifecycle-runtime 2.6.2
download_aar androidx/savedstate savedstate 1.2.1
download_aar androidx/versionedparcelable versionedparcelable 1.1.1
download_aar androidx/viewpager viewpager 1.0.0
download_aar androidx/customview customview 1.1.0
download_jar "$TMP/gms/collection-jvm.jar" "$MAVEN/androidx/collection/collection-jvm/1.3.0/collection-jvm-1.3.0.jar"
download_jar "$TMP/gms/lifecycle-common.jar" "$MAVEN/androidx/lifecycle/lifecycle-common/2.6.2/lifecycle-common-2.6.2.jar"
download_jar "$TMP/gms/arch-core.jar" "$MAVEN/androidx/arch/core/core-common/2.2.0/core-common-2.2.0.jar"
download_jar "$TMP/gms/androidx-annotation.jar" "$MAVEN/androidx/annotation/annotation/1.7.1/annotation-1.7.1.jar"
download_jar "$TMP/gms/kotlin-stdlib.jar" "$CENTRAL/org/jetbrains/kotlin/kotlin-stdlib/1.9.24/kotlin-stdlib-1.9.24.jar"
download_jar "$TMP/gms/kotlinx-coroutines.jar" "$CENTRAL/org/jetbrains/kotlinx/kotlinx-coroutines-core-jvm/1.7.3/kotlinx-coroutines-core-jvm-1.7.3.jar"
# Resources FIRST (code dexes against them): GMS/androidx classes
# resolve R.* ints from the APP package at runtime. Link every
# AAR's res/ into our table, then generate R.java for each library
# package (--extra-packages) so d8 inlines OUR ids, not the AAR
# build ids (wrong ids -> NotFoundException in
# GooglePlayServicesUtil.isGooglePlayServicesAvailable).
echo ">> aapt2 compile + link (manifest + icons + GMS resources, R.java)"
"$BT/aapt2" compile --dir android/res -o "$TMP/res.zip"
for d in "$TMP"/gms/*/; do
  [[ -d "$d/res" ]] || continue
  "$BT/aapt2" compile --dir "$d/res" -o "$TMP/$(basename "$d").zip"
done
EXTRA_PKGS=""
for d in "$TMP"/gms/*/; do
  [[ -f "$d/AndroidManifest.xml" ]] || continue
  pkg=$(sed -n 's/.*package="\([^"]*\)".*/\1/p' "$d/AndroidManifest.xml" | head -1)
  [[ -n "$pkg" ]] && EXTRA_PKGS="$EXTRA_PKGS --extra-packages $pkg"
done
mkdir -p "$TMP/rgen"
# shellcheck disable=SC2086
"$BT/aapt2" link -o "$TMP/unsigned.apk" -I "$PLATFORM" \
  --manifest android/AndroidManifest.xml \
  --auto-add-overlay \
  --java "$TMP/rgen" \
  $EXTRA_PKGS \
  "$TMP"/*.zip
GMS_CP="$PLATFORM"
for d in "$TMP"/gms/*/classes.jar "$TMP"/gms/*.jar; do GMS_CP="$GMS_CP:$d"; done
mkdir -p "$TMP/javac-out"
"$JAVAC" -source 8 -target 8 -cp "$GMS_CP" -d "$TMP/javac-out" tools/OAuthHelper.java tools/HunterActivity.java
find "$TMP/rgen" -name 'R.java' -print0 | xargs -0 "$JAVAC" -source 8 -target 8 -cp "$PLATFORM" -d "$TMP/javac-out"
HELPER_CLASSES=$(find "$TMP/javac-out" -name '*.class')
mkdir -p "$TMP/dexout"
# generated R classes go on the d8 program path so R.* references
# resolve to our package ids (and the R classes ship in the dex)
"$BT/d8" --lib "$PLATFORM" --output "$TMP/dexout" $HELPER_CLASSES "$TMP"/gms/*/classes.jar "$TMP"/gms/*.jar
cp "$TMP/dexout/classes.dex" "$DEX"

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
