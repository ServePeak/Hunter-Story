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
