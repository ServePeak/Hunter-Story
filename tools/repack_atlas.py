#!/usr/bin/env python3
"""Repack the shipped atlas with MaxRects-BAF (round 5).

The shipped 1536-wide atlas was produced from pack.py's original 2048-wide
shelf layout; pack.py alone cannot reproduce it.  This script closes that
gap deterministically:

  input : assets/pack/atlas.pal.z + manifest.json (current shipped pack)
  output: same rects, pixel-identical contents, re-placed into a
          1536-wide canvas at 2.9% waste, encoded in the block format
          (v4, tools/atlas_blocks.py) and brotli'd with lgwin 18, plus
          the regenerated manifest.json (x/y/w/h updated, ox/oy kept).

Verification (run automatically): every rect's pixels in the new atlas
equal the old atlas bytes; rect count and sprite set unchanged.

Usage: python3 tools/repack_atlas.py [--width 1536] [--check]
"""
import array
import json
import sys
from pathlib import Path

import atlas_blocks

OUT = Path(__file__).resolve().parent.parent / "assets/pack"
WIDTH = 1536


def load_pack():
    raw, w, h = atlas_blocks.load_pack_blob()
    man = json.load(open(OUT / "manifest.json"))
    return atlas_blocks.read_rgba(raw, w, h), man


def pack_baf(rects, W):
    free = [[0, 0, W, 10 ** 9]]
    placed = []
    for name, r in sorted(rects, key=lambda nr: -(nr[1]["w"] * nr[1]["h"])):
        rw, rh = r["w"], r["h"]
        best = None
        for (fx, fy, fw, fh) in free:
            if rw > fw or rh > fh:
                continue
            score = ((fw - rw) * rh + (fh - rh) * rw if fh < 10 ** 8 else 10 ** 18, fy, fx)  # BAF waste
            if best is None or score < best[0]:
                best = (score, fx, fy)
        assert best is not None, f"no fit for {name}"
        _, x, y = best
        placed.append((name, r, x, y))
        newfree = []
        for (fx, fy, fw, fh) in free:
            if x >= fx + fw or x + rw <= fx or y >= fy + fh or y + rh <= fy:
                newfree.append([fx, fy, fw, fh]); continue
            if x > fx: newfree.append([fx, fy, x - fx, fh])
            if x + rw < fx + fw: newfree.append([x + rw, fy, fx + fw - (x + rw), fh])
            if y > fy: newfree.append([fx, fy, fw, y - fy])
            if y + rh < fy + fh: newfree.append([fx, y + rh, fw, fy + fh - (y + rh)])
        free = []
        for i, a in enumerate(newfree):
            if any(i != j and b[0] <= a[0] and b[1] <= a[1]
                   and b[0] + b[2] >= a[0] + a[2] and b[1] + b[3] >= a[1] + a[3]
                   for j, b in enumerate(newfree)):
                continue
            free.append(a)
    H = max(y + r["h"] for _, r, x, y in placed)
    return H, placed


def main():
    check_only = "--check" in sys.argv
    W = WIDTH
    for a in sys.argv:
        if a.startswith("--width="):
            W = int(a.split("=")[1])
    colors, man = load_pack()
    W0 = man["w"]
    rects = [(name, r) for name, v in man["sprites"].items() for r in v]
    H, placed = pack_baf(rects, W)
    new = array.array("I", [0]) * (W * H)
    for name, r, x, y in placed:
        for dy in range(r["h"]):
            soff = (r["y"] + dy) * W0 + r["x"]
            doff = (y + dy) * W + x
            new[doff:doff + r["w"]] = colors[soff:soff + r["w"]]
    # Verify: every rect pixel-identical, no overlaps (area accounting).
    area = 0
    for name, r, x, y in placed:
        area += r["w"] * r["h"]
        for dy in range(r["h"]):
            soff = (r["y"] + dy) * W0 + r["x"]
            doff = (y + dy) * W + x
            assert new[doff:doff + r["w"]] == colors[soff:soff + r["w"]], name
    print(f"canvas {W0}x{man['h']} -> {W}x{H} texels {W0*man['h']} -> {W*H} "
          f"({(W*H-W0*man['h'])/(W0*man['h']):.1%}), waste {(W*H-area)/(W*H):.1%}")
    if check_only:
        print("check-only: rect pixels verified, nothing written")
        return
    blob = atlas_blocks.encode_blocks(new, W, H)
    assert atlas_blocks.decode_blocks(blob, W, H) == new, "block round-trip mismatch"
    comp = atlas_blocks._brotli_compress(blob)
    (OUT / "atlas.pal.z").write_bytes(comp)
    newman = {"w": W, "h": H, "sprites": {}}
    for name, r, x, y in placed:
        nr = dict(r); nr["x"] = x; nr["y"] = y
        newman["sprites"].setdefault(name, []).append(nr)
    for v in newman["sprites"].values():
        v.sort(key=lambda r: r["frame"])
    (OUT / "manifest.json").write_text(
        json.dumps(newman, separators=(",", ":")))
    print(f"wrote atlas.pal.z ({len(comp)}B) + manifest.json")


if __name__ == "__main__":
    main()
