#!/usr/bin/env python3
"""Block-compressed palette atlas codec (atlas.pal.z v4).

The atlas is a W x H grid of exact RGBA colours.  Legacy formats stored a
global palette plus a u16 index per texel: 5,180,928 * 2 = 10.36 MB resident
(the single largest allocation in the desktop app).  v4 tiles the grid into
8x8 blocks and stores each block with its own local palette:

  class 0  uniform block        : 4 bytes (one RGBA colour)
  class 1  2..4 colours         : [k u8][k * RGBA][64 * 2-bit indices]
  class 2  5..16 colours        : [k u8][k * RGBA][64 * 4-bit indices]
  class 3  17..64 colours       : [k u8][k * RGBA][64 * 6-bit indices + 1 pad]

Indices are packed LSB-first, row-major inside the block.  A per-block u32
offset table carries the class in its top 2 bits and the byte offset into the
payload buffer in the low 30 bits:

  blob = [u32 header = 0x4000_0000 | 8]
       + [u32 block_count][u32 data_len]
       + [block_count * u32 offsets]
       + [data_len bytes payload]

Usage:
  python3 tools/atlas_blocks.py [--check] [path]
  (default path: assets/pack/atlas.pal.z; rewrites it in v4 unless --check)
"""
import array
import json
import struct
import subprocess
import sys
import zlib
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "assets/pack"
BS = 8

BLOCK_FLAG = 0x4000_0000
PLANAR_FLAG = 0x8000_0000
COUNT_MASK = 0x3FFF_FFFF


def _brotli_compress(blob: bytes) -> bytes:
    # lgwin 18 (256KB window): the Rust brotli-decompressor sizes its ring
    # buffer from the stream header; the default 24 (16MB) stayed resident
    # after load (~10MB RSS).  Keep this window for every atlas repack.
    return subprocess.run(
        ["brotli", "-q", "11", "--lgwin=18", "-c"],
        input=blob, capture_output=True, check=True,
    ).stdout


def _brotli_decompress(data: bytes) -> bytes:
    return subprocess.run(
        ["brotli", "-d", "-c"], input=data, capture_output=True, check=True
    ).stdout


def decode_blocks(blob: bytes, w: int, h: int) -> array.array:
    """Decode a v4 block blob into RGBA u32 colours (0xRRGGBBAA little-endian:
    bytes r,g,b,a in memory order -> int value a<<24|b<<16|g<<8|r)."""
    hdr, nb, data_len = struct.unpack_from("<III", blob, 0)
    if not hdr & BLOCK_FLAG:
        raise ValueError("not a block atlas blob")
    if hdr & COUNT_MASK != BS:
        raise ValueError(f"unsupported block size {hdr & COUNT_MASK}")
    bw = (w + BS - 1) // BS
    bh = (h + BS - 1) // BS
    if nb != bw * bh:
        raise ValueError(f"block count {nb} != {bw}*{bh}")
    off_pos = 12
    data_pos = off_pos + nb * 4
    if data_pos + data_len != len(blob):
        raise ValueError("blob length mismatch")
    payload = blob[data_pos:]
    out = array.array("I", [0]) * (w * h)
    for bi in range(nb):
        e = struct.unpack_from("<I", blob, off_pos + bi * 4)[0]
        cls = e >> 30
        start = e & 0x3FFFFFFF
        bx = bi % bw
        by = bi // bw
        cells = []
        if cls == 0:
            cells = [payload[start:start + 4]] * (BS * BS)
        else:
            k = payload[start]
            bits = 2 if cls == 1 else 4 if cls == 2 else 6
            pal_off = start + 1
            idx_off = pal_off + 4 * k
            acc = int.from_bytes(payload[idx_off:idx_off + ((BS * BS * bits + 7) // 8) + 1],
                                 "little")
            mask = (1 << bits) - 1
            for t in range(BS * BS):
                ci = (acc >> (t * bits)) & mask
                if ci >= k:
                    raise ValueError(f"block {bi}: colour index {ci} >= {k}")
                o = pal_off + 4 * ci
                cells.append(payload[o:o + 4])
        for ty in range(BS):
            y = by * BS + ty
            if y >= h:
                continue
            row = y * w
            base = ty * BS
            for tx in range(BS):
                x = bx * BS + tx
                if x >= w:
                    continue
                c = cells[base + tx]
                out[row + x] = c[0] | (c[1] << 8) | (c[2] << 16) | (c[3] << 24)
    return out


def encode_blocks(colors: array.array, w: int, h: int) -> bytes:
    """Encode RGBA u32 colours into a v4 block blob."""
    bw = (w + BS - 1) // BS
    bh = (h + BS - 1) // BS
    offs = array.array("I")
    data = bytearray()
    for by in range(bh):
        for bx in range(bw):
            cells = []
            for ty in range(BS):
                y = by * BS + ty
                if y >= h:
                    cells.extend([0] * BS)
                    continue
                x0 = bx * BS
                n = min(BS, w - x0)
                row = y * w + x0
                cells.extend(colors[row:row + n])
                if n < BS:
                    cells.extend([0] * (BS - n))
            uniq = sorted(set(cells))
            k = len(uniq)
            if k == 1:
                c = uniq[0]
                offs.append(len(data))
                data += struct.pack("<I", c)
            else:
                if k <= 4:
                    cls, bits = 1, 2
                elif k <= 16:
                    cls, bits = 2, 4
                else:
                    cls, bits = 3, 6
                offs.append((cls << 30) | len(data))
                data.append(k)
                for c in uniq:
                    data += struct.pack("<I", c)
                lut = {c: i for i, c in enumerate(uniq)}
                acc = 0
                for i, c in enumerate(cells):
                    acc |= lut[c] << (i * bits)
                nbytes = (BS * BS * bits + 7) // 8
                data += acc.to_bytes(nbytes, "little")
                if cls == 3:
                    data.append(0)  # pad so the final 6-bit read can touch 2 bytes
    blob = struct.pack("<III", BLOCK_FLAG | BS, len(offs), len(data))
    blob += offs.tobytes() + bytes(data)
    return blob


def read_rgba(blob: bytes, w: int, h: int) -> array.array:
    """Decode any atlas.pal.z raw stream (v1/v2 interleaved, v3 planar, v4
    block) into RGBA u32 colours (0xRRGGBBAA packed as above)."""
    hdr = struct.unpack_from("<I", blob, 0)[0]
    if hdr & BLOCK_FLAG:
        return decode_blocks(blob, w, h)
    n = hdr & 0x7FFF_FFFF
    pal_raw = blob[4:4 + n * 4]
    if hdr & PLANAR_FLAG:
        a, r, g, b = (pal_raw[:n], pal_raw[n:2 * n], pal_raw[2 * n:3 * n], pal_raw[3 * n:])
        pal = [r[i] | (g[i] << 8) | (b[i] << 16) | (a[i] << 24) for i in range(n)]
    else:
        pal = [pal_raw[i * 4] | (pal_raw[i * 4 + 1] << 8) |
               (pal_raw[i * 4 + 2] << 16) | (pal_raw[i * 4 + 3] << 24)
               for i in range(n)]
    idx = blob[4 + n * 4:]
    if len(idx) != w * h * 2:
        raise ValueError(f"index stream {len(idx)} bytes != {w*h*2}")
    vals = struct.unpack(f"<{w * h}H", idx)
    return array.array("I", (pal[v] for v in vals))


def load_pack_blob(path: Path = OUT / "atlas.pal.z"):
    data = path.read_bytes()
    raw = zlib.decompress(data) if data.startswith(b"\x78") else _brotli_decompress(data)
    man_path = path.parent / "manifest.json"
    if not man_path.exists():
        man_path = OUT / "manifest.json"
    man = json.load(open(man_path))
    return raw, man["w"], man["h"]


def main():
    check = "--check" in sys.argv
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    path = Path(args[0]) if args else OUT / "atlas.pal.z"
    raw, w, h = load_pack_blob(path)
    colors = read_rgba(raw, w, h)
    blob = encode_blocks(colors, w, h)
    back = decode_blocks(blob, w, h)
    assert back == colors, "block round-trip mismatch"
    print(f"atlas {w}x{h}: raw {len(raw)}B -> block {len(blob)}B "
          f"(resident {w*h*2}B -> {len(blob) - 12 - ((w+7)//8)*((h+7)//8)*4}B payload)")
    if check:
        if path.read_bytes() == _brotli_compress(blob):
            print("v4 up to date")
        else:
            print("v4 differs (re-run without --check)")
        return
    path.write_bytes(_brotli_compress(blob))
    print(f"wrote {path} ({path.stat().st_size}B)")


if __name__ == "__main__":
    main()
