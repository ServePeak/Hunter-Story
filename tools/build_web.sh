#!/usr/bin/env bash
# Build the web bundle (dist/) for hs-web.
#
#   tools/build_web.sh [dist-dir]
#
# Needs wasm-bindgen CLI matching the crate version in Cargo.lock
# (installed on PATH locally, or via taiki-e/install-action in CI).
# .cargo/config.toml enables +simd128, which wasm-bindgen passes through.
set -euo pipefail
cd "$(dirname "$0")/.."

DIST="${1:-dist}"
command -v wasm-bindgen >/dev/null 2>&1 \
  || { echo "error: wasm-bindgen not on PATH (cargo install wasm-bindgen-cli)" >&2; exit 1; }

echo ">> cargo build hs-web (wasm32-unknown-unknown)"
CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-false}" \
  cargo build --release -p hs-web --target wasm32-unknown-unknown
WASM=target/wasm32-unknown-unknown/release/hs_web.wasm
[[ -f "$WASM" ]] || { echo "error: $WASM missing after build" >&2; exit 1; }

echo ">> wasm-bindgen -> $DIST"
mkdir -p "$DIST"
wasm-bindgen --target web --no-typescript --out-dir "$DIST" --out-name hs_web "$WASM"
cp web/index.html "$DIST/index.html"
# Stamp the Google OAuth Web client id (public identifier, not a secret)
# into index.html; empty when HS_GOOGLE_CLIENT_ID is unset.
python3 - "$DIST/index.html" <<'PYEOF'
import os, sys
path = sys.argv[1]
cid = os.environ.get("HS_GOOGLE_CLIENT_ID", "").replace("\\", "").replace('"', "").strip()
text = open(path).read()
open(path, "w").write(text.replace("__HS_GOOGLE_CLIENT_ID_VALUE__", cid))
PYEOF
cp web/icon.png "$DIST/icon.png"
echo "ok: $DIST ($(du -sh "$DIST" | cut -f1))"

# Web is the one platform that ships multiple loose files, so zip them into
# a single download (unzipped folder contents = the dist/ tree).
ZIP="HunterStory-web.zip"
python3 - "$DIST" "$ZIP" <<'PYEOF'
import os, sys, zipfile
dist, dst = sys.argv[1:3]
with zipfile.ZipFile(dst, 'w', zipfile.ZIP_DEFLATED) as z:
    for root, _dirs, files in os.walk(dist):
        for f in files:
            full = os.path.join(root, f)
            z.write(full, os.path.relpath(full, dist))
PYEOF
echo "ok: $ZIP ($(du -h "$ZIP" | cut -f1))"
