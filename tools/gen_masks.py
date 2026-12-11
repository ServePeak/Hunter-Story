#!/usr/bin/env python3
"""Regenerate crates/hs-core/src/monster_masks.bin from assets/pack (atlas+manifest).
Format: u32 n_links; per link: u8 namelen, name, u8 nframes; per frame: i32 w,h,ox20,oy20 (twips), u32 off, u32 len;
then bitpacked alpha rows (alpha>20, MSB first) for all frames concatenated."""
import json, struct, re, pathlib
from PIL import Image

man = json.load(open("assets/pack/manifest.json"))
atlas = Image.open("assets/pack/atlas.png").convert("RGBA")
px = atlas.load()
data = open("crates/hs-core/src/data_generated.rs").read()
links = sorted(set(re.findall(r'link: "(\w+)"', data)))
blob = bytearray()
index = []
for link in links:
    if link not in man["sprites"]:
        continue
    frames = []
    for r in man["sprites"][link]:
        w, h = r["w"], r["h"]
        rowb = (w + 7) // 8
        by = bytearray(rowb * h)
        for y in range(h):
            for x in range(w):
                if px[r["x"] + x, r["y"] + y][3] > 20:
                    by[y * rowb + (x >> 3)] |= 0x80 >> (x & 7)
        off = len(blob)
        blob += by
        frames.append((w, h, int(round(r["ox"]*20)), int(round(r["oy"]*20)), off, len(by)))  # twips (1/20 px), matches SWF RECT precision
    index.append((link, frames))
out = bytearray(struct.pack("<I", len(index)))
for link, frames in index:
    out += struct.pack("<B", len(link)) + link.encode() + struct.pack("<B", len(frames))
    for (w, h, ox, oy, off, ln) in frames:
        out += struct.pack("<iiiiII", w, h, ox, oy, off, ln)
out += blob
pathlib.Path("crates/hs-core/src/monster_masks.bin").write_bytes(bytes(out))
print(f"masks: {len(index)} links, {len(out)} bytes")
