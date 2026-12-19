//! Framebuffer primitives and sprite blitting (extracted from lib.rs,
//! cont912 cleanup; behavior-neutral move).

use hs_assets::{AssetPack, Rect, FRAME_H, FRAME_W};

use crate::vector::DrawCmd;

/// Framebuffer width in pixels (stage width).
pub const W: u32 = FRAME_W;
/// Framebuffer height in pixels (stage height).
pub const H: u32 = FRAME_H;

/// 640x300 RGBA8 software framebuffer with dirty-row tracking
/// for partial uploads (cont686).
pub struct Framebuffer {
    pub w: u32,
    pub h: u32,
    pub pixels: Vec<u8>, // RGBA8
    // Dirty scanline band [dirty_lo, dirty_hi) written since last reset (cont686 H1):
    // shells upload only this band when the row stride is 256B-aligned (640*4=2560).
    // idx() marks every accessed row (superset of written rows - safe).
    dirty_lo: i32,
    dirty_hi: i32,
    /// Optional 2.0.0 vector command recorder (None = raster-only path).
    cmds: Option<Vec<DrawCmd>>,
    /// Composite-op suppression nesting depth. `Cell` so a short-lived RAII
    /// guard can restore it through `&self` without a `&mut self` borrow.
    suppress: std::cell::Cell<u32>,
}

impl Default for Framebuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl Framebuffer {
    /// Zero-initialised framebuffer.
    pub fn new() -> Self {
        Self {
            w: W,
            h: H,
            pixels: vec![0u8; (W * H * 4) as usize],
            dirty_lo: 0,
            dirty_hi: 0,
            cmds: None,
            suppress: std::cell::Cell::new(0),
        }
    }
    /// Begin recording high-level draw commands alongside rasterization.
    pub fn start_recording(&mut self) {
        self.cmds = Some(Vec::new());
        self.suppress.set(0);
    }
    /// Whether a vector command recorder is active.
    pub fn recording(&self) -> bool {
        self.cmds.is_some()
    }
    /// Stop recording and return the captured commands (None if never started).
    pub fn take_commands(&mut self) -> Option<Vec<DrawCmd>> {
        self.suppress.set(0);
        self.cmds.take()
    }
    /// Push a semantic command unless an outer composite op already records
    /// it: inner fill/blend runs are part of that one high-level command.
    fn rec(&mut self, cmd: DrawCmd) {
        if self.suppress.get() == 0 {
            if let Some(c) = self.cmds.as_mut() {
                c.push(cmd);
            }
        }
    }
    /// Renderer-level hook (e.g. a laid-out text run) to push a command.
    pub fn emit(&mut self, cmd: DrawCmd) {
        self.rec(cmd);
    }
    /// Enter a composite op: while the returned guard is alive, inner
    /// low-level fill/blend calls do not emit their own commands. The guard
    /// restores the prior nesting on any scope/return/panic exit.
    fn sem(&self) -> SemGuard {
        let cell = &self.suppress;
        cell.set(cell.get() + 1);
        SemGuard {
            depth: cell as *const std::cell::Cell<u32>,
        }
    }
    /// Mark rows [y0,y1) dirty (direct-write paths that bypass idx()).
    pub fn mark_dirty(&mut self, y0: i32, y1: i32) {
        if y1 <= y0 {
            return;
        }
        if self.dirty_hi <= self.dirty_lo {
            self.dirty_lo = y0;
            self.dirty_hi = y1;
        } else {
            self.dirty_lo = self.dirty_lo.min(y0);
            self.dirty_hi = self.dirty_hi.max(y1);
        }
    }
    /// Clear dirty-row tracking (after a successful upload).
    pub fn reset_dirty(&mut self) {
        self.dirty_lo = 0;
        self.dirty_hi = 0;
    }
    /// Dirty band (y0, y1 exclusive) or None if nothing was written.
    pub fn dirty_band(&self) -> Option<(u32, u32)> {
        if self.dirty_hi <= self.dirty_lo {
            None
        } else {
            Some((
                self.dirty_lo.max(0) as u32,
                (self.dirty_hi.min(self.h as i32)) as u32,
            ))
        }
    }
    fn idx(&mut self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return None;
        }
        if self.dirty_hi <= self.dirty_lo {
            self.dirty_lo = y;
            self.dirty_hi = y + 1;
        } else {
            if y < self.dirty_lo {
                self.dirty_lo = y;
            }
            if y + 1 > self.dirty_hi {
                self.dirty_hi = y + 1;
            }
        }
        Some(((y as u32 * self.w + x as u32) * 4) as usize)
    }
    /// Source-over blend of a solid color at alpha `a` (f32 path:
    /// rounds src*a + dst*(1-a) per channel; alpha forced opaque).
    pub fn blend(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, a: f32) {
        if let Some(i) = self.idx(x, y) {
            let a = a.clamp(0.0, 1.0);
            if a <= 0.0 {
                return;
            }
            if a >= 1.0 {
                // cont686 H9: opaque direct copy (bit-exact: (src*1+dst*0).round()==src, verified all pairs)
                self.pixels[i] = r;
                self.pixels[i + 1] = g;
                self.pixels[i + 2] = b;
                self.pixels[i + 3] = 255;
                return;
            }
            let inv = 1.0 - a;
            // cont686 H9: vectorizable round-away-from-zero for non-negative v
            // (v - floor(v) is exact in f32 here; avoids libm roundf). Bit-exact
            // vs f32::round for all v in [0,255]: halves go up, matching round().
            #[inline]
            fn rnd(v: f32) -> u8 {
                let f = v as i32;
                (f + ((v - f as f32) >= 0.5) as i32).min(255) as u8
            }
            self.pixels[i] = rnd(r as f32 * a + self.pixels[i] as f32 * inv);
            self.pixels[i + 1] = rnd(g as f32 * a + self.pixels[i + 1] as f32 * inv);
            self.pixels[i + 2] = rnd(b as f32 * a + self.pixels[i + 2] as f32 * inv);
            self.pixels[i + 3] = 255;
        }
    }
    /// Blend with alpha from an 8-bit texel byte (exact11 path): integer math
    /// ((t*257)>>16) proven bit-identical to the f32 form for all 2^24 triples
    /// (cont686 H9). `a8` is the texel alpha byte (already scaled by sprite alpha
    /// only when sprite alpha == 1.0; callers keep the f32 path otherwise).
    pub fn blend_u8(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, a8: u8) {
        if a8 == 0 {
            return;
        }
        if let Some(i) = self.idx(x, y) {
            if a8 == 255 {
                self.pixels[i] = r;
                self.pixels[i + 1] = g;
                self.pixels[i + 2] = b;
                self.pixels[i + 3] = 255;
                return;
            }
            let a = a8 as u32;
            let inv = 255 - a;
            #[inline]
            fn ch(src: u8, dst: u8, a: u32, inv: u32) -> u8 {
                (((src as u32 * a + dst as u32 * inv + 128) * 257) >> 16) as u8
            }
            self.pixels[i] = ch(r, self.pixels[i], a, inv);
            self.pixels[i + 1] = ch(g, self.pixels[i + 1], a, inv);
            self.pixels[i + 2] = ch(b, self.pixels[i + 2], a, inv);
            self.pixels[i + 3] = 255;
        }
    }
    /// Fill an axis-aligned rect; clipped once, row-slice copies.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: [u8; 4]) {
        self.rec(DrawCmd::FillRect {
            x,
            y,
            w,
            h,
            color: c,
        });
        // cont686 H8: clip once, then contiguous row-slice copies (was per-pixel idx()).
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.w as i32);
        let y1 = (y + h).min(self.h as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.mark_dirty(y0, y1);
        for yy in y0..y1 {
            let row = (yy as u32 * self.w) as usize * 4;
            let s = row + (x0 as usize) * 4;
            let e = row + (x1 as usize) * 4;
            for px in self.pixels[s..e].chunks_exact_mut(4) {
                px.copy_from_slice(&c);
            }
        }
    }
    /// Fill one horizontal run [x0,x1) on row y with an opaque color
    /// (cont952 B8 glyph full-coverage runs; bytes identical to repeated
    /// blend with a>=1.0, which writes [r,g,b,255] per pixel).
    pub fn fill_run(&mut self, x0: i32, x1: i32, y: i32, c: [u8; 4]) {
        let x0 = x0.max(0);
        let x1 = x1.min(self.w as i32);
        if x1 <= x0 || y < 0 || y >= self.h as i32 {
            return;
        }
        self.mark_dirty(y, y + 1);
        let row = (y as u32 * self.w) as usize * 4;
        let s = row + (x0 as usize) * 4;
        let e = row + (x1 as usize) * 4;
        for px in self.pixels[s..e].chunks_exact_mut(4) {
            px.copy_from_slice(&c);
        }
    }
    /// Recolor a baked button-state face: fill interior with `c` but restore
    /// dark baked ink (outline + label glyphs) from the pre-fill framebuffer.
    pub fn fill_button_face(&mut self, x: i32, y: i32, w: i32, h: i32, c: [u8; 4]) {
        self.rec(DrawCmd::ButtonFace {
            x,
            y,
            w,
            h,
            color: c,
        });
        // cont686 H8: in-place - a pixel is restored iff its CURRENT (pre-fill)
        // brightness sum < 420; check before overwriting, no saved Vec needed.
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.w as i32);
        let y1 = (y + h).min(self.h as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.mark_dirty(y0, y1);
        for yy in y0..y1 {
            let row = (yy as u32 * self.w) as usize * 4;
            for xx in x0..x1 {
                let i = row + (xx as usize) * 4;
                let sum =
                    (self.pixels[i] as u32 + self.pixels[i + 1] as u32 + self.pixels[i + 2] as u32)
                        < 420;
                if !sum {
                    self.pixels[i..i + 4].copy_from_slice(&c);
                }
            }
        }
    }
    /// Axis-aligned rounded-rect fill with analytic per-pixel coverage (SWF
    /// shape fills render this way): (x,y,w,h) in px, corner radius r.
    pub fn fill_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: [u8; 4]) {
        self.rec(DrawCmd::FillRRect {
            x,
            y,
            w,
            h,
            r,
            color: c,
        });
        let _sem = self.sem();
        let x0 = x.floor() as i32;
        let x1 = (x + w).ceil() as i32;
        let y0 = y.floor() as i32;
        let y1 = (y + h).ceil() as i32;
        // cont686 H9: squared-distance cull (verified on 0.5-grid vs the sqrt
        // form): skip when cov<=0.003 guaranteed, solid-copy when cov==1.
        // d = sqrt(dx*dx+dy*dy) + min(max(ax,ay),0) - r; cov = clamp(0.5-d).
        //  - outside region (dx>0 or dy>0): d = sqrt(sq) - r (m = max(ax,ay) > 0
        //    contributes 0) -> cov<=0.003 iff sqrt(sq) >= r+0.497 iff sq >= (r+0.497)^2.
        //    But when one axis is inside (dx==0, dy>0): d = dy - r <= ... the
        //    general guard: if sq >= (r+0.497)^2 then d >= sqrt(sq)-r >= 0.497
        //    (since min(max(ax,ay),0) <= 0 only decreases d... careful: that term
        //    is <=0, so d <= sqrt(sq)-r; cull needs d >= 0.497 guaranteed.
        //    d >= 0.497 requires using the axis term too: d = sqrt(sq) + m - r
        //    with m = min(max(ax,ay),0). When max(ax,ay) >= 0 (outside on an
        //    axis), m=0 and sq alone decides. When both ax,ay<0 (interior),
        //    m<0 and cov>0.5-r... interior pixels have sq=0 (dx=dy=0) so the
        //    sq cull never fires there. Hence: cull iff max(ax,ay)>=0 && sq >= (r+0.497)^2.
        //  - solid: cov==1 iff d <= -0.5. Interior (sq=0): d = m - r <= -0.5 iff
        //    m <= r-0.5 iff max(ax,ay) <= r-0.5 (with ax,ay<0). Outside pixels
        //    have d >= -r > -0.5 when r<0.5... guard r>=0.5 as researched.
        let cull_sq = (r + 0.497) * (r + 0.497);
        let solid_lim = r - 0.5;
        for py in y0..y1 {
            let mut solid_run: Option<i32> = None;
            for px in x0..x1 {
                let cx = px as f32 + 0.5;
                let cy = py as f32 + 0.5;
                let ax = (cx - (x + w * 0.5)).abs() - (w * 0.5 - r);
                let ay = (cy - (y + h * 0.5)).abs() - (h * 0.5 - r);
                let dx = ax.max(0.0);
                let dy = ay.max(0.0);
                let sq = dx * dx + dy * dy;
                let outer = ax.max(ay);
                if outer >= 0.0 && sq >= cull_sq {
                    solid_run = None;
                    continue;
                }
                if r >= 0.5 && sq == 0.0 && outer <= solid_lim {
                    // cov == 1.0: defer to a solid run-copy at row end
                    if let Some(s0) = solid_run {
                        if px == x1 - 1 {
                            self.fill_rect(s0, py, px - s0 + 1, 1, c);
                            solid_run = None;
                        }
                        continue;
                    }
                    solid_run = Some(px);
                    if px == x1 - 1 {
                        self.fill_rect(px, py, 1, 1, c);
                        solid_run = None;
                    }
                    continue;
                }
                if let Some(s0) = solid_run.take() {
                    self.fill_rect(s0, py, px - s0, 1, c);
                }
                let d = sq.sqrt() + outer.min(0.0) - r;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.003 {
                    let a = cov * (c[3] as f32 / 255.0);
                    let i = match self.idx(px, py) {
                        Some(i) => i,
                        None => continue,
                    };
                    let inv = 1.0 - a;
                    self.pixels[i] = (c[0] as f32 * a + self.pixels[i] as f32 * inv).round() as u8;
                    self.pixels[i + 1] =
                        (c[1] as f32 * a + self.pixels[i + 1] as f32 * inv).round() as u8;
                    self.pixels[i + 2] =
                        (c[2] as f32 * a + self.pixels[i + 2] as f32 * inv).round() as u8;
                    self.pixels[i + 3] = 255;
                }
            }
            if let Some(s0) = solid_run.take() {
                self.fill_rect(s0, py, x1 - s0, 1, c);
            }
        }
    }
    /// Square-corner path rect with stroke (width `sw` px, centered on path
    /// edge) + fill, exact area coverage per pixel. SWF paint order
    /// (cont684): fill covers the full PATH, then the stroke band
    /// (outer(path+-sw/2) - inner(path inset sw/2)) paints over it.
    /// Path (x,y,w,h) in stage px. (cont683 composited fill over stroke -
    /// borders rendered light; cont685 generalizes the 1px-only helper.)
    pub fn stroke_fill_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        sw: f32,
        stroke: [u8; 4],
        fill: [u8; 4],
    ) {
        self.rec(DrawCmd::StrokeFillRect {
            x,
            y,
            w,
            h,
            sw,
            stroke,
            fill,
        });
        let _sem = self.sem();
        fn cov(px: i32, py: i32, x: f32, y: f32, w: f32, h: f32) -> f32 {
            let ox = ((px as f32 + 1.0).min(x + w) - (px as f32).max(x)).max(0.0);
            let oy = ((py as f32 + 1.0).min(y + h) - (py as f32).max(y)).max(0.0);
            ox * oy
        }
        let hw = sw * 0.5;
        let x0 = (x - hw).floor() as i32;
        let x1 = (x + w + hw).ceil() as i32;
        let y0 = (y - hw).floor() as i32;
        let y1 = (y + h + hw).ceil() as i32;
        for py in y0..y1 {
            let mut px = x0;
            while px < x1 {
                let a_out = cov(px, py, x - hw, y - hw, w + sw, h + sw);
                if a_out <= 0.003 {
                    px += 1;
                    continue;
                }
                let a_in = cov(px, py, x + hw, y + hw, w - sw, h - sw);
                let a_path = cov(px, py, x, y, w, h);
                // cont789 #2: deep interior (full path coverage, zero band)
                // -> solid fill copy. Extend the run while the same holds.
                if a_path == 1.0 && a_out - a_in == 0.0 && fill[3] == 255 {
                    let mut xend = px + 1;
                    while xend < x1 {
                        let ao2 = cov(xend, py, x - hw, y - hw, w + sw, h + sw);
                        if ao2 <= 0.003 {
                            break;
                        }
                        let ai2 = cov(xend, py, x + hw, y + hw, w - sw, h - sw);
                        let ap2 = cov(xend, py, x, y, w, h);
                        if !(ap2 == 1.0 && ao2 - ai2 == 0.0) {
                            break;
                        }
                        xend += 1;
                    }
                    self.fill_rect(px, py, xend - px, 1, fill);
                    px = xend;
                    continue;
                }
                let i = match self.idx(px, py) {
                    Some(i) => i,
                    None => {
                        px += 1;
                        continue;
                    }
                };
                let band = a_out - a_in;
                let mut v = [
                    self.pixels[i] as f32,
                    self.pixels[i + 1] as f32,
                    self.pixels[i + 2] as f32,
                ];
                for c in 0..3 {
                    v[c] = fill[c] as f32 * a_path + v[c] * (1.0 - a_path);
                } // fill path first
                for c in 0..3 {
                    v[c] = stroke[c] as f32 * band + v[c] * (1.0 - band);
                } // stroke band over
                self.pixels[i] = v[0].round() as u8;
                self.pixels[i + 1] = v[1].round() as u8;
                self.pixels[i + 2] = v[2].round() as u8;
                self.pixels[i + 3] = 255;
                px += 1;
            }
        }
    }
    /// Solid rect fill with exact per-pixel area coverage (no stroke) -
    /// for SWF shape fills at fractional origins (cont685; hard fill_rect
    /// edges differ from the player rasterizer on every fractional rect).
    pub fn fill_rect_cov(&mut self, x: f32, y: f32, w: f32, h: f32, c: [u8; 4]) {
        self.rec(DrawCmd::FillRectCov {
            x,
            y,
            w,
            h,
            color: c,
        });
        let _sem = self.sem();
        let x0 = x.floor() as i32;
        let x1 = (x + w).ceil() as i32;
        let y0 = y.floor() as i32;
        let y1 = (y + h).ceil() as i32;
        // cont789 #2: interior pixels have ox==1 && oy==1 exactly -> a==1.0
        // when c[3]==255, so the blend degenerates to a solid copy. Consume
        // maximal interior runs with one fill_rect row call (exact same bytes).
        let opaque = c[3] == 255;
        let af = c[3] as f32 / 255.0;
        for py in y0..y1 {
            let oy = ((py as f32 + 1.0).min(y + h) - (py as f32).max(y)).max(0.0);
            let mut px = x0;
            while px < x1 {
                let ox = ((px as f32 + 1.0).min(x + w) - (px as f32).max(x)).max(0.0);
                if opaque && ox == 1.0 && oy == 1.0 {
                    let mut xend = px + 1;
                    while xend < x1
                        && (((xend as f32 + 1.0).min(x + w) - (xend as f32).max(x)).max(0.0)) == 1.0
                    {
                        xend += 1;
                    }
                    self.fill_rect(px, py, xend - px, 1, c);
                    px = xend;
                    continue;
                }
                let a = ox * oy * af;
                if a > 0.003 {
                    if let Some(i) = self.idx(px, py) {
                        let inv = 1.0 - a;
                        self.pixels[i] =
                            (c[0] as f32 * a + self.pixels[i] as f32 * inv).round() as u8;
                        self.pixels[i + 1] =
                            (c[1] as f32 * a + self.pixels[i + 1] as f32 * inv).round() as u8;
                        self.pixels[i + 2] =
                            (c[2] as f32 * a + self.pixels[i + 2] as f32 * inv).round() as u8;
                        self.pixels[i + 3] = 255;
                    }
                }
                px += 1;
            }
        }
    }
    /// Stroke band only (path rect, width sw) with exact area coverage -
    /// for border shapes painted over fills (combat bars, cont685).
    pub fn stroke_rect_cov(&mut self, x: f32, y: f32, w: f32, h: f32, sw: f32, c: [u8; 4]) {
        self.rec(DrawCmd::StrokeRectCov {
            x,
            y,
            w,
            h,
            sw,
            color: c,
        });
        let _sem = self.sem();
        fn cov(px: i32, py: i32, x: f32, y: f32, w: f32, h: f32) -> f32 {
            let ox = ((px as f32 + 1.0).min(x + w) - (px as f32).max(x)).max(0.0);
            let oy = ((py as f32 + 1.0).min(y + h) - (py as f32).max(y)).max(0.0);
            ox * oy
        }
        let hw = sw * 0.5;
        let x0 = (x - hw).floor() as i32;
        let x1 = (x + w + hw).ceil() as i32;
        let y0 = (y - hw).floor() as i32;
        let y1 = (y + h + hw).ceil() as i32;
        for py in y0..y1 {
            let mut px = x0;
            while px < x1 {
                let band = cov(px, py, x - hw, y - hw, w + sw, h + sw)
                    - cov(px, py, x + hw, y + hw, w - sw, h - sw);
                // cont789 #2: full-band interior with opaque color -> solid copy run.
                if band == 1.0 && c[3] == 255 {
                    let mut xend = px + 1;
                    while xend < x1
                        && (cov(xend, py, x - hw, y - hw, w + sw, h + sw)
                            - cov(xend, py, x + hw, y + hw, w - sw, h - sw))
                            == 1.0
                    {
                        xend += 1;
                    }
                    self.fill_rect(px, py, xend - px, 1, c);
                    px = xend;
                    continue;
                }
                let a = band * (c[3] as f32 / 255.0);
                if a > 0.003 {
                    if let Some(i) = self.idx(px, py) {
                        let inv = 1.0 - a;
                        self.pixels[i] =
                            (c[0] as f32 * a + self.pixels[i] as f32 * inv).round() as u8;
                        self.pixels[i + 1] =
                            (c[1] as f32 * a + self.pixels[i + 1] as f32 * inv).round() as u8;
                        self.pixels[i + 2] =
                            (c[2] as f32 * a + self.pixels[i + 2] as f32 * inv).round() as u8;
                        self.pixels[i + 3] = 255;
                    }
                }
                px += 1;
            }
        }
    }
    /// Rounded-rect pill: 1px black stroke (SWF LINESTYLE width=1px centered on
    /// the path edge) + fill inset by the stroke's inner half. Path rect (x,y,w,h).
    pub fn pill(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, fill: [u8; 4]) {
        self.rec(DrawCmd::Pill {
            x,
            y,
            w,
            h,
            r,
            fill,
        });
        let _sem = self.sem();
        self.fill_rrect(x - 0.5, y - 0.5, w + 1.0, h + 1.0, r + 0.5, [0, 0, 0, 255]);
        self.fill_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r.max(0.5), fill);
    }
    /// Exact area sample of a parallelogram footprint (the dest pixel mapped
    /// into source space) against the rect texel grid: Sutherland-Hodgman
    /// clip per candidate texel, area-weighted premultiplied accumulation.
    /// `corners` are the footprint polygon in source coords; its area is the
    /// normalization (1.0 for rotation, |det^-1| for affine). Returns straight
    /// RGBA averages with alpha = covered fraction. Replaces the AABB
    /// approximation in rotated/affine blits (cont574): per-pixel alpha error
    /// vs the AABB path reached 0.15 of full coverage at 30-45deg.
    pub(crate) fn sample_poly(
        &self,
        pack: &AssetPack,
        r: &Rect,
        corners: [(f32, f32); 4],
    ) -> (f32, f32, f32, f32) {
        fn poly_area(p: &[(f32, f32)]) -> f32 {
            let mut a = 0.0f32;
            for i in 0..p.len() {
                let (x1, y1) = p[i];
                let (x2, y2) = p[(i + 1) % p.len()];
                a += x1 * y2 - x2 * y1;
            }
            (a * 0.5).abs()
        }
        // Clip `poly[..n]` to the half-plane p >= bound on one axis (axis 0=x,
        // 1=y; keep_ge=true keeps p>=bound) into `out[..]`; returns out length.
        // cont686 H3: stack ping-pong buffers instead of Vec per clip_half call.
        // A convex 4-gon clipped by 4 half-planes never exceeds 8 vertices, and
        // the vertex order + f32 ops are identical to the Vec version (bit-exact).
        fn clip_half(
            poly: &[(f32, f32)],
            out: &mut [(f32, f32); 9],
            axis: usize,
            bound: f32,
            keep_ge: bool,
        ) -> usize {
            if poly.is_empty() {
                return 0;
            }
            let inside = |pt: (f32, f32)| {
                if keep_ge {
                    pt_axis(pt, axis) >= bound
                } else {
                    pt_axis(pt, axis) <= bound
                }
            };
            let mut m = 0usize;
            let mut prev = poly[poly.len() - 1];
            let mut prev_in = inside(prev);
            for &cur in poly {
                let cur_in = inside(cur);
                if cur_in != prev_in {
                    let t =
                        (bound - pt_axis(prev, axis)) / (pt_axis(cur, axis) - pt_axis(prev, axis));
                    out[m] = (prev.0 + (cur.0 - prev.0) * t, prev.1 + (cur.1 - prev.1) * t);
                    m += 1;
                }
                if cur_in {
                    out[m] = cur;
                    m += 1;
                }
                prev = cur;
                prev_in = cur_in;
            }
            m
        }
        fn pt_axis(pt: (f32, f32), a: usize) -> f32 {
            if a == 0 {
                pt.0
            } else {
                pt.1
            }
        }
        // Clip the 4-gon to texel rect in place (ping-pong a/b); result in `a[..n]`.
        fn clip_rect(
            corners: &[(f32, f32); 4],
            a: &mut [(f32, f32); 9],
            b: &mut [(f32, f32); 9],
            x0: f32,
            y0: f32,
            x1: f32,
            y1: f32,
        ) -> usize {
            let n = clip_half(corners, a, 0, x0, true);
            let n = clip_half(&a[..n], b, 0, x1, false);
            let n2 = clip_half(&b[..n], a, 1, y0, true);
            let n3 = clip_half(&a[..n2], b, 1, y1, false);
            // result is in b[..n3]; copy back into a so callers read one buffer
            a[..n3].copy_from_slice(&b[..n3]);
            n3
        }
        let (mut mnx, mut mxx, mut mny, mut mxy) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for &(x, y) in &corners {
            mnx = mnx.min(x);
            mxx = mxx.max(x);
            mny = mny.min(y);
            mxy = mxy.max(y);
        }
        let total_area = poly_area(&corners);
        if total_area <= 0.0 {
            return (0.0, 0.0, 0.0, 0.0);
        }
        let (mut sr, mut sg, mut sb, mut sa) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for sy in mny.floor() as i32..mxy.ceil() as i32 {
            for sx in mnx.floor() as i32..mxx.ceil() as i32 {
                if sx < 0 || sy < 0 || sx >= r.w as i32 || sy >= r.h as i32 {
                    continue;
                }
                let gx = r.x + sx as u32;
                let gy = r.y + sy as u32;
                if gx >= pack.atlas_w || gy >= pack.atlas_h {
                    continue;
                }
                // cont796: alpha==0 texels contribute exactly 0.0*wgt==0 to
                // every accumulator (all terms non-negative, so no signed-
                // zero divergence); skip the clip+shoelace for them. 50-83%
                // of sprite texels are transparent (probe). Bounds checks
                // reordered before the clip - accumulation order unchanged.
                let tx = pack.texel(gx, gy);
                if tx[3] == 0 {
                    continue;
                }
                let mut ba = [(0.0, 0.0); 9];
                let mut bb = [(0.0, 0.0); 9];
                let cn = clip_rect(
                    &corners,
                    &mut ba,
                    &mut bb,
                    sx as f32,
                    sy as f32,
                    sx as f32 + 1.0,
                    sy as f32 + 1.0,
                );
                if cn < 3 {
                    continue;
                }
                let wgt = poly_area(&ba[..cn]);
                if wgt <= 0.0 {
                    continue;
                }
                let a = tx[3] as f32 / 255.0;
                sr += tx[0] as f32 * a * wgt;
                sg += tx[1] as f32 * a * wgt;
                sb += tx[2] as f32 * a * wgt;
                sa += a * wgt;
            }
        }
        if sa <= 0.0 {
            return (0.0, 0.0, 0.0, 0.0);
        }
        (sr / sa, sg / sa, sb / sa, (sa / total_area).min(1.0))
    }
    /// Blit atlas rect with its SWF registration origin at (ox, oy), uniform
    /// scale, optional flip. Transparent pixels are skipped.
    pub fn blit_at(
        &mut self,
        pack: &AssetPack,
        r: Rect,
        ox: f32,
        oy: f32,
        scale: f32,
        flip: bool,
        alpha: f32,
    ) {
        self.blit_at_aniso(pack, r, ox, oy, scale, scale, flip, alpha);
    }
    /// Anisotropic variant (SWF places with scaleX != scaleY, e.g. hub grade_mc).
    pub fn blit_at_aniso(
        &mut self,
        pack: &AssetPack,
        r: Rect,
        ox: f32,
        oy: f32,
        sx: f32,
        sy: f32,
        flip: bool,
        alpha: f32,
    ) {
        if r.w == 0 || r.h == 0 || sx == 0.0 || sy == 0.0 {
            return;
        }
        self.rec(DrawCmd::Image {
            sx: r.x as f32,
            sy: r.y as f32,
            sw: r.w as f32,
            sh: r.h as f32,
            rx: r.ox,
            ry: r.oy,
            ox,
            oy,
            scale_x: sx,
            scale_y: sy,
            flip,
            alpha,
            rotation_deg: None,
            affine: None,
            cxform: None,
        });
        // Exact fractional dest rect (Flash places at fractional coords with
        // analytic coverage). The old round()-snapped origin + stretched fw
        // misplaced edges by up to a pixel at fractional scales (cont575).
        let (dx0, dx1) = if flip {
            (ox - (r.w as f32 - r.ox) * sx, ox + r.ox * sx)
        } else {
            (ox - r.ox * sx, ox + (r.w as f32 - r.ox) * sx)
        };
        let dy0 = oy - r.oy * sy;
        let dy1 = oy + (r.h as f32 - r.oy) * sy;
        let exact11 = (sx - 1.0).abs() < 1e-6
            && (sy - 1.0).abs() < 1e-6
            && !flip
            && (dx0 - dx0.round()).abs() < 1e-6
            && (dy0 - dy0.round()).abs() < 1e-6;
        // cont789 LOOP3b: exact11 + alpha==1.0 -> consecutive texel-alpha==255
        // pixels dest-copy the atlas row run verbatim (blend_u8 opaque path is
        // already a direct copy; hoisting to row slices removes per-pixel
        // idx()/dirty churn). Same bytes, exact.
        if exact11 && alpha == 1.0 {
            for py in dy0.floor() as i32..dy1.ceil() as i32 {
                if py < 0 || py >= self.h as i32 {
                    continue;
                }
                let gy = r.y + (py as f32 - dy0) as u32;
                if gy >= pack.atlas_h {
                    continue;
                }
                let row_start = (gy as usize) * (pack.atlas_w as usize) * 4;
                let mut px = dx0.floor() as i32;
                let px_end = dx1.ceil() as i32;
                while px < px_end {
                    let gx = r.x + (px as f32 - dx0) as u32;
                    if gx >= pack.atlas_w {
                        break;
                    }
                    let tx = pack.texel(gx, gy);
                    if tx[3] != 255 {
                        if tx[3] > 0 {
                            self.blend_u8(px, py, tx[0], tx[1], tx[2], tx[3]);
                        }
                        px += 1;
                        continue;
                    }
                    // extend opaque run
                    let mut xend = px + 1;
                    while xend < px_end {
                        let gx2 = r.x + (xend as f32 - dx0) as u32;
                        if gx2 >= pack.atlas_w {
                            break;
                        }
                        if pack.texel(gx2, gy)[3] != 255 {
                            break;
                        }
                        xend += 1;
                    }
                    // clip run to framebuffer horizontally
                    let cx0 = px.max(0);
                    let cx1 = xend.min(self.w as i32);
                    if cx1 > cx0 {
                        self.mark_dirty(py, py + 1);
                        if pack.atlas_idx.is_empty() {
                            let s0 = row_start + ((r.x + (cx0 as f32 - dx0) as u32) as usize) * 4;
                            let d0 = ((py as u32 * self.w + cx0 as u32) * 4) as usize;
                            let len = ((cx1 - cx0) as usize) * 4;
                            self.pixels[d0..d0 + len].copy_from_slice(&pack.atlas[s0..s0 + len]);
                        } else {
                            // Palette pack: no contiguous RGBA run; write texel by texel (same bytes).
                            for run_x in cx0..cx1 {
                                let rgx = r.x + (run_x as f32 - dx0) as u32;
                                let d0 = ((py as u32 * self.w + run_x as u32) * 4) as usize;
                                self.pixels[d0..d0 + 4].copy_from_slice(&pack.texel(rgx, gy));
                            }
                        }
                    }
                    px = xend;
                }
            }
            return;
        }
        // cont952: unit-scale axis-aligned loop. Identical expressions and
        // accumulation order to the general path below (the (sx-1)<1e-6
        // branch and sampler call are loop-invariant, hoisted here); the
        // sampler body is inlined verbatim from sample_axis_aligned.
        // Gated by the axis-aligned exhaustive test + 25-hash parity.
        if !flip && (sx - 1.0).abs() < 1e-6 && (sy - 1.0).abs() < 1e-6 {
            fn poly_area4(p: [(f32, f32); 4]) -> f32 {
                let mut a = 0.0f32;
                for i in 0..4 {
                    let (x1, y1) = p[i];
                    let (x2, y2) = p[(i + 1) % 4];
                    a += x1 * y2 - x2 * y1;
                }
                (a * 0.5).abs()
            }
            for py in dy0.floor() as i32..dy1.ceil() as i32 {
                for px in dx0.floor() as i32..dx1.ceil() as i32 {
                    if exact11 {
                        let gx = r.x + (px as f32 - dx0) as u32;
                        let gy = r.y + (py as f32 - dy0) as u32;
                        if gx >= pack.atlas_w || gy >= pack.atlas_h {
                            continue;
                        }
                        let tx = pack.texel(gx, gy);
                        if alpha == 1.0 {
                            if tx[3] > 0 {
                                self.blend_u8(px, py, tx[0], tx[1], tx[2], tx[3]);
                            }
                        } else {
                            let a = tx[3] as f32 / 255.0 * alpha;
                            if a > 0.003 {
                                self.blend(px, py, tx[0], tx[1], tx[2], a);
                            }
                        }
                        continue;
                    }
                    let ix0 = (px as f32).max(dx0);
                    let ix1 = (px as f32 + 1.0).min(dx1);
                    let iy0 = (py as f32).max(dy0);
                    let iy1 = (py as f32 + 1.0).min(dy1);
                    if ix1 <= ix0 || iy1 <= iy0 {
                        continue;
                    }
                    let sx0 = (ix0 - dx0) / sx;
                    let sx1 = (ix1 - dx0) / sx;
                    let sy0 = (iy0 - dy0) / sy;
                    let sy1 = (iy1 - dy0) / sy;
                    // sample_axis_aligned inlined (verbatim expressions/order).
                    let total_area = poly_area4([(sx0, sy0), (sx1, sy0), (sx1, sy1), (sx0, sy1)]);
                    if total_area <= 0.0 {
                        continue;
                    }
                    let (mut sr, mut sg, mut sb, mut sa) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
                    for syi in sy0.floor() as i32..sy1.ceil() as i32 {
                        for sxi in sx0.floor() as i32..sx1.ceil() as i32 {
                            if sxi < 0 || syi < 0 || sxi >= r.w as i32 || syi >= r.h as i32 {
                                continue;
                            }
                            let (fx0, fy0) = (sxi as f32, syi as f32);
                            let (fx1, fy1) = (fx0 + 1.0, fy0 + 1.0);
                            let ox0 = sx0.max(fx0);
                            let ox1 = sx1.min(fx1);
                            let oy0 = sy0.max(fy0);
                            let oy1 = sy1.min(fy1);
                            if ox1 <= ox0 || oy1 <= oy0 {
                                continue;
                            }
                            let wgt = if oy0 > fy0 {
                                poly_area4([(ox0, oy1), (ox0, oy0), (ox1, oy0), (ox1, oy1)])
                            } else {
                                poly_area4([(ox0, oy0), (ox1, oy0), (ox1, oy1), (ox0, oy1)])
                            };
                            if wgt <= 0.0 {
                                continue;
                            }
                            let gx = r.x + sxi as u32;
                            let gy = r.y + syi as u32;
                            if gx >= pack.atlas_w || gy >= pack.atlas_h {
                                continue;
                            }
                            let tx = pack.texel(gx, gy);
                            if tx[3] == 0 {
                                continue;
                            }
                            let a = tx[3] as f32 / 255.0;
                            sr += tx[0] as f32 * a * wgt;
                            sg += tx[1] as f32 * a * wgt;
                            sb += tx[2] as f32 * a * wgt;
                            sa += a * wgt;
                        }
                    }
                    if sa <= 0.0 {
                        continue;
                    }
                    let (sr, sg, sb, sa) = (sr / sa, sg / sa, sb / sa, (sa / total_area).min(1.0));
                    let cov = (ix1 - ix0) * (iy1 - iy0);
                    let a = sa * cov * alpha;
                    if a > 0.003 {
                        self.blend(
                            px,
                            py,
                            sr.round() as u8,
                            sg.round() as u8,
                            sb.round() as u8,
                            a,
                        );
                    }
                }
            }
            return;
        }
        for py in dy0.floor() as i32..dy1.ceil() as i32 {
            for px in dx0.floor() as i32..dx1.ceil() as i32 {
                if exact11 {
                    let gx = r.x + (px as f32 - dx0) as u32;
                    let gy = r.y + (py as f32 - dy0) as u32;
                    if gx >= pack.atlas_w || gy >= pack.atlas_h {
                        continue;
                    }
                    let tx = pack.texel(gx, gy);
                    if alpha == 1.0 {
                        if tx[3] > 0 {
                            self.blend_u8(px, py, tx[0], tx[1], tx[2], tx[3]);
                        }
                    } else {
                        let a = tx[3] as f32 / 255.0 * alpha;
                        if a > 0.003 {
                            self.blend(px, py, tx[0], tx[1], tx[2], a);
                        }
                    }
                    continue;
                }
                let ix0 = (px as f32).max(dx0);
                let ix1 = (px as f32 + 1.0).min(dx1);
                let iy0 = (py as f32).max(dy0);
                let iy1 = (py as f32 + 1.0).min(dy1);
                if ix1 <= ix0 || iy1 <= iy0 {
                    continue;
                }
                let (sx0, sx1) = if flip {
                    (r.w as f32 - (ix1 - dx0) / sx, r.w as f32 - (ix0 - dx0) / sx)
                } else {
                    ((ix0 - dx0) / sx, (ix1 - dx0) / sx)
                };
                let sy0 = (iy0 - dy0) / sy;
                let sy1 = (iy1 - dy0) / sy;
                // cont791 R1: unit-scale axis-aligned footprints take the
                // template sampler (bit-identical weights, no polygon clip).
                let (sr, sg, sb, sa) = if (sx - 1.0).abs() < 1e-6 && (sy - 1.0).abs() < 1e-6 {
                    match self.sample_axis_aligned(pack, &r, sx0, sy0, sx1, sy1) {
                        Some(v) => v,
                        None => continue,
                    }
                } else {
                    self.sample_poly(pack, &r, [(sx0, sy0), (sx1, sy0), (sx1, sy1), (sx0, sy1)])
                };
                let cov = (ix1 - ix0) * (iy1 - iy0);
                let a = sa * cov * alpha;
                if a > 0.003 {
                    self.blend(
                        px,
                        py,
                        sr.round() as u8,
                        sg.round() as u8,
                        sb.round() as u8,
                        a,
                    );
                }
            }
        }
    }
    /// cont791 R1: exact axis-aligned sampling for `blit_at_aniso`'s
    /// non-exact11 fallthrough when sx==sy==1 (within the same 1e-6 the
    /// existing code uses) and !flip. `sample_poly` clips the footprint
    /// rect against each candidate texel via clip_rect (x>=x0,x<=x1,y>=y0,
    /// y<=y1) and weights by poly_area of the clipped polygon. For an
    /// axis-aligned footprint the clipped polygon is the overlap rect, and
    /// clip_rect's emission order (derived by enumerating clip_half output:
    /// first vertex is the overlap corner at (ox0, oy1) when the footprint
    /// extends above the texel (oy0>fy0), else (ox0, oy0)) determines the
    /// shoelace summation order — reproducing that order reproduces every
    /// weight bit-for-bit (exhaustive grid gate:
    /// `axis_aligned_template_weights_exact`), while the separable
    /// (sx1-sx0)*(sy1-sy0) form does NOT (cont791 probe: 3.2k px differ on
    /// intro1). Accumulation stays sy-major/sx-minor over the same texel
    /// range, and `total_area` is the same poly_area(corners) the caller
    /// would compute, so (sr,sg,sb,sa) are bit-identical to sample_poly.
    /// Returns None when the footprint is empty.
    pub(crate) fn sample_axis_aligned(
        &self,
        pack: &AssetPack,
        r: &Rect,
        sx0: f32,
        sy0: f32,
        sx1: f32,
        sy1: f32,
    ) -> Option<(f32, f32, f32, f32)> {
        fn poly_area4(p: [(f32, f32); 4]) -> f32 {
            let mut a = 0.0f32;
            for i in 0..4 {
                let (x1, y1) = p[i];
                let (x2, y2) = p[(i + 1) % 4];
                a += x1 * y2 - x2 * y1;
            }
            (a * 0.5).abs()
        }
        let total_area = poly_area4([(sx0, sy0), (sx1, sy0), (sx1, sy1), (sx0, sy1)]);
        if total_area <= 0.0 {
            return None;
        }
        let (mut sr, mut sg, mut sb, mut sa) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for syi in sy0.floor() as i32..sy1.ceil() as i32 {
            for sxi in sx0.floor() as i32..sx1.ceil() as i32 {
                if sxi < 0 || syi < 0 || sxi >= r.w as i32 || syi >= r.h as i32 {
                    continue;
                }
                let (fx0, fy0) = (sxi as f32, syi as f32);
                let (fx1, fy1) = (fx0 + 1.0, fy0 + 1.0);
                let ox0 = sx0.max(fx0);
                let ox1 = sx1.min(fx1);
                let oy0 = sy0.max(fy0);
                let oy1 = sy1.min(fy1);
                if ox1 <= ox0 || oy1 <= oy0 {
                    continue;
                }
                let wgt = if oy0 > fy0 {
                    poly_area4([(ox0, oy1), (ox0, oy0), (ox1, oy0), (ox1, oy1)])
                } else {
                    poly_area4([(ox0, oy0), (ox1, oy0), (ox1, oy1), (ox0, oy1)])
                };
                if wgt <= 0.0 {
                    continue;
                }
                let gx = r.x + sxi as u32;
                let gy = r.y + syi as u32;
                if gx >= pack.atlas_w || gy >= pack.atlas_h {
                    continue;
                }
                let tx = pack.texel(gx, gy);
                if tx[3] == 0 {
                    continue;
                } // cont796: see sample_poly
                let a = tx[3] as f32 / 255.0;
                sr += tx[0] as f32 * a * wgt;
                sg += tx[1] as f32 * a * wgt;
                sb += tx[2] as f32 * a * wgt;
                sa += a * wgt;
            }
        }
        if sa <= 0.0 {
            return None;
        }
        Some((sr / sa, sg / sa, sb / sa, (sa / total_area).min(1.0)))
    }
    /// CXFORMWITHALPHA: out = clamp(src*mult/256 + add) per channel (Flash semantics; marker mend/mstart).
    pub fn blit_cxform(
        &mut self,
        pack: &AssetPack,
        r: Option<Rect>,
        ox: f32,
        oy: f32,
        mult: [i32; 3],
        add: [i32; 3],
    ) {
        self.blit_cxform_scaled(pack, r, ox, oy, 1.0, false, 1.0, mult, add, 256);
    }
    /// Blit with CXFORMWITHALPHA color transform
    /// (out = clamp(src*mult/amult + add)) and optional flip/scale.
    pub fn blit_cxform_scaled(
        &mut self,
        pack: &AssetPack,
        r: Option<Rect>,
        ox: f32,
        oy: f32,
        scale: f32,
        flip: bool,
        alpha: f32,
        mult: [i32; 3],
        add: [i32; 3],
        amult: i32,
    ) {
        let r = match r {
            Some(r) => r,
            None => return,
        };
        if r.w == 0 || r.h == 0 {
            return;
        }
        if scale == 0.0 {
            return;
        }
        let identity = mult == [256, 256, 256] && add == [0, 0, 0] && amult == 256;
        self.rec(DrawCmd::Image {
            sx: r.x as f32,
            sy: r.y as f32,
            sw: r.w as f32,
            sh: r.h as f32,
            rx: r.ox,
            ry: r.oy,
            ox,
            oy,
            scale_x: scale,
            scale_y: scale,
            flip,
            alpha,
            rotation_deg: None,
            affine: None,
            cxform: if identity {
                None
            } else {
                Some([mult[0], mult[1], mult[2], add[0], add[1], add[2], amult])
            },
        });
        // Same exact fractional dest rect as blit_at_aniso (cont575).
        let (dx0, dx1) = if flip {
            (ox - (r.w as f32 - r.ox) * scale, ox + r.ox * scale)
        } else {
            (ox - r.ox * scale, ox + (r.w as f32 - r.ox) * scale)
        };
        let dy0 = oy - r.oy * scale;
        let dy1 = oy + (r.h as f32 - r.oy) * scale;
        let f = |src: f32, m: i32, ad: i32| -> u8 {
            (((src as i32) * m) / 256 + ad).clamp(0, 255) as u8
        };
        let exact11 = (scale - 1.0).abs() < 1e-6
            && !flip
            && (dx0 - dx0.round()).abs() < 1e-6
            && (dy0 - dy0.round()).abs() < 1e-6;
        // cont952: unit-scale !flip loop, same hoist as blit_at_aniso
        // (identical expressions/order; sampler inlined verbatim).
        if !flip && (scale - 1.0).abs() < 1e-6 {
            fn poly_area4(p: [(f32, f32); 4]) -> f32 {
                let mut a = 0.0f32;
                for i in 0..4 {
                    let (x1, y1) = p[i];
                    let (x2, y2) = p[(i + 1) % 4];
                    a += x1 * y2 - x2 * y1;
                }
                (a * 0.5).abs()
            }
            for py in dy0.floor() as i32..dy1.ceil() as i32 {
                for px in dx0.floor() as i32..dx1.ceil() as i32 {
                    if exact11 {
                        let gx = r.x + (px as f32 - dx0) as u32;
                        let gy = r.y + (py as f32 - dy0) as u32;
                        if gx >= pack.atlas_w || gy >= pack.atlas_h {
                            continue;
                        }
                        let tx = pack.texel(gx, gy);
                        let sa0 = tx[3] as f32 / 255.0;
                        let a = sa0 * (amult as f32 / 256.0) * alpha;
                        if a > 0.003 {
                            self.blend(
                                px,
                                py,
                                f(tx[0] as f32, mult[0], add[0]),
                                f(tx[1] as f32, mult[1], add[1]),
                                f(tx[2] as f32, mult[2], add[2]),
                                a,
                            );
                        }
                        continue;
                    }
                    let ix0 = (px as f32).max(dx0);
                    let ix1 = (px as f32 + 1.0).min(dx1);
                    let iy0 = (py as f32).max(dy0);
                    let iy1 = (py as f32 + 1.0).min(dy1);
                    if ix1 <= ix0 || iy1 <= iy0 {
                        continue;
                    }
                    let sx0 = (ix0 - dx0) / scale;
                    let sx1 = (ix1 - dx0) / scale;
                    let sy0 = (iy0 - dy0) / scale;
                    let sy1 = (iy1 - dy0) / scale;
                    let total_area = poly_area4([(sx0, sy0), (sx1, sy0), (sx1, sy1), (sx0, sy1)]);
                    if total_area <= 0.0 {
                        continue;
                    }
                    let (mut sr, mut sg, mut sb, mut sa) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
                    for syi in sy0.floor() as i32..sy1.ceil() as i32 {
                        for sxi in sx0.floor() as i32..sx1.ceil() as i32 {
                            if sxi < 0 || syi < 0 || sxi >= r.w as i32 || syi >= r.h as i32 {
                                continue;
                            }
                            let (fx0, fy0) = (sxi as f32, syi as f32);
                            let (fx1, fy1) = (fx0 + 1.0, fy0 + 1.0);
                            let ox0 = sx0.max(fx0);
                            let ox1 = sx1.min(fx1);
                            let oy0 = sy0.max(fy0);
                            let oy1 = sy1.min(fy1);
                            if ox1 <= ox0 || oy1 <= oy0 {
                                continue;
                            }
                            let wgt = if oy0 > fy0 {
                                poly_area4([(ox0, oy1), (ox0, oy0), (ox1, oy0), (ox1, oy1)])
                            } else {
                                poly_area4([(ox0, oy0), (ox1, oy0), (ox1, oy1), (ox0, oy1)])
                            };
                            if wgt <= 0.0 {
                                continue;
                            }
                            let gx = r.x + sxi as u32;
                            let gy = r.y + syi as u32;
                            if gx >= pack.atlas_w || gy >= pack.atlas_h {
                                continue;
                            }
                            let tx = pack.texel(gx, gy);
                            if tx[3] == 0 {
                                continue;
                            }
                            let a = tx[3] as f32 / 255.0;
                            sr += tx[0] as f32 * a * wgt;
                            sg += tx[1] as f32 * a * wgt;
                            sb += tx[2] as f32 * a * wgt;
                            sa += a * wgt;
                        }
                    }
                    if sa <= 0.0 {
                        continue;
                    }
                    let (sr, sg, sb, sa) = (sr / sa, sg / sa, sb / sa, (sa / total_area).min(1.0));
                    let cov = (ix1 - ix0) * (iy1 - iy0);
                    let a = sa * cov * (amult as f32 / 256.0) * alpha;
                    if a > 0.003 {
                        self.blend(
                            px,
                            py,
                            f(sr, mult[0], add[0]),
                            f(sg, mult[1], add[1]),
                            f(sb, mult[2], add[2]),
                            a,
                        );
                    }
                }
            }
            return;
        }
        for py in dy0.floor() as i32..dy1.ceil() as i32 {
            for px in dx0.floor() as i32..dx1.ceil() as i32 {
                if exact11 {
                    let gx = r.x + (px as f32 - dx0) as u32;
                    let gy = r.y + (py as f32 - dy0) as u32;
                    if gx >= pack.atlas_w || gy >= pack.atlas_h {
                        continue;
                    }
                    let tx = pack.texel(gx, gy);
                    let sa0 = tx[3] as f32 / 255.0;
                    let a = sa0 * (amult as f32 / 256.0) * alpha;
                    if a > 0.003 {
                        self.blend(
                            px,
                            py,
                            f(tx[0] as f32, mult[0], add[0]),
                            f(tx[1] as f32, mult[1], add[1]),
                            f(tx[2] as f32, mult[2], add[2]),
                            a,
                        );
                    }
                    continue;
                }
                let ix0 = (px as f32).max(dx0);
                let ix1 = (px as f32 + 1.0).min(dx1);
                let iy0 = (py as f32).max(dy0);
                let iy1 = (py as f32 + 1.0).min(dy1);
                if ix1 <= ix0 || iy1 <= iy0 {
                    continue;
                }
                let (sx0, sx1) = if flip {
                    (
                        r.w as f32 - (ix1 - dx0) / scale,
                        r.w as f32 - (ix0 - dx0) / scale,
                    )
                } else {
                    ((ix0 - dx0) / scale, (ix1 - dx0) / scale)
                };
                let sy0 = (iy0 - dy0) / scale;
                let sy1 = (iy1 - dy0) / scale;
                // cont792: same template fast path as blit_at_aniso (unit
                // scale + !flip only; flip mirrors sx range and would need
                // its own emission order - badgeicons/markers are !flip).
                let (sr, sg, sb, sa) = if !flip && (scale - 1.0).abs() < 1e-6 {
                    match self.sample_axis_aligned(pack, &r, sx0, sy0, sx1, sy1) {
                        Some(v) => v,
                        None => continue,
                    }
                } else {
                    self.sample_poly(pack, &r, [(sx0, sy0), (sx1, sy0), (sx1, sy1), (sx0, sy1)])
                };
                let cov = (ix1 - ix0) * (iy1 - iy0);
                let a = sa * cov * (amult as f32 / 256.0) * alpha;
                if a > 0.003 {
                    self.blend(
                        px,
                        py,
                        f(sr, mult[0], add[0]),
                        f(sg, mult[1], add[1]),
                        f(sb, mult[2], add[2]),
                        a,
                    );
                }
            }
        }
    }
    /// Blit atlas rect rotated (degrees, clockwise positive screen-space) around center.
    pub fn blit_rotated(&mut self, pack: &AssetPack, r: Rect, cx: f32, cy: f32, rot_deg: f32) {
        self.blit_rotated_cx(pack, r, cx, cy, rot_deg, [256, 256, 256], [0, 0, 0], 256);
    }
    /// Rotated blit with CXFORMWITHALPHA: out = clamp(src*mult/256 + add), alpha *= amult/256.
    pub fn blit_rotated_cx(
        &mut self,
        pack: &AssetPack,
        r: Rect,
        cx: f32,
        cy: f32,
        rot_deg: f32,
        mult: [i32; 3],
        add: [i32; 3],
        amult: i32,
    ) {
        let identity = mult == [256, 256, 256] && add == [0, 0, 0] && amult == 256;
        self.rec(DrawCmd::Image {
            sx: r.x as f32,
            sy: r.y as f32,
            sw: r.w as f32,
            sh: r.h as f32,
            rx: r.ox,
            ry: r.oy,
            ox: cx,
            oy: cy,
            scale_x: 1.0,
            scale_y: 1.0,
            flip: false,
            alpha: 1.0,
            rotation_deg: Some(rot_deg),
            affine: None,
            cxform: if identity {
                None
            } else {
                Some([mult[0], mult[1], mult[2], add[0], add[1], add[2], amult])
            },
        });
        let rad = rot_deg.to_radians();
        let (sin, cos) = rad.sin_cos();
        // rotation is about the registration point (ox,oy): box must cover the farthest
        // slack-expanded corner from registration, not the bitmap-center radius (arrows:
        // cont789 #3: oriented bbox - rotate the 4 slack corners (reg-relative)
        // with the same forward rotation the pixel loop inverts; the dest box
        // is their AABB (always within the old hypot radius box, never smaller
        // than any pixel the old loop could paint: painted pixels need a
        // source point in [-1,w+1]x[-1,h+1], whose dest image is inside this box).
        let (mut mnx, mut mny, mut mxx, mxy) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        let mut mxy2 = f32::MIN;
        for &(lx, ly) in &[
            (-1.0f32, -1.0f32),
            (r.w as f32 + 1.0, -1.0),
            (-1.0, r.h as f32 + 1.0),
            (r.w as f32 + 1.0, r.h as f32 + 1.0),
        ] {
            let ex = lx - r.ox;
            let ey = ly - r.oy;
            // forward (dest) rotation: inverse of the loop's inverse-rotate
            let dx = ex * cos - ey * sin + cx;
            let dy = ex * sin + ey * cos + cy;
            mnx = mnx.min(dx);
            mxx = mxx.max(dx);
            mny = mny.min(dy);
            mxy2 = mxy2.max(dy);
        }
        let _ = mxy;
        let x0 = mnx.floor() as i32;
        let y0 = mny.floor() as i32;
        let x1 = mxx.floor() as i32;
        let y1 = mxy2.floor() as i32;
        for py in y0..=y1 {
            for px in x0..=x1 {
                let dx = px as f32 + 0.5 - cx;
                let dy = py as f32 + 0.5 - cy;
                // inverse rotate dest offset -> source offset
                let sx_f = dx * cos + dy * sin;
                let sy_f = -dx * sin + dy * cos;
                // SWF rotates about the clip registration point (ox,oy), not bitmap center
                let sx = sx_f + r.ox;
                let sy = sy_f + r.oy;
                if sx < -1.0 || sy < -1.0 || sx >= r.w as f32 + 1.0 || sy >= r.h as f32 + 1.0 {
                    continue;
                }
                // Dest pixel footprint mapped to source space is a rotated 1x1
                // square; integrate it exactly (polygon clip per texel) (cont574).
                let corners =
                    [(-0.5f32, -0.5f32), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(ex, ey)| {
                        let lx = dx + ex;
                        let ly = dy + ey;
                        (lx * cos + ly * sin + r.ox, -lx * sin + ly * cos + r.oy)
                    });
                let (sr, sg, sb, sa) = self.sample_poly(pack, &r, corners);
                if sa > 0.003 {
                    let f = |src: f32, i: usize| -> u8 {
                        ((src.round() as i32) * mult[i] / 256 + add[i]).clamp(0, 255) as u8
                    };
                    self.blend(
                        px,
                        py,
                        f(sr, 0),
                        f(sg, 1),
                        f(sb, 2),
                        sa * amult as f32 / 256.0,
                    );
                }
            }
        }
    }
    /// Blit with SWF place matrix [[a, b], [c, d]] (no rotation term) about the
    /// rect registration point, placed at (ox, oy): dest = (ox,oy) + M*(src-reg).
    /// Used for key_mc (1509 place skew -0.6865692). Inverse-mapped area sampling.
    pub fn blit_affine(
        &mut self,
        pack: &AssetPack,
        r: Rect,
        ox: f32,
        oy: f32,
        a: f32,
        b: f32,
        c: f32,
        d: f32,
    ) {
        let det = a * d - b * c;
        if det.abs() < 1e-9 || r.w == 0 || r.h == 0 {
            return;
        }
        self.rec(DrawCmd::Image {
            sx: r.x as f32,
            sy: r.y as f32,
            sw: r.w as f32,
            sh: r.h as f32,
            rx: r.ox,
            ry: r.oy,
            ox,
            oy,
            scale_x: 1.0,
            scale_y: 1.0,
            flip: false,
            alpha: 1.0,
            rotation_deg: None,
            affine: Some([a, b, c, d]),
            cxform: None,
        });
        let corners = [
            (-1.0f32, -1.0f32),
            (r.w as f32 + 1.0, -1.0),
            (-1.0, r.h as f32 + 1.0),
            (r.w as f32 + 1.0, r.h as f32 + 1.0),
        ];
        let (mut mnx, mut mny, mut mxx, mut mxy) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(px, py) in &corners {
            let ex = px - r.ox;
            let ey = py - r.oy;
            let dx = ox + a * ex + b * ey;
            let dy = oy + c * ex + d * ey;
            mnx = mnx.min(dx);
            mxx = mxx.max(dx);
            mny = mny.min(dy);
            mxy = mxy.max(dy);
        }
        let (ia, ib, ic, idd) = (d / det, -b / det, -c / det, a / det);
        for py in mny.floor() as i32..=mxy.floor() as i32 {
            for px in mnx.floor() as i32..=mxx.floor() as i32 {
                let dx = px as f32 + 0.5 - ox;
                let dy = py as f32 + 0.5 - oy;
                let sx = ia * dx + ib * dy + r.ox;
                let sy = ic * dx + idd * dy + r.oy;
                if sx < -1.0 || sy < -1.0 || sx >= r.w as f32 + 1.0 || sy >= r.h as f32 + 1.0 {
                    continue;
                }
                // Exact dest-pixel parallelogram: inverse-mapped unit square (cont574).
                let corners =
                    [(-0.5f32, -0.5f32), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(ex, ey)| {
                        let lx = dx + ex;
                        let ly = dy + ey;
                        (ia * lx + ib * ly + r.ox, ic * lx + idd * ly + r.oy)
                    });
                let (sr, sg, sb, sa) = self.sample_poly(pack, &r, corners);
                if sa > 0.003 {
                    self.blend(
                        px,
                        py,
                        sr.round() as u8,
                        sg.round() as u8,
                        sb.round() as u8,
                        sa,
                    );
                }
            }
        }
    }
    /// Blit main-timeline frame background `n` (1-based).
    pub fn blit_frame_bg(&mut self, pack: &AssetPack, frame_no: usize) {
        self.rec(DrawCmd::Background { frame: frame_no });
        let _sem = self.sem();
        // cont789 #7: decode into a thread-local scratch instead of cloning
        // 768KB per panel paint via frame(). Same bytes (frame_into parity).
        thread_local! { static BG_SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) }; }
        let ok = BG_SCRATCH.with(|s| {
            let mut buf = s.borrow_mut();
            if pack.frame_into(frame_no, &mut buf) {
                let n = (W * H * 4) as usize;
                if buf.len() >= n {
                    self.pixels[..n].copy_from_slice(&buf[..n]);
                    self.mark_dirty(0, self.h as i32);
                    return true;
                }
            }
            false
        });
        if !ok {
            self.fill_rect(0, 0, W as i32, H as i32, [32, 32, 40, 255]);
        }
    }
}

/// RAII guard restoring the Framebuffer composite-op suppression depth.
struct SemGuard {
    depth: *const std::cell::Cell<u32>,
}
impl Drop for SemGuard {
    fn drop(&mut self) {
        // SAFETY: `depth` points at the owning Framebuffer's `suppress` Cell,
        // which outlives this method-local guard (guards are never stored or
        // sent). Only the Cell is dereferenced, via shared interior mutability.
        let cell = unsafe { &*self.depth };
        cell.set(cell.get().saturating_sub(1));
    }
}

#[cfg(test)]
mod recorder_tests {
    use super::Framebuffer;
    use crate::vector::DrawCmd;

    #[test]
    fn recorder_captures_shapes_without_changing_pixels() {
        let mut reference = Framebuffer::new();
        reference.fill_rect(10, 10, 40, 20, [255, 0, 0, 255]);
        reference.fill_rrect(100.0, 50.0, 60.0, 30.0, 6.0, [0, 255, 0, 255]);
        reference.pill(200.0, 100.0, 80.0, 28.0, 14.0, [0, 0, 255, 255]);
        reference.stroke_fill_rect(
            300.0,
            40.0,
            50.0,
            40.0,
            2.0,
            [0, 0, 0, 255],
            [255, 255, 0, 255],
        );
        reference.fill_button_face(5, 5, 30, 12, [10, 20, 30, 255]);
        reference.fill_rect_cov(12.5, 200.25, 40.0, 18.0, [1, 2, 3, 255]);
        reference.stroke_rect_cov(250.5, 200.5, 44.0, 22.0, 1.5, [9, 8, 7, 255]);

        let mut fb = Framebuffer::new();
        fb.start_recording();
        fb.fill_rect(10, 10, 40, 20, [255, 0, 0, 255]);
        fb.fill_rrect(100.0, 50.0, 60.0, 30.0, 6.0, [0, 255, 0, 255]);
        fb.pill(200.0, 100.0, 80.0, 28.0, 14.0, [0, 0, 255, 255]);
        fb.stroke_fill_rect(
            300.0,
            40.0,
            50.0,
            40.0,
            2.0,
            [0, 0, 0, 255],
            [255, 255, 0, 255],
        );
        fb.fill_button_face(5, 5, 30, 12, [10, 20, 30, 255]);
        fb.fill_rect_cov(12.5, 200.25, 40.0, 18.0, [1, 2, 3, 255]);
        fb.stroke_rect_cov(250.5, 200.5, 44.0, 22.0, 1.5, [9, 8, 7, 255]);
        let cmds = fb.take_commands().expect("recording active");

        assert_eq!(
            fb.pixels, reference.pixels,
            "recording must not alter raster"
        );

        let tags: Vec<&str> = cmds
            .iter()
            .map(|c| match c {
                DrawCmd::FillRect { .. } => "rect",
                DrawCmd::FillRRect { .. } => "rrect",
                DrawCmd::Pill { .. } => "pill",
                DrawCmd::StrokeFillRect { .. } => "stroke_fill",
                DrawCmd::ButtonFace { .. } => "button",
                DrawCmd::FillRectCov { .. } => "rect_cov",
                DrawCmd::StrokeRectCov { .. } => "stroke_cov",
                DrawCmd::Background { .. } => "bg",
                DrawCmd::GlyphRun { .. } => "glyph",
                DrawCmd::Image { .. } => "image",
            })
            .collect();
        // Composite ops emit one high-level command; their internal fill runs
        // and the pill's two rrect passes are suppressed, not duplicated.
        assert_eq!(
            tags,
            vec![
                "rect",
                "rrect",
                "pill",
                "stroke_fill",
                "button",
                "rect_cov",
                "stroke_cov"
            ]
        );
    }
}
