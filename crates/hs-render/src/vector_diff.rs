//! Shared command-stream diffing for retained vector replay.
//!
//! Both shells keep the previously replayed [`DrawCmd`] stream and re-render
//! only the pixel rectangles touched by changed commands:
//! - native (`hs-app` / [`crate::NativeVectorReplayer`]) uploads just those
//!   rectangles to its high-resolution texture;
//! - web (`hs-web`'s Canvas2D replayer) clears/clips just those rectangles
//!   before replaying commands intersecting them.
//!
//! The geometry helpers are backend-neutral and always compiled (no tiny-skia
//! dependency), so web and native share one implementation.

use crate::{DrawCmd, GlyphCmd, PathOp, H, W};

/// True when the command stream paints an opaque full-stage backdrop
/// (timeline `Background`, or an opaque full-stage `FillRect`). All shipped
/// panels start with one; with it every target pixel ends at alpha 255, so
/// premultiplied == straight and an untouched retained target stays valid.
pub fn opaque_backdrop(cmds: &[DrawCmd]) -> bool {
    cmds.iter().any(|c| match c {
        DrawCmd::Background { .. } => true,
        DrawCmd::FillRect { x, y, w, h, color } => {
            color[3] == 255 && *x <= 0 && *y <= 0 && *x + *w >= W as i32 && *y + *h >= H as i32
        }
        DrawCmd::FillRectCov { x, y, w, h, color } => {
            color[3] == 255 && *x <= 0.0 && *y <= 0.0 && *x + *w >= W as f32 && *y + *h >= H as f32
        }
        _ => false,
    })
}

fn union_rect(acc: &mut Option<[f64; 4]>, b: [f64; 4]) {
    if b[2] <= 0.0 || b[3] <= 0.0 {
        return;
    }
    match acc {
        None => *acc = Some(b),
        Some(a) => {
            let x0 = a[0].min(b[0]);
            let y0 = a[1].min(b[1]);
            let x1 = (a[0] + a[2]).max(b[0] + b[2]);
            let y1 = (a[1] + a[3]).max(b[1] + b[3]);
            *a = [x0, y0, x1 - x0, y1 - y0];
        }
    }
}

fn expand_rect(b: [f64; 4], m: f64) -> [f64; 4] {
    if b[2] <= 0.0 || b[3] <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    [b[0] - m, b[1] - m, b[2] + 2.0 * m, b[3] + 2.0 * m]
}

fn ops_bounds(ops: &[PathOp]) -> [f64; 4] {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut add = |x: f32, y: f32| {
        min_x = min_x.min(x as f64);
        min_y = min_y.min(y as f64);
        max_x = max_x.max(x as f64);
        max_y = max_y.max(y as f64);
    };
    for op in ops {
        match *op {
            PathOp::MoveTo(x, y) | PathOp::LineTo(x, y) => add(x, y),
            PathOp::QuadTo(cx, cy, ax, ay) => {
                add(cx, cy);
                add(ax, ay);
            }
            PathOp::Close => {}
        }
    }
    if min_x.is_finite() {
        [min_x, min_y, max_x - min_x, max_y - min_y]
    } else {
        [0.0, 0.0, 0.0, 0.0]
    }
}

/// Conservative stage-space `[x, y, w, h]` bounds of a draw command. Used
/// only to (a) grow the dirty rect for changed commands and (b) skip
/// commands that cannot touch a dirty region; over-estimating is always safe.
pub fn cmd_bounds(cmd: &DrawCmd) -> Option<[f64; 4]> {
    Some(match cmd {
        DrawCmd::Background { .. } => [0.0, 0.0, W as f64, H as f64],
        DrawCmd::Image {
            sw,
            sh,
            rx,
            ry,
            ox,
            oy,
            scale_x,
            scale_y,
            flip,
            rotation_deg,
            affine,
            ..
        } => {
            if *sw <= 0.0 || *sh <= 0.0 {
                return Some([0.0, 0.0, 0.0, 0.0]);
            }
            let (sw, sh) = (*sw as f64, *sh as f64);
            let (rx, ry, ox, oy) = (*rx as f64, *ry as f64, *ox as f64, *oy as f64);
            let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
            let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
            for (u, v) in [(0.0, 0.0), (sw, 0.0), (0.0, sh), (sw, sh)] {
                let qx = u - rx;
                let qy = v - ry;
                let (lx, ly) = if let Some(a) = affine {
                    (
                        a[0] as f64 * qx + a[1] as f64 * qy,
                        a[2] as f64 * qx + a[3] as f64 * qy,
                    )
                } else if let Some(rot) = rotation_deg {
                    let th = (*rot as f64).to_radians();
                    let (c, s) = (th.cos(), th.sin());
                    (c * qx - s * qy, s * qx + c * qy)
                } else {
                    let kx = if *flip {
                        -(*scale_x as f64)
                    } else {
                        *scale_x as f64
                    };
                    (kx * qx, *scale_y as f64 * qy)
                };
                let px = ox + lx;
                let py = oy + ly;
                min_x = min_x.min(px);
                max_x = max_x.max(px);
                min_y = min_y.min(py);
                max_y = max_y.max(py);
            }
            expand_rect([min_x, min_y, max_x - min_x, max_y - min_y], 1.0)
        }
        DrawCmd::StaticImage { x, y, dw, dh, .. } => {
            expand_rect([*x as f64, *y as f64, *dw as f64, *dh as f64], 1.0)
        }
        DrawCmd::FillRect { x, y, w, h, .. } => [*x as f64, *y as f64, *w as f64, *h as f64],
        DrawCmd::FillRectCov { x, y, w, h, .. } => [*x as f64, *y as f64, *w as f64, *h as f64],
        DrawCmd::FillRRect { x, y, w, h, .. } => {
            expand_rect([*x as f64, *y as f64, *w as f64, *h as f64], 1.0)
        }
        DrawCmd::StrokeFillRect { x, y, w, h, sw, .. } => expand_rect(
            [*x as f64, *y as f64, *w as f64, *h as f64],
            *sw as f64 * 0.5 + 1.0,
        ),
        DrawCmd::StrokeRectCov { x, y, w, h, sw, .. } => expand_rect(
            [*x as f64, *y as f64, *w as f64, *h as f64],
            *sw as f64 * 0.5 + 1.0,
        ),
        DrawCmd::Pill { x, y, w, h, .. } => {
            expand_rect([*x as f64, *y as f64, *w as f64, *h as f64], 1.5)
        }
        DrawCmd::ButtonFace { x, y, w, h, .. } | DrawCmd::DirectWriteRect { x, y, w, h } => {
            [*x as f64, *y as f64, *w as f64, *h as f64]
        }
        DrawCmd::FillStrokePoly {
            points,
            sw,
            stroke,
            fill,
        } => {
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for p in points {
                min_x = min_x.min(p[0] as f64);
                min_y = min_y.min(p[1] as f64);
                max_x = max_x.max(p[0] as f64);
                max_y = max_y.max(p[1] as f64);
            }
            if !min_x.is_finite() {
                [0.0, 0.0, 0.0, 0.0]
            } else {
                let b = [min_x, min_y, max_x - min_x, max_y - min_y];
                let m = if *sw > 0.0 && stroke[3] > 0 {
                    *sw as f64 * 2.0 + 1.0
                } else if fill[3] > 0 {
                    1.0
                } else {
                    return Some([0.0, 0.0, 0.0, 0.0]);
                };
                expand_rect(b, m)
            }
        }
        DrawCmd::FillStrokeEllipse {
            cx,
            cy,
            rx,
            ry,
            sw,
            stroke,
            fill,
        } => {
            if *rx <= 0.0 || *ry <= 0.0 {
                return Some([0.0, 0.0, 0.0, 0.0]);
            }
            let b = [
                (*cx - *rx) as f64,
                (*cy - *ry) as f64,
                (*rx * 2.0) as f64,
                (*ry * 2.0) as f64,
            ];
            let m = if *sw > 0.0 && stroke[3] > 0 {
                *sw as f64 * 0.5 + 1.0
            } else if fill[3] > 0 {
                1.0
            } else {
                return Some([0.0, 0.0, 0.0, 0.0]);
            };
            expand_rect(b, m)
        }
        DrawCmd::FillPath { ops, color } => {
            if color[3] == 0 {
                [0.0, 0.0, 0.0, 0.0]
            } else {
                expand_rect(ops_bounds(ops), 1.0)
            }
        }
        DrawCmd::FillPathGrad { ops, .. } => expand_rect(ops_bounds(ops), 1.0),
        DrawCmd::StrokePath {
            ops, width, color, ..
        } => {
            if color[3] == 0 || *width <= 0.0 {
                [0.0, 0.0, 0.0, 0.0]
            } else {
                expand_rect(ops_bounds(ops), *width as f64 * 2.0 + 1.0)
            }
        }
        DrawCmd::GlyphRun {
            size,
            alpha,
            rotation,
            glyphs,
            ..
        } => {
            if glyphs.is_empty() || *alpha <= 0.0 {
                return Some([0.0, 0.0, 0.0, 0.0]);
            }
            let mut b: Option<[f64; 4]> = None;
            for g in glyphs {
                union_rect(&mut b, glyph_bounds(g, *size, *rotation));
            }
            b.unwrap_or([0.0, 0.0, 0.0, 0.0])
        }
    })
}

pub(crate) fn glyph_bounds(g: &GlyphCmd, size: f32, rotation: Option<[f32; 3]>) -> [f64; 4] {
    let sz = size as f64;
    let mut b = [
        g.x as f64 - sz * 0.6,
        g.y as f64 - sz * 1.3,
        sz * 2.0,
        sz * 1.9,
    ];
    if let Some([px, py, deg]) = rotation {
        let th = (deg as f64).to_radians();
        let (c, s) = (th.cos(), th.sin());
        let (px, py) = (px as f64, py as f64);
        let rot = |x: f64, y: f64| -> (f64, f64) {
            let dx = x - px;
            let dy = y - py;
            (px + c * dx - s * dy, py + s * dx + c * dy)
        };
        let mut r = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for (x, y) in [
            (b[0], b[1]),
            (b[0] + b[2], b[1]),
            (b[0], b[1] + b[3]),
            (b[0] + b[2], b[1] + b[3]),
        ] {
            let (rx, ry) = rot(x, y);
            r[0] = r[0].min(rx);
            r[1] = r[1].min(ry);
            r[2] = r[2].max(rx);
            r[3] = r[3].max(ry);
        }
        b = [r[0], r[1], r[2] - r[0], r[3] - r[1]];
    }
    expand_rect(b, 2.0)
}

/// Stage-space bounds of the pixels that differ between an old and new
/// command at the same index. For glyph runs with unchanged style this is
/// only the changed glyphs, so an animated digit in a wide run does not
/// dirty the whole run.
fn changed_cmd_bounds(old: &DrawCmd, new: &DrawCmd) -> Option<[f64; 4]> {
    if let (
        DrawCmd::GlyphRun {
            size: s1,
            color: c1,
            alpha: a1,
            rotation: r1,
            device_text: d1,
            device_gamma: g1,
            glyphs: old_g,
        },
        DrawCmd::GlyphRun {
            size: s2,
            color: c2,
            alpha: a2,
            rotation: r2,
            device_text: d2,
            device_gamma: g2,
            glyphs: new_g,
        },
    ) = (old, new)
    {
        if s1 == s2 && c1 == c2 && a1 == a2 && r1 == r2 && d1 == d2 && g1 == g2 {
            let lcp = old_g.iter().zip(new_g).take_while(|(a, b)| a == b).count();
            let max_lcs = (old_g.len() - lcp).min(new_g.len() - lcp);
            let lcs = old_g
                .iter()
                .rev()
                .zip(new_g.iter().rev())
                .take(max_lcs)
                .take_while(|(a, b)| a == b)
                .count();
            let mut u: Option<[f64; 4]> = None;
            for g in &old_g[lcp..old_g.len() - lcs] {
                union_rect(&mut u, glyph_bounds(g, *s1, *r1));
            }
            for g in &new_g[lcp..new_g.len() - lcs] {
                union_rect(&mut u, glyph_bounds(g, *s1, *r1));
            }
            return Some(u.unwrap_or([0.0, 0.0, 0.0, 0.0]));
        }
    }
    let mut u: Option<[f64; 4]> = None;
    union_rect(&mut u, cmd_bounds(old)?);
    union_rect(&mut u, cmd_bounds(new)?);
    Some(u.unwrap_or([0.0, 0.0, 0.0, 0.0]))
}

fn stage_rect_to_px(
    b: [f64; 4],
    sx: f32,
    sy: f32,
    tw: u32,
    th: u32,
) -> Option<(u32, u32, u32, u32)> {
    if b[2] <= 0.0 || b[3] <= 0.0 {
        return None;
    }
    let x0 = ((b[0] * sx as f64).floor() as i64 - 4).clamp(0, tw as i64);
    let y0 = ((b[1] * sy as f64).floor() as i64 - 4).clamp(0, th as i64);
    let x1 = (((b[0] + b[2]) * sx as f64).ceil() as i64 + 4).clamp(0, tw as i64);
    let y1 = (((b[1] + b[3]) * sy as f64).ceil() as i64 + 4).clamp(0, th as i64);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((x0 as u32, y0 as u32, x1 as u32, y1 as u32))
}

/// Longest-common-subsequence alignment of two command slices, as
/// `(old_idx, new_idx)` pairs. Command lists are short, so the DP is tiny;
/// it keeps unchanged commands aligned when one command is inserted or
/// removed (a death/despawn shifting the tail of the list) so the dirty
/// rect covers only the actually changed commands.
fn command_lcs(old: &[DrawCmd], new: &[DrawCmd], dp: &mut Vec<u32>, out: &mut Vec<(usize, usize)>) {
    let n = old.len();
    let m = new.len();
    let stride = m + 1;
    let need = (n + 1) * stride;
    dp.clear();
    dp.resize(need, 0);
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * stride + j] = if old[i] == new[j] {
                1 + dp[(i + 1) * stride + j + 1]
            } else {
                dp[(i + 1) * stride + j].max(dp[i * stride + j + 1])
            };
        }
    }
    out.clear();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old[i] == new[j] {
            out.push((i, j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * stride + j] >= dp[i * stride + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
}

fn push_gap_bounds(old: &[DrawCmd], new: &[DrawCmd], out: &mut Vec<[f64; 4]>) -> bool {
    let paired = old.len().min(new.len());
    for i in 0..paired {
        let Some(b) = changed_cmd_bounds(&old[i], &new[i]) else {
            return false;
        };
        out.push(b);
    }
    for cmd in old[paired..].iter().chain(new[paired..].iter()) {
        let Some(b) = cmd_bounds(cmd) else {
            return false;
        };
        out.push(b);
    }
    true
}

/// Merge an overlapping pixel rect into `rects`; keeps regions disjoint so
/// each is replayed and uploaded exactly once.
fn push_merged_rect(rects: &mut Vec<(u32, u32, u32, u32)>, r: (u32, u32, u32, u32)) {
    rects.push(r);
    loop {
        let mut merged = false;
        'outer: for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let (ax, ay, aw, ah) = rects[i];
                let (bx, by, bw, bh) = rects[j];
                let (ax1, ay1) = (ax + aw, ay + ah);
                let (bx1, by1) = (bx + bw, by + bh);
                if ax < bx1 && bx < ax1 && ay < by1 && by < ay1 {
                    let x0 = ax.min(bx);
                    let y0 = ay.min(by);
                    let x1 = ax1.max(bx1);
                    let y1 = ay1.max(by1);
                    rects[i] = (x0, y0, x1 - x0, y1 - y0);
                    rects.swap_remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            break;
        }
    }
}

/// Returns `None` when a changed command has unknown bounds (force full
/// replay), `Some(vec![])` for an identical stream, otherwise the disjoint
/// merged pixel rects touched by the changed commands.
pub fn diff_dirty(
    prev: &[DrawCmd],
    cur: &[DrawCmd],
    effects: &[[f64; 4]],
    sx: f32,
    sy: f32,
    tw: u32,
    th: u32,
) -> Option<Vec<(u32, u32, u32, u32)>> {
    let lcp = prev.iter().zip(cur).take_while(|(a, b)| a == b).count();
    let max_lcs = (prev.len() - lcp).min(cur.len() - lcp);
    let lcs = prev
        .iter()
        .rev()
        .zip(cur.iter().rev())
        .take(max_lcs)
        .take_while(|(a, b)| a == b)
        .count();
    let old_changed = &prev[lcp..prev.len() - lcs];
    let new_changed = &cur[lcp..cur.len() - lcs];
    // Diff scratch is thread-local and reused across frames: steady-state
    // incremental replay allocates only the returned dirty rect list on the
    // rare frames that change anything.
    thread_local! {
        static SCRATCH: std::cell::RefCell<DiffScratch> = std::cell::RefCell::new(DiffScratch::default());
    }
    #[derive(Default)]
    struct DiffScratch {
        bounds: Vec<[f64; 4]>,
        matches: Vec<(usize, usize)>,
        dp: Vec<u32>,
    }
    SCRATCH.with(|cell| {
        let mut s = cell.borrow_mut();
        let DiffScratch {
            bounds,
            matches,
            dp,
        } = &mut *s;
        bounds.clear();
        const LCS_LIMIT: usize = 128;
        if old_changed.is_empty() && new_changed.is_empty() {
            // Identical streams (no command changes).
        } else if old_changed.len() <= LCS_LIMIT && new_changed.len() <= LCS_LIMIT {
            command_lcs(old_changed, new_changed, dp, matches);
            let (mut oi, mut ni) = (0usize, 0usize);
            for (mo, mn) in matches
                .iter()
                .copied()
                .chain(std::iter::once((old_changed.len(), new_changed.len())))
            {
                if !push_gap_bounds(&old_changed[oi..mo], &new_changed[ni..mn], bounds) {
                    return None;
                }
                oi = mo + 1;
                ni = mn + 1;
            }
        } else if !push_gap_bounds(old_changed, new_changed, bounds) {
            return None;
        }
        // Raster-effect paste rects are recomposited from CPU pixels every
        // replay; always include them in the dirty regions.
        bounds.extend_from_slice(effects);
        let mut rects: Vec<(u32, u32, u32, u32)> = Vec::new();
        for b in bounds.iter() {
            if let Some((x0, y0, x1, y1)) = stage_rect_to_px(*b, sx, sy, tw, th) {
                push_merged_rect(&mut rects, (x0, y0, x1 - x0, y1 - y0));
            }
        }
        Some(rects)
    })
}
