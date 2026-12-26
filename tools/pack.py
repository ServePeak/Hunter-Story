#!/usr/bin/env python3
"""Shelf-pack FFDec sprite frames into atlas.png + manifest.json (shared by all shells).

Frames 1..17 come from the clean SVG renders (/tmp/ffdec_frames_svg/*.clean.png,
see docs/FINDING_LEDGER.md) — FFDec's PNG frame export composites glyphs wrong.
Sprites keep FFDec PNGs, but each rect records the SWF registration offset
(ox, oy): FFDec canvases are padded/cropped relative to sprite bounds, so
placing (x - ox, y - oy) at SWF (x, y) reproduces the original. Offsets are
computed from analysis/hunter.xml shape bounds: opaque bbox of the PNG is
aligned to the bounds box (both are 1x in SWF units for every packed sprite).
Offsets use the FFDec canvas-origin model (cont433/434): exact-size canvases
origin at union-bounds min; oversized canvases use the containment estimator.
"""
import os, json, shutil, sys
import xml.etree.ElementTree as ET
from PIL import Image

# cont952: filter-none PNG writer for the atlas. Pillow ignores filter=0
# (verified: byte-identical to its adaptive output), and Paeth unfiltering
# costs ~35ms of the ~95ms atlas decode in the png crate while the thicker
# filtered stream also compresses worse on this atlas (1.56MiB adaptive vs
# 1.23MiB none+zlib9; decode 93ms -> 61ms measured). Byte-identical pixels;
# only the deflate encoding changes. Stdlib zlib/struct/binascii only.
import struct as _struct, zlib as _zlib, binascii as _binascii
def _png_chunk(_typ, _data):
    return _struct.pack(">I", len(_data)) + _typ + _data + _struct.pack(
        ">I", _binascii.crc32(_typ + _data) & 0xFFFFFFFF)
def save_png_none(im, path):
    w, h = im.size; raw = im.tobytes(); stride = w * 4
    stream = bytearray()
    for y in range(h):
        stream.append(0); stream += raw[y * stride:(y + 1) * stride]
    comp = _zlib.compress(bytes(stream), 9)
    png = (b"\x89PNG\r\n\x1a\n"
           + _png_chunk(b"IHDR", _struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
           + _png_chunk(b"IDAT", comp) + _png_chunk(b"IEND", b""))
    open(path, "wb").write(png)

def save_palette_z(im, path):
    """Palette form of the atlas: zlib([u32 ncolors LE][ncolors*RGBA][u16 index LE per texel]).

    Colours are exact (no quantisation); embedded builds store 2 bytes/texel
    in RAM instead of 4. Deterministic: colours in first-seen row-major order.
    """
    w, h = im.size; raw = im.tobytes()
    table = []; index_of = {}; idx = bytearray()
    for i in range(0, len(raw), 4):
        key = raw[i:i+4]
        c = index_of.get(key)
        if c is None:
            c = len(table); index_of[key] = c; table.append(key)
        idx += _struct.pack("<H", c)
    blob = _struct.pack("<I", len(table)) + b"".join(table) + bytes(idx)
    # brotli q11 (round-2): 881,111 B vs zlib-9 1,136,278 B on the shipped
    # blob, same raw stream. brotli-decompressor (pure Rust) decodes it in
    # hs-assets; the zlib branch remains for legacy packs (0x78 sniff).
    # Falls back to zlib-9 when the brotli CLI/module is unavailable.
    try:
        import subprocess as _sp
        # lgwin 18 (256KB window): the decoder's ring buffer is sized from the
        # stream header, so lgwin 24 (default) makes brotli-decompressor mmap a
        # 16MB window during load; freed but resident it cost ~10MB RSS. Same
        # raw stream, byte-identical decode (verified), 872,855 B vs 841,686 B.
        # Frames/packmeta blobs are small enough that their default windows
        # never exceed 4MB, so only the atlas needs this.
        open(path, "wb").write(_sp.run(["brotli", "-q", "11", "--lgwin=18", "-c"], input=blob, capture_output=True, check=True).stdout)
    except Exception:
        open(path, "wb").write(_zlib.compress(blob, 9))

SRC = "analysis/ffdec_sprites"
OUT = "assets/pack"
CLEAN = "/tmp/ffdec_frames_svg"
os.makedirs(OUT, exist_ok=True)
exports = json.load(open("analysis/exports.json"))["nul"]  # chid(str) -> linkid
chid_by_link = {v: int(k) for k, v in exports.items()}

# --- SWF bounds per character id (twips/20 = px) ---
_root = ET.parse("analysis/hunter.xml").getroot()
_items = list(_root.find("tags"))
_byid = {}
for _it in _items:
    for _k in ("spriteId", "shapeId", "buttonId", "characterID"):
        _v = _it.get(_k)
        if _v:
            _byid.setdefault(int(_v), _it)

def _fc(el, name):
    for c in list(el):
        if c.tag == name:
            return c
    return None

def char_bounds(cid, depth=0):
    it = _byid.get(cid)
    if it is None or depth > 8:
        return None
    t = it.get("type", "")
    if "Shape" in t:
        sb = _fc(it, "shapeBounds")
        if sb is None:
            return None
        return (int(sb.get("Xmin")) / 20, int(sb.get("Ymin")) / 20,
                int(sb.get("Xmax")) / 20, int(sb.get("Ymax")) / 20)
    if t in ("DefineSpriteTag", "DefineButton2Tag"):
        box = None
        st = _fc(it, "subTags")
        for sub in (list(st) if st is not None else []):
            if sub.get("type") not in ("PlaceObject2Tag", "DefineButtonCharacterTag"):
                continue
            m = _fc(sub, "matrix")
            tx = ty = 0.0; sx = sy = 1.0
            if m is not None:
                tx = int(m.get("translateX") or 0) / 20; ty = int(m.get("translateY") or 0) / 20
                sx = float(m.get("scaleX") or 1); sy = float(m.get("scaleY") or 1)
            b = char_bounds(int(sub.get("characterId") or 0), depth + 1)
            if b:
                x0, x1 = sorted((tx + b[0] * sx, tx + b[2] * sx))
                y0, y1 = sorted((ty + b[1] * sy, ty + b[3] * sy))
                nb = (x0, y0, x1, y1)
                box = nb if box is None else (min(box[0], nb[0]), min(box[1], nb[1]),
                                              max(box[2], nb[2]), max(box[3], nb[3]))
            # no break: FFDec export canvases use all-frames union bounds (cont433)
        return box
    return None

def _place_box(cid, m):
    tx = ty = 0.0; sx = sy = 1.0
    if m is not None:
        tx = int(m.get("translateX") or 0) / 20; ty = int(m.get("translateY") or 0) / 20
        sx = float(m.get("scaleX") or 1); sy = float(m.get("scaleY") or 1)
    b = char_bounds(cid)
    if not b:
        return None
    x0, x1 = sorted((tx + b[0] * sx, tx + b[2] * sx))
    y0, y1 = sorted((ty + b[1] * sy, ty + b[3] * sy))
    return (x0, y0, x1, y1)

def char_frame_bounds(cid, want):
    """Bounds of sprite cid's content at frame `want` (1-based), depth-persistence aware."""
    it = _byid.get(cid)
    if it is None:
        return None
    st = _fc(it, "subTags")
    placed = {}
    f = 1
    def compute():
        box = None
        for c2, m in placed.values():
            nb = _place_box(c2, m)
            if nb:
                box = nb if box is None else (min(box[0], nb[0]), min(box[1], nb[1]), max(box[2], nb[2]), max(box[3], nb[3]))
        return box
    for sub in (list(st) if st is not None else []):
        t = sub.get("type", "")
        if t == "ShowFrameTag":
            if f == want:
                return compute()
            f += 1
        elif t == "PlaceObject2Tag":
            placed[int(sub.get("depth"))] = (int(sub.get("characterId") or 0), _fc(sub, "matrix"))
        elif t == "RemoveObject2Tag":
            placed.pop(int(sub.get("depth")), None)
    return compute()

def opaque_bbox(im):
    w, h = im.size
    minx, miny, maxx, maxy = w, h, -1, -1
    px = im.load()
    for y in range(h):
        for x in range(w):
            if px[x, y][3] > 20:
                if x < minx: minx = x
                if x > maxx: maxx = x
                if y < miny: miny = y
                if y > maxy: maxy = y
    return (minx, miny, maxx, maxy)

def frames_of(chid):
    d = f"{SRC}/sprites/DefineSprite_{chid}_{exports[str(chid)]}" if str(chid) in exports else f"{SRC}/sprites/DefineSprite_{chid}"
    if os.path.isdir(d):
        fs = sorted((f for f in os.listdir(d) if f.endswith(".png")), key=lambda s: int(s[:-4]))
        return [(f, Image.open(os.path.join(d, f)).convert("RGBA")) for f in fs]
    return []

sprites = {}  # name -> [(Image, ox, oy)]
for chid_s, link in exports.items():
    if link in ("realzakumarm", "truezakumarm", "whitepang"):
        continue  # cont915: cont104 dead (arms baked in parents; whitepang unlinked)
    fr = frames_of(int(chid_s))
    if fr:
        sprites[link] = fr
# named sprites: (name, chid) — monsters/damage already covered via exports
# cont915: minfo/event/expbar/badgeunit/damagelo dropped from the shelf pack
# (cont104: containers drawn manually, never blitted; badgeicon crops below
# still read 1600 PNGs directly from the FFDec export).
for name, chid in [("hunter", 1406), ("arrow", 1172), ("marker_now", 1418),
                   ("grade", 1190), ("tabs", 1237),
                   ("skillgrid", 1331), ("skillinfo", 1304), ("arrowtype", 1414),
                   ("shottype", 1415), ("burst", 1440)]:
    fr = frames_of(chid)
    if fr:
        if name == "arrowtype":
            # 1414 f2-5 exports bake 1413 initialText "66" (canvas x19..29,y18..31);
            # erase glyph blobs disconnected from the tier icon (cont481).
            cleaned = []
            for fname, im0 in fr:
                im = im0.copy()
                if fname != "1.png":
                    w, h = im.size
                    px = im.load()
                    x0, x1, y0, y1 = 20, min(w, 50), 16, min(h, 34)
                    ink = [[px[x, y][3] > 20 for x in range(x0, x1)] for y in range(y0, y1)]
                    seen = [[False] * (x1 - x0) for _ in range(y1 - y0)]
                    stack = [(yy, xx) for yy in range(y1 - y0) for xx in (0, 1) if ink[yy][xx]]
                    for yy, xx in stack: seen[yy][xx] = True
                    while stack:
                        yy, xx = stack.pop()
                        for dy, dx in ((1, 0), (-1, 0), (0, 1), (0, -1)):
                            ny, nx = yy + dy, xx + dx
                            if 0 <= ny < (y1 - y0) and 0 <= nx < (x1 - x0) and ink[ny][nx] and not seen[ny][nx]:
                                seen[ny][nx] = True; stack.append((ny, nx))
                    for yy in range(y1 - y0):
                        for xx in range(x1 - x0):
                            if ink[yy][xx] and not seen[yy][xx]:
                                px[x0 + xx, y0 + yy] = (0, 0, 0, 0)
                cleaned.append((fname, im))
            fr = cleaned
        if name == "skillgrid":
            # FFDec sprite exports for frames 2-6 bake the 1304 skillinfo popup
            # bg (navy, canvas x>=188) into the canvas; SWF 1331 never places it.
            # Zero that band's alpha at pack time (cont651).
            cleaned = []
            for fname, im0 in fr:
                im = im0.copy()
                if im.width > 188:
                    band = im.crop((188, 0, im.width, im.height)).convert("RGBA")
                    px = band.load()
                    for yy in range(band.height):
                        for xx in range(band.width):
                            px[xx, yy] = (0, 0, 0, 0)
                    im.paste(band, (188, 0))
                cleaned.append((fname, im))
            fr = cleaned
        sprites[name] = fr
print("sprites:", sorted(sprites.keys()))

# registration offset per frame: bounds-min aligned to PNG opaque bbox
offsets = {}
_origin_cache = {}
def sprite_origin(chid, frames):
    """FFDec export canvas origin in sprite space. Exact-size canvases sit at
    the union-bounds min (cont433); oversized canvases use the max over frames
    of (frame_bounds_min - ink_min) estimator (cont434, containment-validated)."""
    if chid in _origin_cache:
        return _origin_cache[chid]
    org = (0.0, 0.0)
    b = char_bounds(chid)
    if b is not None and frames:
        uw, uh = b[2] - b[0], b[3] - b[1]
        exact = all(abs(im.width - uw) <= 1.01 and abs(im.height - uh) <= 1.01 for _, im in frames)
        if exact:
            org = (b[0], b[1])
        else:
            oxs, oys = [], []
            for fname, im in frames:
                try:
                    fr = int(fname[:-4])
                except ValueError:
                    continue
                fb = char_frame_bounds(chid, fr)
                ob = opaque_bbox(im)
                if fb and ob[2] >= 0:
                    oxs.append(fb[0] - ob[0]); oys.append(fb[1] - ob[1])
            if oxs:
                org = (max(oxs), max(oys))
    _origin_cache[chid] = org
    return org

def reg_offset(chid, frames):
    ox, oy = sprite_origin(chid, frames)
    return (-ox, -oy)

with_sprite = {"hunter": 1406, "arrow": 1172, "marker_now": 1418, "grade": 1190,
               "tabs": 1237, "skillgrid": 1331,
               "skillinfo": 1304, "arrowtype": 1414, "shottype": 1415,
               "burst": 1440}
for link, chid in chid_by_link.items():
    if link in ("realzakumarm", "truezakumarm", "whitepang"):
        continue  # cont915: cont104 dead (arms baked in parents; whitepang unlinked)
    with_sprite.setdefault(link, chid)

# shelf pack, width 2048
W = 2048
rects = {}
items = []
for name, fr in sprites.items():
    chid = with_sprite.get(name)
    for i, (fname, im) in enumerate(fr):
        if im.width == 1 and im.height == 1:  # logic-only clips
            continue
        items.append((name, i, im, chid))
items.sort(key=lambda t: -t[2].height)
placements = []
x = y = row_h = 0
for name, i, im, chid in items:
    w, h = im.size
    if x + w > W:
        x = 0; y += row_h + 2; row_h = 0
    ox, oy = reg_offset(chid, sprites[name]) if chid else (0.0, 0.0)
    placements.append((name, i, im, x, y))
    rects.setdefault(name, []).append({"frame": i + 1, "x": x, "y": y, "w": w, "h": h,
                                        "ox": round(ox, 2), "oy": round(oy, 2)})
    x += w + 2; row_h = max(row_h, h)
atlas_h = y + row_h + 2
atlas = Image.new("RGBA", (W, atlas_h), (0, 0, 0, 0))
for name, i, im, px, py in placements:
    atlas.paste(im, (px, py))
save_png_none(atlas, f"{OUT}/atlas.png")
json.dump({"w": W, "h": atlas_h, "sprites": rects}, open(f"{OUT}/manifest.json", "w"), indent=1)
# full-frame backgrounds 1..17 (640x300 renders): clean SVG renders win
for n in range(1, 18):
    clean = f"{CLEAN}/{n}.clean.png"
    src = clean if os.path.exists(clean) else f"{SRC}/frames/{n}.png"
    if os.path.exists(src):
        im = Image.open(src).convert("RGB")
        if im.size != (640, 300):
            im = im.crop((0, 0, 640, 300))
        im.save(f"{OUT}/frame_{n}.png")
    else:
        print(f"WARNING missing frame {n}", file=sys.stderr)
# 1191 has NO layout/advance table in the SWF (hasLayout=false): Flash lays out
# dynamic text with DEVICE Arial metrics. FFDec's TTF export synthesizes
# advance = inkWidth+100 (space 100 vs true 284, '1' 370 vs 570) - patch hmtx
# to system Arial advances (2048-upem / 2) at pack time (cont641 #2/#5).
from fontTools.ttLib import TTFont as _TTFont
_sub = _TTFont(f"{SRC}/fonts/1191_Arial.ttf")
_sys_path = "/System/Library/Fonts/Supplemental/Arial.ttf"
if os.path.exists(_sys_path):
    _sys = _TTFont(_sys_path)
    _fc = _sys.getBestCmap()
    for _cp, _g in _sub.getBestCmap().items():
        _fg = _fc.get(_cp)
        if _fg:
            _sub["hmtx"][_g] = (round(_sys["hmtx"][_fg][0] / 2), _sub["hmtx"][_g][1])
    # NOTE: fontTools re-trims numberOfHMetrics to 70 on save (space/exclam
    # advances coincide at 284, so the spec fallback read stays correct).
    _sub["hhea"].numberOfHMetrics = _sub["maxp"].numGlyphs
    _sub.save(f"{OUT}/arial.ttf")
else:
    print("WARNING system Arial missing; patched arial.ttf not refreshed", file=sys.stderr)
    shutil.copy(f"{SRC}/fonts/1191_Arial.ttf", f"{OUT}/arial.ttf")

# --- session appends (reproducing shipped atlas rows below the shelf-pack area) ---
# badgeicon / badgeicon3: shield crop from badgeunit (sprite 1600 f2/f3 PNGs), navy->white masked.
def _shield(src_png):
    im = Image.open(src_png).convert("RGBA")
    px = im.load()
    for yy in range(2, 46):
        for xx in range(4, 48):
            r_, g_, b_, a_ = px[xx, yy]
            if b_ > r_ + 25:
                px[xx, yy] = (255, 255, 255, 255)
    return im.crop((4, 2, 48, 46))

def _append(atlas, rects, name, im, y, ox, oy):
    atlas.paste(im, (0, y))
    rects[name] = [{"frame": 1, "x": 0, "y": y, "w": im.width, "h": im.height, "ox": ox, "oy": oy}]

atlas = Image.open(f"{OUT}/atlas.png").convert("RGBA")
W2 = atlas.width
rows = []  # (name, image, ox, oy) appended in shipped order with +2 row gaps from y=2860
_base_y = 2860
_items = []  # (name, image, ox, oy, shipped_y) - frozen rows from session appends; keep in sync with shipped manifest
_items.append(("badgeicon", _shield(f"{SRC}/sprites/DefineSprite_1600/2.png"), 1.0, 3.0, 2860))
for _i, _y in ((1, 2914), (2, 3197), (3, 3480)):
    _items.append((f"intro{_i}", Image.open(f"{SRC}/sprites/DefineSprite_1181/{_i}.png").convert("RGBA"), 34.9, 2.5, _y))
_items.append(("toggle_oops_f1", Image.open(f"{SRC}/sprites/DefineSprite_1527/1.png").convert("RGBA"), 1.0, 0.0, 3765))
_items.append(("toggle_oops_f2", Image.open(f"{SRC}/sprites/DefineSprite_1527/2.png").convert("RGBA"), 1.0, 0.0, 3817))
_items.append(("toggle_dmg_f1", Image.open(f"{SRC}/sprites/DefineSprite_1532/1.png").convert("RGBA"), 1.0, 1.0, 3869))
_items.append(("toggle_dmg_f2", Image.open(f"{SRC}/sprites/DefineSprite_1532/2.png").convert("RGBA"), 1.0, 1.0, 3921))
_items.append(("badgeicon3", _shield(f"{SRC}/sprites/DefineSprite_1600/3.png"), 1.0, 3.0, 3973))
_sphere_src = Image.open(f"{OUT}/frame_10.png").convert("RGBA").crop((592, 54, 622, 84))
_items.append(("sphere", _sphere_src, -1.0, 0.0, 4021))
# digit button 1501 over/down states (ffdec -export button; up state is baked in frame_6 bg)
_items.append(("digitover", Image.open("analysis/btnstates/btn1501_over.png").convert("RGBA"), 0.0, 0.0, 4069))
_items.append(("digitdown", Image.open("analysis/btnstates/btn1501_down.png").convert("RGBA"), 0.0, 0.0, 4151))
_total_h = 5027
_new = Image.new("RGBA", (W2, _total_h), (0, 0, 0, 0))
_new.paste(atlas, (0, 0))
for _name, _im, _ox, _oy, _y in _items:
    _append(_new, rects, _name, _im, _y, _ox, _oy)
# pickicon: 1514 up-state composites (icon + button1513 up tile 1510), icon origin at export (6,1);
# crop (5,0,34,34) puts sprite origin at (1,1). pickframe: 1513 over/down frame 1511 (ox=oy=1).
_pi = []
for _f in range(1, 15):
    _im = Image.open(f"{SRC}/sprites/DefineSprite_1514/{_f}.png").convert("RGBA").crop((5, 0, 39, 34))
    _pi.append(_im)
rects["pickicon"] = []
for _i, _im in enumerate(_pi):
    _y = 4231 + _i * 36
    _new.paste(_im, (0, _y))
    rects["pickicon"].append({"frame": _i + 1, "x": 0, "y": _y, "w": _im.width, "h": _im.height, "ox": 1.0, "oy": 1.0})
_append(_new, rects, "pickframe", Image.open("analysis/btnstates/btn1513_over.png").convert("RGBA"), 4735, 1.0, 1.0)
# digitup: btn1501 up-state shape (for rest-drift redraws, cont323); digitkey: 1508 glyph frames (ox=0, oy=-5: canvas origin (0,5))
_append(_new, rects, "digitup", Image.open("analysis/btnstates/btn1501_up.png").convert("RGBA"), 4771, 0.0, 0.0)
# battle disc: btn1194 shape 1193 (30x28 solid) cropped from 1197 sprite export (cont641 #6)
_append(_new, rects, "battlebtn", Image.open("analysis/btnstates/btn1194_disc.png").convert("RGBA"), 4997, 0.0, 0.0)
rects["digitkey"] = []
for _i in range(6):
    _im = Image.open(f"{SRC}/sprites/DefineSprite_1508/{_i+1}.png").convert("RGBA")
    _y = 4853 + _i * 24
    _new.paste(_im, (0, _y))
    rects["digitkey"].append({"frame": _i + 1, "x": 0, "y": _y, "w": _im.width, "h": _im.height, "ox": 0.0, "oy": -5.0})
save_png_none(_new, f"{OUT}/atlas.png")
save_palette_z(_new, f"{OUT}/atlas.pal.z")
# NOTE (round 5): pack.py emits the original 2048-wide shelf atlas.
# The SHIPPED pack is tools/repack_atlas.py's MaxRects-BAF re-placement
# of these same rects at 1536 wide (2.9% waste). After any pack.py
# regen, run: python3 tools/repack_atlas.py

json.dump({"w": W2, "h": _total_h, "sprites": rects}, open(f"{OUT}/manifest.json", "w"), separators=(",", ":"))
# Bold = system Arial Bold. The FFDec-exported 1205 subset TTF has a broken
# cmap for ab_glyph (digits map to glyph 0/.notdef - verified cont226), so
# the full system font is used instead (outlines/metrics equivalent design).
# Bold subset (1205) outlines: Flash renders embedded 1205 glyphs where present,
# device Arial Bold advances (font has no layout table) + substitution elsewhere.
shutil.copy(f"{SRC}/fonts/1205_Arial.ttf", f"{OUT}/arial_bold_sub.ttf")
_bold_src = "/System/Library/Fonts/Supplemental/Arial Bold.ttf"
if os.path.exists(_bold_src):
    shutil.copy(_bold_src, f"{OUT}/arial_bold.ttf")
else:
    print("WARNING Arial Bold source missing; arial_bold.ttf not refreshed", file=sys.stderr)

# Full684 system Arial = per-glyph fallback for glyphs missing from the 1191
# subset cmap (Flash substitutes device fonts the same way; verified cont227).
_full_src = "/System/Library/Fonts/Supplemental/Arial.ttf"
if os.path.exists(_full_src):
    shutil.copy(_full_src, f"{OUT}/arial_full.ttf")
else:
    print("WARNING system Arial missing; arial_full.ttf not refreshed", file=sys.stderr)

print(f"atlas {W}x{atlas_h} rects={sum(len(v) for v in rects.values())} sprites={len(rects)}")

# Round-3: embedded compression blobs (see hs-assets embedded()).
# pack.py still writes the loose files above (disk packs); these two blobs
# are what embedded builds ship. Regenerated here so pack changes can't
# silently desync the embedded path. Frame PNGs are IDAT-recompressed
# zlib-9 on their filtered scanlines first (round-2 step, -39KB).
# Round 6: frames.bin stores per-frame brotli11(raw RGB) chunks instead of
# the PNG bytes: concatenated PNG IDAT zlib streams cannot share a
# dictionary across frames, raw RGB can (301,495 -> ~182 KB). The container
# is NOT wrapped in an outer brotli stream: inflating that at load
# materialised an 8.64 MB temporary buffer to save ~4 KB on disk, which is
# permanent wasm-heap growth on low-RAM clients. Each chunk uses lgwin=18
# so its decode ring is capped at 256 KB (~+250 B total) instead of the
# multi-MB window a default-window stream can require.
# The on-disk frame_*.png files are unchanged (disk packs still read them);
# hs-assets dispatches PNG vs brotli-RGB by signature.
import struct as _st, zlib as _zl, subprocess as _sp
def _brotli11(raw):
    try:
        return _sp.run(["brotli", "-q", "11", "-c"], input=raw, capture_output=True, check=True).stdout
    except Exception:
        return None
def _recompress_idat(path):
    b = open(path, "rb").read(); i = 8; idat = b""; ihdr = None
    while i < len(b):
        ln = _st.unpack(">I", b[i:i+4])[0]; typ = b[i+4:i+8]
        if typ == b"IHDR": ihdr = b[i+8:i+8+ln]
        elif typ == b"IDAT": idat += b[i+8:i+8+ln]
        i += 12 + ln
    def _ch(t, d): return _st.pack(">I", len(d)) + t + d + _st.pack(">I", _zl.crc32(t + d) & 0xFFFFFFFF)
    out = b"\x89PNG\r\n\x1a\n" + _ch(b"IHDR", ihdr) + _ch(b"IDAT", _zl.compress(_zl.decompress(idat), 9)) + _ch(b"IEND", b"")
    open(path, "wb").write(out)
for _n in range(1, 18):
    _recompress_idat(f"{OUT}/frame_{_n}.png")
_man = open(f"{OUT}/manifest.json", "rb").read()
_fonts = [open(f"{OUT}/{_f}", "rb").read() for _f in ("arial.ttf", "arial_bold.ttf", "arial_full.ttf", "arial_bold_sub.ttf")]
_meta_raw = b"".join(_st.pack("<I", _n) for _n in [len(_man)] + [len(_f) for _f in _fonts]) + _man + b"".join(_fonts)
_b = _brotli11(_meta_raw)
if _b is not None: open(f"{OUT}/packmeta.br", "wb").write(_b)
_uniq = [_n for _n in range(1, 18) if _n not in (15, 17)]
from PIL import Image as _Image
_fb = []
for _n in _uniq:
    _im = _Image.open(f"{OUT}/frame_{_n}.png").convert("RGB")
    assert _im.size == (640, 300), _n
    _fb.append(_sp.run(["brotli", "-q", "11", "--lgwin=18", "-c"], input=_im.tobytes(), capture_output=True, check=True).stdout)
_frames_raw = b"".join(_st.pack("<I", len(_x)) for _x in _fb) + b"".join(_fb)
open(f"{OUT}/frames.bin", "wb").write(_frames_raw)
print(f"embedded blobs: packmeta.br + frames.bin regenerated")

