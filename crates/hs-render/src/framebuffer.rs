//! Framebuffer primitives and sprite blitting (extracted from lib.rs,
//! cont912 cleanup; behavior-neutral move).

use hs_assets::{AssetPack, Rect, FRAME_H, FRAME_W};

use crate::vector::{DrawCmd, GlyphCmd, PathGradient, PathOp};

/// Framebuffer width in pixels (stage width).
pub const W: u32 = FRAME_W;
/// Framebuffer height in pixels (stage height).
pub const H: u32 = FRAME_H;

/// Reusable command/nested-vector buffers (record-only steady state stops
/// allocating once the pool has one buffer per concurrent draw command).
#[derive(Default)]
struct CmdPool {
    cmds: Option<Vec<DrawCmd>>,
    ops: Vec<Vec<PathOp>>,
    glyphs: Vec<Vec<GlyphCmd>>,
    points: Vec<Vec<[f32; 2]>>,
    stops: Vec<Vec<(f32, [u8; 4])>>,
}

const POOL_MAX: usize = 64;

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
    /// Reusable buffers popped by recorder emissions and refilled by
    /// [`Self::recycle_commands`].
    pool: CmdPool,
    /// Recorder-only mode: commands are captured while CPU pixel writes are
    /// skipped (no authoritative 640x300 raster is produced; the shell must
    /// fall back to a full raster render if it needs the CPU pixels).
    record_only: bool,
    /// Composite-op suppression nesting depth. `Cell` so a short-lived RAII
    /// guard can restore it through `&self` without a `&mut self` borrow.
    suppress: std::cell::Cell<u32>,
}

struct PathScratch {
    pts: Vec<[f32; 2]>,
    ranges: Vec<(usize, usize, bool)>,
    edges: Vec<([f32; 2], [f32; 2])>,
    row_edges: Vec<([f32; 2], [f32; 2])>,
    hits: Vec<u8>,
    xs: Vec<f32>,
    segs: Vec<([f32; 2], [f32; 2])>,
    row_segs: Vec<([f32; 2], [f32; 2])>,
    poly_xs: Vec<f32>,
}

impl PathScratch {
    const fn new() -> Self {
        Self {
            pts: Vec::new(),
            ranges: Vec::new(),
            edges: Vec::new(),
            row_edges: Vec::new(),
            hits: Vec::new(),
            xs: Vec::new(),
            segs: Vec::new(),
            row_segs: Vec::new(),
            poly_xs: Vec::new(),
        }
    }
}

thread_local! {
    static PATH_SCRATCH: std::cell::RefCell<PathScratch> =
        const { std::cell::RefCell::new(PathScratch::new()) };
}

/// Round a non-negative color channel to u8 without a libm call
/// (bit-identical to f32::round for [0,255], saturating like `as u8`).
#[inline]
fn rnd_u8(v: f32) -> u8 {
    let f = v as i32;
    (f + ((v - f as f32) >= 0.5) as i32).min(255) as u8
}
#[derive(Clone, Copy)]
enum FillPaint<'a> {
    Solid([u8; 4]),
    Grad(&'a PathGradient),
}
impl Default for Framebuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl Framebuffer {
    /// Zero-initialised framebuffer of custom dimensions (used for high-res vector replay).
    pub fn new_sized(w: u32, h: u32) -> Self {
        Self {
            w,
            h,
            pixels: vec![0u8; (w as usize) * (h as usize) * 4],
            dirty_lo: 0,
            dirty_hi: 0,
            cmds: None,
            pool: CmdPool::default(),
            record_only: false,
            suppress: std::cell::Cell::new(0),
        }
    }
    /// Zero-initialised framebuffer.
    pub fn new() -> Self {
        Self::new_sized(W, H)
    }
    fn begin_record(&mut self, only: bool) {
        if let Some(old) = self.cmds.take() {
            self.recycle_commands(old);
        }
        let mut cmds = self.pool.cmds.take().unwrap_or_default();
        cmds.clear();
        self.cmds = Some(cmds);
        self.record_only = only;
        self.suppress.set(0);
    }
    /// Begin recording high-level draw commands alongside rasterization.
    pub fn start_recording(&mut self) {
        self.begin_record(false);
    }
    /// Begin recording commands only: pixel rasterization is skipped. The
    /// command stream is identical to `start_recording()`, but `pixels` and
    /// the dirty band are not updated. Raster-effect commands (ButtonFace /
    /// DirectWriteRect) still require the authoritative CPU raster; shells
    /// check the captured commands and re-render with rasterization when any
    /// effect is present.
    pub fn start_recording_only(&mut self) {
        self.begin_record(true);
    }
    /// Return a command stream's nested vector buffers to the pool for reuse
    /// by later recorded frames. Call once the shell is done diffing/replaying
    /// the stream (the superseded `prev_cmds` of the previous frame).
    pub fn recycle_commands(&mut self, mut cmds: Vec<DrawCmd>) {
        while let Some(cmd) = cmds.pop() {
            self.recycle_cmd(cmd);
        }
        if self.pool.cmds.is_none() {
            self.pool.cmds = Some(cmds);
        }
    }
    fn recycle_cmd(&mut self, cmd: DrawCmd) {
        match cmd {
            DrawCmd::FillPath { mut ops, .. } | DrawCmd::StrokePath { mut ops, .. } => {
                ops.clear();
                if self.pool.ops.len() < POOL_MAX {
                    self.pool.ops.push(ops);
                }
            }
            DrawCmd::FillPathGrad { mut ops, grad } => {
                ops.clear();
                if self.pool.ops.len() < POOL_MAX {
                    self.pool.ops.push(ops);
                }
                let mut stops = match grad {
                    PathGradient::Linear { stops, .. } | PathGradient::Radial { stops, .. } => {
                        stops
                    }
                };
                stops.clear();
                if self.pool.stops.len() < POOL_MAX {
                    self.pool.stops.push(stops);
                }
            }
            DrawCmd::GlyphRun { mut glyphs, .. } => {
                glyphs.clear();
                if self.pool.glyphs.len() < POOL_MAX {
                    self.pool.glyphs.push(glyphs);
                }
            }
            DrawCmd::FillStrokePoly { mut points, .. } => {
                points.clear();
                if self.pool.points.len() < POOL_MAX {
                    self.pool.points.push(points);
                }
            }
            _ => {}
        }
    }
    /// Take a pooled Vec for a recorded command's path/poly/glyph payload.
    fn take_ops_buf(&mut self, src: &[PathOp]) -> Vec<PathOp> {
        let mut v = self.pool.ops.pop().unwrap_or_default();
        v.clear();
        v.extend_from_slice(src);
        v
    }
    fn take_points_buf(&mut self, src: &[[f32; 2]]) -> Vec<[f32; 2]> {
        let mut v = self.pool.points.pop().unwrap_or_default();
        v.clear();
        v.extend_from_slice(src);
        v
    }
    fn take_grad(&mut self, grad: &PathGradient) -> PathGradient {
        let mut stops = self.pool.stops.pop().unwrap_or_default();
        stops.clear();
        match grad {
            PathGradient::Linear {
                x0,
                y0,
                x1,
                y1,
                stops: src,
            } => {
                stops.extend_from_slice(src);
                PathGradient::Linear {
                    x0: *x0,
                    y0: *y0,
                    x1: *x1,
                    y1: *y1,
                    stops,
                }
            }
            PathGradient::Radial {
                cx,
                cy,
                r,
                stops: src,
            } => {
                stops.extend_from_slice(src);
                PathGradient::Radial {
                    cx: *cx,
                    cy: *cy,
                    r: *r,
                    stops,
                }
            }
        }
    }
    /// Take a pooled glyph-run buffer for [`crate::Renderer`] text emission.
    pub fn take_glyph_buf(&mut self) -> Vec<GlyphCmd> {
        let mut v = self.pool.glyphs.pop().unwrap_or_default();
        v.clear();
        v
    }
    /// Whether a vector command recorder is active.
    pub fn recording(&self) -> bool {
        self.cmds.is_some()
    }
    /// Whether the active recorder is in pixel-skipping record-only mode.
    pub fn recording_only(&self) -> bool {
        self.cmds.is_some() && self.record_only
    }
    /// Stop recording and return the captured commands (None if never started).
    pub fn take_commands(&mut self) -> Option<Vec<DrawCmd>> {
        self.suppress.set(0);
        self.record_only = false;
        self.cmds.take()
    }
    /// Push a semantic command unless an outer composite op already records
    /// it: inner fill/blend runs are part of that one high-level command.
    fn rec(&mut self, cmd: DrawCmd) {
        if self.suppress.get() == 0 {
            if let Some(c) = self.cmds.as_mut() {
                c.push(cmd);
                return;
            }
        }
        self.recycle_cmd(cmd);
    }
    /// True when a command would actually be retained (recording and not
    /// suppressed by an outer composite op).
    fn should_record(&self) -> bool {
        self.suppress.get() == 0 && self.cmds.is_some()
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
        if self.record_only {
            return;
        }
        if let Some(i) = self.idx(x, y) {
            self.blend_pixel(i, r, g, b, a);
        }
    }
    /// Source-over blend at an already bounds-checked pixel byte offset.
    #[inline]
    fn blend_pixel(&mut self, i: usize, r: u8, g: u8, b: u8, a: f32) {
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
    /// Blend with alpha from an 8-bit texel byte (exact11 path): integer math
    /// ((t*257)>>16) proven bit-identical to the f32 form for all 2^24 triples
    /// (cont686 H9). `a8` is the texel alpha byte (already scaled by sprite alpha
    /// only when sprite alpha == 1.0; callers keep the f32 path otherwise).
    pub fn blend_u8(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, a8: u8) {
        if self.record_only || a8 == 0 {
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
        if self.record_only {
            return;
        }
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
        if self.record_only {
            return;
        }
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
        if self.record_only {
            return;
        }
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
        if self.record_only {
            return;
        }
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
        if self.record_only {
            return;
        }
        let _sem = self.sem();
        fn cov(px: i32, py: i32, x: f32, y: f32, w: f32, h: f32) -> f32 {
            let ox = ((px as f32 + 1.0).min(x + w) - (px as f32).max(x)).max(0.0);
            let oy = ((py as f32 + 1.0).min(y + h) - (py as f32).max(y)).max(0.0);
            ox * oy
        }
        let hw = sw * 0.5;
        let x0 = ((x - hw).floor() as i32).max(0);
        let x1 = ((x + w + hw).ceil() as i32).min(self.w as i32);
        let y0 = ((y - hw).floor() as i32).max(0);
        let y1 = ((y + h + hw).ceil() as i32).min(self.h as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.mark_dirty(y0, y1);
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
                let i = (py as u32 * self.w + px as u32) as usize * 4;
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
                self.pixels[i] = rnd_u8(v[0]);
                self.pixels[i + 1] = rnd_u8(v[1]);
                self.pixels[i + 2] = rnd_u8(v[2]);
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
        if self.record_only {
            return;
        }
        let _sem = self.sem();
        let x0 = (x.floor() as i32).max(0);
        let x1 = ((x + w).ceil() as i32).min(self.w as i32);
        let y0 = (y.floor() as i32).max(0);
        let y1 = ((y + h).ceil() as i32).min(self.h as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.mark_dirty(y0, y1);
        // cont789 #2: interior pixels have ox==1 && oy==1 exactly -> a==1.0
        // when c[3]==255, so the blend degenerates to a solid copy. Consume
        // maximal interior runs with one fill_rect row call (exact same bytes).
        let opaque = c[3] == 255;
        let af = c[3] as f32 / 255.0;
        for py in y0..y1 {
            let row_base = (py as u32 * self.w) as usize * 4;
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
                    let i = row_base + (px as usize) * 4;
                    let inv = 1.0 - a;
                    self.pixels[i] = rnd_u8(c[0] as f32 * a + self.pixels[i] as f32 * inv);
                    self.pixels[i + 1] = rnd_u8(c[1] as f32 * a + self.pixels[i + 1] as f32 * inv);
                    self.pixels[i + 2] = rnd_u8(c[2] as f32 * a + self.pixels[i + 2] as f32 * inv);
                    self.pixels[i + 3] = 255;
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
        if self.record_only {
            return;
        }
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
        if self.record_only {
            return;
        }
        let _sem = self.sem();
        self.pill_sw(x, y, w, h, r, 1.0, fill);
    }

    /// Rounded-rect pill rasterized with explicit stroke width `sw` (does not
    /// record a `DrawCmd::Pill`, so callers like supersampled replay can scale
    /// stroke thickness without duplicating draw commands).
    #[allow(clippy::too_many_arguments)]
    pub fn pill_sw(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, sw: f32, fill: [u8; 4]) {
        if self.record_only {
            return;
        }
        let _sem = self.sem();
        if (sw - 1.0).abs() <= f32::EPSILON {
            self.fill_rrect(x - 0.5, y - 0.5, w + 1.0, h + 1.0, r + 0.5, [0, 0, 0, 255]);
            self.fill_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r.max(0.5), fill);
        } else {
            let hw = sw * 0.5;
            self.fill_rrect(x - hw, y - hw, w + sw, h + sw, r + hw, [0, 0, 0, 255]);
            self.fill_rrect(
                x + hw,
                y + hw,
                (w - sw).max(0.0),
                (h - sw).max(0.0),
                (r - hw).max(0.5),
                fill,
            );
        }
    }

    /// Draw a static embedded straight-RGBA pixel-art bitmap into `(x, y, dw, dh)` using
    /// nearest-neighbor pixel scaling with analytic rect-edge coverage.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_static_rgba(
        &mut self,
        w: u32,
        h: u32,
        rgba: &'static [u8],
        x: f32,
        y: f32,
        dw: f32,
        dh: f32,
    ) {
        self.blit_static_rgba_alpha(w, h, rgba, x, y, dw, dh, 1.0);
    }

    /// Draw a static embedded straight-RGBA bitmap into `(x, y, dw, dh)` with
    /// global opacity `alpha` in `[0.0, 1.0]`.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_static_rgba_alpha(
        &mut self,
        w: u32,
        h: u32,
        rgba: &'static [u8],
        x: f32,
        y: f32,
        dw: f32,
        dh: f32,
        alpha: f32,
    ) {
        let alpha = alpha.clamp(0.0, 1.0);
        if w == 0
            || h == 0
            || dw <= 0.0
            || dh <= 0.0
            || alpha <= 0.0
            || rgba.len() < (w * h * 4) as usize
        {
            return;
        }
        self.rec(DrawCmd::StaticImage {
            w,
            h,
            rgba,
            x,
            y,
            dw,
            dh,
            alpha,
        });
        if self.record_only {
            return;
        }
        let _sem = self.sem();
        let x0 = x.floor().max(0.0) as i32;
        let x1 = (x + dw).ceil().min(self.w as f32) as i32;
        let y0 = y.floor().max(0.0) as i32;
        let y1 = (y + dh).ceil().min(self.h as f32) as i32;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.mark_dirty(y0, y1);
        let max_sx = (w - 1) as i32;
        let max_sy = (h - 1) as i32;
        for py in y0..y1 {
            let oy = ((py as f32 + 1.0).min(y + dh) - (py as f32).max(y)).max(0.0);
            if oy <= 0.0 {
                continue;
            }
            let sy = ((((py as f32 + 0.5 - y) / dh) * (h as f32)).floor() as i32).clamp(0, max_sy)
                as usize;
            let row = sy * w as usize;
            let row_base = (py as u32 * self.w) as usize * 4;
            for px in x0..x1 {
                let ox = ((px as f32 + 1.0).min(x + dw) - (px as f32).max(x)).max(0.0);
                let cov = ox * oy * alpha;
                if cov <= 0.003 {
                    continue;
                }
                let sx = ((((px as f32 + 0.5 - x) / dw) * (w as f32)).floor() as i32)
                    .clamp(0, max_sx) as usize;
                let o = (row + sx) * 4;
                let pa = (rgba[o + 3] as f32 / 255.0) * cov;
                if pa <= 0.001 {
                    continue;
                }
                let i = row_base + (px as usize) * 4;
                let inv = 1.0 - pa;
                self.pixels[i] = rnd_u8(rgba[o] as f32 * pa + self.pixels[i] as f32 * inv);
                self.pixels[i + 1] =
                    rnd_u8(rgba[o + 1] as f32 * pa + self.pixels[i + 1] as f32 * inv);
                self.pixels[i + 2] =
                    rnd_u8(rgba[o + 2] as f32 * pa + self.pixels[i + 2] as f32 * inv);
                self.pixels[i + 3] = 255;
            }
        }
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
        if self.record_only {
            return;
        }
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
                        if !pack.has_palette() {
                            let s0 = row_start + ((r.x + (cx0 as f32 - dx0) as u32) as usize) * 4;
                            let d0 = ((py as u32 * self.w + cx0 as u32) * 4) as usize;
                            let len = ((cx1 - cx0) as usize) * 4;
                            self.pixels[d0..d0 + len].copy_from_slice(&pack.atlas[s0..s0 + len]);
                        } else {
                            // Palette/block pack: no contiguous RGBA run; write texel by texel (same bytes).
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
        if self.record_only {
            return;
        }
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
        if self.record_only {
            return;
        }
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
        if self.record_only {
            return;
        }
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
    /// Filled and/or stroked closed polygon in stage coordinates (fill first,
    /// then centered stroke band over it — exact SWF paint order).
    pub fn fill_stroke_poly(
        &mut self,
        points: &[[f32; 2]],
        sw: f32,
        stroke: [u8; 4],
        fill: [u8; 4],
    ) {
        if self.should_record() {
            let points = self.take_points_buf(points);
            self.rec(DrawCmd::FillStrokePoly {
                points,
                sw,
                stroke,
                fill,
            });
        }
        if self.record_only {
            return;
        }
        let _sem = self.sem();
        if points.len() < 2 {
            return;
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &[px, py] in points {
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
        let pad = sw.max(0.0) * 0.5 + 1.0;
        let x0 = (min_x - pad).floor().max(0.0) as i32;
        let y0 = (min_y - pad).floor().max(0.0) as i32;
        let x1 = (max_x + pad).ceil().min(self.w as f32) as i32;
        let y1 = (max_y + pad).ceil().min(self.h as f32) as i32;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.mark_dirty(y0, y1);
        let n = points.len();
        let do_fill = fill[3] > 0 && n >= 3;
        let do_stroke = sw > 0.0 && stroke[3] > 0;
        let fa = fill[3] as f32 / 255.0;
        let sa = stroke[3] as f32 / 255.0;
        let hw = sw * 0.5;
        fn seg_dist(px: f32, py: f32, a: [f32; 2], b: [f32; 2]) -> f32 {
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let len2 = dx * dx + dy * dy;
            if len2 <= 1e-8 {
                return (px - a[0]).hypot(py - a[1]);
            }
            let t = (((px - a[0]) * dx + (py - a[1]) * dy) / len2).clamp(0.0, 1.0);
            (px - (a[0] + t * dx)).hypot(py - (a[1] + t * dy))
        }
        PATH_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            let poly_xs = &mut scratch.poly_xs;
            for py in y0..y1 {
                let row_base = (py as u32 * self.w) as usize * 4;
                let mut sy_start = [0usize; 5];
                if do_fill {
                    poly_xs.clear();
                    for (sy, start) in sy_start[..4].iter_mut().enumerate() {
                        *start = poly_xs.len();
                        let y = py as f32 + (sy as f32 + 0.5) * 0.25;
                        let mut j = n - 1;
                        for i in 0..n {
                            let (xi, yi) = (points[i][0], points[i][1]);
                            let (xj, yj) = (points[j][0], points[j][1]);
                            if (yi > y) != (yj > y) {
                                let t = (y - yi) / (yj - yi);
                                poly_xs.push(xi + t * (xj - xi));
                            }
                            j = i;
                        }
                    }
                    sy_start[4] = poly_xs.len();
                }
                for px in x0..x1 {
                    let i = row_base + (px as usize) * 4;
                    if do_fill {
                        let mut hits = 0u32;
                        for sy in 0..4 {
                            let crossings = &poly_xs[sy_start[sy]..sy_start[sy + 1]];
                            for sx in 0..4 {
                                let x = px as f32 + (sx as f32 + 0.5) * 0.25;
                                let mut inside = false;
                                for &cx in crossings {
                                    if x < cx {
                                        inside = !inside;
                                    }
                                }
                                if inside {
                                    hits += 1;
                                }
                            }
                        }
                        if hits > 0 {
                            let cov = hits as f32 / 16.0;
                            self.blend_pixel(i, fill[0], fill[1], fill[2], cov * fa);
                        }
                    }
                    if do_stroke {
                        let cx = px as f32 + 0.5;
                        let cy = py as f32 + 0.5;
                        let mut d = f32::INFINITY;
                        for k in 0..n {
                            let a = points[k];
                            let b = points[(k + 1) % n];
                            if cx < a[0].min(b[0]) - hw - 1.0
                                || cx > a[0].max(b[0]) + hw + 1.0
                                || cy < a[1].min(b[1]) - hw - 1.0
                                || cy > a[1].max(b[1]) + hw + 1.0
                            {
                                continue;
                            }
                            d = d.min(seg_dist(cx, cy, a, b));
                        }
                        let cov = (hw + 0.5 - d).clamp(0.0, 1.0);
                        if cov > 0.003 {
                            self.blend_pixel(i, stroke[0], stroke[1], stroke[2], cov * sa);
                        }
                    }
                }
            }
        });
    }

    /// Filled and/or stroked ellipse in stage coordinates (fill first, then
    /// centered stroke band over it — exact SWF paint order).
    #[allow(clippy::too_many_arguments)]
    pub fn fill_stroke_ellipse(
        &mut self,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        sw: f32,
        stroke: [u8; 4],
        fill: [u8; 4],
    ) {
        self.rec(DrawCmd::FillStrokeEllipse {
            cx,
            cy,
            rx,
            ry,
            sw,
            stroke,
            fill,
        });
        if self.record_only {
            return;
        }
        let _sem = self.sem();
        if rx <= 0.0 || ry <= 0.0 {
            return;
        }
        let hw = sw.max(0.0) * 0.5;
        let pad = hw + 1.0;
        let x0 = (cx - rx - pad).floor().max(0.0) as i32;
        let y0 = (cy - ry - pad).floor().max(0.0) as i32;
        let x1 = (cx + rx + pad).ceil().min(self.w as f32) as i32;
        let y1 = (cy + ry + pad).ceil().min(self.h as f32) as i32;
        let do_fill = fill[3] > 0;
        let do_stroke = sw > 0.0 && stroke[3] > 0;
        let fa = fill[3] as f32 / 255.0;
        let sa = stroke[3] as f32 / 255.0;
        for py in y0..y1 {
            let y = py as f32 + 0.5;
            let ny = (y - cy) / ry;
            for px in x0..x1 {
                let x = px as f32 + 0.5;
                let nx = (x - cx) / rx;
                let r = nx.hypot(ny);
                let sd = if r < 1e-6 {
                    -rx.min(ry)
                } else {
                    let grad = (nx / rx).hypot(ny / ry);
                    (r - 1.0) / grad
                };
                if do_fill {
                    let cov = (0.5 - sd).clamp(0.0, 1.0);
                    if cov > 0.003 {
                        self.blend(px, py, fill[0], fill[1], fill[2], cov * fa);
                    }
                }
                if do_stroke {
                    let cov = (hw + 0.5 - sd.abs()).clamp(0.0, 1.0);
                    if cov > 0.003 {
                        self.blend(px, py, stroke[0], stroke[1], stroke[2], cov * sa);
                    }
                }
            }
        }
    }

    /// Flatten a [`PathOp`] stream into reusable flat storage: `pts` holds all
    /// points and `ranges` holds `(start, end, closed)` subpath ranges.
    fn flatten_path_ops(
        ops: &[PathOp],
        pts: &mut Vec<[f32; 2]>,
        ranges: &mut Vec<(usize, usize, bool)>,
    ) {
        pts.clear();
        ranges.clear();
        let mut cur_start = 0usize;
        let mut cur_empty = true;
        let mut last = [0.0f32, 0.0f32];
        for op in ops {
            match *op {
                PathOp::MoveTo(x, y) => {
                    if !cur_empty {
                        ranges.push((cur_start, pts.len(), false));
                    }
                    pts.push([x, y]);
                    cur_start = pts.len() - 1;
                    cur_empty = false;
                    last = [x, y];
                }
                PathOp::LineTo(x, y) => {
                    if cur_empty {
                        pts.push(last);
                        cur_start = pts.len() - 1;
                        cur_empty = false;
                    }
                    pts.push([x, y]);
                    last = [x, y];
                }
                PathOp::QuadTo(cx, cy, ax, ay) => {
                    if cur_empty {
                        pts.push(last);
                        cur_start = pts.len() - 1;
                        cur_empty = false;
                    }
                    let [x0, y0] = last;
                    const STEPS: usize = 8;
                    for i in 1..=STEPS {
                        let t = i as f32 / STEPS as f32;
                        let mt = 1.0 - t;
                        let px = mt * mt * x0 + 2.0 * mt * t * cx + t * t * ax;
                        let py = mt * mt * y0 + 2.0 * mt * t * cy + t * t * ay;
                        pts.push([px, py]);
                    }
                    last = [ax, ay];
                }
                PathOp::Close => {
                    if !cur_empty {
                        let first = pts[cur_start];
                        ranges.push((cur_start, pts.len(), true));
                        cur_start = pts.len();
                        cur_empty = true;
                        last = first;
                    }
                }
            }
        }
        if !cur_empty {
            ranges.push((cur_start, pts.len(), false));
        }
    }

    /// Internal 4×4 supersampled scanline even-odd rasterizer shared by solid and gradient fills.
    fn rasterize_fill_path(&mut self, ops: &[PathOp], paint: FillPaint<'_>) {
        let _sem = self.sem();
        PATH_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            let PathScratch {
                pts,
                ranges,
                edges,
                row_edges,
                hits,
                xs,
                ..
            } = &mut *scratch;
            Self::flatten_path_ops(ops, pts, ranges);
            edges.clear();
            let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
            let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
            for &(start, end, _closed) in ranges.iter() {
                let n = end - start;
                if n < 3 {
                    continue;
                }
                let sub = &pts[start..end];
                for &[px, py] in sub {
                    min_x = min_x.min(px);
                    min_y = min_y.min(py);
                    max_x = max_x.max(px);
                    max_y = max_y.max(py);
                }
                for i in 0..n {
                    let a = sub[i];
                    let b = sub[(i + 1) % n];
                    if (a[1] - b[1]).abs() > 1e-7 {
                        edges.push((a, b));
                    }
                }
            }
            if edges.is_empty() {
                return;
            }
            let x0 = min_x.floor().max(0.0) as i32;
            let y0 = min_y.floor().max(0.0) as i32;
            let x1 = max_x.ceil().min(self.w as f32) as i32;
            let y1 = max_y.ceil().min(self.h as f32) as i32;
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            let width = (x1 - x0) as usize;
            self.mark_dirty(y0, y1);
            for py in y0..y1 {
                let yf0 = py as f32;
                let yf1 = yf0 + 1.0;
                row_edges.clear();
                for &(a, b) in edges.iter() {
                    let ey0 = a[1].min(b[1]);
                    let ey1 = a[1].max(b[1]);
                    if ey1 > yf0 && ey0 < yf1 {
                        row_edges.push((a, b));
                    }
                }
                if row_edges.is_empty() {
                    continue;
                }
                hits.clear();
                hits.resize(width, 0);
                for sy in 0..4 {
                    let y = yf0 + (sy as f32 + 0.5) * 0.25;
                    xs.clear();
                    for &(a, b) in row_edges.iter() {
                        if (a[1] > y) != (b[1] > y) {
                            let t = (y - a[1]) / (b[1] - a[1]);
                            xs.push(a[0] + t * (b[0] - a[0]));
                        }
                    }
                    if xs.len() < 2 {
                        continue;
                    }
                    xs.sort_unstable_by(|u, v| {
                        u.partial_cmp(v).unwrap_or(std::cmp::Ordering::Equal)
                    });
                    let mut pair = 0usize;
                    while pair + 1 < xs.len() {
                        let span_l = xs[pair];
                        let span_r = xs[pair + 1];
                        let px_lo = (span_l - 0.125).floor().max(x0 as f32) as i32;
                        let px_hi = (span_r - 0.125).ceil().min(x1 as f32) as i32;
                        for px in px_lo..px_hi {
                            let idx = (px - x0) as usize;
                            let base = px as f32;
                            if base + 0.125 >= span_l && base + 0.875 < span_r {
                                hits[idx] += 4;
                            } else {
                                let mut n = 0u8;
                                if base + 0.125 >= span_l && base + 0.125 < span_r {
                                    n += 1;
                                }
                                if base + 0.375 >= span_l && base + 0.375 < span_r {
                                    n += 1;
                                }
                                if base + 0.625 >= span_l && base + 0.625 < span_r {
                                    n += 1;
                                }
                                if base + 0.875 >= span_l && base + 0.875 < span_r {
                                    n += 1;
                                }
                                hits[idx] += n;
                            }
                        }
                        pair += 2;
                    }
                }
                let row_base = (py as u32 * self.w) as usize * 4;
                match paint {
                    FillPaint::Solid(color) => {
                        let alpha = color[3] as f32 / 255.0;
                        let opaque = color[3] == 255;
                        let mut i = 0usize;
                        while i < width {
                            let hit = hits[i];
                            if hit == 0 {
                                i += 1;
                                continue;
                            }
                            if opaque && hit == 16 {
                                let mut j = i + 1;
                                while j < width && hits[j] == 16 {
                                    j += 1;
                                }
                                self.fill_run(x0 + i as i32, x0 + j as i32, py, color);
                                i = j;
                                continue;
                            }
                            let px = x0 + i as i32;
                            let cov = (hit as f32 / 16.0) * alpha;
                            self.blend_pixel(
                                row_base + (px as usize) * 4,
                                color[0],
                                color[1],
                                color[2],
                                cov,
                            );
                            i += 1;
                        }
                    }
                    FillPaint::Grad(grad) => {
                        for (i, &hit) in hits.iter().enumerate() {
                            if hit > 0 {
                                let px = x0 + i as i32;
                                let c = grad.sample(px as f32 + 0.5, py as f32 + 0.5);
                                let cov = (hit as f32 / 16.0) * (c[3] as f32 / 255.0);
                                self.blend_pixel(
                                    row_base + (px as usize) * 4,
                                    c[0],
                                    c[1],
                                    c[2],
                                    cov,
                                );
                            }
                        }
                    }
                }
            }
        });
    }

    /// Multi-subpath even-odd fill (supports holes and quadratic Bézier curves).
    pub fn fill_path(&mut self, ops: &[PathOp], color: [u8; 4]) {
        if color[3] == 0 || ops.is_empty() {
            return;
        }
        if self.should_record() {
            let ops = self.take_ops_buf(ops);
            self.rec(DrawCmd::FillPath { ops, color });
        }
        if self.record_only {
            return;
        }
        self.rasterize_fill_path(ops, FillPaint::Solid(color));
    }

    /// Multi-subpath even-odd fill painted with a linear or radial gradient.
    pub fn fill_path_grad(&mut self, ops: &[PathOp], grad: &PathGradient) {
        if ops.is_empty() {
            return;
        }
        if self.should_record() {
            let ops = self.take_ops_buf(ops);
            let grad = self.take_grad(grad);
            self.rec(DrawCmd::FillPathGrad { ops, grad });
        }
        if self.record_only {
            return;
        }
        self.rasterize_fill_path(ops, FillPaint::Grad(grad));
    }

    /// Open or closed path stroke. `round: true` uses Flash-style round caps
    /// and round joins (exact capsule distance).
    pub fn stroke_path(&mut self, ops: &[PathOp], width: f32, color: [u8; 4], round: bool) {
        if color[3] == 0 || width <= 0.0 || ops.is_empty() {
            return;
        }
        if self.should_record() {
            let ops = self.take_ops_buf(ops);
            self.rec(DrawCmd::StrokePath {
                ops,
                width,
                color,
                round,
            });
        }
        if self.record_only {
            return;
        }
        let _sem = self.sem();
        PATH_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            let PathScratch {
                pts,
                ranges,
                segs,
                row_segs,
                ..
            } = &mut *scratch;
            Self::flatten_path_ops(ops, pts, ranges);
            segs.clear();
            let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
            let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
            for &(start, end, closed) in ranges.iter() {
                let n = end - start;
                if n < 2 {
                    continue;
                }
                let sub = &pts[start..end];
                for &[px, py] in sub {
                    min_x = min_x.min(px);
                    min_y = min_y.min(py);
                    max_x = max_x.max(px);
                    max_y = max_y.max(py);
                }
                for i in start..end - 1 {
                    segs.push((pts[i], pts[i + 1]));
                }
                if closed {
                    segs.push((pts[end - 1], pts[start]));
                }
            }
            if segs.is_empty() {
                return;
            }
            let hw = width * 0.5;
            let pad = hw + 1.5;
            let x0 = (min_x - pad).floor().max(0.0) as i32;
            let y0 = (min_y - pad).floor().max(0.0) as i32;
            let x1 = (max_x + pad).ceil().min(self.w as f32) as i32;
            let y1 = (max_y + pad).ceil().min(self.h as f32) as i32;
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            self.mark_dirty(y0, y1);
            let sa = color[3] as f32 / 255.0;
            let _ = round;
            fn seg_dist(px: f32, py: f32, a: [f32; 2], b: [f32; 2]) -> f32 {
                let dx = b[0] - a[0];
                let dy = b[1] - a[1];
                let len2 = dx * dx + dy * dy;
                if len2 <= 1e-8 {
                    return (px - a[0]).hypot(py - a[1]);
                }
                let t = (((px - a[0]) * dx + (py - a[1]) * dy) / len2).clamp(0.0, 1.0);
                (px - (a[0] + t * dx)).hypot(py - (a[1] + t * dy))
            }
            for py in y0..y1 {
                let cy = py as f32 + 0.5;
                row_segs.clear();
                for &(a, b) in segs.iter() {
                    let sy0 = a[1].min(b[1]) - pad;
                    let sy1 = a[1].max(b[1]) + pad;
                    if cy >= sy0 && cy <= sy1 {
                        row_segs.push((a, b));
                    }
                }
                if row_segs.is_empty() {
                    continue;
                }
                let row_base = (py as u32 * self.w) as usize * 4;
                for px in x0..x1 {
                    let cx = px as f32 + 0.5;
                    let mut d = f32::INFINITY;
                    for &(a, b) in row_segs.iter() {
                        d = d.min(seg_dist(cx, cy, a, b));
                    }
                    let cov = (hw + 0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.003 {
                        self.blend_pixel(
                            row_base + (px as usize) * 4,
                            color[0],
                            color[1],
                            color[2],
                            cov * sa,
                        );
                    }
                }
            }
        });
    }

    /// Blit main-timeline frame background `n` (1-based).
    pub fn blit_frame_bg(&mut self, pack: &AssetPack, frame_no: usize) {
        self.rec(DrawCmd::Background { frame: frame_no });
        if self.record_only {
            return;
        }
        let _sem = self.sem();
        // cont789 #7: decode into a thread-local scratch instead of cloning
        // 768KB per panel paint via frame(). Same bytes (frame_into parity).
        // cont1091: frame_with borrows the pack's one-frame cache directly,
        // so no retained 768KB scratch Vec exists at all.
        let ok = pack
            .frame_with(frame_no, |buf| {
                let n = (W * H * 4) as usize;
                if buf.len() >= n {
                    self.pixels[..n].copy_from_slice(&buf[..n]);
                    self.mark_dirty(0, self.h as i32);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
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
        reference.fill_stroke_poly(
            &[[20.0, 100.0], [50.0, 90.0], [50.0, 120.0]],
            1.0,
            [0, 0, 0, 255],
            [255, 0, 0, 255],
        );
        reference.fill_stroke_ellipse(
            120.0,
            150.0,
            14.0,
            13.0,
            2.0,
            [0, 0, 0, 255],
            [0, 200, 0, 255],
        );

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
        fb.fill_stroke_poly(
            &[[20.0, 100.0], [50.0, 90.0], [50.0, 120.0]],
            1.0,
            [0, 0, 0, 255],
            [255, 0, 0, 255],
        );
        fb.fill_stroke_ellipse(
            120.0,
            150.0,
            14.0,
            13.0,
            2.0,
            [0, 0, 0, 255],
            [0, 200, 0, 255],
        );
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
                DrawCmd::DirectWriteRect { .. } => "direct_write",
                DrawCmd::FillRectCov { .. } => "rect_cov",
                DrawCmd::StrokeRectCov { .. } => "stroke_cov",
                DrawCmd::FillStrokePoly { .. } => "poly",
                DrawCmd::FillStrokeEllipse { .. } => "ellipse",
                DrawCmd::FillPath { .. } => "fill_path",
                DrawCmd::FillPathGrad { .. } => "fill_path_grad",
                DrawCmd::StrokePath { .. } => "stroke_path",
                DrawCmd::Background { .. } => "bg",
                DrawCmd::GlyphRun { .. } => "glyph",
                DrawCmd::Image { .. } => "image",
                DrawCmd::StaticImage { .. } => "static_image",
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
                "stroke_cov",
                "poly",
                "ellipse",
            ]
        );
    }

    #[test]
    fn poly_and_ellipse_rasterize_interior_and_border() {
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [255, 255, 255, 255]);
        fb.fill_stroke_poly(
            &[[10.0, 22.0], [44.0, 10.0], [44.0, 38.0]],
            1.0,
            [0, 0, 0, 255],
            [255, 0, 0, 255],
        );
        let px = |fb: &Framebuffer, x: u32, y: u32| -> [u8; 3] {
            let i = ((y * fb.w + x) * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };
        assert_eq!(
            px(&fb, 35, 24),
            [255, 0, 0],
            "triangle interior must be red"
        );
        assert_eq!(
            px(&fb, 5, 24),
            [255, 255, 255],
            "outside triangle stays white"
        );
        let b = px(&fb, 44, 24);
        assert_eq!(
            b,
            [128, 128, 128],
            "right edge stroked with 0.5 analytic AA coverage, got {b:?}"
        );

        fb.fill_stroke_ellipse(
            100.0,
            100.0,
            15.0,
            14.0,
            2.0,
            [0, 0, 0, 255],
            [0, 255, 0, 255],
        );
        assert_eq!(
            px(&fb, 100, 100),
            [0, 255, 0],
            "ellipse interior must be green"
        );
        let eb = px(&fb, 100, 86);
        assert!(
            eb[0] < 10 && eb[1] < 10 && eb[2] < 10,
            "ellipse top border must be dark, got {eb:?}"
        );
        assert_eq!(
            px(&fb, 100, 75),
            [255, 255, 255],
            "outside ellipse stays white"
        );
    }

    #[test]
    fn fill_and_stroke_path_rasterize_holes_and_round_caps() {
        use crate::vector::PathOp;
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [255, 255, 255, 255]);
        let px = |fb: &Framebuffer, x: u32, y: u32| -> [u8; 3] {
            let i = ((y * fb.w + x) * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };
        // (a) Square with inner square hole via even-odd FillPath.
        let donut = [
            PathOp::MoveTo(10.0, 10.0),
            PathOp::LineTo(50.0, 10.0),
            PathOp::LineTo(50.0, 50.0),
            PathOp::LineTo(10.0, 50.0),
            PathOp::Close,
            PathOp::MoveTo(22.0, 22.0),
            PathOp::LineTo(38.0, 22.0),
            PathOp::LineTo(38.0, 38.0),
            PathOp::LineTo(22.0, 38.0),
            PathOp::Close,
        ];
        fb.fill_path(&donut, [255, 0, 0, 255]);
        assert_eq!(px(&fb, 15, 30), [255, 0, 0], "ring interior must be red");
        assert_eq!(
            px(&fb, 30, 30),
            [255, 255, 255],
            "even-odd hole center must stay white"
        );

        // (b) Quadratic curve fills its curved interior.
        let arch = [
            PathOp::MoveTo(70.0, 40.0),
            PathOp::QuadTo(90.0, 0.0, 110.0, 40.0),
            PathOp::Close,
        ];
        fb.fill_path(&arch, [0, 0, 255, 255]);
        assert_eq!(
            px(&fb, 90, 25),
            [0, 0, 255],
            "quadratic arch interior must be blue"
        );
        assert_eq!(
            px(&fb, 90, 10),
            [255, 255, 255],
            "above quadratic apex must stay white"
        );

        // (c) Open StrokePath with round caps paints beyond endpoints.
        let bar = [PathOp::MoveTo(140.0, 30.0), PathOp::LineTo(170.0, 30.0)];
        fb.stroke_path(&bar, 8.0, [0, 0, 0, 255], true);
        assert_eq!(px(&fb, 155, 30), [0, 0, 0], "stroke center must be black");
        assert!(
            px(&fb, 137, 30)[0] < 32,
            "round cap must extend left of endpoint (140,30)"
        );
        assert!(
            px(&fb, 173, 30)[0] < 32,
            "round cap must extend right of endpoint (170,30)"
        );
        assert_eq!(
            px(&fb, 134, 30),
            [255, 255, 255],
            "beyond round cap radius stays white"
        );
    }

    #[test]
    fn fill_path_grad_rasterizes_linear_and_radial() {
        use crate::vector::{PathGradient, PathOp};
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [255, 255, 255, 255]);
        let px = |fb: &Framebuffer, x: u32, y: u32| -> [u8; 3] {
            let i = ((y * fb.w + x) * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };
        let rect1 = [
            PathOp::MoveTo(10.0, 10.0),
            PathOp::LineTo(110.0, 10.0),
            PathOp::LineTo(110.0, 50.0),
            PathOp::LineTo(10.0, 50.0),
            PathOp::Close,
        ];
        let lin = PathGradient::Linear {
            x0: 10.0,
            y0: 30.0,
            x1: 110.0,
            y1: 30.0,
            stops: vec![(0.0, [255, 0, 0, 255]), (1.0, [0, 0, 255, 255])],
        };
        fb.fill_path_grad(&rect1, &lin);
        let l = px(&fb, 11, 30);
        let m = px(&fb, 60, 30);
        let r = px(&fb, 109, 30);
        assert!(
            l[0] > 240 && l[2] < 15,
            "linear left must be red, got {l:?}"
        );
        assert!(
            m[0] > 110 && m[0] < 145 && m[2] > 110 && m[2] < 145,
            "linear midpoint must be purple, got {m:?}"
        );
        assert!(
            r[2] > 240 && r[0] < 15,
            "linear right must be blue, got {r:?}"
        );

        let rect2 = [
            PathOp::MoveTo(150.0, 10.0),
            PathOp::LineTo(210.0, 10.0),
            PathOp::LineTo(210.0, 70.0),
            PathOp::LineTo(150.0, 70.0),
            PathOp::Close,
        ];
        let rad = PathGradient::Radial {
            cx: 180.0,
            cy: 40.0,
            r: 30.0,
            stops: vec![(0.0, [0, 255, 0, 255]), (1.0, [0, 0, 0, 255])],
        };
        fb.fill_path_grad(&rect2, &rad);
        let c = px(&fb, 180, 40);
        let e = px(&fb, 209, 40);
        assert!(c[1] > 240, "radial center must be bright green, got {c:?}");
        assert!(e[1] < 20, "radial edge must be dark, got {e:?}");
    }

    #[test]
    fn static_image_and_pill_sw_rasterize_and_record() {
        static IMG: [u8; 16] = [
            255, 0, 0, 255, 0, 255, 0, 255, //
            0, 0, 255, 255, 255, 255, 0, 255,
        ];
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [255, 255, 255, 255]);
        fb.start_recording();
        fb.blit_static_rgba(2, 2, &IMG, 10.0, 10.0, 8.0, 8.0);
        fb.pill_sw(40.0, 20.0, 60.0, 30.0, 6.0, 3.0, [204, 0, 102, 255]);
        let cmds = fb.take_commands().expect("recording active");
        assert_eq!(cmds.len(), 1, "pill_sw must not emit DrawCmd::Pill");
        assert!(matches!(cmds[0], DrawCmd::StaticImage { w: 2, h: 2, .. }));
        let px = |fb: &Framebuffer, x: u32, y: u32| -> [u8; 3] {
            let i = ((y * fb.w + x) * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };
        // Nearest-neighbor pixel scaling: crisp boundary between red [10..13] and green [14..17].
        assert_eq!(px(&fb, 10, 10), [255, 0, 0]);
        assert_eq!(px(&fb, 13, 10), [255, 0, 0]);
        assert_eq!(px(&fb, 14, 10), [0, 255, 0]);
        // 3px stroke centered on y=20 spans [18.5, 21.5]: pixel 18 is 50% black/white,
        // pixels 19 & 20 are solid black, pixel 21 is 50% black/pink, pixel 22 is solid pink.
        assert_eq!(px(&fb, 70, 19), [0, 0, 0]);
        assert_eq!(px(&fb, 70, 20), [0, 0, 0]);
        assert_eq!(px(&fb, 70, 21), [102, 0, 51]);
        assert_eq!(px(&fb, 70, 22), [204, 0, 102]);
    }
}
