#!/usr/bin/env bash
# Build HunterStory.app for macOS (Intel or Apple Silicon).
#
#   tools/build_macos.sh [x86_64-apple-darwin|aarch64-apple-darwin] [out.app]
#
# Defaults: host arch, ./HunterStory.app. The pack is compiled into the binary
# (include_bytes! in hs-assets), so the .app carries no asset files - it is
# one self-contained bundle. Codesigns ad-hoc
# unless CODESIGN_IDENTITY is set (e.g. a Developer ID for notarization).
set -euo pipefail
cd "$(dirname "$0")/.."

TARGET="${1:-$(rustc -vV | sed -n 's/host: //p')}"
APP="${2:-HunterStory.app}"
case "$TARGET" in
  x86_64-apple-darwin|aarch64-apple-darwin) ;;
  *) echo "error: unsupported macOS target: $TARGET" >&2; exit 1 ;;
esac

echo ">> cargo build hs-app ($TARGET)"
CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-false}" \
  cargo build --release -p hs-app --target "$TARGET"
BIN="target/$TARGET/release/HunterStory"
[[ -f "$BIN" ]] || { echo "error: $BIN missing after build" >&2; exit 1; }

echo ">> assemble $APP"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/HunterStory"
cp packaging/macos/Info.plist "$APP/Contents/Info.plist"
cp packaging/macos/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"

IDENTITY="${CODESIGN_IDENTITY:--}"
echo ">> codesign ($IDENTITY)"
codesign -s "$IDENTITY" --force --deep "$APP"
codesign --verify "$APP"
echo "ok: $APP (target $TARGET, $(du -sh "$APP" | cut -f1))"
