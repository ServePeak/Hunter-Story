//! 2.0.0 high-DPR Canvas2D replay of the hs-render vector command stream.
//!
//! The CPU always rasterizes a bit-exact 640x300 RGBA frame. When recording
//! is active, hs-render additionally emits the high-level [`DrawCmd`] stream
//! in stage coordinates. This module replays that stream to a
//! device-resolution canvas so code-drawn panels, borders, bars and text stay
//! crisp under DPR/browser zoom, while bitmap art (sprites, skill icons,
//! tiles, timeline backgrounds) is `drawImage`d from source — those stay
//! raster by owner decision.
//!
//! Safety: a frame containing an effect Canvas2D cannot reproduce faithfully
//! (the baked button-face recolor or direct CPU pixel patches) composites
//! those regions from the bit-exact CPU framebuffer. Non-identity SWF color
//! matrices replay directly as tinted sprite canvases. Any resource/upload
//! failure falls back, so a replay problem can never produce a blank or wrong
//! frame.
use hs_assets::AssetPack;
use hs_render::{
    apply_image_cxform, cmd_bounds, diff_dirty, opaque_backdrop, DrawCmd, PathGradient, PathOp, H,
    W,
};
use std::collections::HashMap;
use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData};

/// Offscreen source canvases and caches for one web shell. All canvases are
/// stage-sized (640x300) except isolated per-sprite canvases, which are
/// sized to each atlas sub-rect to prevent bilinear bleed across neighbors.
#[derive(Default)]
pub struct VectorReplayer {
    /// Isolated per-sprite RGBA canvases keyed by atlas `(sx, sy, sw, sh)`.
    sprites: HashMap<(u32, u32, u32, u32), HtmlCanvasElement>,
    /// Tinted sprite canvases keyed by atlas rect + SWF cxform matrix.
    tinted_sprites: HashMap<(u32, u32, u32, u32, [i32; 7]), HtmlCanvasElement>,
    /// Cached static embedded bitmaps keyed by raw slice pointer.
    static_images: HashMap<usize, HtmlCanvasElement>,
    /// Last decoded timeline background frame (640x300), reused across frames.
    bg: Option<HtmlCanvasElement>,
    bg_ctx: Option<CanvasRenderingContext2d>,
    bg_frame: usize,
    /// 640x300 CPU-frame staging canvas for the raster fallback path.
    raster: Option<HtmlCanvasElement>,
    raster_ctx: Option<CanvasRenderingContext2d>,
    /// Retained replay state for dirty-rect incremental replay (mirrors
    /// hs-render's `NativeVectorReplayer`): the previous command stream, its
    /// device size, whether it painted an opaque backdrop, and whether the
    /// canvas content still matches `prev_cmds`.
    prev_cmds: Vec<DrawCmd>,
    /// Superseded previous stream handed back to the framebuffer pool on the
    /// next rendered frame.
    recycled: Option<Vec<DrawCmd>>,
    prev_size: (f64, f64),
    prev_opaque: bool,
    retained_valid: bool,
}

impl VectorReplayer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Take the superseded previous command stream's buffers, if any, for
    /// [`hs_render::Framebuffer::recycle_commands`].
    pub fn take_recycled_commands(&mut self) -> Option<Vec<DrawCmd>> {
        self.recycled.take()
    }
    fn install_prev(&mut self, cmds: Vec<DrawCmd>) {
        let old = std::mem::replace(&mut self.prev_cmds, cmds);
        if self.recycled.is_none() {
            self.recycled = Some(old);
        }
    }

    fn make_canvas(w: u32, h: u32) -> Option<(HtmlCanvasElement, CanvasRenderingContext2d)> {
        let doc = web_sys::window().and_then(|win| win.document())?;
        let el = doc.create_element("canvas").ok()?;
        let canvas: HtmlCanvasElement = el.dyn_into().ok()?;
        canvas.set_width(w);
        canvas.set_height(h);
        let obj = canvas.get_context("2d").ok().flatten()?;
        let ctx: CanvasRenderingContext2d = obj.dyn_into().ok()?;
        Some((canvas, ctx))
    }

    /// Lazily create the two stage-sized scratch canvases (background +
    /// raster fallback). Failure is permanent for the session (no DOM), which
    /// simply keeps every frame on the raster path.
    fn ensure_scratch(&mut self) {
        if self.bg.is_none() {
            if let Some((c, ctx)) = Self::make_canvas(W, H) {
                self.bg = Some(c);
                self.bg_ctx = Some(ctx);
            }
        }
        if self.raster.is_none() {
            if let Some((c, ctx)) = Self::make_canvas(W, H) {
                self.raster = Some(c);
                self.raster_ctx = Some(ctx);
            }
        }
    }

    /// Return an isolated offscreen canvas containing only the atlas sub-rect
    /// `(sx, sy, sw, sh)`. Isolating sprites eliminates bilinear bleed across
    /// 0px-padded atlas neighbors during high-DPR Canvas2D scaling.
    fn get_sprite(
        &mut self,
        pack: &AssetPack,
        sx: u32,
        sy: u32,
        sw: u32,
        sh: u32,
        cxform: Option<[i32; 7]>,
    ) -> Option<HtmlCanvasElement> {
        if sw == 0 || sh == 0 {
            return None;
        }
        let aw = pack.atlas_w;
        let ah = pack.atlas_h;
        if sx.saturating_add(sw) > aw || sy.saturating_add(sh) > ah {
            return None;
        }
        let key = (sx, sy, sw, sh);
        if let Some(cx) = cxform {
            if let Some(c) = self.tinted_sprites.get(&(sx, sy, sw, sh, cx)) {
                return Some(c.clone());
            }
        } else if let Some(c) = self.sprites.get(&key) {
            return Some(c.clone());
        }
        let mut rgba: Vec<u8> = Vec::with_capacity((sw as usize) * (sh as usize) * 4);
        if !pack.atlas.is_empty() {
            let aw_us = aw as usize;
            let sw_us = sw as usize;
            let sx_us = sx as usize;
            for dy in 0..(sh as usize) {
                let row = ((sy as usize) + dy) * aw_us + sx_us;
                let s0 = row * 4;
                let s1 = s0 + sw_us * 4;
                let slice = pack.atlas.get(s0..s1)?;
                rgba.extend_from_slice(slice);
            }
        } else if !pack.atlas_block_off.is_empty() {
            for dy in 0..sh {
                for dx in 0..sw {
                    rgba.extend_from_slice(&pack.texel(sx + dx, sy + dy));
                }
            }
        } else if !pack.atlas_idx.is_empty() {
            let aw_us = aw as usize;
            let sw_us = sw as usize;
            let sx_us = sx as usize;
            for dy in 0..(sh as usize) {
                let row = ((sy as usize) + dy) * aw_us + sx_us;
                let idxs = pack.atlas_idx.get(row..row + sw_us)?;
                for &idx in idxs {
                    let px = pack
                        .palette
                        .get(idx as usize)
                        .copied()
                        .unwrap_or([0, 0, 0, 0]);
                    rgba.extend_from_slice(&px);
                }
            }
        } else {
            return None;
        }
        if let Some(cx) = cxform {
            for px in rgba.as_chunks_mut::<4>().0 {
                let out = apply_image_cxform(*px, cx);
                *px = out;
            }
        }
        let (canvas, ctx) = Self::make_canvas(sw, sh)?;
        let img = ImageData::new_with_u8_clamped_array_and_sh(wasm_bindgen::Clamped(&rgba), sw, sh)
            .ok()?;
        ctx.put_image_data(&img, 0.0, 0.0).ok()?;
        if let Some(cx) = cxform {
            self.tinted_sprites
                .insert((sx, sy, sw, sh, cx), canvas.clone());
        } else {
            self.sprites.insert(key, canvas.clone());
        }
        Some(canvas)
    }

    /// Return a cached offscreen canvas for a static embedded straight-RGBA bitmap.
    fn get_static_image(
        &mut self,
        w: u32,
        h: u32,
        rgba: &'static [u8],
    ) -> Option<HtmlCanvasElement> {
        if w == 0 || h == 0 || rgba.len() < (w * h * 4) as usize {
            return None;
        }
        let key = rgba.as_ptr() as usize;
        if let Some(c) = self.static_images.get(&key) {
            return Some(c.clone());
        }
        let (canvas, ctx) = Self::make_canvas(w, h)?;
        let img = ImageData::new_with_u8_clamped_array_and_sh(
            wasm_bindgen::Clamped(&rgba[..(w * h * 4) as usize]),
            w,
            h,
        )
        .ok()?;
        ctx.put_image_data(&img, 0.0, 0.0).ok()?;
        self.static_images.insert(key, canvas.clone());
        Some(canvas)
    }

    /// Returns true if the frame was presented to `main` at device scale:
    /// either fully vector-replayed, or vector-replayed with localized
    /// bit-exact CPU-raster pastes for the remaining raster effects
    /// (button faces, direct-write rects). False means the caller must
    /// present the whole bit-exact CPU frame via
    /// [`Self::fallback`] (a resource/upload failure before `main` is
    /// touched). `dev_w/dev_h` are the canvas backing-store size; `pixels` is
    /// the fully composited 640x300 CPU frame for the localized raster composite.
    pub fn try_replay(
        &mut self,
        main: &CanvasRenderingContext2d,
        pack: &AssetPack,
        cmds: Vec<DrawCmd>,
        dev_w: f64,
        dev_h: f64,
        pixels: &[u8],
    ) -> bool {
        // Raster image effects on bitmap art (the baked button-face recolor
        // and direct CPU pixel patches) have no vector/Canvas2D form.
        // Record their stage regions; instead of dropping the WHOLE frame to
        // CPU raster, replay the vector frame and composite just those regions
        // bit-exact from the authoritative CPU framebuffer below.
        let effects: Vec<[f64; 4]> = cmds.iter().filter_map(|c| c.raster_effect_rect()).collect();

        self.ensure_scratch();

        // Hybrid frames upload the CPU frame once for the localized pastes.
        // Do it before touching main so an upload failure leaves main
        // untouched and the caller's full fallback() reset/cover is clean.
        if !effects.is_empty() && !self.upload_raster(pixels) {
            self.retained_valid = false;
            return false;
        }

        let opaque = opaque_backdrop(&cmds);
        let incremental = self.retained_valid
            && self.prev_opaque
            && opaque
            && !self.prev_cmds.is_empty()
            && self.prev_size == (dev_w, dev_h);
        let sx = dev_w / W as f64;
        let sy = dev_h / H as f64;
        let mut dirty: Vec<(u32, u32, u32, u32)> = Vec::new();
        if incremental {
            match diff_dirty(
                &self.prev_cmds,
                &cmds,
                &effects,
                sx as f32,
                sy as f32,
                dev_w as u32,
                dev_h as u32,
            ) {
                Some(r) => dirty = r,
                None => self.retained_valid = false,
            }
        }
        let use_dirty = incremental && !dirty.is_empty();

        // Start every replay from a clean, identity-transformed backing so an
        // aborted prior frame cannot leak alpha/CTM state.
        main.set_global_alpha(1.0);
        let _ = main.set_global_composite_operation("source-over");
        main.set_image_smoothing_enabled(true);
        let _ = main.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
        if use_dirty {
            for &(x, y, w, h) in &dirty {
                main.clear_rect(x as f64, y as f64, w as f64, h as f64);
            }
        } else {
            main.clear_rect(0.0, 0.0, dev_w, dev_h);
        }
        let _ = main.set_transform(sx, 0.0, 0.0, sy, 0.0, 0.0);

        if use_dirty {
            // Replay only commands intersecting a dirty region, clipped to it
            // so a command cannot repaint outside the cleared rectangles.
            // Dirty rects already carry a 4px stage margin; expand the skip
            // test by 1px so boundary-touching commands are not culled.
            for cmd in &cmds {
                if cmd.raster_effect_rect().is_some() {
                    continue;
                }
                let Some(b) = cmd_bounds(cmd) else {
                    self.retained_valid = false;
                    return false;
                };
                let touched = dirty.iter().any(|&(x, y, w, h)| {
                    let dx0 = x as f64 / sx - 1.0;
                    let dy0 = y as f64 / sy - 1.0;
                    let dx1 = (x + w) as f64 / sx + 1.0;
                    let dy1 = (y + h) as f64 / sy + 1.0;
                    b[0] + b[2] > dx0 && dx1 > b[0] && b[1] + b[3] > dy0 && dy1 > b[1]
                });
                if !touched {
                    continue;
                }
                let ok = dirty.iter().all(|&(x, y, w, h)| {
                    main.save();
                    main.begin_path();
                    main.rect(x as f64 / sx, y as f64 / sy, w as f64 / sx, h as f64 / sy);
                    main.clip();
                    let drawn = self.draw_cmd(main, pack, cmd);
                    main.restore();
                    drawn
                });
                if !ok {
                    // Mid-frame resource failure: fallback() resets and covers.
                    self.retained_valid = false;
                    return false;
                }
            }
        } else {
            for cmd in &cmds {
                // Effect commands are not vector-drawn; their CPU result is
                // pasted as localized raster after the vector frame.
                if cmd.raster_effect_rect().is_some() {
                    continue;
                }
                if !self.draw_cmd(main, pack, cmd) {
                    // Mid-frame resource failure: fallback() resets and covers.
                    self.retained_valid = false;
                    return false;
                }
            }
        }

        if !effects.is_empty() {
            // Localized bit-exact raster composite. The staging canvas is
            // 640x300 = stage 1:1, so source and dest stage rects match under
            // the base stage->device transform. A 2px margin covers the CPU
            // sampler filtering/AA bleed (rotated/aniso edges).
            let margin = 2.0_f64;
            if let Some(rc) = &self.raster {
                for r in &effects {
                    let x0 = (r[0] - margin).max(0.0);
                    let y0 = (r[1] - margin).max(0.0);
                    let x1 = (r[0] + r[2] + margin).min(W as f64);
                    let y1 = (r[1] + r[3] + margin).min(H as f64);
                    if x1 <= x0 || y1 <= y0 {
                        continue;
                    }
                    let (sw, sh) = (x1 - x0, y1 - y0);
                    let _ = main
                        .draw_image_with_html_canvas_element_and_sw_and_sh_and_dx_and_dy_and_dw_and_dh(
                            rc, x0, y0, sw, sh, x0, y0, sw, sh,
                        );
                }
            }
        }

        self.install_prev(cmds);
        self.prev_size = (dev_w, dev_h);
        self.prev_opaque = opaque;
        self.retained_valid = true;
        true
    }

    /// Upload the fully composited 640x300 CPU frame to the staging canvas.
    /// Returns false if the 2D scratch context or ImageData allocation is
    /// unavailable (a permanent no-DOM/resource failure for the session).
    fn upload_raster(&mut self, pixels: &[u8]) -> bool {
        self.ensure_scratch();
        let mut uploaded = false;
        if let Some(rctx) = &self.raster_ctx {
            if let Ok(img) =
                ImageData::new_with_u8_clamped_array_and_sh(wasm_bindgen::Clamped(pixels), W, H)
            {
                if rctx.put_image_data(&img, 0.0, 0.0).is_ok() {
                    uploaded = true;
                }
            }
        }
        uploaded
    }

    /// Bit-exact whole-frame presentation path: reset replay state, upload
    /// the fully composited 640x300 CPU frame and `drawImage` it scaled to the
    /// device backing (bilinear upscale, the pre-2.0.0 look), fully covering an
    /// aborted vector frame with opaque pixels. Used for resource/upload
    /// failure; ordinary unsupported image effects are composited locally by
    /// [`Self::try_replay`] instead.
    pub fn fallback(
        &mut self,
        main: &CanvasRenderingContext2d,
        pixels: &[u8],
        dev_w: f64,
        dev_h: f64,
    ) {
        // The whole canvas is about to be overwritten; the retained dirty
        // state no longer describes its content.
        self.retained_valid = false;
        if self.recycled.is_none() {
            self.recycled = Some(std::mem::take(&mut self.prev_cmds));
        } else {
            self.prev_cmds.clear();
        }
        self.prev_opaque = false;
        let uploaded = self.upload_raster(pixels);

        main.set_global_alpha(1.0);
        let _ = main.set_global_composite_operation("source-over");
        main.set_image_smoothing_enabled(true);
        let _ = main.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
        main.clear_rect(0.0, 0.0, dev_w, dev_h);
        let sx = dev_w / W as f64;
        let sy = dev_h / H as f64;
        let _ = main.set_transform(sx, 0.0, 0.0, sy, 0.0, 0.0);

        if uploaded {
            if let Some(rc) = &self.raster {
                let _ = main.draw_image_with_html_canvas_element(rc, 0.0, 0.0);
            }
        }
    }

    /// Replay one command under the base stage->device transform. Returns
    /// false only when a required raster resource is unavailable, which
    /// aborts the frame to the CPU fallback.
    fn draw_cmd(
        &mut self,
        main: &CanvasRenderingContext2d,
        pack: &AssetPack,
        cmd: &DrawCmd,
    ) -> bool {
        match cmd {
            DrawCmd::Background { frame } => {
                let frame = *frame;
                let need_upload = self.bg_frame != frame || self.bg.is_none();
                if need_upload {
                    let mut ok = false;
                    if let Some(ctx) = &self.bg_ctx {
                        let mut buf = Vec::new();
                        if pack.frame_into(frame, &mut buf) {
                            if let Ok(img) = ImageData::new_with_u8_clamped_array_and_sh(
                                wasm_bindgen::Clamped(&buf),
                                W,
                                H,
                            ) {
                                if ctx.put_image_data(&img, 0.0, 0.0).is_ok() {
                                    self.bg_frame = frame;
                                    ok = true;
                                }
                            }
                        }
                    }
                    if !ok {
                        return false;
                    }
                }
                match &self.bg {
                    Some(bg) => {
                        let _ = main.draw_image_with_html_canvas_element(bg, 0.0, 0.0);
                    }
                    None => return false,
                }
                true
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
                cxform,
            } => {
                let Some(sprite) = self.get_sprite(
                    pack, *sx as u32, *sy as u32, *sw as u32, *sh as u32, *cxform,
                ) else {
                    return false;
                };
                let (sw, sh) = (*sw as f64, *sh as f64);
                let (rx, ry, ox, oy) = (*rx as f64, *ry as f64, *ox as f64, *oy as f64);

                main.save();
                main.set_global_alpha((*alpha as f64).clamp(0.0, 1.0));

                if let Some(aff) = affine {
                    // SWF place matrix M=[[a,b],[c,d]], dest=(ox,oy)+M*(src-reg).
                    // Canvas2D transform(p1,p2,p3,p4,..) maps x'=p1*x+p3*y,
                    // y'=p2*x+p4*y, so the row-major [a,b,c,d] maps to (a,c,b,d).
                    let _ = main.translate(ox, oy);
                    let _ = main.transform(
                        aff[0] as f64,
                        aff[2] as f64,
                        aff[1] as f64,
                        aff[3] as f64,
                        0.0,
                        0.0,
                    );
                    let _ = main.translate(-rx, -ry);
                } else if let Some(rot) = rotation_deg {
                    // Forward screen-space rotation about the registration
                    // point; Canvas2D rotate uses the same [cos -sin; sin cos].
                    let _ = main.translate(ox, oy);
                    let _ = main.rotate((*rot as f64).to_radians());
                    let _ = main.translate(-rx, -ry);
                } else {
                    // Axis-aligned placement; flip mirrors about the
                    // registration by negating the x scale.
                    let kx = if *flip { -(*scale_x) } else { *scale_x };
                    let _ = main.translate(ox, oy);
                    let _ = main.scale(kx as f64, *scale_y as f64);
                    let _ = main.translate(-rx, -ry);
                }

                let _ = main
                    .draw_image_with_html_canvas_element_and_dw_and_dh(&sprite, 0.0, 0.0, sw, sh);
                main.restore();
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
                let Some(img) = self.get_static_image(*w, *h, rgba) else {
                    return false;
                };
                // Pixel-art skill/badge icons: nearest-neighbor scaling keeps edges crisp.
                main.save();
                main.set_image_smoothing_enabled(false);
                if *alpha < 0.999 {
                    main.set_global_alpha(*alpha as f64);
                }
                let _ = main.draw_image_with_html_canvas_element_and_dw_and_dh(
                    &img, *x as f64, *y as f64, *dw as f64, *dh as f64,
                );
                main.restore();
                true
            }

            DrawCmd::FillRect { x, y, w, h, color } => {
                main.set_fill_style_str(&rgba4(*color));
                main.fill_rect(*x as f64, *y as f64, *w as f64, *h as f64);
                true
            }

            DrawCmd::FillRectCov { x, y, w, h, color } => {
                main.set_fill_style_str(&rgba4(*color));
                main.fill_rect(*x as f64, *y as f64, *w as f64, *h as f64);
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
                rounded_path(main, *x as f64, *y as f64, *w as f64, *h as f64, *r as f64);
                main.set_fill_style_str(&rgba4(*color));
                main.fill();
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
                let (x, y, w, h) = (*x as f64, *y as f64, *w as f64, *h as f64);
                main.begin_path();
                main.rect(x, y, w, h);
                main.set_fill_style_str(&rgba4(*fill));
                main.fill();
                main.set_stroke_style_str(&rgba4(*stroke));
                main.set_line_width(*sw as f64);
                main.stroke();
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
                main.begin_path();
                main.rect(*x as f64, *y as f64, *w as f64, *h as f64);
                main.set_stroke_style_str(&rgba4(*color));
                main.set_line_width(*sw as f64);
                main.stroke();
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
                rounded_path(main, *x as f64, *y as f64, *w as f64, *h as f64, *r as f64);
                main.set_fill_style_str(&rgba4(*fill));
                main.fill();
                // Fixed 1px black outline (stage units; the device transform
                // scales it like all other vector geometry).
                main.set_line_width(1.0);
                main.set_stroke_style_str("rgba(0,0,0,1)");
                main.stroke();
                true
            }

            DrawCmd::FillStrokePoly {
                points,
                sw,
                stroke,
                fill,
            } => {
                if points.len() >= 2 {
                    main.begin_path();
                    main.move_to(points[0][0] as f64, points[0][1] as f64);
                    for p in &points[1..] {
                        main.line_to(p[0] as f64, p[1] as f64);
                    }
                    main.close_path();
                    if fill[3] > 0 {
                        main.set_fill_style_str(&rgba4(*fill));
                        main.fill();
                    }
                    if *sw > 0.0 && stroke[3] > 0 {
                        main.set_stroke_style_str(&rgba4(*stroke));
                        main.set_line_width(*sw as f64);
                        main.set_line_join("miter");
                        main.stroke();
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
                main.begin_path();
                let _ = main.ellipse(
                    *cx as f64,
                    *cy as f64,
                    *rx as f64,
                    *ry as f64,
                    0.0,
                    0.0,
                    std::f64::consts::TAU,
                );
                if fill[3] > 0 {
                    main.set_fill_style_str(&rgba4(*fill));
                    main.fill();
                }
                if *sw > 0.0 && stroke[3] > 0 {
                    main.set_stroke_style_str(&rgba4(*stroke));
                    main.set_line_width(*sw as f64);
                    main.stroke();
                }
                true
            }

            DrawCmd::FillPath { ops, color } => {
                if color[3] > 0 && !ops.is_empty() {
                    trace_path_ops(main, ops);
                    main.set_fill_style_str(&rgba4(*color));
                    main.fill_with_canvas_winding_rule(web_sys::CanvasWindingRule::Evenodd);
                }
                true
            }

            DrawCmd::FillPathGrad { ops, grad } => {
                if !ops.is_empty() {
                    let g_opt = match grad {
                        PathGradient::Linear {
                            x0,
                            y0,
                            x1,
                            y1,
                            stops,
                        } => {
                            let g = main.create_linear_gradient(
                                *x0 as f64, *y0 as f64, *x1 as f64, *y1 as f64,
                            );
                            for (t, c) in stops {
                                let _ = g.add_color_stop(*t, &rgba4(*c));
                            }
                            Some(g)
                        }
                        PathGradient::Radial { cx, cy, r, stops } => main
                            .create_radial_gradient(
                                *cx as f64,
                                *cy as f64,
                                0.0,
                                *cx as f64,
                                *cy as f64,
                                (*r as f64).max(0.001),
                            )
                            .ok()
                            .inspect(|g| {
                                for (t, c) in stops {
                                    let _ = g.add_color_stop(*t, &rgba4(*c));
                                }
                            }),
                    };
                    if let Some(g) = g_opt {
                        trace_path_ops(main, ops);
                        main.set_fill_style_canvas_gradient(&g);
                        main.fill_with_canvas_winding_rule(web_sys::CanvasWindingRule::Evenodd);
                    }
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
                    main.save();
                    trace_path_ops(main, ops);
                    main.set_stroke_style_str(&rgba4(*color));
                    main.set_line_width(*width as f64);
                    let cap_join = if *round { "round" } else { "butt" };
                    let join = if *round { "round" } else { "miter" };
                    main.set_line_cap(cap_join);
                    main.set_line_join(join);
                    main.stroke();
                    main.restore();
                }
                true
            }

            DrawCmd::GlyphRun {
                size,
                color,
                alpha,
                rotation,
                device_text: _,
                device_gamma: _,
                glyphs,
            } => {
                main.save();
                if let Some([px, py, deg]) = rotation {
                    let _ = main.translate(*px as f64, *py as f64);
                    let _ = main.rotate((*deg as f64).to_radians());
                    let _ = main.translate(-(*px as f64), -(*py as f64));
                }
                main.set_global_alpha((*alpha as f64).clamp(0.0, 1.0));
                let col = format!("rgb({},{},{})", color[0], color[1], color[2]);
                main.set_fill_style_str(&col);
                main.set_text_align("left");
                main.set_text_baseline("alphabetic");

                // ab_glyph already did font selection, kerning and pen
                // placement; replay each source codepoint at its recorded
                // baseline origin. Slots 0 (Regular) and 3 (Full fallback) are
                // normal weight; slots 1 (Bold) and 2 (BoldSub) are bold.
                // The packed face is Arial Bold, so the metric-compatible
                // system family matches the embedded TTF for the owner check.
                let mut cur_bold: Option<bool> = None;
                for g in glyphs.iter() {
                    let bold = g.is_bold();
                    if cur_bold != Some(bold) {
                        let weight = if bold { "bold" } else { "normal" };
                        let font = format!(
                            "{} {:.2}px HSArial, Arial, Helvetica, sans-serif",
                            weight, *size as f64
                        );
                        main.set_font(&font);
                        cur_bold = Some(bold);
                    }
                    let Some(ch) = char::from_u32(g.ch) else {
                        continue;
                    };
                    if ch.is_control() {
                        continue;
                    }
                    let mut buf = [0u8; 4];
                    let text = ch.encode_utf8(&mut buf);
                    let _ = main.fill_text(text, g.x as f64, g.y as f64);
                }
                main.restore();
                true
            }

            // Effect commands (ButtonFace, DirectWriteRect) are skipped before
            // draw_cmd by try_replay's loop and composited by the localized
            // CPU paste; these arms are retained for exhaustiveness and as a
            // safe whole-frame abort if one reaches the match directly.
            DrawCmd::ButtonFace { .. } | DrawCmd::DirectWriteRect { .. } => false,
        }
    }
}

fn rgba4(c: [u8; 4]) -> String {
    format!(
        "rgba({},{},{},{:.4})",
        c[0],
        c[1],
        c[2],
        c[3] as f32 / 255.0
    )
}

/// Begin a rounded-rectangle subpath. Canvas2D anti-aliases the fill, which is
/// the high-resolution equivalent of the analytic coverage the CPU rasterizer
/// computes.
fn rounded_path(main: &CanvasRenderingContext2d, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.max(0.0).min(w / 2.0).min(h / 2.0);
    main.begin_path();
    if r <= 0.0001 {
        main.rect(x, y, w, h);
        return;
    }
    main.move_to(x + r, y);
    let _ = main.arc_to(x + w, y, x + w, y + h, r);
    let _ = main.arc_to(x + w, y + h, x, y + h, r);
    let _ = main.arc_to(x, y + h, x, y, r);
    let _ = main.arc_to(x, y, x + w, y, r);
    main.close_path();
}

/// Trace a multi-subpath [`PathOp`] stream onto `main` as the current path.
fn trace_path_ops(main: &CanvasRenderingContext2d, ops: &[PathOp]) {
    main.begin_path();
    for op in ops {
        match *op {
            PathOp::MoveTo(x, y) => main.move_to(x as f64, y as f64),
            PathOp::LineTo(x, y) => main.line_to(x as f64, y as f64),
            PathOp::QuadTo(cx, cy, ax, ay) => {
                main.quadratic_curve_to(cx as f64, cy as f64, ax as f64, ay as f64)
            }
            PathOp::Close => main.close_path(),
        }
    }
}
