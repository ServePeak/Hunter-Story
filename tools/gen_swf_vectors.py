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
from collections import defaultdict

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
XML_PATH = os.path.join(ROOT, "analysis", "hunter.xml")
OUT_PATH = os.path.join(ROOT, "crates", "hs-render", "src", "swf_vectors.rs")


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

    # 8. Untouched SWF badge header shield bitmap (DefineBitsLossless2 1592, 32x32)
    b1592 = None
    for t in tags:
        if t.attrib.get("type") == "DefineBitsLossless2Tag" and t.attrib.get("characterID") == "1592":
            b1592 = t
            break
    if b1592 is None:
        raise RuntimeError("DefineBitsLossless2 1592 not found in hunter.xml")
    bw = int(b1592.attrib["bitmapWidth"])
    bh = int(b1592.attrib["bitmapHeight"])
    ct_size = int(b1592.attrib["bitmapColorTableSize"]) + 1
    braw = zlib.decompress(bytes.fromhex(b1592.attrib["zlibBitmapData"]))
    bpal = []
    for i in range(ct_size):
        r, g, b, a = braw[i * 4 : i * 4 + 4]
        if 0 < a < 255:
            r = min(255, round(r * 255.0 / a))
            g = min(255, round(g * 255.0 / a))
            b = min(255, round(b * 255.0 / a))
        elif a == 0:
            r, g, b = 0, 0, 0
        bpal.append((r, g, b, a))
    boff = ct_size * 4
    bstride = (bw + 3) & ~3
    brgba = []
    for y in range(bh):
        row = boff + y * bstride
        for x in range(bw):
            brgba.extend(bpal[braw[row + x]])

    out.extend([
        f"/// Untouched SWF badge shield bitmap (`DefineBitsLossless2 1592`, {bw}x{bh} straight RGBA).",
        f"pub const BADGE_SHIELD_1592_W: u32 = {bw};",
        f"pub const BADGE_SHIELD_1592_H: u32 = {bh};",
        f"pub static BADGE_SHIELD_1592_RGBA: [u8; {len(brgba)}] = [",
    ])
    for i in range(0, len(brgba), 16):
        chunk = ", ".join(str(v) for v in brgba[i : i + 16])
        out.append(f"    {chunk},")
    out.extend(["];", ""])

    # 9. Untouched SWF skill icons (skills 1..=24 bitmaps + skill 25 vector shape 1303)
    lossless_tags = {}
    for t in tags:
        if t.attrib.get("type") in ("DefineBitsLosslessTag", "DefineBitsLossless2Tag"):
            lossless_tags[t.attrib["characterID"]] = t

    def decode_lossless(cid, flip_x=False):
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
        rgba = []
        for y in range(h):
            row = off + y * stride
            for x in range(w):
                sx = (w - 1 - x) if flip_x else x
                rgba.extend(pal[raw[row + sx]])
        return w, h, rgba

    def emit_static_rgba(sym_name, w, h, rgba, doc):
        out.append(f"/// {doc} ({w}x{h} straight RGBA).")
        out.append(f"static {sym_name}: [u8; {len(rgba)}] = [")
        for i in range(0, len(rgba), 16):
            chunk = ", ".join(str(v) for v in rgba[i : i + 16])
            out.append(f"    {chunk},")
        out.extend(["];", ""])

    skill_bmps = [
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
    skill_dims = {}
    for sk_id, cid, flip_x in skill_bmps:
        sw, sh, srgba = decode_lossless(cid, flip_x=flip_x)
        skill_dims[sk_id] = (sw, sh)
        flip_note = ", flipped horizontally" if flip_x else ""
        tag_kind = lossless_tags[cid].attrib["type"][:-3]
        emit_static_rgba(
            f"SKILL_ICON_{sk_id}_RGBA",
            sw,
            sh,
            srgba,
            f"Skill #{sk_id} icon (`{tag_kind} {cid}`{flip_note})",
        )
    # Skill #20 is unflipped on grid (DefineShape 1322) and flipped in popup (DefineShape 1294).
    p20_w, p20_h, p20_rgba = decode_lossless("1293", flip_x=True)
    emit_static_rgba(
        "SKILL_ICON_20_POPUP_RGBA",
        p20_w,
        p20_h,
        p20_rgba,
        "Skill #20 popup icon (`DefineBitsLossless 1293`, flipped horizontally per DefineShape 1294)",
    )

    # Skill #25 exact vector shape (DefineShape 1303)
    s1303 = parse_swf_shape(shapes["1303"], "1303")
    s1303_bg_loops = get_fill_loops_for_color(s1303, (255, 3, 74, 255), "1303_bg")
    s1303_tri_loops = get_fill_loops_for_color(s1303, (102, 102, 102, 255), "1303_tri")
    if not s1303_bg_loops or not s1303_tri_loops:
        raise RuntimeError("Failed to extract DefineShape 1303 loops for skill #25")
    s1303_outer_loop = [max(s1303_bg_loops, key=loop_bbox_area)]
    write_ops_const(out, "SKILL_25_BG_OPS", loops_to_ops(s1303_outer_loop, twip_to_px))
    write_ops_const(out, "SKILL_25_TRI_OPS", loops_to_ops(s1303_tri_loops, twip_to_px))

    out.extend([
        "/// Draw an untouched SWF skill icon (`skill_id` in `1..=25`) at `(x, y)`.",
        "/// Skills 1..=24 use exact SWF `DefineBitsLossless[2]` RGBA bitmaps (32x32 or 32x31);",
        "/// skill 25 (`DefineShape 1303`) draws exact SWF vector paths.",
        "pub fn draw_skill_icon(",
        "    fb: &mut Framebuffer,",
        "    skill_id: usize,",
        "    x: f32,",
        "    y: f32,",
        "    for_popup: bool,",
        ") {",
        "    if skill_id == 25 {",
        "        draw_fill_transformed(fb, SKILL_25_BG_OPS, x, y, 1.0, 1.0, [255, 3, 74, 255]);",
        "        draw_stroke_transformed(fb, SKILL_25_BG_OPS, x, y, 1.0, 1.0, 1.0, [0, 0, 0, 255], true);",
        "        draw_fill_transformed(fb, SKILL_25_TRI_OPS, x, y, 1.0, 1.0, [102, 102, 102, 255]);",
        "        draw_stroke_transformed(fb, SKILL_25_TRI_OPS, x, y, 1.0, 1.0, 1.0, [0, 0, 0, 255], true);",
        "        return;",
        "    }",
        "    let img: Option<(u32, u32, &'static [u8])> = match skill_id {",
    ])
    for sk_id in range(1, 25):
        sw, sh = skill_dims[sk_id]
        if sk_id == 20:
            out.append(
                f"        20 if for_popup => Some(({p20_w}, {p20_h}, &SKILL_ICON_20_POPUP_RGBA)),"
            )
        out.append(f"        {sk_id} => Some(({sw}, {sh}, &SKILL_ICON_{sk_id}_RGBA)),")
    out.extend([
        "        _ => None,",
        "    };",
        "    if let Some((w, h, rgba)) = img {",
        "        fb.blit_static_rgba(w, h, rgba, x, y, w as f32, h as f32);",
        "    }",
        "}",
        "",
    ])

    with open(OUT_PATH, "w", encoding="utf-8") as f:
        f.write("\n".join(out))
    print(f"Wrote {OUT_PATH} ({len(out)} lines)")


if __name__ == "__main__":
    main()
