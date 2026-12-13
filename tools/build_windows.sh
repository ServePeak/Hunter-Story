#!/usr/bin/env bash
# Cross-build the Windows exe (GNU target) from macOS/Linux.
# The asset pack is compiled into the exe (include_bytes! in hs-assets),
# so the exe is fully self-contained - no assets/ folder, no zip.
#
#   tools/build_windows.sh [out.exe]   (default: HunterStory.exe)
#
# Needs x86_64-w64-mingw32-gcc on PATH (see .cargo/config.toml).
# On a real Windows runner, CI builds the MSVC target instead - see
# .github/workflows/release.yml.
set -euo pipefail
cd "$(dirname "$0")/.."

OUT="${1:-HunterStory.exe}"
command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1 \
  || { echo "error: x86_64-w64-mingw32-gcc not on PATH" >&2; exit 1; }

echo ">> cargo build hs-app (x86_64-pc-windows-gnu)"
CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-false}" \
  cargo build --release -p hs-app --target x86_64-pc-windows-gnu
EXE=target/x86_64-pc-windows-gnu/release/HunterStory.exe
[[ -f "$EXE" ]] || { echo "error: $EXE missing after build" >&2; exit 1; }

cp "$EXE" "$OUT"
echo "ok: $OUT ($(du -h "$OUT" | cut -f1), single self-contained exe)"
