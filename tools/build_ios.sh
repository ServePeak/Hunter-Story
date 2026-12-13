#!/usr/bin/env bash
# Build an unsigned HunterStory.app for iOS (device or simulator) and zip it
# as an installable Payload/ bundle, without Xcode project files.
#
#   tools/build_ios.sh [device|sim] [out.zip]
#
# The Rust binary is the executable: winit calls UIApplicationMain from
# run_app(), and rustc's std provides main() on iOS. Assets are embedded via
# include_bytes! (hs-assets), so the .app folder needs no resource files
# beyond Info.plist, the compiled asset catalog, and the launch storyboard.
# The result is UNSIGNed-by-team (ad-hoc): run it in the Simulator directly,
# or re-sign/open in Xcode signed with your own team for a physical device.
# Requires the Xcode toolchain (xcrun/actool/ibtool) — GitHub's macos
# runners have it; a plain Mac without Xcode cannot link iOS binaries.
set -euo pipefail
cd "$(dirname "$0")/.."

MODE="${1:-device}"
OUT="${2:-HunterStory-ios-${MODE}.zip}"
case "$MODE" in
  device) TARGET=aarch64-apple-ios;        SDK=iphoneos;       PLATFORM=iphoneos ;;
  sim)    TARGET=aarch64-apple-ios-sim;    SDK=iphonesimulator; PLATFORM=iphonesimulator ;;
  *) echo "error: mode must be device|sim" >&2; exit 1 ;;
esac
DEPLOY="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"
BUNDLE_ID="${PRODUCT_BUNDLE_IDENTIFIER:-com.servepeak.hunterstory}"
VERSION="${MARKETING_VERSION:-1.0.0}"
BUILD="${CURRENT_PROJECT_VERSION:-1}"

xcrun --sdk "$SDK" --find actool >/dev/null 2>&1 \
  || { echo "error: Xcode toolchain not found for SDK $SDK (xcrun --sdk $SDK)" >&2; exit 1; }

echo ">> cargo build hs-app ($TARGET)"
# rustc's default iOS deployment target (10.0) mismatches C deps (mimalloc)
# built against the current SDK - align the link target with $DEPLOY.
export IPHONEOS_DEPLOYMENT_TARGET="$DEPLOY"
CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-false}" \
  cargo build --release -p hs-app --target "$TARGET"
BIN="target/$TARGET/release/HunterStory"
[[ -f "$BIN" ]] || { echo "error: $BIN missing after build" >&2; exit 1; }

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
APP="$TMP/Payload/HunterStory.app"
mkdir -p "$APP"

echo ">> assemble $APP"
cp "$BIN" "$APP/HunterStory"
chmod +x "$APP/HunterStory"
sed -e "s/\$(EXECUTABLE_NAME)/HunterStory/g" \
    -e "s/\$(PRODUCT_BUNDLE_IDENTIFIER)/$BUNDLE_ID/g" \
    -e "s/\$(PRODUCT_NAME)/HunterStory/g" \
    -e "s/\$(MARKETING_VERSION)/$VERSION/g" \
    -e "s/\$(CURRENT_PROJECT_VERSION)/$BUILD/g" \
    packaging/ios/Info.plist > "$APP/Info.plist"

echo ">> actool (AppIcon catalog) + ibtool (LaunchScreen)"
xcrun actool --compile "$APP" --platform "$PLATFORM" \
  --minimum-deployment-target "$DEPLOY" \
  --app-icon AppIcon --output-format xml1 \
  packaging/ios/AppIcon.appiconset >/dev/null
xcrun ibtool --compile "$APP/LaunchScreen.nib" \
  --sdk "$SDK" --minimum-deployment-target "$DEPLOY" \
  packaging/ios/LaunchScreen.storyboard

echo ">> codesign ad-hoc (unsigned team; re-sign for device install)"
codesign -s - --force "$APP" >/dev/null 2>&1 || true

echo ">> zip $OUT"
rm -f "$OUT"
(cd "$TMP" && zip -qr "$OLDPWD/$OUT" Payload)
echo "ok: $OUT ($(du -h "$OUT" | cut -f1), mode=$MODE target=$TARGET)"
