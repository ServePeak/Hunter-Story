//! Platform-neutral vector command stream (2.0.0).
//!
//! The CPU renderer draws into a bit-exact 640x300 RGBA `Framebuffer` for the
//! native/wgpu and parity path. When an optional `Recorder` is enabled, the
//! same high-level draw methods additionally push [`DrawCmd`]s in stage
//! coordinates for resolution-independent replay (web Canvas2D now; a native
//! vector raster later).
//!
//! Scope (owner decision, 2026-12-19): code-drawn panels, borders, bars,
//! rounded/square rects and all text vectorize. Bitmap art stays raster —
//! sprites, skill icons, backgrounds/tiles and baked/color-transformed
//! bitmaps are image draws, not vectorized geometry.

/// One positioned glyph in stage coordinates. ab_glyph has already done
/// font selection, kerning, shaping and pen placement; backends only replay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphCmd {
    /// [`crate::FontSlot`] index: 0 Regular, 1 Bold, 2 BoldSub, 3 Full.
    pub slot: u8,
    /// ab_glyph glyph id (`GlyphId.0`).
    pub gid: u16,
    /// Source Unicode codepoint for `fillText` replay; `gid` drives outline/cache paths.
    pub ch: u32,
    /// Pen origin (left edge, baseline y) in stage px.
    pub x: f32,
    pub y: f32,
}

/// A high-level, vectorizable draw command. All geometry/colors are in the
/// fixed 640x300 stage space; each presentation backend applies its own
/// device-pixel/zoom transform, so the stream is resolution independent.
#[derive(Clone, Debug, PartialEq)]
pub enum DrawCmd {
    /// Full-frame timeline background: decoded SWF frame `frame` copied as a
    /// raster image (backgrounds stay bitmap art).
    Background { frame: usize },

    /// A bitmap (atlas region) blit: sprites, skill icons, tiles, baked faces
    /// and timeline backgrounds stay raster art by owner decision. Backends
    /// replay this as an image draw (`drawImage` plus transform/alpha/optional
    /// color matrix), never as vector geometry.
    ///
    /// Raw SWF placement in stage px: atlas sub-rect `[sx,sy,sw,sh]` with
    /// registration point `[rx,ry]` is placed with that registration at stage
    /// origin `(ox,oy)`. Axis-aligned draws set `[scale_x,scale_y]`, `flip`,
    /// `alpha`; rotated draws set `rotation_deg` (clockwise, about the
    /// registration point); general SWF affine placements set
    /// `affine = [a,b,c,d]` (row-major: `x' = a*x + b*y`, `y' = c*x + d*y`,
    /// then `+(ox,oy)`), which supersedes scale/flip/rotation. `cxform` is
    /// `[mult_r,mult_g,mult_b, add_r,add_g,add_b, amult]` with multiplicative
    /// channels out of 256 and additive channels; `None` is identity.
    Image {
        sx: f32,
        sy: f32,
        sw: f32,
        sh: f32,
        rx: f32,
        ry: f32,
        ox: f32,
        oy: f32,
        scale_x: f32,
        scale_y: f32,
        flip: bool,
        alpha: f32,
        rotation_deg: Option<f32>,
        affine: Option<[f32; 4]>,
        cxform: Option<[i32; 7]>,
    },

    /// Axis-aligned solid rect, integer stage px.
    FillRect {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: [u8; 4],
    },

    /// Fractional-origin solid rect with analytic per-pixel coverage (SWF
    /// shape fill); vector backends just fill the fractional rect with AA.
    FillRectCov {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: [u8; 4],
    },

    /// Anti-aliased rounded-rectangle fill.
    FillRRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        color: [u8; 4],
    },

    /// Square path rect: fill the path, then paint the centered stroke band
    /// over it (exact SWF paint order).
    StrokeFillRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        sw: f32,
        stroke: [u8; 4],
        fill: [u8; 4],
    },

    /// Stroke band only (path rect, centered width `sw`).
    StrokeRectCov {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        sw: f32,
        color: [u8; 4],
    },

    /// 1px black outline + filled rounded-rect pill.
    Pill {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        fill: [u8; 4],
    },

    /// Recolor a baked bitmap button face's interior with `color`, preserving
    /// the dark baked ink (outline + label). A raster effect on bitmap art.
    ButtonFace {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: [u8; 4],
    },

    /// A complete text run already laid out into positioned glyph ids. The
    /// raster `fill_run`/`blend` glyph path is the bit-exact fallback and is
    /// not separately recorded.
    GlyphRun {
        size: f32,
        color: [u8; 3],
        alpha: f32,
        glyphs: Vec<GlyphCmd>,
    },
}
