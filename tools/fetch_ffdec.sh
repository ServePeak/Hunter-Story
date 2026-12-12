#!/usr/bin/env bash
# Download FFDec (JPEXS Free Flash Decompiler) into tools/ffdec/.
# The vendored copy was removed from git (cont911) to keep the repo
# small; analysis/ inputs in this repo were produced with it.
# Usage: tools/fetch_ffdec.sh [version]   (default: 26.6.0)
set -euo pipefail
VERSION="${1:-26.6.0}"
cd "$(dirname "$0")"
URL="https://github.com/jindrapetrik/jpexs-decompiler/releases/download/version${VERSION}/ffdec_${VERSION}.zip"
echo "Fetching FFDec ${VERSION} from ${URL}"
curl -fL -o ffdec.zip.tmp "$URL"
rm -rf ffdec
unzip -q ffdec.zip.tmp -d .
mv ffdec.zip.tmp ffdec.zip
echo "FFDec ready in tools/ffdec/ (gitignored)."

# Regenerate the gitignored analysis dumps + hunter.xml (cont915):
# scripts feed gen_data.py; sprites feed pack.py; hunter.xml feeds
# pack.py (shape bounds) and tools/fidelity_audit.py.
mkdir -p analysis/ffdec_all analysis/ffdec_sprites
./ffdec/ffdec.sh -export script analysis/ffdec_all hunterstory.swf >/dev/null
./ffdec/ffdec.sh -export sprite,image,font analysis/ffdec_sprites hunterstory.swf >/dev/null || true
# hunter.xml: FFDec SWF dump (see ledger cont1 header).
./ffdec/ffdec.sh -dumpSWF hunterstory.swf > analysis/hunter.xml || true
echo "Regenerated analysis/ffdec_all, analysis/ffdec_sprites, analysis/hunter.xml."
