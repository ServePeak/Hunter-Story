//! Native CPU high-resolution replay of the vector command stream (Phase B).
//!
//! The authoritative 640x300 software framebuffer stays the parity oracle and
//! fallback. When New quality is selected on native shells (desktop, Android,
//! iOS), the native shell records the same [`DrawCmd`] stream as the web
//! Canvas2D backend and replays it here at the physical display resolution
//! with tiny-skia (pure Rust, cross-compiles for NDK/iOS). Bitmap art stays
//! raster; code-drawn shapes, borders, gradients and text glyph outlines are
//! replayed as resolution-independent geometry.
//!
//! Raster image effects the backend cannot reproduce faithfully (baked
//! button-face recolors, non-identity SWF color matrices, and direct CPU
//! pixel patches) are composited from the authoritative CPU framebuffer as
//! localized source-over patches, mirroring `hs-web`'s `VectorReplayer`.

use crate::{DrawCmd, GlyphCmd, PathGradient, PathOp, Renderer, H, W};
use ab_glyph::{Font, FontArc, GlyphId, PxScale, ScaleFont};
use hs_assets::AssetPack;
use std::collections::HashMap;
use tiny_skia::{
    BlendMode, Color, ColorU8, FillRule, FilterQuality, GradientStop, LineCap, LineJoin, Paint,
    Path, PathBuilder, Pixmap, PixmapPaint, PixmapRef, Point, PremultipliedColorU8, Rect,
    SpreadMode, Stroke, Transform,
};

const GLYPH_CACHE_LIMIT: usize = 4096;

#[derive(Default)]
struct Caches {
    /// Isolated per-sprite pixmaps keyed by atlas rect `(sx, sy, sw, sh)`.
    sprites: HashMap<(u32, u32, u32, u32), Pixmap>,
    /// Cached embedded static bitmaps keyed by raw slice pointer.
    static_images: HashMap<usize, Pixmap>,
    /// Cached glyph outlines in pixel units relative to (caret_x, baseline_y).
    glyphs: HashMap<(u8, u16, u32, u32), Option<Path>>,
    /// Last decoded timeline background frame.
    bg: Option<Pixmap>,
    bg_frame: usize,
}

/// Stateful native vector replay cache owned by the shell.
#[derive(Default)]
pub struct NativeVectorReplayer {
    caches: Caches,
    target: Option<Pixmap>,
    target_size: (u32, u32),
    valid: bool,
    /// Previous command stream and raster state for retained-mode redraws.
    prev_cmds: Vec<DrawCmd>,
    prev_size: (u32, u32),
    prev_opaque: bool,
    /// Disjoint sub-rects of the target changed by the last successful
    /// replay, in target pixels. Empty after a successful replay means the
    /// target is byte-identical to the previous one (no upload needed).
    dirty: Vec<(u32, u32, u32, u32)>,
    /// Reusable pixel buffer for dirty-rect replay (bounded retained size).
    scratch_buf: Vec<u8>,
}

impl NativeVectorReplayer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replay `cmds` into a `target_w x target_h` high-resolution RGBA target.
    /// Returns false only if the target allocation fails; on false the caller
    /// must present the authoritative 640x300 CPU frame instead.
    pub fn replay(
        &mut self,
        renderer: &Renderer,
        pack: &AssetPack,
        cmds: &[DrawCmd],
        target_w: u32,
        target_h: u32,
        pixels: &[u8],
    ) -> bool {
        self.replay_owned(renderer, pack, cmds.to_vec(), target_w, target_h, pixels)
    }

    /// Owned variant of [`Self::replay`]: takes the recorded command stream
    /// without cloning it, retaining it for the next frame's dirty diff.
    ///
    /// Retained mode: when the command stream's opaque full-screen backdrop
    /// is unchanged and the new commands differ only inside small regions,
    /// only those regions are re-rendered (into a scratch pixmap, then
    /// copied over the target) and reported via [`Self::dirty_rects`].
    /// Otherwise the whole target is replayed.
    pub fn replay_owned(
        &mut self,
        renderer: &Renderer,
        pack: &AssetPack,
        cmds: Vec<DrawCmd>,
        target_w: u32,
        target_h: u32,
        pixels: &[u8],
    ) -> bool {
        if target_w == 0 || target_h == 0 {
            return false;
        }
        self.valid = false;
        self.dirty.clear();
        let resized = self.target_size != (target_w, target_h) || self.target.is_none();
        if resized {
            self.target = Pixmap::new(target_w, target_h);
            self.target_size = (target_w, target_h);
            if self.target.is_none() {
                return false;
            }
        }
        let scale_x = target_w as f32 / W as f32;
        let scale_y = target_h as f32 / H as f32;
        let base = Transform::from_scale(scale_x, scale_y);
        let cur = cmds.as_slice();
        let opaque = opaque_backdrop(cur);
        let effects: Vec<[f64; 4]> = cur.iter().filter_map(|c| c.raster_effect_rect()).collect();

        // Retained dirty-rect path. Requires an opaque full-screen backdrop
        // in both the previous and current streams so straight == premul
        // (alpha 255 everywhere) and the untouched target stays valid.
        if !resized
            && opaque
            && self.prev_opaque
            && self.prev_size == (target_w, target_h)
            && !self.prev_cmds.is_empty()
        {
            if let Some(rects) = diff_dirty(
                &self.prev_cmds,
                cur,
                &effects,
                scale_x,
                scale_y,
                target_w,
                target_h,
            ) {
                if rects.is_empty() {
                    self.prev_cmds = cmds;
                    self.prev_size = (target_w, target_h);
                    self.prev_opaque = opaque;
                    self.valid = true;
                    return true;
                }
                let total_area: u64 = rects.iter().map(|&(_, _, w, h)| w as u64 * h as u64).sum();
                let max_area = (target_w as u64 * target_h as u64) / 4;
                if total_area <= max_area.max(1) {
                    let ok = {
                        let Self {
                            caches,
                            target,
                            scratch_buf,
                            ..
                        } = self;
                        match target.as_mut() {
                            Some(t) => rects.iter().all(|&(x, y, w, h)| {
                                replay_region(
                                    t,
                                    scratch_buf,
                                    caches,
                                    renderer,
                                    pack,
                                    cur,
                                    &effects,
                                    pixels,
                                    scale_x,
                                    scale_y,
                                    x,
                                    y,
                                    x + w,
                                    y + h,
                                )
                            }),
                            None => false,
                        }
                    };
                    if ok {
                        self.prev_cmds = cmds;
                        self.prev_size = (target_w, target_h);
                        self.prev_opaque = opaque;
                        self.valid = true;
                        self.dirty = rects;
                        return true;
                    }
                }
            }
        }

        // Full replay. With an opaque full-screen backdrop, the backdrop
        // itself repaints every pixel (alpha 255), so no clear and no
        // premultiplied->straight conversion is needed (premul == straight
        // at alpha 255). Non-opaque streams keep the old clear + convert.
        let ok = {
            let Self { caches, target, .. } = self;
            let Some(t) = target.as_mut() else {
                return false;
            };
            if !opaque {
                t.pixels_mut().fill(PremultipliedColorU8::TRANSPARENT);
            }
            let ok = draw_cmds(t, caches, renderer, pack, cur, base, None);
            if ok && !effects.is_empty() {
                paste_effects(t, pixels, &effects, scale_x, scale_y, 0, 0);
            }
            if ok && !opaque {
                // tiny-skia stores premultiplied RGBA; the wgpu blit texture
                // is straight RGBA8. Convert in place.
                for dst in t.data_mut().chunks_exact_mut(4) {
                    let a = dst[3];
                    if a == 0 {
                        dst.fill(0);
                    } else if a < 255 {
                        let inv = 255.0 / a as f32;
                        dst[0] = (dst[0] as f32 * inv).round().min(255.0) as u8;
                        dst[1] = (dst[1] as f32 * inv).round().min(255.0) as u8;
                        dst[2] = (dst[2] as f32 * inv).round().min(255.0) as u8;
                    }
                }
            }
            ok
        };
        if !ok {
            self.prev_cmds.clear();
            self.prev_opaque = false;
            return false;
        }
        self.prev_cmds = cmds;
        self.prev_size = (target_w, target_h);
        self.prev_opaque = opaque;
        self.valid = true;
        self.dirty.push((0, 0, target_w, target_h));
        true
    }

    /// Straight RGBA8 pixels of the last successful [`Self::replay`] target,
    /// sized `target_w * target_h * 4`.
    pub fn pixels(&self) -> &[u8] {
        if self.valid {
            self.target.as_ref().map(|t| t.data()).unwrap_or(&[])
        } else {
            &[]
        }
    }

    /// Disjoint regions of the target that changed in the last successful
    /// replay, in target pixels `(x, y, w, h)`. Empty means unchanged (skip
    /// upload); a single full-target rect is reported on resize, full
    /// redraws or fallback from the incremental path.
    pub fn dirty_rects(&self) -> &[(u32, u32, u32, u32)] {
        if self.valid {
            &self.dirty
        } else {
            &[]
        }
    }
}

/// True when the command stream paints an opaque full-stage backdrop
/// (timeline `Background`, or an opaque full-stage `FillRect`). All shipped
/// panels start with one; with it every target pixel ends at alpha 255, so
/// premultiplied == straight and an untouched retained target stays valid.
fn opaque_backdrop(cmds: &[DrawCmd]) -> bool {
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
fn cmd_bounds(cmd: &DrawCmd) -> Option<[f64; 4]> {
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

/// Conservative stage-space bounds of a single glyph's outline.
fn glyph_bounds(g: &GlyphCmd, size: f32, rotation: Option<[f32; 3]>) -> [f64; 4] {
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
fn command_lcs(old: &[DrawCmd], new: &[DrawCmd]) -> Vec<(usize, usize)> {
    let n = old.len();
    let m = new.len();
    let stride = m + 1;
    let mut dp = vec![0u32; (n + 1) * stride];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * stride + j] = if old[i] == new[j] {
                1 + dp[(i + 1) * stride + j + 1]
            } else {
                dp[(i + 1) * stride + j].max(dp[i * stride + j + 1])
            };
        }
    }
    let mut out = Vec::new();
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
    out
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
fn diff_dirty(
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
    let mut bounds: Vec<[f64; 4]> = Vec::new();
    const LCS_LIMIT: usize = 128;
    if old_changed.is_empty() && new_changed.is_empty() {
        // Identical streams (no command changes).
    } else if old_changed.len() <= LCS_LIMIT && new_changed.len() <= LCS_LIMIT {
        let matches = command_lcs(old_changed, new_changed);
        let (mut oi, mut ni) = (0usize, 0usize);
        for (mo, mn) in matches
            .iter()
            .copied()
            .chain(std::iter::once((old_changed.len(), new_changed.len())))
        {
            if !push_gap_bounds(&old_changed[oi..mo], &new_changed[ni..mn], &mut bounds) {
                return None;
            }
            oi = mo + 1;
            ni = mn + 1;
        }
    } else if !push_gap_bounds(old_changed, new_changed, &mut bounds) {
        return None;
    }
    // Raster-effect paste rects are recomposited from CPU pixels every
    // replay; always include them in the dirty regions.
    bounds.extend_from_slice(effects);
    let mut rects: Vec<(u32, u32, u32, u32)> = Vec::new();
    for b in bounds {
        if let Some((x0, y0, x1, y1)) = stage_rect_to_px(b, sx, sy, tw, th) {
            push_merged_rect(&mut rects, (x0, y0, x1 - x0, y1 - y0));
        }
    }
    Some(rects)
}

fn draw_cmds(
    target: &mut Pixmap,
    caches: &mut Caches,
    renderer: &Renderer,
    pack: &AssetPack,
    cmds: &[DrawCmd],
    base: Transform,
    region: Option<[f32; 4]>,
) -> bool {
    for cmd in cmds {
        if cmd.raster_effect_rect().is_some() {
            continue;
        }
        if let Some(r) = region {
            if let Some(b) = cmd_bounds(cmd) {
                if b[2] <= 0.0 || b[3] <= 0.0 {
                    continue;
                }
                let (bx, by, bw, bh) = (b[0] as f32, b[1] as f32, b[2] as f32, b[3] as f32);
                if bx + bw < r[0] || r[0] + r[2] < bx || by + bh < r[1] || r[1] + r[3] < by {
                    continue;
                }
            }
        }
        if !draw_cmd(target, caches, renderer, pack, cmd, base, region) {
            return false;
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn replay_region(
    target: &mut Pixmap,
    scratch_buf: &mut Vec<u8>,
    caches: &mut Caches,
    renderer: &Renderer,
    pack: &AssetPack,
    cmds: &[DrawCmd],
    effects: &[[f64; 4]],
    pixels: &[u8],
    sx: f32,
    sy: f32,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
) -> bool {
    let w = x1 - x0;
    let h = y1 - y0;
    if w == 0 || h == 0 {
        return true;
    }
    // Pad the scratch by 2 target pixels on every side: tiny-skia edge
    // clipping at the pixmap boundary can change coverage by one unit on the
    // last row/column, so only the interior is rendered identically to the
    // full-size target and copied back.
    const PAD: u32 = 2;
    let sw = w + 2 * PAD;
    let sh = h + 2 * PAD;
    let Some(int_size) = tiny_skia::IntSize::from_wh(sw, sh) else {
        return false;
    };
    let Some(need_bytes) = (sw as usize)
        .checked_mul(sh as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return false;
    };
    // Reuse the buffer across frames/regions: dirty rect dimensions vary each
    // tick, so reallocating a Pixmap per region wastes CPU on alloc + zero.
    let mut data = std::mem::take(scratch_buf);
    if data.len() < need_bytes {
        data.resize(need_bytes, 0);
    } else {
        data.truncate(need_bytes);
    }
    let Some(mut scr) = Pixmap::from_vec(data, int_size) else {
        return false;
    };
    scr.pixels_mut().fill(PremultipliedColorU8::TRANSPARENT);
    let ox = x0 as i32 - PAD as i32;
    let oy = y0 as i32 - PAD as i32;
    // Map full-target coordinates into the scratch pixmap: base first, then
    // translate by -(ox,oy).
    let local_base = Transform::from_translate(-(ox as f32), -(oy as f32))
        .pre_concat(Transform::from_scale(sx, sy));
    let region = [
        ox as f32 / sx - 1.0,
        oy as f32 / sy - 1.0,
        sw as f32 / sx + 2.0,
        sh as f32 / sy + 2.0,
    ];
    let ok = draw_cmds(
        &mut scr,
        caches,
        renderer,
        pack,
        cmds,
        local_base,
        Some(region),
    );
    if ok && !effects.is_empty() {
        paste_effects(&mut scr, pixels, effects, sx, sy, ox, oy);
    }
    if ok {
        let tw = target.width() as usize;
        let sw_us = sw as usize;
        let w_us = w as usize;
        for row in 0..h as usize {
            let local_row = row + PAD as usize;
            let src_start = local_row * sw_us * 4 + PAD as usize * 4;
            let src = &scr.data()[src_start..src_start + w_us * 4];
            let dst_off = ((y0 as usize + row) * tw + x0 as usize) * 4;
            target.data_mut()[dst_off..dst_off + w_us * 4].copy_from_slice(src);
        }
    }
    *scratch_buf = scr.take();
    // Do not retain a large scratch allocation (RAM-first on low-end devices).
    if need_bytes > 262_144 * 4 {
        *scratch_buf = Vec::new();
    }
    ok
}

fn draw_cmd(
    target: &mut Pixmap,
    caches: &mut Caches,
    renderer: &Renderer,
    pack: &AssetPack,
    cmd: &DrawCmd,
    base: Transform,
    region: Option<[f32; 4]>,
) -> bool {
    match cmd {
        DrawCmd::Background { frame } => {
            let paint = PixmapPaint {
                quality: FilterQuality::Bilinear,
                ..Default::default()
            };
            pack.frame_with(*frame, |px| {
                if px.len() != (W * H * 4) as usize {
                    return false;
                }
                // Timeline frames are opacity-forced to 255 on decode, so
                // straight RGBA is already premultiplied: draw directly from
                // the pack's frame cache with no 768 KiB staging copy.
                // Lazy frame packs (frame_pngs, `frames` empty) always come
                // through that alpha-forcing decoder; only manual packs
                // carrying in-memory `frames` need the scan.
                let opaque = pack.frames.is_empty() || px.chunks_exact(4).all(|c| c[3] == 255);
                if opaque {
                    let Some(src) = PixmapRef::from_bytes(px, W, H) else {
                        return false;
                    };
                    target.draw_pixmap(0, 0, src, &paint, base, None);
                    return true;
                }
                // Manual packs may carry alpha; premultiply into the cache.
                if caches.bg_frame != *frame || caches.bg.is_none() {
                    let Some(mut pm) = Pixmap::new(W, H) else {
                        return false;
                    };
                    for (dst, c) in pm.pixels_mut().iter_mut().zip(px.chunks_exact(4)) {
                        *dst = ColorU8::from_rgba(c[0], c[1], c[2], c[3]).premultiply();
                    }
                    caches.bg = Some(pm);
                    caches.bg_frame = *frame;
                }
                let Some(bg) = caches.bg.as_ref() else {
                    return false;
                };
                target.draw_pixmap(0, 0, bg.as_ref(), &paint, base, None);
                true
            })
            .unwrap_or(false)
        }

        DrawCmd::Image {
            sx,
            sy,
            sw,
            sh,
            rx,
            ry,
            ox,
            oy,
            scale_x,
            scale_y,
            flip,
            alpha,
            rotation_deg,
            affine,
            ..
        } => {
            let key = (*sx as u32, *sy as u32, *sw as u32, *sh as u32);
            if let std::collections::hash_map::Entry::Vacant(e) = caches.sprites.entry(key) {
                match build_sprite(pack, key.0, key.1, key.2, key.3) {
                    Some(pm) => {
                        e.insert(pm);
                    }
                    None => return false,
                }
            }
            let Some(sprite) = caches.sprites.get(&key) else {
                return false;
            };
            let alpha = (*alpha).clamp(0.0, 1.0);
            if alpha <= 0.0 {
                return true;
            }
            let (rx, ry, ox, oy) = (*rx, *ry, *ox, *oy);
            let stage = if let Some(a) = affine {
                // SWF row-major [a,b,c,d]: x'=a*x+b*y, y'=c*x+d*y, then +origin.
                Transform::from_translate(ox, oy)
                    .pre_concat(Transform::from_row(a[0], a[2], a[1], a[3], 0.0, 0.0))
                    .pre_concat(Transform::from_translate(-rx, -ry))
            } else if let Some(rot) = rotation_deg {
                Transform::from_translate(ox, oy)
                    .pre_concat(Transform::from_rotate(*rot))
                    .pre_concat(Transform::from_translate(-rx, -ry))
            } else {
                let kx = if *flip { -(*scale_x) } else { *scale_x };
                Transform::from_translate(ox, oy)
                    .pre_concat(Transform::from_scale(kx, *scale_y))
                    .pre_concat(Transform::from_translate(-rx, -ry))
            };
            target.draw_pixmap(
                0,
                0,
                sprite.as_ref(),
                &PixmapPaint {
                    opacity: alpha,
                    quality: FilterQuality::Bilinear,
                    ..Default::default()
                },
                base.pre_concat(stage),
                None,
            );
            true
        }

        DrawCmd::StaticImage {
            w,
            h,
            rgba,
            x,
            y,
            dw,
            dh,
            alpha,
        } => {
            let key = rgba.as_ptr() as usize;
            if let std::collections::hash_map::Entry::Vacant(e) = caches.static_images.entry(key) {
                let Some(pm) = build_static_image(*w, *h, rgba) else {
                    return false;
                };
                e.insert(pm);
            }
            let Some(img) = caches.static_images.get(&key) else {
                return false;
            };
            let alpha = (*alpha).clamp(0.0, 1.0);
            if alpha <= 0.0 || *w == 0 || *h == 0 {
                return true;
            }
            // Pixel-art icons keep nearest-neighbor scaling to stay crisp.
            let stage = Transform::from_translate(*x, *y)
                .pre_concat(Transform::from_scale(*dw / *w as f32, *dh / *h as f32));
            target.draw_pixmap(
                0,
                0,
                img.as_ref(),
                &PixmapPaint {
                    opacity: alpha,
                    quality: FilterQuality::Nearest,
                    ..Default::default()
                },
                base.pre_concat(stage),
                None,
            );
            true
        }

        DrawCmd::FillRect { x, y, w, h, color } => {
            fill_rect_stage(
                target, *x as f32, *y as f32, *w as f32, *h as f32, *color, base,
            );
            true
        }

        DrawCmd::FillRectCov { x, y, w, h, color } => {
            fill_rect_stage(target, *x, *y, *w, *h, *color, base);
            true
        }

        DrawCmd::FillRRect {
            x,
            y,
            w,
            h,
            r,
            color,
        } => {
            if let Some(path) = rounded_rect_path(*x, *y, *w, *h, *r) {
                let paint = solid_paint(*color);
                target.fill_path(&path, &paint, FillRule::Winding, base, None);
            }
            true
        }

        DrawCmd::StrokeFillRect {
            x,
            y,
            w,
            h,
            sw,
            stroke,
            fill,
        } => {
            if let Some(path) = rect_path(*x, *y, *w, *h) {
                if fill[3] > 0 {
                    let paint = solid_paint(*fill);
                    target.fill_path(&path, &paint, FillRule::Winding, base, None);
                }
                if *sw > 0.0 && stroke[3] > 0 {
                    let paint = solid_paint(*stroke);
                    let stroke = Stroke {
                        width: *sw,
                        ..Default::default()
                    };
                    target.stroke_path(&path, &paint, &stroke, base, None);
                }
            }
            true
        }

        DrawCmd::StrokeRectCov {
            x,
            y,
            w,
            h,
            sw,
            color,
        } => {
            if *sw > 0.0 && color[3] > 0 {
                if let Some(path) = rect_path(*x, *y, *w, *h) {
                    let paint = solid_paint(*color);
                    let stroke = Stroke {
                        width: *sw,
                        ..Default::default()
                    };
                    target.stroke_path(&path, &paint, &stroke, base, None);
                }
            }
            true
        }

        DrawCmd::Pill {
            x,
            y,
            w,
            h,
            r,
            fill,
        } => {
            if let Some(path) = rounded_rect_path(*x, *y, *w, *h, *r) {
                let paint = solid_paint(*fill);
                target.fill_path(&path, &paint, FillRule::Winding, base, None);
                let stroke_paint = solid_paint([0, 0, 0, 255]);
                let stroke = Stroke {
                    width: 1.0,
                    ..Default::default()
                };
                target.stroke_path(&path, &stroke_paint, &stroke, base, None);
            }
            true
        }

        DrawCmd::FillStrokePoly {
            points,
            sw,
            stroke,
            fill,
        } => {
            if points.len() >= 2 {
                let mut pb = PathBuilder::new();
                pb.move_to(points[0][0], points[0][1]);
                for p in &points[1..] {
                    pb.line_to(p[0], p[1]);
                }
                pb.close();
                if let Some(path) = pb.finish() {
                    if fill[3] > 0 && points.len() >= 3 {
                        let paint = solid_paint(*fill);
                        target.fill_path(&path, &paint, FillRule::Winding, base, None);
                    }
                    if *sw > 0.0 && stroke[3] > 0 {
                        let paint = solid_paint(*stroke);
                        let stroke = Stroke {
                            width: *sw,
                            line_join: LineJoin::Miter,
                            ..Default::default()
                        };
                        target.stroke_path(&path, &paint, &stroke, base, None);
                    }
                }
            }
            true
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
            if *rx > 0.0 && *ry > 0.0 {
                if let Some(oval) = Rect::from_xywh(*cx - *rx, *cy - *ry, *rx * 2.0, *ry * 2.0)
                    .and_then(PathBuilder::from_oval)
                {
                    if fill[3] > 0 {
                        let paint = solid_paint(*fill);
                        target.fill_path(&oval, &paint, FillRule::Winding, base, None);
                    }
                    if *sw > 0.0 && stroke[3] > 0 {
                        let paint = solid_paint(*stroke);
                        let stroke = Stroke {
                            width: *sw,
                            ..Default::default()
                        };
                        target.stroke_path(&oval, &paint, &stroke, base, None);
                    }
                }
            }
            true
        }

        DrawCmd::FillPath { ops, color } => {
            if color[3] > 0 && !ops.is_empty() {
                if let Some(path) = path_from_ops(ops) {
                    let paint = solid_paint(*color);
                    target.fill_path(&path, &paint, FillRule::EvenOdd, base, None);
                }
            }
            true
        }

        DrawCmd::FillPathGrad { ops, grad } => {
            if ops.is_empty() {
                return true;
            }
            let stops: Vec<GradientStop> = match grad {
                PathGradient::Linear { stops, .. } | PathGradient::Radial { stops, .. } => stops
                    .iter()
                    .map(|(t, c)| GradientStop::new(t.clamp(0.0, 1.0), color4(*c)))
                    .collect(),
            };
            let shader = match grad {
                PathGradient::Linear { x0, y0, x1, y1, .. } => tiny_skia::LinearGradient::new(
                    Point::from_xy(*x0, *y0),
                    Point::from_xy(*x1, *y1),
                    stops,
                    SpreadMode::Pad,
                    Transform::identity(),
                ),
                PathGradient::Radial { cx, cy, r, .. } => tiny_skia::RadialGradient::new(
                    Point::from_xy(*cx, *cy),
                    Point::from_xy(*cx, *cy),
                    r.max(0.001),
                    stops,
                    SpreadMode::Pad,
                    Transform::identity(),
                ),
            };
            if let (Some(shader), Some(path)) = (shader, path_from_ops(ops)) {
                let paint = Paint {
                    shader,
                    ..Default::default()
                };
                target.fill_path(&path, &paint, FillRule::EvenOdd, base, None);
            }
            true
        }

        DrawCmd::StrokePath {
            ops,
            width,
            color,
            round,
        } => {
            if color[3] > 0 && *width > 0.0 && !ops.is_empty() {
                if let Some(path) = path_from_ops(ops) {
                    let paint = solid_paint(*color);
                    let stroke = Stroke {
                        width: *width,
                        line_cap: if *round {
                            LineCap::Round
                        } else {
                            LineCap::Butt
                        },
                        line_join: if *round {
                            LineJoin::Round
                        } else {
                            LineJoin::Miter
                        },
                        ..Default::default()
                    };
                    target.stroke_path(&path, &paint, &stroke, base, None);
                }
            }
            true
        }

        DrawCmd::GlyphRun {
            size,
            color,
            alpha,
            rotation,
            glyphs,
            ..
        } => {
            if glyphs.is_empty() || *alpha <= 0.0 {
                return true;
            }
            let rot = match rotation {
                Some([px, py, deg]) => Transform::from_translate(*px, *py)
                    .pre_concat(Transform::from_rotate(*deg))
                    .pre_concat(Transform::from_translate(-*px, -*py)),
                None => Transform::identity(),
            };
            let run_tf = base.pre_concat(rot);
            let paint = color3_alpha(*color, *alpha);
            for g in glyphs {
                if let Some(r) = region {
                    let b = glyph_bounds(g, *size, *rotation);
                    if b[2] <= 0.0 || b[3] <= 0.0 {
                        continue;
                    }
                    let (bx, by) = (b[0] as f32, b[1] as f32);
                    let (bw, bh) = (b[2] as f32, b[3] as f32);
                    if bx + bw < r[0] || r[0] + r[2] < bx || by + bh < r[1] || r[1] + r[3] < by {
                        continue;
                    }
                }
                let key = glyph_key(renderer, *g, *size);
                if !caches.glyphs.contains_key(&key) {
                    let path = build_glyph_path(renderer, *g, *size);
                    if caches.glyphs.len() >= GLYPH_CACHE_LIMIT {
                        caches.glyphs.clear();
                    }
                    caches.glyphs.insert(key, path);
                }
                if let Some(Some(path)) = caches.glyphs.get(&key) {
                    let tf = run_tf.pre_concat(Transform::from_translate(g.x, g.y));
                    target.fill_path(path, &paint, FillRule::Winding, tf, None);
                }
            }
            true
        }

        // Effect commands are handled by raster_effect_rect() before draw_cmd.
        DrawCmd::ButtonFace { .. } | DrawCmd::DirectWriteRect { .. } => true,
    }
}

fn solid_paint(c: [u8; 4]) -> Paint<'static> {
    let mut p = Paint::default();
    if c[3] == 0 {
        p.set_color(Color::TRANSPARENT);
    } else {
        p.set_color_rgba8(c[0], c[1], c[2], c[3]);
    }
    p
}

fn color4(c: [u8; 4]) -> Color {
    if c[3] == 0 {
        Color::TRANSPARENT
    } else {
        Color::from_rgba8(c[0], c[1], c[2], c[3])
    }
}

fn color3_alpha(rgb: [u8; 3], alpha: f32) -> Paint<'static> {
    let a = alpha.clamp(0.0, 1.0);
    let mut p = Paint::default();
    p.set_color(
        Color::from_rgba(
            rgb[0] as f32 / 255.0,
            rgb[1] as f32 / 255.0,
            rgb[2] as f32 / 255.0,
            a,
        )
        .unwrap_or(Color::TRANSPARENT),
    );
    p
}

fn fill_rect_stage(
    target: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: [u8; 4],
    base: Transform,
) {
    if w <= 0.0 || h <= 0.0 || color[3] == 0 {
        return;
    }
    if let Some(rect) = Rect::from_xywh(x, y, w, h) {
        let paint = solid_paint(color);
        target.fill_rect(rect, &paint, base, None);
    }
}

fn rect_path(x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    Rect::from_xywh(x, y, w, h).map(PathBuilder::from_rect)
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = r.max(0.0).min(w * 0.5).min(h * 0.5);
    let mut pb = PathBuilder::new();
    if r <= 0.0001 {
        let rect = Rect::from_xywh(x, y, w, h)?;
        pb.push_rect(rect);
    } else {
        // Circular quarter-arc cubic approximation (kappa = 4*(sqrt(2)-1)/3).
        let k = r * 0.552_284_8;
        pb.move_to(x + r, y);
        pb.line_to(x + w - r, y);
        pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
        pb.line_to(x + w, y + h - r);
        pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
        pb.line_to(x + r, y + h);
        pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
        pb.line_to(x, y + r);
        pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
        pb.close();
    }
    pb.finish()
}

fn path_from_ops(ops: &[PathOp]) -> Option<Path> {
    let mut pb = PathBuilder::new();
    for op in ops {
        match *op {
            PathOp::MoveTo(x, y) => pb.move_to(x, y),
            PathOp::LineTo(x, y) => pb.line_to(x, y),
            PathOp::QuadTo(cx, cy, ax, ay) => pb.quad_to(cx, cy, ax, ay),
            PathOp::Close => pb.close(),
        }
    }
    pb.finish()
}

fn glyph_key(renderer: &Renderer, g: GlyphCmd, size: f32) -> (u8, u16, u32, u32) {
    let slot = glyph_slot(g.slot);
    let pscale = renderer.px_for_slot(slot, size);
    (g.slot, g.gid, pscale.x.to_bits(), pscale.y.to_bits())
}

fn glyph_slot(slot: u8) -> crate::FontSlot {
    match slot {
        1 => crate::FontSlot::Bold,
        2 => crate::FontSlot::BoldSub,
        3 => crate::FontSlot::Full,
        _ => crate::FontSlot::Regular,
    }
}

fn build_glyph_path(renderer: &Renderer, g: GlyphCmd, size: f32) -> Option<Path> {
    let slot = glyph_slot(g.slot);
    let font: &FontArc = renderer.font_for_slot(slot);
    let pscale: PxScale = renderer.px_for_slot(slot, size);
    let outline = font.outline(GlyphId(g.gid))?;
    let sf = font.as_scaled(pscale).scale_factor();
    let h = sf.horizontal;
    let v = -sf.vertical;
    let map = |p: ab_glyph::Point| (p.x * h, p.y * v);

    let mut pb = PathBuilder::new();
    let mut cur: Option<(f32, f32)> = None;
    let mut started = false;
    for curve in &outline.curves {
        let start = match curve {
            ab_glyph::OutlineCurve::Line(p0, _) => map(*p0),
            ab_glyph::OutlineCurve::Quad(p0, _, _) => map(*p0),
            ab_glyph::OutlineCurve::Cubic(p0, _, _, _) => map(*p0),
        };
        match cur {
            Some((cx, cy)) => {
                if (cx - start.0).abs() > 1e-4 || (cy - start.1).abs() > 1e-4 {
                    if started {
                        pb.close();
                    }
                    pb.move_to(start.0, start.1);
                }
            }
            None => pb.move_to(start.0, start.1),
        }
        match curve {
            ab_glyph::OutlineCurve::Line(_, p1) => {
                let (x, y) = map(*p1);
                pb.line_to(x, y);
                cur = Some((x, y));
            }
            ab_glyph::OutlineCurve::Quad(_, p1, p2) => {
                let (cx, cy) = map(*p1);
                let (x, y) = map(*p2);
                pb.quad_to(cx, cy, x, y);
                cur = Some((x, y));
            }
            ab_glyph::OutlineCurve::Cubic(_, p1, p2, p3) => {
                let (x1, y1) = map(*p1);
                let (x2, y2) = map(*p2);
                let (x, y) = map(*p3);
                pb.cubic_to(x1, y1, x2, y2, x, y);
                cur = Some((x, y));
            }
        }
        started = true;
    }
    if started {
        pb.close();
    }
    pb.finish()
}

fn build_sprite(pack: &AssetPack, sx: u32, sy: u32, sw: u32, sh: u32) -> Option<Pixmap> {
    if sw == 0 || sh == 0 {
        return None;
    }
    if sx.saturating_add(sw) > pack.atlas_w || sy.saturating_add(sh) > pack.atlas_h {
        return None;
    }
    let mut pm = Pixmap::new(sw, sh)?;
    let dst = pm.pixels_mut();
    for y in 0..sh {
        for x in 0..sw {
            let c = pack.texel(sx + x, sy + y);
            dst[(y * sw + x) as usize] = ColorU8::from_rgba(c[0], c[1], c[2], c[3]).premultiply();
        }
    }
    Some(pm)
}

fn build_static_image(w: u32, h: u32, rgba: &'static [u8]) -> Option<Pixmap> {
    if w == 0 || h == 0 || rgba.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }
    let mut pm = Pixmap::new(w, h)?;
    for (dst, c) in pm
        .pixels_mut()
        .iter_mut()
        .zip(rgba[..(w as usize) * (h as usize) * 4].chunks_exact(4))
    {
        *dst = ColorU8::from_rgba(c[0], c[1], c[2], c[3]).premultiply();
    }
    Some(pm)
}

/// Composite localized authoritative CPU-raster regions (baked button faces,
/// color-matrix sprites, direct-write patches) over the vector target.
fn paste_effects(
    target: &mut Pixmap,
    pixels: &[u8],
    effects: &[[f64; 4]],
    scale_x: f32,
    scale_y: f32,
    ox: i32,
    oy: i32,
) {
    if pixels.len() < (W as usize) * (H as usize) * 4 {
        return;
    }
    const MARGIN: f32 = 2.0;
    let tw = target.width() as i32;
    let th = target.height() as i32;
    for r in effects {
        let gx0 = ((r[0] as f32 - MARGIN).max(0.0) * scale_x).floor() as i32;
        let gy0 = ((r[1] as f32 - MARGIN).max(0.0) * scale_y).floor() as i32;
        let gx1 = (((r[0] + r[2]) as f32 + MARGIN).min(W as f32) * scale_x).ceil() as i32;
        let gy1 = (((r[1] + r[3]) as f32 + MARGIN).min(H as f32) * scale_y).ceil() as i32;
        // Intersect the global effect rect with this target's local bounds
        // ([ox, ox+tw) x [oy, oy+th)).
        let x0 = (gx0.max(ox) - ox).clamp(0, tw);
        let y0 = (gy0.max(oy) - oy).clamp(0, th);
        let x1 = (gx1.min(ox + tw) - ox).clamp(0, tw);
        let y1 = (gy1.min(oy + th) - oy).clamp(0, th);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let rw = (x1 - x0) as u32;
        let rh = (y1 - y0) as u32;
        let Some(mut patch) = Pixmap::new(rw, rh) else {
            continue;
        };
        for ly in y0..y1 {
            for lx in x0..x1 {
                let px = lx + ox;
                let py = ly + oy;
                let sx = ((px as f32 + 0.5) / scale_x - 0.5).clamp(0.0, (W - 1) as f32);
                let sy = ((py as f32 + 0.5) / scale_y - 0.5).clamp(0.0, (H - 1) as f32);
                let c = sample_cpu_bilinear(pixels, sx, sy);
                let idx = ((ly - y0) as u32 * rw + (lx - x0) as u32) as usize;
                patch.pixels_mut()[idx] = ColorU8::from_rgba(c[0], c[1], c[2], c[3]).premultiply();
            }
        }
        target.draw_pixmap(
            x0,
            y0,
            patch.as_ref() as PixmapRef,
            &PixmapPaint {
                opacity: 1.0,
                blend_mode: BlendMode::SourceOver,
                quality: FilterQuality::Nearest,
            },
            Transform::identity(),
            None,
        );
    }
}

fn sample_cpu_bilinear(pixels: &[u8], x: f32, y: f32) -> [u8; 4] {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let x1 = (x0 + 1).min(W as i32 - 1);
    let y1 = (y0 + 1).min(H as i32 - 1);
    let x0 = x0.clamp(0, W as i32 - 1);
    let y0 = y0.clamp(0, H as i32 - 1);
    let at = |px: i32, py: i32| -> [f32; 4] {
        let i = ((py as usize) * (W as usize) + px as usize) * 4;
        [
            pixels[i] as f32,
            pixels[i + 1] as f32,
            pixels[i + 2] as f32,
            pixels[i + 3] as f32,
        ]
    };
    let c00 = at(x0, y0);
    let c10 = at(x1, y0);
    let c01 = at(x0, y1);
    let c11 = at(x1, y1);
    let mut out = [0u8; 4];
    for ch in 0..4 {
        let top = c00[ch] + (c10[ch] - c00[ch]) * fx;
        let bot = c01[ch] + (c11[ch] - c01[ch]) * fx;
        out[ch] = (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Framebuffer, Panel};
    use hs_core::{Phase, Save, Sim};

    fn render_panel(panel: Panel, quality: u8) -> (AssetPack, Renderer, Framebuffer, Vec<DrawCmd>) {
        let pack = AssetPack::load();
        let renderer = Renderer::new(&pack);
        let mut sim = Sim::new(Save::default());
        sim.phase = Phase::Menu;
        sim.save.quality = quality;
        sim.intro_page = 1;
        let mut fb = Framebuffer::new();
        fb.start_recording();
        let mut zones = Vec::new();
        renderer.render_into(&sim, &pack, panel, 0, &mut fb, &mut zones);
        let cmds = fb.take_commands().expect("recording active");
        (pack, renderer, fb, cmds)
    }

    fn nearest_upscale(src: &[u8], dw: u32, dh: u32) -> Vec<u8> {
        let mut out = vec![0u8; (dw as usize) * (dh as usize) * 4];
        for y in 0..dh {
            let sy = (y as u64 * H as u64 / dh as u64) as usize;
            for x in 0..dw {
                let sx = (x as u64 * W as u64 / dw as u64) as usize;
                let si = (sy * W as usize + sx) * 4;
                let di = ((y as usize) * dw as usize + x as usize) * 4;
                out[di..di + 4].copy_from_slice(&src[si..si + 4]);
            }
        }
        out
    }

    fn diff_pixels(a: &[u8], b: &[u8]) -> usize {
        a.chunks_exact(4)
            .zip(b.chunks_exact(4))
            .filter(|(x, y)| x != y)
            .count()
    }

    #[test]
    fn native_replay_intro_is_vector_at_target_resolution() {
        let (pack, renderer, fb, cmds) = render_panel(Panel::Intro, hs_core::QUAL_NEW);
        let mut replayer = NativeVectorReplayer::new();
        assert!(replayer.replay(&renderer, &pack, &cmds, 1280, 600, &fb.pixels));
        let hi = replayer.pixels();
        assert_eq!(hi.len(), 1280 * 600 * 4);

        let white = hi
            .chunks_exact(4)
            .filter(|p| p[0] > 245 && p[1] > 245 && p[2] > 245 && p[3] == 255)
            .count();
        let ink = hi
            .chunks_exact(4)
            .filter(|p| p[0] < 40 && p[1] < 40 && p[2] < 40)
            .count();
        assert!(white > 1280 * 600 / 2, "intro background must be repainted");
        assert!(ink > 2_000, "intro text must be outlined, got {ink} ink px");

        let scaled = nearest_upscale(&fb.pixels, 1280, 600);
        let changed = diff_pixels(hi, &scaled);
        assert!(
            changed > 1280 * 600 / 100,
            "replay must differ from a nearest-neighbour CPU upscale, changed={changed}"
        );
    }

    #[test]
    fn native_replay_new_and_original_skill_icons_differ() {
        let (pack_new, renderer_new, fb_new, cmds_new) =
            render_panel(Panel::Skills, hs_core::QUAL_NEW);
        let (pack_old, renderer_old, fb_old, cmds_old) =
            render_panel(Panel::Skills, hs_core::QUAL_ORIGINAL);
        let mut new_replay = NativeVectorReplayer::new();
        let mut old_replay = NativeVectorReplayer::new();
        assert!(new_replay.replay(
            &renderer_new,
            &pack_new,
            &cmds_new,
            1280,
            600,
            &fb_new.pixels
        ));
        assert!(old_replay.replay(
            &renderer_old,
            &pack_old,
            &cmds_old,
            1280,
            600,
            &fb_old.pixels
        ));
        let changed = diff_pixels(new_replay.pixels(), old_replay.pixels());
        assert!(
            changed > 1_000,
            "New-quality replayed skill icons must differ from Original, changed={changed}"
        );
    }

    #[test]
    fn native_replay_rejects_zero_target() {
        let (pack, renderer, fb, cmds) = render_panel(Panel::Intro, hs_core::QUAL_NEW);
        let mut replayer = NativeVectorReplayer::new();
        assert!(!replayer.replay(&renderer, &pack, &cmds, 0, 600, &fb.pixels));
        assert!(replayer.pixels().is_empty());
    }
    #[test]
    fn native_replay_covers_menu_panels_and_combat() {
        let panels = [
            Panel::Intro,
            Panel::Menu,
            Panel::Missions,
            Panel::Shop,
            Panel::Skills,
            Panel::Badges,
            Panel::Options,
            Panel::Curiosity,
            Panel::AscendNag,
            Panel::AscendAlloc,
            Panel::TotalStats,
            Panel::SecretBadges,
            Panel::DeleteConfirm,
            Panel::Credits,
            Panel::Transfer,
            Panel::MoreOptions,
            Panel::Compare,
            Panel::SlotPicker,
        ];
        for panel in panels {
            let (pack, renderer, fb, cmds) = render_panel(panel, hs_core::QUAL_NEW);
            let mut replayer = NativeVectorReplayer::new();
            assert!(
                replayer.replay(&renderer, &pack, &cmds, 1280, 600, &fb.pixels),
                "{panel:?} replay must succeed"
            );
            assert_eq!(replayer.pixels().len(), 1280 * 600 * 4);
            assert!(
                replayer.pixels().chunks_exact(4).all(|p| p[3] == 255),
                "{panel:?} replay must end fully opaque (retained-target invariant)"
            );
        }

        let pack = AssetPack::load();
        let renderer = Renderer::new(&pack);
        let mut sim = Sim::new(Save::default());
        sim.start_mission("1");
        let mut fb = Framebuffer::new();
        fb.start_recording();
        let mut zones = Vec::new();
        renderer.render_into(&sim, &pack, Panel::Menu, 0, &mut fb, &mut zones);
        let cmds = fb.take_commands().expect("recording active");
        let mut replayer = NativeVectorReplayer::new();
        assert!(replayer.replay(&renderer, &pack, &cmds, 1280, 600, &fb.pixels));
        let changed = diff_pixels(replayer.pixels(), &nearest_upscale(&fb.pixels, 1280, 600));
        assert!(
            changed > 1280 * 600 / 100,
            "combat replay must be vector-rendered"
        );
    }

    #[test]
    fn native_replay_incremental_matches_full_byte_for_byte() {
        let pack = AssetPack::load();
        let renderer = Renderer::new(&pack);
        let mut sim = Sim::new(Save::default());
        sim.phase = Phase::Menu;
        sim.save.quality = hs_core::QUAL_NEW;
        sim.start_mission("1");
        for _ in 0..90 {
            sim.tick();
        }
        let mut fb = Framebuffer::new();
        let mut inc = NativeVectorReplayer::new();
        let mut partial_frames = 0;
        for t in 0..12usize {
            if t == 4 {
                sim.press_fire();
            }
            if t == 8 {
                sim.release_fire(500.0, 150.0);
            }
            sim.tick();
            fb.start_recording();
            let mut zones = Vec::new();
            renderer.render_into(&sim, &pack, Panel::Menu, 0, &mut fb, &mut zones);
            let cmds = fb.take_commands().expect("recording active");
            assert!(
                inc.replay(&renderer, &pack, &cmds, 1280, 600, &fb.pixels),
                "incremental frame {t}"
            );
            let mut full = NativeVectorReplayer::new();
            assert!(
                full.replay(&renderer, &pack, &cmds, 1280, 600, &fb.pixels),
                "full frame {t}"
            );
            assert_eq!(
                inc.pixels(),
                full.pixels(),
                "incremental frame {t} must match full replay byte-for-byte"
            );
            assert_eq!(full.dirty_rects(), &[(0, 0, 1280, 600)]);
            if inc.dirty_rects() != [(0, 0, 1280, 600)] {
                partial_frames += 1;
            }
            assert!(
                inc.pixels().chunks_exact(4).all(|p| p[3] == 255),
                "retained target must stay opaque at frame {t}"
            );
        }
        assert!(
            partial_frames > 0,
            "combat ticks should use retained dirty-rect redraws"
        );
    }

    #[test]
    fn native_replay_identical_stream_is_a_noop() {
        let (pack, renderer, fb, cmds) = render_panel(Panel::Menu, hs_core::QUAL_NEW);
        let mut r = NativeVectorReplayer::new();
        assert!(r.replay(&renderer, &pack, &cmds, 1280, 600, &fb.pixels));
        assert_eq!(r.dirty_rects(), &[(0, 0, 1280, 600)]);
        let first = r.pixels().to_vec();
        assert!(r.replay(&renderer, &pack, &cmds, 1280, 600, &fb.pixels));
        assert!(
            r.dirty_rects().is_empty(),
            "identical stream must skip upload"
        );
        assert_eq!(r.pixels(), first.as_slice());
        // Resize forces a full dirty rect.
        assert!(r.replay(&renderer, &pack, &cmds, 640, 300, &fb.pixels));
        assert_eq!(r.dirty_rects(), &[(0, 0, 640, 300)]);
    }

    #[test]
    fn native_replay_incremental_options_matches_full() {
        let pack = AssetPack::load();
        let renderer = Renderer::new(&pack);
        let mut sim = Sim::new(Save::default());
        sim.phase = Phase::Menu;
        sim.save.quality = hs_core::QUAL_NEW;
        sim.cursor_x = 135.85;
        sim.cursor_y = 161.35;
        sim.key_pick_digit(2);
        let mut fb = Framebuffer::new();
        let mut inc = NativeVectorReplayer::new();
        for t in 0..12usize {
            sim.tick();
            fb.start_recording();
            let mut zones = Vec::new();
            renderer.render_into(&sim, &pack, Panel::Options, 0, &mut fb, &mut zones);
            let cmds = fb.take_commands().expect("recording active");
            assert!(inc.replay(&renderer, &pack, &cmds, 1280, 600, &fb.pixels));
            let mut full = NativeVectorReplayer::new();
            assert!(full.replay(&renderer, &pack, &cmds, 1280, 600, &fb.pixels));
            assert_eq!(
                inc.pixels(),
                full.pixels(),
                "options frame {t} incremental must match full replay"
            );
        }
    }

    #[test]
    fn native_diff_alignment_ignores_shifted_commands() {
        let rect = |x: i32, y: i32, w: i32, h: i32, color: [u8; 4]| DrawCmd::FillRect {
            x,
            y,
            w,
            h,
            color,
        };
        let bg = rect(0, 0, W as i32, H as i32, [0, 0, 0, 255]);
        let a = rect(10, 10, 10, 10, [255, 0, 0, 255]);
        let removed = rect(100, 20, 20, 20, [0, 255, 0, 255]);
        let c = rect(400, 100, 80, 80, [255, 255, 0, 255]);
        let d = rect(500, 150, 20, 20, [0, 255, 255, 255]);
        let last_old = rect(50, 250, 10, 10, [255, 0, 255, 255]);
        let last_new = rect(52, 250, 10, 10, [255, 0, 255, 255]);
        let prev = vec![
            bg.clone(),
            a.clone(),
            removed,
            c.clone(),
            d.clone(),
            last_old,
        ];
        let cur = vec![bg, a, c, d, last_new];
        let Some(rects) = diff_dirty(&prev, &cur, &[], 1.0, 1.0, W, H) else {
            panic!("expected localized dirty rects");
        };
        assert!(!rects.is_empty());
        for &(x, y, w, h) in &rects {
            // The unchanged c/d commands shifted left but must not be
            // unioned into the dirty region; only removed and last_new
            // (around x 46..124) may contribute.
            assert!(
                x >= 40 && y >= 10 && x + w <= 140 && y + h <= 280,
                "dirty=({x},{y},{w},{h})"
            );
        }
    }

    #[test]
    fn native_replay_shifted_commands_matches_full_byte_for_byte() {
        let rect = |x: i32, y: i32, w: i32, h: i32, color: [u8; 4]| DrawCmd::FillRect {
            x,
            y,
            w,
            h,
            color,
        };
        let bg = rect(0, 0, W as i32, H as i32, [0, 0, 0, 255]);
        let red = rect(20, 20, 30, 30, [255, 0, 0, 255]);
        let green = rect(100, 100, 40, 40, [0, 255, 0, 255]);
        let blue = rect(200, 40, 30, 30, [0, 0, 255, 255]);
        let yellow = rect(320, 80, 20, 20, [255, 255, 0, 255]);
        let orange = rect(250, 150, 15, 15, [255, 128, 0, 255]);
        let frames = [
            vec![bg.clone(), red.clone(), green, blue.clone(), yellow.clone()],
            // Despawn green (shift blue/yellow left) and move yellow.
            vec![
                bg.clone(),
                red.clone(),
                blue.clone(),
                rect(322, 80, 20, 20, [255, 255, 0, 255]),
            ],
            // Insert orange in the middle (shift blue/yellow right).
            vec![
                bg,
                red,
                orange,
                blue,
                rect(322, 80, 20, 20, [255, 255, 0, 255]),
            ],
        ];
        let pack = AssetPack::load();
        let renderer = Renderer::new(&pack);
        let mut inc = NativeVectorReplayer::new();
        for (i, cmds) in frames.iter().enumerate() {
            assert!(inc.replay(&renderer, &pack, cmds, 1280, 600, &[]));
            let mut full = NativeVectorReplayer::new();
            assert!(full.replay(&renderer, &pack, cmds, 1280, 600, &[]));
            assert_eq!(
                inc.pixels(),
                full.pixels(),
                "shifted frame {i} must match full replay byte-for-byte"
            );
            if i > 0 {
                assert!(
                    !inc.dirty_rects().is_empty()
                        && !inc.dirty_rects().contains(&(0, 0, 1280, 600)),
                    "shifted frame {i} should stay on the retained dirty path"
                );
            }
        }
    }
}
