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
        if target_w == 0 || target_h == 0 {
            return false;
        }
        self.valid = false;
        let Self {
            caches,
            target,
            target_size,
            valid,
        } = self;
        if *target_size != (target_w, target_h) || target.is_none() {
            *target = Pixmap::new(target_w, target_h);
            *target_size = (target_w, target_h);
            if target.is_none() {
                return false;
            }
        }
        let Some(target) = target.as_mut() else {
            return false;
        };
        target.pixels_mut().fill(PremultipliedColorU8::TRANSPARENT);

        let scale_x = target_w as f32 / W as f32;
        let scale_y = target_h as f32 / H as f32;
        let base = Transform::from_scale(scale_x, scale_y);

        let effects: Vec<[f64; 4]> = cmds.iter().filter_map(|c| c.raster_effect_rect()).collect();
        let mut ok = true;
        for cmd in cmds {
            if cmd.raster_effect_rect().is_some() {
                continue;
            }
            if !draw_cmd(target, caches, renderer, pack, cmd, base) {
                ok = false;
                break;
            }
        }
        if !ok {
            return false;
        }
        if !effects.is_empty() {
            paste_effects(target, pixels, &effects, scale_x, scale_y);
        }

        // tiny-skia stores premultiplied RGBA; the wgpu blit texture is
        // straight RGBA8 (matching the CPU framebuffer and web canvas).
        // Convert in place: a separate output buffer would double the
        // high-resolution target's RAM for no visual or API benefit.
        for dst in target.data_mut().chunks_exact_mut(4) {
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
        *valid = true;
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
}

fn draw_cmd(
    target: &mut Pixmap,
    caches: &mut Caches,
    renderer: &Renderer,
    pack: &AssetPack,
    cmd: &DrawCmd,
    base: Transform,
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
                if px.chunks_exact(4).all(|c| c[3] == 255) {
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
) {
    if pixels.len() < (W as usize) * (H as usize) * 4 {
        return;
    }
    const MARGIN: f32 = 2.0;
    let tw = target.width() as i32;
    let th = target.height() as i32;
    for r in effects {
        let x0 = ((r[0] as f32 - MARGIN).max(0.0) * scale_x).floor().max(0.0) as i32;
        let y0 = ((r[1] as f32 - MARGIN).max(0.0) * scale_y).floor().max(0.0) as i32;
        let x1 = (((r[0] + r[2]) as f32 + MARGIN).min(W as f32) * scale_x)
            .ceil()
            .min(tw as f32) as i32;
        let y1 = (((r[1] + r[3]) as f32 + MARGIN).min(H as f32) * scale_y)
            .ceil()
            .min(th as f32) as i32;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let rw = (x1 - x0) as u32;
        let rh = (y1 - y0) as u32;
        let Some(mut patch) = Pixmap::new(rw, rh) else {
            continue;
        };
        for py in y0..y1 {
            for px in x0..x1 {
                let sx = ((px as f32 + 0.5) / scale_x - 0.5).clamp(0.0, (W - 1) as f32);
                let sy = ((py as f32 + 0.5) / scale_y - 0.5).clamp(0.0, (H - 1) as f32);
                let c = sample_cpu_bilinear(pixels, sx, sy);
                let idx = ((py - y0) as u32 * rw + (px - x0) as u32) as usize;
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
}
