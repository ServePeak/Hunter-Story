#!/usr/bin/env python3
"""Generate exact SWF vector paths and Intro Century Gothic typography.

Parses ``analysis/hunter.xml`` (FFDec XML dump of the original Flash SWF) and
writes ``crates/hs-render/src/swf_vectors.rs`` so drawn UI shapes retain 100%
of their original Flash design at infinite resolution.

Python 3.9 compatible (no backslashes inside f-string expressions).
"""

import math
import os
import xml.etree.ElementTree as ET
import zlib
from collections import defaultdict, deque

from PIL import Image

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
XML_PATH = os.path.join(ROOT, "analysis", "hunter.xml")
ICONS_DIR = os.path.join(ROOT, "assets", "icons")
OUT_PATH = os.path.join(ROOT, "crates", "hs-render", "src", "swf_vectors.rs")

# Exact 6 transparent pixels per corner of a standard 32x32 MapleStory skill icon.
ICON_CORNER_PIXELS = {
    (0, 0), (1, 0), (2, 0), (0, 1), (1, 1), (0, 2),
    (31, 0), (30, 0), (29, 0), (31, 1), (30, 1), (31, 2),
    (0, 31), (1, 31), (2, 31), (0, 30), (1, 30), (0, 29),
    (31, 31), (30, 31), (29, 31), (31, 30), (30, 30), (31, 29),
}


def lerp_rgb(c0, c1, t):
    t = max(0.0, min(1.0, t))
    return (
        int(round(c0[0] + (c1[0] - c0[0]) * t)),
        int(round(c0[1] + (c1[1] - c0[1]) * t)),
        int(round(c0[2] + (c1[2] - c0[2]) * t)),
    )


def sample_ramp(ramp, t):
    """Sample a piecewise-linear RGB ramp `[(pos, (r, g, b)), ...]` at `t` in [0, 1]."""
    t = max(0.0, min(1.0, t))
    if t <= ramp[0][0]:
        return ramp[0][1]
    for i in range(len(ramp) - 1):
        p0, c0 = ramp[i]
        p1, c1 = ramp[i + 1]
        if t <= p1:
            span = max(1e-6, p1 - p0)
            return lerp_rgb(c0, c1, (t - p0) / span)
    return ramp[-1][1]


def luma(rgb):
    return (0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]) / 255.0


def make_skill_frame(bg_rgb=(255, 255, 255), bevel_tl=(187, 204, 221), bevel_br=(136, 170, 204)):
    """Build a standard 32x32 rounded-square MapleStory skill icon frame."""
    im = Image.new("RGBA", (32, 32), (*bg_rgb, 255))
    px = im.load()
    for y in range(32):
        for x in range(32):
            if (x, y) in ICON_CORNER_PIXELS:
                px[x, y] = (0, 0, 0, 0)
    # 1px #000000 outer rounded-square border
    for i in range(3, 29):
        px[i, 0] = (0, 0, 0, 255)
        px[i, 31] = (0, 0, 0, 255)
        px[0, i] = (0, 0, 0, 255)
        px[31, i] = (0, 0, 0, 255)
    for cx, cy in [
        (2, 1), (1, 2), (29, 1), (30, 2),
        (1, 29), (2, 30), (30, 29), (29, 30),
    ]:
        px[cx, cy] = (0, 0, 0, 255)
    # 1px inner bevel
    for i in range(3, 29):
        px[i, 1] = (*bevel_tl, 255)
        px[1, i] = (*bevel_tl, 255)
        px[i, 30] = (*bevel_br, 255)
        px[30, i] = (*bevel_br, 255)
    px[2, 2] = (*bevel_tl, 255)
    px[29, 2] = (*bevel_br, 255)
    px[2, 29] = (*bevel_tl, 255)
    px[29, 29] = (*bevel_br, 255)
    return im


def load_icon_png(filename, flip_x=False, flip_y=False):
    im = Image.open(os.path.join(ICONS_DIR, filename)).convert("RGBA")
    if flip_x:
        im = im.transpose(Image.FLIP_LEFT_RIGHT)
    if flip_y:
        im = im.transpose(Image.FLIP_TOP_BOTTOM)
    return im


def im_to_rgba_list(im):
    data = []
    for r, g, b, a in im.getdata():
        data.extend((r, g, b, a))
    return im.width, im.height, data


def build_framed_quiver(filename):
    frame = make_skill_frame()
    fg = load_icon_png(filename)
    frame.alpha_composite(fg, (0, 0))
    return frame


def build_skill_2_crit_force():
    """Rebuild #2 Critical Force from critical force.png with a clean white background."""
    src = load_icon_png("critical force.png")
    out = make_skill_frame((255, 255, 255), (187, 204, 221), (136, 170, 204))
    sp = src.load()
    op = out.load()

    # Flood-fill the fist from its center seed (20, 18) stopped by black outlines.
    fist_mask = set()
    q = deque([(20, 18)])
    while q:
        cx, cy = q.popleft()
        if (cx, cy) in fist_mask or not (1 <= cx <= 30 and 1 <= cy <= 30):
            continue
        r, g, b, a = sp[cx, cy]
        if a < 200 or (r < 40 and g < 40 and b < 40):
            continue
        fist_mask.add((cx, cy))
        for nx, ny in ((cx - 1, cy), (cx + 1, cy), (cx, cy - 1), (cx, cy + 1)):
            if (nx, ny) not in fist_mask:
                q.append((nx, ny))

    for y in range(1, 31):
        for x in range(1, 31):
            sr, sg, sb, sa = sp[x, y]
            if (x, y) in ICON_CORNER_PIXELS:
                op[x, y] = (0, 0, 0, 0)
                continue
            if sa > 200 and sr <= 20 and sg <= 20 and sb <= 20:
                op[x, y] = (0, 0, 0, 255)
                continue
            if (x, y) in fist_mask:
                op[x, y] = (sr, sg, sb, 255)
                continue
            if sr > sg + 25 and sr > sb + 25:
                op[x, y] = (sr, sg, sb, 255)
                continue
            if x in (1, 30) or y in (1, 30):
                continue
            op[x, y] = (255, 255, 255, 255)

    for i in range(3, 29):
        op[i, 0] = (0, 0, 0, 255)
        op[i, 31] = (0, 0, 0, 255)
        op[0, i] = (0, 0, 0, 255)
        op[31, i] = (0, 0, 0, 255)
    for cx, cy in [
        (2, 1), (1, 2), (29, 1), (30, 2),
        (1, 29), (2, 30), (30, 29), (29, 30),
    ]:
        op[cx, cy] = (0, 0, 0, 255)
    return out


def build_skill_5_crit_chance(swf_1265):
    """Rebuild #5 Critical Chance from uncompressed critical force.png + SWF 1265 reference."""
    src = load_icon_png("critical force.png")
    out = make_skill_frame((255, 255, 255), (187, 204, 221), (136, 170, 204))
    sp = src.load()
    rp = swf_1265.load()
    op = out.load()

    fist_ramp = [
        (0.0, (120, 132, 134)),
        (0.45, (147, 158, 159)),
        (0.75, (172, 180, 181)),
        (1.0, (207, 207, 207)),
    ]
    burst_ramp = [
        (0.0, (0, 128, 255)),
        (0.32, (0, 198, 255)),
        (0.68, (0, 232, 240)),
        (1.0, (175, 255, 255)),
    ]

    # Classify non-border, non-outline pixels inside the 32x32 icon.
    # Flood-fill the fist from its center seed (20, 18) stopped by dark outlines.
    fist_mask = set()
    q = deque([(20, 18)])
    while q:
        cx, cy = q.popleft()
        if (cx, cy) in fist_mask or not (1 <= cx <= 30 and 1 <= cy <= 30):
            continue
        r, g, b, a = sp[cx, cy]
        if a < 200 or (r < 40 and g < 40 and b < 40):
            continue
        fist_mask.add((cx, cy))
        for nx, ny in ((cx - 1, cy), (cx + 1, cy), (cx, cy - 1), (cx, cy + 1)):
            if (nx, ny) not in fist_mask:
                q.append((nx, ny))

    for y in range(1, 31):
        for x in range(1, 31):
            sr, sg, sb, sa = sp[x, y]
            rr, rg, rb, ra = rp[x, y]
            if (x, y) in ICON_CORNER_PIXELS:
                op[x, y] = (0, 0, 0, 0)
                continue
            # Keep frame bevel on outer ring unless covered by black outline/fist art.
            is_black_outline = sa > 200 and sr <= 20 and sg <= 20 and sb <= 20
            if is_black_outline:
                op[x, y] = (0, 0, 0, 255)
                continue
            if (x, y) in fist_mask:
                # Map uncompressed fist luminance smoothly onto SWF 1265 cool gray ramp.
                lum = luma((sr, sg, sb))
                # Critical Force fist spans ~0.72..1.0 luminance; normalize cleanly.
                t = (lum - 0.72) / 0.28
                c = sample_ramp(fist_ramp, t)
                op[x, y] = (*c, 255)
                continue
            # Burst spikes: reddish/orange pixels in critical force.png (or blue-cyan in SWF 1265).
            is_src_burst = sr > sg + 25 and sr > sb + 25
            is_ref_burst = ra > 200 and rb > rr + 40 and (rg > rr + 30 or rb > 180) and not (
                rr == 189 and rg == 207 and rb == 222
            ) and not (rr == 139 and rg == 168 and rb == 192)
            if is_src_burst:
                lum = luma((sr, sg, sb))
                # Critical Force spikes span ~0.34 (dark red 170,51,51) to ~0.70 (gold 187,153,68).
                t = (lum - 0.30) / 0.42
                c = sample_ramp(burst_ramp, t)
                op[x, y] = (*c, 255)
                continue
            if is_ref_burst and not (x in (1, 30) or y in (1, 30)):
                # Fallback for any tiny burst anti-alias pixel missed by color threshold.
                op[x, y] = (rr, rg, rb, 255)
                continue
            # Otherwise keep the crisp white frame (or bevel on row/col 1, 30).
            if x in (1, 30) or y in (1, 30):
                # Preserve fist pixels that touch the right/bottom border.
                continue
            op[x, y] = (255, 255, 255, 255)
    # Restore outer black rounded border except where the fist crosses? Wait: preserve SWF 1265 black border.
    for i in range(3, 29):
        op[i, 0] = (0, 0, 0, 255)
        op[i, 31] = (0, 0, 0, 255)
        op[0, i] = (0, 0, 0, 255)
        op[31, i] = (0, 0, 0, 255)
    for cx, cy in [
        (2, 1), (1, 2), (29, 1), (30, 2),
        (1, 29), (2, 30), (30, 29), (29, 30),
    ]:
        op[cx, cy] = (0, 0, 0, 255)
    return out


def build_skill_16_bow_expertise(swf_1285):
    """Clean #16 Bow Expertise SWF 1285: transparent corners, crisp frame, denoised whites/blacks."""
    out = swf_1285.copy().convert("RGBA")
    op = out.load()
    bevel_tl = (187, 204, 221, 255)
    bevel_br = (136, 170, 204, 255)
    for y in range(32):
        for x in range(32):
            if (x, y) in ICON_CORNER_PIXELS:
                op[x, y] = (0, 0, 0, 0)
                continue
            r, g, b, _a = op[x, y]
            if min(r, g, b) >= 244:
                op[x, y] = (255, 255, 255, 255)
            elif max(r, g, b) <= 14:
                op[x, y] = (0, 0, 0, 255)
            else:
                op[x, y] = (r, g, b, 255)
    # Restore crisp 1px outer border and inner bevel.
    for i in range(3, 29):
        op[i, 0] = (0, 0, 0, 255)
        op[i, 31] = (0, 0, 0, 255)
        op[0, i] = (0, 0, 0, 255)
        op[31, i] = (0, 0, 0, 255)
    for cx, cy in [
        (2, 1), (1, 2), (29, 1), (30, 2),
        (1, 29), (2, 30), (30, 29), (29, 30),
    ]:
        op[cx, cy] = (0, 0, 0, 255)
    for i in range(3, 29):
        op[i, 1] = bevel_tl
        op[1, i] = bevel_tl
        op[i, 30] = bevel_br
        op[30, i] = bevel_br
    op[2, 2] = bevel_tl
    op[29, 2] = bevel_br
    op[2, 29] = bevel_tl
    op[29, 29] = bevel_br
    return out


def build_skill_21_adv_booster():
    """Rebuild #21 Advanced Booster (V job) from uncompressed bow booster.png."""
    src = load_icon_png("bow booster.png")
    bg_pink = (255, 3, 74)
    out = make_skill_frame(bg_pink, bg_pink, bg_pink)
    sp = src.load()
    op = out.load()

    plus_ramp = [
        (0.0, (168, 0, 0)),
        (0.32, (252, 0, 4)),
        (0.66, (255, 140, 20)),
        (1.0, (252, 227, 88)),
    ]

    for y in range(1, 31):
        for x in range(1, 31):
            sr, sg, sb, sa = sp[x, y]
            if sa == 0:
                continue
            # Keep crisp black outlines.
            if sr <= 20 and sg <= 20 and sb <= 20:
                op[x, y] = (0, 0, 0, 255)
                continue
            # Skip outer standard frame bevels (including the 4 inner bevel corners).
            if (
                x in (1, 30)
                or y in (1, 30)
                or (x, y) in ((2, 2), (29, 2), (2, 29), (29, 29))
            ) and (
                (sr, sg, sb) in (
                    (187, 204, 221), (136, 170, 204), (204, 204, 204),
                    (255, 255, 255), (187, 187, 187),
                )
            ):
                continue
            # Pure white background & light gray anti-alias halo -> V-job pink.
            if (sr, sg, sb) in ((255, 255, 255), (204, 204, 204), (187, 187, 187)):
                op[x, y] = (*bg_pink, 255)
                continue
            # Green '+' sign in lower-right corner -> fiery red/orange/gold ramp.
            if x >= 19 and y >= 19 and sg >= sr and sg >= sb and (sg > sr or sg > sb):
                t = (sg - 95.0) / 135.0
                t = t * 0.72 + (1.0 - (y - 20.0) / 8.0) * 0.28
                c = sample_ramp(plus_ramp, t)
                op[x, y] = (*c, 255)
                continue
            # Red/white arrow fletching in lower-left -> crisp red/white preserved.
            if x <= 10 and y >= 19 and sr > sb + 20:
                op[x, y] = (sr, sg, sb, 255)
                continue
            # Cool-tinted motion trail / drop-shadow behind bow (gray/blue-gray pixels)
            # -> subtle muted rose blended over V-job pink matching SWF 1295.
            is_cool_trail = (
                sb >= sr - 5
                and max(sr, sg, sb) - min(sr, sg, sb) <= 38
                and (sr, sg, sb) not in ((85, 85, 68), (51, 51, 34))
            )
            if is_cool_trail:
                lum = luma((sr, sg, sb))
                # Darker swoosh pixels tint more strongly toward muted rose (178, 73, 114).
                t = max(0.18, min(0.65, 1.15 - lum))
                op[x, y] = (*lerp_rgb(bg_pink, (178, 73, 114), t), 255)
                continue
            # Bow wood / string / arrow tip: keep uncompressed shading warmed toward gold.
            warm = (
                min(255, int(round(sr * 1.15 + 18))),
                min(255, int(round(sg * 0.98 + 4))),
                max(0, int(round(sb * 0.55))),
            )
            op[x, y] = (*warm, 255)
    # Restore crisp 1px outer border.
    for i in range(3, 29):
        op[i, 0] = (0, 0, 0, 255)
        op[i, 31] = (0, 0, 0, 255)
        op[0, i] = (0, 0, 0, 255)
        op[31, i] = (0, 0, 0, 255)
    for cx, cy in [
        (2, 1), (1, 2), (29, 1), (30, 2),
        (1, 29), (2, 30), (30, 29), (29, 30),
    ]:
        op[cx, cy] = (0, 0, 0, 255)
    return out


def build_skill_22_skip_arrow():
    """Rebuild #22 Skip Arrow (V job) from vertically flipped arrow bomb.png."""
    src = load_icon_png("arrow bomb.png", flip_y=True)
    bg_pink = (255, 3, 74)
    bevel_tl = (244, 50, 105)
    bevel_br = (200, 81, 130)
    out = make_skill_frame(bg_pink, bevel_tl, bevel_br)
    sp = src.load()
    op = out.load()

    burst_ramp = [
        (0.0, (54, 144, 0)),
        (0.38, (54, 246, 0)),
        (0.75, (53, 255, 199)),
        (1.0, (185, 255, 255)),
    ]

    # Flood-fill outer background + halo from the inner ring (stopped by black outlines)
    # so interior white/gray burst core and bomb specular highlights stay untouched!
    outer_bg_colors = {
        (255, 255, 255), (204, 204, 204), (187, 204, 221), (136, 170, 204),
    }
    outer_bg = set()
    q = deque()
    for i in range(1, 31):
        for pt in ((i, 1), (i, 30), (1, i), (30, i)):
            if pt not in outer_bg:
                r, g, b, a = sp[pt[0], pt[1]]
                if a > 0 and (r, g, b) in outer_bg_colors:
                    outer_bg.add(pt)
                    q.append(pt)
    while q:
        cx, cy = q.popleft()
        for nx, ny in ((cx - 1, cy), (cx + 1, cy), (cx, cy - 1), (cx, cy + 1)):
            if 1 <= nx <= 30 and 1 <= ny <= 30 and (nx, ny) not in outer_bg:
                r, g, b, a = sp[nx, ny]
                if a > 0 and (r, g, b) in outer_bg_colors:
                    outer_bg.add((nx, ny))
                    q.append((nx, ny))

    for y in range(1, 31):
        for x in range(1, 31):
            sr, sg, sb, sa = sp[x, y]
            if sa == 0:
                continue
            # Keep crisp black outlines.
            if sr <= 20 and sg <= 20 and sb <= 20:
                op[x, y] = (0, 0, 0, 255)
                continue
            # Outer background & bevel ring.
            if (x, y) in outer_bg:
                if x == 1 or y == 1 or (x == 2 and y == 2) or (x == 2 and y == 29):
                    op[x, y] = (*bevel_tl, 255)
                elif x == 30 or y == 30 or (x == 29 and y == 2) or (x == 29 and y == 29):
                    op[x, y] = (*bevel_br, 255)
                else:
                    op[x, y] = (*bg_pink, 255)
                continue
            # Arrow fletching (top-left quadrant in vertically flipped image): preserve red/white.
            if x <= 12 and y <= 14 and (sr > sg + 25 or (sr == sg == sb)):
                op[x, y] = (sr, sg, sb, 255)
                continue
            # Metallic bomb casing (bottom-right quadrant in flipped image): preserve neutral gray/white.
            if x >= 17 and y >= 15 and max(sr, sg, sb) - min(sr, sg, sb) <= 25:
                op[x, y] = (sr, sg, sb, 255)
                continue
            # Explosion burst (including white-hot interior core) -> neon green/cyan ramp.
            lum = luma((sr, sg, sb))
            t = (lum - 0.34) / 0.64
            op[x, y] = (*sample_ramp(burst_ramp, t), 255)
    return out


def build_skill_23_judgment_arrows(swf_1299):
    """Rebuild #23 Judgment Arrows (V job) from bronze arrows.png + SWF 1299 region guide."""
    src = load_icon_png("bronze arrows.png")
    bg_pink = (255, 3, 74)
    out = make_skill_frame(bg_pink, bg_pink, bg_pink)
    sp = src.load()
    rp = swf_1299.load()
    op = out.load()

    wood_ramp = [
        (0.0, (120, 8, 8)),
        (0.30, (235, 32, 10)),
        (0.65, (255, 152, 12)),
        (1.0, (255, 238, 100)),
    ]
    cap_ramp = [
        (0.0, (210, 90, 90)),
        (0.38, (255, 165, 160)),
        (0.68, (255, 238, 232)),
        (1.0, (255, 255, 255)),
    ]
    feather_ramp = [
        (0.0, (185, 12, 10)),
        (0.32, (255, 165, 20)),
        (0.66, (255, 240, 50)),
        (1.0, (255, 255, 185)),
    ]
    strap_ramp = [
        (0.0, (110, 4, 4)),
        (0.55, (225, 12, 12)),
        (1.0, (255, 48, 20)),
    ]

    for y in range(32):
        for x in range(32):
            sr, sg, sb, sa = sp[x, y]
            if sa < 128:
                continue
            # Keep crisp black outlines.
            if sr <= 20 and sg <= 20 and sb <= 20:
                op[x, y] = (0, 0, 0, 255)
                continue
            rr, rg, rb, _ra = rp[x, y]
            lum = luma((sr, sg, sb))
            # Use SWF 1299's exact color family to pick the ramp, and bronze arrows.png's
            # uncompressed luminance for smooth shading!
            is_ref_white_cap = rr >= 210 and rg >= 120 and rb >= 120
            is_ref_yellow_gold = rr >= 210 and rg >= 190 and rb <= 170
            is_ref_strap = rr >= 120 and rg <= 40 and rb <= 40 and y >= 13 and x >= 15
            if is_ref_white_cap:
                t = (lum - 0.14) / 0.56
                op[x, y] = (*sample_ramp(cap_ramp, t), 255)
            elif is_ref_yellow_gold or (x >= 20 and y <= 13 and sb > sr + 10):
                t = (lum - 0.12) / 0.58
                op[x, y] = (*sample_ramp(feather_ramp, t), 255)
            elif is_ref_strap or (x >= 16 and y >= 20):
                t = (lum - 0.06) / 0.30
                op[x, y] = (*sample_ramp(strap_ramp, t), 255)
            else:
                t = (lum - 0.12) / 0.58
                op[x, y] = (*sample_ramp(wood_ramp, t), 255)
    # Restore crisp 1px outer border.
    for i in range(3, 29):
        op[i, 0] = (0, 0, 0, 255)
        op[i, 31] = (0, 0, 0, 255)
        op[0, i] = (0, 0, 0, 255)
        op[31, i] = (0, 0, 0, 255)
    for cx, cy in [
        (2, 1), (1, 2), (29, 1), (30, 2),
        (1, 29), (2, 30), (30, 29), (29, 30),
    ]:
        op[cx, cy] = (0, 0, 0, 255)
    return out


def bresenham_line(x0, y0, x1, y1):
    """Yield integer pixel coordinates along the line from (x0, y0) to (x1, y1)."""
    dx = abs(x1 - x0)
    dy = -abs(y1 - y0)
    sx = 1 if x0 < x1 else -1
    sy = 1 if y0 < y1 else -1
    err = dx + dy
    x, y = x0, y0
    while True:
        yield (x, y)
        if x == x1 and y == y1:
            break
        e2 = 2 * err
        if e2 >= dy:
            err += dy
            x += sx
        if e2 <= dx:
            err += dx
            y += sy


def build_skill_25_b55_spike():
    """Redraw #25 B55 S.PIKE as a crisp 32x32 pixel-art icon matching the other V-job icons."""
    bg_pink = (255, 3, 74)
    out = make_skill_frame(bg_pink, bg_pink, bg_pink)
    op = out.load()

    # Classic DefineShape 1303 triangle vertices snapped cleanly to integer interior pixels.
    p0 = (11, 5)
    p1 = (29, 25)
    p2 = (3, 20)

    def edge(a, b, px_x, px_y):
        return (px_x - a[0]) * (b[1] - a[1]) - (px_y - a[1]) * (b[0] - a[0])

    outline = set()
    for a, b in ((p0, p1), (p1, p2), (p2, p0)):
        for pt in bresenham_line(a[0], a[1], b[0], b[1]):
            outline.add(pt)

    # Interior pixels (strictly inside triangle, not on outline).
    area_sign = 1 if edge(p0, p1, p2[0], p2[1]) >= 0 else -1
    interior = set()
    for y in range(1, 31):
        for x in range(1, 31):
            if (x, y) in outline:
                continue
            e0 = edge(p0, p1, x, y) * area_sign
            e1 = edge(p1, p2, x, y) * area_sign
            e2 = edge(p2, p0, x, y) * area_sign
            if e0 >= 0 and e1 >= 0 and e2 >= 0:
                interior.add((x, y))

    # Fill classic gray body #666666, then add crisp 1px pixel-art bevel shading.
    for x, y in interior:
        op[x, y] = (102, 102, 102, 255)
    for x, y in interior:
        if (x, y + 1) in outline:
            op[x, y] = (68, 68, 68, 255)
        elif (x, y - 1) in outline or (x - 1, y) in outline:
            op[x, y] = (136, 136, 136, 255)
    for x, y in outline:
        if 1 <= x <= 30 and 1 <= y <= 30:
            op[x, y] = (0, 0, 0, 255)

    # Restore crisp 1px outer border.
    for i in range(3, 29):
        op[i, 0] = (0, 0, 0, 255)
        op[i, 31] = (0, 0, 0, 255)
        op[0, i] = (0, 0, 0, 255)
        op[31, i] = (0, 0, 0, 255)
    for cx, cy in [
        (2, 1), (1, 2), (29, 1), (30, 2),
        (1, 29), (2, 30), (30, 29), (29, 30),
    ]:
        op[cx, cy] = (0, 0, 0, 255)
    return out


def build_normal_arrows_1411(swf_1411):
    """Pad SWF 1411 (32x31) to 32x32 by adding the missing bottom border row."""
    out = Image.new("RGBA", (32, 32), (0, 0, 0, 0))
    out.paste(swf_1411, (0, 0))
    op = out.load()
    for x in range(3, 29):
        op[x, 31] = (0, 0, 0, 255)
    return out


def fmt_f32(v):
    """Format a float cleanly with up to 3 decimal places, always with decimal."""
    r = round(float(v), 3)
    if r == 0.0:
        r = 0.0
    s = f"{r:.3f}".rstrip("0")
    if s.endswith("."):
        s += "0"
    return s


def read_fills(parent):
    out = []
    fs = parent.find("fillStyles/fillStyles") if parent is not None else None
    if fs is None:
        return out
    for f in fs:
        ft = int(f.attrib.get("fillStyleType", "0"))
        c = f.find("color")
        if ft == 0 and c is not None:
            out.append(("solid", (
                int(c.attrib["red"]),
                int(c.attrib["green"]),
                int(c.attrib["blue"]),
                int(c.attrib.get("alpha", 255)),
            )))
        elif ft in (16, 18):
            gm = parse_matrix(f.find("gradientMatrix"))
            g = f.find("gradient")
            stops = []
            for gr in g.findall("gradientRecords/item"):
                gc = gr.find("color")
                stops.append((
                    int(gr.attrib["ratio"]) / 255.0,
                    (
                        int(gc.attrib["red"]),
                        int(gc.attrib["green"]),
                        int(gc.attrib["blue"]),
                        int(gc.attrib.get("alpha", 255)),
                    ),
                ))
            out.append(("linear" if ft == 16 else "radial", gm, stops))
        else:
            out.append(None)
    return out


def rdp_points(pts, eps):
    """Iterative Ramer-Douglas-Peucker simplification for dense traced loops."""
    if len(pts) <= 3:
        return pts
    keep = [False] * len(pts)
    keep[0] = True
    keep[-1] = True
    stack = [(0, len(pts) - 1)]
    while stack:
        i0, i1 = stack.pop()
        if i1 - i0 <= 1:
            continue
        ax, ay = pts[i0]
        bx, by = pts[i1]
        dx = bx - ax
        dy = by - ay
        l2 = dx * dx + dy * dy
        best_i = -1
        best_d = eps
        for i in range(i0 + 1, i1):
            px, py = pts[i]
            if l2 <= 1e-9:
                d = math.hypot(px - ax, py - ay)
            else:
                t = max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy) / l2))
                d = math.hypot(px - (ax + t * dx), py - (ay + t * dy))
            if d > best_d:
                best_d = d
                best_i = i
        if best_i >= 0:
            keep[best_i] = True
            stack.append((i0, best_i))
            stack.append((best_i, i1))
    return [pts[i] for i, k in enumerate(keep) if k]


def loops_to_ops_rdp(loops, xform, eps_twips=5.0):
    """Convert dense loops to simplified PathOp list (flattening curves into pts)."""
    ops = []
    for loop in loops:
        if not loop:
            continue
        pts = [loop[0][0]]
        for p0, pc, p1 in loop:
            if pc is not None:
                pts.append(pc)
            pts.append(p1)
        simp = rdp_points(pts, eps_twips)
        # Drop duplicate closing point since Close closes back to first
        if len(simp) > 1 and simp[-1] == simp[0]:
            simp.pop()
        if len(simp) < 3:
            continue
        sx, sy = xform(simp[0][0], simp[0][1])
        ops.append(("M", sx, sy))
        for px, py in simp[1:]:
            qx, qy = xform(px, py)
            ops.append(("L", qx, qy))
        ops.append(("C",))
    return ops


def read_lines(parent):
    out = []
    ls = parent.find("lineStyles/lineStyles") if parent is not None else None
    if ls is None:
        return out
    for l in ls:
        c = l.find("color")
        w = int(l.attrib.get("width", 0)) / 20.0
        if c is not None:
            col = (
                int(c.attrib["red"]),
                int(c.attrib["green"]),
                int(c.attrib["blue"]),
                int(c.attrib.get("alpha", 255)),
            )
        else:
            col = (0, 0, 0, 255)
        out.append((w, col))
    return out


def stitch_closed(edges, label=""):
    """Stitch directed edges (p0, pc_or_None, p1) into closed loops."""
    adj = defaultdict(list)
    for idx, (p0, pc, p1) in enumerate(edges):
        adj[p0].append((idx, pc, p1))
    used = [False] * len(edges)
    loops = []
    for i, (p0, pc, p1) in enumerate(edges):
        if used[i]:
            continue
        used[i] = True
        loop = [(p0, pc, p1)]
        cur = p1
        while cur != p0:
            nxt = None
            for eidx, npc, np1 in adj[cur]:
                if not used[eidx]:
                    nxt = (eidx, npc, np1)
                    break
            if nxt is None:
                break
            used[nxt[0]] = True
            loop.append((cur, nxt[1], nxt[2]))
            cur = nxt[2]
        assert cur == p0, f"Unclosed fill loop in {label}: start={p0} end={cur}"
        loops.append(loop)
    return loops


def parse_swf_shape(shape_tag, sid):
    """Return list of (fills, lines, fill_edges_dict, line_edges_dict) layers."""
    sws = shape_tag.find("shapes")
    fills = read_fills(sws)
    lines = read_lines(sws)
    layers = []
    cur_fill_edges = defaultdict(list)
    cur_line_edges = defaultdict(list)
    x = 0
    y = 0
    f0 = 0
    f1 = 0
    ls = 0

    def flush():
        if cur_fill_edges or cur_line_edges:
            layers.append((
                list(fills),
                list(lines),
                {k: list(v) for k, v in cur_fill_edges.items()},
                {k: list(v) for k, v in cur_line_edges.items()},
            ))
            cur_fill_edges.clear()
            cur_line_edges.clear()

    for r in sws.find("shapeRecords"):
        tp = r.attrib.get("type")
        if tp == "StyleChangeRecord":
            if r.attrib.get("stateNewStyles") == "true":
                flush()
                fills = read_fills(r)
                lines = read_lines(r)
                f0 = 0
                f1 = 0
                ls = 0
            if r.attrib.get("stateMoveTo") == "true":
                x = int(r.attrib.get("moveDeltaX", 0))
                y = int(r.attrib.get("moveDeltaY", 0))
            if r.attrib.get("stateFillStyle0") == "true":
                f0 = int(r.attrib.get("fillStyle0", 0))
            if r.attrib.get("stateFillStyle1") == "true":
                f1 = int(r.attrib.get("fillStyle1", 0))
            if r.attrib.get("stateLineStyle") == "true":
                ls = int(r.attrib.get("lineStyle", 0))
        elif tp == "StraightEdgeRecord":
            p0 = (x, y)
            x += int(r.attrib.get("deltaX", 0))
            y += int(r.attrib.get("deltaY", 0))
            p1 = (x, y)
            if p0 == p1:
                continue
            if f1 > 0:
                cur_fill_edges[f1].append((p0, None, p1))
            if f0 > 0:
                cur_fill_edges[f0].append((p1, None, p0))
            if ls > 0:
                cur_line_edges[ls].append((p0, None, p1))
        elif tp == "CurvedEdgeRecord":
            cx = x + int(r.attrib.get("controlDeltaX", 0))
            cy = y + int(r.attrib.get("controlDeltaY", 0))
            ax = cx + int(r.attrib.get("anchorDeltaX", 0))
            ay = cy + int(r.attrib.get("anchorDeltaY", 0))
            p0 = (x, y)
            pc = (cx, cy)
            p1 = (ax, ay)
            x = ax
            y = ay
            if f1 > 0:
                cur_fill_edges[f1].append((p0, pc, p1))
            if f0 > 0:
                cur_fill_edges[f0].append((p1, pc, p0))
            if ls > 0:
                cur_line_edges[ls].append((p0, pc, p1))
        elif tp == "EndShapeRecord":
            pass
    flush()
    return layers


def loops_to_ops(loops, xform):
    """Convert closed twip loops to PathOp tuples using xform(x, y) -> (px, py)."""
    ops = []
    for loop in loops:
        if not loop:
            continue
        sx, sy = xform(loop[0][0][0], loop[0][0][1])
        ops.append(("M", sx, sy))
        for _p0, pc, p1 in loop:
            p1x, p1y = xform(p1[0], p1[1])
            if pc is None:
                ops.append(("L", p1x, p1y))
            else:
                cx, cy = xform(pc[0], pc[1])
                ops.append(("Q", cx, cy, p1x, p1y))
        ops.append(("C",))
    return ops


def line_edges_to_ops(edges, xform):
    """Convert open stroke edge list to compact MoveTo/LineTo/QuadTo ops."""
    ops = []
    cur = None
    for p0, pc, p1 in edges:
        if cur != p0:
            x0, y0 = xform(p0[0], p0[1])
            ops.append(("M", x0, y0))
        x1, y1 = xform(p1[0], p1[1])
        if pc is None:
            ops.append(("L", x1, y1))
        else:
            cx, cy = xform(pc[0], pc[1])
            ops.append(("Q", cx, cy, x1, y1))
        cur = p1
    return ops


def loop_bbox_area(loop):
    xs = []
    ys = []
    for p0, pc, p1 in loop:
        xs.append(p0[0])
        ys.append(p0[1])
        xs.append(p1[0])
        ys.append(p1[1])
        if pc is not None:
            xs.append(pc[0])
            ys.append(pc[1])
    if not xs:
        return 0
    return (max(xs) - min(xs)) * (max(ys) - min(ys))


def parse_font_glyph_loops(glyph_elem, label=""):
    edges = []
    x = 0
    y = 0
    f0 = 0
    f1 = 0
    for r in glyph_elem.findall("shapeRecords/item"):
        tp = r.attrib.get("type")
        if tp == "StyleChangeRecord":
            if r.attrib.get("stateMoveTo") == "true":
                x = int(r.attrib.get("moveDeltaX", 0))
                y = int(r.attrib.get("moveDeltaY", 0))
            if r.attrib.get("stateFillStyle0") == "true":
                f0 = int(r.attrib.get("fillStyle0", 0))
            if r.attrib.get("stateFillStyle1") == "true":
                f1 = int(r.attrib.get("fillStyle1", 0))
        elif tp == "StraightEdgeRecord":
            p0 = (x, y)
            x += int(r.attrib.get("deltaX", 0))
            y += int(r.attrib.get("deltaY", 0))
            p1 = (x, y)
            if p0 == p1:
                continue
            if f1 > 0:
                edges.append((p0, None, p1))
            if f0 > 0:
                edges.append((p1, None, p0))
        elif tp == "CurvedEdgeRecord":
            cx = x + int(r.attrib.get("controlDeltaX", 0))
            cy = y + int(r.attrib.get("controlDeltaY", 0))
            ax = cx + int(r.attrib.get("anchorDeltaX", 0))
            ay = cy + int(r.attrib.get("anchorDeltaY", 0))
            p0 = (x, y)
            pc = (cx, cy)
            p1 = (ax, ay)
            x = ax
            y = ay
            if f1 > 0:
                edges.append((p0, pc, p1))
            if f0 > 0:
                edges.append((p1, pc, p0))
    return stitch_closed(edges, label=label)


def parse_matrix(elem):
    if elem is None:
        return (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
    has_scale = elem.attrib.get("hasScale") == "true"
    has_rot = elem.attrib.get("hasRotate") == "true"
    a = float(elem.attrib.get("scaleX", 1.0)) if has_scale else 1.0
    d = float(elem.attrib.get("scaleY", 1.0)) if has_scale else 1.0
    b = float(elem.attrib.get("rotateSkew1", 0.0)) if has_rot else 0.0
    c = float(elem.attrib.get("rotateSkew0", 0.0)) if has_rot else 0.0
    tx = int(elem.attrib.get("translateX", 0)) / 20.0
    ty = int(elem.attrib.get("translateY", 0)) / 20.0
    return (a, b, c, d, tx, ty)


def mul_matrix(m1, m2):
    """Apply m2 then m1: x' = a*x + b*y + tx, y' = c*x + d*y + ty."""
    a1, b1, c1, d1, tx1, ty1 = m1
    a2, b2, c2, d2, tx2, ty2 = m2
    return (
        a1 * a2 + b1 * c2,
        a1 * b2 + b1 * d2,
        c1 * a2 + d1 * c2,
        c1 * b2 + d1 * d2,
        a1 * tx2 + b1 * ty2 + tx1,
        c1 * tx2 + d1 * ty2 + ty1,
    )


def emit_op(op):
    kind = op[0]
    if kind == "M":
        return f"MoveTo({fmt_f32(op[1])}, {fmt_f32(op[2])})"
    if kind == "L":
        return f"LineTo({fmt_f32(op[1])}, {fmt_f32(op[2])})"
    if kind == "Q":
        return (
            f"QuadTo({fmt_f32(op[1])}, {fmt_f32(op[2])}, "
            f"{fmt_f32(op[3])}, {fmt_f32(op[4])})"
        )
    return "Close"


def write_ops_const(out, name, ops, per_line=4):
    out.append(f"pub const {name}: &[PathOp] = &[")
    chunk = []
    for op in ops:
        chunk.append(emit_op(op))
        if len(chunk) >= per_line:
            out.append("    " + ", ".join(chunk) + ",")
            chunk = []
    if chunk:
        out.append("    " + ", ".join(chunk) + ",")
    out.append("];")
    out.append("")


def get_fill_loops_for_color(layers, target_rgba, label):
    all_loops = []
    for lf, _ll, fe, _le in layers:
        for fi, eds in sorted(fe.items()):
            entry = lf[fi - 1]
            if entry is not None and entry[0] == "solid" and entry[1] == target_rgba:
                all_loops.extend(stitch_closed(eds, label=f"{label}:f{fi}"))
    return all_loops


def twip_to_px(x, y):
    return (x / 20.0, y / 20.0)


def apply_matrix_xform(m):
    a, b, c, d, tx, ty = m

    def _xf(x, y):
        px = x / 20.0
        py = y / 20.0
        return (a * px + b * py + tx, c * px + d * py + ty)

    return _xf


def extract_solid_layers(shape_tag, sid, xform=twip_to_px):
    """Extract exact SWF solid-fill layers in paint order as [(rgba, ops), ...]."""
    result = []
    for li, (lf, _ll, fe, le) in enumerate(parse_swf_shape(shape_tag, sid)):
        assert not le, f"Unexpected stroke edges in solid-only shape {sid} layer {li}"
        for fi, eds in sorted(fe.items()):
            entry = lf[fi - 1]
            assert entry is not None and entry[0] == "solid", (
                f"Expected solid fill in shape {sid} layer {li} fill {fi}, got {entry}"
            )
            loops = stitch_closed(eds, label=f"{sid}:L{li}:f{fi}")
            ops = loops_to_ops(loops, xform)
            if ops:
                result.append((entry[1], ops))
    return result


def get_sprite_frame_placements(sprite_tag, target_frame):
    """Return [(depth, cid, matrix), ...] active at 1-indexed `target_frame`."""
    frame = 1
    active = {}
    for st in sprite_tag.findall("subTags/item"):
        tp = st.attrib.get("type")
        if tp == "ShowFrameTag":
            if frame == target_frame:
                return [(d, active[d][0], active[d][1]) for d in sorted(active)]
            frame += 1
        elif tp in ("PlaceObject2Tag", "PlaceObject3Tag"):
            d = int(st.attrib["depth"])
            cid = st.attrib.get("characterId")
            m_el = st.find("matrix")
            mat = parse_matrix(m_el) if m_el is not None else None
            if st.attrib.get("placeFlagHasCharacter") == "true" and cid:
                prev_m = active[d][1] if d in active else (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
                active[d] = (cid, mat if mat is not None else prev_m)
            elif d in active:
                pcid, pmat = active[d]
                active[d] = (pcid, mat if mat is not None else pmat)
        elif tp in ("RemoveObject2Tag", "RemoveObjectTag"):
            active.pop(int(st.attrib["depth"]), None)
    raise RuntimeError(f"Frame {target_frame} not found in sprite {sprite_tag.attrib.get('spriteId')}")


def collect_sprite_matrices(sprites, shapes, spid, frame_idx, arm_frame=1, parent_m=(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)):
    """Flatten child shape placements in depth order as [(shape_id, affine_matrix), ...]."""
    out = []
    for _d, cid, mat in get_sprite_frame_placements(sprites[spid], frame_idx):
        m = mul_matrix(parent_m, mat)
        if cid in shapes:
            out.append((cid, m))
        elif cid in sprites:
            cf = arm_frame if cid == "256" else 1
            out.extend(collect_sprite_matrices(sprites, shapes, cid, cf, arm_frame=arm_frame, parent_m=m))
    return out


def fmt_mat6(m):
    return "[" + ", ".join(f"{float(v):.6f}" for v in m) + "]"


def write_solid_layers(out, name, layers):
    for lidx, (_rgba, ops) in enumerate(layers):
        write_ops_const(out, f"{name}_L{lidx}_OPS", ops)
    out.append(f"const {name}: &[SolidLayer] = &[")
    for lidx, (rgba, _ops) in enumerate(layers):
        out.append(
            f"    SolidLayer {{ color: [{rgba[0]}, {rgba[1]}, {rgba[2]}, {rgba[3]}], "
            f"ops: {name}_L{lidx}_OPS }},"
        )
    out.append("];")
    out.append("")


def main():
    tree = ET.parse(XML_PATH)
    tags = tree.getroot().find("tags")

    shapes = {}
    texts = {}
    sprites = {}
    fonts = {}
    for t in tags:
        tp = t.attrib.get("type", "")
        if tp.startswith("DefineShape"):
            shapes[t.attrib["shapeId"]] = t
        elif tp.startswith("DefineText"):
            texts[t.attrib["characterID"]] = t
        elif tp == "DefineSpriteTag":
            sprites[t.attrib["spriteId"]] = t
        elif tp == "DefineFont2Tag":
            fonts[t.attrib["fontID"]] = t

    # 1. Intro arrow strokes (DefineShape 1158)
    s1158 = parse_swf_shape(shapes["1158"], "1158")
    arrow_edges = []
    for _lf, _ll, _fe, le in s1158:
        for li in sorted(le.keys()):
            arrow_edges.extend(le[li])
    intro_arrow_ops = line_edges_to_ops(arrow_edges, twip_to_px)

    # 2. Blob button (DefineShape 1193)
    s1193 = parse_swf_shape(shapes["1193"], "1193")
    blob_loops = get_fill_loops_for_color(s1193, (0, 0, 0, 255), "1193")
    assert len(blob_loops) == 1
    blob_ops = loops_to_ops(blob_loops, twip_to_px)

    # 3. Roman tab ink (DefineShape 1225, 1227, 1229, 1231, 1233, 1235)
    roman_sids = ["1225", "1227", "1229", "1231", "1233", "1235"]
    roman_ops = []
    for sid in roman_sids:
        layers = parse_swf_shape(shapes[sid], sid)
        loops = get_fill_loops_for_color(layers, (0, 0, 0, 255), sid)
        assert loops, f"No black ink loops in Roman tab {sid}"
        roman_ops.append((sid, loops_to_ops(loops, twip_to_px)))

    # 4. Combat marker (DefineShape 1417)
    s1417 = parse_swf_shape(shapes["1417"], "1417")
    marker_loops = get_fill_loops_for_color(s1417, (255, 255, 0, 255), "1417")
    assert len(marker_loops) == 1
    marker_ops = loops_to_ops(marker_loops, twip_to_px)

    # 5. Keycap (DefineShape 1497)
    s1497 = parse_swf_shape(shapes["1497"], "1497")
    kc_black = get_fill_loops_for_color(s1497, (0, 0, 0, 255), "1497_black")
    assert len(kc_black) == 4
    kc_outer = max(kc_black, key=loop_bbox_area)
    kc_top = get_fill_loops_for_color(s1497, (204, 204, 204, 255), "1497_top")
    kc_right = get_fill_loops_for_color(s1497, (102, 102, 102, 255), "1497_right")
    kc_front = get_fill_loops_for_color(s1497, (51, 51, 51, 255), "1497_front")
    assert len(kc_top) == 1 and len(kc_right) == 1 and len(kc_front) == 1

    # 6. Keycap letters Q, W, E, A, S, D (DefineText 1502..1507 + Font 1205)
    # Verify Sprite 1508 placement & Sprite 1509 matrix for 1508.
    m1508_in_1509 = None
    for st in sprites["1509"].findall("subTags/item"):
        if st.attrib.get("type") == "PlaceObject2Tag" and st.attrib.get("characterId") == "1508":
            m1508_in_1509 = parse_matrix(st.find("matrix"))
    assert m1508_in_1509 is not None
    m_1502_in_1508 = None
    for st in sprites["1508"].findall("subTags/item"):
        if st.attrib.get("type") == "PlaceObject2Tag" and st.attrib.get("characterId") == "1502":
            m_1502_in_1508 = parse_matrix(st.find("matrix"))
    assert m_1502_in_1508 is not None
    m_text_to_keycap = mul_matrix(m1508_in_1509, m_1502_in_1508)
    f1205_glyphs = list(fonts["1205"].find("glyphShapeTable"))
    keycap_letters = []
    for tid in ["1502", "1503", "1504", "1505", "1506", "1507"]:
        t = texts[tid]
        rec = t.find(".//textRecords/item")
        th = int(rec.attrib["textHeight"]) / 20.0
        xo = int(rec.attrib.get("xOffset", 0)) / 20.0
        yo = int(rec.attrib.get("yOffset", 0)) / 20.0
        ge = rec.find("glyphEntries/item")
        gidx = int(ge.attrib["glyphIndex"])
        gloops = parse_font_glyph_loops(f1205_glyphs[gidx], label=f"1205_g{gidx}")
        scale = th / 1024.0
        a, b, c, d, tx, ty = m_text_to_keycap

        def xform_kc(gx, gy, scale=scale, xo=xo, yo=yo, a=a, b=b, c=c, d=d, tx=tx, ty=ty):
            lx = xo + gx * scale
            ly = yo + gy * scale
            return (a * lx + b * ly + tx, c * lx + d * ly + ty)

        keycap_letters.append((tid, loops_to_ops(gloops, xform_kc)))

    # 7. Hotkey rounded-rect frame (DefineShape 1511)
    s1511 = parse_swf_shape(shapes["1511"], "1511")
    hk_edges = []
    for _lf, _ll, _fe, le in s1511:
        for li in sorted(le.keys()):
            hk_edges.extend(le[li])
    hotkey_frame_loops = stitch_closed(hk_edges, label="1511")
    assert len(hotkey_frame_loops) == 1
    hotkey_frame_ops = loops_to_ops(hotkey_frame_loops, twip_to_px)

    # 8. Map Grade Medals (DefineShape 1182..1189 = S, A, B, C, D, E, F, X)
    grade_sids = ["1182", "1183", "1184", "1185", "1186", "1187", "1188", "1189"]
    grade_medals = []
    for gidx, sid in enumerate(grade_sids):
        layers = parse_swf_shape(shapes[sid], sid)
        glayers = []
        for lf, _ll, fe, _le in layers:
            for fi, eds in sorted(fe.items()):
                fdef = lf[fi - 1]
                assert fdef is not None, f"Unsupported fill in grade {sid}"
                loops = stitch_closed(eds, label=f"grade_{sid}:f{fi}")
                ops = loops_to_ops_rdp(loops, twip_to_px, eps_twips=5.0)
                if not ops:
                    continue
                if fdef[0] == "solid":
                    glayers.append(("solid", fdef[1], ops))
                else:
                    ftype, gm, stops = fdef
                    a, b, c, d, tx, ty = gm
                    if ftype == "linear":
                        x0 = -819.2 * a + tx
                        y0 = -819.2 * c + ty
                        x1 = 819.2 * a + tx
                        y1 = 819.2 * c + ty
                        glayers.append(("linear", (x0, y0, x1, y1), stops, ops))
                    else:
                        r = 819.2 * a
                        glayers.append(("radial", (tx, ty, r), stops, ops))
        grade_medals.append((sid, glayers))

    # 9. Badges & Secret Badges exact SWF vector headings (DefineText 1605, 1614, 1613)
    def extract_text_ops_stage(tid, m_place):
        t = texts[tid]
        m = mul_matrix(m_place, parse_matrix(t.find("textMatrix")))
        a, b, c, d, tx, ty = m
        ops = []
        cur_fid = None
        cur_th = 0.0
        cur_x = 0.0
        cur_y = 0.0
        for rec in t.findall(".//textRecords/item"):
            if rec.attrib.get("styleFlagsHasFont") == "true":
                cur_fid = rec.attrib["fontId"]
                cur_th = int(rec.attrib["textHeight"]) / 20.0
            if rec.attrib.get("styleFlagsHasXOffset") == "true":
                cur_x = int(rec.attrib.get("xOffset", 0)) / 20.0
            if rec.attrib.get("styleFlagsHasYOffset") == "true":
                cur_y = int(rec.attrib.get("yOffset", 0)) / 20.0
            fglyphs = list(fonts[cur_fid].find("glyphShapeTable"))
            sc = cur_th / 1024.0
            for ge in rec.findall("glyphEntries/item"):
                gi = int(ge.attrib["glyphIndex"])
                adv = int(ge.attrib["glyphAdvance"]) / 20.0
                gloops = parse_font_glyph_loops(fglyphs[gi], label=f"{cur_fid}_g{gi}")

                def xf(gx, gy, sc=sc, cur_x=cur_x, cur_y=cur_y, a=a, b=b, c=c, d=d, tx=tx, ty=ty):
                    lx = cur_x + gx * sc
                    ly = cur_y + gy * sc
                    return (a * lx + b * ly + tx, c * lx + d * ly + ty)

                ops.extend(loops_to_ops(gloops, xf))
                cur_x += adv
        return ops

    badges_title_ops = extract_text_ops_stage("1605", (1.0, 0.0, 0.0, 1.0, 81.0, 2.9))
    secret_title_ops = (
        extract_text_ops_stage("1614", (1.0, 0.0, 0.0, 0.558136, 82.5, 2.0))
        + extract_text_ops_stage("1613", (1.0, 0.0, 0.0, 0.558136, 81.0, 32.4))
    )

    # 10. Century Gothic Intro fonts (1154 Regular, 1173 Bold) & Intro DefineTexts
    cg_reg_loops = [
        parse_font_glyph_loops(g, label=f"1154_g{i}")
        for i, g in enumerate(fonts["1154"].find("glyphShapeTable"))
    ]
    cg_bold_loops = [
        parse_font_glyph_loops(g, label=f"1173_g{i}")
        for i, g in enumerate(fonts["1173"].find("glyphShapeTable"))
    ]

    # Locate introduce_mc (1181) matrix on main timeline frame 1
    m_intro_main = None
    for t in tags:
        if t.attrib.get("type") == "PlaceObject2Tag" and t.attrib.get("characterId") == "1181":
            m_intro_main = parse_matrix(t.find("matrix"))
            break
    assert m_intro_main is not None

    intro_text_ids = ["1155", "1156", "1157", "1174", "1177", "1179", "1180"]
    intro_text_mats = {}
    for st in sprites["1181"].findall("subTags/item"):
        if st.attrib.get("type") == "PlaceObject2Tag":
            cid = st.attrib.get("characterId")
            if cid in intro_text_ids:
                intro_text_mats[cid] = mul_matrix(m_intro_main, parse_matrix(st.find("matrix")))
    for tid in intro_text_ids:
        assert tid in intro_text_mats, f"Missing placement for intro text {tid}"

    def parse_intro_text(tid):
        t = texts[tid]
        m_place = intro_text_mats[tid]
        m_text = parse_matrix(t.find("textMatrix"))
        m = mul_matrix(m_place, m_text)
        a, b, c, d, tx, ty = m
        runs = []
        cur_fid = None
        cur_th = 0.0
        cur_col = (0, 0, 0)
        cur_x = 0.0
        cur_y = 0.0
        for rec in t.findall(".//textRecords/item"):
            if rec.attrib.get("styleFlagsHasFont") == "true":
                cur_fid = rec.attrib["fontId"]
                cur_th = int(rec.attrib["textHeight"]) / 20.0
            if rec.attrib.get("styleFlagsHasColor") == "true":
                col_el = rec.find("textColor")
                cur_col = (
                    int(col_el.attrib["red"]),
                    int(col_el.attrib["green"]),
                    int(col_el.attrib["blue"]),
                )
            if rec.attrib.get("styleFlagsHasXOffset") == "true":
                cur_x = int(rec.attrib.get("xOffset", 0)) / 20.0
            if rec.attrib.get("styleFlagsHasYOffset") == "true":
                cur_y = int(rec.attrib.get("yOffset", 0)) / 20.0
            bold = cur_fid == "1173"
            assert cur_fid in ("1154", "1173"), f"Unexpected intro font {cur_fid} in {tid}"
            glyphs = []
            for ge in rec.findall("glyphEntries/item"):
                gidx = int(ge.attrib["glyphIndex"])
                adv = int(ge.attrib["glyphAdvance"]) / 20.0
                sx = a * cur_x + b * cur_y + tx
                sy = c * cur_x + d * cur_y + ty
                glyphs.append((gidx, sx, sy))
                cur_x += adv
            # Scale height in stage space (all intro textMatrix have ~1.0 scale)
            assert abs(b) < 1e-3 and abs(c) < 1e-3, f"Unexpected rotation in {tid}: {m}"
            sx_h = cur_th * a / 1024.0
            sy_h = cur_th * d / 1024.0
            # Merge with previous run if identical style
            if (
                runs
                and runs[-1][0] == bold
                and abs(runs[-1][1] - sx_h) < 1e-6
                and abs(runs[-1][2] - sy_h) < 1e-6
                and runs[-1][3] == cur_col
            ):
                runs[-1][4].extend(glyphs)
            else:
                runs.append((bold, sx_h, sy_h, cur_col, glyphs))
        return runs

    # Build Rust source
    out = [
        "//! Auto-generated by tools/gen_swf_vectors.py from analysis/hunter.xml.",
        "//! Exact original Flash SWF vector geometry and Century Gothic Intro text.",
        "#![allow(clippy::excessive_precision)]",
        "",
        "use crate::framebuffer::Framebuffer;",
        "use crate::vector::PathGradient;",
        "use crate::vector::PathOp::{self, Close, LineTo, MoveTo, QuadTo};",
        "",
        "/// Gradient/solid fill definition for an extracted SWF grade medal layer.",
        "pub enum GradeFill {",
        "    Solid([u8; 4]),",
        "    Linear {",
        "        x0: f32,",
        "        y0: f32,",
        "        x1: f32,",
        "        y1: f32,",
        "        stops: &'static [(f32, [u8; 4])],",
        "    },",
        "    Radial {",
        "        cx: f32,",
        "        cy: f32,",
        "        r: f32,",
        "        stops: &'static [(f32, [u8; 4])],",
        "    },",
        "}",
        "",
        "/// One filled layer of a map grade medal (`S, A, B, C, D, E, F, X`).",
        "pub struct GradeLayer {",
        "    pub fill: GradeFill,",
        "    pub ops: &'static [PathOp],",
        "}",
        "",
        "",
        "/// A single solid-fill vector layer in paint order.",
        "pub struct SolidLayer {",
        "    pub color: [u8; 4],",
        "    pub ops: &'static [PathOp],",
        "}",
        "",
        "/// One placed Century Gothic glyph in stage coordinates.",
        "#[derive(Clone, Copy)]",
        "pub struct IntroGlyphPlacement {",
        "    pub idx: u8,",
        "    pub x: f32,",
        "    pub y: f32,",
        "}",
        "",
        "/// A same-style run of Century Gothic glyphs batched into one FillPath.",
        "pub struct IntroGlyphRun {",
        "    pub bold: bool,",
        "    pub sx: f32,",
        "    pub sy: f32,",
        "    pub color: [u8; 3],",
        "    pub glyphs: &'static [IntroGlyphPlacement],",
        "}",
        "",
    ]

    write_ops_const(out, "INTRO_ARROW_STROKES", intro_arrow_ops)
    write_ops_const(out, "BLOB_BUTTON_OPS", blob_ops)

    for idx, (sid, ops) in enumerate(roman_ops, 1):
        write_ops_const(out, f"ROMAN_TAB_{idx}_OPS", ops)
    out.append("pub const ROMAN_TAB_INK_OPS: [&[PathOp]; 6] = [")
    out.append("    ROMAN_TAB_1_OPS, ROMAN_TAB_2_OPS, ROMAN_TAB_3_OPS,")
    out.append("    ROMAN_TAB_4_OPS, ROMAN_TAB_5_OPS, ROMAN_TAB_6_OPS,")
    out.append("];")
    out.append("")

    write_ops_const(out, "COMBAT_MARKER_OPS", marker_ops)

    write_ops_const(out, "KEYCAP_OUTER_OPS", loops_to_ops([kc_outer], twip_to_px))
    write_ops_const(out, "KEYCAP_TOP_OPS", loops_to_ops(kc_top, twip_to_px))
    write_ops_const(out, "KEYCAP_RIGHT_OPS", loops_to_ops(kc_right, twip_to_px))
    write_ops_const(out, "KEYCAP_FRONT_OPS", loops_to_ops(kc_front, twip_to_px))

    for idx, (tid, ops) in enumerate(keycap_letters):
        write_ops_const(out, f"KEYCAP_LETTER_{idx}_OPS", ops)
    out.append("pub const KEYCAP_LETTER_OPS: [&[PathOp]; 6] = [")
    out.append("    KEYCAP_LETTER_0_OPS, KEYCAP_LETTER_1_OPS, KEYCAP_LETTER_2_OPS,")
    out.append("    KEYCAP_LETTER_3_OPS, KEYCAP_LETTER_4_OPS, KEYCAP_LETTER_5_OPS,")
    out.append("];")
    out.append("")

    write_ops_const(out, "HOTKEY_FRAME_OPS", hotkey_frame_ops)
    write_ops_const(out, "BADGES_TITLE_OPS", badges_title_ops)
    write_ops_const(out, "SECRET_BADGES_TITLE_OPS", secret_title_ops)

    # Emit map grade medals (0..7 = S, A, B, C, D, E, F, X)
    for gidx, (sid, glayers) in enumerate(grade_medals):
        for lidx, layer in enumerate(glayers):
            write_ops_const(out, f"GRADE_{gidx}_L{lidx}_OPS", layer[-1])
            if layer[0] in ("linear", "radial"):
                stops = layer[2]
                out.append(f"const GRADE_{gidx}_L{lidx}_STOPS: &[(f32, [u8; 4])] = &[")
                for t_val, rgba in stops:
                    out.append(
                        f"    ({fmt_f32(t_val)}, [{rgba[0]}, {rgba[1]}, {rgba[2]}, {rgba[3]}]),"
                    )
                out.append("];")
                out.append("")
        out.append(f"const GRADE_{gidx}_LAYERS: &[GradeLayer] = &[")
        for lidx, layer in enumerate(glayers):
            if layer[0] == "solid":
                rgba = layer[1]
                fexpr = f"GradeFill::Solid([{rgba[0]}, {rgba[1]}, {rgba[2]}, {rgba[3]}])"
            elif layer[0] == "linear":
                x0, y0, x1, y1 = layer[1]
                fexpr = (
                    f"GradeFill::Linear {{ x0: {fmt_f32(x0)}, y0: {fmt_f32(y0)}, "
                    f"x1: {fmt_f32(x1)}, y1: {fmt_f32(y1)}, stops: GRADE_{gidx}_L{lidx}_STOPS }}"
                )
            else:
                cx, cy, r = layer[1]
                fexpr = (
                    f"GradeFill::Radial {{ cx: {fmt_f32(cx)}, cy: {fmt_f32(cy)}, "
                    f"r: {fmt_f32(r)}, stops: GRADE_{gidx}_L{lidx}_STOPS }}"
                )
            out.append(f"    GradeLayer {{ fill: {fexpr}, ops: GRADE_{gidx}_L{lidx}_OPS }},")
        out.append("];")
        out.append("")
    out.append("pub const GRADE_MEDALS: [&[GradeLayer]; 8] = [")
    out.append("    GRADE_0_LAYERS, GRADE_1_LAYERS, GRADE_2_LAYERS, GRADE_3_LAYERS,")
    out.append("    GRADE_4_LAYERS, GRADE_5_LAYERS, GRADE_6_LAYERS, GRADE_7_LAYERS,")
    out.append("];")
    out.append("")

    # Century Gothic glyph tables in raw 1024-EM coordinates
    def emit_glyph_table(prefix, loops_list):
        for i, loops in enumerate(loops_list):
            ops = loops_to_ops(loops, lambda x, y: (x, y))
            # Emit compact integer/float ops directly
            out.append(f"const {prefix}_{i}: &[PathOp] = &[")
            chunk = []
            for op in ops:
                chunk.append(emit_op(op))
                if len(chunk) >= 4:
                    out.append("    " + ", ".join(chunk) + ",")
                    chunk = []
            if chunk:
                out.append("    " + ", ".join(chunk) + ",")
            out.append("];")
        out.append(f"const {prefix}: &[&[PathOp]] = &[")
        for i in range(0, len(loops_list), 8):
            items = [f"{prefix}_{j}" for j in range(i, min(i + 8, len(loops_list)))]
            out.append("    " + ", ".join(items) + ",")
        out.append("];")
        out.append("")

    emit_glyph_table("CG_REG_G", cg_reg_loops)
    emit_glyph_table("CG_BOLD_G", cg_bold_loops)

    for tid in intro_text_ids:
        runs = parse_intro_text(tid)
        for ri, (_bold, _sx, _sy, _col, glyphs) in enumerate(runs):
            out.append(f"const TEXT_{tid}_R{ri}: &[IntroGlyphPlacement] = &[")
            chunk = []
            for gidx, gx, gy in glyphs:
                chunk.append(
                    f"IntroGlyphPlacement {{ idx: {gidx}, x: {fmt_f32(gx)}, y: {fmt_f32(gy)} }}"
                )
                if len(chunk) >= 2:
                    out.append("    " + ", ".join(chunk) + ",")
                    chunk = []
            if chunk:
                out.append("    " + ", ".join(chunk) + ",")
            out.append("];")
        out.append(f"pub const TEXT_{tid}: &[IntroGlyphRun] = &[")
        for ri, (bold, sx_h, sy_h, col, _glyphs) in enumerate(runs):
            bstr = "true" if bold else "false"
            out.append(
                f"    IntroGlyphRun {{ bold: {bstr}, sx: {sx_h:.6f}, sy: {sy_h:.6f}, "
                f"color: [{col[0]}, {col[1]}, {col[2]}], glyphs: TEXT_{tid}_R{ri} }},"
            )
        out.append("];")
        out.append("")

    # Helper functions
    out.extend([
        "fn transform_ops(ops: &[PathOp], tx: f32, ty: f32, sx: f32, sy: f32, out: &mut Vec<PathOp>) {",
        "    for op in ops {",
        "        out.push(match *op {",
        "            MoveTo(x, y) => MoveTo(tx + x * sx, ty + y * sy),",
        "            LineTo(x, y) => LineTo(tx + x * sx, ty + y * sy),",
        "            QuadTo(cx, cy, ax, ay) => QuadTo(",
        "                tx + cx * sx,",
        "                ty + cy * sy,",
        "                tx + ax * sx,",
        "                ty + ay * sy,",
        "            ),",
        "            Close => Close,",
        "        });",
        "    }",
        "}",
        "",
        "/// Fill an extracted SWF path translated by `(tx, ty)` and scaled by `(sx, sy)`.",
        "pub fn draw_fill_transformed(",
        "    fb: &mut Framebuffer,",
        "    ops: &[PathOp],",
        "    tx: f32,",
        "    ty: f32,",
        "    sx: f32,",
        "    sy: f32,",
        "    color: [u8; 4],",
        ") {",
        "    let mut buf = Vec::with_capacity(ops.len());",
        "    transform_ops(ops, tx, ty, sx, sy, &mut buf);",
        "    fb.fill_path(&buf, color);",
        "}",
        "",
        "/// Stroke an extracted SWF path translated by `(tx, ty)` and scaled by `(sx, sy)`.",
        "#[allow(clippy::too_many_arguments)]",
        "pub fn draw_stroke_transformed(",
        "    fb: &mut Framebuffer,",
        "    ops: &[PathOp],",
        "    tx: f32,",
        "    ty: f32,",
        "    sx: f32,",
        "    sy: f32,",
        "    width: f32,",
        "    color: [u8; 4],",
        "    round: bool,",
        ") {",
        "    let mut buf = Vec::with_capacity(ops.len());",
        "    transform_ops(ops, tx, ty, sx, sy, &mut buf);",
        "    fb.stroke_path(&buf, width, color, round);",
        "}",
        "",
        "/// Draw an exact SWF map grade medal (`0..=7` = `S, A, B, C, D, E, F, X`).",
        "pub fn draw_grade_medal(",
        "    fb: &mut Framebuffer,",
        "    idx: usize,",
        "    tx: f32,",
        "    ty: f32,",
        "    sx: f32,",
        "    sy: f32,",
        ") {",
        "    let Some(&layers) = GRADE_MEDALS.get(idx) else {",
        "        return;",
        "    };",
        "    let mut buf = Vec::new();",
        "    for layer in layers {",
        "        buf.clear();",
        "        transform_ops(layer.ops, tx, ty, sx, sy, &mut buf);",
        "        match layer.fill {",
        "            GradeFill::Solid(c) => fb.fill_path(&buf, c),",
        "            GradeFill::Linear {",
        "                x0,",
        "                y0,",
        "                x1,",
        "                y1,",
        "                stops,",
        "            } => {",
        "                let grad = PathGradient::Linear {",
        "                    x0: tx + x0 * sx,",
        "                    y0: ty + y0 * sy,",
        "                    x1: tx + x1 * sx,",
        "                    y1: ty + y1 * sy,",
        "                    stops: stops.to_vec(),",
        "                };",
        "                fb.fill_path_grad(&buf, &grad);",
        "            }",
        "            GradeFill::Radial { cx, cy, r, stops } => {",
        "                let grad = PathGradient::Radial {",
        "                    cx: tx + cx * sx,",
        "                    cy: ty + cy * sy,",
        "                    r: r * (sx + sy) * 0.5,",
        "                    stops: stops.to_vec(),",
        "                };",
        "                fb.fill_path_grad(&buf, &grad);",
        "            }",
        "        }",
        "    }",
        "}",
        "",
        "/// Draw an in-game arrow (`DefineShape 1158`) rotated clockwise by `rot_deg` around `(ox, oy)`.",
        "pub fn draw_arrow_rotated(",
        "    fb: &mut Framebuffer,",
        "    ox: f32,",
        "    oy: f32,",
        "    rot_deg: f32,",
        "    color: [u8; 4],",
        ") {",
        "    let (sn, cs) = rot_deg.to_radians().sin_cos();",
        "    let mut buf = Vec::with_capacity(INTRO_ARROW_STROKES.len());",
        "    for op in INTRO_ARROW_STROKES {",
        "        buf.push(match *op {",
        "            MoveTo(x, y) => MoveTo(ox + x * cs - y * sn, oy + x * sn + y * cs),",
        "            LineTo(x, y) => LineTo(ox + x * cs - y * sn, oy + x * sn + y * cs),",
        "            QuadTo(cx, cy, ax, ay) => QuadTo(",
        "                ox + cx * cs - cy * sn,",
        "                oy + cx * sn + cy * cs,",
        "                ox + ax * cs - ay * sn,",
        "                oy + ax * sn + ay * cs,",
        "            ),",
        "            Close => Close,",
        "        });",
        "    }",
        "    fb.stroke_path(&buf, 2.0, color, true);",
        "}",
        "",
        "/// Draw an Intro DefineText block using exact Century Gothic glyph outlines.",
        "pub fn draw_intro_text(fb: &mut Framebuffer, runs: &[IntroGlyphRun]) {",
        "    let mut buf = Vec::new();",
        "    for run in runs {",
        "        buf.clear();",
        "        let table = if run.bold { CG_BOLD_G } else { CG_REG_G };",
        "        for g in run.glyphs {",
        "            let Some(&gops) = table.get(g.idx as usize) else {",
        "                continue;",
        "            };",
        "            transform_ops(gops, g.x, g.y, run.sx, run.sy, &mut buf);",
        "        }",
        "        if !buf.is_empty() {",
        "            fb.fill_path(&buf, [run.color[0], run.color[1], run.color[2], 255]);",
        "        }",
        "    }",
        "}",
        "",
    ])

    # 8. Badge header/card shield bitmaps: New (assets/icons/badges.png) + Original (SWF 1592)
    badge_new_im = load_icon_png("badges.png")
    bnw, bnh, bnrgba = im_to_rgba_list(badge_new_im)

    out.extend([
        f"/// New-quality uncompressed badge shield bitmap (`assets/icons/badges.png`, {bnw}x{bnh} straight RGBA).",
        f"static BADGE_SHIELD_NEW_RGBA: [u8; {len(bnrgba)}] = [",
    ])
    for i in range(0, len(bnrgba), 16):
        chunk = ", ".join(str(v) for v in bnrgba[i : i + 16])
        out.append(f"    {chunk},")
    out.extend(["];", ""])

    # 9. Lossless SWF decoder shared by Original-quality icons and rebuild guides.
    lossless_tags = {}
    for t in tags:
        if t.attrib.get("type") in ("DefineBitsLosslessTag", "DefineBitsLossless2Tag"):
            lossless_tags[t.attrib["characterID"]] = t

    def decode_lossless_image(cid, flip_x=False):
        el = lossless_tags[cid]
        fmt = int(el.attrib["bitmapFormat"])
        if fmt != 3:
            raise RuntimeError(f"Unexpected bitmapFormat {fmt} for bitmap {cid}")
        w = int(el.attrib["bitmapWidth"])
        h = int(el.attrib["bitmapHeight"])
        ct = int(el.attrib["bitmapColorTableSize"]) + 1
        raw = zlib.decompress(bytes.fromhex(el.attrib["zlibBitmapData"]))
        has_alpha = el.attrib["type"] == "DefineBitsLossless2Tag"
        bpe = 4 if has_alpha else 3
        pal = []
        for i in range(ct):
            r, g, b = raw[i * bpe : i * bpe + 3]
            a = raw[i * bpe + 3] if has_alpha else 255
            if 0 < a < 255:
                r = min(255, round(r * 255.0 / a))
                g = min(255, round(g * 255.0 / a))
                b = min(255, round(b * 255.0 / a))
            elif a == 0:
                r, g, b = 0, 0, 0
            pal.append((r, g, b, a))
        off = ct * bpe
        stride = (w + 3) & ~3
        im = Image.new("RGBA", (w, h))
        px = im.load()
        for y in range(h):
            row = off + y * stride
            for x in range(w):
                sx = (w - 1 - x) if flip_x else x
                px[x, y] = pal[raw[row + sx]]
        return im

    def emit_static_rgba(sym_name, w, h, rgba, doc):
        out.append(f"/// {doc} ({w}x{h} straight RGBA).")
        out.append(f"static {sym_name}: [u8; {len(rgba)}] = [")
        for i in range(0, len(rgba), 16):
            chunk = ", ".join(str(v) for v in rgba[i : i + 16])
            out.append(f"    {chunk},")
        out.extend(["];", ""])

    bow, boh, borgba = im_to_rgba_list(decode_lossless_image("1592"))
    emit_static_rgba(
        "BADGE_SHIELD_ORIG_RGBA",
        bow,
        boh,
        borgba,
        "Original SWF badge shield bitmap (`DefineBitsLossless2 1592`)",
    )

    skill_images = {
        1: (load_icon_png("bow mastery.png"), "assets/icons/bow mastery.png"),
        2: (
            build_skill_2_crit_force(),
            "rebuilt from critical force.png with clean white background",
        ),
        3: (load_icon_png("arrow blow.png"), "assets/icons/arrow blow.png"),
        4: (load_icon_png("double shot.png"), "assets/icons/double shot.png"),
        5: (
            build_skill_5_crit_chance(decode_lossless_image("1265")),
            "rebuilt from critical force.png + SWF 1265",
        ),
        6: (build_framed_quiver("bronze arrows.png"), "framed assets/icons/bronze arrows.png"),
        7: (load_icon_png("bow booster.png"), "assets/icons/bow booster.png"),
        8: (build_framed_quiver("steel arrows.png"), "framed assets/icons/steel arrows.png"),
        9: (load_icon_png("iron arrow.png"), "assets/icons/iron arrow.png"),
        10: (load_icon_png("arrow bomb.png"), "assets/icons/arrow bomb.png"),
        11: (build_framed_quiver("fury arrows.png"), "framed assets/icons/fury arrows.png"),
        12: (load_icon_png("power arrow.png"), "assets/icons/power arrow.png"),
        13: (load_icon_png("strafe.png"), "assets/icons/strafe.png"),
        14: (load_icon_png("mp recovery.png"), "assets/icons/mp recovery.png"),
        15: (load_icon_png("power knockback.png"), "assets/icons/power knockback.png"),
        16: (
            build_skill_16_bow_expertise(decode_lossless_image("1285")),
            "cleaned SWF 1285 with transparent corners",
        ),
        17: (load_icon_png("dragon pulse.png"), "assets/icons/dragon pulse.png"),
        18: (load_icon_png("hurricane.png"), "assets/icons/hurricane.png"),
        19: (
            load_icon_png("pierce arrow.png", flip_x=True),
            "assets/icons/pierce arrow.png, flipped horizontally",
        ),
        20: (load_icon_png("snipe.png"), "assets/icons/snipe.png"),
        21: (build_skill_21_adv_booster(), "rebuilt V-job from bow booster.png"),
        22: (build_skill_22_skip_arrow(), "rebuilt V-job from flipped arrow bomb.png"),
        23: (
            build_skill_23_judgment_arrows(decode_lossless_image("1299")),
            "rebuilt V-job from bronze arrows.png + SWF 1299",
        ),
        24: (load_icon_png("go outside.png"), "assets/icons/go outside.png"),
        25: (build_skill_25_b55_spike(), "pixel-art V-job B55 S.PIKE matching DefineShape 1303"),
    }
    skill_dims = {}
    for sk_id in range(1, 26):
        sim_img, desc = skill_images[sk_id]
        sw, sh, srgba = im_to_rgba_list(sim_img)
        skill_dims[sk_id] = (sw, sh)
        emit_static_rgba(
            f"SKILL_ICON_{sk_id}_RGBA",
            sw,
            sh,
            srgba,
            f"New-quality skill #{sk_id} icon ({desc})",
        )
    # Skill #20 is unflipped on grid (DefineShape 1322) and flipped in popup/HUD (DefineShape 1294).
    p20_im = load_icon_png("snipe.png", flip_x=True)
    p20_w, p20_h, p20_rgba = im_to_rgba_list(p20_im)
    emit_static_rgba(
        "SKILL_ICON_20_POPUP_RGBA",
        p20_w,
        p20_h,
        p20_rgba,
        "New-quality skill #20 popup/HUD icon (assets/icons/snipe.png, flipped horizontally per DefineShape 1294)",
    )
    # Combat HUD Normal Arrows (`arrowtype` frame 0), padded 32x31 -> 32x32.
    na_im = build_normal_arrows_1411(decode_lossless_image("1411"))
    na_w, na_h, na_rgba = im_to_rgba_list(na_im)
    emit_static_rgba(
        "NORMAL_ARROWS_1411_RGBA",
        na_w,
        na_h,
        na_rgba,
        "New-quality combat HUD Normal Arrows icon (SWF 1411 padded to 32x32)",
    )

    # Original-quality untouched SWF skill icons (1..=24 bitmaps + #20 popup + 1411 + skill #25 vector 1303).
    orig_skill_bmps = [
        (1, "1241", False),
        (2, "1253", False),
        (3, "1244", False),
        (4, "1247", False),
        (5, "1265", False),
        (6, "1250", False),
        (7, "1267", False),
        (8, "1269", False),
        (9, "1271", False),
        (10, "1273", False),
        (11, "1275", False),
        (12, "1277", False),
        (13, "1279", False),
        (14, "1281", False),
        (15, "1283", False),
        (16, "1285", False),
        (17, "1287", False),
        (18, "1289", False),
        (19, "1291", True),
        (20, "1293", False),
        (21, "1295", False),
        (22, "1297", False),
        (23, "1299", False),
        (24, "1301", False),
    ]
    orig_skill_dims = {}
    for sk_id, cid, flip_x in orig_skill_bmps:
        ow, oh, orgba = im_to_rgba_list(decode_lossless_image(cid, flip_x=flip_x))
        orig_skill_dims[sk_id] = (ow, oh)
        flip_note = ", flipped horizontally" if flip_x else ""
        tag_kind = lossless_tags[cid].attrib["type"][:-3]
        emit_static_rgba(
            f"SKILL_ICON_ORIG_{sk_id}_RGBA",
            ow,
            oh,
            orgba,
            f"Original SWF skill #{sk_id} icon (`{tag_kind} {cid}`{flip_note})",
        )
    op20_w, op20_h, op20_rgba = im_to_rgba_list(decode_lossless_image("1293", flip_x=True))
    emit_static_rgba(
        "SKILL_ICON_ORIG_20_POPUP_RGBA",
        op20_w,
        op20_h,
        op20_rgba,
        "Original SWF skill #20 popup/HUD icon (`DefineBitsLossless 1293`, flipped horizontally)",
    )
    ona_w, ona_h, ona_rgba = im_to_rgba_list(decode_lossless_image("1411"))
    emit_static_rgba(
        "NORMAL_ARROWS_ORIG_1411_RGBA",
        ona_w,
        ona_h,
        ona_rgba,
        "Original SWF combat HUD Normal Arrows icon (`DefineBitsLossless2 1411`)",
    )

    # Original SWF skill #25 vector shape (DefineShape 1303).
    s1303 = parse_swf_shape(shapes["1303"], "1303")
    s1303_bg_loops = get_fill_loops_for_color(s1303, (255, 3, 74, 255), "1303_bg")
    s1303_tri_loops = get_fill_loops_for_color(s1303, (102, 102, 102, 255), "1303_tri")
    if not s1303_bg_loops or not s1303_tri_loops:
        raise RuntimeError("Failed to extract DefineShape 1303 loops for skill #25")
    s1303_outer_loop = [max(s1303_bg_loops, key=loop_bbox_area)]
    write_ops_const(out, "SKILL_25_ORIG_BG_OPS", loops_to_ops(s1303_outer_loop, twip_to_px))
    write_ops_const(out, "SKILL_25_ORIG_TRI_OPS", loops_to_ops(s1303_tri_loops, twip_to_px))

    # 10. Mission 90 ("The Return of Zakum") Flash-drawn vector sprites:
    #     - Hunter special form (`DefineSprite 1406` frame 12 -> `1405` f1 -> `1401` + `1403`)
    #     - GM (`DefineSprite 1151` frames 1..2 -> `1149`, `1150`)
    #     - True Zakum (`DefineSprite 261` frames 1..2 -> 8x `255` arms + `259` body)
    m_flip = (-1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
    p1406_f12 = get_sprite_frame_placements(sprites["1406"], 12)
    m_1405 = next((m for _d, c, m in p1406_f12 if c == "1405"), None)
    assert m_1405 is not None, "Missing sprite 1405 in 1406 frame 12"
    p1405_f1 = get_sprite_frame_placements(sprites["1405"], 1)
    m_1402 = next((m for _d, c, m in p1405_f1 if c == "1402"), None)
    m_1404 = next((m for _d, c, m in p1405_f1 if c == "1404"), None)
    assert m_1402 is not None and m_1404 is not None, "Missing 1402/1404 in 1405 frame 1"
    m_1401 = mul_matrix(mul_matrix(m_flip, m_1405), m_1402)
    m_1403 = mul_matrix(mul_matrix(m_flip, m_1405), m_1404)
    hunter_m90_layers = (
        extract_solid_layers(shapes["1401"], "1401", xform=apply_matrix_xform(m_1401))
        + extract_solid_layers(shapes["1403"], "1403", xform=apply_matrix_xform(m_1403))
    )
    write_solid_layers(out, "HUNTER_M90_LAYERS", hunter_m90_layers)

    gm_f0_layers = extract_solid_layers(shapes["1149"], "1149")
    gm_f1_layers = extract_solid_layers(shapes["1150"], "1150")
    write_solid_layers(out, "GM_F0_LAYERS", gm_f0_layers)
    write_solid_layers(out, "GM_F1_LAYERS", gm_f1_layers)

    tz_arm_layers = extract_solid_layers(shapes["255"], "255")
    tz_body_layers = extract_solid_layers(shapes["259"], "259")
    write_solid_layers(out, "TRUEZAKUM_ARM_LAYERS", tz_arm_layers)
    write_solid_layers(out, "TRUEZAKUM_BODY_LAYERS", tz_body_layers)

    for fi in (0, 1):
        parts = collect_sprite_matrices(sprites, shapes, "261", fi + 1, arm_frame=fi + 1)
        arm_mats = [m for cid, m in parts if cid == "255"]
        body_mats = [m for cid, m in parts if cid == "259"]
        assert len(parts) == 9 and len(arm_mats) == 8 and len(body_mats) == 1, (
            f"Unexpected truezakum frame {fi + 1} parts: {[c for c, _m in parts]}"
        )
        assert parts[-1][0] == "259", "truezakum body shape 259 must paint after arms"
        out.append(f"const TRUEZAKUM_F{fi}_ARMS: [[f32; 6]; 8] = [")
        for am in arm_mats:
            out.append(f"    {fmt_mat6(am)},")
        out.append("];")
        out.append(f"const TRUEZAKUM_F{fi}_BODY: [f32; 6] = {fmt_mat6(body_mats[0])};")
        out.append("")

    out.extend([
        "fn transform_ops_affine(ops: &[PathOp], m: [f32; 6], out: &mut Vec<PathOp>) {",
        "    let [a, b, c, d, tx, ty] = m;",
        "    for op in ops {",
        "        out.push(match *op {",
        "            MoveTo(x, y) => MoveTo(a * x + b * y + tx, c * x + d * y + ty),",
        "            LineTo(x, y) => LineTo(a * x + b * y + tx, c * x + d * y + ty),",
        "            QuadTo(cx, cy, ax, ay) => QuadTo(",
        "                a * cx + b * cy + tx,",
        "                c * cx + d * cy + ty,",
        "                a * ax + b * ay + tx,",
        "                c * ax + d * ay + ty,",
        "            ),",
        "            Close => Close,",
        "        });",
        "    }",
        "}",
        "",
        "fn apply_layer_tint(",
        "    color: [u8; 4],",
        "    tint: Option<([i32; 3], [i32; 3], i32)>,",
        "    alpha: f32,",
        ") -> [u8; 4] {",
        "    let (r, g, b, a_base) = match tint {",
        "        Some((mult, add, am)) => (",
        "            ((color[0] as i32 * mult[0]) / 256 + add[0]).clamp(0, 255) as u8,",
        "            ((color[1] as i32 * mult[1]) / 256 + add[1]).clamp(0, 255) as u8,",
        "            ((color[2] as i32 * mult[2]) / 256 + add[2]).clamp(0, 255) as u8,",
        "            ((color[3] as i32 * am) / 256).clamp(0, 255),",
        "        ),",
        "        None => (color[0], color[1], color[2], color[3] as i32),",
        "    };",
        "    let a = ((a_base as f32) * alpha.clamp(0.0, 1.0))",
        "        .round()",
        "        .clamp(0.0, 255.0) as u8;",
        "    [r, g, b, a]",
        "}",
        "",
        "fn draw_solid_layers_affine(",
        "    fb: &mut Framebuffer,",
        "    layers: &[SolidLayer],",
        "    m: [f32; 6],",
        "    tint: Option<([i32; 3], [i32; 3], i32)>,",
        "    alpha: f32,",
        ") {",
        "    let mut buf = Vec::new();",
        "    for layer in layers {",
        "        let col = apply_layer_tint(layer.color, tint, alpha);",
        "        if col[3] == 0 {",
        "            continue;",
        "        }",
        "        buf.clear();",
        "        transform_ops_affine(layer.ops, m, &mut buf);",
        "        fb.fill_path(&buf, col);",
        "    }",
        "}",
        "",
        "/// Draw the Mission 90 special hunter form (`DefineSprite 1406` frame 12) at stage `(ox, oy)`.",
        "pub fn draw_hunter_mission90(fb: &mut Framebuffer, ox: f32, oy: f32) {",
        "    draw_solid_layers_affine(fb, HUNTER_M90_LAYERS, [1.0, 0.0, 0.0, 1.0, ox, oy], None, 1.0);",
        "}",
        "",
        "/// Draw a vectorized Mission 90 monster (`\"gm\"` or `\"truezakum\"`).",
        "/// Returns `false` for all other monster links.",
        "#[allow(clippy::too_many_arguments)]",
        "pub fn draw_vector_monster(",
        "    fb: &mut Framebuffer,",
        "    link: &str,",
        "    fidx: usize,",
        "    ox: f32,",
        "    oy: f32,",
        "    sc: f32,",
        "    tint: Option<([i32; 3], [i32; 3], i32)>,",
        "    alpha: f32,",
        ") -> bool {",
        "    if sc == 0.0 {",
        "        return true;",
        "    }",
        "    match link {",
        "        \"gm\" => {",
        "            let layers = if fidx == 0 {",
        "                GM_F0_LAYERS",
        "            } else {",
        "                GM_F1_LAYERS",
        "            };",
        "            draw_solid_layers_affine(fb, layers, [sc, 0.0, 0.0, sc, ox, oy], tint, alpha);",
        "            true",
        "        }",
        "        \"truezakum\" => {",
        "            let (arms, body) = if fidx == 0 {",
        "                (&TRUEZAKUM_F0_ARMS, TRUEZAKUM_F0_BODY)",
        "            } else {",
        "                (&TRUEZAKUM_F1_ARMS, TRUEZAKUM_F1_BODY)",
        "            };",
        "            for &[a, b, c, d, tx, ty] in arms {",
        "                draw_solid_layers_affine(",
        "                    fb,",
        "                    TRUEZAKUM_ARM_LAYERS,",
        "                    [sc * a, sc * b, sc * c, sc * d, ox + sc * tx, oy + sc * ty],",
        "                    tint,",
        "                    alpha,",
        "                );",
        "            }",
        "            let [a, b, c, d, tx, ty] = body;",
        "            draw_solid_layers_affine(",
        "                fb,",
        "                TRUEZAKUM_BODY_LAYERS,",
        "                [sc * a, sc * b, sc * c, sc * d, ox + sc * tx, oy + sc * ty],",
        "                tint,",
        "                alpha,",
        "            );",
        "            true",
        "        }",
        "        _ => false,",
        "    }",
        "}",
        "",
    ])

    out.extend([
        "/// Draw the badge shield icon (`use_new` selects uncompressed `badges.png` vs SWF `1592`).",
        "pub fn draw_badge_shield(",
        "    fb: &mut Framebuffer,",
        "    x: f32,",
        "    y: f32,",
        "    dw: f32,",
        "    dh: f32,",
        "    use_new: bool,",
        ") {",
        "    let (w, h, rgba): (u32, u32, &'static [u8]) = if use_new {",
        f"        ({bnw}, {bnh}, &BADGE_SHIELD_NEW_RGBA)",
        "    } else {",
        f"        ({bow}, {boh}, &BADGE_SHIELD_ORIG_RGBA)",
        "    };",
        "    fb.blit_static_rgba(w, h, rgba, x, y, dw, dh);",
        "}",
        "",
        "/// Draw a skill icon (`skill_id` in `1..=25`) at `(x, y)` with `alpha`.",
        "/// `use_new` selects the 2.1.0 uncompressed/rebuilt icons; `false` uses original SWF sprites.",
        "pub fn draw_skill_icon_alpha(",
        "    fb: &mut Framebuffer,",
        "    skill_id: usize,",
        "    x: f32,",
        "    y: f32,",
        "    for_popup: bool,",
        "    alpha: f32,",
        "    use_new: bool,",
        ") {",
        "    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;",
        "    if a == 0 {",
        "        return;",
        "    }",
        "    if !use_new && skill_id == 25 {",
        "        draw_fill_transformed(fb, SKILL_25_ORIG_BG_OPS, x, y, 1.0, 1.0, [255, 3, 74, a]);",
        "        draw_stroke_transformed(fb, SKILL_25_ORIG_BG_OPS, x, y, 1.0, 1.0, 1.0, [0, 0, 0, a], true);",
        "        draw_fill_transformed(fb, SKILL_25_ORIG_TRI_OPS, x, y, 1.0, 1.0, [102, 102, 102, a]);",
        "        draw_stroke_transformed(fb, SKILL_25_ORIG_TRI_OPS, x, y, 1.0, 1.0, 1.0, [0, 0, 0, a], true);",
        "        return;",
        "    }",
        "    let img: Option<(u32, u32, &'static [u8])> = if use_new {",
        "        match skill_id {",
    ])
    for sk_id in range(1, 26):
        sw, sh = skill_dims[sk_id]
        if sk_id == 20:
            out.append(
                f"            20 if for_popup => Some(({p20_w}, {p20_h}, &SKILL_ICON_20_POPUP_RGBA)),"
            )
        out.append(f"            {sk_id} => Some(({sw}, {sh}, &SKILL_ICON_{sk_id}_RGBA)),")
    out.extend([
        "            _ => None,",
        "        }",
        "    } else {",
        "        match skill_id {",
    ])
    for sk_id in range(1, 25):
        ow, oh = orig_skill_dims[sk_id]
        if sk_id == 20:
            out.append(
                f"            20 if for_popup => Some(({op20_w}, {op20_h}, &SKILL_ICON_ORIG_20_POPUP_RGBA)),"
            )
        out.append(f"            {sk_id} => Some(({ow}, {oh}, &SKILL_ICON_ORIG_{sk_id}_RGBA)),")
    out.extend([
        "            _ => None,",
        "        }",
        "    };",
        "    if let Some((w, h, rgba)) = img {",
        "        fb.blit_static_rgba_alpha(w, h, rgba, x, y, w as f32, h as f32, alpha);",
        "    }",
        "}",
        "",
        "/// Draw a skill icon (`skill_id` in `1..=25`) at `(x, y)` at full opacity.",
        "pub fn draw_skill_icon(",
        "    fb: &mut Framebuffer,",
        "    skill_id: usize,",
        "    x: f32,",
        "    y: f32,",
        "    for_popup: bool,",
        "    use_new: bool,",
        ") {",
        "    draw_skill_icon_alpha(fb, skill_id, x, y, for_popup, 1.0, use_new);",
        "}",
        "",
        "/// Draw the combat HUD `arrowtype` icon (`0..=4` = normal, bronze, steel, fury, judgment).",
        "pub fn draw_arrowtype_icon(fb: &mut Framebuffer, atf: usize, x: f32, y: f32, use_new: bool) {",
        "    match atf {",
        "        0 if use_new => {",
        f"            fb.blit_static_rgba({na_w}, {na_h}, &NORMAL_ARROWS_1411_RGBA, x, y, {na_w}.0, {na_h}.0);",
        "        }",
        "        0 => {",
        f"            fb.blit_static_rgba({ona_w}, {ona_h}, &NORMAL_ARROWS_ORIG_1411_RGBA, x, y, {ona_w}.0, {ona_h}.0);",
        "        }",
        "        1 => draw_skill_icon(fb, 6, x, y, false, use_new),",
        "        2 => draw_skill_icon(fb, 8, x, y, false, use_new),",
        "        3 => draw_skill_icon(fb, 11, x, y, false, use_new),",
        "        4 => draw_skill_icon(fb, 23, x, y, false, use_new),",
        "        _ => {}",
        "    }",
        "}",
        "",
        "/// Draw a `shottype` HUD/options icon (`st` in `2..=14`) at `(x, y)` with `alpha`.",
        "pub fn draw_shottype_icon(",
        "    fb: &mut Framebuffer,",
        "    st: i32,",
        "    x: f32,",
        "    y: f32,",
        "    alpha: f32,",
        "    use_new: bool,",
        ") {",
        "    let Some((skill_id, for_popup)) = (match st {",
        "        2 => Some((3, false)),",
        "        3 => Some((4, false)),",
        "        4 => Some((9, false)),",
        "        5 => Some((10, false)),",
        "        6 => Some((12, false)),",
        "        7 => Some((13, false)),",
        "        8 => Some((15, false)),",
        "        9 => Some((17, false)),",
        "        10 => Some((18, false)),",
        "        11 => Some((19, false)),",
        "        12 => Some((20, true)),",
        "        13 => Some((22, false)),",
        "        14 => Some((25, false)),",
        "        _ => None,",
        "    }) else {",
        "        return;",
        "    };",
        "    draw_skill_icon_alpha(fb, skill_id, x, y, for_popup, alpha, use_new);",
        "}",
        "",
    ])

    with open(OUT_PATH, "w", encoding="utf-8") as f:
        f.write("\n".join(out))
    print(f"Wrote {OUT_PATH} ({len(out)} lines)")


if __name__ == "__main__":
    main()
