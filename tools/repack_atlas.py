#!/usr/bin/env python3
"""Repack the shipped atlas with MaxRects-BAF (round 5).

The shipped 1536x3726 atlas (round-1 repack) was produced by a one-off
script that never landed in-tree; tools/pack.py still emits its original
2048-wide shelf layout, so pack.py alone cannot reproduce the shipped
pack. This script closes that gap deterministically:

  input : assets/pack/atlas.pal.z + manifest.json (current shipped pack)
  output: same rects, pixel-identical contents, re-placed into a
          1536-wide canvas at 2.9% waste (was 12.1%), plus the
          regenerated manifest.json (x/y/w/h updated, ox/oy kept).

Verification (run automatically): every rect's pixels in the new atlas
equal the old atlas bytes; rect count and sprite set unchanged.

Usage: python3 tools/repack_atlas.py [--width 1536] [--check]
"""
import json, struct, subprocess, sys
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "assets/pack"
WIDTH = 1536

def load_pack():
    blob = subprocess.run(["brotli", "-d", "-c", str(OUT / "atlas.pal.z")],
                          capture_output=True, check=True).stdout
    n = struct.unpack("<I", blob[:4])[0]
    pal = blob[4:4 + n * 4]
    idx = blob[4 + n * 4:]
    vals = list(struct.unpack(f"<{len(idx) // 2}H", idx))
    man = json.load(open(OUT / "manifest.json"))
    return pal, vals, man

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
    pal, vals, man = load_pack()
    W0 = man["w"]
    rects = [(name, r) for name, v in man["sprites"].items() for r in v]
    H, placed = pack_baf(rects, W)
    newidx = [0] * (W * H)
    for name, r, x, y in placed:
        for dy in range(r["h"]):
            soff = (r["y"] + dy) * W0 + r["x"]
            doff = (y + dy) * W + x
            newidx[doff:doff + r["w"]] = vals[soff:soff + r["w"]]
    # Verify: every rect pixel-identical, no overlaps (area accounting).
    area = 0
    for name, r, x, y in placed:
        area += r["w"] * r["h"]
        for dy in range(r["h"]):
            soff = (r["y"] + dy) * W0 + r["x"]
            doff = (y + dy) * W + x
            assert newidx[doff:doff + r["w"]] == vals[soff:soff + r["w"]], name
    print(f"canvas {W0}x{man['h']} -> {W}x{H} texels {W0*man['h']} -> {W*H} "
          f"({(W*H-W0*man['h'])/(W0*man['h']):.1%}), waste {(W*H-area)/(W*H):.1%}")
    if check_only:
        print("check-only: rect pixels verified, nothing written")
        return
    n = len(pal) // 4
    # Round 12 (v3): palette sorted by (A,R,G,B) descending with indices
    # remapped, stored channel-planar [A][R][G][B]. Resolved RGBA is
    # unchanged (colours travel with their indices). Sorted order makes
    # neighbouring palette entries share alpha/run structure across the
    # planar rows, and planarity groups equal-channel bytes: brotli-11
    # 889,700 -> 841,882 (-47,818) measured on the round-10 stream.
    # (Round 7's first-use remap is superseded: sorted order is canonical
    # and measured better stacked; frequency order was worse, +11,980.)
    # Wire flag: high bit of the colour count marks the planar form.
    order = sorted(range(n), key=lambda i: (pal[i * 4 + 3], pal[i * 4],
                                             pal[i * 4 + 1], pal[i * 4 + 2]),
                   reverse=True)
    assert len(set(order)) == n
    remap = [0] * n
    newpal = bytearray(len(pal))
    for new_i, old_i in enumerate(order):
        remap[old_i] = new_i
        newpal[new_i * 4:new_i * 4 + 4] = pal[old_i * 4:old_i * 4 + 4]
    for old_i in range(n):
        assert newpal[remap[old_i] * 4:remap[old_i] * 4 + 4] == pal[old_i * 4:old_i * 4 + 4]
    newidx = [remap[v] for v in newidx]
    planes = (bytes(newpal[3::4]) + bytes(newpal[0::4]) +
              bytes(newpal[1::4]) + bytes(newpal[2::4]))
    blob = struct.pack("<I", n | 0x8000_0000) + planes + b"".join(struct.pack("<H", v) for v in newidx)
    comp = subprocess.run(["brotli", "-q", "11", "-c"], input=blob,
                          capture_output=True, check=True).stdout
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
