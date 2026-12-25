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
    /// [`crate::FontSlot`] index: 0 Regular (normal), 1 Bold (bold), 2 BoldSub (bold), 3 Full (normal fallback for Regular).
    pub slot: u8,
    /// ab_glyph glyph id (`GlyphId.0`).
    pub gid: u16,
    /// Source Unicode codepoint for `fillText` replay; `gid` drives outline/cache paths.
    pub ch: u32,
    /// Pen origin (left edge, baseline y) in stage px.
    pub x: f32,
    pub y: f32,
}

impl GlyphCmd {
    /// Whether this glyph's font slot is bold (slots 1 Bold and 2 BoldSub).
    /// Slots 0 (Regular) and 3 (Full, regular fallback for glyphs missing
    /// from the 68-glyph Regular SWF subset) are normal weight.
    pub fn is_bold(self) -> bool {
        matches!(self.slot, 1 | 2)
    }
}

/// One segment in a general multi-subpath vector shape (exact SWF outlines,
/// including quadratic Bézier curves and even-odd holes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathOp {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    Close,
}

/// Gradient fill for a multi-subpath vector shape (stage coordinates).
#[derive(Clone, Debug, PartialEq)]
pub enum PathGradient {
    Linear {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        stops: Vec<(f32, [u8; 4])>,
    },
    Radial {
        cx: f32,
        cy: f32,
        r: f32,
        stops: Vec<(f32, [u8; 4])>,
    },
}

impl PathGradient {
    /// Sample this gradient at stage coordinate `(x, y)` with clamped linear stop interpolation.
    pub fn sample(&self, x: f32, y: f32) -> [u8; 4] {
        let (t, stops) = match self {
            PathGradient::Linear {
                x0,
                y0,
                x1,
                y1,
                stops,
            } => {
                let dx = x1 - x0;
                let dy = y1 - y0;
                let len2 = dx * dx + dy * dy;
                let t = if len2 <= 1e-8 {
                    0.0
                } else {
                    (((x - x0) * dx + (y - y0) * dy) / len2).clamp(0.0, 1.0)
                };
                (t, stops)
            }
            PathGradient::Radial { cx, cy, r, stops } => {
                let t = ((x - cx).hypot(y - cy) / r.max(1e-6)).clamp(0.0, 1.0);
                (t, stops)
            }
        };
        if stops.is_empty() {
            return [0, 0, 0, 0];
        }
        if t <= stops[0].0 {
            return stops[0].1;
        }
        for w in stops.windows(2) {
            let (t0, c0) = w[0];
            let (t1, c1) = w[1];
            if t <= t1 {
                let f = if (t1 - t0).abs() <= 1e-6 {
                    0.0
                } else {
                    (t - t0) / (t1 - t0)
                };
                return [
                    (c0[0] as f32 + (c1[0] as f32 - c0[0] as f32) * f)
                        .round()
                        .clamp(0.0, 255.0) as u8,
                    (c0[1] as f32 + (c1[1] as f32 - c0[1] as f32) * f)
                        .round()
                        .clamp(0.0, 255.0) as u8,
                    (c0[2] as f32 + (c1[2] as f32 - c0[2] as f32) * f)
                        .round()
                        .clamp(0.0, 255.0) as u8,
                    (c0[3] as f32 + (c1[3] as f32 - c0[3] as f32) * f)
                        .round()
                        .clamp(0.0, 255.0) as u8,
                ];
            }
        }
        stops[stops.len() - 1].1
    }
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

    /// Static embedded straight-RGBA pixel-art bitmap drawn with nearest-neighbor
    /// pixel scaling (skill icons, badge shield, combat/options HUD icons).
    StaticImage {
        w: u32,
        h: u32,
        rgba: &'static [u8],
        x: f32,
        y: f32,
        dw: f32,
        dh: f32,
        alpha: f32,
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

    /// Authoritative CPU pixels were written directly to this stage rect
    /// outside the high-level command stream (e.g. a baked-frame border
    /// restoration copy over a sprite's hard edge). The region cannot be
    /// replayed from vector primitives; backends composite the bit-exact CPU
    /// framebuffer over it via localized raster paste. This is metadata only:
    /// the raster write already happened on the CPU side, so the command has
    /// no vector draw form and is skipped by vector replay.
    DirectWriteRect { x: i32, y: i32, w: i32, h: i32 },

    /// Filled and/or stroked closed polygon in stage coordinates.
    FillStrokePoly {
        points: Vec<[f32; 2]>,
        sw: f32,
        stroke: [u8; 4],
        fill: [u8; 4],
    },

    /// Filled and/or stroked ellipse (circle when `rx == ry`) in stage coordinates.
    FillStrokeEllipse {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        sw: f32,
        stroke: [u8; 4],
        fill: [u8; 4],
    },

    /// Multi-subpath even-odd fill (supports holes and quadratic Béziers).
    FillPath { ops: Vec<PathOp>, color: [u8; 4] },

    /// Multi-subpath even-odd fill painted with a linear or radial gradient.
    FillPathGrad {
        ops: Vec<PathOp>,
        grad: PathGradient,
    },

    /// Open or closed path stroke. `round: true` selects Flash-style round caps
    /// and round joins.
    StrokePath {
        ops: Vec<PathOp>,
        width: f32,
        color: [u8; 4],
        round: bool,
    },

    /// A complete text run already laid out into positioned glyph ids. The
    /// raster `fill_run`/`blend` glyph path is the bit-exact fallback and is
    /// not separately recorded.
    GlyphRun {
        size: f32,
        color: [u8; 3],
        alpha: f32,
        /// Optional `[pivot_x, pivot_y, deg]` rotation about pivot (clockwise in stage coords).
        rotation: Option<[f32; 3]>,
        /// True for Flash device-font (DefineEditText) fields, where the CPU
        /// raster path boosts coverage to match the OS text rasterizer.
        device_text: bool,
        /// Coverage gamma used for this run (0.0 when `device_text` is false).
        device_gamma: f32,
        glyphs: Vec<GlyphCmd>,
    },
}

impl DrawCmd {
    /// Stage-space axis-aligned bounds `[x, y, w, h]` (640x300 space) of a
    /// command that is a raster image effect on bitmap art and therefore
    /// cannot be replayed from vector primitives: the baked button-face
    /// ink-preserving recolor, or a non-identity SWF color-matrix image
    /// (`cxform`, including rotated/affine placements).
    ///
    /// Backends composite the authoritative CPU framebuffer over exactly
    /// this region (a localized bit-exact raster paste) instead of dropping
    /// the whole frame to raster. Returns `None` for ordinary vector and
    /// identity-transform image commands, which replay directly. The rect is
    /// unclipped stage geometry; callers clamp it to the surface.
    pub fn raster_effect_rect(&self) -> Option<[f64; 4]> {
        match self {
            DrawCmd::ButtonFace { x, y, w, h, .. } => {
                Some([*x as f64, *y as f64, *w as f64, *h as f64])
            }
            DrawCmd::DirectWriteRect { x, y, w, h } => {
                Some([*x as f64, *y as f64, *w as f64, *h as f64])
            }
            DrawCmd::Image {
                cxform: Some(_),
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
                let (sw, sh) = (*sw as f64, *sh as f64);
                let (rx, ry, ox, oy) = (*rx as f64, *ry as f64, *ox as f64, *oy as f64);
                // Dest-local image rect is (0,0)-(sw,sh); registration
                // (rx,ry) is subtracted before the placement matrix, then the
                // stage origin (ox,oy) added -- matching the web Canvas2D
                // replay transform order and the CPU dest rect math.
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                for (u, v) in [(0.0_f64, 0.0_f64), (sw, 0.0), (0.0, sh), (sw, sh)] {
                    let qx = u - rx;
                    let qy = v - ry;
                    let (lx, ly) = if let Some(a) = affine {
                        // Row-major [a,b,c,d]: x'=a*qx+b*qy, y'=c*qx+d*qy.
                        (
                            a[0] as f64 * qx + a[1] as f64 * qy,
                            a[2] as f64 * qx + a[3] as f64 * qy,
                        )
                    } else if let Some(rot) = rotation_deg {
                        let th = (*rot as f64).to_radians();
                        let (c, s) = (th.cos(), th.sin());
                        // Screen-y-down rotate: [cos -sin; sin cos], CW positive.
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
                Some([
                    min_x,
                    min_y,
                    (max_x - min_x).max(0.0),
                    (max_y - min_y).max(0.0),
                ])
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod raster_effect_rect_tests {
    use super::*;

    fn img(
        cxform: Option<[i32; 7]>,
        rot: Option<f32>,
        aff: Option<[f32; 4]>,
        flip: bool,
        ox: f32,
        oy: f32,
        rx: f32,
        ry: f32,
        sw: f32,
        sh: f32,
    ) -> DrawCmd {
        DrawCmd::Image {
            sx: 0.0,
            sy: 0.0,
            sw,
            sh,
            rx,
            ry,
            ox,
            oy,
            scale_x: 1.0,
            scale_y: 1.0,
            flip,
            alpha: 1.0,
            rotation_deg: rot,
            affine: aff,
            cxform,
        }
    }

    const XF: [i32; 7] = [0, 0, 0, 0, 0, 0, 256];

    #[test]
    fn button_face_uses_recorded_rect() {
        let c = DrawCmd::ButtonFace {
            x: 5,
            y: 7,
            w: 44,
            h: 33,
            color: [255, 0, 0, 255],
        };
        assert_eq!(c.raster_effect_rect(), Some([5.0, 7.0, 44.0, 33.0]));
    }

    #[test]
    fn direct_write_rect_uses_recorded_rect() {
        // Direct CPU pixel writes (baked border restoration) are raster
        // effect regions: the hybrid localized paste must cover exactly the
        // recorded stage rect, and they are never ordinary vector commands.
        let c = DrawCmd::DirectWriteRect {
            x: 212,
            y: 39,
            w: 2,
            h: 232,
        };
        assert_eq!(c.raster_effect_rect(), Some([212.0, 39.0, 2.0, 232.0]));
    }

    #[test]
    fn identity_cxform_none_is_not_an_effect() {
        let c = img(None, None, None, false, 100.0, 20.0, 10.0, 5.0, 40.0, 30.0);
        assert_eq!(c.raster_effect_rect(), None);
    }

    #[test]
    fn axis_aligned_cxform_aabb_matches_cpu_dest_rect() {
        // sw40 sh30 reg(10,5) origin(100,20) scale1 no flip:
        // x 100-10=90 .. 100+(40-10)=130 ; y 20-5=15 .. 20+(30-5)=45.
        let c = img(
            Some(XF),
            None,
            None,
            false,
            100.0,
            20.0,
            10.0,
            5.0,
            40.0,
            30.0,
        );
        let r = c.raster_effect_rect().expect("effect rect");
        assert!((r[0] - 90.0).abs() < 1e-4, "x {:?}", r);
        assert!((r[1] - 15.0).abs() < 1e-4, "y {:?}", r);
        assert!((r[2] - 40.0).abs() < 1e-4, "w {:?}", r);
        assert!((r[3] - 30.0).abs() < 1e-4, "h {:?}", r);
    }

    #[test]
    fn flip_mirrors_aabb_about_origin() {
        // flip kx=-1: x corners 100-(u-10): u0->110, u40->70 => 70..110.
        let c = img(
            Some(XF),
            None,
            None,
            true,
            100.0,
            20.0,
            10.0,
            5.0,
            40.0,
            30.0,
        );
        let r = c.raster_effect_rect().expect("effect rect");
        assert!((r[0] - 70.0).abs() < 1e-4, "x {:?}", r);
        assert!((r[2] - 40.0).abs() < 1e-4, "w {:?}", r);
        assert!((r[1] - 15.0).abs() < 1e-4, "y {:?}", r);
        assert!((r[3] - 30.0).abs() < 1e-4, "h {:?}", r);
    }

    #[test]
    fn rotated_90_aabb() {
        // 40x30 reg(0,0) origin 0, rot90: corners map to
        // (0,0),(0,40),(-30,0),(-30,40) => x -30..0 w30, y 0..40 h40.
        let c = img(
            Some(XF),
            Some(90.0),
            None,
            false,
            0.0,
            0.0,
            0.0,
            0.0,
            40.0,
            30.0,
        );
        let r = c.raster_effect_rect().expect("effect rect");
        assert!((r[0] + 30.0).abs() < 1e-3, "x {:?}", r);
        assert!((r[1] - 0.0).abs() < 1e-3, "y {:?}", r);
        assert!((r[2] - 30.0).abs() < 1e-3, "w {:?}", r);
        assert!((r[3] - 40.0).abs() < 1e-3, "h {:?}", r);
    }

    #[test]
    fn identity_affine_matches_axis_aligned() {
        let c = img(
            Some(XF),
            None,
            Some([1.0, 0.0, 0.0, 1.0]),
            false,
            100.0,
            20.0,
            10.0,
            5.0,
            40.0,
            30.0,
        );
        let r = c.raster_effect_rect().expect("effect rect");
        assert!((r[0] - 90.0).abs() < 1e-4, "x {:?}", r);
        assert!((r[1] - 15.0).abs() < 1e-4, "y {:?}", r);
        assert!((r[2] - 40.0).abs() < 1e-4, "w {:?}", r);
        assert!((r[3] - 30.0).abs() < 1e-4, "h {:?}", r);
    }

    #[test]
    fn ordinary_commands_have_no_effect_rect() {
        assert_eq!(
            DrawCmd::FillRect {
                x: 0,
                y: 0,
                w: 10,
                h: 10,
                color: [0; 4]
            }
            .raster_effect_rect(),
            None
        );
        assert_eq!(DrawCmd::Background { frame: 3 }.raster_effect_rect(), None);
    }

    #[test]
    fn glyph_cmd_is_bold_matches_font_slots() {
        let g = |slot: u8| GlyphCmd {
            slot,
            gid: 0,
            ch: 'G' as u32,
            x: 0.0,
            y: 0.0,
        };
        assert!(!g(0).is_bold(), "slot 0 (Regular) is normal");
        assert!(g(1).is_bold(), "slot 1 (Bold) is bold");
        assert!(g(2).is_bold(), "slot 2 (BoldSub) is bold");
        assert!(!g(3).is_bold(), "slot 3 (Full fallback) is normal");
    }
}
