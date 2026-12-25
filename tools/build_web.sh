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
  cargo build --profile wasm-release -p hs-web --target wasm32-unknown-unknown
WASM=target/wasm32-unknown-unknown/wasm-release/hs_web.wasm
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
# Stamp the git short hash so the running build is identifiable.
python3 - "$DIST/index.html" <<'PYEOF'
import subprocess, sys
path = sys.argv[1]
try:
    ver = subprocess.check_output(["git", "rev-parse", "--short", "HEAD"], text=True).strip()
except Exception:
    ver = "unknown"
text = open(path).read()
open(path, "w").write(text.replace("__HS_VERSION__", ver))
PYEOF
cp web/icon.png "$DIST/icon.png"
cp assets/pack/arial_full.ttf assets/pack/arial_bold.ttf "$DIST/"
echo "ok: $DIST ($(du -sh "$DIST" | cut -f1))"

# Web is the one platform that ships multiple loose files, so zip them into
# a single download (unzipped folder contents = the dist/ tree).
ZIP="HunterStory-web.zip"
python3 - "$DIST" "$ZIP" <<'PYEOF'
import os, sys, zipfile
dist, dst = sys.argv[1:3]
# LZMA (method 14): 1,661,975 vs deflated 1,802,188 on the round-3 dist
# (-140KB); every unzip implementation handles it. Entries sorted with a
# fixed timestamp so the zip is byte-reproducible for the same dist/.
import zipfile as _zf
with zipfile.ZipFile(dst, 'w', zipfile.ZIP_LZMA) as z:
    for root, _dirs, files in sorted(os.walk(dist)):
        for f in sorted(files):
            full = os.path.join(root, f)
            info = _zf.ZipInfo(os.path.relpath(full, dist), date_time=(2020, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_LZMA
            info.external_attr = 0o644 << 16
            z.writestr(info, open(full, 'rb').read())
PYEOF
echo "ok: $ZIP ($(du -h "$ZIP" | cut -f1))"
