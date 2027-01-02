//! Shared CPU renderer: `Sim` -> 640x300 RGBA framebuffer + clickable zones.
//!
//! Every shell (wgpu desktop/mobile, canvas2d web) blits this framebuffer;
//! all layout, text and game-specific drawing lives here, once.
#![allow(clippy::neg_cmp_op_on_partial_ord)] // deliberate NaN guards (cont357 parity)
#![allow(clippy::too_many_arguments)] // blit/painter signatures are the API (cont913)
#![allow(clippy::possible_missing_else)] // independent-if painter chains: order matters (cont913)
#![allow(clippy::chunks_exact_to_as_chunks)] // deliberate: exact-length slices here (cont913)
#![allow(clippy::collapsible_if)] // nested badge gates are not collapsible (cont913)

use ab_glyph::{Font, FontArc, FontVec, PxScale, ScaleFont};
#[cfg(test)]
use hs_assets::Rect;
use hs_assets::{AssetPack, FRAME_H, FRAME_W};
use hs_core::{apply_commas, Phase, Sim, BADGES, MISSIONS, WEAPONS};

mod framebuffer;
mod swf_vectors;
mod vector;
mod vector_diff;
#[cfg(feature = "native-vector")]
mod vector_native;
pub use framebuffer::Framebuffer;
pub use vector::{apply_image_cxform, DrawCmd, GlyphCmd, PathGradient, PathOp};
pub use vector_diff::{cmd_bounds, diff_dirty, opaque_backdrop};
#[cfg(feature = "native-vector")]
pub use vector_native::NativeVectorReplayer;

/// Framebuffer width in pixels (stage width).
pub const W: u32 = FRAME_W;
/// Framebuffer height in pixels (stage height).
pub const H: u32 = FRAME_H;

/// Every clickable UI intent, produced by hit-testing zones and
/// consumed by apply_action (single implementation for all shells).
#[derive(Clone, Debug, PartialEq)]
pub enum UiAction {
    OpenPanel(Panel),
    StartMission(&'static str),
    StartAscendance,
    AscendNagNext,
    AscendNagPrev,
    AscendNagYes,
    AscendNagNo,
    AscendAlloc(usize),
    AscendResetBp,
    AscendCancel,
    AscendConfirm,
    BuyBow(usize),
    BuySpReset,
    BuyFortune,
    BuyScoreType,
    SpendSkill(usize, bool),
    ToggleDmgGfx,
    SetSkillTab(usize),
    SetSkillPage(bool),
    SetScoreDisp(i32),
    ToggleOops,
    QuitToResults,
    Page(Panel, i32),
    Noop,
    UnlockZakum,
    BuyTotalStats,
    DeleteSave,
    // Save transfer (shell-executed; render only routes intent + feedback).
    ExportCode,
    ExportFile,
    ImportCode,
    ImportFile,
    CloudUpload,
    CloudDownload,
    // Import compare dialog (before/after popup): the player must pick.
    KeepCurrentSave,
    UseIncomingSave,
    // Three-slot picker: slot-card choice, cancel, and open the switch picker.
    PickSlot(u8),
    CancelSlotPicker,
    SwitchSlot,
    SecretBadges,
    Credits,
    KeyPickDigit(i32),
    KeyAssign(i32),
    CycleQuality,
    CycleResScale,
    IntroNext,
    IntroPrev,
}

/// Top-level menu panel shown in the hub (menu/shop/skills/...).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Panel {
    Intro,
    Menu,
    Missions,
    Shop,
    Skills,
    Badges,
    Options,
    Curiosity,
    AscendNag,
    AscendAlloc,
    TotalStats,
    SecretBadges,
    DeleteConfirm,
    Credits,
    Transfer,
    MoreOptions,
    Compare,
    SlotPicker,
}

// SWF truth (hunter.xml): 1375@(18,-46) rel frame2; 1224@(217.1,-8) rel 1375
// => 1224 abs origin (235.1,-54). Rows (mlister): _y=45*i+11, i=1..5, minfo_mc
// template at rel1224 (220.5,0) => row origin (455.6, 45*i-43).
// 1197 children rel row: grade (-10.7,-0.35) scale .463/.455, score (36,4),
// battle btn 1194 (-43,2.35) 30x28, name (-243.9,8.25).
// Buttons rel1224: prev 1201 (85.4,285.35) 35x29, next 1202 flipped (295.3,285.4),
// shop 1207 (-14.45,284.4) 90x33, options 1210 (-14.45,318.55) 90x33,
// badges 1214 (304.3,318.6), scoredisp 1223 (122.3,321) sprite.
// Intro: 1181@(38.1,8) frame1; arrow 1178 place (586.9,237.3) scaleX-1 rel1181
// => abs x 38.1+586.9-35=590..625, y 245.3..274.3 (35x29). Click -> hub.
// Shop frame5: 1496@(196.5,-39.35); bow rows 38*i+36 rel (294.5,0) template;
// buy 1460 (101,0) rel1467 30x28. Curiosity btn 1488 rel1496 (328.8,287.4)
// => abs (525.3,248.1) -> frame8. Prev/next 1468/1469 rel1496 (98.4,287.35)/
// (308.3,287.4 flipped) 35x29; back 1482 (-6.4,287.4) 90x33.
// Frame8: spreset 1544 (490.6,58.15): name (-229.9,9.85), cost (-37.05,2),
// buy 1541 (101,0) 30x28; fortune 1553 (491,109.55) same; ascend 1568
// (491.1,199.6) same; shop btn 1558 (425.4,248) 90x33; mission 1557 (533,248).

/// Clickable rectangle with its action and debug label.
/// Built fresh each render; hit_test picks the topmost match.
#[derive(Clone, Debug)]
pub struct Zone {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub action: UiAction,
    pub label: std::borrow::Cow<'static, str>,
}

impl Zone {
    /// Whether point (x,y) is inside this zone.
    pub fn hit(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// Action of the topmost zone containing (x,y), if any.
/// Letterbox fit of the 640x300 stage into a (cw, ch) viewport:
/// returns (scale, offset_x, offset_y) centering the stage.
/// Shared by both shells (cont922): native caches the result per
/// resize, web recomputes per pointer event from its rect cache.
pub fn letterbox_fit(cw: f64, ch: f64) -> (f64, f64, f64) {
    let scale = (cw / W as f64).min(ch / H as f64);
    (
        (scale),
        (cw - W as f64 * scale) / 2.0,
        (ch - H as f64 * scale) / 2.0,
    )
}
/// CSS display size (w,h) for a resolution mode inside a (cw,ch)
/// content box: fixed modes display at exactly factor*stage (clamped
/// to the box, aspect preserved); Dynamic (factor 0) fits the box.
/// Web only (backing store always stays stage-sized; the browser
/// scales the blit). Desktop windows use exact logical sizes instead.
pub fn css_fit_size(cw: f64, ch: f64, factor: u32) -> (f64, f64) {
    if factor > 0 {
        let dw = W as f64 * factor as f64;
        let dh = H as f64 * factor as f64;
        let k = (cw.max(1.0) / dw).min(ch.max(1.0) / dh).min(1.0);
        (dw * k, dh * k)
    } else {
        let (scale, _, _) = letterbox_fit(cw, ch);
        (W as f64 * scale, H as f64 * scale)
    }
}
/// Map viewport point (px, py) to stage coordinates given a
/// letterbox fit and an extra top-left offset (CSS borders on web;
/// zero on native windows).
pub fn letterbox_to_game(
    px: f64,
    py: f64,
    scale: f64,
    ox: f64,
    oy: f64,
    extra_x: f64,
    extra_y: f64,
) -> (f64, f64) {
    ((px - extra_x - ox) / scale, (py - extra_y - oy) / scale)
}

/// Action of the topmost zone containing (x, y), if any.
/// Zones are tested newest-first so later-drawn (higher-priority)
/// controls win overlaps (SWF place-depth order).
pub fn hit_test(zones: &[Zone], x: f32, y: f32) -> Option<UiAction> {
    for z in zones.iter().rev() {
        if z.hit(x, y) {
            return Some(z.action.clone());
        }
    }
    None
}

// Position-relative glyph coverage cache key: (font slot, gid, pscale.x
// bits, device-gamma bits, caret fractional-x bits, baseline fractional-y
// bits). ab_glyph rasterizes the outline at canonical fractional coordinates
// and integer-pixel placement is a pure translation (bit-identical), so the
// entry stores coverage relative to the glyph's integer trunc origin.
type GlyphKey = (u8, u16, u32, u32, u32, u32);
type GlyphEntry = Vec<(i16, i16, f32)>;

/// Mutable per-frame interaction state inside `Renderer` (digit wheel offsets,
/// press/hover latches, last panel, device-text mode). Snapshotting it lets the
/// shell run a pixel-skipping record-only pass and, when a raster-effect
/// command appears, restore and re-render the same frame with rasterization
/// without the first pass perturbing the second.
#[derive(Clone, Copy)]
pub struct RenderState {
    digit_dy: [i32; 6],
    digit_press: i32,
    digit_prev_down: bool,
    digit_prev_hover: i32,
    asc_cost_one: bool,
    asc_prev_down: bool,
    asc_prev_hover: bool,
    last_panel: Panel,
    device_text: bool,
    device_gamma: f32,
}

/// CPU renderer: Sim + AssetPack -> Framebuffer + zones.
/// Owns font programs and the glyph raster cache; stateless per frame
/// apart from that cache.
#[derive(Clone)]
pub struct Renderer {
    font: FontArc,
    font_bold: FontArc,
    font_bold_sub: FontArc,
    font_full: FontArc,
    // ab_glyph scales by height_unscaled (ascent-descent), not units_per_em:
    // subset factor 962/1024, system fonts 2288/2048. Multiply requested em
    // size by height/upem so advances+outlines land at true fontHeight px
    // (cont641 #2 root cause: 6-11% systematic metric error on every string).
    fscale: f32,
    fscale_bold: f32,
    fscale_bold_sub: f32,
    fscale_full: f32,
    pub mouse: (f32, f32),
    pub mouse_down: bool,
    // btn1501 key_mc vertical offsets (press +16 / dragOut -16 / release -16; drift quirk preserved)
    digit_dy: [std::cell::Cell<i32>; 6],
    digit_press: std::cell::Cell<i32>,
    digit_prev_down: std::cell::Cell<bool>,
    digit_prev_hover: std::cell::Cell<i32>,
    // btn1565 cost_txt: press sets "1", dragOut/releaseOutside restores "99,999,999"
    asc_cost_one: std::cell::Cell<bool>,
    asc_prev_down: std::cell::Cell<bool>,
    asc_prev_hover: std::cell::Cell<bool>,
    last_panel: std::cell::Cell<Panel>,
    // cont686 H2: exact-phase glyph coverage cache keyed by fractional pen
    // position only. Integer origin is applied at replay time (translation is
    // bit-identical), so repeated glyphs across positions share one entry.
    // Value = (relative px, relative py, cov).
    glyph_cache: std::cell::RefCell<std::collections::HashMap<GlyphKey, GlyphEntry>>,
    // cont686 Phase 3: reusable measurement/drawing scratch. The layout is
    // detached before drawing so this borrow never overlaps framebuffer writes
    // or glyph-cache borrows.
    layout_scratch: std::cell::RefCell<Vec<PlacedGlyph>>,
    /// True while drawing Flash device-font (DefineEditText) fields.
    device_text: std::cell::Cell<bool>,
    /// Coverage gamma while `device_text` is active (default 0.7; callers may
    /// temporarily override it for measured small-size fields, e.g. mana).
    device_gamma: std::cell::Cell<f32>,
    // cont808 NEW-100a: reusable glyph-miss coverage scratch (was Vec::new
    // per miss; paired primitive A/B 4.28x). Contents moved into cache.
    glyph_pix_scratch: std::cell::RefCell<Vec<(i16, i16, f32)>>,
    // cont789 LOOP2b: per-font [u16;128] ASCII GlyphId tables built once in
    // new(); same gid values as cmap lookups (pure function of font).
    ascii_gid: [[u16; 128]; 4],
}

const WHITE: [u8; 4] = [255, 255, 255, 255];
const BLACK: [u8; 3] = [0, 0, 0];

#[derive(Clone, Copy, PartialEq, Eq)]
enum FontSlot {
    Regular = 0,
    Bold = 1,
    BoldSub = 2,
    Full = 3,
}

impl FontSlot {
    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy)]
struct PlacedGlyph {
    slot: FontSlot,
    gid: ab_glyph::GlyphId,
    ch: char,
    caret_x: f32,
    baseline_y: f32,
}

struct ScaledFonts<'a> {
    regular: Option<ab_glyph::PxScaleFont<&'a FontArc>>,
    bold: Option<ab_glyph::PxScaleFont<&'a FontArc>>,
    bold_sub: Option<ab_glyph::PxScaleFont<&'a FontArc>>,
    full: Option<ab_glyph::PxScaleFont<&'a FontArc>>,
}

/// Coverage gamma applied to Flash device-font (DefineEditText) fields by
/// default. Smaller glyphs can override this via `Renderer::device_gamma`.
const DEFAULT_DEVICE_GAMMA: f32 = 0.7;

/// Small stack-formatted string for short per-frame labels (page numbers,
/// requirement hints) so hot render paths avoid heap `format!` churn.
struct StackStr {
    buf: [u8; 96],
    len: usize,
}

impl StackStr {
    fn new(args: std::fmt::Arguments<'_>) -> Self {
        use std::fmt::Write as _;
        let mut s = Self {
            buf: [0u8; 96],
            len: 0,
        };
        let _ = s.write_fmt(args);
        s
    }
    fn clear(&mut self) {
        self.len = 0;
    }
    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl std::fmt::Write for StackStr {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let bytes = s.as_bytes();
        if self.len + bytes.len() > self.buf.len() {
            return Err(std::fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

// cont686 Phase 3: TextLayout scaffolding removed; layout_line returns
// (placements, width) directly and ScaledFonts is constructed per call.

impl Renderer {
    /// Cached rasterized glyphs (diagnostics/RAM accounting; round-4).
    pub fn glyph_cache_len(&self) -> usize {
        self.glyph_cache.borrow().len()
    }

    /// Build a renderer from a pack's (pre-parsed where possible) fonts.
    pub fn new(pack: &AssetPack) -> Self {
        // cont686 H16: prefer pre-parsed FontArcs from AssetPack (Arc clone, no
        // TTF byte clone/reparse); fall back to Vec parsing for manual packs.
        let font: FontArc = pack.font_arc().unwrap_or_else(|| {
            FontVec::try_from_vec(pack.font.clone())
                .expect("arial.ttf parse")
                .into()
        });
        let font_bold: FontArc = pack.font_bold_arc().unwrap_or_else(|| {
            FontVec::try_from_vec(pack.font_bold.clone())
                .unwrap_or_else(|_| {
                    FontVec::try_from_vec(pack.font.clone()).expect("arial.ttf parse")
                })
                .into()
        });
        // Full system Arial: per-glyph fallback for glyphs missing from the 1191
        // subset cmap (Flash substitutes device fonts likewise). Falls back to
        // the subset itself when unavailable.
        let font_bold_sub: FontArc = pack.font_bold_sub_arc().unwrap_or_else(|| {
            if pack.font_bold_sub.is_empty() {
                FontVec::try_from_vec(pack.font_bold.clone()).ok()
            } else {
                FontVec::try_from_vec(pack.font_bold_sub.clone()).ok()
            }
            .unwrap_or_else(|| FontVec::try_from_vec(pack.font.clone()).expect("arial.ttf parse"))
            .into()
        });
        let font_full: FontArc = pack.font_full_arc().unwrap_or_else(|| {
            if pack.font_full.is_empty() {
                FontVec::try_from_vec(pack.font.clone())
                    .expect("arial.ttf parse")
                    .into()
            } else {
                FontVec::try_from_vec(pack.font_full.clone())
                    .unwrap_or_else(|_| {
                        FontVec::try_from_vec(pack.font.clone()).expect("arial.ttf parse")
                    })
                    .into()
            }
        });
        fn scale_of(f: &FontArc) -> f32 {
            use ab_glyph::Font as _;
            match f.units_per_em() {
                Some(u) if u > 0.0 => f.height_unscaled() / u,
                _ => 1.0,
            }
        }
        let (fscale, fscale_bold, fscale_bold_sub, fscale_full) = (
            scale_of(&font),
            scale_of(&font_bold),
            scale_of(&font_bold_sub),
            scale_of(&font_full),
        );
        // cont789 LOOP2b: ASCII gid tables per slot font (cmap once at boot).
        let ascii_gid: [[u16; 128]; 4] = {
            let mut t = [[0u16; 128]; 4];
            for (i, f) in [&font, &font_bold, &font_bold_sub, &font_full]
                .iter()
                .enumerate()
            {
                for c in 0..128u8 {
                    t[i][c as usize] = f.glyph_id(c as char).0;
                }
            }
            t
        };
        Self {
            font,
            font_bold,
            font_bold_sub,
            font_full,
            fscale,
            fscale_bold,
            fscale_bold_sub,
            fscale_full,
            mouse: (-100.0, -100.0),
            mouse_down: false,
            digit_dy: [const { std::cell::Cell::new(0) }; 6],
            digit_press: std::cell::Cell::new(0),
            digit_prev_down: std::cell::Cell::new(false),
            digit_prev_hover: std::cell::Cell::new(0),
            asc_cost_one: std::cell::Cell::new(false),
            asc_prev_down: std::cell::Cell::new(false),
            asc_prev_hover: std::cell::Cell::new(false),
            last_panel: std::cell::Cell::new(Panel::Intro),
            glyph_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
            layout_scratch: std::cell::RefCell::new(Vec::new()),
            device_text: std::cell::Cell::new(false),
            device_gamma: std::cell::Cell::new(DEFAULT_DEVICE_GAMMA),
            glyph_pix_scratch: std::cell::RefCell::new(Vec::new()),
            ascii_gid,
        }
    }

    /// Snapshot per-frame interaction state for a potential replay pass.
    pub fn snapshot_state(&self) -> RenderState {
        RenderState {
            digit_dy: [
                self.digit_dy[0].get(),
                self.digit_dy[1].get(),
                self.digit_dy[2].get(),
                self.digit_dy[3].get(),
                self.digit_dy[4].get(),
                self.digit_dy[5].get(),
            ],
            digit_press: self.digit_press.get(),
            digit_prev_down: self.digit_prev_down.get(),
            digit_prev_hover: self.digit_prev_hover.get(),
            asc_cost_one: self.asc_cost_one.get(),
            asc_prev_down: self.asc_prev_down.get(),
            asc_prev_hover: self.asc_prev_hover.get(),
            last_panel: self.last_panel.get(),
            device_text: self.device_text.get(),
            device_gamma: self.device_gamma.get(),
        }
    }
    /// Restore state captured by `snapshot_state`.
    pub fn restore_state(&self, s: RenderState) {
        for (cell, v) in self.digit_dy.iter().zip(s.digit_dy) {
            cell.set(v);
        }
        self.digit_press.set(s.digit_press);
        self.digit_prev_down.set(s.digit_prev_down);
        self.digit_prev_hover.set(s.digit_prev_hover);
        self.asc_cost_one.set(s.asc_cost_one);
        self.asc_prev_down.set(s.asc_prev_down);
        self.asc_prev_hover.set(s.asc_prev_hover);
        self.last_panel.set(s.last_panel);
        self.device_text.set(s.device_text);
        self.device_gamma.set(s.device_gamma);
    }

    fn font_for_slot(&self, slot: FontSlot) -> &FontArc {
        match slot {
            FontSlot::Regular => &self.font,
            FontSlot::Bold => &self.font_bold,
            FontSlot::BoldSub => &self.font_bold_sub,
            FontSlot::Full => &self.font_full,
        }
    }

    /// cont789 LOOP2b: ASCII chars hit the prebuilt table; others cmap.
    fn gid_of(&self, slot: FontSlot, ch: char) -> ab_glyph::GlyphId {
        if (ch as u32) < 128 {
            ab_glyph::GlyphId(self.ascii_gid[slot.index()][ch as usize])
        } else {
            self.font_for_slot(slot).glyph_id(ch)
        }
    }

    fn slot_for_font(&self, font: &FontArc) -> FontSlot {
        if std::ptr::eq(font, &self.font) {
            FontSlot::Regular
        } else if std::ptr::eq(font, &self.font_bold) {
            FontSlot::Bold
        } else if std::ptr::eq(font, &self.font_bold_sub) {
            FontSlot::BoldSub
        } else {
            FontSlot::Full
        }
    }

    fn px_for_slot(&self, slot: FontSlot, size: f32) -> PxScale {
        let f = match slot {
            FontSlot::Regular => self.fscale,
            FontSlot::Bold => self.fscale_bold,
            FontSlot::BoldSub => self.fscale_bold_sub,
            FontSlot::Full => self.fscale_full,
        };
        PxScale::from(size * f)
    }

    fn px_for(&self, font: &FontArc, size: f32) -> PxScale {
        self.px_for_slot(self.slot_for_font(font), size)
    }

    fn scaled_for<'a>(
        &'a self,
        fonts: &mut ScaledFonts<'a>,
        slot: FontSlot,
        size: f32,
    ) -> ab_glyph::PxScaleFont<&'a FontArc> {
        // The caller owns a mutable cache; return its copy after inserting.
        // FontVec's ScaledFont is Copy for the reference-backed ab_glyph type
        // used here through the concrete accessor below.
        match slot {
            FontSlot::Regular => fonts.regular.unwrap_or_else(|| {
                let scaled = self.font.as_scaled(self.px_for_slot(slot, size));
                fonts.regular = Some(scaled);
                scaled
            }),
            FontSlot::Bold => fonts.bold.unwrap_or_else(|| {
                let scaled = self.font_bold.as_scaled(self.px_for_slot(slot, size));
                fonts.bold = Some(scaled);
                scaled
            }),
            FontSlot::BoldSub => fonts.bold_sub.unwrap_or_else(|| {
                let scaled = self.font_bold_sub.as_scaled(self.px_for_slot(slot, size));
                fonts.bold_sub = Some(scaled);
                scaled
            }),
            FontSlot::Full => fonts.full.unwrap_or_else(|| {
                let scaled = self.font_full.as_scaled(self.px_for_slot(slot, size));
                fonts.full = Some(scaled);
                scaled
            }),
        }
    }

    /// Measure and place one line in a reusable scratch buffer.
    ///
    /// This intentionally mirrors the former text_width + draw_text_font
    /// arithmetic operation-for-operation: regular text may fall back to the
    /// full font per glyph, while bold text uses FontSlot::Bold uniformly.
    /// Returning the width and placements together removes the second
    /// cmap/kern/advance pass from draw_field*.
    fn layout_width_only(&self, slot: FontSlot, size: f32, s: &str) -> f32 {
        // Cont686 parity note: alignment width historically came from
        // text_width/text_width_bold, whose kern pairs use DEVICE gids (for
        // bold: font_bold gid even when the 1205 subset supplies the outline).
        // The drawing caret historically kerned against the outline gid. Keep
        // width measurement on the device-gid arithmetic for bit parity;
        // layout_line below retains the outline-gid caret arithmetic.
        let mut fonts = ScaledFonts {
            regular: None,
            bold: None,
            bold_sub: None,
            full: None,
        };
        let mut width = 0.0f32;
        let mut prev: Option<(ab_glyph::GlyphId, FontSlot)> = None;
        for ch in s.chars() {
            if ch == '\n' {
                prev = None;
                width = 0.0;
                continue;
            }
            let mut active_slot = slot;
            let mut gid = self.gid_of(slot, ch);
            if slot == FontSlot::Regular {
                let fgid = self.gid_of(FontSlot::Full, ch);
                if fgid.0 != 0 {
                    active_slot = FontSlot::Full;
                    gid = fgid;
                }
            }
            let active_scaled = self.scaled_for(&mut fonts, active_slot, size);
            if let Some((pgid, pslot)) = prev {
                if pslot == active_slot {
                    width += active_scaled.kern(pgid, gid);
                }
            }
            // Regular fallback advances with eff gid; bold width advances with
            // the Bold device gid (never the subset outline gid).
            let advance_gid = gid;
            width += active_scaled.h_advance(advance_gid);
            prev = Some((advance_gid, active_slot));
        }
        width
    }

    /// Flash hands DefineEditText (device font) fields to the OS rasterizer,
    /// which renders ~12-22% more ink than plain unhinted coverage.
    #[inline]
    fn boost(&self, cov: f32) -> f32 {
        if !self.device_text.get() || cov <= 0.0 || cov >= 1.0 {
            return cov;
        }
        cov.powf(self.device_gamma.get())
    }

    fn layout_line(
        &self,
        slot: FontSlot,
        size: f32,
        start_x: f32,
        mut baseline_y: f32,
        s: &str,
    ) -> (Vec<PlacedGlyph>, f32) {
        let mut fonts = ScaledFonts {
            regular: None,
            bold: None,
            bold_sub: None,
            full: None,
        };
        let mut caret_x = start_x;
        let mut width = 0.0f32;
        let mut prev: Option<(ab_glyph::GlyphId, FontSlot, FontSlot)> = None;
        // (advance gid, advance-font slot, outline slot/gid are resolved below)
        let mut glyphs = std::mem::take(&mut *self.layout_scratch.borrow_mut());
        glyphs.clear();

        for ch in s.chars() {
            if ch == '\n' {
                // Direct draw_text callers may pass embedded newlines: match the
                // former draw_text_font behavior exactly (reset caret, advance
                // baseline by float line pitch, clear kern pair).
                baseline_y += size * 1.25;
                caret_x = start_x;
                width = 0.0;
                prev = None;
                continue;
            }

            let mut active_slot = slot;
            let mut gid = self.gid_of(slot, ch);
            let mut outline_slot = slot;
            let mut outline_gid = gid;

            // Keep all bold glyphs on FontSlot::Bold (arial_bold.ttf, upem 2048)
            // and all regular glyphs on FontSlot::Full (arial_full.ttf, upem 2048):
            // mixing either with the 1024-upem SWF subsets (1205/1191, missing
            // J/Z/9/G/etc.) produced mismatched glyph heights (~19% smaller J/Z/9).
            if slot == FontSlot::Regular {
                let fgid = self.gid_of(FontSlot::Full, ch);
                if fgid.0 != 0 {
                    active_slot = FontSlot::Full;
                    gid = fgid;
                    outline_slot = FontSlot::Full;
                    outline_gid = fgid;
                }
            }

            let active_scaled = self.scaled_for(&mut fonts, active_slot, size);
            if let Some((pgid, pslot, _)) = prev {
                if pslot == active_slot {
                    let kern = active_scaled.kern(pgid, outline_gid);
                    caret_x += kern;
                    width += kern;
                }
            }

            // Regular fallback advances and outlines both use Full. Bold uses
            // FontSlot::Bold uniformly for advances, outlines, and kerning.
            // cont789 LOOP2b: gid IS the Bold device gid on the Bold path
            // (only outline_gid diverges to BoldSub) - reuse, skip 2nd cmap.
            let advance_gid = gid;
            let advance = active_scaled.h_advance(advance_gid);
            glyphs.push(PlacedGlyph {
                slot: outline_slot,
                gid: outline_gid,
                ch,
                caret_x,
                baseline_y,
            });
            prev = Some((advance_gid, active_slot, outline_slot));
            caret_x += advance;
            width += advance;
            let _ = fonts; // scaled views deliberately live only for this layout
        }
        (glyphs, width)
    }

    fn draw_placed_glyphs(
        &self,
        fb: &mut Framebuffer,
        size: f32,
        color: [u8; 3],
        alpha: f32,
        glyphs: &[PlacedGlyph],
    ) {
        if fb.recording() {
            let mut mapped = fb.take_glyph_buf();
            mapped.extend(glyphs.iter().map(|p| GlyphCmd {
                slot: p.slot.index() as u8,
                gid: p.gid.0,
                ch: p.ch as u32,
                x: p.caret_x,
                y: p.baseline_y,
            }));
            fb.emit(DrawCmd::GlyphRun {
                size,
                color,
                alpha,
                rotation: None,
                device_text: self.device_text.get(),
                device_gamma: if self.device_text.get() {
                    self.device_gamma.get()
                } else {
                    0.0
                },
                glyphs: mapped,
            });
            if fb.recording_only() {
                return;
            }
        }
        let mut fonts = ScaledFonts {
            regular: None,
            bold: None,
            bold_sub: None,
            full: None,
        };
        for placed in glyphs {
            let ogid = placed.gid;
            let oscaled = self.scaled_for(&mut fonts, placed.slot, size);
            let pscale = self.px_for_slot(placed.slot, size);
            let gamma_bits = if self.device_text.get() {
                self.device_gamma.get().to_bits()
            } else {
                0
            };
            // Fractional pen phase is the only position component that
            // affects ab_glyph coverage; the integer trunc origin is a pure
            // pixel translation applied on replay.
            let ix = placed.caret_x.trunc() as i32;
            let iy = placed.baseline_y.trunc() as i32;
            let fx = placed.caret_x.fract();
            let fy = placed.baseline_y.fract();
            let key = (
                placed.slot.index() as u8,
                ogid.0,
                pscale.x.to_bits(),
                gamma_bits,
                fx.to_bits(),
                fy.to_bits(),
            );
            // Replay in-place under the cache borrow: fb.blend never touches
            // the glyph cache, so holding the shared borrow is safe and avoids
            // cloning the coverage vector on every hit.
            let hit = {
                let cache = self.glyph_cache.borrow();
                cache.get(&key).map(|pix| {
                    // cont952 B8: full-coverage runs (cov*alpha>=1.0,
                    // consecutive rounded x on one row) fill directly -
                    // blend's opaque path writes the same [r,g,b,255].
                    // Tiny non-zero coverage still writes alpha 255 through
                    // blend, so cache hits must blend it too (skip only the
                    // a<=0 early return).
                    let ink = [color[0], color[1], color[2], 255u8];
                    let (mut run_y, mut run_x0, mut run_x1) = (i32::MIN, 0i32, 0i32);
                    for (gx, gy, cov) in pix.iter() {
                        let px = ix + *gx as i32;
                        let py = iy + *gy as i32;
                        let a = *cov * alpha;
                        if a >= 1.0 && py == run_y && px == run_x1 {
                            run_x1 = px + 1;
                            continue;
                        }
                        if run_x1 > run_x0 {
                            fb.fill_run(run_x0, run_x1, run_y, ink);
                            run_y = i32::MIN;
                            run_x0 = 0;
                            run_x1 = 0;
                        }
                        if a <= 0.0 {
                            continue;
                        }
                        if a >= 1.0 {
                            run_y = py;
                            run_x0 = px;
                            run_x1 = px + 1;
                            continue;
                        }
                        fb.blend(px, py, color[0], color[1], color[2], a);
                    }
                    if run_x1 > run_x0 {
                        fb.fill_run(run_x0, run_x1, run_y, ink);
                    }
                })
            };
            if hit.is_some() {
                continue;
            }
            let glyph = ogid.with_scale_and_position(pscale, ab_glyph::point(fx, fy));
            if let Some(outlined) = oscaled.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                // cont808 NEW-100a: draw into scratch, then move it into the
                // cache entry (std::mem::take leaves an empty Vec behind).
                let mut pix = std::mem::take(&mut *self.glyph_pix_scratch.borrow_mut());
                pix.clear();
                outlined.draw(|gx, gy, cov| {
                    let px = (bounds.min.x + gx as f32).round() as i32;
                    let py = (bounds.min.y + gy as f32).round() as i32;
                    let eff = self.boost(cov);
                    fb.blend(ix + px, iy + py, color[0], color[1], color[2], eff * alpha);
                    pix.push((px as i16, py as i16, eff));
                });
                let mut cache = self.glyph_cache.borrow_mut();
                if cache.len() > 20000 {
                    cache.clear();
                }
                cache.insert(key, pix);
            }
        }
    }

    fn draw_layout_line(
        &self,
        fb: &mut Framebuffer,
        slot: FontSlot,
        x: f32,
        y: f32,
        size: f32,
        color: [u8; 3],
        s: &str,
        alpha: f32,
    ) {
        let scaled = self
            .font_for_slot(slot)
            .as_scaled(self.px_for_slot(slot, size));
        let baseline_y = y + scaled.ascent();
        let (mut glyphs, _width) = self.layout_line(slot, size, x, baseline_y, s);
        self.draw_placed_glyphs(fb, size, color, alpha, &glyphs);
        glyphs.clear();
        *self.layout_scratch.borrow_mut() = glyphs;
    }

    /// Draw text rotated 90 degrees counter-clockwise about `(px, py)` (e.g.
    /// vertical Skill/Stats side tabs). Records a rotated `GlyphRun` for
    /// vector backends and rasterizes rotated glyph coverage on CPU.
    #[allow(clippy::too_many_arguments)]
    fn draw_text_rot90_ccw(
        &self,
        fb: &mut Framebuffer,
        px: f32,
        py: f32,
        size: f32,
        color: [u8; 3],
        bold: bool,
        s: &str,
    ) {
        let slot = if bold {
            FontSlot::Bold
        } else {
            FontSlot::Regular
        };
        let scaled = self
            .font_for_slot(slot)
            .as_scaled(self.px_for_slot(slot, size));
        let baseline_y = py + scaled.ascent();
        let (mut glyphs, _width) = self.layout_line(slot, size, px, baseline_y, s);
        if fb.recording() {
            let mut mapped = fb.take_glyph_buf();
            mapped.extend(glyphs.iter().map(|p| GlyphCmd {
                slot: p.slot.index() as u8,
                gid: p.gid.0,
                ch: p.ch as u32,
                x: p.caret_x,
                y: p.baseline_y,
            }));
            fb.emit(DrawCmd::GlyphRun {
                size,
                color,
                alpha: 1.0,
                rotation: Some([px, py, -90.0]),
                device_text: false,
                device_gamma: 0.0,
                glyphs: mapped,
            });
            if fb.recording_only() {
                return;
            }
        }
        let mut fonts = ScaledFonts {
            regular: None,
            bold: None,
            bold_sub: None,
            full: None,
        };
        for placed in &glyphs {
            let oscaled = self.scaled_for(&mut fonts, placed.slot, size);
            let pscale = self.px_for_slot(placed.slot, size);
            let glyph = placed.gid.with_scale_and_position(
                pscale,
                ab_glyph::point(placed.caret_x, placed.baseline_y),
            );
            if let Some(outlined) = oscaled.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                outlined.draw(|gx, gy, cov| {
                    let sx = bounds.min.x + gx as f32;
                    let sy = bounds.min.y + gy as f32;
                    let rx = (px + (sy - py)).round() as i32;
                    let ry = (py - (sx - px)).round() as i32;
                    fb.blend(rx, ry, color[0], color[1], color[2], cov);
                });
            }
        }
        glyphs.clear();
        *self.layout_scratch.borrow_mut() = glyphs;
    }

    fn draw_layout_line_baseline(
        &self,
        fb: &mut Framebuffer,
        slot: FontSlot,
        x: f32,
        baseline_y: f32,
        size: f32,
        color: [u8; 3],
        s: &str,
        alpha: f32,
    ) {
        let (mut glyphs, _width) = self.layout_line(slot, size, x, baseline_y, s);
        self.draw_placed_glyphs(fb, size, color, alpha, &glyphs);
        glyphs.clear();
        *self.layout_scratch.borrow_mut() = glyphs;
    }

    /// Vector SWF-style rectangular button with horizontally centered bold label
    /// positioned at its exact SWF baseline offset (`baseline_y_off` from `y`).
    #[allow(clippy::too_many_arguments)]
    fn draw_swf_button(
        &self,
        fb: &mut Framebuffer,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        sw: f32,
        fill: [u8; 3],
        label: &str,
        font_size: f32,
        baseline_y_off: f32,
    ) {
        fb.stroke_fill_rect(
            x,
            y,
            w,
            h,
            sw,
            [0, 0, 0, 255],
            [fill[0], fill[1], fill[2], 255],
        );
        let tw = self.layout_width_only(FontSlot::Bold, font_size, label);
        let tx = x + (w - tw) * 0.5;
        self.draw_layout_line_baseline(
            fb,
            FontSlot::Bold,
            tx,
            y + baseline_y_off,
            font_size,
            BLACK,
            label,
            1.0,
        );
    }

    /// Draw the 32×32 golden badge shield at SWF header size (64×64).
    /// `use_new` selects uncompressed `assets/icons/badges.png`; `false` uses SWF `1592`.
    fn draw_badge_header_shield(fb: &mut Framebuffer, use_new: bool) {
        swf_vectors::draw_badge_shield(fb, 13.4, 6.4, 64.0, 64.0, use_new);
    }

    /// Draw the 32×32 golden badge shield on a badge card.
    /// SWF `DefineSprite 1600` frames 2/3 place shape `1593` at `(-7.7, -6.2)` scaled `0.5×`,
    /// yielding exact card-relative bounds `(cx - 1.0, cy - 3.0, 32.0, 32.0)`.
    fn draw_badge_card_shield(fb: &mut Framebuffer, cx: i32, cy: i32, use_new: bool) {
        swf_vectors::draw_badge_shield(fb, cx as f32 - 1.0, cy as f32 - 3.0, 32.0, 32.0, use_new);
    }

    /// Base RGB color of each in-game fired arrow (`DefineShape 1158..1170`).
    fn arrow_base_rgb(st: i32) -> [i32; 3] {
        match st {
            1 => [0, 0, 0],
            2 | 3 => [0, 102, 0],
            4 => [102, 102, 102],
            5 => [102, 51, 0],
            6 => [0, 0, 255],
            7 => [255, 102, 0],
            8 => [0, 255, 0],
            10 => [255, 0, 0],
            13 => [0, 102, 255],
            _ => [0, 0, 0],
        }
    }

    /// Apply SWF color transform (`mult/256 + add`, alpha `am/256`) to a solid RGB base.
    fn apply_cx_rgba(rgb: [i32; 3], mult: [i32; 3], add: [i32; 3], am: i32) -> [u8; 4] {
        let ch = |c: i32, m: i32, a: i32| ((c * m) / 256 + a).clamp(0, 255) as u8;
        [
            ch(rgb[0], mult[0], add[0]),
            ch(rgb[1], mult[1], add[1]),
            ch(rgb[2], mult[2], add[2]),
            am.clamp(0, 255) as u8,
        ]
    }

    /// Vector SWF red navigation triangle (`DefineShape 1152`, 34x28, 1px black stroke).
    /// `dir`: 0 = left (`<`), 1 = right (`>`), 2 = up (`^`), 3 = down (`v`).
    fn draw_arrow_tri(fb: &mut Framebuffer, x: f32, y: f32, dir: u8) {
        let pts = match dir {
            0 => [[x, y + 12.0], [x + 34.0, y], [x + 34.0, y + 28.0]],
            1 => [[x + 34.0, y + 12.0], [x, y], [x, y + 28.0]],
            2 => [[x + 16.0, y], [x + 28.0, y + 34.0], [x, y + 34.0]],
            _ => [[x + 12.0, y + 34.0], [x, y], [x + 28.0, y]],
        };
        fb.fill_stroke_poly(&pts, 1.0, [0, 0, 0, 255], [255, 0, 0, 255]);
    }

    /// Exact SWF hand-drawn 30x28 action disc (`DefineShape 1193`).
    fn draw_disc(fb: &mut Framebuffer, x: f32, y: f32, fill: [u8; 3]) {
        swf_vectors::draw_fill_transformed(
            fb,
            swf_vectors::BLOB_BUTTON_OPS,
            x,
            y,
            1.0,
            1.0,
            [fill[0], fill[1], fill[2], 255],
        );
    }

    /// Exact SWF Intro title arrow strokes (`DefineSprite 1172` / `DefineShape 1158` & `1159`).
    fn draw_intro_arrow(fb: &mut Framebuffer, x: f32, y: f32, scale: f32, color: [u8; 4]) {
        swf_vectors::draw_stroke_transformed(
            fb,
            swf_vectors::INTRO_ARROW_STROKES,
            x,
            y,
            scale,
            scale,
            2.0 * scale,
            color,
            true,
        );
    }

    /// Exact SWF hand-drawn 3D keycap + skewed letter (`DefineShape 1497` + `DefineText 1502..1507`).
    fn draw_keycap(
        fb: &mut Framebuffer,
        gx: f32,
        gy: f32,
        digit_idx: usize,
        hovered: bool,
        pressed_in: bool,
        dy: i32,
    ) {
        let ky = gy + if pressed_in { 16.0 } else { 0.0 };
        let (top, right, front) = if hovered || pressed_in {
            (
                [255u8, 255, 255, 255],
                [204, 204, 204, 255],
                [153, 153, 153, 255],
            )
        } else {
            (
                [204u8, 204, 204, 255],
                [102, 102, 102, 255],
                [51, 51, 51, 255],
            )
        };
        swf_vectors::draw_fill_transformed(
            fb,
            swf_vectors::KEYCAP_OUTER_OPS,
            gx,
            ky,
            1.0,
            1.0,
            [0, 0, 0, 255],
        );
        swf_vectors::draw_fill_transformed(fb, swf_vectors::KEYCAP_TOP_OPS, gx, ky, 1.0, 1.0, top);
        swf_vectors::draw_fill_transformed(
            fb,
            swf_vectors::KEYCAP_RIGHT_OPS,
            gx,
            ky,
            1.0,
            1.0,
            right,
        );
        swf_vectors::draw_fill_transformed(
            fb,
            swf_vectors::KEYCAP_FRONT_OPS,
            gx,
            ky,
            1.0,
            1.0,
            front,
        );
        swf_vectors::draw_fill_transformed(
            fb,
            swf_vectors::KEYCAP_LETTER_OPS[digit_idx],
            gx,
            gy + dy as f32,
            1.0,
            1.0,
            [0, 0, 0, 255],
        );
    }

    #[cfg(test)]
    fn text_width(&self, size: f32, s: &str) -> f32 {
        // Keep the established public-internal measurement behavior for
        // wrapped text/tests, but reuse the same slot-based layout arithmetic.
        let scaled = self
            .font
            .as_scaled(self.px_for_slot(FontSlot::Regular, size));
        let scaled_full = self
            .font_full
            .as_scaled(self.px_for_slot(FontSlot::Full, size));
        let mut total = 0.0f32;
        let mut prev: Option<(ab_glyph::GlyphId, bool)> = None;
        for c in s.chars() {
            if c == '\n' {
                prev = None;
                continue;
            }
            let gid = self.gid_of(FontSlot::Regular, c);
            let mut use_full = false;
            let mut eff_gid = gid;
            if gid.0 == 0 && c != ' ' {
                let fgid = self.gid_of(FontSlot::Full, c);
                if fgid.0 != 0 {
                    use_full = true;
                    eff_gid = fgid;
                }
            }
            if let Some((pgid, pfull)) = prev {
                if pfull == use_full {
                    total += if use_full {
                        scaled_full.kern(pgid, eff_gid)
                    } else {
                        scaled.kern(pgid, eff_gid)
                    };
                }
            }
            total += if use_full {
                scaled_full.h_advance(eff_gid)
            } else {
                scaled.h_advance(eff_gid)
            };
            prev = Some((eff_gid, use_full));
        }
        total
    }

    /// Draw regular-weight text at (x,y) with device-font fallback
    /// per glyph (SWF parity, cont227/641).
    pub fn draw_text(
        &self,
        fb: &mut Framebuffer,
        x: i32,
        y: i32,
        size: f32,
        color: [u8; 3],
        s: &str,
    ) {
        self.draw_text_ex(fb, x, y, size, color, s, 1.0);
    }

    /// Draw text with an explicit font slot and clip width.
    pub fn draw_text_ex(
        &self,
        fb: &mut Framebuffer,
        x: i32,
        y: i32,
        size: f32,
        color: [u8; 3],
        s: &str,
        alpha: f32,
    ) {
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            x as f32,
            y as f32,
            size,
            color,
            s,
            alpha,
        );
    }
    /// Draw bold text (device bold advances, bold-subset outlines).
    pub fn draw_text_bold(
        &self,
        fb: &mut Framebuffer,
        x: i32,
        y: i32,
        size: f32,
        color: [u8; 3],
        s: &str,
    ) {
        self.draw_layout_line(fb, FontSlot::Bold, x as f32, y as f32, size, color, s, 1.0);
    }

    /// Retained for existing internal callers/tests. New field paths use
    /// `draw_layout_line`, which layouts each line only once.
    fn draw_text_font(
        &self,
        fb: &mut Framebuffer,
        font: &FontArc,
        x: f32,
        y: f32,
        size: f32,
        color: [u8; 3],
        s: &str,
        alpha: f32,
    ) {
        let slot = self.slot_for_font(font);
        self.draw_layout_line(fb, slot, x, y, size, color, s, alpha);
    }

    fn text_width_bold(&self, size: f32, s: &str) -> f32 {
        let scaled = self
            .font_bold
            .as_scaled(self.px_for_slot(FontSlot::Bold, size));
        let mut total = 0.0f32;
        let mut prev: Option<ab_glyph::GlyphId> = None;
        for c in s.chars() {
            if c == '\n' {
                prev = None;
                continue;
            }
            let gid = self.gid_of(FontSlot::Bold, c);
            if let Some(pgid) = prev {
                total += scaled.kern(pgid, gid);
            }
            total += scaled.h_advance(gid);
            prev = Some(gid);
        }
        total
    }

    fn draw_field_slot(
        &self,
        fb: &mut Framebuffer,
        slot: FontSlot,
        x: f32,
        y: f32,
        size: f32,
        color: [u8; 3],
        s: &str,
        align: u8,
        boxw: i32,
        erase: Option<[u8; 4]>,
    ) {
        // cont686 H14/H18: no split Vec. Lines are width-measured, aligned,
        // then laid out ONCE at their final fractional x and drawn from the
        // placement scratch (no second layout pass for center/right fields).
        let lh = size * 1.25;
        if let Some(c) = erase {
            fb.fill_rect(
                x.round() as i32,
                y.round() as i32,
                boxw.max(1),
                ((lh * (s.bytes().filter(|&b| b == b'\n').count() + 1) as f32).ceil() as i32)
                    .max(2),
                c,
            );
        }
        // cont795: one as_scaled+ascent per field (was recomputed per line;
        // pure function of slot+size, bit-identical).
        let ascent = self
            .font_for_slot(slot)
            .as_scaled(self.px_for_slot(slot, size))
            .ascent();
        let dy = size - ascent;
        let mut cy = y + dy;
        self.device_text.set(true);
        for line in s.split('\n') {
            // cont789 LOOP2a-lite: left-aligned fields never use the measured
            // width (sx == x) - skip the whole second pass there. Center/right
            // keep the device-gid width pass (dual accumulators differ, cont686).
            let sx = if align == 0 {
                x
            } else {
                let w = self.layout_width_only(slot, size, line);
                if align == 1 {
                    x + (boxw as f32 - w) / 2.0
                } else {
                    x + boxw as f32 - w
                }
            };
            let baseline_y = cy + ascent;
            let (mut glyphs, _w2) = self.layout_line(slot, size, sx, baseline_y, line);
            self.draw_placed_glyphs(fb, size, color, 1.0, &glyphs);
            glyphs.clear();
            *self.layout_scratch.borrow_mut() = glyphs;
            cy += lh;
        }
        self.device_text.set(false);
    }

    /// Bold variant of draw_field (font 1205 fields).
    fn draw_field_b(
        &self,
        fb: &mut Framebuffer,
        x: f32,
        y: f32,
        size: f32,
        color: [u8; 3],
        s: &str,
        align: u8,
        boxw: i32,
        erase: Option<[u8; 4]>,
    ) {
        self.draw_field_slot(fb, FontSlot::Bold, x, y, size, color, s, align, boxw, erase);
    }

    /// AS2 edit-text field: align 0=left 1=center 2=right; box x..x+boxw.
    /// Erases the box with `erase` first when Some (field bg in the frame).
    fn draw_field(
        &self,
        fb: &mut Framebuffer,
        x: f32,
        y: f32,
        size: f32,
        color: [u8; 3],
        s: &str,
        align: u8,
        boxw: i32,
        erase: Option<[u8; 4]>,
    ) {
        self.draw_field_slot(
            fb,
            FontSlot::Regular,
            x,
            y,
            size,
            color,
            s,
            align,
            boxw,
            erase,
        );
    }
    fn zone(
        zones: &mut Vec<Zone>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        action: UiAction,
        label: &'static str,
    ) {
        zones.push(Zone {
            x,
            y,
            w,
            h,
            action,
            label: label.into(),
        });
    }
    fn blit(
        &self,
        fb: &mut Framebuffer,
        pack: &AssetPack,
        name: &str,
        frame: usize,
        ox: f32,
        oy: f32,
        scale: f32,
        flip: bool,
        alpha: f32,
    ) {
        if let Some(r) = pack.rect(name, frame) {
            fb.blit_at(pack, r, ox, oy, scale, flip, alpha);
        }
    }
    /// Render one frame into a caller-owned zone buffer (cont686 H13).
    pub fn render_into(
        &self,
        sim: &Sim,
        pack: &AssetPack,
        panel: Panel,
        page: i32,
        fb: &mut Framebuffer,
        zones: &mut Vec<Zone>,
    ) {
        zones.clear();
        // SWF sprites 1533 (Options) / 1496 (Curiosity) unload when their main
        // frame is left: keycap dy drift + ascend cost latch reset on re-entry (cont672).
        let prev_panel = self.last_panel.get();
        if prev_panel != panel {
            if panel == Panel::Options {
                for c in &self.digit_dy {
                    c.set(0);
                }
                self.digit_press.set(0);
                self.digit_prev_down.set(false);
                self.digit_prev_hover.set(0);
            }
            if panel == Panel::Curiosity {
                self.asc_cost_one.set(false);
                self.asc_prev_down.set(false);
                self.asc_prev_hover.set(false);
            }
            self.last_panel.set(panel);
        }
        match sim.phase {
            Phase::Combat => self.render_combat(sim, pack, fb),
            Phase::Results => self.render_results(sim, pack, fb, zones),
            Phase::Menu => self.render_menu(sim, pack, panel, page, fb, zones),
        }
    }

    /// Render one frame. Returns clickable zones for the current screen.
    pub fn render(
        &self,
        sim: &Sim,
        pack: &AssetPack,
        panel: Panel,
        page: i32,
        fb: &mut Framebuffer,
    ) -> Vec<Zone> {
        let mut zones = Vec::new();
        self.render_into(sim, pack, panel, page, fb, &mut zones);
        zones
    }

    fn render_menu(
        &self,
        sim: &Sim,
        pack: &AssetPack,
        panel: Panel,
        page: i32,
        fb: &mut Framebuffer,
        zones: &mut Vec<Zone>,
    ) {
        let s = &sim.save;
        match panel {
            Panel::Intro => {
                // 1181 sub-pages: f1 btn1153->f2; f2 btn1175->f3, btn1176->f1; f3 btn1178->hub, btn1153->f2.
                // Exact SWF Century Gothic glyph outlines + exact arrow strokes (no baked intro sprite).
                let pg = sim.intro_page.clamp(1, 3) as usize;
                fb.fill_rect(0, 0, 640, 300, WHITE);
                swf_vectors::draw_intro_text(fb, swf_vectors::TEXT_1174);
                let arrow_col = if pg == 1 {
                    [0, 0, 0, 255]
                } else {
                    [0, 102, 0, 255]
                };
                Self::draw_intro_arrow(fb, 231.0, 24.0, 4.0, arrow_col);
                swf_vectors::draw_intro_text(fb, swf_vectors::TEXT_1156);
                swf_vectors::draw_intro_text(fb, swf_vectors::TEXT_1157);
                match pg {
                    1 => swf_vectors::draw_intro_text(fb, swf_vectors::TEXT_1155),
                    2 => swf_vectors::draw_intro_text(fb, swf_vectors::TEXT_1177),
                    _ => {
                        swf_vectors::draw_intro_text(fb, swf_vectors::TEXT_1179);
                        swf_vectors::draw_intro_text(fb, swf_vectors::TEXT_1180);
                    }
                }
                Self::draw_arrow_tri(fb, 591.0, 245.3, 1);
                if pg > 1 {
                    Self::draw_arrow_tri(fb, 535.0, 245.3, 0);
                }
                if pg < 3 {
                    Self::zone(
                        zones,
                        590.5,
                        244.8,
                        35.0,
                        29.0,
                        UiAction::IntroNext,
                        "intro-next",
                    );
                }
                // shape1152 hit flipped: place abs (625,245.3) scaleX-1
                else {
                    Self::zone(
                        zones,
                        590.5,
                        244.8,
                        35.0,
                        29.0,
                        UiAction::OpenPanel(Panel::Menu),
                        "intro-enter",
                    );
                } // shape1152 hit flipped
                if pg > 1 {
                    Self::zone(
                        zones,
                        534.5,
                        244.8,
                        35.0,
                        29.0,
                        UiAction::IntroPrev,
                        "intro-prev",
                    );
                } // shape1152 hit
            }
            Panel::Shop => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_shop(sim, pack, fb, zones);
            }
            Panel::Curiosity => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_curiosity(sim, pack, fb, zones);
            }
            Panel::Options => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_options(sim, fb, zones);
            }
            Panel::Badges => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_badges(sim, fb, zones);
            }
            Panel::TotalStats => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_total_stats(sim, fb, zones);
            }
            Panel::SecretBadges => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_secret_badges(sim, fb, zones);
            }
            Panel::DeleteConfirm => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                for (line, base_y) in [
                    ("ARE YOU SURE YOU WANT TO", 40.3f32),
                    ("DELETE YOUR SAVED DATA", 87.3),
                    ("AND START OVER?", 134.3),
                ] {
                    let tw = self.layout_width_only(FontSlot::Bold, 40.0, line);
                    self.draw_layout_line_baseline(
                        fb,
                        FontSlot::Bold,
                        (640.0 - tw) * 0.5,
                        base_y,
                        40.0,
                        [255, 0, 0],
                        line,
                        1.0,
                    );
                }
                self.draw_swf_button(
                    fb,
                    232.95,
                    221.05,
                    21.1,
                    12.2,
                    0.8,
                    [255, 0, 0],
                    "YES",
                    10.0,
                    9.5,
                );
                self.draw_swf_button(
                    fb,
                    313.95,
                    184.6,
                    148.0,
                    97.4,
                    6.5,
                    [0, 255, 0],
                    "NO",
                    80.0,
                    76.0,
                );
                Self::zone(
                    zones,
                    232.6,
                    220.7,
                    21.9,
                    13.0,
                    UiAction::DeleteSave,
                    "delete-yes",
                );
                Self::zone(
                    zones,
                    310.8,
                    181.4,
                    154.4,
                    103.8,
                    UiAction::OpenPanel(Panel::Menu),
                    "delete-no",
                );
            } // btn1537 place scale .25 hit1535; btn1539 scale 2.0 hit1521 (cont303)
            Panel::Credits => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.draw_layout_line(
                    fb,
                    FontSlot::Regular,
                    400.0,
                    8.2,
                    23.0,
                    BLACK,
                    "Instructions and FAQs",
                    1.0,
                );
            }
            Panel::Transfer => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_transfer(sim, fb, zones);
            }
            Panel::MoreOptions => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_more_options(sim, fb, zones);
            }
            Panel::Compare => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_compare(sim, fb, zones);
            }
            Panel::SlotPicker => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_slot_picker(sim, fb, zones);
            }
            Panel::AscendNag => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_ascend_nag(sim, fb, zones);
            }
            Panel::AscendAlloc => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_ascend_alloc(sim, fb, zones);
            }
            Panel::Skills => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_hub(sim, fb, zones, s.skillpage);
            }
            _ => {
                fb.fill_rect(0, 0, 640, 300, WHITE);
                self.render_hub(sim, fb, zones, s.skillpage);
            }
        }
        let _ = (s, page);
    }

    fn render_hub(&self, sim: &Sim, fb: &mut Framebuffer, zones: &mut Vec<Zone>, skills: bool) {
        let s = &sim.save;
        // 1224 missions sprite abs origin (235,-54); rows at rel y 45*i+11, x455 abs
        let off = (s.pageoffset.clamp(0.0, 85.0)) as i32;
        let howmany = sim.howmany_missions() as i32;
        for i in 1..=5i32 {
            let mid = off + i;
            if mid > howmany {
                break;
            }
            // cont686 H7: MISSIONS is indexed by slot; compare its static
            // key against the stacked decimal mid without allocating.
            let mid_text = StackStr::new(format_args!("{}", mid));
            let m = match MISSIONS.get((mid - 1) as usize) {
                Some(m) if m.key == mid_text.as_str() => m,
                _ => match MISSIONS.iter().find(|m| m.key == mid_text.as_str()) {
                    Some(m) => m,
                    None => continue,
                },
            };
            let row_y = 45 * i - 43; // SWF row origin abs y (see notes above)
            let locked = !sim.mission_unlocked(m);
            // grade medal 1190 rel row (-10.7,-0.35) = abs (444.9,row_y-0.35) scale .463.
            // 1197 frame2 (locked/placeholder rows) has NO grade_mc place (levelname replaces
            // it at depth1) - medal only on unlocked frame1 rows.
            if !locked {
                let gframe = s
                    .missiongrade
                    .get(m.key)
                    .map(|g| (*g as usize).saturating_sub(1))
                    .unwrap_or(8);
                if gframe < 8 {
                    swf_vectors::draw_grade_medal(
                        fb,
                        gframe,
                        444.9,
                        (row_y as f32) - 0.35,
                        0.4627838,
                        0.45455933,
                    );
                } // exact SWF vector grade medal 1190 (cont391)
                  // btn1194 battle disc (shape 1193, place rel1197 (-43,2.35) -> abs (412.6,row_y+2.35)); frame1 rows only (cont641 #6)
                Self::draw_disc(fb, 412.6, row_y as f32 + 2.35, [0, 0, 0]);
                Self::zone(
                    zones,
                    412.6,
                    row_y as f32 + 2.35,
                    30.0,
                    28.0,
                    UiAction::StartMission(m.key),
                    m.name,
                ); // btn1194 in 1197 f1 only; f2 removes d4 (cont651)
            }
            // score 1192 rel row (36,4) => abs (491.6,row_y+4); SWF: g==undefined -> score_txt=""
            let score = s.missionscore.get(m.key).copied().unwrap_or(0.0);
            let played = s.missiongrade.contains_key(m.key);
            let stext = if !played {
                String::new()
            } else {
                match s.scoredisptype as i32 {
                    2 => {
                        let gs = m.gs.max(1.0);
                        let gp = (10000.0 * score / gs).round() / 100.0;
                        format!("{}%", fmt_as2f(gp))
                    } // 1197 load: gradepart% AS2 number string
                    3 => {
                        let gp = (10000.0 * score / m.gs.max(1.0)).round() / 100.0;
                        apply_commas((gp * mid as f64).round())
                    }
                    _ => apply_commas(score),
                }
            };
            self.draw_field(
                fb,
                492.0,
                row_y as f32 + 4.0,
                22.0,
                BLACK,
                &stext,
                0,
                151,
                None,
            ); // 1192 fh22 align0 w151 abs (491.6,row_y+4); no erase: pack cell blanked white, red band under-art must show (cont280)
            let unlocked = !locked;
            // NOTE cont303 comment claimed btn1194 persists into frame2; tags prove
            // RemoveObject2 depth4 in 1197 f2 - locked rows have NO button (cont651).
            // 1197 load sets levelname_txt color on Frame 1's EditText 1195 (depth 6),
            // using AS2 undefined <= 980 == false for empty b/c slots (0.0 in Rust).
            // Frame 2 replaces depth 6 with fresh EditText 1196 (depth 1, default BLACK).
            let ncol = if m.a.odds == 13370.0 {
                [0, 0, 255]
            } else if m.a.odds <= 980.0
                || (m.b.odds > 0.0 && m.b.odds <= 980.0)
                || (m.c.odds > 0.0 && m.c.odds <= 980.0)
            {
                [255, 0, 0]
            } else {
                BLACK
            };
            if unlocked {
                self.draw_field(
                    fb,
                    212.0,
                    row_y as f32 + 5.25,
                    16.0,
                    ncol,
                    m.name,
                    2,
                    192,
                    Some(WHITE),
                ); // 1195 align1 textw191.9 (Flash Projector baseline-matched)
            } else if m.is_placeholder() {
                self.draw_field(
                    fb,
                    212.0,
                    row_y as f32 + 5.25,
                    14.0,
                    BLACK,
                    "(Placeholder for future mission)",
                    1,
                    397,
                    Some(WHITE),
                ); // 1196 fresh EditText (default BLACK), align2 textw396.9
            } else if mid < 80 {
                let need = (m.req_gp - s.totalgp).max(0.0) as i64;
                let need_text = StackStr::new(format_args!("{} Grade Points required.", need));
                self.draw_field(
                    fb,
                    212.0,
                    row_y as f32 + 5.25,
                    14.0,
                    BLACK,
                    need_text.as_str(),
                    1,
                    397,
                    Some(WHITE),
                );
            } else {
                self.draw_field(
                    fb,
                    212.0,
                    row_y as f32 + 5.25,
                    14.0,
                    BLACK,
                    "",
                    1,
                    397,
                    Some(WHITE),
                );
            }
        }
        // page_txt 1203 rel1224 (135.95,287.4) => abs (371.05,233.4); prev 1201 (85.4,285.35)=>abs (320.5,231.35) 35x29; next 1202 flipped at (530.4,231.4)
        let page_text = StackStr::new(format_args!("Page {}", off / 5 + 1));
        self.draw_field(
            fb,
            371.0,
            233.0,
            23.0,
            BLACK,
            page_text.as_str(),
            1,
            110,
            None,
        ); // 1203 align2 textw110; no erase: red band (cont280)
        Self::draw_arrow_tri(fb, 320.5, 231.35, 0);
        Self::draw_arrow_tri(fb, 496.4, 231.4, 1);
        self.draw_swf_button(
            fb,
            220.65,
            230.4,
            88.0,
            31.0,
            2.0,
            [0, 153, 255],
            "SHOP",
            20.0,
            22.0,
        );
        self.draw_swf_button(
            fb,
            220.65,
            264.55,
            88.0,
            31.0,
            2.0,
            [0, 153, 102],
            "OPTIONS",
            18.0,
            21.7,
        );
        Self::zone(
            zones,
            320.0,
            230.85,
            35.0,
            29.0,
            UiAction::Page(Panel::Missions, -1),
            "prev",
        ); // shape1152 @-0.5,-0.5
        Self::zone(
            zones,
            495.9,
            230.9,
            35.0,
            29.0,
            UiAction::Page(Panel::Missions, 1),
            "next",
        ); // 1202 flipped scaleX-1: hit x495.9..530.9 (was disjoint!)
           // SHOP 1207 rel1224 (-14.45,284.4) => abs (220.65,230.4) 90x33; OPTIONS 1210 (-14.45,318.55) => (220.65,264.55)
        Self::zone(
            zones,
            219.65,
            229.4,
            90.0,
            33.0,
            UiAction::OpenPanel(Panel::Shop),
            "Shop",
        ); // shape1204 hit 90x33 @-1,-1
        Self::zone(
            zones,
            219.65,
            263.55,
            90.0,
            33.0,
            UiAction::OpenPanel(Panel::Options),
            "Options",
        ); // shape1208 hit
        if s.level >= 10.0 {
            self.draw_swf_button(
                fb,
                544.2,
                264.6,
                88.0,
                31.0,
                2.0,
                [255, 204, 0],
                "BADGES",
                20.0,
                22.0,
            );
            Self::zone(
                zones,
                543.2,
                263.6,
                90.0,
                33.0,
                UiAction::OpenPanel(Panel::Badges),
                "Badges",
            ); // shape1211 hit @btn abs (544.2,264.6)
        }
        if s.dynascoretype {
            // 1223 sprite abs (357.4,267): btns 1218@(0,0) 1218->type1, 1220@(50,0)->type2, 1222@(100,0)->type3, each 44x33
            for (k, ty) in [(0i32, 1i32), (50, 2), (100, 3)] {
                Self::zone(
                    zones,
                    356.4 + k as f32,
                    266.0,
                    44.0,
                    33.0,
                    UiAction::SetScoreDisp(ty),
                    "scoredisp",
                ); // shape1215 hit 44x33 @-1,-1
            }
            // up-state art (cont396/cont685): shape1215 path (0,0)42x31, 2px stroke
            // (lineW40), fill (255,153,153); hover/press = pure red (1217).
            for (k, lab) in [(0i32, "Sc"), (50, "%"), (100, "%S")] {
                let bx = 357.4 + k as f32;
                let hov = self.mouse.0 >= bx
                    && self.mouse.0 < bx + 42.0
                    && self.mouse.1 >= 267.0
                    && self.mouse.1 < 298.0;
                let fill = if hov {
                    [255, 0, 0, 255]
                } else {
                    [255, 153, 153, 255]
                };
                fb.stroke_fill_rect(bx, 267.0, 42.0, 31.0, 2.0, [0, 0, 0, 255], fill);
                self.draw_text_bold(fb, (bx + 3.0) as i32, 271, 20.0, BLACK, lab);
            }
        }
        // Vertical side tabs (SWF 1369/1374). Aligned flush with the Skills panel
        // top (y=40.0), Roman tab bottom (y=40.0), and panel left border (x=26.0)
        // with open right borders so the shared edge isn't double-darkened.
        fb.fill_rect_cov(7.0, 40.0, 19.0, 34.0, [204, 204, 204, 255]);
        fb.fill_rect_cov(7.0, 74.0, 19.0, 34.0, [255, 255, 255, 255]);
        fb.stroke_path(
            &[
                PathOp::MoveTo(26.0, 40.0),
                PathOp::LineTo(7.0, 40.0),
                PathOp::LineTo(7.0, 108.0),
                PathOp::LineTo(26.0, 108.0),
                PathOp::MoveTo(7.0, 74.0),
                PathOp::LineTo(26.0, 74.0),
            ],
            1.0,
            [0, 0, 0, 255],
            false,
        );
        self.draw_text_rot90_ccw(fb, 11.5, 68.5, 11.0, BLACK, true, "Skill");
        self.draw_text_rot90_ccw(fb, 11.5, 105.0, 11.0, BLACK, true, "Stats");
        if skills {
            self.render_skillstat(sim, fb, zones);
        } else {
            self.render_stats(sim, fb);
        }
        // Side tabs 1375 d54(1369)/d57(1374) sit ABOVE 1363 d25 (tabs inside it): zones added
        // last so reversed hit_test gives them priority in the 1px overlap strip (cont305).
        Self::zone(
            zones,
            6.5,
            40.05,
            20.0,
            34.5,
            UiAction::SetSkillPage(true),
            "side-skills",
        ); // shape1364 hit (-0.5,0.05,19.5,34.55)
        Self::zone(
            zones,
            6.5,
            74.05,
            20.0,
            34.5,
            UiAction::SetSkillPage(false),
            "side-stats",
        ); // shape1370 hit
    }

    fn render_stats(&self, sim: &Sim, fb: &mut Framebuffer) {
        // Sprite 1363 frame2 (frame3 if ascended) at abs (26,13): replaces skillmain (1333).
        // Panel 1334/1352: 232-gray 186x171 (279 ascended), label col 1335 maroon (204,0,102) x7.45..58.5 y6.55..165.5.
        // Value fields rel1363 x70 w111 fh11 align1 center; labels rel x9..11 static.
        let s = &sim.save;
        let asc = s.ascents > 0.0;
        // Panel 1334/1352 (cont680 paths, cont683 raster): path rel1363
        // (0,0.1) 185x170 (1352: 185x278) -> abs (26,13.1); 1px stroke.
        // Rendered over a clean white background (no baked skills panel to erase).
        fb.stroke_fill_rect(
            26.0,
            13.1,
            185.0,
            if asc { 278.0 } else { 170.0 },
            1.0,
            [0, 0, 0, 255],
            [232, 232, 232, 255],
        );
        // Label pills 1335 (cont680): 8 rounded rects r=3 rel1363 x8..48 (ATTACK 8..58),
        // y bands 7.05..25.05 +20k; pink fill, 1px black stroke. Gray gaps show between.
        for &(py, pw) in &[
            (7.05f32, 40.0f32),
            (27.0, 40.0),
            (47.0, 50.0),
            (67.0, 40.0),
            (87.0, 40.0),
            (107.0, 40.0),
            (127.0, 40.0),
            (147.0, 40.0),
        ] {
            fb.pill(26.0 + 8.0, 13.0 + py, pw, 18.0, 3.0, [204, 0, 102, 255]);
        }
        if asc {
            // 1353 blue pills (frame3): same x/w, y bands 185.05..203.05 +20k (4 pills)
            for k in 0..4 {
                fb.pill(
                    26.0 + 8.0,
                    13.0 + 185.05 + 20.0 * k as f32,
                    40.0,
                    18.0,
                    3.0,
                    [0, 0, 255, 255],
                );
            }
        }
        let exppct = if s.exptnl > 0.0 {
            (100.0 * s.exptotal / s.exptnl).round() as i64
        } else {
            0
        };
        let mpr = (s.mprecov * 300.0).round() / 10.0;
        let spd = if s.bowwindup > 0.0 {
            (100.0 * s.bowwindmax / (30.0 * s.bowwindup)).round() / 100.0
        } else {
            0.0
        };
        let dex_txt = if s.dexbonus > 0.0 {
            StackStr::new(format_args!(
                "{} ({}+{})",
                as_i(s.dex),
                as_i(s.level * 5.0),
                as_i(s.dexbonus * 5.0)
            ))
        } else {
            StackStr::new(format_args!("{}", as_i(s.dex)))
        };
        // abs y = 13 + relY: lvl 8, exp 29, atk 50, mp 70, mpr 89.7, spd 110.2, dex 130.2, fam 150.2; asc: xpb 188.2 meb 207.7 skb 227 spb 248.2
        // widths = SWF textw (bounds-4): 1344:107 1345:123(exp) 1346-1351:107 1359-1362:107 (cont367)
        // cont789 #4: rows formatted into one reused stack scratch
        // (fmt::Write) - same bytes as the 12 format!()s, zero allocations.
        use std::fmt::Write as _;
        let mut scratch = StackStr::new(format_args!(""));
        let mut draw_row = |txt: &str, x: i32, y: i32, bw: i32| {
            self.draw_field_b(fb, x as f32, y as f32 - 1.0, 11.0, BLACK, txt, 2, bw, None);
            // 1344-1362 font1205 bold
        };
        scratch.clear();
        write!(scratch, "{}", as_i(s.level)).unwrap();
        draw_row(scratch.as_str(), 96, 21, 107);
        scratch.clear();
        write!(scratch, "{} ({}%)", as_i(s.exptotal), exppct).unwrap();
        draw_row(scratch.as_str(), 80, 42, 123);
        scratch.clear();
        write!(
            scratch,
            "{} ~ {}",
            as_i(sim.min_damage()),
            as_i(sim.max_damage())
        )
        .unwrap();
        draw_row(scratch.as_str(), 96, 63, 107);
        scratch.clear();
        write!(scratch, "{}", s.mp.round() as i64).unwrap();
        draw_row(scratch.as_str(), 96, 83, 107);
        scratch.clear();
        write!(scratch, "{} MP/s", fmt_num(mpr)).unwrap();
        draw_row(scratch.as_str(), 96, 103, 107);
        scratch.clear();
        write!(scratch, "{}s to 100% pow", fmt_num(spd)).unwrap();
        draw_row(scratch.as_str(), 96, 123, 107);
        draw_row(dex_txt.as_str(), 96, 143, 107);
        scratch.clear();
        write!(scratch, "{}", as_i(s.ascents)).unwrap();
        draw_row(scratch.as_str(), 96, 163, 107);
        if asc {
            scratch.clear();
            write!(scratch, "{}%", as_i(100.0 + s.expbonus * 7.0)).unwrap();
            draw_row(scratch.as_str(), 96, 201, 107);
            scratch.clear();
            write!(scratch, "{}%", as_i(100.0 + s.mesobonus * 15.0)).unwrap();
            draw_row(scratch.as_str(), 96, 221, 107);
            scratch.clear();
            write!(scratch, "+{} max sk. lvl.", as_i(s.skillmax)).unwrap();
            draw_row(scratch.as_str(), 96, 240, 107);
            scratch.clear();
            write!(scratch, "+{} SP", as_i(s.spbonus * 3.0)).unwrap();
            draw_row(scratch.as_str(), 96, 261, 107);
        }
        // label texts (static DefineText, white on maroon/blue): lvl/exp/atk/mp/mpr/spd/dex/fam at rel x~10
        // labels on maroon col (rel1363 x~10 => abs x36): rows at relY 10.1/30/50/70/90/110/130/150
        // order by place depth: 1336 lvl@10.1, 1337 exp@30, 1338 atk@50, 1339 fam@150, 1340 mp@70, 1341 mpr@90, 1342 spd@110, 1343 dex@130
        // glyph origin = place + xOffset/20 (cont680): LEVEL 11+0, EXP 9.95+6, ATTACK 10.05+0, MP 11+8, Recov 11+0, Speed 11+0, DEX 11+7, FAME 9+3 (rel1363; +26 abs)
        let lab_rows: [(&str, i32, i32); 8] = [
            ("LEVEL", 37, 23),
            ("EXP.", 42, 43),
            ("ATTACK", 36, 63),
            ("MP", 45, 83),
            ("Recov", 37, 103),
            ("Speed", 37, 123),
            ("DEX", 44, 143),
            ("FAME", 38, 163),
        ];
        for (lab, x, y) in lab_rows.iter() {
            self.draw_text_bold(fb, *x, *y, 11.0, [255, 255, 255], lab); // 1336-1343 font1205 bold (cont389; was regular draw_text)
        }
        if asc {
            self.draw_text_bold(fb, 90, 183, 11.0, [255, 0, 0], "BONUSES"); // 1358: place (38,169.8) rel1363, glyph origin rel 38+26=64 => abs 90 (bounds x27.05..87.6 rel1363 incl. place? ink rel 65.05..125.6) (cont680)
            for (lab, y, x) in [
                ("XP", 201, 46),
                ("Meso", 221, 40),
                ("Skill", 240, 42),
                ("SP", 261, 46),
            ] {
                self.draw_text_bold(fb, x, y, 11.0, [255, 255, 255], lab); // 1354-1357 places+xOff (11+9 / 10.95+3 / 11+5 / 11+9 rel1363, cont680)
            }
        }
    }

    fn render_skillstat(&self, sim: &Sim, fb: &mut Framebuffer, zones: &mut Vec<Zone>) {
        // 1331 abs origin (32,52) (1375@(18,-46)+1363@(8,59)+1333@(59,117)+1331@(-53,-78)).
        const TAB_COLORS: [[u8; 4]; 6] = [
            [153, 153, 153, 255],
            [255, 204, 204, 255],
            [153, 204, 204, 255],
            [255, 255, 102, 255],
            [255, 255, 255, 255],
            [255, 0, 0, 255],
        ];
        // Grid frame = save.skilltab (1..6), NOT unlocked count. Cells 32x32 per SWF buttons.
        let tab = sim.save.skilltab.clamp(1, 6);
        fb.stroke_fill_rect(
            26.0,
            40.0,
            187.0,
            230.0,
            1.0,
            [0, 0, 0, 255],
            TAB_COLORS[tab - 1],
        );
        // Draw untouched SWF skill icons directly (DefineBitsLossless[2] 1..=24 + vector 25),
        // avoiding FFDec's baked skillinfo_mc hover popup in skillgrid frames 2..6.
        let use_new = sim.is_vector_quality();
        for &(n, cx, cy) in skill_cells_for_tab(tab).iter() {
            swf_vectors::draw_skill_icon(fb, n, (32 + cx) as f32, (52 + cy) as f32, false, use_new);
        }
        // spleft 1240 rel1331 (34,185) => abs (66,237)
        self.draw_field(
            fb,
            65.0,
            235.0,
            14.0,
            BLACK,
            &format!("Skill points: {}", as_i(sim.save.skillpoints)),
            0,
            97,
            None,
        ); // textw97 (cont641) over clean vector slab
        for (n, cx, cy) in skill_cells_for_tab(tab).iter() {
            Self::zone(
                zones,
                (32 + cx) as f32,
                (52 + cy) as f32,
                32.0,
                32.0,
                UiAction::SpendSkill(*n, false),
                "skill",
            ); // cont686 H13: static label (was format! per cell/frame)
        }
        // tabs 1237 abs origin (26,13): btns 1226@(0,0) 1228@(47,0) 1230@(94,0) 1232@(139.95,0) 1234@(150,0) 1236@(155.8,0), each ~48x28.
        // Visible only up to tabs_unlocked (tabschecker frame). Click sets skillpage=tab n (truthy => skills panel).
        let tabs = sim.save.tabs_unlocked();
        // Tabs sprite 1237 frames 5/6 MOVE-scale earlier tab buttons (scaleX .798/.664):
        // hit boxes squeeze with the graphics. (x,w) per unlocked-count from place matrices.
        let tab_boxes: &[(f32, f32)] = match tabs {
            5 => &[
                (0.0, 37.9),
                (37.5, 37.9),
                (75.0, 37.9),
                (112.5, 37.9),
                (150.0, 37.9),
            ],
            6 => &[
                (0.0, 31.5),
                (31.2, 31.5),
                (62.7, 31.5),
                (94.0, 31.5),
                (125.2, 31.5),
                (155.8, 31.6),
            ], // cont477: last tabs scaled too (was 47.5)
            _ => &[
                (0.0, 47.5),
                (47.0, 47.5),
                (94.0, 47.5),
                (139.9, 47.5),
                (150.0, 47.5),
                (155.8, 47.5),
            ],
        };
        const TAB_BTN_COLORS: [[u8; 4]; 6] = [
            [153, 153, 153, 255],
            [255, 204, 204, 255],
            [153, 204, 204, 255],
            [255, 255, 153, 255],
            [255, 255, 255, 255],
            [255, 0, 0, 255],
        ];
        for tt in 1..=tabs {
            let (tx, tw) = tab_boxes[tt - 1];
            let x = 26.0 + tx;
            fb.stroke_fill_rect(
                x,
                13.0,
                tw,
                27.0,
                1.0,
                [0, 0, 0, 255],
                TAB_BTN_COLORS[tt - 1],
            );
            swf_vectors::draw_fill_transformed(
                fb,
                swf_vectors::ROMAN_TAB_INK_OPS[tt - 1],
                x,
                13.0,
                tw / 47.0,
                1.0,
                [0, 0, 0, 255],
            );
            Self::zone(
                zones,
                x - 0.5,
                12.5,
                tw,
                28.0,
                UiAction::SetSkillTab(tt),
                "tab",
            );
        }
        // skillinfo_mc (1304): follows mouse (event_mc enterFrame), shown on rollOver of a cell button.
        let (mx, my) = self.mouse;
        if mx >= 0.0 {
            for (n, cx, cy) in skill_cells_for_tab(tab).iter() {
                let (gx, gy) = ((32 + cx) as f32, (52 + cy) as f32);
                if mx >= gx && mx < gx + 32.0 && my >= gy && my < gy + 32.0 {
                    self.render_skill_popup(sim, fb, *n, mx, my);
                    break;
                }
            }
        }
        // dumppts_txt 1332 abs (28,273) fh14 align0 w188 (font1239 Arial reg): state from 1333 load/Space handler
        {
            let (txt, col): (&str, [u8; 3]) = if sim.shiftkeydown {
                ("Click to add 5 points to a skill", [255, 0, 0])
            } else if sim.dumppts_toggled {
                ("Click to add 5 points to a skill", [255, 255, 255])
            } else if sim.save.skillpoints >= 10.0 {
                ("SPACE to toggle 5 SP/click", [0, 0, 255])
            } else {
                ("Click to add 5 points to a skill", [255, 255, 255])
            };
            self.draw_field(fb, 28.0, 272.0, 13.0, col, txt, 0, 188, None);
        }
    }

    fn render_skill_popup(&self, sim: &Sim, fb: &mut Framebuffer, n: usize, mx: f32, my: f32) {
        // 1304 frame2: bg 1256 navy (0,0,102) 182x120 at (-4.3,-4.3) scale(1,1.304); fields rel below.
        let mut info = sim.save.skill_info(n);
        if n == 24 && sim.popup_allows {
            info.info_a = "Allows you to take the ascendance".into();
        } // btn1330 release rewrote skinfo (cont472)
        let pw = 182i32;
        let ph = 120i32;
        let ox = mx as i32; // SWF skillinfo_mc follows mouse unclamped (may draw offscreen; fb clips)
        let oy = my as i32;
        // 1304 f2 bg shape 1256 alphaMultTerm 192 (75% over panel) - direct blended fill over clipped rect
        if !fb.recording_only() {
            let x0 = (ox - 4).max(0);
            let y0 = (oy - 4).max(0);
            let x1 = (ox - 4 + pw).min(fb.w as i32);
            let y1 = (oy - 4 + ph).min(fb.h as i32);
            fb.mark_dirty(y0, y1); // cont686: direct writes bypass idx()
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let i = (((yy as u32) * fb.w + xx as u32) * 4) as usize;
                    // cont789 NEW-72a: integer forms, exhaustive-verified vs the
                    // f32 originals for all 256 inputs (test popup_blend_integer_exact):
                    // round(v*0.25) == (v+2)>>2; round(76.5 + v*0.25) == 77 + (v>>2).
                    let r = fb.pixels[i];
                    let g = fb.pixels[i + 1];
                    let b = fb.pixels[i + 2];
                    fb.pixels[i] = ((r as u16 + 2) >> 2) as u8;
                    fb.pixels[i + 1] = ((g as u16 + 2) >> 2) as u8;
                    fb.pixels[i + 2] = 77 + (b >> 2);
                }
            }
        }
        // Record the popup background as a vector alpha fill for the web
        // Canvas2D replay. The direct integer blend above stays the bit-exact
        // CPU path; this is a parallel resolution-independent representation.
        // Canvas2D source-over rgba(0,0,102,192) reproduces the 75% navy blend
        // (SWF alphaMultTerm 192); integer rounding differs by at most 1/channel.
        // Emitted before the icon blit + text runs so replay paint order matches.
        fb.emit(DrawCmd::FillRect {
            x: ox - 4,
            y: oy - 4,
            w: pw,
            h: ph,
            color: [0, 0, 102, 192],
        });
        let red: [u8; 3] = [255, 102, 100];
        let wh: [u8; 3] = [255, 255, 255];
        let pk: [u8; 3] = [255, 204, 204];
        let hc = if info.red { red } else { wh };
        let tc = if info.red { wh } else { pk };
        // Draw skill icon directly (clean corners, exact horizontal flip for #19/#20).
        swf_vectors::draw_skill_icon(fb, n, ox as f32, oy as f32, true, sim.is_vector_quality());
        self.draw_field_b(
            fb,
            ox as f32 + 39.0,
            oy as f32 - 2.35,
            14.0,
            hc,
            &info.name,
            0,
            140,
            None,
        ); // 1257 place (39,-2.35) fh14 bold (cont681)
        self.draw_field(
            fb,
            ox as f32 + 39.0,
            oy as f32 + 17.25,
            11.0,
            hc,
            &info.level,
            0,
            80,
            None,
        ); // 1258 place (39,17.25) fh11 (cont681)
        self.draw_field(
            fb,
            ox as f32 + 122.95,
            oy as f32 + 17.3,
            11.0,
            hc,
            &info.mp,
            1,
            46,
            None,
        ); // 1263 place (122.95,17.3) align1 (cont681)
        self.draw_field(
            fb,
            ox as f32 + 2.0,
            oy as f32 + 33.45,
            11.0,
            hc,
            &info.info_a,
            0,
            176,
            None,
        ); // 1259 place (2,33.45) (cont681)
        self.draw_field(
            fb,
            ox as f32 + 2.0,
            oy as f32 + 47.7,
            11.0,
            hc,
            &info.info_b,
            0,
            176,
            None,
        ); // 1264 place (2,47.7) (cont681)
        self.draw_field(
            fb,
            ox as f32 + 2.05,
            oy as f32 + 63.9,
            9.0,
            tc,
            &info.this_lv,
            0,
            176,
            None,
        ); // 1260 place (2.05,63.9) fh9 (cont681)
        if !info.next_lv.is_empty() {
            self.draw_field(
                fb,
                ox as f32 + 2.0,
                oy as f32 + 84.05,
                10.0,
                hc,
                "Next Level",
                0,
                176,
                None,
            ); // 1261 place (2,84.05) fh10 (cont681)
            self.draw_field(
                fb,
                ox as f32 + 2.05,
                oy as f32 + 99.25,
                9.0,
                tc,
                &info.next_lv,
                0,
                176,
                None,
            ); // 1262 place (2.05,99.25) fh9 (cont681)
        }
    }
    fn render_shop(
        &self,
        sim: &Sim,
        pack: &AssetPack,
        fb: &mut Framebuffer,
        zones: &mut Vec<Zone>,
    ) {
        let s = &sim.save;
        // Static labels (SWF 1496 abs = rel + (196.5, -39.35)).
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            81.5,
            25.65,
            12.0,
            BLACK,
            "GRADE POINTS",
            1.0,
        );
        self.draw_layout_line(fb, FontSlot::Bold, 130.45, 85.85, 12.0, BLACK, "SCORE", 1.0);
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            120.45,
            154.0,
            12.0,
            BLACK,
            "DAMAGE",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            130.45,
            232.35,
            12.0,
            BLACK,
            "MESOS",
            1.0,
        );
        // 1479 static instance (1496 d15 @ abs (491,1.7)): frame1 blue placeholder texts
        // remain visible above rows in SWF (never scripted/cleared; stripped in pack cleans).
        // Fonts: 1472/1473/1474 all 1205 bold (fh 16/19/16).
        self.draw_field_b(
            fb,
            192.1,
            9.55,
            16.0,
            [0, 0, 255],
            "Name of Bow",
            2,
            177,
            None,
        );
        self.draw_field_b(fb, 386.0, 7.9, 19.0, [0, 0, 255], "ATK", 1, 51, None);
        self.draw_field_b(fb, 453.5, 9.7, 16.0, [0, 0, 255], "Cost", 0, 98, None);
        self.draw_field(
            fb,
            5.0,
            102.0,
            23.0,
            BLACK,
            &apply_commas(s.totalscore),
            2,
            169,
            Some(WHITE),
        ); // 1493 textw168.5
        self.draw_field(
            fb,
            6.0,
            41.0,
            23.0,
            BLACK,
            &apply_commas(s.totalgp),
            2,
            169,
            Some(WHITE),
        ); // 1495 textw168.5
        self.draw_field(
            fb,
            21.5,
            248.0,
            25.0,
            BLACK,
            &apply_commas(s.mesos),
            2,
            152,
            Some(WHITE),
        ); // 1471 text-left=21.5 (cont370; was fitted 20)
        let (mn, mx) = (as_i(sim.min_damage()), as_i(sim.max_damage()));
        let dsz = if mn > 9999 { 19.0 } else { 25.0 };
        self.draw_field(
            fb,
            21.5,
            170.0,
            dsz,
            BLACK,
            &format!("{} ~ {}", mn, mx),
            2,
            if mn > 9999 { 150 } else { 152 },
            Some(WHITE),
        ); // 1490/1491 place x21.5 (cont641)
        let off = s.bowpageoffset.clamp(0.0, 50.0) as i32;
        let howmanybows = hs_core::howmany_bows(s.yourbow) as i32;
        for i in 1..=5i32 {
            let bid = (off + i) as usize;
            if bid as i32 > howmanybows {
                break;
            }
            let w = match WEAPONS.get(bid - 1) {
                Some(w) => w,
                None => continue,
            };
            let row_y = 38.0 * i as f32 - 3.35; // true origin: 1496@(196.5,-39.35)+puty 38i+36 (cont651)
            let owned = bid as f64 == s.yourbow;
            let older = (bid as f64) < s.yourbow;
            let atktxt = if bid >= 49 {
                "???".to_string()
            } else {
                format!("{}", as_i(w.atk_rep))
            }; // w49-51a is "???" string in SWF (cont483)
            let locked = s.totalscore < w.req_s;
            if older {
                self.draw_field(
                    fb,
                    192.0,
                    row_y + 9.85,
                    16.0,
                    BLACK,
                    "",
                    2,
                    177,
                    Some(WHITE),
                ); // 1461 textw176.95 rel-place +9.85 (cont651)
            } else if owned {
                self.draw_field(
                    fb,
                    192.0,
                    row_y + 7.85,
                    16.0,
                    BLACK,
                    w.name,
                    2,
                    177,
                    Some(WHITE),
                );
                self.draw_field(fb, 386.0, row_y, 25.0, BLACK, &atktxt, 1, 50, Some(WHITE)); // 1462 rel-place +2 (cont651)
                self.draw_field(
                    fb,
                    454.0,
                    row_y + 7.8,
                    16.0,
                    [255, 0, 0],
                    "You have this bow.",
                    0,
                    177,
                    Some(WHITE),
                ); // 1465 rel-place +7.8 (Flash Projector baseline-matched)
            } else if locked {
                let need = (w.req_s - s.totalscore) as i64;
                self.draw_field(
                    fb,
                    193.0,
                    row_y + 6.8,
                    16.0,
                    BLACK,
                    &format!("- {} more points required -", need),
                    1,
                    376,
                    Some(WHITE),
                ); // 1466 rel-place +6.8 (Flash Projector baseline-matched)
            } else {
                let cost = sim.bow_cost(bid).unwrap_or(0.0);
                self.draw_field(
                    fb,
                    192.0,
                    row_y + 7.85,
                    16.0,
                    BLACK,
                    w.name,
                    2,
                    177,
                    Some(WHITE),
                );
                self.draw_field(fb, 386.0, row_y, 25.0, BLACK, &atktxt, 1, 50, Some(WHITE)); // 1464 rel-place +2 (cont651)
                self.draw_field(
                    fb,
                    454.0,
                    row_y,
                    25.0,
                    BLACK,
                    &apply_commas(cost),
                    0,
                    128,
                    Some(WHITE),
                ); // 1459 rel-place +2, shares ATK baseline (cont651)
                Self::draw_disc(fb, 592.0, row_y, [0, 0, 0]); // btn1460 disc (shape1193), frame1 only (cont680)
                Self::zone(
                    zones,
                    592.0,
                    row_y,
                    30.0,
                    28.0,
                    UiAction::BuyBow(bid),
                    w.name,
                ); // buy btn place rel row origin (1460) (cont651)
            }
        }
        // page_txt rel1496 (148.95,289.4) => abs (345.45,250.05); prev 1468 (98.4,287.35)=>abs (294.9,248) 35x29;
        // next 1469 flipped (308.3,287.4)=>abs (504.8,248.05); back 1482 (-6.4,287.4)=>abs (190.1,248.05) 90x33;
        // curiosity 1488 in 1489 rel1496 (328.8,287.4)=>abs (525.3,248.05) -> frame8 (level>=30 gate in 1489 load)
        let page_text = StackStr::new(format_args!("Page {}", off / 5 + 1));
        self.draw_field(
            fb,
            345.45,
            248.0,
            23.0,
            BLACK,
            page_text.as_str(),
            1,
            110,
            Some(WHITE),
        ); // 1470 text-left=345.45 (cont370; was 343)
        Self::draw_arrow_tri(fb, 294.9, 248.0, 0);
        Self::draw_arrow_tri(fb, 470.3, 248.05, 1);
        self.draw_swf_button(
            fb,
            190.1,
            248.05,
            88.0,
            31.0,
            2.0,
            [204, 102, 51],
            "MISSION",
            20.0,
            22.0,
        );
        Self::zone(
            zones,
            294.4,
            247.5,
            35.0,
            29.0,
            UiAction::Page(Panel::Shop, -1),
            "bowprev",
        ); // shape1152 @-0.5,-0.5
        Self::zone(
            zones,
            469.8,
            247.55,
            35.0,
            29.0,
            UiAction::Page(Panel::Shop, 1),
            "bownext",
        ); // 1469 flipped scaleX-1: hit x469.8..504.8 (was disjoint!)
        Self::zone(
            zones,
            189.1,
            247.05,
            90.0,
            33.0,
            UiAction::OpenPanel(Panel::Menu),
            "back",
        ); // shape1482 hit 90x33 @-1,-1
        if s.level >= 30.0 {
            self.draw_swf_button(
                fb,
                525.3,
                248.05,
                88.0,
                31.0,
                2.0,
                [0, 255, 0],
                "???",
                20.0,
                22.0,
            );
            Self::zone(
                zones,
                524.3,
                247.05,
                90.0,
                33.0,
                UiAction::OpenPanel(Panel::Curiosity),
                "curiosity",
            );
        } // btn1488 hit 90x33
        let _ = pack;
    }

    fn render_curiosity(
        &self,
        sim: &Sim,
        pack: &AssetPack,
        fb: &mut Framebuffer,
        zones: &mut Vec<Zone>,
    ) {
        // Frame 8: 1544 spreset (490.6,58.15), 1553 fortune (491,109.55), 1568 ascend (491.1,199.6)
        let s = &sim.save;
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            431.8,
            24.0,
            22.0,
            BLACK,
            "CURIOSITY SHOP",
            1.0,
        );
        self.draw_layout_line(fb, FontSlot::Bold, 130.45, 86.0, 12.0, BLACK, "SCORE", 1.0);
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            120.45,
            154.2,
            12.0,
            BLACK,
            "DAMAGE",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            130.45,
            232.55,
            12.0,
            BLACK,
            "MESOS",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            364.0,
            168.0,
            16.0,
            BLACK,
            "Stat Sheet",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            525.0,
            163.0,
            25.0,
            BLACK,
            "1234",
            1.0,
        );
        self.draw_field(
            fb,
            5.0,
            102.0,
            23.0,
            BLACK,
            &apply_commas(s.totalscore),
            2,
            169,
            Some(WHITE),
        ); // 1555 textw168.5
        self.draw_field(
            fb,
            21.5,
            248.0,
            25.0,
            BLACK,
            &apply_commas(s.mesos),
            2,
            152,
            Some(WHITE),
        ); // 1554 text-left=21.5 textw152 (cont370)
        let (mn, mx) = (as_i(sim.min_damage()), as_i(sim.max_damage()));
        self.draw_field(
            fb,
            21.5,
            170.0,
            if mn > 9999 { 19.0 } else { 25.0 },
            BLACK,
            &format!("{} ~ {}", mn, mx),
            2,
            if mn > 9999 { 150 } else { 152 },
            Some(WHITE),
        ); // 1490/1491 place x21.5 (cont641)
           // spreset row: name rel1544 (-229.9,9.85) => abs (260.7,68); cost (-37.05,2)=>(453.55,60.15); buy 1541 (101,0)=>(591.6,58.15) 30x28
        if sim.sp_reset_done {
            // sprite1544 frame2 (1543 name align2 w380 abs x256.6): message only, no cost/button
            self.draw_field(
                fb,
                257.0,
                66.0,
                16.0,
                BLACK,
                "All skill points have been reset.",
                1,
                376,
                Some(WHITE),
            ); // 1543 textw376
        } else {
            let spc = sim.sp_reset_cost();
            self.draw_field(
                fb,
                261.0,
                66.0,
                16.0,
                BLACK,
                "SP Reset",
                2,
                177,
                Some(WHITE),
            ); // 1542 textw176.95
            self.draw_field(
                fb,
                454.0,
                58.0,
                25.0,
                BLACK,
                &apply_commas(spc),
                2,
                128,
                Some(WHITE),
            ); // 1540 textw128
            Self::draw_disc(fb, 591.6, 58.15, [0, 0, 0]); // btn1541 disc (cont680)
            Self::zone(
                zones,
                591.6,
                58.15,
                30.0,
                28.0,
                UiAction::BuySpReset,
                "SP Reset",
            );
        }
        // fortune row 1553 states (load script): frame3 offer when canzakum && !dynascoretype && ascents>0;
        // frame2 after any buy this session (name only, align2 w380 abs x257, no button/cost);
        // else frame1 Fortune Cookie cost1. Re-entry reload resets to load state.
        if let Some(m) = sim.fortune_msg {
            self.draw_field(fb, 257.0, 117.0, 16.0, BLACK, m, 1, 376, Some(WHITE));
        // frame2 name 1548 textw376
        } else if s.canzakum && !s.dynascoretype && s.ascents > 0.0 {
            self.draw_field(
                fb,
                261.0,
                117.0,
                16.0,
                BLACK,
                "% Score Display",
                2,
                177,
                Some(WHITE),
            ); // 1551 textw176.95
            self.draw_field(
                fb,
                454.0,
                110.0,
                25.0,
                BLACK,
                &format!("{}", sim.score_type_cost() as i64),
                2,
                128,
                Some(WHITE),
            ); // 1549 textw128; raw 9999999
            Self::draw_disc(fb, 592.0, 109.55, [0, 0, 0]); // btn1550 disc (cont680)
            Self::zone(
                zones,
                592.0,
                109.55,
                30.0,
                28.0,
                UiAction::BuyScoreType,
                "fortune",
            );
        } else {
            self.draw_field(
                fb,
                261.0,
                117.0,
                16.0,
                BLACK,
                "Fortune Cookie",
                2,
                177,
                Some(WHITE),
            );
            self.draw_field(fb, 454.0, 110.0, 25.0, BLACK, "1", 2, 128, Some(WHITE)); // 1545 textw128
            Self::draw_disc(fb, 592.0, 109.55, [0, 0, 0]); // btn1546 disc (cont680)
            Self::zone(
                zones,
                592.0,
                109.55,
                30.0,
                28.0,
                UiAction::BuyFortune,
                "fortune",
            );
        }
        // ascend row 1568: places ONLY on frame2; load gotoAndStop(2) iff sk24==11 - row invisible otherwise
        if s.sk(24) == 11.0 {
            // SWF 1568 load: sk24==11 exactly
            self.draw_field(
                fb,
                261.0,
                207.0,
                16.0,
                BLACK,
                " Ascendance Test",
                2,
                181,
                Some(WHITE),
            ); // 1566 textw180.95; leading space verbatim
               // btn1565: on(press) cost_txt=1 iff mesos>=99999999; on(releaseOutside) restores
               // "99,999,999" (dragOut counts: press-out-in-hold shows full price again, SWF-verbatim).
            let hover_asc = self.mouse.0 >= 592.1
                && self.mouse.0 < 622.1
                && self.mouse.1 >= 199.6
                && self.mouse.1 < 228.6;
            let prev_down = self.asc_prev_down.get();
            let prev_hover = self.asc_prev_hover.get();
            if self.mouse_down && !prev_down && hover_asc {
                self.asc_cost_one.set(true);
            }
            if self.mouse_down && prev_hover && !hover_asc {
                self.asc_cost_one.set(false); // dragOut -> releaseOutside text restore
            }
            if !self.mouse_down && prev_down {
                self.asc_cost_one.set(false);
            }
            self.asc_prev_down.set(self.mouse_down);
            self.asc_prev_hover.set(hover_asc);
            let asc_cost = if self.asc_cost_one.get() && s.mesos >= 99999999.0 {
                "1"
            } else {
                "99,999,999"
            };
            self.draw_field(fb, 454.0, 200.0, 25.0, BLACK, asc_cost, 2, 128, Some(WHITE)); // 1564 textw128
            self.draw_layout_line(
                fb,
                FontSlot::Regular,
                508.1,
                228.0,
                10.0,
                BLACK,
                "(non-refundable)",
                1.0,
            ); // 1567 inside 1568 @(491.1,199.6) + (-43,26.35) + xOffset 60
            Self::draw_disc(fb, 592.1, 199.6, [0, 0, 0]); // btn1565 disc (cont680)
            Self::zone(
                zones,
                592.1,
                199.6,
                30.0,
                28.0,
                UiAction::StartAscendance,
                "ascend",
            );
        }
        // totals row: btn 1561 @(592,155.2) costs 1234 mesos -> frame9.
        Self::draw_disc(fb, 592.0, 155.2, [0, 0, 0]); // btn1561 disc (cont680)
        Self::zone(
            zones,
            592.0,
            155.2,
            30.0,
            28.0,
            UiAction::BuyTotalStats,
            "totalstats",
        );
        self.draw_swf_button(
            fb,
            425.4,
            248.0,
            88.0,
            31.0,
            2.0,
            [204, 102, 51],
            "MISSION",
            20.0,
            22.0,
        );
        self.draw_swf_button(
            fb,
            533.0,
            248.0,
            88.0,
            31.0,
            2.0,
            [0, 153, 255],
            "SHOP",
            20.0,
            22.0,
        );
        // bottom: mission (425.4,248) 90x33 -> frame2; shop (533,248) 90x33 -> frame5.
        // badluck==true (bad fortune): BOTH buttons start mission 80 instead (btns 1557/1558).
        if sim.badluck {
            Self::zone(
                zones,
                424.4,
                247.0,
                90.0,
                33.0,
                UiAction::UnlockZakum,
                "to-mission-zakum",
            );
            Self::zone(
                zones,
                532.0,
                247.0,
                90.0,
                33.0,
                UiAction::UnlockZakum,
                "to-shop-zakum",
            );
        } else {
            Self::zone(
                zones,
                424.4,
                247.0,
                90.0,
                33.0,
                UiAction::OpenPanel(Panel::Menu),
                "to-mission",
            );
            Self::zone(
                zones,
                532.0,
                247.0,
                90.0,
                33.0,
                UiAction::OpenPanel(Panel::Shop),
                "to-shop",
            );
        }
        let _ = pack;
    }

    /// Flash button modeled on the baked SWF buttons (measured):
    /// 2px black stroke (analytic AA), SQUARE corners, flat
    /// saturated face, height fixed 33 (the canonical button
    /// height: hub 90x33, frame8 nav 90x33, toggles ~50x33 at .65
    /// scale), width auto-fit to the bold uppercase label with the
    /// game's own padding (~6px side ink margins on MISSION/SHOP),
    /// label ink ~14px tall centered in the 33px box (baked ink
    /// y-offset 9px in a 33px button). Faces are the sampled fills:
    /// Mission orange (204,102,51), Shop blue (0,153,255), toggle
    /// green (0,255,0) / red (255,0,0). Hover/press darken.
    /// Returns the drawn (w,h) so callers zone exactly the art.
    fn draw_game_button(
        &self,
        fb: &mut Framebuffer,
        x: f32,
        y: f32,
        label: &str,
        face: [u8; 3],
    ) -> (f32, f32) {
        let up = label.to_ascii_uppercase();
        let w = self.game_button_width(label);
        let h: f32 = 33.0;
        let hov =
            self.mouse.0 >= x && self.mouse.0 < x + w && self.mouse.1 >= y && self.mouse.1 < y + h;
        let k: f32 = if hov && self.mouse_down {
            0.75
        } else if hov {
            0.85
        } else {
            1.0
        };
        let fc = [
            (face[0] as f32 * k) as u8,
            (face[1] as f32 * k) as u8,
            (face[2] as f32 * k) as u8,
            255,
        ];
        fb.stroke_fill_rect(x, y, w, h, 2.0, [0, 0, 0, 255], fc);
        // Label: 19px bold (baked ink ~14px cap height), vertically
        // centered by field placement (ascent-adjusted by draw_field).
        self.draw_field_b(fb, x, y + 6.0, 19.0, BLACK, &up, 1, w as i32, None);
        (w, h)
    }

    /// Natural rendered width of a game button for `label`: uppercase bold
    /// 19px text plus the horizontal padding draw_game_button adds.
    fn game_button_width(&self, label: &str) -> f32 {
        let up = label.to_ascii_uppercase();
        (self.text_width_bold(19.0, &up) + 16.0).ceil()
    }

    fn render_options(&self, sim: &Sim, fb: &mut Framebuffer, zones: &mut Vec<Zone>) {
        let s = &sim.save;
        // Draw order follows SWF 1533 depths: keyboard_mc d1 (digit dim) < hotkey_mc d7
        // (pick icons) < fcurhotkey d11 (follow icon) < qual_txt d14 < toggles d23/d27.
        // Zone creation order is unchanged (hit_test is reversed: last zone wins).
        // Key-config (1533 abs (-86.15,29.35)): digit btns 1501 shape 76x64 at rel1533
        // d1 (120,100) d2 (184,100) d3 (248,100) d4 (120,148) d5 (184,148) d6 (248,148) => abs below.
        // Digit button 1501 states + key_mc shift quirk (cont323): press +16, dragOut -16,
        // release-over -16 (press->out->in->release drifts to -16 permanently, as in SWF).
        // Polling derivation mirrors Flash button events frame-to-frame.
        {
            let cells = [
                (1, 33.85, 129.35),
                (2, 97.85, 129.35),
                (3, 161.85, 129.35),
                (4, 33.85, 177.35),
                (5, 97.85, 177.35),
                (6, 161.85, 177.35),
            ];
            let (mx, my) = self.mouse;
            let hover_d: i32 = cells
                .iter()
                .find(|(_, gx, gy)| mx >= *gx && mx < gx + 76.0 && my >= *gy && my < gy + 64.0)
                .map(|(d, _, _)| *d)
                .unwrap_or(0);
            let down = self.mouse_down;
            let prev_down = self.digit_prev_down.get();
            let prev_hover = self.digit_prev_hover.get();
            let mut press_d = self.digit_press.get();
            if down && !prev_down && hover_d > 0 {
                // on(press): key_mc._y += 16
                self.digit_dy[(hover_d - 1) as usize]
                    .set(self.digit_dy[(hover_d - 1) as usize].get() + 16);
                press_d = hover_d;
            }
            if down && press_d > 0 && prev_hover == press_d && hover_d != press_d {
                // on(dragOut): key_mc._y -= 16
                self.digit_dy[(press_d - 1) as usize]
                    .set(self.digit_dy[(press_d - 1) as usize].get() - 16);
            }
            if !down && prev_down {
                // on(release) fires only when released over the pressed button: key_mc._y -= 16
                if press_d > 0 && hover_d == press_d {
                    self.digit_dy[(press_d - 1) as usize]
                        .set(self.digit_dy[(press_d - 1) as usize].get() - 16);
                }
                press_d = 0;
            }
            self.digit_press.set(press_d);
            self.digit_prev_down.set(down);
            self.digit_prev_hover.set(hover_d);
            for (d, gx, gy) in cells {
                let dy = self.digit_dy[(d - 1) as usize].get();
                let pressed_in = down && press_d == d && hover_d == d;
                if dy != 0 || pressed_in {
                    // redraw glyph zone: white patch (panel behind keys is white), face, shifted glyph.
                    // Patch = glyph ink bbox union over dy range (stays left of next cell at +64 pitch).
                    fb.fill_rect(
                        (gx + 33.0) as i32,
                        (gy as i32) - 1 + dy.min(0),
                        30,
                        24 + dy.abs(),
                        WHITE,
                    );
                    let hovered_cap = hover_d == d && (!down || pressed_in);
                    Self::draw_keycap(fb, gx, gy, (d - 1) as usize, hovered_cap, pressed_in, dy);
                } else {
                    // Idle/hover: exact SWF vector keycap + skewed letter for all six cells.
                    Self::draw_keycap(
                        fb,
                        gx,
                        gy,
                        (d - 1) as usize,
                        hover_d == d && !down,
                        false,
                        0,
                    );
                }
            }
        }
        // Picking: hotkey choice icons (1514 sprites in hotkey_mc d7 @rel1533 origin):
        // animated spawn from click point (sim pick_icons, rel1533 coords -> abs via (-86.15,29.35)).
        // Normal state = icon + button1513 up tile (1510 black@128 exact rounded rect).
        // Hover/press (1513 over==down char 1511): icon full-strength (shottype 1415 art;
        // st1 arrow uses exact vector strokes) + red 1511 rounded-rect frame.
        if sim.now_picking {
            let (mx, my) = self.mouse;
            for ic in &sim.pick_icons {
                let ax = -86.15 + ic.x as f32;
                let ay = 29.35 + ic.y as f32;
                let st = ic.st.clamp(1, 14);
                let hovered = mx >= ax - 0.5 && mx < ax + 32.5 && my >= ay - 0.5 && my < ay + 32.5;
                if hovered && st >= 2 {
                    swf_vectors::draw_shottype_icon(fb, st, ax, ay, 1.0, sim.is_vector_quality());
                    swf_vectors::draw_stroke_transformed(
                        fb,
                        swf_vectors::HOTKEY_FRAME_OPS,
                        ax,
                        ay,
                        1.0,
                        1.0,
                        2.0,
                        [255, 0, 0, 255],
                        true,
                    );
                } else if hovered {
                    // st1: plain-arrow icon (1172 placed at sprite (8.5,13.35) in 1514 f1) full-strength + frame
                    Self::draw_intro_arrow(fb, ax + 8.5, ay + 13.35, 1.0, [0, 0, 0, 255]);
                    swf_vectors::draw_stroke_transformed(
                        fb,
                        swf_vectors::HOTKEY_FRAME_OPS,
                        ax,
                        ay,
                        1.0,
                        1.0,
                        2.0,
                        [255, 0, 0, 255],
                        true,
                    );
                } else {
                    if st >= 2 {
                        swf_vectors::draw_shottype_icon(
                            fb,
                            st,
                            ax,
                            ay,
                            1.0,
                            sim.is_vector_quality(),
                        );
                    } else {
                        Self::draw_intro_arrow(fb, ax + 8.5, ay + 13.35, 1.0, [0, 0, 0, 255]);
                    }
                    swf_vectors::draw_fill_transformed(
                        fb,
                        swf_vectors::HOTKEY_FRAME_OPS,
                        ax,
                        ay,
                        1.0,
                        1.0,
                        [0, 0, 0, 128],
                    );
                }
            }
        }
        // curhotkey follow (1533 enterFrame, d11): icon at (mouse.x, mouse.y-32), frame = hovered digit's st (1501 rollOver), blank(frame1) elsewhere.
        // While picking it freezes at the click point (enterFrame gated on !nowpicking).
        if sim.now_picking {
            let (px, py) = sim.pick_cursor;
            // SWF rollOver is ungated: hovering another digit while picking
            // re-frames the frozen icon to that digit's st (position frozen,
            // frame follows rollOver; rollOut gated on !nowpicking) (cont667).
            let mut st = sim.pick_cursor_st;
            for (d, gx, gy) in [
                (1, 33.85f32, 129.35f32),
                (2, 97.85, 129.35),
                (3, 161.85, 129.35),
                (4, 33.85, 177.35),
                (5, 97.85, 177.35),
                (6, 161.85, 177.35),
            ] {
                if self.mouse.0 >= gx
                    && self.mouse.0 < gx + 76.0
                    && self.mouse.1 >= gy
                    && self.mouse.1 < gy + 64.0
                {
                    let q = s.keyconfig[(d - 1) as usize] as i32;
                    if (1..=14).contains(&q) {
                        st = q;
                    }
                    break;
                }
            }
            if (2..=14).contains(&st) {
                swf_vectors::draw_shottype_icon(
                    fb,
                    st,
                    px as f32,
                    py as f32,
                    195.0 / 256.0,
                    sim.is_vector_quality(),
                );
            }
        } else {
            let (mx, my) = self.mouse;
            if mx >= 0.0 {
                // SWF: curhotkey follows mouse always (!nowpicking); frame = hovered digit's
                // keyconfig st (rollOver), else frame1 blank (rollOut) (cont456).
                // Skip blitting shottype[0] since it is 100% transparent.
                let mut st = 1i32;
                for (d, gx, gy) in [
                    (1, 33.85, 129.35),
                    (2, 97.85, 129.35),
                    (3, 161.85, 129.35),
                    (4, 33.85, 177.35),
                    (5, 97.85, 177.35),
                    (6, 161.85, 177.35),
                ] {
                    if mx >= gx && mx < gx + 76.0 && my >= gy && my < gy + 64.0 {
                        st = s.keyconfig[(d - 1) as usize] as i32;
                        break;
                    }
                }
                if st > 1 {
                    swf_vectors::draw_shottype_icon(
                        fb,
                        st.clamp(1, 14),
                        mx,
                        my - 32.0,
                        195.0 / 256.0,
                        sim.is_vector_quality(),
                    );
                }
            }
        }
        // Static labels (SWF 1533 abs = rel + (-86.15, 29.35)).
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            46.85,
            14.9,
            27.0,
            BLACK,
            "Key Config",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            412.9,
            10.9,
            20.0,
            BLACK,
            "Quality",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            372.1,
            62.55,
            18.0,
            BLACK,
            "Maple Damage Numbers",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            404.9,
            94.15,
            14.0,
            BLACK,
            "(Turning this off will make the game",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            469.9,
            111.15,
            14.0,
            BLACK,
            "run smoother.)",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            397.95,
            143.35,
            20.0,
            BLACK,
            "Accident Prevention",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            399.9,
            173.55,
            14.0,
            BLACK,
            "(Sometimes it'll fire if you hit a hotkey",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            399.9,
            190.55,
            14.0,
            BLACK,
            "while charging a shot. This option will",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            418.9,
            208.55,
            14.0,
            BLACK,
            "make you click again to shoot.)",
            1.0,
        );
        self.draw_field(
            fb,
            490.0,
            11.0,
            20.0,
            BLACK,
            sim.qual_display(),
            0,
            105,
            Some(WHITE),
        ); // qual_txt 1516 abs (490.1,10.9) w105 fh20 align0
        Self::draw_disc(fb, 600.8, 7.25, [0, 0, 0]);
        Self::zone(
            zones,
            600.8,
            7.25,
            30.0,
            28.0,
            UiAction::CycleQuality,
            "quality",
        ); // btn 1517 cycles _quality only (not dmggfx)
           // Toggles are SWF sprites 1532 (dmggfx) abs (582.8,60.55) and 1527 (oops) abs (582.8,139.95), scale .65 => 48x31.6
        Self::zone(
            zones,
            582.8,
            60.55,
            49.0,
            32.6,
            UiAction::ToggleDmgGfx,
            "dmggfx-toggle",
        );
        Self::zone(
            zones,
            582.8,
            139.95,
            49.0,
            32.6,
            UiAction::ToggleOops,
            "oops-toggle",
        );
        // Vector toggle buttons (replacing baked toggle_dmg_f*/toggle_oops_f* bitmaps).
        if s.dmggfx {
            self.draw_swf_button(
                fb,
                582.8,
                60.55,
                48.0,
                31.6,
                2.1,
                [0, 255, 0],
                "ON",
                26.0,
                24.7,
            );
        } else {
            self.draw_swf_button(
                fb,
                582.8,
                60.55,
                48.0,
                31.6,
                2.1,
                [255, 0, 0],
                "OFF",
                22.1,
                23.4,
            );
        }
        if s.oops {
            self.draw_swf_button(
                fb,
                582.8,
                139.95,
                48.0,
                31.6,
                2.1,
                [0, 255, 0],
                "ON",
                26.0,
                24.7,
            );
        } else {
            self.draw_swf_button(
                fb,
                582.8,
                139.95,
                48.0,
                31.6,
                2.1,
                [255, 0, 0],
                "OFF",
                22.1,
                23.4,
            );
        }
        self.draw_swf_button(
            fb,
            458.95,
            238.25,
            88.0,
            31.0,
            2.0,
            [204, 102, 51],
            "MISSION",
            20.0,
            22.0,
        );
        Self::zone(
            zones,
            457.95,
            237.25,
            90.0,
            33.0,
            UiAction::OpenPanel(Panel::Menu),
            "back",
        ); // btn1482 hit 90x33 @-1,-1, place abs (458.95,238.25)
           // More Options entry (shell feature): resolution + save
           // transfer live on their own panel so the baked SWF Options
           // art stays untouched. Game-styled button in the empty
           // white area below the keycap grid (no baked art there).
        fb.fill_rect(24, 248, 220, 40, WHITE);
        let (bw, bh) = self.draw_game_button(fb, 33.0, 252.0, "More Options", [204, 102, 51]);
        Self::zone(
            zones,
            33.0,
            252.0,
            bw,
            bh,
            UiAction::OpenPanel(Panel::MoreOptions),
            "more-options-open",
        );
        for (d, gx, gy) in [
            (1, 33.85, 129.35),
            (2, 97.85, 129.35),
            (3, 161.85, 129.35),
            (4, 33.85, 177.35),
            (5, 97.85, 177.35),
            (6, 161.85, 177.35),
        ] {
            Self::zone(
                zones,
                gx,
                gy,
                76.0,
                64.0,
                UiAction::KeyPickDigit(d),
                "keydigit",
            );
        }
        if sim.now_picking {
            for ic in &sim.pick_icons {
                let ax = -86.15 + ic.x as f32;
                let ay = 29.35 + ic.y as f32;
                Self::zone(
                    zones,
                    ax - 0.5,
                    ay - 0.5,
                    33.0,
                    33.0,
                    UiAction::KeyAssign(ic.st),
                    "hotkey-choice",
                ); // btn1513 hit shape1512 33x33 @-0.5,-0.5
            }
        }
    }

    /// More Options panel (shell feature, Options sub-view): resolution
    /// toggle (toggle-green/red family) + save-transfer entry +
    /// return, all Flash-styled buttons.
    /// The resolution button label carries the current mode in the
    /// game font ("Resolution: 1x" etc.); clicking cycles the mode.
    fn render_more_options(&self, sim: &Sim, fb: &mut Framebuffer, zones: &mut Vec<Zone>) {
        fb.fill_rect(0, 0, 640, 300, WHITE);
        self.draw_text_bold(fb, 24, 14, 20.0, BLACK, "MORE OPTIONS");
        // Resolution row (mirrors the quality row: label left, value
        // button right). Button = toggle family: green face for a
        // fixed mode, red for Dynamic (the ON/OFF toggle colors).
        self.draw_text_bold(fb, 120.0 as i32, 66, 16.0, BLACK, "Resolution");
        let res_face: [u8; 3] = if hs_core::res_scale_factor(sim.save.res_scale) > 0 {
            [0, 255, 0]
        } else {
            [255, 0, 0]
        };
        let (bw, bh) = self.draw_game_button(
            fb,
            400.0,
            60.0,
            &sim.res_scale_name().to_ascii_uppercase(),
            res_face,
        );
        Self::zone(
            zones,
            400.0,
            60.0,
            bw,
            bh,
            UiAction::CycleResScale,
            "res-scale",
        );
        // Save Transfer nav button (Shop blue), aligned under the
        // resolution value button (right-aligned column, 40px pitch
        // below the resolution row — same x-edge as the toggle).
        let (bw, bh) = self.draw_game_button(fb, 400.0, 100.0, "Save Transfer", [0, 153, 255]);
        Self::zone(
            zones,
            400.0,
            100.0,
            bw,
            bh,
            UiAction::OpenPanel(Panel::Transfer),
            "transfer-open",
        );
        // Local save-slots entry: open the 3-slot load/switch picker.
        let (bw, bh) = self.draw_game_button(fb, 400.0, 140.0, "Save Slots", [0, 153, 255]);
        Self::zone(
            zones,
            400.0,
            140.0,
            bw,
            bh,
            UiAction::SwitchSlot,
            "slots-open",
        );
        // Bottom nav buttons match Curiosity Shop layout: MISSION (orange) + OPTIONS (Missions-page teal).
        self.draw_swf_button(
            fb,
            425.4,
            248.0,
            88.0,
            31.0,
            2.0,
            [204, 102, 51],
            "MISSION",
            20.0,
            22.0,
        );
        Self::zone(
            zones,
            424.4,
            247.0,
            90.0,
            33.0,
            UiAction::OpenPanel(Panel::Menu),
            "to-mission",
        );
        self.draw_swf_button(
            fb,
            533.0,
            248.0,
            88.0,
            31.0,
            2.0,
            [0, 153, 102],
            "OPTIONS",
            18.0,
            21.7,
        );
        Self::zone(
            zones,
            532.0,
            247.0,
            90.0,
            33.0,
            UiAction::OpenPanel(Panel::Options),
            "more-options-back",
        );
    }

    /// Save-transfer panel (shell feature, Options sub-view): button rows
    /// for local/clipboard/cloud routes + wrapped feedback/code text.
    /// All actions are shell-executed (clipboard/files/network live in
    /// hs-app/hs-web); this painter only routes intent and paints the
    /// sim.transfer_msg status the shell last set.
    fn render_transfer(&self, sim: &Sim, fb: &mut Framebuffer, zones: &mut Vec<Zone>) {
        fb.fill_rect(0, 0, 640, 300, WHITE);
        self.draw_text_bold(fb, 24, 14, 20.0, BLACK, "Save Transfer");
        let rows: [(&str, UiAction); 6] = [
            ("Export code (copy)", UiAction::ExportCode),
            ("Export file (.json)", UiAction::ExportFile),
            ("Import code (paste, replaces save)", UiAction::ImportCode),
            ("Import file (replaces save)", UiAction::ImportFile),
            ("Cloud upload (Google Drive)", UiAction::CloudUpload),
            ("Cloud download (Google Drive)", UiAction::CloudDownload),
        ];
        for (i, (label, action)) in rows.iter().enumerate() {
            // Canonical 33px buttons on a 40px pitch (2px pitch over
            // the 33px height + breathing room, like nav rows).
            let y = 48.0 + (i as f32) * 40.0;
            let (bw, bh) = self.draw_game_button(fb, 24.0, y, label, [0, 153, 255]);
            Self::zone(zones, 24.0, y, bw, bh, action.clone(), "transfer");
        }
        // Feedback / exported code: right-hand column beside the button
        // rows, clipped above the back button. The old layout started at
        // y=296 on a 300px stage — any message (worst: the exported HS1
        // code fallback) drew off-screen. Clip at y=230 so text can never
        // spill past the panel; HS1 codes hard-break across lines.
        if !sim.transfer_msg.is_empty() {
            self.draw_text_wrapped_clipped(fb, 340, 52, 14.0, BLACK, &sim.transfer_msg, 288, 216);
        }
        let (bw, bh) = self.draw_game_button(fb, 457.95, 237.25, "More Options", [204, 102, 51]);
        Self::zone(
            zones,
            457.95,
            237.25,
            bw,
            bh,
            UiAction::OpenPanel(Panel::MoreOptions),
            "transfer-back",
        );
    }

    /// Import compare dialog (BTD6/Steam cloud-conflict style): the
    /// current save and the incoming one side by side, each card
    /// showing its date and key stats, the newer one tagged LATEST.
    /// The player must press Use on exactly one card (no dismiss).
    fn render_compare(&self, sim: &Sim, fb: &mut Framebuffer, zones: &mut Vec<Zone>) {
        fb.fill_rect(0, 0, 640, 300, WHITE);
        self.draw_text_bold(fb, 24, 12, 20.0, BLACK, "CHOOSE A SAVE");
        let Some(pending) = &sim.pending_import else {
            return;
        };
        let slot = pending.slot as usize;
        let cur = sim
            .slots
            .slots
            .get(slot)
            .and_then(|o| o.as_ref())
            .unwrap_or(&sim.save);
        let inc = &pending.incoming;
        let now = hs_core::save::wall_now_ms();
        let newer = hs_core::latest_side(cur.saved_at_ms, inc.saved_at_ms);
        let left_title = if slot == sim.slots.active as usize {
            "THIS DEVICE".to_string()
        } else {
            format!("THIS DEVICE / SLOT {}", slot + 1)
        };
        let titles = [left_title, sim.pending_import_source.clone()];
        let saves = [cur, inc];
        let actions = [UiAction::KeepCurrentSave, UiAction::UseIncomingSave];
        for i in 0..2 {
            let s = saves[i];
            let x = 16.0 + i as f32 * 308.0;
            let y = 44.0;
            let (w, h) = (300.0, 190.0);
            let border = if newer == Some(i) {
                [255, 200, 0, 255]
            } else {
                [40, 70, 110, 255]
            };
            fb.stroke_fill_rect(
                x,
                y,
                w,
                h,
                if newer == Some(i) { 4.0 } else { 2.0 },
                border,
                [220, 235, 250, 255],
            );
            self.draw_text_bold(
                fb,
                (x + 10.0) as i32,
                (y + 8.0) as i32,
                14.0,
                BLACK,
                &titles[i],
            );
            fb.pill(x + 8.0, y + 28.0, w - 16.0, 22.0, 8.0, [30, 60, 110, 255]);
            self.draw_text(
                fb,
                (x + 14.0) as i32,
                (y + 33.0) as i32,
                12.0,
                [255, 255, 255],
                &format!("Saved {}", hs_core::save_age_text(s.saved_at_ms, now)),
            );
            // Absolute date only when it adds information (the age text
            // falls back to the absolute date itself when very old).
            let age = hs_core::save_age_text(s.saved_at_ms, now);
            let date = hs_core::save_date_text(s.saved_at_ms);
            if age != date {
                self.draw_text(
                    fb,
                    (x + 14.0) as i32,
                    (y + 54.0) as i32,
                    11.0,
                    [60, 60, 60],
                    &date,
                );
            }
            self.draw_text_bold(
                fb,
                (x + 10.0) as i32,
                (y + 70.0) as i32,
                13.0,
                BLACK,
                &hs_core::save_summary_text(s),
            );
            self.draw_text(
                fb,
                (x + 10.0) as i32,
                (y + 90.0) as i32,
                12.0,
                [60, 60, 60],
                &format!("{} total score", s.totalscore),
            );
            if newer == Some(i) {
                fb.fill_rect(
                    (x + 190.0) as i32,
                    (y + h - 2.0) as i32,
                    110,
                    16,
                    [255, 200, 0, 255],
                );
                self.draw_text_bold(
                    fb,
                    (x + 196.0) as i32,
                    (y + h + 1.0) as i32,
                    11.0,
                    [160, 40, 0],
                    "LATEST SAVE",
                );
            }
            // Center the auto-sized button within the card; the old
            // fixed x+100 left edge assumed a 100px-wide button.
            let by = y + h - 42.0;
            let bw0 = (self.text_width_bold(19.0, "USE") + 16.0).ceil();
            let bx = x + (w - bw0) / 2.0;
            let (bw, bh) = self.draw_game_button(fb, bx, by, "Use", [0, 170, 0]);
            Self::zone(zones, bx, by, bw, bh, actions[i].clone(), "compare");
        }
    }

    /// Three-slot picker (BTD6-style card chooser, same visual language as
    /// the import compare dialog). Used for local slot switch/load, to choose
    /// a destination (import/code/file/cloud download) or a source (export
    /// code/file, cloud upload), and to pick one of the 3 independent Google
    /// Drive cloud save slots. Empty source/download slots are not selectable.
    fn render_slot_picker(&self, sim: &Sim, fb: &mut Framebuffer, zones: &mut Vec<Zone>) {
        fb.fill_rect(0, 0, 640, 300, WHITE);
        let now = hs_core::save::wall_now_ms();
        let active = sim.slots.active as usize;
        let picker = sim.slot_picker.as_ref();
        let flow = picker.map(|p| &p.flow);
        let is_switch = flow.map(|f| f.is_switch()).unwrap_or(false);
        let is_source = flow.map(|f| f.is_source()).unwrap_or(false);
        let is_upload = flow.map(|f| f.is_upload()).unwrap_or(false);
        let is_cloud = flow.map(|f| f.is_cloud_slots()).unwrap_or(false);
        let is_cloud_upload_target = flow.map(|f| f.is_cloud_upload_target()).unwrap_or(false);
        let is_cloud_download_source = flow.map(|f| f.is_cloud_download_source()).unwrap_or(false);
        let cloud_upload_meta = flow.and_then(|f| f.cloud_upload_meta());
        let import_src = flow.and_then(|f| f.import_source());
        let slot_slice: &[Option<hs_core::Save>] = flow
            .and_then(|f| f.cloud_slots().map(|s| s.as_slice()))
            .unwrap_or(&sim.slots.slots);
        let slot_count = if is_cloud {
            hs_core::cloud::CLOUD_SLOT_COUNT
        } else {
            hs_core::SLOT_COUNT
        };

        // Card frame: three full-width rows. The header (title + Cancel)
        // aligns to these outer edges; in-card content uses `pad`. The
        // action buttons share one left edge (`btn_bx`) so Load lines up
        // with New game / Import here without overflowing the card.
        let card_x = 16.0_f32;
        let card_w = 608.0_f32;
        let card_right = card_x + card_w;
        let card_pad = 12.0_f32;

        // Size the shared button column to the widest label this flow can
        // show: source/export flows have only Export / Back up / Download on
        // occupied slots (empties are unselectable); cloud upload target has
        // Overwrite / Upload here; switch has Load + New game; the
        // destination/default flows have Use slot + Import here.
        let max_btn_w = if is_cloud_upload_target {
            self.game_button_width("Overwrite")
                .max(self.game_button_width("Upload here"))
        } else if is_cloud_download_source {
            self.game_button_width("Download")
        } else if is_source {
            if is_upload {
                self.game_button_width("Back up")
            } else {
                self.game_button_width("Export")
            }
        } else if is_switch {
            self.game_button_width("Load")
                .max(self.game_button_width("New game"))
        } else {
            self.game_button_width("Use slot")
                .max(self.game_button_width("Import here"))
        };
        // Widest button's right edge sits at the content right; all share bx.
        let btn_bx = card_right - card_pad - max_btn_w;

        let title = if flow.is_none() {
            "SAVE SLOTS"
        } else if is_cloud_upload_target {
            "CLOUD UPLOAD — CLOUD SLOT"
        } else if is_cloud_download_source {
            "CLOUD DOWNLOAD — CLOUD SLOT"
        } else if is_upload {
            "CLOUD UPLOAD — LOCAL SLOT"
        } else if is_switch {
            "SELECT A SAVE SLOT"
        } else if import_src.is_some() {
            "IMPORT SAVE — CHOOSE DESTINATION"
        } else if is_source {
            "EXPORT — CHOOSE A SLOT"
        } else {
            "CHOOSE A SLOT"
        };
        self.draw_text_bold(fb, card_x as i32, 14, 19.0, BLACK, title);
        if let Some((src_save, local_slot)) = cloud_upload_meta {
            self.draw_text(
                fb,
                card_x as i32,
                34,
                12.0,
                [60, 60, 60],
                &format!(
                    "From Local Slot {} ({})",
                    local_slot + 1,
                    hs_core::save_summary_text(src_save)
                ),
            );
        } else if is_cloud_download_source {
            self.draw_text(
                fb,
                card_x as i32,
                34,
                12.0,
                [60, 60, 60],
                "Google Drive — 3 independent cloud slots",
            );
        } else if let Some(src) = import_src {
            self.draw_text(
                fb,
                card_x as i32,
                34,
                12.0,
                [60, 60, 60],
                &format!("Incoming: {src}"),
            );
        }
        // Explicit cancel/back (top-right); the modal has no Esc/outside dismiss.
        let cx = card_right - self.game_button_width("Cancel");
        let (cw, ch) = self.draw_game_button(fb, cx, 10.0, "Cancel", [150, 150, 150]);
        Self::zone(
            zones,
            cx,
            10.0,
            cw,
            ch,
            UiAction::CancelSlotPicker,
            "slot-cancel",
        );

        let top = 52.0;
        let row_h = 72.0;
        for (i, save_slot) in slot_slice.iter().enumerate().take(slot_count) {
            let y = top + i as f32 * row_h;
            let x = 16.0;
            let w = 608.0;
            let h = 64.0;
            let save = save_slot.as_ref();
            let is_active = !is_cloud && i == active;
            let border = if is_cloud {
                [0, 130, 150, 255]
            } else if is_active {
                [255, 200, 0, 255]
            } else {
                [40, 70, 110, 255]
            };
            let fill = if is_cloud {
                [220, 245, 245, 255]
            } else {
                [220, 235, 250, 255]
            };
            fb.stroke_fill_rect(x, y, w, h, if is_active { 4.0 } else { 2.0 }, border, fill);
            let head = if is_cloud {
                format!("CLOUD SLOT {}", i + 1)
            } else if is_active {
                format!("SLOT {} — ACTIVE", i + 1)
            } else {
                format!("SLOT {}", i + 1)
            };
            self.draw_text_bold(fb, (x + 12.0) as i32, (y + 8.0) as i32, 14.0, BLACK, &head);

            match save {
                Some(s) => {
                    self.draw_text(
                        fb,
                        (x + 12.0) as i32,
                        (y + 28.0) as i32,
                        11.0,
                        [30, 60, 110],
                        &format!("Saved {}", hs_core::save_age_text(s.saved_at_ms, now)),
                    );
                    self.draw_text(
                        fb,
                        (x + 12.0) as i32,
                        (y + 44.0) as i32,
                        12.0,
                        BLACK,
                        &hs_core::save_summary_text(s),
                    );
                    let score_str = format!("{} score", s.totalscore);
                    let score_w = self.layout_width_only(FontSlot::Regular, 11.0, &score_str);
                    let score_x = (btn_bx - 12.0 - score_w).max(x + 200.0);
                    self.draw_text(
                        fb,
                        score_x as i32,
                        (y + 10.0) as i32,
                        11.0,
                        [60, 60, 60],
                        &score_str,
                    );
                    let (label, btn_color) = if is_cloud_upload_target {
                        ("Overwrite", [204, 102, 51])
                    } else if is_cloud_download_source {
                        ("Download", [0, 170, 0])
                    } else if is_source {
                        (if is_upload { "Back up" } else { "Export" }, [0, 170, 0])
                    } else if is_switch {
                        ("Load", [0, 170, 0])
                    } else {
                        ("Use slot", [0, 170, 0])
                    };
                    let bx = btn_bx;
                    let by = y + (h - 30.0) / 2.0;
                    let (bw, bh) = self.draw_game_button(fb, bx, by, label, btn_color);
                    Self::zone(
                        zones,
                        bx,
                        by,
                        bw,
                        bh,
                        UiAction::PickSlot(i as u8),
                        "slot-pick",
                    );
                }
                None => {
                    let empty_label = if is_cloud {
                        "Empty cloud slot"
                    } else {
                        "Empty slot"
                    };
                    self.draw_text(
                        fb,
                        (x + 12.0) as i32,
                        (y + 30.0) as i32,
                        12.0,
                        [120, 120, 120],
                        empty_label,
                    );
                    if is_source {
                        let sub = if is_cloud_download_source {
                            "(no cloud save)"
                        } else {
                            "(no save to select)"
                        };
                        self.draw_text(
                            fb,
                            (x + 12.0) as i32,
                            (y + 47.0) as i32,
                            10.0,
                            [150, 150, 150],
                            sub,
                        );
                    } else {
                        let label = if is_cloud_upload_target {
                            "Upload here"
                        } else if is_switch {
                            "New game"
                        } else {
                            "Import here"
                        };
                        let bx = btn_bx;
                        let by = y + (h - 30.0) / 2.0;
                        let (bw, bh) = self.draw_game_button(fb, bx, by, label, [0, 170, 0]);
                        Self::zone(
                            zones,
                            bx,
                            by,
                            bw,
                            bh,
                            UiAction::PickSlot(i as u8),
                            "slot-pick",
                        );
                    }
                }
            }
        }
    }

    fn render_ascend_nag(&self, sim: &Sim, fb: &mut Framebuffer, zones: &mut Vec<Zone>) {
        // Frame 13: nag_mc 1632 @(16,8.9). Pack frame_13 bg has PAGE-1 text baked in, so pages
        // 2-4 must erase the text area and draw their own (pages 2/3 decoded 1617/1618 glyphs).
        const P2: &str = "If you want this game to remain fun, you'll click the green button. Doing so will reset your earned BP to 200 (The result of 16 ascents, from 5BP for the first to 20BP for the 16th). You'll be able to redistribute those on the next screen. After that, you'll get 20BP every ascent.\n\nIf you're a stubborn you-know-what who loves bragging about being able to one-hit Zakum 2 at level 1 and you think you enjoy watching all 1000 arrows of hurricane cut through the screen like a warm knife through butter (you don't), then by all means click the red button. You'll keep all your precious, ill-gotten BP, and you can continue being the god of HunterStory. But you'll still only get 20 BP on subsequent ascents, and you'll always have the option of resetting your file to 200BP.\n\nI won't nag you again though. I have a heart.\nUnlike you.";
        const P3: &str = "So, those are your options. Either voluntarily reset your file to 200BP and make the game fun again, or don't and be invincible and bored. If you love HunterStory, you'll click the green button.";
        if sim.nag_page == 4 {
            fb.fill_rect(0, 16, 640, 284, WHITE);
            self.draw_field(
                fb,
                18.0,
                31.0,
                13.0,
                BLACK,
                sim.nag_text(),
                1,
                604,
                Some(WHITE),
            ); // 1620 align2 textw603.95 (was align1!)
               // Buttons 1626/1631 not baked in pack bg: shapes 1621 red / 1627 green, 307x40, black outline 4px(?) (width80 tw=4)
            let (nc, yc) = {
                let hov = |x0: f32, y0: f32| {
                    self.mouse.0 >= x0
                        && self.mouse.0 < x0 + 309.0
                        && self.mouse.1 >= y0
                        && self.mouse.1 < y0 + 42.0
                };
                let dn = self.mouse_down;
                let nc = if hov(5.85, 155.45) {
                    if dn {
                        [153u8, 0, 0]
                    } else {
                        [255, 102, 102]
                    }
                } else {
                    [255, 0, 0]
                }; // 1626 states 1621/1623/1624 (cont396)
                let yc = if hov(321.8, 156.45) {
                    if dn {
                        [0u8, 153, 0]
                    } else {
                        [102, 255, 102]
                    }
                } else {
                    [0, 255, 0]
                }; // 1631 states 1627/1629/1630
                (nc, yc)
            };
            // cont685: shapes 1621/1627 path 305x38, 4px stroke (lineW80), black
            // outline; analytic coverage at true fractional places (was hard
            // fill_rect with no border at all).
            fb.stroke_fill_rect(
                7.85,
                157.45,
                305.0,
                38.0,
                4.0,
                [0, 0, 0, 255],
                [nc[0], nc[1], nc[2], 255],
            );
            fb.stroke_fill_rect(
                323.8,
                158.45,
                305.0,
                38.0,
                4.0,
                [0, 0, 0, 255],
                [yc[0], yc[1], yc[2], 255],
            );
            self.draw_text_wrapped(
                fb,
                27,
                168,
                13.0,
                BLACK,
                "I want to keep my four gajillion BP and 164,817% EXP and one million DEX",
                271,
            );
            self.draw_text_wrapped(
                fb,
                350,
                168,
                13.0,
                BLACK,
                "Sure, I'll reset myself to 200 total BP",
                271,
            );
            Self::zone(
                zones,
                5.85,
                155.45,
                309.0,
                42.0,
                UiAction::AscendNagNo,
                "nag-no",
            ); // shape1621 bounds (-2,-2,307,40) => 309x42; place abs (7.85,157.45)
            Self::zone(
                zones,
                321.8,
                156.45,
                309.0,
                42.0,
                UiAction::AscendNagYes,
                "nag-yes",
            ); // shape1627 bounds (-2,-2,307,40); place abs (323.8,158.45)
        } else {
            if sim.nag_page == 1 {
                const P1_FLAT: &str = "Hey there. I've made some changes to the game. Namely, the mechanics.You see, in the past you could just ascend as much as you wanted and become godly powerful and wreck every monster in the game. And that's hardly any fun at all. So, in an attempt to make things a little more balanced, I've capped the maximum skill points per ascent at 20, lowered the effect of certain bonuses, and slightly weakened the 'special' bows. But what to do for the players who have already ascended a million times? It wouldn't be fair to forcefully yank them back to a reasonable level.So I didn't.This is all up to you.";
                self.draw_nag_records(
                    fb,
                    P1_FLAT,
                    &[
                        (89.0, 28.0, 69),
                        (16.0, 61.0, 95),
                        (13.0, 78.0, 102),
                        (4.0, 94.0, 107),
                        (16.0, 111.0, 99),
                        (30.0, 127.0, 97),
                        (271.0, 177.0, 12),
                        (244.0, 226.0, 22),
                    ],
                );
            }
            if sim.nag_page == 2 {
                self.draw_nag_records(
                    fb,
                    P2,
                    &[
                        (8.0, 28.0, 106),
                        (9.0, 45.0, 108),
                        (113.0, 61.0, 67),
                        (9.0, 94.0, 101),
                        (7.0, 111.0, 103),
                        (5.0, 127.0, 110),
                        (13.0, 144.0, 101),
                        (92.0, 160.0, 75),
                        (174.0, 193.0, 45),
                        (270.0, 226.0, 11),
                    ],
                );
            }
            if sim.nag_page == 3 {
                self.draw_nag_records(fb, P3, &[(8.0, 28.0, 104), (53.0, 45.0, 90)]);
                let noas = as_i(sim.save.ascents);
                let atxt = if noas > 500 {
                    format!("And I know you freaking love HunterStory, because you've ascended {} freaking times.", noas)
                } else if noas > 200 {
                    format!(
                        "And I know you love HunterStory a lot, because you've ascended {} times.",
                        noas
                    )
                } else if noas > 100 {
                    format!(
                        "And I know you really do, because you've ascended {} times.",
                        noas
                    )
                } else if noas > 20 {
                    format!("And I know you do, because you've ascended {} times.", noas)
                } else {
                    "And I know you do, because you've ascended 4000 times.".to_string()
                };
                self.draw_field(fb, 18.0, 77.2, 13.0, BLACK, &atxt, 1, 604, None);
            } // 1619 acount 1632f3 script thresholds; abs (18,77.2) align2 textw603.95 (cont387; was missing)
            Self::draw_arrow_tri(fb, 20.0, 250.0, 0);
            if sim.nag_page > 1 {
                Self::zone(
                    zones,
                    19.5,
                    249.5,
                    35.0,
                    29.0,
                    UiAction::AscendNagPrev,
                    "nag-prev",
                );
            } // shape1152 @-0.5,-0.5
            if sim.nag_page < 4 {
                Self::draw_arrow_tri(fb, 580.0, 250.0, 1);
                Self::zone(
                    zones,
                    579.5,
                    249.5,
                    35.0,
                    29.0,
                    UiAction::AscendNagNext,
                    "nag-next",
                );
            } // 1634 flipped scaleX-1: hit x579.5..614.5 (was disjoint)
        }
        let _ = sim.save.ascents;
    }

    fn render_ascend_alloc(&self, sim: &Sim, fb: &mut Framebuffer, zones: &mut Vec<Zone>) {
        // Frame 14: all static labels, discs, and buttons rendered procedurally.
        let s = &sim.save;
        self.draw_field(
            fb,
            7.0,
            2.35,
            25.0,
            BLACK,
            "Congratulations on beating HunterStory!",
            1,
            626,
            None,
        );
        // Exact SWF Text 1636 placed at (8.0, 28.35): size 13.0, baselines
        // 28.35 + [12.0, 28.0, 45.0, 61.0, 78.0] = [40.35, 56.35, 73.35, 89.35, 106.35],
        // with bold inline run on line 3.
        for (line, base_y) in [
            ("Or, to be precise, congratulations on beating one particular mission of this game. There's more to it than a", 40.35f32),
            ("floaty demon thing. But that floaty demon thing is special. By beating it, you've earned the option of starting", 56.35),
            ("and statistics will be saved. If you reach this point again after starting over, your bonuses will accumulate.", 89.35),
            ("Each bonus automatically gains 1 point, and you have 5 more to distribute as you wish.", 106.35),
        ] {
            let tw = self.layout_width_only(FontSlot::Regular, 13.0, line);
            self.draw_layout_line_baseline(
                fb,
                FontSlot::Regular,
                8.0 + (624.0 - tw) * 0.5,
                base_y,
                13.0,
                BLACK,
                line,
                1.0,
            );
        }
        {
            let p1 = "from level 1 with a few perks. ";
            let p2 = "Levels, mesos, experience, and skills will be lost.";
            let p3 = " Mission scores/grades";
            let w1 = self.layout_width_only(FontSlot::Regular, 13.0, p1);
            let w2 = self.layout_width_only(FontSlot::Bold, 13.0, p2);
            let w3 = self.layout_width_only(FontSlot::Regular, 13.0, p3);
            let mut lx = 8.0 + (624.0 - (w1 + w2 + w3)) * 0.5;
            self.draw_layout_line_baseline(fb, FontSlot::Regular, lx, 73.35, 13.0, BLACK, p1, 1.0);
            lx += w1;
            self.draw_layout_line_baseline(fb, FontSlot::Bold, lx, 73.35, 13.0, BLACK, p2, 1.0);
            lx += w2;
            self.draw_layout_line_baseline(fb, FontSlot::Regular, lx, 73.35, 13.0, BLACK, p3, 1.0);
        }
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            18.5,
            133.0,
            15.0,
            [0, 153, 0],
            "Bonus EXP Gain",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            56.45,
            148.75,
            15.0,
            [0, 153, 51],
            "+7% per BP",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            10.45,
            192.05,
            15.0,
            [255, 153, 0],
            "Bonus Meso Gain",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            48.4,
            207.8,
            15.0,
            [255, 153, 0],
            "+15% per BP",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            221.7,
            133.0,
            15.0,
            [255, 0, 0],
            "Bonus Starting DEX",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            295.65,
            148.7,
            15.0,
            [255, 0, 0],
            "+5 per BP",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            225.85,
            193.0,
            15.0,
            [0, 0, 255],
            "Raise Max Skill Lvl.",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            295.8,
            208.7,
            15.0,
            [0, 0, 255],
            "+1 per BP",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            443.0,
            133.0,
            15.0,
            [153, 0, 255],
            "Bonus Starting SP",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Regular,
            505.55,
            148.75,
            15.0,
            [153, 0, 255],
            "+3 per BP",
            1.0,
        );
        Self::draw_disc(fb, 151.0, 135.35, [0, 153, 51]);
        Self::draw_disc(fb, 151.0, 194.0, [255, 153, 0]);
        Self::draw_disc(fb, 377.9, 134.5, [255, 0, 0]);
        Self::draw_disc(fb, 377.9, 193.5, [0, 0, 255]);
        Self::draw_disc(fb, 589.9, 135.5, [153, 0, 255]);
        let g = sim.ascend_guilt;
        let expv = if g {
            100.0 + sim.pend[0] * 7.0
        } else {
            100.0 + (s.expbonus + sim.pend[0]) * 7.0
        };
        let mesv = if g {
            100.0 + sim.pend[1] * 15.0
        } else {
            100.0 + (s.mesobonus + sim.pend[1]) * 15.0
        };
        let dexv = if g {
            5.0 + sim.pend[2] * 5.0
        } else {
            5.0 + (s.dexbonus + sim.pend[2]) * 5.0
        };
        let skv = if g {
            sim.pend[3]
        } else {
            s.skillmax + sim.pend[3]
        };
        let spv = if g {
            sim.pend[4] * 3.0
        } else {
            (s.spbonus + sim.pend[4]) * 3.0
        };
        self.draw_field(
            fb,
            10.45,
            166.1,
            15.0,
            [0, 153, 51],
            &format!("Currently: {}%", expv as i64),
            2,
            127,
            Some(WHITE),
        ); // 1652 bonusexp (0,153,51)
        self.draw_field(
            fb,
            10.4,
            225.2,
            15.0,
            [255, 153, 0],
            &format!("Currently: {}%", mesv as i64),
            2,
            127,
            Some(WHITE),
        ); // 1649 bonusmeso (255,153,0)
        self.draw_field(
            fb,
            236.65,
            166.1,
            15.0,
            [255, 0, 0],
            &format!("Currently: {} DEX", dexv as i64),
            2,
            127,
            Some(WHITE),
        ); // 1655 bonusdex (255,0,0)
        self.draw_field(
            fb,
            236.8,
            226.1,
            15.0,
            [0, 0, 255],
            &format!("Currently: +{}", skv as i64),
            2,
            127,
            Some(WHITE),
        ); // 1658 bonusskill (0,0,255)
        self.draw_field(
            fb,
            446.55,
            166.1,
            15.0,
            [153, 0, 255],
            &format!("Currently: {} SP", spv as i64),
            2,
            127,
            Some(WHITE),
        ); // 1662 bonussp (153,0,255)
        self.draw_field(
            fb,
            10.0,
            112.0,
            13.0,
            [0, 0, 255],
            &sim.ascend_msg,
            1,
            617,
            Some(WHITE),
        ); // 1659 bpcount (0,0,255)
        Self::zone(
            zones,
            151.0,
            135.35,
            30.0,
            28.0,
            UiAction::AscendAlloc(0),
            "bp-exp",
        ); // 1663
        Self::zone(
            zones,
            151.0,
            194.0,
            30.0,
            28.0,
            UiAction::AscendAlloc(1),
            "bp-meso",
        ); // 1664
        Self::zone(
            zones,
            377.9,
            134.5,
            30.0,
            28.0,
            UiAction::AscendAlloc(2),
            "bp-dex",
        ); // 1665
        Self::zone(
            zones,
            377.9,
            193.5,
            30.0,
            28.0,
            UiAction::AscendAlloc(3),
            "bp-skill",
        ); // 1666
        Self::zone(
            zones,
            589.9,
            135.5,
            30.0,
            28.0,
            UiAction::AscendAlloc(4),
            "bp-sp",
        ); // 1667
        Self::zone(
            zones,
            494.8,
            214.85,
            135.0,
            33.0,
            UiAction::AscendResetBp,
            "bp-reset",
        ); // shape1671 bounds (-1,-1,134,32) => 135x33
        Self::zone(
            zones,
            10.0,
            253.0,
            309.0,
            42.0,
            UiAction::AscendCancel,
            "ascend-cancel",
        ); // shape1637 bounds (-2,-2,307,40) => 309x42
        Self::zone(
            zones,
            321.8,
            253.0,
            309.0,
            42.0,
            UiAction::AscendConfirm,
            "ascend-confirm",
        ); // shape1642 bounds (-2,-2,307,40)
           // Vector buttons with hover/press states (no baked bg / ButtonFace raster effect).
        let btn_fill = |bx: f32,
                        by: f32,
                        bw: f32,
                        bh: f32,
                        up: [u8; 3],
                        over: [u8; 3],
                        down: [u8; 3]|
         -> [u8; 4] {
            let hov = self.mouse.0 >= bx
                && self.mouse.0 < bx + bw
                && self.mouse.1 >= by
                && self.mouse.1 < by + bh;
            let c = if hov {
                if self.mouse_down {
                    down
                } else {
                    over
                }
            } else {
                up
            };
            [c[0], c[1], c[2], 255]
        };
        let cancel_fill = btn_fill(
            10.0,
            253.0,
            309.0,
            42.0,
            [255, 204, 204],
            [255, 153, 153],
            [255, 153, 102],
        );
        fb.stroke_fill_rect(12.0, 255.0, 305.0, 38.0, 4.0, [0, 0, 0, 255], cancel_fill);
        for (line, base_y) in [
            ("On second thought, I like my character just", 270.0f32),
            ("the way it is now (Cancel ascent)", 288.0),
        ] {
            let tw = self.layout_width_only(FontSlot::Regular, 15.0, line);
            self.draw_layout_line_baseline(
                fb,
                FontSlot::Regular,
                12.0 + (305.0 - tw) * 0.5,
                base_y,
                15.0,
                BLACK,
                line,
                1.0,
            );
        }

        let confirm_fill = btn_fill(
            321.8,
            253.0,
            309.0,
            42.0,
            [153, 255, 255],
            [153, 255, 153],
            [153, 255, 51],
        );
        fb.stroke_fill_rect(323.8, 255.0, 305.0, 38.0, 4.0, [0, 0, 0, 255], confirm_fill);
        for (line, base_y) in [
            ("I've spent my 5 BP, so let's do this! (Return", 270.0f32),
            ("character to level 1 with bonuses)", 288.0),
        ] {
            let tw = self.layout_width_only(FontSlot::Regular, 15.0, line);
            self.draw_layout_line_baseline(
                fb,
                FontSlot::Regular,
                323.8 + (305.0 - tw) * 0.5,
                base_y,
                15.0,
                BLACK,
                line,
                1.0,
            );
        }

        let reset_fill = btn_fill(
            494.8,
            214.85,
            135.0,
            33.0,
            [51, 255, 255],
            [51, 153, 255],
            [51, 153, 255],
        );
        fb.stroke_fill_rect(495.8, 215.85, 133.0, 31.0, 2.0, [0, 0, 0, 255], reset_fill);
        let rtw = self.layout_width_only(FontSlot::Bold, 20.0, "Reset BP");
        self.draw_layout_line_baseline(
            fb,
            FontSlot::Bold,
            495.8 + (133.0 - rtw) * 0.5,
            237.85,
            20.0,
            BLACK,
            "Reset BP",
            1.0,
        );
    }

    fn render_total_stats(&self, sim: &Sim, fb: &mut Framebuffer, zones: &mut Vec<Zone>) {
        // Frame 9: fields (align1 center) + vector headers & OK button.
        let s = &sim.save;
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            394.0,
            7.0,
            20.0,
            BLACK,
            "TOTAL POINTS EARNED",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            81.0,
            104.8,
            12.0,
            [255, 102, 0],
            "TOTAL DAMAGE DEALT",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            143.0,
            162.8,
            12.0,
            [255, 0, 0],
            "TOTAL KILLS",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            142.0,
            237.6,
            12.0,
            [0, 0, 255],
            "TOTAL CRITS",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            302.0,
            104.8,
            12.0,
            [102, 0, 102],
            "MISSIONS ATTEMPTED",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            300.0,
            175.2,
            12.0,
            [0, 102, 0],
            "MISSIONS COMPLETED",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            311.5,
            237.6,
            12.0,
            [102, 0, 0],
            "TOTAL ARROWS",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            470.95,
            118.2,
            12.0,
            [255, 0, 51],
            "MISSIONS LOST",
            1.0,
        );
        self.draw_layout_line(
            fb,
            FontSlot::Bold,
            509.95,
            180.5,
            12.0,
            [204, 153, 51],
            "MISSIONS ABORTED",
            1.0,
        );
        self.draw_swf_button(
            fb,
            500.25,
            242.1,
            74.0,
            48.7,
            3.25,
            [0, 255, 0],
            "OK",
            40.0,
            38.0,
        );
        self.draw_field(
            fb,
            11.0,
            27.88,
            54.0,
            BLACK,
            &apply_commas(s.alltotalpoints),
            2,
            620,
            Some(WHITE),
        ); // 1569 textw619.9
        self.draw_field(
            fb,
            11.0,
            121.0,
            25.0,
            [255, 102, 0],
            &apply_commas(s.alltotaldamage),
            2,
            210,
            Some(WHITE),
        ); // 1571 default (255,102,0) orange (cont374; was black)
        self.draw_field(
            fb,
            36.0,
            176.2,
            40.0,
            [255, 0, 0],
            &apply_commas(s.alltotalkills),
            2,
            185,
            Some(WHITE),
        ); // 1573 default (255,0,0); script sets text only (cont386; was black)
        self.draw_field(
            fb,
            61.5,
            252.3,
            30.0,
            [0, 0, 255],
            &apply_commas(s.alltotalcrits),
            2,
            159,
            Some(WHITE),
        ); // 1577 default (0,0,255) (cont386; was black)
        self.draw_field(
            fb,
            252.0,
            118.2,
            40.0,
            [102, 0, 102],
            &apply_commas(s.alltotalmissions),
            2,
            185,
            Some(WHITE),
        ); // 1579 default (102,0,102); attempts_txt = alltotalmissions (cont386; was black)
        self.draw_field(
            fb,
            280.05,
            189.87,
            32.0,
            [0, 102, 0],
            &apply_commas(s.alltotalwins),
            2,
            157,
            Some(WHITE),
        ); // 1581 default (0,102,0) (cont386; was black)
        self.draw_field(
            fb,
            252.0,
            251.0,
            30.0,
            [102, 51, 0],
            &apply_commas(s.alltotalarrows),
            2,
            157,
            Some(WHITE),
        ); // 1575 default (102,51,0) (cont386; was black)
        self.draw_field(
            fb,
            454.0,
            133.35,
            28.0,
            [255, 0, 51],
            &apply_commas(s.alltotallosses),
            2,
            111,
            Some(WHITE),
        ); // 1583 default (255,0,51) (cont386; was black)
        self.draw_field(
            fb,
            520.0,
            195.35,
            28.0,
            [204, 153, 51],
            &apply_commas(s.alltotalquits),
            2,
            111,
            Some(WHITE),
        ); // 1585 default (204,153,51) (cont386; was black)
        Self::zone(
            zones,
            498.65,
            240.5,
            77.2,
            51.9,
            UiAction::OpenPanel(Panel::Curiosity),
            "stats-ok",
        ); // btn1588 place (500.25,242.1) shape1521 (-1.6,-1.6,75.6,50.3)
    }

    fn render_secret_badges(&self, sim: &Sim, fb: &mut Framebuffer, zones: &mut Vec<Zone>) {
        // Frame 11: badge_mc 1600 @(398.35,-88.65) same card code as frame10; sbadgepageoffset; arrows 1611/1612; back 1604 -> frame10.
        let s = &sim.save;
        let off = s.sbadgepageoffset.clamp(0.0, 20.0) as i32;
        let earned = (0..4).filter(|&i| s.badgx[i]).count();
        Self::draw_badge_header_shield(fb, sim.is_vector_quality());
        fb.fill_path(swf_vectors::SECRET_BADGES_TITLE_OPS, [255, 0, 0, 255]);
        Self::draw_arrow_tri(fb, 592.3, 12.35, 2);
        Self::draw_arrow_tri(fb, 593.9, 212.0, 3);
        Self::draw_arrow_tri(fb, 587.9, 259.0, 0);
        self.draw_field_b(
            fb,
            19.4,
            273.3,
            20.0,
            [255, 0, 0],
            &format!("You've earned {} secret badges so far.", earned),
            1,
            451,
            None,
        ); // 1615 textw450.55
           // scrollsphere: script positions _y = 54 + offset*118/badgepages (1603).
        let pages = sim.sbadge_pages().max(1) as f32; // frame11: floor((highbadge-1)/7), ++ if 0; offset 0 whenever pages<=0 so divisor guard is inert
        let sy = 54.0 + off as f32 * 118.0 / pages;
        fb.fill_stroke_ellipse(
            607.0,
            sy + 16.0,
            16.0,
            16.0,
            2.5,
            [0, 0, 0, 255],
            [255, 0, 0, 255],
        );
        self.draw_field_b(
            fb,
            594.5,
            sy + 2.0,
            25.0,
            BLACK,
            &format!("{}", off + 1),
            1,
            24,
            None,
        ); // 1602 align2 fh25 font1205 w28-4; black default (cont386; was white centered (592,align1,28))
        Self::zone(
            zones,
            591.8,
            11.85,
            29.0,
            35.0,
            UiAction::Page(Panel::SecretBadges, -1),
            "sbadge-prev",
        ); // 1611 rot90 hit rect (matrix-verified cont303)
        Self::zone(
            zones,
            593.4,
            211.5,
            29.0,
            35.0,
            UiAction::Page(Panel::SecretBadges, 1),
            "sbadge-next",
        ); // 1612 rot-90
        for j in 0..4i32 {
            let idx = (off * 7 + j) as usize;
            if idx >= 4 {
                break;
            }
            let (cx, cy) = if j < 3 { (20, 80 + 65 * j) } else { (296, 15) };
            let b = BADGES
                .iter()
                .find(|b| b.key == ["x1", "x2", "x3", "x4"][idx]);
            let highx = (1..=4).rev().find(|&i| s.badgx[i - 1]).unwrap_or(0) as i32;
            if (idx + 1) as i32 > highx {
                continue;
            } // 1600 load (frame11): bid>highbadge -> frame4 blank
            if s.badgx[idx] {
                if let Some(b) = b {
                    let seen = sim.badge_seen_snap.get(idx).copied().unwrap_or(false);
                    // 1600 f2/f3: full-card bg shape 1593 navy(0,0,101)/red(204,0,20) at alpha192 over white; no black field rects
                    let bgc = if seen {
                        [64, 64, 140, 255]
                    } else {
                        [217, 64, 79, 255]
                    };
                    fb.fill_rect_cov(cx as f32 - 5.7, cy as f32 - 6.3, 275.5, 64.0, bgc); // cont685: shape1256 scaled true geometry (was fitted hard 262x60)
                    Self::draw_badge_card_shield(fb, cx, cy, sim.is_vector_quality());
                    self.draw_field_b(
                        fb,
                        cx as f32 + 39.0,
                        cy as f32 - 1.35,
                        14.0,
                        [255, 255, 255],
                        &format!("#{} - {}", ["x1", "x2", "x3", "x4"][idx], b.name),
                        0,
                        220,
                        None,
                    ); // 1597 place (39,-1.35) fh14 bold (cont681)
                       // 1595/1596 DefineText wordWrap=false: single line, overflow runs off-card (SWF verbatim)
                    self.draw_field(
                        fb,
                        cx as f32 + 39.0,
                        cy as f32 + 18.25,
                        11.0,
                        [255, 255, 255],
                        b.desc,
                        0,
                        220,
                        None,
                    ); // 1598 place (39,18.25) fh11 (cont681)
                    self.draw_field(
                        fb,
                        cx as f32 + 2.45,
                        cy as f32 + 36.15,
                        11.0,
                        [255, 255, 255],
                        b.earn,
                        0,
                        258,
                        None,
                    ); // 1599 place (2.45,36.15) fh11 (cont681)
                }
            } else {
                // 1600 f1: full-card shape 1256 with negative RGB mults (black) at alphaMult 87/256 over white -> [168,168,168]
                fb.fill_rect_cov(
                    cx as f32 - 5.7,
                    cy as f32 - 6.3,
                    275.5,
                    64.0,
                    [168, 168, 168, 255],
                );
                self.draw_field_b(
                    fb,
                    cx as f32 + 1.5,
                    cy as f32 + 1.75,
                    32.0,
                    [204, 204, 204],
                    &format!("#{}", ["x1", "x2", "x3", "x4"][idx]),
                    0,
                    120,
                    None,
                ); // 1591 place (1.5,1.75) fh32 bold (cont681)
            }
        }
        Self::zone(
            zones,
            587.4,
            258.5,
            35.0,
            29.0,
            UiAction::OpenPanel(Panel::Badges),
            "sbadge-back",
        ); // 1604 shape1152 hit 35x29
    }

    fn render_badges(&self, sim: &Sim, fb: &mut Framebuffer, zones: &mut Vec<Zone>) {
        let s = &sim.save;
        let off = s.badgepageoffset.clamp(0.0, 20.0) as i32;
        // SWF howmanybadges loop is numeric 1..=86 only (text still says 83,
        // verbatim); secret badges x1..x4 and the 402 joke entry are not counted.
        let earned = BADGES.iter().take(86).filter(|b| s.badge(b.key)).count() as i64;
        Self::draw_badge_header_shield(fb, sim.is_vector_quality());
        fb.fill_path(swf_vectors::BADGES_TITLE_OPS, [255, 204, 0, 255]);
        Self::draw_arrow_tri(fb, 592.3, 12.35, 2);
        Self::draw_arrow_tri(fb, 593.9, 212.0, 3);
        Self::draw_arrow_tri(fb, 587.9, 259.0, 0);
        self.draw_field_b(
            fb,
            19.4,
            270.3,
            20.0,
            [255, 204, 0],
            &format!("You've earned {} of 83 badges so far.", earned),
            1,
            451,
            None,
        ); // 1606 (cont470; Flash Projector baseline-matched)
           // scrollsphere: script positions _y = 54 + offset*118/badgepages (1603 sprite, page_txt inside).
        let pages = sim.badge_pages().max(1) as f32;
        let sy = 54.0 + off as f32 * 118.0 / pages;
        fb.fill_stroke_ellipse(
            607.0,
            sy + 16.0,
            16.0,
            16.0,
            2.5,
            [0, 0, 0, 255],
            [255, 0, 0, 255],
        );
        self.draw_field_b(
            fb,
            594.5,
            sy + 2.0,
            25.0,
            BLACK,
            &format!("{}", off + 1),
            1,
            24,
            None,
        ); // 1602 align2 fh25 font1205 w28-4; black default (cont386; was white centered (592,align1,28))
           // scrollsphere drag area (1603 @(591,54)) + arrows: 1589 prev @(620.3,12.35) rot90, 1590 next @(593.9,246) rot-90, 35x29 rotated => ~29x35 boxes
        Self::zone(
            zones,
            591.8,
            11.85,
            29.0,
            35.0,
            UiAction::Page(Panel::Badges, -1),
            "badge-prev",
        ); // 1589 rot90: x'=-y+620.3, y'=x+12.35
        Self::zone(
            zones,
            593.4,
            211.5,
            29.0,
            35.0,
            UiAction::Page(Panel::Badges, 1),
            "badge-next",
        ); // 1590 rot-90: x'=y+593.9, y'=-x+246

        // Numeric highbadge (1..=86) only: BADGES also contains x1..x4/402,
        // so scanning it for the last earned key would let any secret badge
        // parse-fail to 0 and hide every regular card.
        let highbadge = sim.badge_high();
        for j in 0..7i32 {
            let bid = off * 7 + j + 1;
            let (cx, cy) = if j < 3 {
                (20, 80 + 65 * j)
            } else {
                (296, 15 + 65 * (j - 3))
            };
            let b = BADGES.get((bid - 1) as usize);
            if let Some(b) = b {
                let has = s.badge(b.key);
                if bid > highbadge {
                    continue;
                } // 1600 load: bid>highbadge -> gotoAndStop(4) blank card
                  // Card 1600 rel: icon (-5.7,-6.3) scale1.51; bname (39,-1.35) fh14; bdesc1 (39,18.25) fh11; bdesc2 (2.45,36.15) fh11. Earned texts white on black field bg.
                if has {
                    let seen = (1..=86).contains(&bid)
                        && sim
                            .badge_seen_snap
                            .get(bid as usize)
                            .copied()
                            .unwrap_or(false);
                    let bgc = if seen {
                        [64, 64, 140, 255]
                    } else {
                        [217, 64, 79, 255]
                    }; // 1593 alpha192 navy/red over white
                    fb.fill_rect_cov(cx as f32 - 5.7, cy as f32 - 6.3, 275.5, 64.0, bgc); // cont685: shape1256 scaled true geometry (was fitted hard 262x60)
                    Self::draw_badge_card_shield(fb, cx, cy, sim.is_vector_quality());
                    self.draw_field_b(
                        fb,
                        cx as f32 + 39.0,
                        cy as f32 - 1.35,
                        14.0,
                        [255, 255, 255],
                        &format!("#{} - {}", bid, b.name),
                        0,
                        220,
                        None,
                    ); // 1594 place (39,-1.35) fh14 bold (cont681)
                       // 1595/1596 DefineText wordWrap=false: single line, overflow runs off-card (SWF verbatim)
                    self.draw_field(
                        fb,
                        cx as f32 + 39.0,
                        cy as f32 + 18.25,
                        11.0,
                        [255, 255, 255],
                        b.desc,
                        0,
                        220,
                        None,
                    ); // 1595 place (39,18.25) fh11 (cont681)
                    self.draw_field(
                        fb,
                        cx as f32 + 2.45,
                        cy as f32 + 36.15,
                        11.0,
                        [255, 255, 255],
                        b.earn,
                        0,
                        258,
                        None,
                    ); // 1596 place (2.45,36.15) fh11 (cont681)
                } else {
                    // 1600 f1: full-card shape 1256 with negative RGB mults (black) at alphaMult 87/256 over white -> [168,168,168]
                    fb.fill_rect_cov(
                        cx as f32 - 5.7,
                        cy as f32 - 6.3,
                        275.5,
                        64.0,
                        [168, 168, 168, 255],
                    );
                    self.draw_field_b(
                        fb,
                        cx as f32 + 1.5,
                        cy as f32 + 1.75,
                        32.0,
                        [204, 204, 204],
                        &format!("#{}", bid),
                        0,
                        120,
                        None,
                    ); // 1591 place (1.5,1.75) fh32 bold (cont681)
                }
            }
        }
        if s.hasxbadge {
            self.draw_swf_button(
                fb,
                477.0,
                269.9,
                88.0,
                31.0,
                2.0,
                [255, 0, 0],
                "SECRET",
                20.0,
                20.0,
            );
            Self::zone(
                zones,
                476.5,
                268.9,
                90.0,
                28.0,
                UiAction::SecretBadges,
                "secret-badges",
            );
        } // btn1609 hit shape1607 (-1,-1,89,27) => 90x28
        Self::zone(
            zones,
            587.4,
            258.5,
            35.0,
            29.0,
            UiAction::OpenPanel(Panel::Menu),
            "back",
        ); // 1604 sprite @(587.9,259), shape1152 hit 35x29
    }

    fn draw_text_wrapped(
        &self,
        fb: &mut Framebuffer,
        x: i32,
        y: i32,
        size: f32,
        color: [u8; 3],
        s: &str,
        maxw: i32,
    ) {
        self.draw_text_wrapped_clipped(fb, x, y, size, color, s, maxw, i32::MAX);
    }

    /// Like `draw_text_wrapped`, but stops before a line whose top is at
    /// or below `clip_bottom` (stage coords). Used by the transfer panel,
    /// whose message area is a few lines at the bottom of the screen:
    /// overflowing text must clip, never draw past the clip edge.
    /// A single word wider than `maxw` (e.g. an HS1 save code with no
    /// spaces) is hard-broken across lines instead of overflowing.
    fn draw_text_wrapped_clipped(
        &self,
        fb: &mut Framebuffer,
        x: i32,
        y: i32,
        size: f32,
        color: [u8; 3],
        s: &str,
        maxw: i32,
        clip_bottom: i32,
    ) {
        // Float-cumulative line pitch (cont349). cont789 #8: incremental
        // candidate width with snapshot/rollback over text_width arithmetic
        // (Regular slot, same kern/advance op order) - O(n) instead of O(n^2)
        // candidate rescans. The `line` String is still built identically for
        // the draw call, so breaks/carets are bit-identical.
        let scaled = self
            .font
            .as_scaled(self.px_for_slot(FontSlot::Regular, size));
        let scaled_full = self
            .font_full
            .as_scaled(self.px_for_slot(FontSlot::Full, size));
        let fold = |total: &mut f32, prev: &mut Option<(ab_glyph::GlyphId, bool)>, c: char| {
            if c == '\n' {
                *prev = None;
                return;
            }
            let gid = self.gid_of(FontSlot::Regular, c);
            let mut use_full = false;
            let mut eff_gid = gid;
            if gid.0 == 0 && c != ' ' {
                let fgid = self.gid_of(FontSlot::Full, c);
                if fgid.0 != 0 {
                    use_full = true;
                    eff_gid = fgid;
                }
            }
            if let Some((pgid, pfull)) = *prev {
                if pfull == use_full {
                    *total += if use_full {
                        scaled_full.kern(pgid, eff_gid)
                    } else {
                        scaled.kern(pgid, eff_gid)
                    };
                }
            }
            *total += if use_full {
                scaled_full.h_advance(eff_gid)
            } else {
                scaled.h_advance(eff_gid)
            };
            *prev = Some((eff_gid, use_full));
        };
        let pitch = size * 1.25;
        let mut cy = y as f32;
        let mut line = String::new();
        let mut total: f32 = 0.0;
        let mut prev: Option<(ab_glyph::GlyphId, bool)> = None;
        // Flush current line; returns true when clipped (stop drawing).
        macro_rules! flush_line {
            () => {{
                if cy >= clip_bottom as f32 {
                    return;
                }
                let mut out = line.clone();
                if out.ends_with(' ') {
                    out.pop();
                }
                // Last line that fits gets "..." so clipped text reads
                // as cut, not as if it ended there.
                if cy + pitch >= clip_bottom as f32 && !out.is_empty() {
                    out.push_str("...");
                }
                self.draw_text_font(fb, &self.font, x as f32, cy, size, color, &out, 1.0);
                cy += pitch;
                line.clear();
                total = 0.0;
                prev = None;
            }};
        }
        for part in s.split('\n') {
            for word in part.split(' ') {
                if word.is_empty() {
                    continue;
                }
                // Hard-break path: the word alone exceeds the line width
                // (HS1 codes are one spaceless token). Emit full chunks as
                // their own lines; the tail becomes the current line.
                let mut word_total: f32 = 0.0;
                {
                    let mut p: Option<(ab_glyph::GlyphId, bool)> = None;
                    for c in word.chars() {
                        fold(&mut word_total, &mut p, c);
                    }
                }
                if word_total > maxw as f32 {
                    if !line.is_empty() {
                        flush_line!();
                    }
                    let mut rest = word;
                    while !rest.is_empty() {
                        let mut t: f32 = 0.0;
                        let mut p: Option<(ab_glyph::GlyphId, bool)> = None;
                        let mut n = 0usize;
                        for c in rest.chars() {
                            let mut cand = t;
                            let mut cand_p = p;
                            fold(&mut cand, &mut cand_p, c);
                            if cand > maxw as f32 {
                                break;
                            }
                            fold(&mut t, &mut p, c);
                            n += c.len_utf8();
                        }
                        if n == 0 {
                            n = rest.chars().next().unwrap().len_utf8();
                        }
                        let (chunk, tail) = rest.split_at(n);
                        if tail.is_empty() {
                            line.push_str(chunk);
                            for c in chunk.chars() {
                                fold(&mut total, &mut prev, c);
                            }
                            rest = tail;
                        } else {
                            if cy >= clip_bottom as f32 {
                                return;
                            }
                            // A chunk drawn on the last visible line is
                            // followed by more code: mark the cut.
                            let shown = if cy + pitch >= clip_bottom as f32 {
                                let mut c = chunk.to_string();
                                c.push_str("...");
                                c
                            } else {
                                chunk.to_string()
                            };
                            self.draw_text_font(
                                fb, &self.font, x as f32, cy, size, color, &shown, 1.0,
                            );
                            cy += pitch;
                            rest = tail;
                        }
                    }
                    continue;
                }
                // Ordinary word: greedy fit (original semantics).
                let snap_prev_is_some = prev.is_some();
                let mut cand = total;
                {
                    let mut cand_prev = prev;
                    if !line.is_empty() {
                        fold(&mut cand, &mut cand_prev, ' ');
                    }
                    for c in word.chars() {
                        fold(&mut cand, &mut cand_prev, c);
                    }
                }
                if cand > maxw as f32 && snap_prev_is_some {
                    // Flush prior line (macro resets metrics; the reset
                    // below then rebuilds them for `word` — clippy-clean
                    // because the macro's assignments are the last write
                    // on the paragraph-end flush path).
                    flush_line!();
                    line.push_str(word);
                    for c in word.chars() {
                        fold(&mut total, &mut prev, c);
                    }
                } else {
                    if !line.is_empty() {
                        fold(&mut total, &mut prev, ' ');
                        line.push(' ');
                    }
                    for c in word.chars() {
                        fold(&mut total, &mut prev, c);
                    }
                    line.push_str(word);
                }
            }
            if !line.is_empty() {
                flush_line!();
            }
            cy += pitch; // blank paragraph still occupies a line height (Flash)
        }
    }
    /// Nag pages 2/3: draw at SWF-stored DefineText record offsets (1617/1618 in 1632 @ (16,8.9)).
    /// Segments split the flattened text by record glyph counts (spaces included, '\n' skipped).
    fn draw_nag_records(&self, fb: &mut Framebuffer, s: &str, records: &[(f32, f32, usize)]) {
        use ab_glyph::Font as _;
        let ascent = self.font.as_scaled(self.px_for(&self.font, 13.0)).ascent();
        // cont789 #9: walk char byte-ranges once (skip '\n'), slicing record
        // segments directly - no Vec<char> + per-segment String collects.
        let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(s.len());
        for (bi, ch) in s.char_indices() {
            if ch != '\n' {
                ranges.push((bi, bi + ch.len_utf8()));
            }
        }
        let mut idx = 0usize;
        for &(xoff, yoff, count) in records {
            let end = (idx + count).min(ranges.len());
            if end > idx {
                let b0 = ranges[idx].0;
                let b1 = ranges[end - 1].1;
                let seg = s[b0..b1].trim_end();
                if !seg.is_empty() {
                    let baseline = 8.9 + yoff;
                    self.draw_text_font(
                        fb,
                        &self.font,
                        16.0 + xoff,
                        baseline - ascent,
                        13.0,
                        [0, 0, 0],
                        seg,
                        1.0,
                    );
                }
            }
            idx += count;
        }
    }

    fn render_results(
        &self,
        sim: &Sim,
        _pack: &AssetPack,
        fb: &mut Framebuffer,
        zones: &mut Vec<Zone>,
    ) {
        fb.fill_rect(0, 0, 640, 300, WHITE);
        self.draw_layout_line_baseline(
            fb,
            FontSlot::Regular,
            176.0,
            35.2,
            28.0,
            BLACK,
            "Points",
            1.0,
        );
        self.draw_layout_line_baseline(
            fb,
            FontSlot::Regular,
            139.0,
            70.5,
            28.0,
            BLACK,
            "Accuracy",
            1.0,
        );
        self.draw_layout_line_baseline(
            fb,
            FontSlot::Regular,
            114.0,
            105.8,
            28.0,
            BLACK,
            "Repel Rate",
            1.0,
        );
        self.draw_layout_line_baseline(fb, FontSlot::Bold, 187.0, 156.8, 28.0, BLACK, "Total", 1.0);
        self.draw_layout_line_baseline(fb, FontSlot::Bold, 305.1, 284.4, 28.0, BLACK, "OK", 1.0);
        Self::draw_disc(fb, 356.1, 260.4, [0, 0, 0]);
        if let Some(r) = &sim.results {
            let acc = fmt_pct(r.accuracy);
            let rep = if r.failed {
                "0%".to_string()
            } else {
                fmt_pct(r.repel)
            };
            let tot = if r.failed {
                "0".to_string()
            } else {
                apply_commas(r.totalscore)
            };
            // 1449-1452 places x290 fh28 align0 blue; labels 1445-48 at x111 end ~271
            self.draw_field(
                fb,
                290.0,
                10.15,
                28.0,
                [0, 0, 255],
                &apply_commas(sim.points),
                0,
                218,
                None,
            );
            self.draw_field(fb, 290.0, 45.45, 28.0, [0, 0, 255], &acc, 0, 147, None);
            self.draw_field(fb, 290.0, 80.75, 28.0, [0, 0, 255], &rep, 0, 147, None);
            self.draw_field_b(fb, 290.0, 131.8, 28.0, [0, 0, 255], &tot, 0, 224, None);
            let gf = if r.failed {
                7usize
            } else {
                (r.grade.max(1) as usize - 1).min(8)
            };
            if gf < 8 {
                swf_vectors::draw_grade_medal(fb, gf, 455.1, 174.8, 1.0, 1.0);
            }
            self.draw_field_b(
                fb,
                185.0,
                186.25,
                24.0,
                [0, 0, 102],
                &format!("+{} mesos", apply_commas(r.earnedmeso)),
                0,
                187,
                Some(WHITE),
            ); // 1455 textw187 (cont655)
            let etxt = if let Some(w) = &r.unlocked_bow {
                format!("+1 {}", w)
            } else if r.bonusexp > 0.0 && r.grade <= 6 && r.grade != 0 {
                format!("+{} EXP", apply_commas(r.bonusexp))
            } else {
                String::new()
            }; // grader overwrites exp_txt on bow unlock
            self.draw_field_b(
                fb,
                57.1,
                217.1,
                24.0,
                [102, 0, 51],
                &etxt,
                2,
                376,
                Some(WHITE),
            ); // 1456 textw375.9 align1
            let gpmap = ["15 GP", "13 GP", "12 GP", "10 GP", "8 GP", "5 GP", "3 GP"];
            let gptxt = if r.failed {
                ""
            } else {
                gpmap[(r.grade.clamp(1, 7) - 1) as usize]
            };
            self.draw_field_b(fb, 461.85, 247.2, 20.0, BLACK, gptxt, 1, 67, Some(WHITE)); // 1457 textw (72.9-4)*.9747 (cont655)
            let gp2 = if r.gp_earned > 0.0 {
                format!("(+{})", as_i(r.gp_earned))
            } else {
                String::new()
            };
            self.draw_field_b(
                fb,
                461.85,
                273.6,
                20.0,
                [0, 0, 255],
                &gp2,
                1,
                67,
                Some(WHITE),
            ); // 1458 textw (cont655)
        }
        let ok_action =
            if sim.save.missionid == "X1" && sim.results.as_ref().map(|r| r.grade) == Some(1) {
                UiAction::OpenPanel(Panel::AscendNag)
            } else {
                UiAction::OpenPanel(Panel::Menu)
            };
        Self::zone(zones, 356.1, 260.4, 30.0, 28.0, ok_action, "ok"); // btn 1453 @(356.1,260.4) shape 30x28; X1+grade1 -> frame13 nag
    }

    fn hunter_frame(s: &hs_core::Save) -> usize {
        hunter_frame_of(&s.missionid, s.level)
    }
    /// Animated arrow cxforms: 1172 frames 9/11/12/14 host sub-sprites (1166/1168
    /// 14-frame ping-pong sweeps; 1169/1171 100-frame red->green sweeps) whose
    /// playheads advance with arrow age (hangtime ticks). Pack arrow frames are
    /// sub-frame-1 exports; Flash colors cycle during flight (cont393).
    fn arrow_cxform(st: i32, hangtime: f64) -> ([i32; 3], [i32; 3], i32) {
        let age = hangtime.max(0.0) as i64;
        match st {
            9 => {
                const M: [i32; 14] = [
                    256, 219, 183, 146, 110, 73, 37, 0, 37, 73, 110, 146, 182, 219,
                ];
                let m = M[(age % 14) as usize];
                ([m, m, m], [0, (255 - m).max(0), 0], 256)
            }
            11 => {
                if age % 14 == 0 {
                    return ([172, 172, 172], [84, 17, 0], 256);
                }
                const M: [i32; 14] = [172, 147, 123, 98, 74, 49, 25, 0, 25, 49, 74, 98, 122, 147];
                let m = M[(age % 14) as usize];
                let ga = 255 - m;
                ([m, m, m], [ga, (ga as f32 / 5.0).round() as i32, 0], 256)
            }
            12 | 14 => {
                let k = age % 100;
                let m = (256.0 - 256.0 * k as f32 / 99.0).round() as i32;
                let ra = (255.0 * k as f32 / 99.0).round() as i32;
                ([m, m, m], [ra, 0, 0], 256) // st14: layer1 here; ghost layers 2-3 drawn in render_combat (cont394)
            }
            _ => ([256, 256, 256], [0, 0, 0], 256),
        }
    }
    fn render_combat(&self, sim: &Sim, pack: &AssetPack, fb: &mut Framebuffer) {
        fb.fill_rect(0, 0, 640, 300, WHITE);
        let s = &sim.save;

        // Static DefineSprite_1444 timeline (AS2 negative depths -16383..-16333):
        // drawn BEFORE dynamic duplicateMovieClip monsters, arrows, and damage numbers.
        // depth 1: ground
        fb.stroke_fill_rect(
            0.0,
            260.5, // Flash draws the 1px ground line as one crisp row (y=260)
            640.0,
            39.5,
            1.0,
            [0, 0, 0, 255],
            [0, 153, 0, 255],
        );
        // depth 6: hunter 1406 load: frame1 +1 per level>=20,30,...,110 (11 frames); missionid==90 -> frame12.
        // (X1 has no special frame - it enters at level>=160 so level-based frame 11 applies.)
        let hf = Self::hunter_frame(s);
        if hf == 11 && sim.is_vector_quality() {
            swf_vectors::draw_hunter_mission90(fb, 53.0, 193.0);
        } else {
            self.blit(fb, pack, "hunter", hf, 53.0, 193.0, 1.0, true, 1.0); // 1406 abs (53,193) = rel(52,194)+root(1,-1) (cont654)
        }
        // depth 8: hitdebug_txt (1407 white; btn1443 '?' sets textColor 0)
        let hcol: [u8; 3] = if sim.hit_testing {
            BLACK
        } else {
            [255, 255, 255]
        };
        self.draw_field(
            fb,
            383.0,
            58.0,
            13.0,
            hcol,
            &format!("hitTesting {} arrows per monster per frame", sim.arrowsout),
            2,
            250,
            None,
        ); // 1407 text-top = place58+0 (cont369; was FFDec-fitted 57)
           // depth 9: point_txt (1408)
        self.draw_field(
            fb,
            8.0,
            29.45,
            15.0,
            BLACK,
            &format!("Points: {}", apply_commas(sim.fakepoints.round())),
            0,
            250,
            None,
        ); // 1408 place abs (8,31.45) fh15 (Flash Projector baseline-matched)
           // depth 12: shotpow_txt (1409)
        if sim.bowpower > 0.0 && sim.bowpower <= s.bowwindmax {
            // SWF text retains 100% at cap (cont604)
            let pct = if s.bowwindmax > 0.0 {
                (100.0 * sim.bowpower / s.bowwindmax).round() as i64
            } else {
                0
            };
            self.draw_field(
                fb,
                8.0,
                56.4,
                16.0,
                BLACK,
                &format!("Power: {}%", pct),
                0,
                135,
                None,
            ); // 1409 abs (8,56.4) (cont654)
        }
        // depth 15: arrowtype_mc (1414 + 1413)
        let atf = if sim.specmult <= 1.0 {
            0usize
        } else if sim.specmult <= 1.25 {
            1
        } else if sim.specmult <= 1.5 {
            2
        } else if sim.specmult <= 1.75 {
            3
        } else {
            4
        };
        swf_vectors::draw_arrowtype_icon(fb, atf, 153.3, 29.05, sim.is_vector_quality()); // 1414 abs (153.3,29.05)
        if atf > 0 {
            self.draw_field_b(
                fb,
                175.3,
                47.0,
                12.0,
                BLACK,
                &format!("{}", as_i(sim.specarrow)),
                2,
                26,
                None,
            );
        } // 1413 xmin5.9: text-left=place+7.9, textw26
          // depth 18: shottype_mc (1415)
        let sta = if sim.wantshot > 0 { 0.5 } else { 1.0 };
        let show_st = if sim.wantshot > 0 {
            sim.wantshot
        } else {
            sim.shottype
        }; // 1443 keyPress: icon shows pending skill dimmed
        if show_st > 1 {
            swf_vectors::draw_shottype_icon(
                fb,
                show_st.clamp(1, 14),
                205.35,
                28.05,
                sta,
                sim.is_vector_quality(),
            );
            // 1415 abs (205.35,28.05)
        }
        // depth 20: kill_txt (1416)
        self.draw_field(
            fb,
            249.5,
            32.6,
            16.0,
            BLACK,
            &format!("{}", as_i(sim.killcount.max(0.0))),
            0,
            100,
            None,
        ); // 1416 edit field (Flash Projector baseline-matched)
           // depths 21, 23, 25: mnow, mend, mstart (DefineShape 1417)
        swf_vectors::draw_fill_transformed(
            fb,
            swf_vectors::COMBAT_MARKER_OPS,
            sim.mnow as f32 + 1.0,
            260.0,
            1.0,
            1.0,
            [255, 255, 0, 255],
        ); // mnow abs (exact SWF DefineShape 1417)
        swf_vectors::draw_fill_transformed(
            fb,
            swf_vectors::COMBAT_MARKER_OPS,
            sim.mend as f32 + 1.0,
            260.0,
            1.0,
            1.0,
            [255, 0, 0, 255],
        ); // mend abs
        swf_vectors::draw_fill_transformed(
            fb,
            swf_vectors::COMBAT_MARKER_OPS,
            sim.mstart as f32 + 1.0,
            260.0,
            1.0,
            1.0,
            [0, 0, 255, 255],
        ); // mstart abs
           // depth 27: mpbar_mc (1424)
           // cont685: mpbar analytic (sprite1424 scale .7466/.7469 at abs (153.3,64.15);
           // bg 1419 fill-only, fill 1421 blue, border 1423 stroke 2px*.747=1.49).
           // (Was hard fill_rects; baked frame3 fringe showed around them.)
        fb.fill_rect_cov(153.3, 64.15, 86.6, 15.68, [102, 153, 153, 255]);
        let mpf = if s.mp > 0.0 { sim.mpout / s.mp } else { 0.0 };
        // SWF _xscale is unclamped: negative mpout mirrors the fill left of the
        // bar (no mask on 1424); >1 overshoots right. Match both (cont607).
        let fw = (86.6 * mpf) as f32;
        if fw >= 0.0 {
            fb.fill_rect_cov(153.3, 64.15, fw.min(86.6), 15.68, [0, 0, 255, 255]);
        } else {
            fb.fill_rect_cov(153.3 + fw, 64.15, -fw, 15.68, [0, 0, 255, 255]);
        }
        fb.stroke_rect_cov(153.3, 64.15, 86.6, 15.68, 1.49, [0, 0, 0, 255]);
        // fill_mc plain blue (0,0,255), no CXFORM in 1424
        // Projector's CoreText hinting weights 11px glyph stems heavier than
        // our unhinted rasterizer; 0.5 gamma matches measured Projector ink
        // (97.6%) for this field without changing other 11px device text.
        self.device_gamma.set(0.5);
        self.draw_field(
            fb,
            159.3,
            63.8,
            11.0,
            [255, 255, 255],
            &format!("{}/{}", as_i(sim.mpout), as_i(s.mp)),
            1,
            75,
            None,
        ); // 1422 abs (159.3,62.8) (Flash Projector baseline-matched)
        self.device_gamma.set(DEFAULT_DEVICE_GAMMA);
        // depth 33: hpbar_mc (1429)
        if sim.bossfight {
            if let Some((hp, maxhp)) = sim.boss_hp() {
                // hpbar_mc 1429 frame2 at (335.4,6.0) scale (.7466,.7448): bg 1425 400x24 RGB(158,97,97);
                // fill 1420 red scaled (3.448,1.143)=400x24, script _xscale=40000*hp/(maxhp*116) (fraction of 400);
                // border 1428 black stroke 2 (20 twips) around 400x24; hp_txt rel (62,1.9), bossname rel (122.5,26)
                // cont685: analytic - abs (336.4,5.0) 298.6x17.9 (1429 scale
                // .7466/.7448 of 400x24), stroke 2px*.747=1.49 (1425/1428).
                fb.fill_rect_cov(336.4, 5.0, 298.6, 17.9, [158, 97, 97, 255]);
                let f = if maxhp > 0.0 {
                    (hp / maxhp).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                fb.fill_rect_cov(336.4, 5.0, (298.6 * f) as f32, 17.9, [255, 0, 0, 255]);
                fb.stroke_rect_cov(336.4, 5.0, 298.6, 17.9, 1.49, [0, 0, 0, 255]);
                let hp_txt = if sim.boss_present() {
                    hs_core::save::fmt_as2(hp)
                } else {
                    "undefined".to_string()
                };
                self.draw_field_b(
                    fb,
                    382.7,
                    3.94,
                    13.0,
                    [255, 255, 255],
                    &format!("{}/{}", hp_txt, hs_core::save::fmt_as2(maxhp)),
                    1,
                    206,
                    None,
                ); // 1426 fh18*0.74655=13.44, textw275.5*.7466=205.7 (Flash Projector baseline-matched)
                self.draw_field_b(fb, 429.3, 23.29, 13.0, BLACK, sim.spawna.boss, 2, 206, None);
                // 1427 fh18*0.74655=13.44 (Flash Projector baseline-matched)
            }
        }
        // depth 40: arrowcounter2_txt (1430)
        let shown = "Gimme a 'C'! Gimme an 'R'! Gimme an 'O'! Gimme a 'V'! Gimme a 'Y'! What does that spell?"; // 1430 initialText verbatim (never changes; J only recolors at mlast==0)
        let acol = if sim.mlast_white {
            [255, 255, 255]
        } else {
            [0, 153, 0]
        }; // SWF: white only from exact-zero J press this mission (cont620)
        self.draw_field(fb, 20.0, 284.0, 13.0, acol, shown, 1, 594, None); // 1430 textw593.8
                                                                           // depth 43: expbar_mc (1436 @(5,5): bg 1433 300x21 (0,153,0); fill width = 300*fakexp/exptnl; exp_txt rel(19,2) w258 fh16 a2)
                                                                           // cont685: analytic - sprite1436 scale .8713 at abs (6,4): bg 1433
                                                                           // 300x21 -> 261.4x18.3, stroke 2px*.8713=1.74 (bg shape's own).
        fb.stroke_fill_rect(
            6.0,
            4.0,
            261.4,
            18.3,
            1.74,
            [0, 0, 0, 255],
            [0, 153, 0, 255],
        );
        let efillw = if s.exptnl > 0.0 {
            (261.4 * sim.fakexp / s.exptnl).clamp(0.0, 261.4) as f32
        } else {
            0.0
        };
        fb.fill_rect_cov(6.0, 4.0, efillw, 18.3, [0, 255, 0, 255]); // fill sprite over bg (depth order); CXFORM green-add -> (0,255,0)
        self.draw_field(
            fb,
            23.05,
            4.68,
            13.0,
            BLACK,
            &format!("{}/{}", as_i(s.exptotal), as_i(s.exptnl)),
            1,
            223,
            None,
        ); // 1434 fh16*0.871338=13.94, scaled box w223 (center/baseline measured vs Projector)
           // depth 49: level_txt (1437)
        self.draw_text_bold(fb, 8, 2, 18.0, BLACK, &format!("LV.{}", as_i(s.level))); // 1437 edit field (Flash Projector baseline-matched)
                                                                                      // depths 50, 51: curcombo_txt (1438) & ccc_mc (1441)
        if !sim.combo_display.is_empty() {
            self.draw_text_bold(fb, 18, 169, 12.0, BLACK, &sim.combo_display); // 1438 bounds Xmin130 => text-left abs 18; edit baseline placeY(168)+fh12 => draw y169 (cont681; was 167)
            if (2..=6).contains(&sim.combo_frame) {
                // ccc_mc(1441) frames2-6 = burst 1440 (frames1..8, DefineShape 1439 circle r=6.0px +
                // 1.0px stroke => outer r=6.5px, scaled 1.0..3.5 with alphaMult 192..26/256) under
                // flat CXFORM mult=0 + add RGB, so fill and stroke collapse to one uniform circle.
                let rgb: [u8; 3] = match sim.combo_frame {
                    2 => [255, 255, 0],
                    3 => [255, 102, 0],
                    4 => [255, 0, 0],
                    5 => [0, 0, 255],
                    _ => [102, 0, 102],
                };
                const BURST_FRAMES: [(f32, u8); 8] = [
                    (6.5 * 1.0, 191),
                    (6.5 * 1.357132, 167),
                    (6.5 * 1.7143097, 144),
                    (6.5 * 2.0714417, 121),
                    (6.5 * 2.4285736, 97),
                    (6.5 * 2.7857056, 73),
                    (6.5 * 3.142868, 50),
                    (6.5 * 3.5, 26),
                ];
                let elapsed = sim.frame.saturating_sub(sim.combo_shot_frame) as usize;
                if let Some(&(radius, alpha)) = BURST_FRAMES.get(elapsed) {
                    fb.fill_stroke_ellipse(
                        56.0,
                        234.0,
                        radius,
                        radius,
                        0.0,
                        [0, 0, 0, 0],
                        [rgb[0], rgb[1], rgb[2], alpha],
                    );
                }
            }
        }

        // Dynamic duplicateMovieClip layer (_root.counter >= 100000):
        // monsters, arrows, and damage numbers paint ON TOP of the entire static HUD/bar timeline.
        for m in &sim.monsters {
            let alpha = (m.alpha / 100.0).clamp(0.0, 1.0) as f32;
            let fidx = (m.anim_frame.saturating_sub(1)).min(1);
            let sc = if m.bossres.is_some() {
                m.scale.max(0.2) as f32
            } else {
                1.0
            };
            // spawn/elite tint via monster clip frame CXFORM (1378 f2..f6; elite -> f5 mult64)
            let tint: Option<([i32; 3], [i32; 3], i32)> = if m.elite {
                Some(([64, 64, 64], [0, 0, 0], 256))
            } else {
                match m.fx {
                    2 => Some(([128, 128, 128], [0, 128, 0], 256)),
                    3 => Some(([102, 102, 102], [153, 0, 0], 256)),
                    4 => Some(([256, 256, 256], [0, 0, 0], 128)),
                    5 => Some(([64, 64, 64], [0, 0, 0], 256)),
                    6 => Some(([256, 0, 256], [255, -255, 0], 125)),
                    _ => None,
                }
            };
            if sim.is_vector_quality()
                && swf_vectors::draw_vector_monster(
                    fb,
                    m.link,
                    fidx,
                    m.x as f32 + 1.0,
                    m.y as f32 - 1.0,
                    sc,
                    tint,
                    alpha,
                )
            {
                continue;
            }
            if let Some(r) = pack.rect(m.link, fidx) {
                match tint {
                    Some((mult, add, am)) => fb.blit_cxform_scaled(
                        pack,
                        Some(r),
                        m.x as f32 + 1.0,
                        m.y as f32 - 1.0,
                        sc,
                        false,
                        alpha,
                        mult,
                        add,
                        am,
                    ), // abs = local+(1,-1) (cont660)
                    None => fb.blit_at(
                        pack,
                        r,
                        m.x as f32 + 1.0,
                        m.y as f32 - 1.0,
                        sc,
                        false,
                        alpha,
                    ), // abs offset (cont660); SWF monsters face left natively
                }
            } else {
                fb.fill_rect(
                    (m.x - 16.0) as i32,
                    (m.y - 30.0) as i32,
                    32,
                    40,
                    [200, 60, 60, 255],
                );
            }
        }
        for a in &sim.arrows {
            let (mult, add, am) = Self::arrow_cxform(a.st, a.hangtime); // 1172 sub-sprite sweeps (cont393)
            let base = Self::arrow_base_rgb(a.st);
            let col = Self::apply_cx_rgba(base, mult, add, am);
            swf_vectors::draw_arrow_rotated(
                fb,
                a.x as f32 + 1.0,
                a.y as f32 - 1.0,
                a.rot as f32,
                col,
            ); // exact SWF vector arrow (DefineShape 1158)
            if a.st == 14 {
                // 1171: three depths of shape 1165 trailing ghosts (cont394)
                let k = (a.hangtime.max(0.0) as i64) % 100;
                let ra = (255.0 * k as f32 / 99.0).round() as i32;
                let am2 = (256.0 - 166.0 * k as f32 / 99.0).round() as i32;
                let rad = (a.rot as f32).to_radians();
                let (sn, cs) = rad.sin_cos();
                let off2 = -7.0 * k as f32 / 99.0;
                let off3 = -14.0 * k as f32 / 99.0;
                swf_vectors::draw_arrow_rotated(
                    fb,
                    a.x as f32 + 1.0 + off2 * cs,
                    a.y as f32 - 1.0 + off2 * sn,
                    a.rot as f32,
                    Self::apply_cx_rgba([0, 0, 0], [256, 256, 256], [ra, 0, 0], am2),
                );
                swf_vectors::draw_arrow_rotated(
                    fb,
                    a.x as f32 + 1.0 + off3 * cs,
                    a.y as f32 - 1.0 + off3 * sn,
                    a.rot as f32,
                    [0, 0, 0, 255],
                );
            }
        }
        if s.dmggfx {
            // cont808 NEW-100a: reusable dmgnum text scratch (paired 3.55x).
            let mut dmg_txt = String::with_capacity(16);
            for d in &sim.dmgnums {
                dmg_txt.clear();
                use std::fmt::Write as _;
                let _ = write!(dmg_txt, "{}", as_i(d.value));
                draw_damage_hi(
                    self,
                    fb,
                    pack,
                    d.x as f32 + 1.0,
                    d.y as f32 - 1.0,
                    &dmg_txt,
                    d.crit && s.sk(2) > 0.0,
                );
            } // 1410 abs offset (cont660)
        } else {
            // damagelo 1432: field 1431 fh20 bold1205 initial color RED; crit (crit>100&&sk02>0): textColor=255 (blue!) + clip scale 1.3
            let mut dmg_txt2 = String::with_capacity(16);
            for d in &sim.dmgnums {
                let styled = d.crit && s.sk(2) > 0.0;
                let col = if styled { [0, 0, 255] } else { [255, 0, 0] };
                let sz = if styled { 26.0 } else { 20.0 };
                dmg_txt2.clear();
                use std::fmt::Write as _;
                let _ = write!(dmg_txt2, "{}", as_i(d.value));
                self.draw_field_b(
                    fb,
                    d.x as f32 + 3.0,
                    d.y as f32 + 1.0,
                    sz,
                    col,
                    &dmg_txt2,
                    0,
                    120,
                    None,
                ); // 1431 place rel1432 (2,2); sprite (damagex+10,damagey-25-stack) (cont681)
            }
        }
    }
}
fn fmt_num(v: f64) -> String {
    fmt_as2f(v)
}
fn fmt_as2f(v: f64) -> String {
    // Number-to-string for the values this game actually displays:
    // integers bare, everything else capped at hundredths with trailing
    // zeros trimmed (83.3, 0.29, 12.5). Infinity/-Infinity/NaN spelled
    // out. (Was raw shortest-repr: 833*0.1 printed "83.30000000000001";
    // the values reaching here are already quantized to 1-2 decimals by
    // their AS2 computations, so capping only removes binary noise.)
    if v.is_infinite() {
        return if v > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if v.is_nan() {
        return "NaN".into();
    }
    let r = (v * 100.0).round() / 100.0;
    if r == r.trunc() && r.abs() < 9.0e15 {
        format!("{}", r as i64)
    } else {
        let s = format!("{:.2}", r);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}
fn fmt_pct(v: f64) -> String {
    // Accuracy/repel: AS2 computes Math.round(x*1000)*0.1 (tenths);
    // fmt_as2f caps display at hundredths (see above).
    format!("{}%", fmt_as2f(v))
}
fn draw_damage_hi(
    r: &Renderer,
    fb: &mut Framebuffer,
    pack: &AssetPack,
    x: f32,
    y: f32,
    digits: &str,
    crit: bool,
) {
    // 1410 load: crit (sk02>0) -> stylex 'x' at (0,-13), xoffset start 25, digits step 21, yoffset zigzag -3/+3;
    // noncrit -> step 19. Center: _x -= xoffset/2 (xoffset measured after last digit step).
    let step = if crit { 21.0 } else { 19.0 };
    let start_off = if crit { 25.0 } else { 0.0 };
    let total_w = start_off + digits.len() as f32 * step;
    let mut cx = x - total_w / 2.0; // x already = damagex+10 from sim (SWF _x = damagex+10, then _x -= xoffset/2)
    let base_y = y;
    if crit {
        r.blit(fb, pack, "damagex", 10, cx, base_y - 13.0, 1.0, false, 1.0); // stylex frame11
        cx += 25.0;
    }
    let mut yo = -3.0f32;
    for ch in digits.chars() {
        if let Some(d) = ch.to_digit(10) {
            let (name, idx) = if crit {
                ("damagex", (d as usize).min(9))
            } else {
                ("damage", (d as usize).min(9))
            };
            r.blit(fb, pack, name, idx, cx, base_y + yo, 1.0, false, 1.0);
            cx += step;
            yo *= -1.0;
        }
    }
}

/// Hunter sprite 1406 frame index: level thresholds 20..110 step 10 give frames 0..10;
/// missionid "90" -> frame 12 (idx 11). SWF load: nextFrame per threshold, then
/// if(missionid==90) gotoAndStop(12). (X1 is NOT special-cased.)
pub fn hunter_frame_of(missionid: &str, level: f64) -> usize {
    // SWF load: stop() at frame1, then nextFrame() per threshold 20,30,...,110 (10 calls -> max idx 10).
    if missionid == "90" {
        11
    } else {
        (0..10usize)
            .filter(|k| level >= 20.0 + 10.0 * *k as f64)
            .count()
    }
}
fn skill_cells_for_tab(tab: usize) -> &'static [(usize, i32, i32)] {
    // SWF 1331 frames: button -> sk number (from release scripts), cell rel1331 (32x32 icons, 64px pitch)
    // cont789 NEW-15a: const slices (was fresh Vec per call, x2 per skills render).
    match tab {
        1 => &[(1, 0, 0), (6, 64, 0), (2, 128, 0), (4, 0, 64), (3, 64, 64)],
        2 => &[(7, 0, 0), (8, 64, 0), (5, 128, 0), (9, 0, 64), (10, 64, 64)],
        3 => &[
            (14, 0, 0),
            (11, 64, 0),
            (12, 0, 64),
            (13, 64, 64),
            (15, 128, 64),
        ],
        4 => &[
            (16, 0, 0),
            (19, 128, 0),
            (20, 0, 64),
            (18, 64, 64),
            (17, 128, 64),
        ],
        5 => &[(21, 0, 0), (23, 64, 0), (25, 0, 64), (22, 64, 64)],
        _ => &[(24, 0, 0)], // tab6: sk24 only (cont479; was sk25)
    }
}
fn as_i(v: f64) -> i64 {
    v.round() as i64
}
/// Apply one UI action to Sim/panel/page state.
/// Single implementation shared by all shells (cont913); `dirty`
/// requests a save/refresh on the shell side.
pub fn apply_action(
    sim: &mut Sim,
    panel: &mut Panel,
    page: &mut i32,
    a: UiAction,
    dirty: &mut bool,
) {
    /* cont913 dedupe */

    match a {
        UiAction::OpenPanel(p) => {
            if p == Panel::Menu || p == Panel::Missions {
                sim.recompute_menu();
            }
            if p == Panel::Skills {
                sim.enter_skills_view();
            }
            if p == Panel::Options {
                sim.enter_options_view();
            }
            if p == Panel::Curiosity {
                sim.clear_fortune_msg();
            }
            if p == Panel::Menu || p == Panel::Missions || p == Panel::Shop || p == Panel::Skills {
                sim.reset_indecisive();
            }
            *panel = p;
            *page = 0;
            if p == Panel::Badges {
                sim.view_badges();
                *dirty = true;
            }
            if p == Panel::Badges || p == Panel::SecretBadges {
                sim.badge_seen_snap = sim.badge_seen_snapshot();
            }
            if p == Panel::AscendNag {
                sim.phase = Phase::Menu;
                sim.enter_ascend_nag();
                if sim.nag_page == 4 && !sim.save.secondchance { /* frame13 already at nag frame4 */
                }
                if !sim.save.nagme {
                    *panel = Panel::AscendAlloc;
                    sim.enter_ascend_alloc();
                }
            }
        }
        UiAction::StartMission(k) => {
            sim.start_mission(k);
        }
        UiAction::StartAscendance => {
            sim.start_ascendance();
        }
        UiAction::BuyTotalStats => {
            if sim.buy_total_stats() {
                *panel = Panel::TotalStats;
                *dirty = true;
            }
        }
        UiAction::DeleteSave => {
            sim.delete_save();
            *panel = Panel::Intro;
            *page = 0;
            *dirty = true;
        }
        UiAction::ExportCode
        | UiAction::ExportFile
        | UiAction::ImportCode
        | UiAction::ImportFile
        | UiAction::CloudUpload
        | UiAction::CloudDownload => {
            // Shell-executed transfer routes (clipboard/files/network);
            // hs-app/hs-web intercept these before apply_action. Reaching
            // here means the shell declined - show a neutral status.
            sim.transfer_msg = "Transfer unavailable on this platform.".to_string();
        }
        UiAction::KeepCurrentSave => {
            sim.decline_pending_import();
            if sim.pending_import.is_none() {
                *panel = Panel::Transfer;
            }
            *dirty = true;
        }
        UiAction::UseIncomingSave => {
            // The shell persists the result: it sees the import applied
            // here and stores the save (same as any other import).
            sim.accept_pending_import();
            *panel = Panel::Transfer;
            *dirty = true;
        }
        UiAction::SwitchSlot => {
            // Open the local-slot switch/load picker.
            sim.request_slot(hs_core::SlotFlow::Switch);
            *panel = Panel::SlotPicker;
            *page = 0;
        }
        UiAction::CancelSlotPicker => {
            // Abort the open slot flow; return to where it was launched.
            let switch_flow = sim
                .slot_picker
                .as_ref()
                .map(|p| p.flow.is_switch())
                .unwrap_or(false);
            sim.slot_picker = None;
            *panel = if switch_flow {
                Panel::MoreOptions
            } else {
                Panel::Transfer
            };
            *page = 0;
        }
        UiAction::PickSlot(_) => {
            // Shell-executed slot choice; native/web intercept before apply_action.
            sim.transfer_msg = "Slot selection unavailable on this platform.".to_string();
        }
        UiAction::SecretBadges => {
            *panel = Panel::SecretBadges;
            sim.badge_seen_snap = sim.badge_seen_snapshot();
        } // frame11 drawBadge load (cont531)
        UiAction::Credits => {
            *panel = Panel::Credits;
        }
        UiAction::KeyPickDigit(d) => {
            sim.key_pick_digit(d);
        }
        UiAction::KeyAssign(st) => {
            sim.key_assign(st);
            *dirty = true;
        }
        UiAction::AscendNagNext => {
            sim.nag_next();
        }
        UiAction::AscendNagPrev => {
            sim.nag_prev();
        }
        UiAction::AscendNagNo => {
            if sim.nag_no() {
                *panel = Panel::AscendAlloc;
            }
            *dirty = true;
        }
        UiAction::AscendNagYes => {
            sim.nag_yes();
            *panel = Panel::AscendAlloc;
            *dirty = true;
        }
        UiAction::AscendAlloc(i) => {
            sim.ascend_alloc(i);
            *dirty = true;
        }
        UiAction::AscendResetBp => {
            sim.ascend_reset_bp();
            *dirty = true;
        }
        UiAction::AscendCancel => {
            sim.ascend_cancel();
            *panel = Panel::Menu;
            *dirty = true;
        }
        UiAction::AscendConfirm => {
            if sim.ascend_confirm() {
                *panel = Panel::Menu;
                *dirty = true;
            }
        }
        UiAction::BuyBow(id) => {
            sim.buy_bow(id);
            *dirty = true;
        }
        UiAction::BuySpReset => {
            sim.buy_sp_reset();
            *dirty = true;
        }
        UiAction::BuyFortune => {
            let _ = sim.buy_fortune();
            *dirty = true;
        }
        UiAction::BuyScoreType => {
            if sim.buy_score_type() {
                *dirty = true;
            }
        }
        UiAction::UnlockZakum => {
            sim.unlock_zakum();
        }
        UiAction::SpendSkill(n, shift) => {
            let sh = shift || sim.shiftkeydown;
            sim.spend_skill(n, sh);
            *dirty = true;
        }
        UiAction::IntroNext => {
            sim.intro_page = (sim.intro_page + 1).min(3);
        }
        UiAction::IntroPrev => {
            sim.intro_page = (sim.intro_page - 1).max(1);
        }
        UiAction::CycleQuality => {
            sim.cycle_quality();
            *dirty = true;
        }
        UiAction::CycleResScale => {
            sim.cycle_res_scale();
            *dirty = true;
        }
        UiAction::ToggleDmgGfx => {
            sim.save.dmggfx = !sim.save.dmggfx;
            *dirty = true;
        }
        UiAction::SetSkillTab(n) => {
            sim.save.skilltab = n.clamp(1, 6);
            sim.save.skillpage = true;
            *dirty = true;
        }
        UiAction::SetSkillPage(skills) => {
            if skills {
                sim.enter_skills_view();
            }
            sim.save.skillpage = skills;
            *dirty = true;
        }
        UiAction::SetScoreDisp(ty) => {
            sim.save.scoredisptype = ty as f64;
            *dirty = true;
        }
        UiAction::ToggleOops => {
            sim.save.oops = !sim.save.oops;
            *dirty = true;
        }
        UiAction::QuitToResults => {
            sim.quit_to_results();
            *dirty = true;
        }
        UiAction::Page(p, d) => {
            *panel = p;
            *page = (*page + d).max(0);
            match p {
                Panel::Missions => {
                    if d < 0 {
                        sim.save.pageoffset = (sim.save.pageoffset - 5.0).max(0.0);
                    } else {
                        let m = sim.howmany_missions() as f64;
                        if sim.save.pageoffset + 5.0 < m {
                            sim.save.pageoffset += 5.0;
                        }
                    }
                }
                Panel::Shop => {
                    let howmanybows = hs_core::howmany_bows(sim.save.yourbow);
                    if d < 0 {
                        if sim.save.bowpageoffset >= sim.save.yourbow {
                            sim.save.bowpageoffset = (sim.save.bowpageoffset - 5.0).max(0.0);
                        }
                    } else if sim.save.bowpageoffset + 5.0 < howmanybows {
                        sim.save.bowpageoffset += 5.0;
                    }
                }
                Panel::Badges => {
                    sim.page_badges(d);
                }
                Panel::SecretBadges => {
                    sim.page_sbadges(d);
                }
                Panel::Skills => {
                    sim.save.skillpage = d > 0;
                }
                _ => {}
            }
            *dirty = true;
        }
        UiAction::Noop => {}
    }
}

/// releaseOutside / blur pending-action cancellation (btns 1194/1460
/// indecisive setups; cont913 dedupe of the 4 shell sites).
/// Shared shell pointer state machine (cont934): press/release/
/// blur semantics identical across shells; shells differ only in
/// `dirty`/`scene_dirty` side effects and pointer-id types, which
/// stay in the shells. Pointer-id guards (single active pointer,
/// cont544) are also supplied here so the decision logic lives once.
pub struct PointerState<Id: Copy + PartialEq> {
    pub active: Option<Id>,
    pub charging: bool,
    pub pending: Option<UiAction>,
}

impl<Id: Copy + PartialEq> PointerState<Id> {
    /// Pointer down at stage (gx, gy). Returns false if another
    /// pointer is already active (second contact ignored, cont544).
    pub fn press(
        &mut self,
        sim: &mut Sim,
        zones: &[Zone],
        renderer_mouse_down: &mut bool,
        pid: Id,
        gx: f64,
        gy: f64,
    ) -> bool {
        if self.active.is_some() {
            return false;
        }
        self.active = Some(pid);
        *renderer_mouse_down = true;
        sim.cursor_x = gx;
        sim.cursor_y = gy;
        if sim.phase == Phase::Combat {
            self.charging = true;
            sim.press_fire();
        } else {
            // Menu + Results buttons fire on release (SWF btn1453
            // on(release)); press only records the pending action.
            self.pending = None; // stale release must not linger
            if let Some(a) = hit_test(zones, gx as f32, gy as f32) {
                self.pending = Some(a);
            }
        }
        true
    }

    /// Pointer up. Returns the action to apply, if the release
    /// matched the press-time pending action on Menu/Results.
    /// `results_to_menu` reports that transition happened so the
    /// shell can mark its save dirty (web does; native latches
    /// via apply_action's dirty flag).
    pub fn release(
        &mut self,
        sim: &mut Sim,
        zones: &[Zone],
        renderer_mouse_down: &mut bool,
        pid: Id,
        gx: f64,
        gy: f64,
    ) -> Option<UiAction> {
        if self.active.map(|a| a != pid).unwrap_or(false) {
            return None; // non-active pointer release: ignore (cont544)
        }
        self.active = None;
        *renderer_mouse_down = false;
        sim.cursor_x = gx;
        sim.cursor_y = gy;
        if self.charging && sim.phase == Phase::Combat {
            sim.release_fire(gx, gy);
        }
        self.charging = false;
        if sim.phase == Phase::Menu || sim.phase == Phase::Results {
            if let Some(pa) = self.pending.take() {
                return match hit_test(zones, gx as f32, gy as f32) {
                    Some(a) if a == pa => {
                        if sim.phase == Phase::Results {
                            sim.phase = Phase::Menu;
                        }
                        Some(a)
                    }
                    _ => {
                        pending_cancel(sim, &pa);
                        None
                    }
                };
            }
        }
        None
    }

    /// Focus loss: Flash delivers releaseOutside (NOT release).
    /// Combat charge cancels silently; menu pending runs only the
    /// releaseOutside setups via pending_cancel.
    pub fn blur(&mut self, sim: &mut Sim, renderer_mouse_down: &mut bool) {
        self.active = None;
        *renderer_mouse_down = false;
        self.charging = false;
        if let Some(pa) = self.pending.take() {
            pending_cancel(sim, &pa);
        }
    }
}

/// Run a pending press's BAR releaseOutside setups without firing
/// its action (mission-click indecisive / buy-bow indecisive).
/// Used by shell blur paths and mismatched releases (cont313/934).
pub fn pending_cancel(sim: &mut Sim, pa: &UiAction) {
    match pa {
        UiAction::StartMission(k) => {
            let n: f64 = k.parse().unwrap_or(0.0);
            sim.set_indecisive_mission(n);
        }
        UiAction::BuyBow(_) => {
            sim.set_indecisive();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)] // test fixtures mutate defaults (cont914)
    use super::*;
    #[test]
    fn popup_blend_integer_exact() {
        // cont789 NEW-72a exhaustive gate: integer forms == f32 originals, all 256.
        for v in 0u32..=255 {
            let f = v as f32;
            let r_old = (0.0f32 * 0.75 + f * 0.25).round() as u32;
            let r_new = ((v as u16 + 2) >> 2) as u32;
            assert_eq!(r_old, r_new, "R/G channel v={v}");
            let b_old = (102.0f32 * 0.75 + f * 0.25).round() as u32;
            let b_new = 77 + (v >> 2);
            assert_eq!(b_old, b_new, "B channel v={v}");
        }
    }

    fn solid_pack() -> AssetPack {
        // 4x4 atlas, alpha 255 everywhere, pure red; rect covers all.
        let mut atlas = vec![0u8; 4 * 4 * 4];
        for i in 0..16 {
            atlas[i * 4] = 255;
            atlas[i * 4 + 3] = 255;
        }
        AssetPack {
            atlas,
            atlas_idx: Vec::new(),
            palette: Vec::new(),
            atlas_blocks: Vec::new(),
            atlas_block_off: Vec::new(),
            atlas_block_w: 0,
            atlas_w: 4,
            atlas_h: 4,
            rects: Default::default(),
            rects_by_id: Vec::new(),
            sprite_ids: Default::default(),
            font_arc: None,
            font_bold_arc: None,
            font_bold_sub_arc: None,
            font_full_arc: None,
            frames: Vec::new(),
            frame_pngs: Vec::new(),
            frame_cache: std::cell::RefCell::new(None),
            font: Vec::new(),
            font_bold: Vec::new(),
            font_full: Vec::new(),
            font_bold_sub: Vec::new(),
        }
    }
    #[test]
    fn rotated_blit_honors_subpixel_center() {
        // Registration at exact center of a pixel vs at a pixel corner must place
        // the rotated square differently (old code truncated center to i32).
        let r = Rect {
            x: 0,
            y: 0,
            w: 4,
            h: 4,
            ox: 2.0,
            oy: 2.0,
            frame: 0,
        };
        let pack = solid_pack();
        let ink = |cx: f32, cy: f32| -> Vec<(i32, i32)> {
            let mut fb = Framebuffer::new();
            fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [0, 0, 0, 255]);
            fb.blit_rotated(&pack, r, cx, cy, 30.0);
            let mut v = Vec::new();
            for y in 0..fb.h as i32 {
                for x in 0..fb.w as i32 {
                    let i = ((y as u32 * fb.w + x as u32) * 4) as usize;
                    if fb.pixels[i] == 255 {
                        v.push((x, y));
                    }
                }
            }
            v
        };
        let a = ink(100.0, 100.0);
        let b = ink(100.5, 100.0);
        assert_ne!(a, b, "half-pixel center shift must move the rasterization");
        assert!(!a.is_empty() && a.contains(&(100, 100)));
        let c = ink(100.0, 100.0);
        assert_eq!(a, c, "deterministic");
    }
    #[test]
    fn recorder_captures_image_blits_without_changing_pixels() {
        use crate::vector::DrawCmd;
        let pack = solid_pack();
        let r = Rect {
            x: 0,
            y: 0,
            w: 4,
            h: 4,
            frame: 0,
            ox: 2.0,
            oy: 2.0,
        };

        // Wrapper blit_at -> blit_at_aniso: exactly one Image command (no
        // wrapper/leaf double), and recording leaves the raster identical.
        let mut reference = Framebuffer::new();
        reference.blit_at(&pack, r, 100.0, 100.0, 1.0, false, 1.0);

        let mut fb = Framebuffer::new();
        fb.start_recording();
        fb.blit_at(&pack, r, 100.0, 100.0, 1.0, false, 1.0);
        let cmds = fb.take_commands().expect("recording active");
        assert_eq!(
            fb.pixels, reference.pixels,
            "image recording must not alter raster"
        );
        assert_eq!(cmds.len(), 1, "wrapper+leaf must emit one Image: {cmds:?}");
        match &cmds[0] {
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
                assert_eq!((*sx, *sy, *sw, *sh), (0.0, 0.0, 4.0, 4.0));
                assert_eq!((*rx, *ry), (2.0, 2.0));
                assert_eq!((*ox, *oy), (100.0, 100.0));
                assert_eq!((*scale_x, *scale_y), (1.0, 1.0));
                assert!(!*flip);
                assert_eq!(*alpha, 1.0);
                assert!(rotation_deg.is_none());
                assert!(affine.is_none());
                assert!(cxform.is_none(), "plain blit has identity cxform");
            }
            other => panic!("expected Image command, got {other:?}"),
        }

        // Rotated blit with identity CXFORM: rotation captured, cxform None.
        let mut fb = Framebuffer::new();
        fb.start_recording();
        fb.blit_rotated_cx(&pack, r, 50.0, 60.0, 30.0, [256, 256, 256], [0, 0, 0], 256);
        let cmds = fb.take_commands().unwrap();
        assert_eq!(cmds.len(), 1);
        match &cmds[0] {
            DrawCmd::Image {
                ox,
                oy,
                rotation_deg,
                cxform,
                affine,
                ..
            } => {
                assert_eq!((*ox, *oy), (50.0, 60.0));
                assert_eq!(rotation_deg, &Some(30.0_f32));
                assert!(cxform.is_none(), "identity cxform normalizes to None");
                assert!(affine.is_none());
            }
            other => panic!("expected rotated Image, got {other:?}"),
        }

        // Non-identity CXFORM on the scaled path: full mult/add/amult captured.
        let mut fb = Framebuffer::new();
        fb.start_recording();
        fb.blit_cxform_scaled(
            &pack,
            Some(r),
            10.0,
            20.0,
            2.0,
            true,
            0.75,
            [128, 200, 256],
            [10, -20, 0],
            200,
        );
        let cmds = fb.take_commands().unwrap();
        assert_eq!(cmds.len(), 1);
        match &cmds[0] {
            DrawCmd::Image {
                scale_x,
                scale_y,
                flip,
                alpha,
                rotation_deg,
                cxform,
                ..
            } => {
                assert_eq!((*scale_x, *scale_y), (2.0, 2.0));
                assert!(*flip);
                assert_eq!(*alpha, 0.75);
                assert!(rotation_deg.is_none());
                assert_eq!(
                    cxform,
                    &Some([128, 200, 256, 10, -20, 0, 200]),
                    "non-identity color transform captured"
                );
            }
            other => panic!("expected cxform Image, got {other:?}"),
        }

        // General affine placement captured as a matrix (supersedes scale/rot).
        let mut fb = Framebuffer::new();
        fb.start_recording();
        fb.blit_affine(&pack, r, 7.0, 9.0, 1.0, 0.0, 0.0, 1.0);
        let cmds = fb.take_commands().unwrap();
        assert_eq!(cmds.len(), 1);
        match &cmds[0] {
            DrawCmd::Image {
                ox,
                oy,
                affine,
                rotation_deg,
                ..
            } => {
                assert_eq!((*ox, *oy), (7.0, 9.0));
                assert_eq!(affine, &Some([1.0, 0.0, 0.0, 1.0]));
                assert!(rotation_deg.is_none());
            }
            other => panic!("expected affine Image, got {other:?}"),
        }
    }

    #[test]
    fn glyph_run_regular_fallback_slot_is_not_bold() {
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);

        let mut fb = Framebuffer::new();
        fb.start_recording();
        r.draw_layout_line(
            &mut fb,
            FontSlot::Regular,
            0.0,
            0.0,
            12.0,
            [0, 0, 0],
            "Green GJVWz9",
            1.0,
        );
        let cmds = fb.take_commands().unwrap();
        let glyphs = cmds
            .iter()
            .find_map(|c| match c {
                DrawCmd::GlyphRun { glyphs, .. } => Some(glyphs),
                _ => None,
            })
            .expect("expected GlyphRun for regular text");
        let g = glyphs
            .iter()
            .find(|g| g.ch == 'G' as u32)
            .expect("expected 'G' glyph");
        assert_eq!(
            g.slot,
            FontSlot::Full as u8,
            "regular 'G' must fall back to FontSlot::Full (slot 3)"
        );
        assert!(
            glyphs.iter().all(|g| !g.is_bold()),
            "all glyphs in a regular run (including Full fallback) must be normal weight"
        );

        let mut fb_bold = Framebuffer::new();
        fb_bold.start_recording();
        r.draw_layout_line(
            &mut fb_bold,
            FontSlot::Bold,
            0.0,
            0.0,
            12.0,
            [0, 0, 0],
            "Green 9",
            1.0,
        );
        let cmds_bold = fb_bold.take_commands().unwrap();
        let glyphs_bold = cmds_bold
            .iter()
            .find_map(|c| match c {
                DrawCmd::GlyphRun { glyphs, .. } => Some(glyphs),
                _ => None,
            })
            .expect("expected GlyphRun for bold text");
        assert!(
            glyphs_bold.iter().all(|g| g.is_bold()),
            "all glyphs in a bold run must be bold weight"
        );
    }

    #[test]
    fn rotated_blit_reaches_registration_corner_extremes() {
        // Arrow-like rect 33x8, registration (15,1): farthest corner radius 19.3.
        // Old center-based box (ceil(hypot(16.5,4))=17) clipped diagonal extremes.
        let mut atlas = vec![0u8; 33 * 8 * 4];
        for i in 0..33 * 8 {
            atlas[i * 4] = 255;
            atlas[i * 4 + 3] = 255;
        }
        let pack = AssetPack {
            atlas,
            atlas_idx: Vec::new(),
            palette: Vec::new(),
            atlas_blocks: Vec::new(),
            atlas_block_off: Vec::new(),
            atlas_block_w: 0,
            atlas_w: 33,
            atlas_h: 8,
            rects: Default::default(),
            rects_by_id: Vec::new(),
            sprite_ids: Default::default(),
            font_arc: None,
            font_bold_arc: None,
            font_bold_sub_arc: None,
            font_full_arc: None,
            frames: Vec::new(),
            frame_pngs: Vec::new(),
            frame_cache: std::cell::RefCell::new(None),
            font: Vec::new(),
            font_bold: Vec::new(),
            font_full: Vec::new(),
            font_bold_sub: Vec::new(),
        };
        let r = Rect {
            x: 0,
            y: 0,
            w: 33,
            h: 8,
            ox: 15.0,
            oy: 1.0,
            frame: 0,
        };
        let (cx, cy) = (320.0f32, 150.0f32);
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [0, 0, 0, 255]);
        fb.blit_rotated(&pack, r, cx, cy, 45.0);
        let mut maxr = 0.0f32;
        for y in 0..fb.h as i32 {
            for x in 0..fb.w as i32 {
                let i = ((y as u32 * fb.w + x as u32) * 4) as usize;
                if fb.pixels[i] == 255 {
                    let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                    if d > maxr {
                        maxr = d;
                    }
                }
            }
        }
        assert!(
            maxr > 17.5,
            "ink must reach registration-corner radius ~19.3, got max {maxr}"
        );
    }
    #[test]
    fn rotated_blit_conserves_opaque_coverage_at_45deg() {
        // Exact area integration over the rotated dest-pixel footprint must
        // conserve total coverage: sum(alpha) ~= rect area (264) for a fully
        // opaque 33x8 rect. The old AABB footprint (area 2x at 45deg) leaks
        // coverage at every diagonal edge (cont574).
        let mut atlas = vec![0u8; 33 * 8 * 4];
        for i in 0..33 * 8 {
            atlas[i * 4] = 255;
            atlas[i * 4 + 3] = 255;
        }
        let pack = AssetPack {
            atlas,
            atlas_idx: Vec::new(),
            palette: Vec::new(),
            atlas_blocks: Vec::new(),
            atlas_block_off: Vec::new(),
            atlas_block_w: 0,
            atlas_w: 33,
            atlas_h: 8,
            rects: Default::default(),
            rects_by_id: Vec::new(),
            sprite_ids: Default::default(),
            font_arc: None,
            font_bold_arc: None,
            font_bold_sub_arc: None,
            font_full_arc: None,
            frames: Vec::new(),
            frame_pngs: Vec::new(),
            frame_cache: std::cell::RefCell::new(None),
            font: Vec::new(),
            font_bold: Vec::new(),
            font_full: Vec::new(),
            font_bold_sub: Vec::new(),
        };
        let r = Rect {
            x: 0,
            y: 0,
            w: 33,
            h: 8,
            ox: 15.0,
            oy: 1.0,
            frame: 0,
        };
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [0, 0, 0, 255]);
        fb.blit_rotated(&pack, r, 320.0, 150.0, 45.0);
        let mut total = 0f64;
        for y in 0..fb.h as i32 {
            for x in 0..fb.w as i32 {
                let i = ((y as u32 * fb.w + x as u32) * 4) as usize;
                total += fb.pixels[i] as f64 / 255.0;
            }
        }
        assert!(
            (total - 264.0).abs() < 3.0,
            "coverage must conserve rect area 264, got {total}"
        );
    }
    #[test]
    fn rotated_blit_affine_skew_conserves_opaque_coverage() {
        // Same conservation law through the affine (skew) path: the dest
        // footprint is the inverse-mapped unit square (area |det inv| = 1/|det|).
        let mut atlas = vec![0u8; 20 * 20 * 4];
        for i in 0..20 * 20 {
            atlas[i * 4 + 2] = 255;
            atlas[i * 4 + 3] = 255;
        }
        let pack = AssetPack {
            atlas,
            atlas_idx: Vec::new(),
            palette: Vec::new(),
            atlas_blocks: Vec::new(),
            atlas_block_off: Vec::new(),
            atlas_block_w: 0,
            atlas_w: 20,
            atlas_h: 20,
            rects: Default::default(),
            rects_by_id: Vec::new(),
            sprite_ids: Default::default(),
            font_arc: None,
            font_bold_arc: None,
            font_bold_sub_arc: None,
            font_full_arc: None,
            frames: Vec::new(),
            frame_pngs: Vec::new(),
            frame_cache: std::cell::RefCell::new(None),
            font: Vec::new(),
            font_bold: Vec::new(),
            font_full: Vec::new(),
            font_bold_sub: Vec::new(),
        };
        let r = Rect {
            x: 0,
            y: 0,
            w: 20,
            h: 20,
            ox: 10.0,
            oy: 10.0,
            frame: 0,
        };
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [0, 0, 0, 255]);
        // key_mc-class skew: a=1,b=-0.6865692,c=0,d=1 -> det=1, area conserved at 400.
        fb.blit_affine(&pack, r, 320.0, 150.0, 1.0, -0.6865692, 0.0, 1.0);
        let mut total = 0f64;
        for y in 0..fb.h as i32 {
            for x in 0..fb.w as i32 {
                let i = ((y as u32 * fb.w + x as u32) * 4 + 2) as usize;
                total += fb.pixels[i] as f64 / 255.0;
            }
        }
        assert!(
            (total - 400.0).abs() < 5.0,
            "affine coverage must conserve rect area 400, got {total}"
        );
    }
    #[test]
    fn rotated_blit_does_not_bleed_outside_true_footprint() {
        // A dest pixel whose exact rotated footprint misses the rect entirely
        // must receive zero ink. The AABB footprint bleeds into such pixels
        // (33x8 @45deg: corner-adjacent dest pixels) (cont574).
        let mut atlas = vec![0u8; 33 * 8 * 4];
        for i in 0..33 * 8 {
            atlas[i * 4] = 255;
            atlas[i * 4 + 3] = 255;
        }
        let pack = AssetPack {
            atlas,
            atlas_idx: Vec::new(),
            palette: Vec::new(),
            atlas_blocks: Vec::new(),
            atlas_block_off: Vec::new(),
            atlas_block_w: 0,
            atlas_w: 33,
            atlas_h: 8,
            rects: Default::default(),
            rects_by_id: Vec::new(),
            sprite_ids: Default::default(),
            font_arc: None,
            font_bold_arc: None,
            font_bold_sub_arc: None,
            font_full_arc: None,
            frames: Vec::new(),
            frame_pngs: Vec::new(),
            frame_cache: std::cell::RefCell::new(None),
            font: Vec::new(),
            font_bold: Vec::new(),
            font_full: Vec::new(),
            font_bold_sub: Vec::new(),
        };
        let r = Rect {
            x: 0,
            y: 0,
            w: 33,
            h: 8,
            ox: 15.0,
            oy: 1.0,
            frame: 0,
        };
        let (cx, cy, deg) = (320.0f32, 150.0f32, 45.0f32);
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [0, 0, 0, 255]);
        fb.blit_rotated(&pack, r, cx, cy, deg);
        let rad = deg.to_radians();
        let (sn, cs) = rad.sin_cos();
        // true footprint corners in source space for a dest pixel center offset (dx,dy)
        let fp = |dx: f64, dy: f64| -> [(f64, f64); 4] {
            let mut pts = [(0.0, 0.0); 4];
            for (k, (ex, ey)) in [(-0.5f64, -0.5f64), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)]
                .iter()
                .enumerate()
            {
                let lx = dx + ex;
                let ly = dy + ey;
                pts[k] = (
                    (lx * cs as f64 + ly * sn as f64) + 15.0,
                    (-lx * sn as f64 + ly * cs as f64) + 1.0,
                );
            }
            pts
        };
        let mut bleed = 0usize;
        for y in 0..fb.h as i32 {
            for x in 0..fb.w as i32 {
                let dx = x as f64 + 0.5 - cx as f64;
                let dy = y as f64 + 0.5 - cy as f64;
                let pts = fp(dx, dy);
                // footprint fully outside rect [0,33]x[0,8] if all corners beyond one edge
                let outside = pts.iter().all(|&p| p.0 < 0.0)
                    || pts.iter().all(|&p| p.0 > 33.0)
                    || pts.iter().all(|&p| p.1 < 0.0)
                    || pts.iter().all(|&p| p.1 > 8.0);
                if outside {
                    let i = ((y as u32 * fb.w + x as u32) * 4) as usize;
                    if fb.pixels[i] > 0 {
                        bleed += 1;
                    }
                }
            }
        }
        assert_eq!(
            bleed, 0,
            "no ink allowed outside the true rotated footprint"
        );
    }
    #[test]
    fn rotated_blit_edge_alpha_matches_exact_footprint() {
        // Dest pixel (331,164) for the 33x8 rect @45deg: exact rotated-footprint
        // coverage is 0.104 (alpha 27/255); the AABB footprint overestimates
        // at 0.228 (58/255). Exact polygon integration must land on 27.
        let mut atlas = vec![0u8; 33 * 8 * 4];
        for i in 0..33 * 8 {
            atlas[i * 4] = 255;
            atlas[i * 4 + 3] = 255;
        }
        let pack = AssetPack {
            atlas,
            atlas_idx: Vec::new(),
            palette: Vec::new(),
            atlas_blocks: Vec::new(),
            atlas_block_off: Vec::new(),
            atlas_block_w: 0,
            atlas_w: 33,
            atlas_h: 8,
            rects: Default::default(),
            rects_by_id: Vec::new(),
            sprite_ids: Default::default(),
            font_arc: None,
            font_bold_arc: None,
            font_bold_sub_arc: None,
            font_full_arc: None,
            frames: Vec::new(),
            frame_pngs: Vec::new(),
            frame_cache: std::cell::RefCell::new(None),
            font: Vec::new(),
            font_bold: Vec::new(),
            font_full: Vec::new(),
            font_bold_sub: Vec::new(),
        };
        let r = Rect {
            x: 0,
            y: 0,
            w: 33,
            h: 8,
            ox: 15.0,
            oy: 1.0,
            frame: 0,
        };
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [0, 0, 0, 255]);
        fb.blit_rotated(&pack, r, 320.0, 150.0, 45.0);
        let i = ((164u32 * fb.w + 331) * 4) as usize;
        let got = fb.pixels[i] as i32;
        assert!(
            (got - 27).abs() <= 2,
            "exact footprint alpha must be ~27/255, got {got}"
        );
    }
    #[test]
    fn scaled_blit_fractional_edge_alpha_exact() {
        // 33x8 opaque rect, scale 0.6487, origin (50.7, 150.25), reg (5,1):
        // exact dest span x = 50.7-5*0.6487=47.456 .. 50.7+28*0.6487=68.86.
        // First dest pixel (47) coverage = (48-47.456) = 0.544 width -> alpha
        // 139/255 (y fully inside its row band for pixel row containing 150.25-0.6487..).
        // The old round-to-integer origin + stretched fw put this edge pixel
        // at alpha ~1.0 or shifted the span by a pixel (cont575).
        let mut atlas = vec![0u8; 33 * 8 * 4];
        for i in 0..33 * 8 {
            atlas[i * 4] = 255;
            atlas[i * 4 + 3] = 255;
        }
        let pack = AssetPack {
            atlas,
            atlas_idx: Vec::new(),
            palette: Vec::new(),
            atlas_blocks: Vec::new(),
            atlas_block_off: Vec::new(),
            atlas_block_w: 0,
            atlas_w: 33,
            atlas_h: 8,
            rects: Default::default(),
            rects_by_id: Vec::new(),
            sprite_ids: Default::default(),
            font_arc: None,
            font_bold_arc: None,
            font_bold_sub_arc: None,
            font_full_arc: None,
            frames: Vec::new(),
            frame_pngs: Vec::new(),
            frame_cache: std::cell::RefCell::new(None),
            font: Vec::new(),
            font_bold: Vec::new(),
            font_full: Vec::new(),
            font_bold_sub: Vec::new(),
        };
        let r = Rect {
            x: 0,
            y: 0,
            w: 33,
            h: 8,
            ox: 5.0,
            oy: 1.0,
            frame: 0,
        };
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [0, 0, 0, 255]);
        fb.blit_at(&pack, r, 50.7, 200.25, 0.6487, false, 1.0);
        // y dest span: 200.25-0.6487=199.601 .. 200.25+7*0.6487=204.79. Row 200 is fully covered vertically.
        let i = ((200u32 * fb.w + 47) * 4) as usize;
        let got = fb.pixels[i] as i32;
        assert!(
            (got - 139).abs() <= 3,
            "left edge alpha must be ~139/255 (0.544 coverage), got {got}"
        );
        // Right edge: pixel 68 coverage = 68.86-68 = 0.86 -> alpha 220/255.
        let j = ((200u32 * fb.w + 68) * 4) as usize;
        let gotr = fb.pixels[j] as i32;
        assert!(
            (gotr - 220).abs() <= 3,
            "right edge alpha must be ~220/255 (0.86 coverage), got {gotr}"
        );
        // Pixel 69 must be untouched.
        let k = ((200u32 * fb.w + 69) * 4) as usize;
        assert_eq!(fb.pixels[k], 0, "no ink past exact dest span");
    }
    #[test]
    fn scaled_blit_flip_mirrors_within_dest_rect() {
        // Gradient rect (left black -> right white) flipped at scale 0.5:
        // ink must decrease left->right across the dest span, integral origin.
        let mut atlas = vec![0u8; 40 * 4 * 4];
        for y in 0..4 {
            for x in 0..40u8 {
                let i = (y * 40 + x as usize) * 4;
                atlas[i] = x * 6;
                atlas[i + 1] = x * 6;
                atlas[i + 2] = x * 6;
                atlas[i + 3] = 255;
            }
        }
        let pack = AssetPack {
            atlas,
            atlas_idx: Vec::new(),
            palette: Vec::new(),
            atlas_blocks: Vec::new(),
            atlas_block_off: Vec::new(),
            atlas_block_w: 0,
            atlas_w: 40,
            atlas_h: 4,
            rects: Default::default(),
            rects_by_id: Vec::new(),
            sprite_ids: Default::default(),
            font_arc: None,
            font_bold_arc: None,
            font_bold_sub_arc: None,
            font_full_arc: None,
            frames: Vec::new(),
            frame_pngs: Vec::new(),
            frame_cache: std::cell::RefCell::new(None),
            font: Vec::new(),
            font_bold: Vec::new(),
            font_full: Vec::new(),
            font_bold_sub: Vec::new(),
        };
        let r = Rect {
            x: 0,
            y: 0,
            w: 40,
            h: 4,
            ox: 20.0,
            oy: 2.0,
            frame: 0,
        };
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [0, 0, 0, 255]);
        fb.blit_at(&pack, r, 120.0, 100.0, 0.5, true, 1.0);
        let px = |x: u32| fb.pixels[((100u32 * fb.w + x) * 4) as usize] as i32;
        assert!(
            px(112) > px(128),
            "flipped gradient must decrease left->right: {} vs {}",
            px(112),
            px(128)
        );
        assert!(px(128) > 0, "right side still inked");
    }
    #[test]
    fn unscaled_fractional_origin_splits_alpha_half_pixel() {
        // Scale 1.0 at half-pixel origin: a solid 10x10 rect's left column
        // (half covered) must blend at 50% (127..129/255), interior at 100%.
        // Pre-cont575 integer snapping put the column at full alpha, shifted.
        let mut atlas = vec![0u8; 10 * 10 * 4];
        for i in 0..100 {
            atlas[i * 4] = 255;
            atlas[i * 4 + 3] = 255;
        }
        let pack = AssetPack {
            atlas,
            atlas_idx: Vec::new(),
            palette: Vec::new(),
            atlas_blocks: Vec::new(),
            atlas_block_off: Vec::new(),
            atlas_block_w: 0,
            atlas_w: 10,
            atlas_h: 10,
            rects: Default::default(),
            rects_by_id: Vec::new(),
            sprite_ids: Default::default(),
            font_arc: None,
            font_bold_arc: None,
            font_bold_sub_arc: None,
            font_full_arc: None,
            frames: Vec::new(),
            frame_pngs: Vec::new(),
            frame_cache: std::cell::RefCell::new(None),
            font: Vec::new(),
            font_bold: Vec::new(),
            font_full: Vec::new(),
            font_bold_sub: Vec::new(),
        };
        let r = Rect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
            ox: 0.0,
            oy: 0.0,
            frame: 0,
        };
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [0, 0, 0, 255]);
        fb.blit_at(&pack, r, 100.5, 100.0, 1.0, false, 1.0);
        let px = |x: u32, y: u32| fb.pixels[((y * fb.w + x) * 4) as usize] as i32;
        let left = px(100, 105);
        assert!(
            (left - 128).abs() <= 2,
            "half-covered column alpha ~128, got {left}"
        );
        assert_eq!(px(101, 105), 255, "interior column full alpha");
        assert_eq!(px(109, 105), 255, "interior column full alpha");
        let right = px(110, 105);
        assert!(
            (right - 128).abs() <= 2,
            "half-covered right column alpha ~128, got {right}"
        );
        assert_eq!(px(99, 105), 0, "no ink before dest rect");
        assert_eq!(px(111, 105), 0, "no ink past dest rect");
    }
    #[test]
    fn bold_text_width_includes_kerning() {
        // Arial Bold kern pair (A,V) = -76 units of 2048upem: at 22px the
        // measured width of "Available" must be ~0.82px narrower than the
        // raw advance sum. Flash's text engine applies kern; ours must too
        // in BOTH measurement and glyph placement (cont580).
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let scaled = r.font_bold.as_scaled(r.px_for(&r.font_bold, 22.0));
        let raw: f32 = "Available"
            .chars()
            .map(|c| scaled.h_advance(r.font_bold.glyph_id(c)))
            .sum();
        let w = r.text_width_bold(22.0, "Available");
        assert!(
            w < raw - 0.5,
            "kerned width {w} must beat raw sum {raw} by >0.5px"
        );
        assert!(
            (raw - w - 0.82).abs() < 0.15,
            "kern delta ~0.82px expected, got {}",
            raw - w
        );
    }
    #[test]
    fn transfer_panel_zones_and_text() {
        // Save-transfer panel: six route rows hit-test to transfer actions,
        // feedback text paints ink, Options exposes the entry row.
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut sim = Sim::new(hs_core::Save::default());
        sim.transfer_msg = "Imported save: level 1, 0 mesos. Saved.".to_string();
        let mut fb = Framebuffer::new();
        let zones = r.render(&sim, &pack, Panel::Transfer, 0, &mut fb);
        for (label, want) in [
            ("ExportCode", UiAction::ExportCode),
            ("ExportFile", UiAction::ExportFile),
            ("ImportCode", UiAction::ImportCode),
            ("ImportFile", UiAction::ImportFile),
            ("CloudUpload", UiAction::CloudUpload),
            ("CloudDownload", UiAction::CloudDownload),
        ] {
            assert!(
                zones.iter().any(|z| z.action == want),
                "transfer zone {label} missing"
            );
        }
        // Feedback text ink present in the message column (right of the
        // button rows, clipped above the back button).
        let ink_in = |fb: &Framebuffer, x0: u32, x1: u32, y0: u32, y1: u32| -> u64 {
            // Near-black ink only: text is BLACK; button faces (blue/red)
            // must not count.
            let mut n = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = ((y * fb.w + x) * 4) as usize;
                    if fb.pixels[i] < 200 && fb.pixels[i + 1] < 200 && fb.pixels[i + 2] < 200 {
                        n += 1;
                    }
                }
            }
            n
        };
        let ink = ink_in(&fb, 340, 616, 52, 230);
        assert!(ink > 50, "transfer feedback ink too sparse: {ink}");
        // Long exported code (bug: "Clipboard failed (...). Code:\nHS1...."
        // drew at y=296 off the bottom of the 300px stage): must hard-wrap
        // into the message column and clip at y=230 — visible, on-screen.
        let mut fb4 = Framebuffer::new();
        let mut sim4 = Sim::new(hs_core::Save::default());
        sim4.transfer_msg = format!("Clipboard failed (x). Code:\nHS1.{}", "Ab3_".repeat(200));
        let _ = r.render(&sim4, &pack, Panel::Transfer, 0, &mut fb4);
        let vis = ink_in(&fb4, 340, 616, 52, 230);
        // (probe removed: ink below y237 was blue button faces, not text)
        assert!(
            vis > 200,
            "wrapped code must render in message column: {vis}"
        );
        // Text must clip above the back button: ink at/below y237 in the
        // message column must equal the empty-message control (panel
        // furniture only — row-button edges/labels live there).
        let mut fb5 = Framebuffer::new();
        let sim5 = Sim::new(hs_core::Save::default());
        let _ = r.render(&sim5, &pack, Panel::Transfer, 0, &mut fb5);
        let below = ink_in(&fb4, 370, 450, 237, 300);
        let below_ctl = ink_in(&fb5, 370, 450, 237, 300);
        assert_eq!(
            below, below_ctl,
            "transfer text leaked below y237: {below} vs control {below_ctl}"
        );
        let strip = ink_in(&fb4, 24, 616, 296, 300);
        assert_eq!(strip, 0, "no ink in the old off-screen strip: {strip}");
        // Options routes via More Options to Transfer + resolution.
        let mut fb2 = Framebuffer::new();
        let sim2 = Sim::new(hs_core::Save::default());
        let zones2 = r.render(&sim2, &pack, Panel::Options, 0, &mut fb2);
        assert!(
            zones2
                .iter()
                .any(|z| z.action == UiAction::OpenPanel(Panel::MoreOptions)),
            "options more-options entry missing"
        );
        assert!(
            !zones2
                .iter()
                .any(|z| z.action == UiAction::OpenPanel(Panel::Transfer)),
            "transfer must not be direct from options"
        );
        assert!(
            !zones2.iter().any(|z| z.action == UiAction::CycleResScale),
            "resolution must not be inline in options"
        );
        // More Options panel: resolution toggle + transfer + MISSION/OPTIONS bottom nav.
        let mut fb3 = Framebuffer::new();
        let zones3 = r.render(&sim2, &pack, Panel::MoreOptions, 0, &mut fb3);
        let px3 = |fb: &Framebuffer, x: u32, y: u32| -> [u8; 3] {
            let i = ((y * fb.w + x) * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };
        assert!(
            zones3.iter().any(|z| z.action == UiAction::CycleResScale),
            "more-options resolution toggle missing"
        );
        assert!(
            zones3
                .iter()
                .any(|z| z.action == UiAction::OpenPanel(Panel::Transfer)),
            "more-options transfer entry missing"
        );
        assert!(
            zones3
                .iter()
                .any(|z| z.action == UiAction::OpenPanel(Panel::Options)),
            "more-options back missing"
        );
        assert_eq!(
            hit_test(&zones3, 469.0, 263.0),
            Some(UiAction::OpenPanel(Panel::Menu)),
            "more-options MISSION button must open Menu"
        );
        assert_eq!(
            hit_test(&zones3, 577.0, 263.0),
            Some(UiAction::OpenPanel(Panel::Options)),
            "more-options OPTIONS button must open Options"
        );
        assert_eq!(
            px3(&fb3, 428, 251),
            [204, 102, 51],
            "more-options MISSION button must be orange"
        );
        assert_eq!(
            px3(&fb3, 536, 251),
            [0, 153, 102],
            "more-options OPTIONS button must match Missions-page teal"
        );
        assert_eq!(
            px3(&fb3, 30, 250),
            [255, 255, 255],
            "old bottom-left Options button area must be white"
        );
        // Transfer back returns to More Options (not Options directly).
        assert!(
            zones
                .iter()
                .any(|z| z.action == UiAction::OpenPanel(Panel::MoreOptions)),
            "transfer back to more-options missing"
        );
    }
    #[test]
    fn wrapped_text_blank_paragraph_keeps_pitch() {
        // "aa\n\nbb": the blank middle paragraph must still consume one
        // line pitch (16.25px @13px) between the two text lines (cont586).
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [255, 255, 255, 255]);
        r.draw_text_wrapped(&mut fb, 10, 10, 13.0, [0, 0, 0], "aa\n\nbb", 600);
        let ink_rows: Vec<i32> = (0..fb.h as i32)
            .filter(|&y| (0..60u32).any(|x| fb.pixels[((y as u32 * fb.w + x) * 4) as usize] < 200))
            .collect();
        assert!(!ink_rows.is_empty());
        let top = ink_rows[0];
        let bot = *ink_rows.last().unwrap();
        // two text lines + one blank pitch between them: ink span must exceed
        // single-pitch span (~16.25px + glyph height ~13 missing one pitch);
        // without the fix the gap would be one pitch instead of two.
        assert!(
            bot - top >= 29,
            "blank paragraph must add a pitch: ink span {}..{}",
            top,
            bot
        );
    }
    #[test]
    fn text_metrics_match_device_arial_advances() {
        // cont641 #2/#5 regression gate: SWF fonts have no advance table;
        // Flash lays out dynamic text with device Arial metrics. The FFDec
        // TTF's synthesized ink+100 advances (space 100, '1' 370) must never
        // return: pack.py patches hmtx to system advances at build time.
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let sp = r.text_width(16.0, " ");
        assert!(
            (sp - 4.45).abs() < 0.15,
            "space advance @16px must be ~4.45 (device Arial), got {sp}"
        );
        let p1 = r.text_width(23.0, "Page 1");
        assert!(
            (p1 - 72.9).abs() < 1.2,
            "Page 1 width @23 must be ~72.9, got {p1}"
        );
        let one = r.text_width(25.0, "1");
        assert!(
            (one - 13.9).abs() < 0.4,
            "'1' advance @25 must be ~13.9, got {one}"
        );
    }
    #[test]
    fn options_all_six_keycap_glyphs_present_idle() {
        // cont641 #1 gate: digits 2-6 exist only as AS clones in SWF; idle
        // frame must draw face+glyph for every cell (bg bakes only Q).
        let pack = AssetPack::load();
        let mut r = Renderer::new(&pack);
        r.mouse = (-100.0, -100.0);
        r.mouse_down = false;
        let sim = hs_core::Sim::new(hs_core::Save::default());
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Options, 0, &mut fb);
        let cells = [
            (33.85f32, 129.35f32),
            (97.85, 129.35),
            (161.85, 129.35),
            (33.85, 177.35),
            (97.85, 177.35),
            (161.85, 177.35),
        ];
        // Window gx+14..gx+52 (cont651): correct SWF shear (rotateSkew1 = x-by-y)
        // slopes glyph stems left going down; the old transposed shear kept ink
        // in gx+36..62. Slope assert locks the orientation.
        let mut crops: Vec<Vec<u8>> = Vec::new();
        for (ci, &(gx, gy)) in cells.iter().enumerate() {
            let mut dark = 0u32;
            let stem = |y0: i32, y1: i32| -> f32 {
                let (mut sx, mut n) = (0f32, 0u32);
                for yy in y0..y1 {
                    for xx in (gx as i32 + 14)..(gx as i32 + 52) {
                        let i = ((yy as u32 * fb.w + xx as u32) * 4) as usize;
                        if fb.pixels[i] < 100 && fb.pixels[i + 1] < 100 && fb.pixels[i + 2] < 100 {
                            sx += xx as f32;
                            n += 1;
                        }
                    }
                }
                if n == 0 {
                    0.0
                } else {
                    sx / n as f32
                }
            };
            let top_c = stem(gy as i32 + 10, gy as i32 + 16);
            let bot_c = stem(gy as i32 + 24, gy as i32 + 30);
            let _ = (top_c, bot_c); // slope checked via bbox below (ring glyphs have static centroids)
            for yy in (gy as i32 + 8)..(gy as i32 + 32) {
                for xx in (gx as i32 + 14)..(gx as i32 + 52) {
                    let i = ((yy as u32 * fb.w + xx as u32) * 4) as usize;
                    if fb.pixels[i] < 100 && fb.pixels[i + 1] < 100 && fb.pixels[i + 2] < 100 {
                        dark += 1;
                    }
                }
            }
            assert!(
                dark > 100,
                "keycap glyph ink missing in cell at ({gx},{gy}): {dark}px"
            );
            // Shear-orientation gate (cont651): correct SWF shear slopes the
            // E stem left going down by ~0.687*dy. Transposed shear slopes it
            // right/up instead. Measured on cell 3 (E) glyph core only.
            if ci == 2 {
                assert!(
                    bot_c <= top_c - 1.5,
                    "E stem must slope left going down (rotateSkew1): top {top_c} bot {bot_c}"
                );
            }
            let mut crop = Vec::new();
            for yy in (gy as i32 + 8)..(gy as i32 + 32) {
                for xx in (gx as i32 + 14)..(gx as i32 + 52) {
                    let i = ((yy as u32 * fb.w + xx as u32) * 4) as usize;
                    crop.extend_from_slice(&fb.pixels[i..i + 3]);
                }
            }
            crops.push(crop);
        }
        for i in 0..6 {
            for j in i + 1..6 {
                assert_ne!(
                    crops[i], crops[j],
                    "glyph crops {i} and {j} must differ (distinct letters)"
                );
            }
        }
    }
    #[test]
    fn hub_stats_replaces_skills_art() {
        // cont641 #3 gate: stats mode must erase baked skills panel slab.
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut save = hs_core::Save::default();
        save.lastver = 122.0; // skip migration (it forces skillpage=true below 122)
        save.skillpage = false;
        let sim = hs_core::Sim::new(save);
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Menu, 0, &mut fb);
        let mut slab = 0u32;
        for y in 190..260u32 {
            for x in 30..200u32 {
                let i = ((y * fb.w + x) * 4) as usize;
                if fb.pixels[i] == 153 && fb.pixels[i + 1] == 153 && fb.pixels[i + 2] == 153 {
                    slab += 1;
                }
            }
        }
        assert_eq!(
            slab, 0,
            "baked 153-gray skills slab must be erased in stats mode"
        );
        let px = |x: u32, y: u32| -> [u8; 3] {
            let i = ((y * fb.w + x) * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };
        let i = ((100u32 * fb.w + 150) * 4) as usize;
        assert_eq!(
            &fb.pixels[i..i + 3],
            &[232, 232, 232],
            "stats panel interior"
        );
        {
            let c = px(50, 29);
            assert!(
                c[0] > 180 && c[1] < 80 && c[2] > 80,
                "stats pill interior must be pink-ish, got {c:?}"
            );
        }
        // cont680/cont683/cont684 gates: 1px panel border, analytic coverage,
        // SWF paint order (fill path, stroke band over) at fractional path
        // (26,13.1): top y12=153 y13=94; left x25=128 x26=116. (cont683 painted
        // fill over stroke: y13=154/x26=180 - too light, borders looked thin.)
        assert_eq!(px(100, 12), [153, 153, 153], "panel top stroke AA row");
        assert_eq!(
            px(100, 13),
            [94, 94, 94],
            "panel top stroke/fill transition row"
        );
        assert_eq!(px(25, 100), [128, 128, 128], "panel left stroke AA column");
        assert_eq!(
            px(26, 100),
            [116, 116, 116],
            "panel left stroke/fill transition column"
        );
        // cont682 gate: baked slab AA left-border column x25 below the stats
        // panel bottom stroke (y183) must be erased too - it hung as a gray
        // bleed line (FFDec frame2 x25 is white there).
        for y in 184..271u32 {
            assert_eq!(px(25, y), [255, 255, 255], "x25 bleed survivor at y{y}");
        } // cont683: stroke outer ends y183.6
        for x in 25..215u32 {
            assert_eq!(
                px(x, 270),
                [255, 255, 255],
                "stats mode bottom row y270 must be pure white (no baked skills border)"
            );
        }
        assert_ne!(
            px(40, 13 + 26),
            [204, 0, 102],
            "gap row between pills must not be pink (rel y26)"
        );
        assert_eq!(px(40, 13 + 16), [204, 0, 102], "pill 1 interior (rel y16)");
        // pill top stroke: rel y7 (path top 7.05) is black at pill x-center
        {
            let c = px(45, 13 + 7);
            assert!(
                c[0] < 150 && c[1] < 60,
                "pill top edge must be stroke-darkened AA boundary, got {c:?}"
            );
        }
        // Skills side: slab is now drawn procedurally via StrokeFillRect(26,40,187,230,1.0).
        // Verify clean analytic border columns/rows with no baked frame dependency.
        {
            let mut save2 = hs_core::Save::default();
            save2.lastver = 122.0;
            save2.skillpage = true;
            let sim2 = hs_core::Sim::new(save2);
            let mut fb2 = Framebuffer::new();
            r.render(&sim2, &pack, Panel::Menu, 0, &mut fb2);
            let px2 = |x: u32, y: u32| -> [u8; 3] {
                let i = ((y * fb2.w + x) * 4) as usize;
                [fb2.pixels[i], fb2.pixels[i + 1], fb2.pixels[i + 2]]
            };
            assert_eq!(
                px2(25, 100),
                [128, 128, 128],
                "skills slab left AA column (analytic stroke_fill_rect)"
            );
            assert_eq!(
                px2(26, 100),
                [77, 77, 77],
                "skills slab left stroke/fill transition"
            );
            assert_eq!(
                px2(212, 100),
                [77, 77, 77],
                "skills slab right stroke/fill transition"
            );
            assert_eq!(
                px2(100, 269),
                [77, 77, 77],
                "skills slab bottom stroke/fill transition"
            );
            assert_eq!(px2(100, 150), [153, 153, 153], "skills slab interior gray");
        }
    }
    #[test]
    fn pattern_audit_cont685_gates() {
        // cont685: hard-rect sites vs SWF analytic shapes - scoredisp 2px stroke,
        // toggle erase bbox, nag 4px stroke, badge card true width.
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let px3 = |fb: &Framebuffer, x: u32, y: u32| -> [u8; 3] {
            let i = ((y * fb.w + x) * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };
        // scoredisp (dynascoretype): path (357.4,267) 42x31 sw2 -> corner AA soft, interior pink
        {
            let mut save = hs_core::Save::default();
            save.lastver = 122.0;
            save.skillpage = false;
            save.dynascoretype = true;
            save.level = 50.0;
            let sim = hs_core::Sim::new(save);
            let mut fb = Framebuffer::new();
            r.render(&sim, &pack, Panel::Menu, 0, &mut fb);
            let c = px3(&fb, 370, 280);
            assert!(
                c[0] > 200 && c[1] > 100 && c[1] < 200,
                "scoredisp interior light-red, got {c:?}"
            );
            let corner = px3(&fb, 356, 266);
            assert!(
                corner[0] > 60,
                "scoredisp corner must be AA-soft (not hard black), got {corner:?}"
            ); // measured 102: ~60% stroke cov at corner px
            let edge = px3(&fb, 357, 280);
            assert!(
                edge[0] < 200,
                "scoredisp left stroke must be darkened, got {edge:?}"
            );
        }
        // Vector toggle buttons (path x=582.8, sw=2.1 -> outer stroke starts x=581.75):
        // col 580 is pure white; col 581 is the clean analytic AA edge (no baked fringe).
        {
            let sim = hs_core::Sim::new(hs_core::Save::default());
            let mut fb = Framebuffer::new();
            r.render(&sim, &pack, Panel::Options, 0, &mut fb);
            assert_eq!(px3(&fb, 580, 70), [255, 255, 255], "toggle left clear");
            assert_eq!(px3(&fb, 580, 150), [255, 255, 255], "toggle2 left clear");
            assert_eq!(px3(&fb, 581, 70), [191, 191, 191], "toggle left AA stroke");
            assert_eq!(
                px3(&fb, 581, 150),
                [191, 191, 191],
                "toggle2 left AA stroke"
            );
        }
        // nag page4 buttons: 4px stroke analytic - corner soft, interior red/green
        {
            let mut sim = hs_core::Sim::new(hs_core::Save::default());
            sim.nag_page = 4;
            let mut fb = Framebuffer::new();
            r.render(&sim, &pack, Panel::AscendNag, 0, &mut fb);
            // interior points clear of the wrapped labels (drawn at y168)
            assert_eq!(px3(&fb, 60, 160), [255, 0, 0], "nag NO interior red");
            assert_eq!(px3(&fb, 480, 192), [0, 255, 0], "nag YES interior green");
            assert_eq!(
                px3(&fb, 300, 165),
                [255, 0, 0],
                "nag NO interior red (right)"
            );
            // outer edge AA (115 top / 217 left), solid core inside: analytic 4px stroke
            assert_eq!(px3(&fb, 100, 155), [115, 115, 115], "nag top edge AA row");
            assert_eq!(px3(&fb, 5, 175), [217, 217, 217], "nag left edge AA column");
            assert_eq!(px3(&fb, 100, 157), [0, 0, 0], "nag stroke core");
        }
    }
    #[test]
    fn edit_field_baseline_matches_flash_projector() {
        // Flash projector capture with totalgp=5000 (gp5000.png): "5,000" ink
        // spans y47..66 (digits 47..63, comma descender to 66) for fh23.
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut save = hs_core::Save::default();
        save.lastver = 122.0;
        save.totalgp = 5000.0;
        save.yourbow = 1.0;
        let sim = hs_core::Sim::new(save);
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Shop, 0, &mut fb);
        let (mut top, mut bot) = (i32::MAX, i32::MIN);
        for y in 40..80i32 {
            for x in 100..182i32 {
                let i = ((y as u32 * fb.w + x as u32) * 4) as usize;
                if fb.pixels[i] < 128 && fb.pixels[i + 1] < 128 && fb.pixels[i + 2] < 128 {
                    top = top.min(y);
                    bot = bot.max(y);
                }
            }
        }
        assert!(
            (46..=48).contains(&top),
            "GP digit ink top {top} must match Flash projector 47"
        );
        assert!(
            (64..=66).contains(&bot),
            "GP comma/descender bottom {bot} must match Flash projector 66"
        );
    }
    #[test]
    fn shop_buyable_row_shows_disc_owned_row_does_not() {
        // cont680 gate: btn1460 disc (shape1193) drawn on buyable rows only
        // (1467 frame1); owned (frame2) / locked / older (frame3) rows have none.
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut save = hs_core::Save::default();
        save.lastver = 122.0;
        save.totalscore = 300000.0;
        save.yourbow = 1.0; // bow2 buyable (req 1), bow3 req 280k buyable in row2
        let sim = hs_core::Sim::new(save);
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Shop, 0, &mut fb);
        let disc_ink = |fb: &Framebuffer, row: i32| -> u32 {
            let y0 = (38.0 * row as f32 - 3.35) as i32;
            let mut n = 0u32;
            for y in y0..y0 + 28 {
                for x in 592..622 {
                    let i = ((y as u32 * fb.w + x as u32) * 4) as usize;
                    if fb.pixels[i] < 60 && fb.pixels[i + 1] < 60 && fb.pixels[i + 2] < 60 {
                        n += 1;
                    }
                }
            }
            n
        };
        assert!(disc_ink(&fb, 2) > 400, "buyable row2 disc ink missing");
        assert_eq!(disc_ink(&fb, 1), 0, "owned row1 must have no disc");
    }
    #[test]
    fn hub_unlocked_row_shows_battle_disc() {
        // cont641 #6 gate: btn1194 disc art present on unlocked rows only.
        let pack = AssetPack::load();
        assert!(
            pack.rect("battlebtn", 0).is_some(),
            "battlebtn must be packed"
        );
        let r = Renderer::new(&pack);
        let mut save = hs_core::Save::default();
        save.totalgp = 100000.0;
        let sim = hs_core::Sim::new(save);
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Menu, 0, &mut fb);
        let mut dark = 0u32;
        for y in 5..30u32 {
            for x in 415..440u32 {
                let i = ((y * fb.w + x) * 4) as usize;
                if fb.pixels[i] < 60 && fb.pixels[i + 1] < 60 && fb.pixels[i + 2] < 60 {
                    dark += 1;
                }
            }
        }
        assert!(
            dark > 400,
            "battle disc ink missing on unlocked row: {dark}px"
        );
    }
    #[test]
    fn exp_text_stays_inside_bar() {
        // cont654 gate: exp_txt (1434) lives inside expbar scale .8713; its
        // abs right edge is ~247.5, well inside the 261px bar ending x267.
        // Pre-fix box (24,w254) right-aligned ink to x278, overflowing the bar.
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut save = hs_core::Save::default();
        save.lastver = 122.0;
        save.exptotal = 123456.0;
        save.exptnl = 200000.0;
        save.level = 42.0;
        let mut sim = hs_core::Sim::new(save);
        sim.start_mission("1");
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Menu, 0, &mut fb);
        // Exp text right edge abs ~247.5; band 248..266 (inside bar, before its
        // right border at 267) must contain no text ink.
        let mut stray = 0u32;
        for y in 6..20u32 {
            for x in 248..266u32 {
                // text rows only (bar border at y22 excluded)
                let i = ((y * fb.w + x) * 4) as usize;
                if fb.pixels[i] < 100 && fb.pixels[i + 1] < 100 && fb.pixels[i + 2] < 100 {
                    stray += 1;
                }
            }
        }
        assert_eq!(stray, 0, "exp text ink overflowed past x248 inside the bar");
    }
    #[test]
    fn skill_popup_icon_tile_aligned() {
        // cont666 gate: popup icon (32x32 SWF shape at local (0,0)) must land
        // exactly at popup origin - white border bbox at rel (2..31, 2..31)
        // (tile margin), with NO navy margin row above/left of it (the old
        // (0,0,40x40) crop shifted it +4,+4 leaving a navy frame showing).
        let pack = AssetPack::load();
        let mut r = Renderer::new(&pack);
        r.mouse = (48.0, 68.0); // skill cell 1 abs (32,52)-(64,84)
        let sim = hs_core::Sim::new(hs_core::Save::default());
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Skills, 0, &mut fb);
        let (ox, oy) = (48i32, 68i32);
        // white border pixels of the tile (near-white, above popup navy)
        let (mut x0, mut x1, mut y0, mut y1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
        for yy in oy..oy + 40 {
            for xx in ox..ox + 40 {
                let i = ((yy as u32 * fb.w + xx as u32) * 4) as usize;
                if fb.pixels[i] > 220 && fb.pixels[i + 1] > 220 && fb.pixels[i + 2] > 220 {
                    x0 = x0.min(xx);
                    x1 = x1.max(xx);
                    y0 = y0.min(yy);
                    y1 = y1.max(yy);
                }
            }
        }
        assert!(
            x1 >= x0 && y1 >= y0,
            "icon white border not found at popup origin"
        );
        assert!(
            (x0 - ox) <= 5 && (y0 - oy) <= 5,
            "tile must start within 5px of popup origin (no +4 navy shift): rel ({},{})",
            x0 - ox,
            y0 - oy
        );
        assert!(
            x1 - x0 >= 24 && y1 - y0 >= 24,
            "tile border extent ~28px expected, got {}x{}",
            x1 - x0,
            y1 - y0
        );
    }
    #[test]
    fn skill_popup_background_records_vector_fill() {
        // Skill hover popup background is a direct integer alpha blend over
        // the framebuffer (bit-exact CPU path). It must ALSO record a vector
        // FillRect so the web/Canvas2D replay draws the navy backdrop instead
        // of leaving popup text/icon floating with no background.
        use crate::vector::DrawCmd;
        let pack = AssetPack::load();
        let mut r = Renderer::new(&pack);
        r.mouse = (48.0, 68.0); // skill cell 1 abs (32,52)-(64,84)
        let sim = hs_core::Sim::new(hs_core::Save::default());
        let mut fb = Framebuffer::new();
        fb.start_recording();
        r.render(&sim, &pack, Panel::Skills, 0, &mut fb);
        let cmds = fb.take_commands().expect("recording active");
        let bg = cmds.iter().find(|c| {
            matches!(
                c,
                DrawCmd::FillRect {
                    color: [0, 0, 102, 192],
                    ..
                }
            )
        });
        let bg = bg.expect("popup navy alpha FillRect must be recorded");
        match bg {
            DrawCmd::FillRect { x, y, w, h, color } => {
                // mouse (48,68), popup bg at (ox-4, oy-4) = (44,64), 182x120.
                assert_eq!((*x, *y, *w, *h), (44, 64, 182, 120));
                assert_eq!(*color, [0, 0, 102, 192]);
            }
            _ => unreachable!(),
        }
        // The backdrop must precede the popup icon + text in paint order.
        let bg_idx = cmds
            .iter()
            .position(|c| {
                matches!(
                    c,
                    DrawCmd::FillRect {
                        color: [0, 0, 102, 192],
                        ..
                    }
                )
            })
            .unwrap();
        let after = &cmds[bg_idx + 1..];
        assert!(
            after.iter().any(|c| matches!(
                c,
                DrawCmd::StaticImage { .. } | DrawCmd::Image { .. } | DrawCmd::GlyphRun { .. }
            )),
            "popup icon/text commands must follow the background fill"
        );
    }

    #[test]
    fn skills_panel_records_border_ring_raster_regions() {
        // Skills and Stats panels are now fully procedural vector draws:
        // NO baked Background, NO DirectWriteRect border-ring hack, and NO
        // white-out FillRect over the skills slab in Stats mode.
        use crate::vector::DrawCmd;
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let sim = hs_core::Sim::new(hs_core::Save::default());
        let mut fb = Framebuffer::new();
        fb.start_recording();
        r.render(&sim, &pack, Panel::Skills, 0, &mut fb);
        let cmds = fb.take_commands().expect("recording active");
        assert!(
            !cmds.iter().any(|c| matches!(c, DrawCmd::Background { .. })),
            "Panel::Skills must not blit a baked Background"
        );
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, DrawCmd::DirectWriteRect { .. })),
            "Panel::Skills must not emit DirectWriteRect border-ring patches"
        );
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                DrawCmd::StrokeFillRect {
                    x,
                    y,
                    w,
                    h,
                    ..
                } if (*x - 26.0).abs() < 0.01
                    && (*y - 40.0).abs() < 0.01
                    && (*w - 187.0).abs() < 0.01
                    && (*h - 230.0).abs() < 0.01
            )),
            "Panel::Skills must emit vector StrokeFillRect for the skills slab"
        );
        let icon_count = cmds
            .iter()
            .filter(|c| {
                matches!(
                    c,
                    DrawCmd::StaticImage { dw, dh, .. }
                        if (*dw - 32.0).abs() < 0.01 && (31.0..=32.0).contains(dh)
                )
            })
            .count();
        assert!(
            icon_count >= 5,
            "expected 5 tab-1 skill icons, got {icon_count}"
        );

        // Stats mode: no baked Background and no white-out FillRect(25, 13, 190, 258).
        let mut save_stats = hs_core::Save::default();
        save_stats.lastver = 122.0;
        save_stats.skillpage = false;
        let sim_stats = hs_core::Sim::new(save_stats);
        let mut fb_stats = Framebuffer::new();
        fb_stats.start_recording();
        r.render(&sim_stats, &pack, Panel::Menu, 0, &mut fb_stats);
        let cmds_stats = fb_stats.take_commands().expect("recording active");
        assert!(
            !cmds_stats
                .iter()
                .any(|c| matches!(c, DrawCmd::Background { .. })),
            "Stats mode must not blit a baked Background"
        );
        assert!(
            !cmds_stats.iter().any(|c| matches!(
                c,
                DrawCmd::FillRect {
                    x: 25,
                    y: 13,
                    w: 190,
                    h: 258,
                    ..
                }
            )),
            "Stats mode must not emit the old white-out FillRect over skills"
        );
    }

    #[test]
    fn badge_cards_have_no_white_bleed_and_locked_card_is_full_gray() {
        use crate::vector::DrawCmd;
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let px_rgb = |fb: &Framebuffer, x: u32, y: u32| -> [u8; 3] {
            let i = ((y * fb.w + x) * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };

        // Reproduce the user's save: level 137 with no badges yet. Entering Badges
        // runs badgemenutest() which unlocks #2..#5 (unseen) and leaves #1 locked.
        let save = hs_core::Save {
            level: 137.0,
            lastver: 122.0,
            ..hs_core::Save::default()
        };
        let mut sim = hs_core::Sim::new(save);
        sim.view_badges();
        sim.badge_seen_snap = sim.badge_seen_snapshot();

        let mut fb = Framebuffer::new();
        fb.start_recording();
        r.render(&sim, &pack, Panel::Badges, 0, &mut fb);
        let cmds = fb.take_commands().expect("recording active");

        // Locked card #1 at (20, 80): full gray [168, 168, 168] card with NO shield icon.
        assert_eq!(px_rgb(&fb, 200, 100), [168, 168, 168]);
        assert_eq!(px_rgb(&fb, 250, 120), [168, 168, 168]);
        let mut found_num1 = false;
        for y in 82..112 {
            for x in 22..56 {
                if px_rgb(&fb, x, y) == [204, 204, 204] {
                    found_num1 = true;
                }
            }
        }
        assert!(found_num1, "locked card #1 must draw '#1' in [204,204,204]");

        // Earned unseen card #2 at (20, 145): red [217, 64, 79] with transparent shield corners.
        assert_eq!(px_rgb(&fb, 19, 142), [217, 64, 79]);
        assert_eq!(px_rgb(&fb, 50, 142), [217, 64, 79]);
        let has_gold = (143..173).any(|y| {
            (20..50).any(|x| {
                let c = px_rgb(&fb, x, y);
                c[0] > 200 && c[1] > 160 && c[2] < 80
            })
        });
        assert!(has_gold, "earned card #2 must draw golden shield pixels");
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                DrawCmd::StaticImage {
                    w: 32,
                    h: 32,
                    x,
                    y,
                    dw: 32.0,
                    dh: 32.0,
                    ..
                } if (*x - 19.0).abs() < 0.01 && (*y - 142.0).abs() < 0.01
            )),
            "earned card #2 must emit StaticImage shield at (19.0, 142.0, 32x32)"
        );

        // Seen card #2 after re-entering Badges: navy [64, 64, 140] with zero white bleed.
        sim.view_badges();
        sim.badge_seen_snap = sim.badge_seen_snapshot();
        let mut fb_seen = Framebuffer::new();
        r.render(&sim, &pack, Panel::Badges, 0, &mut fb_seen);
        assert_eq!(px_rgb(&fb_seen, 19, 142), [64, 64, 140]);
        assert_eq!(px_rgb(&fb_seen, 50, 142), [64, 64, 140]);

        // A secret "x1" key in the badge map must not parse-fail highbadge to 0.
        sim.save.set_badge("x1");
        let mut fb_x = Framebuffer::new();
        r.render(&sim, &pack, Panel::Badges, 0, &mut fb_x);
        assert_eq!(px_rgb(&fb_x, 19, 142), [64, 64, 140]);

        // Secret badges: x1 locked gray, x2 earned unseen red -> seen navy.
        let mut ssave = hs_core::Save {
            lastver: 122.0,
            hasxbadge: true,
            ..hs_core::Save::default()
        };
        ssave.badgx[1] = true;
        let mut ssim = hs_core::Sim::new(ssave);
        ssim.badge_seen_snap = ssim.badge_seen_snapshot();
        let mut fb_sec = Framebuffer::new();
        r.render(&ssim, &pack, Panel::SecretBadges, 0, &mut fb_sec);
        assert_eq!(px_rgb(&fb_sec, 200, 100), [168, 168, 168]);
        assert_eq!(px_rgb(&fb_sec, 19, 142), [217, 64, 79]);
        assert_eq!(px_rgb(&fb_sec, 50, 142), [217, 64, 79]);
        ssim.save.badge_seen.insert("x2".to_string(), true);
        ssim.badge_seen_snap = ssim.badge_seen_snapshot();
        let mut fb_sec_seen = Framebuffer::new();
        r.render(&ssim, &pack, Panel::SecretBadges, 0, &mut fb_sec_seen);
        assert_eq!(px_rgb(&fb_sec_seen, 19, 142), [64, 64, 140]);
        assert_eq!(px_rgb(&fb_sec_seen, 50, 142), [64, 64, 140]);
    }

    #[test]
    fn skill_icons_all_tabs_clean_without_popup_overlap() {
        let pack = AssetPack::load();
        let mut r = Renderer::new(&pack);
        r.mouse = (-100.0, -100.0);
        let px_rgb = |fb: &Framebuffer, x: u32, y: u32| -> [u8; 3] {
            let i = ((y * fb.w + x) * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };

        let render_tab = |tab: usize| -> Framebuffer {
            let save = hs_core::Save {
                lastver: 122.0,
                level: 137.0,
                skillpage: true,
                skilltab: tab,
                rank1sp: 42.0,
                rank2sp: 45.0,
                rank3sp: 120.0,
                rank4sp: 150.0,
                rank5sp: 90.0,
                ..hs_core::Save::default()
            };
            let sim = hs_core::Sim::new(save);
            let mut fb = Framebuffer::new();
            r.render(&sim, &pack, Panel::Skills, 0, &mut fb);
            fb
        };

        // Tab 2 (pink): transparent corner of skill #10 at (96, 116) must be pure pink.
        let fb2 = render_tab(2);
        assert_eq!(px_rgb(&fb2, 96, 116), [255, 204, 204]);

        // Tab 3 (teal): transparent corners of skill #13 (96, 116) and #15 (160, 116).
        let fb3 = render_tab(3);
        assert_eq!(px_rgb(&fb3, 96, 116), [153, 204, 204]);
        assert_eq!(px_rgb(&fb3, 160, 116), [153, 204, 204]);

        // Tab 4 (yellow): gap between cells (128, 132) must be yellow, and no navy popup
        // pixels may appear inside skill #18 (96, 116) or #17 (160, 116).
        let fb4 = render_tab(4);
        assert_eq!(px_rgb(&fb4, 128, 132), [255, 255, 102]);
        for (bx, by) in [(96u32, 116u32), (160, 116)] {
            let has_navy = (by..by + 32).any(|y| {
                (bx..bx + 32).any(|x| {
                    let c = px_rgb(&fb4, x, y);
                    c == [0, 0, 102] || c == [64, 64, 102]
                })
            });
            assert!(
                !has_navy,
                "Tab 4 skill cell ({bx},{by}) must not contain baked popup navy pixels"
            );
        }

        // Tab 5 (white): transparent corner of skill #22 at (96, 116) must be white,
        // and pixel-art skill #25 at (32, 116) must show pink bg + gray triangle.
        let fb5 = render_tab(5);
        assert_eq!(px_rgb(&fb5, 96, 116), [255, 255, 255]);
        let has_pink = (116..148).any(|y| (32..64).any(|x| px_rgb(&fb5, x, y) == [255, 3, 74]));
        let has_gray = (116..148).any(|y| (32..64).any(|x| px_rgb(&fb5, x, y) == [102, 102, 102]));
        assert!(
            has_pink,
            "skill #25 must render pink rounded rect [255,3,74]"
        );
        assert!(
            has_gray,
            "skill #25 must render gray triangle [102,102,102]"
        );

        // Hovering skill #25 on Tab 5 renders its pixel-art icon cleanly over the popup backdrop.
        r.mouse = (48.0, 132.0);
        let save5 = hs_core::Save {
            lastver: 122.0,
            level: 137.0,
            skillpage: true,
            skilltab: 5,
            rank1sp: 42.0,
            rank2sp: 45.0,
            rank3sp: 120.0,
            rank4sp: 150.0,
            rank5sp: 90.0,
            ..hs_core::Save::default()
        };
        let sim5 = hs_core::Sim::new(save5);
        let mut fb5_pop = Framebuffer::new();
        r.render(&sim5, &pack, Panel::Skills, 0, &mut fb5_pop);
        let pop_pink = (132..164).any(|y| (48..80).any(|x| px_rgb(&fb5_pop, x, y) == [255, 3, 74]));
        let pop_gray =
            (132..164).any(|y| (48..80).any(|x| px_rgb(&fb5_pop, x, y) == [102, 102, 102]));
        assert!(
            pop_pink && pop_gray,
            "skill #25 popup must render pixel-art icon"
        );
    }

    #[test]
    fn uncompressed_icons_have_transparent_corners_and_hud_routing() {
        use crate::vector::DrawCmd;
        let pack = AssetPack::load();
        let mut r = Renderer::new(&pack);
        r.mouse = (-100.0, -100.0);
        let px_rgb = |fb: &Framebuffer, x: u32, y: u32| -> [u8; 3] {
            let i = ((y * fb.w + x) * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };

        // Tab 4 (yellow [255, 255, 102]): every skill #16..#20 now has transparent 6-px corners!
        let save4 = hs_core::Save {
            lastver: 122.0,
            level: 137.0,
            skillpage: true,
            skilltab: 4,
            rank4sp: 150.0,
            ..hs_core::Save::default()
        };
        let sim4 = hs_core::Sim::new(save4);
        let mut fb4 = Framebuffer::new();
        r.render(&sim4, &pack, Panel::Skills, 0, &mut fb4);
        // Check top-left corner of all 5 cells on Tab 4 (x, y from render_skillstat layout).
        for (cx, cy) in [(32u32, 52u32), (96, 52), (160, 52), (96, 116), (160, 116)] {
            assert_eq!(
                px_rgb(&fb4, cx, cy),
                [255, 255, 102],
                "Tab 4 icon at ({cx},{cy}) must have transparent corner over yellow panel"
            );
        }

        // Tab 5 skill #21 ("Advanced Booster") must align at (32, 52) like other tabs' top-left icon.
        let save5 = hs_core::Save {
            lastver: 122.0,
            level: 137.0,
            skillpage: true,
            skilltab: 5,
            rank5sp: 90.0,
            ..hs_core::Save::default()
        };
        let sim5 = hs_core::Sim::new(save5);
        let mut fb5 = Framebuffer::new();
        r.render(&sim5, &pack, Panel::Skills, 0, &mut fb5);
        assert_eq!(px_rgb(&fb5, 32, 52), [255, 255, 255]);
        assert_eq!(px_rgb(&fb5, 35, 52), [0, 0, 0]);
        assert_eq!(px_rgb(&fb5, 32, 55), [0, 0, 0]);

        // Tab 1 skill #2 ("Critical Force") in New quality has a clean white background (no [85,102,136] slate).
        let save1 = hs_core::Save {
            lastver: 122.0,
            level: 137.0,
            skillpage: true,
            skilltab: 1,
            rank1sp: 42.0,
            ..hs_core::Save::default()
        };
        let sim1 = hs_core::Sim::new(save1);
        let mut fb1 = Framebuffer::new();
        r.render(&sim1, &pack, Panel::Skills, 0, &mut fb1);
        let has_slate_bg =
            (52..84).any(|y| (160..192).any(|x| px_rgb(&fb1, x, y) == [85, 102, 136]));
        assert!(
            !has_slate_bg,
            "New-quality skill #2 (Critical Force) must not have blue-gray background"
        );
        assert_eq!(px_rgb(&fb1, 165, 57), [255, 255, 255]);

        // All 25 New-quality pixel-art skill icons draw cleanly with transparent (0,0) corner.
        for sk in 1..=25 {
            let mut fb = Framebuffer::new();
            fb.fill_rect(0, 0, 64, 64, [12, 234, 56, 255]);
            swf_vectors::draw_skill_icon(&mut fb, sk, 10.0, 10.0, false, true);
            assert_eq!(
                px_rgb(&fb, 10, 10),
                [12, 234, 56],
                "skill #{sk} corner (0,0) must be transparent"
            );
        }

        // arrowtype (0..=4) emits StaticImage commands with full opacity in both qualities.
        for use_new in [true, false] {
            let mut fb_at = Framebuffer::new();
            fb_at.start_recording();
            for atf in 0..=4 {
                swf_vectors::draw_arrowtype_icon(&mut fb_at, atf, 10.0 * atf as f32, 10.0, use_new);
            }
            let at_cmds = fb_at.take_commands().expect("recording active");
            assert_eq!(at_cmds.len(), 5);
            assert!(at_cmds.iter().all(|c| matches!(
                c,
                DrawCmd::StaticImage { alpha, .. } if (*alpha - 1.0).abs() < 0.001
            )));
        }

        // shottype (New quality): st=12, 13, 14 all emit StaticImage honoring alpha.
        let mut fb_st = Framebuffer::new();
        fb_st.start_recording();
        swf_vectors::draw_shottype_icon(&mut fb_st, 12, 10.0, 10.0, 0.5, true);
        swf_vectors::draw_shottype_icon(&mut fb_st, 13, 50.0, 10.0, 0.75, true);
        swf_vectors::draw_shottype_icon(&mut fb_st, 14, 90.0, 10.0, 0.5, true);
        let st_cmds = fb_st.take_commands().expect("recording active");
        assert!(st_cmds.iter().any(|c| matches!(
            c,
            DrawCmd::StaticImage { alpha, .. } if (*alpha - 0.5).abs() < 0.001
        )));
        assert!(st_cmds.iter().any(|c| matches!(
            c,
            DrawCmd::StaticImage { alpha, .. } if (*alpha - 0.75).abs() < 0.001
        )));
        assert!(st_cmds.iter().any(|c| matches!(
            c,
            DrawCmd::StaticImage {
                w: 32,
                h: 32,
                x,
                alpha,
                ..
            } if (*x - 90.0).abs() < 0.001 && (*alpha - 0.5).abs() < 0.001
        )));

        // Original quality keeps untouched SWF sprites:
        // - Tab 4 skill #16 (32, 52) retains SWF opaque white corner
        // - shottype st=14 (#25) emits original SWF vector FillPath
        let save4_orig = hs_core::Save {
            lastver: 122.0,
            level: 137.0,
            skillpage: true,
            skilltab: 4,
            rank4sp: 150.0,
            quality: hs_core::save::QUAL_ORIGINAL,
            ..hs_core::Save::default()
        };
        let sim4_orig = hs_core::Sim::new(save4_orig);
        let mut fb4_orig = Framebuffer::new();
        r.render(&sim4_orig, &pack, Panel::Skills, 0, &mut fb4_orig);
        assert_eq!(px_rgb(&fb4_orig, 32, 52), [255, 255, 255]);

        let mut fb_st_orig = Framebuffer::new();
        fb_st_orig.start_recording();
        swf_vectors::draw_shottype_icon(&mut fb_st_orig, 14, 90.0, 10.0, 0.5, false);
        let st_orig_cmds = fb_st_orig.take_commands().expect("recording active");
        assert!(st_orig_cmds.iter().any(|c| matches!(
            c,
            DrawCmd::FillPath {
                color: [255, 3, 74, 128],
                ..
            }
        )));
    }

    #[test]
    fn intro_options_and_combat_are_vectorized_without_baked_bg() {
        use crate::vector::DrawCmd;
        let pack = AssetPack::load();
        let mut r = Renderer::new(&pack);
        let mut sim = hs_core::Sim::new(hs_core::Save::default());

        // Intro: no baked Background, no intro1 sprite, emits FillPath (Century Gothic),
        // StrokePath (exact SWF splash arrow: black on p1, dark green on p2/p3), and FillStrokePoly.
        let mut fb_intro = Framebuffer::new();
        fb_intro.start_recording();
        r.render(&sim, &pack, Panel::Intro, 0, &mut fb_intro);
        let cmds_intro = fb_intro.take_commands().expect("recording active");
        assert!(
            !cmds_intro
                .iter()
                .any(|c| matches!(c, DrawCmd::Background { .. })),
            "Panel::Intro must not blit a baked Background"
        );
        assert!(
            !cmds_intro
                .iter()
                .any(|c| matches!(c, DrawCmd::Image { .. })),
            "Panel::Intro must be fully vectorized with no raster intro sprite"
        );
        assert!(cmds_intro
            .iter()
            .any(|c| matches!(c, DrawCmd::FillPath { .. })));
        assert!(cmds_intro.iter().any(|c| matches!(
            c,
            DrawCmd::StrokePath {
                color: [0, 0, 0, 255],
                ..
            }
        )));
        assert!(cmds_intro
            .iter()
            .any(|c| matches!(c, DrawCmd::FillStrokePoly { .. })));
        for pg in [2, 3] {
            sim.intro_page = pg;
            let mut fb_pg = Framebuffer::new();
            fb_pg.start_recording();
            r.render(&sim, &pack, Panel::Intro, 0, &mut fb_pg);
            let cmds_pg = fb_pg.take_commands().expect("recording active");
            assert!(
                cmds_pg.iter().any(|c| matches!(
                    c,
                    DrawCmd::StrokePath {
                        color: [0, 102, 0, 255],
                        ..
                    }
                )),
                "Panel::Intro page {pg} arrow must be dark green [0, 102, 0, 255]"
            );
        }
        sim.intro_page = 1;

        // Options (idle mouse away from keycaps): no baked Background, no raster keycap/shottype[0] blits.
        r.mouse = (300.0, 150.0);
        let mut fb_opt = Framebuffer::new();
        fb_opt.start_recording();
        r.render(&sim, &pack, Panel::Options, 0, &mut fb_opt);
        let cmds_opt = fb_opt.take_commands().expect("recording active");
        assert!(
            !cmds_opt
                .iter()
                .any(|c| matches!(c, DrawCmd::Background { .. })),
            "Panel::Options must not blit a baked Background"
        );
        assert!(
            !cmds_opt
                .iter()
                .any(|c| matches!(c, DrawCmd::Image { .. })),
            "Panel::Options (idle) must be fully vectorized with no keycap or empty shottype[0] blits"
        );
        assert!(cmds_opt
            .iter()
            .any(|c| matches!(c, DrawCmd::FillPath { .. })));
        assert!(cmds_opt
            .iter()
            .any(|c| matches!(c, DrawCmd::StrokeFillRect { .. })));
        assert!(cmds_opt
            .iter()
            .any(|c| matches!(c, DrawCmd::GlyphRun { .. })));

        // Combat: no baked Background, emits StrokeFillRect for the green ground bar
        // and FillPath for the 3 hand-drawn combat markers (no Image blits).
        let mut sim_c = hs_core::Sim::new(hs_core::Save::default());
        sim_c.start_mission("1");
        let mut fb_c = Framebuffer::new();
        fb_c.start_recording();
        r.render(&sim_c, &pack, Panel::Menu, 0, &mut fb_c);
        let cmds_c = fb_c.take_commands().expect("recording active");
        assert!(
            !cmds_c
                .iter()
                .any(|c| matches!(c, DrawCmd::Background { .. })),
            "Phase::Combat must not blit a baked Background"
        );
        assert!(cmds_c.iter().any(|c| matches!(
            c,
            DrawCmd::StrokeFillRect {
                y,
                w,
                h,
                fill: [0, 153, 0, 255],
                ..
            } if (*y - 260.5).abs() < 0.01 && (*w - 640.0).abs() < 0.01 && (*h - 39.5).abs() < 0.01
        )));
        let fill_paths = cmds_c
            .iter()
            .filter(|c| matches!(c, DrawCmd::FillPath { .. }))
            .count();
        assert!(
            fill_paths >= 3,
            "Phase::Combat must emit at least 3 FillPath markers, got {fill_paths}"
        );
        assert!(
            !cmds_c.iter().any(|c| matches!(
                c,
                DrawCmd::Image {
                    cxform: Some(_),
                    ..
                }
            )),
            "Phase::Combat markers must not emit cxform Image blits"
        );
    }
    #[test]
    fn combat_combo_burst_emits_vector_ellipse() {
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut sim = hs_core::Sim::new(hs_core::Save::default());
        sim.start_mission("1");
        sim.combo_display = "2x".into();
        sim.combo_shot_frame = sim.frame;

        // Check all 5 multiplier colors on elapsed = 0.
        let colors = [
            (2, [255, 255, 0]),
            (3, [255, 102, 0]),
            (4, [255, 0, 0]),
            (5, [0, 0, 255]),
            (6, [102, 0, 102]),
        ];
        for (cf, rgb) in colors {
            sim.combo_frame = cf;
            let mut fb = Framebuffer::new();
            fb.start_recording();
            r.render(&sim, &pack, Panel::Menu, 0, &mut fb);
            let cmds = fb.take_commands().expect("recording active");
            assert!(
                cmds.iter().any(|c| matches!(
                    c,
                    DrawCmd::FillStrokeEllipse {
                        cx,
                        cy,
                        rx,
                        ry,
                        sw,
                        fill,
                        ..
                    } if (*cx - 56.0).abs() < 0.01
                        && (*cy - 234.0).abs() < 0.01
                        && (*rx - 6.5).abs() < 0.01
                        && (*ry - 6.5).abs() < 0.01
                        && *sw == 0.0
                        && *fill == [rgb[0], rgb[1], rgb[2], 191]
                )),
                "combo_frame {cf} must emit vector burst ellipse with color {rgb:?}"
            );
            assert!(
                !cmds.iter().any(|c| matches!(
                    c,
                    DrawCmd::Image {
                        cxform: Some(_),
                        ..
                    }
                )),
                "combo_frame {cf} must not emit cxform burst Image"
            );
        }

        // Check expansion and alpha decay across elapsed = 0..8, and nothing at elapsed = 8.
        let expected: [(f32, u8); 8] = [
            (6.5 * 1.0, 191),
            (6.5 * 1.357132, 167),
            (6.5 * 1.7143097, 144),
            (6.5 * 2.0714417, 121),
            (6.5 * 2.4285736, 97),
            (6.5 * 2.7857056, 73),
            (6.5 * 3.142868, 50),
            (6.5 * 3.5, 26),
        ];
        sim.combo_frame = 4;
        for (elapsed, (er, ea)) in expected.iter().enumerate() {
            sim.frame = sim.combo_shot_frame + elapsed as u64;
            let mut fb = Framebuffer::new();
            fb.start_recording();
            r.render(&sim, &pack, Panel::Menu, 0, &mut fb);
            let cmds = fb.take_commands().expect("recording active");
            assert!(
                cmds.iter().any(|c| matches!(
                    c,
                    DrawCmd::FillStrokeEllipse {
                        cx,
                        cy,
                        rx,
                        ry,
                        sw,
                        fill,
                        ..
                    } if (*cx - 56.0).abs() < 0.01
                        && (*cy - 234.0).abs() < 0.01
                        && (*rx - er).abs() < 0.01
                        && (*ry - er).abs() < 0.01
                        && *sw == 0.0
                        && *fill == [255, 0, 0, *ea]
                )),
                "elapsed {elapsed} must emit burst ellipse r={er}, alpha={ea}"
            );
        }
        sim.frame = sim.combo_shot_frame + 8;
        let mut fb = Framebuffer::new();
        fb.start_recording();
        r.render(&sim, &pack, Panel::Menu, 0, &mut fb);
        let cmds = fb.take_commands().expect("recording active");
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, DrawCmd::FillStrokeEllipse { .. })),
            "elapsed 8 must not emit burst ellipse"
        );
    }
    #[test]
    fn cloud_slot_picker_renders_upload_and_download_modes() {
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let px3 = |fb: &Framebuffer, x: u32, y: u32| -> [u8; 3] {
            let i = ((y * fb.w + x) * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };
        let mut cloud = hs_core::CloudSlotBank::default();
        cloud.slots[0] = Some(hs_core::Save {
            level: 40.0,
            ..hs_core::Save::default()
        });
        cloud.slots[2] = Some(hs_core::Save {
            level: 99.0,
            ..hs_core::Save::default()
        });
        let local_save = hs_core::Save {
            level: 12.0,
            ..hs_core::Save::default()
        };

        // Upload target: all 3 cloud slots selectable, cyan card tint, Cancel present.
        let mut sim = Sim::new(local_save.clone());
        sim.open_cloud_upload_picker(local_save, 0, cloud.clone());
        let mut fb_up = Framebuffer::new();
        let zones_up = r.render(&sim, &pack, Panel::SlotPicker, 0, &mut fb_up);
        assert_eq!(
            px3(&fb_up, 200, 60),
            [220, 245, 245],
            "cloud slot card must use distinct cyan tint"
        );
        for s in 0..3u8 {
            assert!(
                zones_up.iter().any(|z| z.action == UiAction::PickSlot(s)),
                "upload target must allow picking cloud slot {s}"
            );
        }
        assert!(zones_up
            .iter()
            .any(|z| z.action == UiAction::CancelSlotPicker));

        // Download source: occupied slots (0, 2) selectable, empty slot (1) unselectable.
        assert!(sim.open_cloud_download_picker(cloud));
        let mut fb_dl = Framebuffer::new();
        let zones_dl = r.render(&sim, &pack, Panel::SlotPicker, 0, &mut fb_dl);
        assert_eq!(px3(&fb_dl, 200, 60), [220, 245, 245]);
        assert!(zones_dl.iter().any(|z| z.action == UiAction::PickSlot(0)));
        assert!(!zones_dl.iter().any(|z| z.action == UiAction::PickSlot(1)));
        assert!(zones_dl.iter().any(|z| z.action == UiAction::PickSlot(2)));
        assert!(zones_dl
            .iter()
            .any(|z| z.action == UiAction::CancelSlotPicker));
    }
    #[test]
    fn fresh_boot_first_frame_renders() {
        // Opening state: default save -> Intro panel first frame must render
        // art (non-uniform framebuffer) without panicking (cont638).
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let sim = hs_core::Sim::new(hs_core::Save::default());
        let mut fb = Framebuffer::new();
        let zones = r.render(&sim, &pack, Panel::Intro, 0, &mut fb);
        let uniq: std::collections::HashSet<[u8; 3]> = fb
            .pixels
            .chunks_exact(4)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        assert!(
            uniq.len() > 8,
            "intro frame must contain art, got {} colors",
            uniq.len()
        );
        assert!(!zones.is_empty(), "intro must expose nav zones");
    }
    #[test]
    fn hunter_frame12_only_on_mission90() {
        assert_eq!(hunter_frame_of("90", 5.0), 11);
        assert_eq!(hunter_frame_of("90", 200.0), 11);
        assert_eq!(
            hunter_frame_of("X1", 160.0),
            10,
            "X1 uses level thresholds (frame 11)"
        );
        assert_eq!(hunter_frame_of("1", 19.0), 0);
        assert_eq!(hunter_frame_of("1", 20.0), 1);
        assert_eq!(hunter_frame_of("1", 115.0), 10);
        assert_eq!(
            hunter_frame_of("1", 1000.0),
            10,
            "10 thresholds max -> frame 11 (idx 10)"
        );
    }
    #[test]
    fn all_game_chars_render_without_tofu() {
        // Regular subset (1191) cmap lacks G,z,V,W,J,9,:,;,~,",*,<,>,[,],{,},= (cont227);
        // draw path must fall back per-glyph to full Arial so none render as gid0 boxes.
        // Render every game char (data tables + punctuation) via draw_text and assert ink
        // OUTSIDE the .notdef box pattern: compare each char's ink against the gid0 box
        // shape drawn alone - fallback chars must differ from the box-only render.
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut chars: Vec<char> = Vec::new();
        let mut add = |s: &str| {
            for c in s.chars() {
                if !chars.contains(&c) {
                    chars.push(c);
                }
            }
        };
        for b in hs_core::BADGES {
            add(b.name);
            add(b.desc);
            add(b.earn);
        }
        for m in hs_core::MISSIONS {
            add(m.name);
        }
        for w in hs_core::WEAPONS {
            add(w.name);
        }
        add("0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.,:;!?'-+/()x%~\"&*<>[]{}= ");
        // reference: render a known-missing char in isolation would be box; instead assert
        // each char produces ink and (for subset-missing chars) ink differs from space+box.
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [255, 255, 255, 255]);
        let s: String = chars.iter().collect();
        r.draw_text(&mut fb, 0, 0, 20.0, [0, 0, 0], &s);
        let ink = |fb: &Framebuffer| -> i32 {
            let mut n = 0;
            for px in fb.pixels.chunks_exact(4) {
                if px[0] < 128 {
                    n += 1;
                }
            }
            n
        };
        assert!(ink(&fb) > 1000, "game chars produced ink: {}", ink(&fb));
        // specific previously-tofu chars must render via the full-Arial fallback:
        // their ink pattern must differ from the gid0 .notdef box pattern
        // (U+10FFFF stays gid0 in both fonts -> pure box reference).
        let mut fb_box = Framebuffer::new();
        fb_box.fill_rect(0, 0, fb_box.w as i32, fb_box.h as i32, [255, 255, 255, 255]);
        let box_s: String = std::iter::repeat_n('\u{10FFFF}', 4).collect();
        r.draw_text(&mut fb_box, 0, 0, 20.0, [0, 0, 0], &box_s);
        for c in ['G', 'z', '9', ':', 'W', 'J', ';', '~'] {
            let cs: String = std::iter::repeat_n(c, 4).collect();
            let mut a = Framebuffer::new();
            a.fill_rect(0, 0, a.w as i32, a.h as i32, [255, 255, 255, 255]);
            r.draw_text(&mut a, 0, 0, 20.0, [0, 0, 0], &cs);
            assert!(ink(&a) > 0, "char {} produced no ink", c);
            assert_ne!(
                a.pixels, fb_box.pixels,
                "char {} rendered as gid0 box (fallback failed)",
                c
            );
        }
    }
    #[test]
    fn bold_font_covers_all_game_chars() {
        // System Arial Bold (pack) must cover every char used in bold-drawn strings;
        // zero gid0 (.notdef) mappings among game chars + printable ASCII (space excepted).
        use ab_glyph::Font as _;
        let pack = AssetPack::load();
        let font = pack.font_bold_arc().unwrap_or_else(|| {
            ab_glyph::FontVec::try_from_vec(pack.font_bold.clone())
                .expect("bold parse")
                .into()
        });
        let mut chars: Vec<char> = Vec::new();
        let mut add = |s: &str| {
            for c in s.chars() {
                if !chars.contains(&c) {
                    chars.push(c);
                }
            }
        };
        for b in hs_core::BADGES {
            add(b.name);
            add(b.desc);
            add(b.earn);
        }
        for m in hs_core::MISSIONS {
            add(m.name);
        }
        for w in hs_core::WEAPONS {
            add(w.name);
        }
        add("0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.,:;!?'-+/()x%~\"&*<>[]{}=");
        for c in chars {
            assert!(
                font.glyph_id(c).0 != 0,
                "bold font missing glyph for {:?}",
                c
            );
        }
    }
    #[test]
    fn draw_text_newline_advances_line() {
        let r = Renderer::new(&AssetPack::load());
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [255, 255, 255, 255]);
        r.draw_text(&mut fb, 10, 10, 20.0, [0, 0, 0], "AB\nCD");
        let ink_rows = |fb: &Framebuffer, y0: i32, y1: i32| -> i32 {
            let mut n = 0;
            for y in y0..y1 {
                for x in 0..fb.w as i32 {
                    let i = ((y as u32 * fb.w + x as u32) * 4) as usize;
                    if fb.pixels[i] < 128 {
                        n += 1;
                    }
                }
            }
            n
        };
        assert!(ink_rows(&fb, 10, 35) > 0, "first line ink");
        assert!(
            ink_rows(&fb, 35, 70) > 0,
            "second line ink below (newline must advance baseline)"
        );
    }
    #[test]
    fn wrapped_text_line_pitch_is_float_cumulative() {
        // 8 short lines via wrapping at size 13: pitch must average 16.25px
        // (float-cumulative), not 16.0 (per-line integer rounding drift).
        let r = Renderer::new(&AssetPack::load());
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [255, 255, 255, 255]);
        let s = "aaaa bbbb cccc dddd eeee ffff gggg hhhh iiii jjjj kkkk llll mmmm nnnn oooo pppp";
        r.draw_text_wrapped(&mut fb, 10, 10, 13.0, [0, 0, 0], s, 60);
        // find ink line bands
        let mut bands: Vec<i32> = Vec::new();
        let mut in_band = false;
        for y in 0..fb.h as i32 {
            let mut any = false;
            for x in 0..fb.w as i32 {
                let i = ((y as u32 * fb.w + x as u32) * 4) as usize;
                if fb.pixels[i] < 128 {
                    any = true;
                    break;
                }
            }
            if any && !in_band {
                bands.push(y);
                in_band = true;
            }
            if !any {
                in_band = false;
            }
        }
        assert!(
            bands.len() >= 6,
            "expected many wrapped lines, got {}",
            bands.len()
        );
        let total = bands[bands.len() - 1] - bands[0];
        let avg = total as f64 / (bands.len() - 1) as f64;
        assert!(
            (avg - 16.25).abs() < 1.0,
            "pitch avg {avg} should be ~16.25 (float-cumulative), bands={bands:?}"
        );
    }
    #[test]
    fn blend_alpha_extremes() {
        let mut fb = Framebuffer::new();
        fb.fill_rect(0, 0, fb.w as i32, fb.h as i32, [10, 20, 30, 255]);
        fb.blend(5, 5, 200, 100, 50, 0.0);
        assert_eq!(
            &fb.pixels[((5u32 * fb.w + 5) * 4) as usize..][..3],
            &[10, 20, 30]
        );
        fb.blend(5, 5, 200, 100, 50, 1.0);
        assert_eq!(
            &fb.pixels[((5u32 * fb.w + 5) * 4) as usize..][..3],
            &[200, 100, 50]
        );
        fb.blend(6, 5, 200, 100, 50, 0.5); // over [10,20,30]: (200*.5+10*.5=105, 60, 40)
        assert_eq!(
            &fb.pixels[((5u32 * fb.w + 6) * 4) as usize..][..3],
            &[105, 60, 40]
        );
    }
    #[test]
    fn blend_integer_path_bit_exact_all_triples() {
        // cont686 H9 gate: blend_u8 (((t*257)>>16)) == f32 (src*(a/255)+dst*(1-a/255)).round()
        // for ALL 16.7M (src,dst,a8) triples. Runs in ~1-2s optimized; in debug
        // it is the slowest test but proves the integer path unconditionally.
        #[inline]
        fn ch(src: u8, dst: u8, a8: u8) -> u8 {
            let a = a8 as f32 / 255.0;
            (src as f32 * a + dst as f32 * (1.0 - a)).round() as u8
        }
        #[inline]
        fn chi(src: u8, dst: u8, a8: u32) -> u8 {
            (((src as u32 * a8 + dst as u32 * (255 - a8) + 128) * 257) >> 16) as u8
        }
        for a8 in 0..=255u32 {
            for src in 0..=255u32 {
                for dst in 0..=255u32 {
                    assert_eq!(
                        chi(src as u8, dst as u8, a8),
                        ch(src as u8, dst as u8, a8 as u8),
                        "src{src} dst{dst} a{a8}"
                    );
                }
            }
        }
    }
    #[test]
    fn blend_round_replacement_bit_exact() {
        // cont686 H9 gate: (f + ((v-f)>=0.5)) == v.round() for all v = src*a+dst*(1-a)
        // over a dense alpha sweep (continuous paths: glyphs, rrect, sample_poly).
        #[inline]
        fn rnd(v: f32) -> u8 {
            let f = v as i32;
            (f + ((v - f as f32) >= 0.5) as i32).min(255) as u8
        }
        for ai in 0..=1024u32 {
            let a = ai as f32 / 1024.0;
            for src in (0..=255u32).step_by(7) {
                for dst in (0..=255u32).step_by(11) {
                    let v = src as f32 * a + dst as f32 * (1.0 - a);
                    assert_eq!(rnd(v), v.round() as u8, "v{v} a{a}");
                }
            }
        }
        // dense near-half boundaries: v = k + 0.5 exactly representable cases
        for k in 0..255u32 {
            let v = k as f32 + 0.5;
            assert_eq!(rnd(v), v.round() as u8, "half {v}");
            let v2 = f32::from_bits((k as f32 + 0.5).to_bits() - 1);
            assert_eq!(rnd(v2), v2.round() as u8, "below-half {v2}");
            let v3 = f32::from_bits((k as f32 + 0.5).to_bits() + 1);
            assert_eq!(rnd(v3), v3.round() as u8, "above-half {v3}");
        }
    }
    #[test]
    fn dirty_band_covers_every_changed_row() {
        // cont686 H1 gate: after reset, writing rows [50,60) must produce a
        // band covering exactly the changed rows (superset allowed, gaps not).
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let sim = hs_core::Sim::new(hs_core::Save::default());
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Menu, 0, &mut fb);
        let before = fb.pixels.clone();
        fb.reset_dirty();
        assert_eq!(fb.dirty_band(), None);
        fb.fill_rect(10, 50, 100, 10, [9, 9, 9, 255]);
        let (y0, y1) = fb.dirty_band().expect("band after fill");
        assert!(
            y0 <= 50 && y1 >= 60,
            "band {y0}..{y1} must cover rows 50..60"
        );
        // every changed row between before/after must lie inside the band
        for row in 0..fb.h {
            let s = (row as usize) * (fb.w as usize) * 4;
            let e = s + (fb.w as usize) * 4;
            if fb.pixels[s..e] != before[s..e] {
                assert!(
                    row >= y0 && row < y1,
                    "changed row {row} outside band {y0}..{y1}"
                );
            }
        }
    }
    #[test]
    fn digit_button_hover_and_press_states_render() {
        // SWF button 1501 (options digit cells) is one of only 2/87 buttons with
        // distinct up/over/down art. Hover must show digitover, press digitdown.
        let pack = AssetPack::load();
        let mut r = Renderer::new(&pack);
        let sim = hs_core::Sim::new(hs_core::Save::default());
        let cell = |fb: &Framebuffer| -> Vec<u8> {
            let mut v = Vec::new();
            for y in 129..193u32 {
                for x in 34..110u32 {
                    let i = ((y * fb.w + x) * 4) as usize;
                    v.extend_from_slice(&fb.pixels[i..i + 4]);
                }
            }
            v
        };
        let render_opts = |r: &Renderer| {
            let mut fb = Framebuffer::new();
            // fresh fb: render() assumes frame bg blit fills it (Options does)
            r.render(&sim, &pack, Panel::Options, 0, &mut fb);
            fb
        };
        r.mouse = (-100.0, -100.0);
        r.mouse_down = false;
        let up = cell(&render_opts(&r));
        r.mouse = (70.0, 160.0); // digit1 cell center (33.85+38, 129.35+32)
        let over = cell(&render_opts(&r));
        r.mouse_down = true;
        let down = cell(&render_opts(&r));
        assert_ne!(up, over, "hover must switch digit cell to over-state art");
        assert_ne!(over, down, "press must switch digit cell to down-state art");
        assert_ne!(up, down, "press state must differ from up state");
        // key_mc shift quirk: press(+16) -> dragOut(-16) -> dragIn -> release-over(-16) = drift -16 at rest
        r.mouse = (300.0, 160.0); // dragged out (still down)
        let dragged_out = cell(&render_opts(&r));
        assert_eq!(
            dragged_out, up,
            "dragOut returns key art to rest position (net 0)"
        );
        r.mouse = (70.0, 160.0); // drag back in (down)
        let _back_in = cell(&render_opts(&r));
        r.mouse_down = false; // release over button: dy -= 16 -> rest drift -16
        let drifted = cell(&render_opts(&r));
        assert_ne!(
            drifted, up,
            "press-out-in-release must leave key art drifted -16 (SWF quirk)"
        );
        // cont672: leaving Options unloads sprite 1533 in SWF (placed only on
        // frame 6): re-entry resets key_mc._y (drift gone) - render reset on
        // panel transition. Same for a stuck press (release unseen by options).
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Menu, 0, &mut fb);
        r.mouse = (-100.0, -100.0); // match `up` capture conditions (no hover)
        let back = cell(&render_opts(&r));
        assert_eq!(
            back, up,
            "re-entering Options must reset keycap drift (1533 unload/reload)"
        );
    }
    #[test]
    fn pick_icon_up_tile_and_hover_states_render() {
        // SWF 1514 pick icons: button1513 up tile (1510 black alpha127) dims icon;
        // hover swaps to 1511 frame over full-strength icon. st1 = plain arrow (1514 f1).
        let pack = AssetPack::load();
        let mut r = Renderer::new(&pack);
        let mut sim = hs_core::Sim::new(hs_core::Save::default());
        sim.now_picking = true;
        sim.pick_icons = vec![
            hs_core::PickIcon {
                st: 2,
                x: 200.0,
                y: 150.0,
                putx: 200.0,
                puty: 150.0,
            },
            hs_core::PickIcon {
                st: 1,
                x: 200.0,
                y: 190.0,
                putx: 200.0,
                puty: 190.0,
            },
        ];
        let region = |fb: &Framebuffer, x0: u32, y0: u32, w: u32, h: u32| -> Vec<u8> {
            let mut v = Vec::new();
            for y in y0..y0 + h {
                for x in x0..x0 + w {
                    let i = ((y * fb.w + x) * 4) as usize;
                    v.extend_from_slice(&fb.pixels[i..i + 4]);
                }
            }
            v
        };
        let render_opts = |r: &Renderer| {
            let mut fb = Framebuffer::new();
            r.render(&sim, &pack, Panel::Options, 0, &mut fb);
            fb
        };
        r.mouse = (-100.0, -100.0);
        let fbn = render_opts(&r);
        let st2_up = region(&fbn, 113, 179, 34, 34);
        let st1_up = region(&fbn, 113, 219, 34, 34);
        r.mouse = (125.0, 190.0); // hover st2 icon (abs 113.85..145.85, 179.35..211.35)
        let fbh = render_opts(&r);
        let st2_hover = region(&fbh, 113, 179, 34, 34);
        assert_ne!(
            st2_up, st2_hover,
            "hover must swap pick icon to over-state (icon + 1511 frame)"
        );
        let bg = region(&fbn, 60, 285, 34, 10);
        assert_ne!(st1_up, bg, "st1 pick icon (plain arrow) must render ink");
        r.mouse = (125.0, 230.0); // hover st1 icon (abs 113.85..145.85, 219.35..251.35)
        let fbh1 = render_opts(&r);
        let st1_hover = region(&fbh1, 113, 219, 34, 34);
        assert_ne!(
            st1_up, st1_hover,
            "st1 hover must swap tiled arrow to full-strength arrow + frame"
        );
    }
    #[test]
    fn field_alignment_matches_swf_records() {
        // cont678 gate: FFDec XML align enum is LEFT=0/RIGHT=1/CENTER=2 (verified
        // vs raw constants + Ruffle swf crate). Shop numbers (1493/1495/1471/1490,
        // xml1) are RIGHT-aligned; Page (1470/1203, xml2) and locked-required
        // texts (1466/1196, xml2) are CENTER. Pre-fix ours inverted both.
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let dark = |fb: &Framebuffer, x0: i32, x1: i32, y0: i32, y1: i32| -> (i32, i32) {
            let (mut mn, mut mx) = (i32::MAX, i32::MIN);
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = ((y as u32 * fb.w + x as u32) * 4) as usize;
                    if fb.pixels[i] < 128 && fb.pixels[i + 1] < 128 && fb.pixels[i + 2] < 128 {
                        mn = mn.min(x);
                        mx = mx.max(x);
                    }
                }
            }
            (mn, mx)
        };
        let mut save = hs_core::Save::default();
        save.lastver = 122.0;
        save.totalgp = 5000.0;
        save.totalscore = 0.0;
        save.mesos = 7.0;
        save.yourbow = 1.0;
        let sim = hs_core::Sim::new(save);
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Shop, 0, &mut fb);
        // GP field abs text area [4.25,176.75]: right-aligned "5000" ink right edge ~174 (minus sidebearing)
        let (gx0, gx1) = dark(&fb, 0, 190, 40, 75);
        assert!(
            gx1 >= 168,
            "GP number must be right-aligned in field (ink right {gx1}, left {gx0})"
        );
        assert!(
            gx0 > 100,
            "GP number must hug field right edge, not center (left {gx0})"
        );
        // mesos "7" right edge at field right 175.5
        let (mx0, mx1) = dark(&fb, 0, 190, 247, 280);
        assert!(
            mx1 >= 168 && mx0 > 150,
            "mesos number must be right-aligned (ink {mx0}..{mx1})"
        );
        // Page 1: field abs area [343.45,455.45], centered -> ink center ~399
        let (px0, px1) = dark(&fb, 330, 470, 247, 280);
        let pc = (px0 + px1) as f32 / 2.0;
        assert!(
            (pc - 399.0).abs() < 6.0,
            "shop Page text must be centered (ink {px0}..{px1} center {pc})"
        );
    }
    #[test]
    fn picking_digit_has_no_black_dim() {
        // cont678 gate (#8): SWF has no dim overlay on the chosen digit while
        // picking (1533 d1 is keyboard_mc itself); ours drew a 16% black rect.
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut sim = hs_core::Sim::new(hs_core::Save::default());
        sim.now_picking = true;
        sim.chosen_digit = 1;
        sim.pick_icons = vec![hs_core::PickIcon {
            st: 1,
            x: 300.0,
            y: 200.0,
            putx: 300.0,
            puty: 200.0,
        }];
        let cellpx = |fb: &Framebuffer| -> Vec<u8> {
            let mut v = Vec::new();
            for y in 135..145u32 {
                for x in 40..100u32 {
                    let i = ((y * fb.w + x) * 4) as usize;
                    v.extend_from_slice(&fb.pixels[i..i + 4]);
                }
            }
            v
        };
        let mut fb1 = Framebuffer::new();
        r.render(&sim, &pack, Panel::Options, 0, &mut fb1);
        sim.now_picking = false;
        let mut fb2 = Framebuffer::new();
        r.render(&sim, &pack, Panel::Options, 0, &mut fb2);
        assert_eq!(
            cellpx(&fb1),
            cellpx(&fb2),
            "chosen digit cell must not darken while picking"
        );
    }
    #[test]
    fn ascend_cost_press_dragout_restores_full_price() {
        // btn1565: press sets cost_txt=1; dragOut (releaseOutside) restores "99,999,999"
        // even if the pointer re-enters while still held (no dragOver handler).
        let pack = AssetPack::load();
        let mut r = Renderer::new(&pack);
        let mut save = hs_core::Save::default();
        save.lastver = 122.0; // avoid Sim::new pre-75 migration wipe
        save.sk[24] = 11.0;
        save.mesos = 100_000_000.0;
        let sim = hs_core::Sim::new(save);
        let cost_region = |fb: &Framebuffer| -> Vec<u8> {
            let mut v = Vec::new();
            for y in 200..232u32 {
                for x in 450..590u32 {
                    let i = ((y * fb.w + x) * 4) as usize;
                    v.extend_from_slice(&fb.pixels[i..i + 4]);
                }
            }
            v
        };
        r.mouse = (607.0, 214.0);
        r.mouse_down = false;
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Curiosity, 0, &mut fb);
        let idle = cost_region(&fb);
        r.mouse_down = true; // press inside zone -> cost "1"
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Curiosity, 0, &mut fb);
        let pressed = cost_region(&fb);
        assert_ne!(idle, pressed, "press must switch cost text to 1");
        r.mouse = (300.0, 214.0); // drag out (still down) -> restore full price
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Curiosity, 0, &mut fb);
        let dragged = cost_region(&fb);
        assert_eq!(dragged, idle, "dragOut must restore full price");
        r.mouse = (607.0, 214.0); // drag back in, still held: SWF has no dragOver -> stays full price
        let mut fb = Framebuffer::new();
        r.render(&sim, &pack, Panel::Curiosity, 0, &mut fb);
        let back_in = cost_region(&fb);
        assert_eq!(
            back_in, idle,
            "drag back in while held must NOT re-show 1 (no dragOver handler)"
        );
    }
    #[test]
    fn curiosity_mission_and_shop_buttons_match_labels() {
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let px3 = |fb: &Framebuffer, x: u32, y: u32| -> [u8; 3] {
            let i = ((y * fb.w + x) * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };
        let mut sim = hs_core::Sim::new(hs_core::Save::default());
        sim.badluck = false;
        let mut fb = Framebuffer::new();
        let zones = r.render(&sim, &pack, Panel::Curiosity, 0, &mut fb);
        assert_eq!(
            px3(&fb, 428, 251),
            [204, 102, 51],
            "left curiosity button must be orange MISSION"
        );
        assert_eq!(
            hit_test(&zones, 469.0, 263.0),
            Some(UiAction::OpenPanel(Panel::Menu)),
            "MISSION button must open Panel::Menu"
        );
        assert_eq!(
            px3(&fb, 536, 251),
            [0, 153, 255],
            "right curiosity button must be blue SHOP"
        );
        assert_eq!(
            hit_test(&zones, 577.0, 263.0),
            Some(UiAction::OpenPanel(Panel::Shop)),
            "SHOP button must open Panel::Shop"
        );
        sim.badluck = true;
        let mut fb_bad = Framebuffer::new();
        let zones_bad = r.render(&sim, &pack, Panel::Curiosity, 0, &mut fb_bad);
        assert_eq!(
            hit_test(&zones_bad, 469.0, 263.0),
            Some(UiAction::UnlockZakum),
            "badluck MISSION button must unlock Zakum"
        );
        assert_eq!(
            hit_test(&zones_bad, 577.0, 263.0),
            Some(UiAction::UnlockZakum),
            "badluck SHOP button must unlock Zakum"
        );
    }
    #[test]
    fn flipped_next_zones_hit_visible_art() {
        // cont303: scaleX-1 places (hub 1202, shop 1469, nag 1634) put hit rects
        // LEFT of the place point; old zones sat on empty space right of it.
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let sim = hs_core::Sim::new(hs_core::Save::default());
        let zones_of = |panel: Panel| {
            let mut fb = Framebuffer::new();
            r.render(&sim, &pack, panel, 0, &mut fb)
        };
        // hub next center (495.9+17.5, 230.9+14.5)
        assert_eq!(
            hit_test(&zones_of(Panel::Missions), 513.0, 245.0),
            Some(UiAction::Page(Panel::Missions, 1))
        );
        // shop bownext center
        assert_eq!(
            hit_test(&zones_of(Panel::Shop), 487.0, 262.0),
            Some(UiAction::Page(Panel::Shop, 1))
        );
        // badges prev center (591.8+14.5, 11.85+17.5)
        assert_eq!(
            hit_test(&zones_of(Panel::Badges), 606.0, 29.0),
            Some(UiAction::Page(Panel::Badges, -1))
        );
        // badges next center (593.4+14.5, 211.5+17.5)
        assert_eq!(
            hit_test(&zones_of(Panel::Badges), 608.0, 229.0),
            Some(UiAction::Page(Panel::Badges, 1))
        );
        // nag next needs nag_page<4 sim state: default fresh sim nag_page=1, panel AscendNag renders next zone
        assert_eq!(
            hit_test(&zones_of(Panel::AscendNag), 597.0, 264.0),
            Some(UiAction::AscendNagNext)
        );
    }
    #[test]
    fn cxform_template_dispatch_exact() {
        // cont792: blit_cxform_scaled unit-scale !flip fallthrough must stay
        // bit-identical now that it routes through sample_axis_aligned.
        // Compare full frames: template path vs a forced-sample_poly twin is
        // covered by axis_aligned_template_weights_exact; here assert the
        // panel-level bytes for the two production cxform shapes.
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut save = hs_core::Save::default();
        save.level = 50.0;
        save.totalgp = 5000.0;
        save.totalscore = 1234567.0;
        save.mesos = 7654321.0;
        save.skillpoints = 42.0;
        save.yourbow = 5.0;
        save.lastver = 122.0;
        for i in 1..=10 {
            save.set_badge(&i.to_string());
        }
        let sim = hs_core::Sim::new(save);
        let mut fb1 = Framebuffer::new();
        let mut fb2 = Framebuffer::new();
        let z1 = r.render(&sim, &pack, Panel::Badges, 0, &mut fb1);
        let z2 = r.render(&sim, &pack, Panel::Badges, 0, &mut fb2);
        assert_eq!(fb1.pixels, fb2.pixels);
        assert_eq!(z1.len(), z2.len());
        // Direct fractional cxform blit determinism (same call twice).
        let bi = pack.rect("badgeicon", 0).unwrap();
        let mut a = Framebuffer::new();
        a.fill_rect(0, 0, 640, 300, [10, 10, 10, 255]);
        let mut b = Framebuffer::new();
        b.fill_rect(0, 0, 640, 300, [10, 10, 10, 255]);
        a.blit_cxform_scaled(
            &pack,
            Some(bi),
            100.3,
            80.7,
            1.0,
            false,
            1.0,
            [0, 0, 0],
            [0, 0, 0],
            87,
        );
        b.blit_cxform_scaled(
            &pack,
            Some(bi),
            100.3,
            80.7,
            1.0,
            false,
            1.0,
            [0, 0, 0],
            [0, 0, 0],
            87,
        );
        assert_eq!(a.pixels, b.pixels);
    }
    #[test]
    fn axis_aligned_template_weights_exact() {
        // cont791 R1 gate: sample_axis_aligned == sample_poly bit-for-bit on
        // unit-scale fractional blits over the real pack (intro geometry +
        // synthetic subpixel offsets). The separable (wx*wy) form fails this
        // (shoelace cancellation in clip_rect); the template order passes.
        let pack = AssetPack::load();
        let fb = Framebuffer::new();
        let cases: [(f32, f32); 4] = [(38.1, 8.0), (38.1, 10.5), (72.9, 8.0), (0.3, 0.7)];
        for &(ox, oy) in &cases {
            for name in ["intro1", "intro2", "intro3"] {
                let r = pack.rect(name, 0).unwrap();
                let (dx0, dy0) = (ox - r.ox, oy - r.oy);
                let (dx1, dy1) = (dx0 + r.w as f32, dy0 + r.h as f32);
                for py in dy0.floor() as i32..dy1.ceil() as i32 {
                    for px in dx0.floor() as i32..dx1.ceil() as i32 {
                        if px < 0 || py < 0 || px >= 640 || py >= 300 {
                            continue;
                        }
                        let ix0 = (px as f32).max(dx0);
                        let ix1 = (px as f32 + 1.0).min(dx1);
                        let iy0 = (py as f32).max(dy0);
                        let iy1 = (py as f32 + 1.0).min(dy1);
                        if ix1 <= ix0 || iy1 <= iy0 {
                            continue;
                        }
                        let (sx0, sx1, sy0, sy1) = (ix0 - dx0, ix1 - dx0, iy0 - dy0, iy1 - dy0);
                        let corners = [(sx0, sy0), (sx1, sy0), (sx1, sy1), (sx0, sy1)];
                        let old = fb.sample_poly(&pack, &r, corners);
                        let new = fb.sample_axis_aligned(&pack, &r, sx0, sy0, sx1, sy1);
                        let newv = new.unwrap_or((0.0, 0.0, 0.0, 0.0));
                        assert_eq!(old, newv, "{name} px={px} py={py} ox={ox} oy={oy}");
                    }
                }
            }
        }
    }

    #[test]
    fn pointer_state_matches_shell_semantics() {
        // cont934: PointerState press/release/blur must reproduce the
        // shells' old inline logic (cont544 single-pointer + cont313
        // release semantics) exactly.
        let pack = hs_assets::AssetPack::load();
        let mut sim = hs_core::Sim::new(hs_core::Save::default());
        let mut ptr: PointerState<u64> = PointerState {
            active: None,
            charging: false,
            pending: None,
        };
        let mut down = false;
        let zones: Vec<Zone> = vec![Zone {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
            action: UiAction::CycleQuality,
            label: "t".into(),
        }];
        // press records pending on Menu; second contact ignored.
        assert!(ptr.press(&mut sim, &zones, &mut down, 7, 10.0, 10.0));
        assert!(down);
        assert_eq!(ptr.pending, Some(UiAction::CycleQuality));
        assert!(!ptr.press(&mut sim, &zones, &mut down, 8, 20.0, 20.0)); // second contact
                                                                         // release by wrong pointer ignored; by owner fires.
        assert_eq!(
            ptr.release(&mut sim, &zones, &mut down, 8, 10.0, 10.0),
            None
        );
        assert!(ptr.pending.is_some());
        assert_eq!(
            ptr.release(&mut sim, &zones, &mut down, 7, 10.0, 10.0),
            Some(UiAction::CycleQuality)
        );
        assert!(!down);
        assert!(ptr.pending.is_none());
        // press+blur cancels pending without firing.
        assert!(ptr.press(&mut sim, &zones, &mut down, 9, 10.0, 10.0));
        ptr.blur(&mut sim, &mut down);
        assert!(!down && ptr.pending.is_none() && ptr.active.is_none());
        let _ = pack;
    }
    #[test]
    fn score_pct_caps_at_hundredths() {
        // Bug: 833*0.1 formatted via raw shortest-repr printed
        // "83.30000000000001%" (and 3*0.1 -> "0.30000000000000004%").
        // Display must cap at hundredths, trimming trailing zeros.
        assert_eq!(fmt_pct(833.0 * 0.1), "83.3%");
        assert_eq!(fmt_pct(3.0 * 0.1), "0.3%");
        assert_eq!(fmt_pct(667.0 * 0.1), "66.7%");
        assert_eq!(fmt_pct(100.0), "100%");
        assert_eq!(fmt_pct(0.0), "0%");
        assert_eq!(fmt_pct(12.5), "12.5%");
        assert_eq!(fmt_pct(89.99), "89.99%");
        assert_eq!(fmt_pct(83.333), "83.33%");
    }

    #[test]
    fn gradepart_percent_caps_at_hundredths() {
        // Mission-list type-2: gradepart = round(10000*s/gs)/100 is an exact
        // hundredth by construction; formatting must never show digit noise.
        for n in [1i64, 7, 29, 8330, 9999, 10000] {
            let gp = n as f64 / 100.0;
            let s = fmt_as2f(gp);
            assert!(!s.contains("000000"), "n={n} gp={gp} -> {s:?}");
            assert_eq!(
                s,
                format!("{:.*}", 2, gp)
                    .trim_end_matches('0')
                    .trim_end_matches('.')
            );
        }
        assert_eq!(fmt_as2f(8330.0 / 100.0), "83.3");
        assert_eq!(fmt_as2f(1.0 / 100.0), "0.01");
        assert_eq!(fmt_as2f(10000.0 / 100.0), "100");
    }

    #[test]
    fn compare_dialog_no_latest_tag_when_local_date_unknown() {
        // BTD6/Steam-style conflict chooser: an undated local save
        // (saved_at_ms = 0, e.g. a fresh or pre-timestamp install) cannot
        // be proven older than the incoming one, so the dialog must NOT
        // stamp a yellow LATEST tag on either card. The player still has
        // to pick one of the two USE buttons (no dismiss).
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut sim = Sim::new(hs_core::Save::default());
        let incoming = hs_core::Save {
            level: 40.0,
            mesos: 120_000.0,
            saved_at_ms: 1_797_547_080_000,
            ..hs_core::Save::default()
        };
        sim.start_import(incoming, "Google Drive cloud save");
        let picked = sim.choose_slot(0);
        assert!(matches!(picked, hs_core::SlotChoice::Compare { .. }));
        let mut fb = Framebuffer::new();
        let zones = r.render(&sim, &pack, Panel::Compare, 0, &mut fb);
        assert_eq!(
            zones.iter().filter(|z| z.label == "compare").count(),
            2,
            "both cards must offer a choice"
        );
        assert!(zones.iter().any(|z| z.action == UiAction::KeepCurrentSave));
        assert!(zones.iter().any(|z| z.action == UiAction::UseIncomingSave));
        let has_yellow_tag = fb
            .pixels
            .chunks_exact(4)
            .any(|px| px[0] == 255 && px[1] == 200 && px[2] == 0);
        assert!(
            !has_yellow_tag,
            "unknown local date must not produce a LATEST SAVE border/tag"
        );
    }

    #[test]
    fn mission90_sprites_vectorized_only_in_new_quality() {
        use crate::vector::DrawCmd;
        use hs_core::entities::Monster;

        fn mk_monster(
            id: u64,
            link: &'static str,
            x: f64,
            y: f64,
            anim_frame: usize,
            scale: f64,
            boss: bool,
            elite: bool,
            alpha: f64,
        ) -> Monster {
            Monster {
                id,
                slot: 0,
                x,
                y,
                hp: 1000.0,
                hpx: 1000.0,
                kb: 0.0,
                xvel: 0.0,
                xvela: 0.0,
                xp: 0.0,
                fx: 1,
                link,
                hurt: 0,
                recoil: 0,
                kbdist: 0.0,
                kbdistp: 0.0,
                kbdx: 0.0,
                bossres: if boss { Some(1) } else { None },
                elite,
                alpha,
                scale,
                anim_frame,
                snail_frozen: false,
                dims_w: 0.0,
                dims_h: 0.0,
                dims_ox: 0.0,
                dims_oy: 0.0,
                mask_idx: None,
                mask_frames: None,
            }
        }

        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut sim = Sim::new(hs_core::Save::default());
        sim.save.missionid = "90".into();
        sim.save.quality = hs_core::save::QUAL_NEW;
        sim.phase = Phase::Combat;
        assert_eq!(Renderer::hunter_frame(&sim.save), 11);
        sim.monsters = vec![
            mk_monster(1, "truezakum", 520.0, 240.0, 1, 0.5, true, false, 100.0),
            mk_monster(2, "truezakum", 380.0, 240.0, 2, 0.5, true, false, 100.0),
            mk_monster(3, "gm", 180.0, 240.0, 1, 1.0, false, false, 100.0),
            mk_monster(4, "gm", 250.0, 240.0, 2, 1.0, false, true, 50.0),
        ];

        assert!(sim.is_vector_quality());
        let mut fb = Framebuffer::new();
        fb.start_recording();
        let _ = r.render(&sim, &pack, Panel::Menu, 0, &mut fb);
        let new_cmds = fb.take_commands().expect("recorded commands");
        let new_fills = new_cmds
            .iter()
            .filter(|c| matches!(c, DrawCmd::FillPath { .. }))
            .count();
        let new_atlas_imgs: Vec<_> = new_cmds
            .iter()
            .filter(|c| matches!(c, DrawCmd::Image { .. }))
            .collect();
        assert!(
            new_atlas_imgs.is_empty(),
            "Mission 90 New quality must not emit raster DrawCmd::Image for hunter/gm/truezakum, got: {new_atlas_imgs:?}"
        );

        sim.save.quality = hs_core::save::QUAL_ORIGINAL;
        assert!(!sim.is_vector_quality());
        let mut fb_orig = Framebuffer::new();
        fb_orig.start_recording();
        let _ = r.render(&sim, &pack, Panel::Menu, 0, &mut fb_orig);
        let orig_cmds = fb_orig.take_commands().expect("recorded commands");
        let orig_fills = orig_cmds
            .iter()
            .filter(|c| matches!(c, DrawCmd::FillPath { .. }))
            .count();
        let orig_atlas_imgs = orig_cmds
            .iter()
            .filter(|c| matches!(c, DrawCmd::Image { .. }))
            .count();
        assert_eq!(
            orig_atlas_imgs, 5,
            "Mission 90 Original quality must blit hunter[11] + 4 monsters via DrawCmd::Image"
        );
        assert!(
            new_fills > orig_fills + 40,
            "expected substantially more FillPath cmds in New ({new_fills}) vs Original ({orig_fills})"
        );
    }

    #[test]
    fn mission90_vectors_match_original_silhouettes_and_colors() {
        let pack = AssetPack::load();
        let white_bg = |fb: &mut Framebuffer| {
            fb.fill_rect(0, 0, 640, 300, [255, 255, 255, 255]);
        };
        let is_fg = |px: &[u8]| px[0] < 248 || px[1] < 248 || px[2] < 248;

        let check_case = |label: &str,
                          draw_orig: &dyn Fn(&mut Framebuffer),
                          draw_vec: &dyn Fn(&mut Framebuffer),
                          min_iou: f64,
                          max_mean_rgb_err: f64,
                          palette: &[[u8; 3]]| {
            let mut a = Framebuffer::new();
            let mut b = Framebuffer::new();
            white_bg(&mut a);
            white_bg(&mut b);
            draw_orig(&mut a);
            draw_vec(&mut b);

            let mut inter = 0u64;
            let mut union = 0u64;
            let mut rgb_err_sum = 0.0f64;
            let mut rgb_err_cnt = 0u64;
            let (w, h) = (a.w as usize, a.h as usize);
            let fg_at = |fb: &Framebuffer, x: usize, y: usize| -> bool {
                let i = (y * w + x) * 4;
                is_fg(&fb.pixels[i..i + 4])
            };
            for y in 0..h {
                for x in 0..w {
                    let i = (y * w + x) * 4;
                    let fa = is_fg(&a.pixels[i..i + 4]);
                    let fb_ = is_fg(&b.pixels[i..i + 4]);
                    if fa || fb_ {
                        union += 1;
                    }
                    if fa && fb_ {
                        inter += 1;
                        // Measure interior color error (skip 1px AA silhouette/boundaries)
                        let interior = x > 0
                            && y > 0
                            && x + 1 < w
                            && y + 1 < h
                            && fg_at(&a, x - 1, y)
                            && fg_at(&a, x + 1, y)
                            && fg_at(&a, x, y - 1)
                            && fg_at(&a, x, y + 1)
                            && fg_at(&b, x - 1, y)
                            && fg_at(&b, x + 1, y)
                            && fg_at(&b, x, y - 1)
                            && fg_at(&b, x, y + 1);
                        if interior {
                            let dr = (a.pixels[i] as f64 - b.pixels[i] as f64).abs();
                            let dg = (a.pixels[i + 1] as f64 - b.pixels[i + 1] as f64).abs();
                            let db = (a.pixels[i + 2] as f64 - b.pixels[i + 2] as f64).abs();
                            rgb_err_sum += (dr + dg + db) / 3.0;
                            rgb_err_cnt += 1;
                        }
                    }
                }
            }
            let iou = if union > 0 {
                inter as f64 / union as f64
            } else {
                0.0
            };
            let mean_err = if rgb_err_cnt > 0 {
                rgb_err_sum / rgb_err_cnt as f64
            } else {
                999.0
            };
            assert!(
                iou >= min_iou,
                "{label}: IoU {iou:.4} < {min_iou} (inter={inter}, union={union})"
            );
            assert!(
                mean_err <= max_mean_rgb_err,
                "{label}: mean interior RGB error {mean_err:.2} > {max_mean_rgb_err}"
            );
            for &[cr, cg, cb] in palette {
                let hits = b
                    .pixels
                    .chunks_exact(4)
                    .filter(|px| {
                        (px[0] as i32 - cr as i32).abs() <= 12
                            && (px[1] as i32 - cg as i32).abs() <= 12
                            && (px[2] as i32 - cb as i32).abs() <= 12
                    })
                    .count();
                assert!(
                    hits > 0,
                    "{label}: vectorized render missing palette color [{cr}, {cg}, {cb}]"
                );
            }
        };

        // Hunter frame 11 (Mission 90)
        check_case(
            "hunter[11]",
            &|fb| {
                let r = pack.rect("hunter", 11).unwrap();
                fb.blit_at(&pack, r, 53.0, 193.0, 1.0, true, 1.0);
            },
            &|fb| swf_vectors::draw_hunter_mission90(fb, 53.0, 193.0),
            0.88,
            18.0,
            &[[0, 0, 0], [255, 204, 102], [102, 51, 0], [0, 255, 255]],
        );

        // GM frame 0 & frame 1
        check_case(
            "gm[0]",
            &|fb| {
                let r = pack.rect("gm", 0).unwrap();
                fb.blit_at(&pack, r, 200.0, 230.0, 1.0, false, 1.0);
            },
            &|fb| {
                assert!(swf_vectors::draw_vector_monster(
                    fb, "gm", 0, 200.0, 230.0, 1.0, None, 1.0
                ));
            },
            0.90,
            15.0,
            &[[0, 0, 0], [0, 0, 255], [255, 0, 0], [255, 204, 153]],
        );
        check_case(
            "gm[1]",
            &|fb| {
                let r = pack.rect("gm", 1).unwrap();
                fb.blit_at(&pack, r, 200.0, 230.0, 1.0, false, 1.0);
            },
            &|fb| {
                assert!(swf_vectors::draw_vector_monster(
                    fb, "gm", 1, 200.0, 230.0, 1.0, None, 1.0
                ));
            },
            0.88,
            20.0,
            &[
                [0, 0, 0],
                [255, 204, 153],
                [0, 0, 255],
                [255, 0, 0],
                [102, 102, 102],
                [0, 255, 0],
            ],
        );

        // True Zakum frame 0 & frame 1 (scaled 0.5 to fit full body + arms in 640x300)
        let tz_palette = [
            [255, 153, 0],
            [102, 51, 0],
            [140, 70, 0],
            [255, 204, 0],
            [255, 255, 0],
            [100, 86, 53],
            [159, 137, 85],
            [102, 102, 0],
        ];
        check_case(
            "truezakum[0]",
            &|fb| {
                let r = pack.rect("truezakum", 0).unwrap();
                fb.blit_at(&pack, r, 350.0, 250.0, 0.5, false, 1.0);
            },
            &|fb| {
                assert!(swf_vectors::draw_vector_monster(
                    fb,
                    "truezakum",
                    0,
                    350.0,
                    250.0,
                    0.5,
                    None,
                    1.0
                ));
            },
            0.90,
            15.0,
            &tz_palette,
        );
        check_case(
            "truezakum[1]",
            &|fb| {
                let r = pack.rect("truezakum", 1).unwrap();
                fb.blit_at(&pack, r, 350.0, 250.0, 0.5, false, 1.0);
            },
            &|fb| {
                assert!(swf_vectors::draw_vector_monster(
                    fb,
                    "truezakum",
                    1,
                    350.0,
                    250.0,
                    0.5,
                    None,
                    1.0
                ));
            },
            0.90,
            15.0,
            &tz_palette,
        );
    }

    #[test]
    fn bold_glyph_runs_use_uniform_bold_slot() {
        use crate::vector::DrawCmd;
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        for sample in ["JR. BALROG", "TROJAN HORSE", "ZAKUM", "LV.50"] {
            let mut fb = Framebuffer::new();
            fb.start_recording();
            r.draw_field_b(&mut fb, 10.0, 10.0, 13.0, [0, 0, 0], sample, 0, 200, None);
            let cmds = fb.take_commands().expect("recording active");
            let glyphs = cmds
                .iter()
                .find_map(|c| match c {
                    DrawCmd::GlyphRun { glyphs, .. } => Some(glyphs),
                    _ => None,
                })
                .expect("expected GlyphRun");
            assert!(!glyphs.is_empty());
            assert!(
                glyphs.iter().all(|g| g.slot == FontSlot::Bold as u8),
                "{sample}: expected all glyphs on FontSlot::Bold ({}), got slots {:?}",
                FontSlot::Bold as u8,
                glyphs.iter().map(|g| g.slot).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn regular_glyph_runs_use_uniform_full_slot() {
        use crate::vector::DrawCmd;
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        for sample in ["941/999", "Points: 0", "Green GJVWz9"] {
            let mut fb = Framebuffer::new();
            fb.start_recording();
            r.draw_field(&mut fb, 10.0, 10.0, 12.0, [0, 0, 0], sample, 0, 200, None);
            let cmds = fb.take_commands().expect("recording active");
            let glyphs = cmds
                .iter()
                .find_map(|c| match c {
                    DrawCmd::GlyphRun { glyphs, .. } => Some(glyphs),
                    _ => None,
                })
                .expect("expected GlyphRun");
            assert!(!glyphs.is_empty());
            assert!(
                glyphs
                    .iter()
                    .all(|g| g.slot == FontSlot::Full as u8 && !g.is_bold()),
                "{sample}: expected all glyphs on FontSlot::Full ({}) non-bold, got slots {:?}",
                FontSlot::Full as u8,
                glyphs.iter().map(|g| g.slot).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn combat_monsters_paint_over_boss_hpbar_and_hitdebug() {
        use hs_core::entities::Monster;
        use hs_core::MISSIONS;

        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let m90 = MISSIONS.iter().find(|m| m.key == "90").unwrap();

        for quality in [hs_core::save::QUAL_NEW, hs_core::save::QUAL_ORIGINAL] {
            let mut sim = Sim::new(hs_core::Save::default());
            sim.save.missionid = "90".into();
            sim.save.quality = quality;
            sim.phase = Phase::Combat;
            sim.bossfight = true;
            sim.spawna = m90.a;
            sim.monsters = vec![Monster {
                id: 1,
                slot: 0,
                x: 646.0,
                y: 235.0,
                hp: m90.a.hp,
                hpx: 1.0,
                kb: m90.a.kb,
                xvel: 0.0,
                xvela: 0.0,
                xp: m90.a.xp,
                fx: 1,
                link: "truezakum",
                hurt: 0,
                recoil: 0,
                kbdist: 0.0,
                kbdistp: 0.0,
                kbdx: 0.0,
                bossres: Some(5),
                elite: false,
                alpha: 100.0,
                scale: 1.0,
                anim_frame: 1,
                snail_frozen: false,
                dims_w: 0.0,
                dims_h: 0.0,
                dims_ox: 0.0,
                dims_oy: 0.0,
                mask_idx: None,
                mask_frames: None,
            }];
            let mut fb_w = Framebuffer::new();
            let _ = r.render(&sim, &pack, Panel::Menu, 0, &mut fb_w);
            sim.hit_testing = true;
            let mut fb_b = Framebuffer::new();
            let _ = r.render(&sim, &pack, Panel::Menu, 0, &mut fb_b);

            // Where True Zakum's top-left arm overlaps the red boss HP bar (y=8..20, x=550..620):
            // pixels must be Zakum brown, not bare HP bar red [255,0,0].
            let mut brown_over_hp = 0u32;
            let mut pure_red_in_arm = 0u32;
            for y in 8..20usize {
                for x in 550..620usize {
                    let i = (y * fb_w.w as usize + x) * 4;
                    let (cr, cg, cb) = (fb_w.pixels[i], fb_w.pixels[i + 1], fb_w.pixels[i + 2]);
                    if cr > 80 && cr < 170 && cg > 30 && cg < 95 && cb < 25 {
                        brown_over_hp += 1;
                    }
                    if cr > 240 && cg < 20 && cb < 20 {
                        pure_red_in_arm += 1;
                    }
                }
            }
            assert!(
                brown_over_hp > 100,
                "quality={quality}: expected True Zakum brown arm over red HP bar, got {brown_over_hp}px (pure_red={pure_red_in_arm}px)"
            );

            // Confirm hitdebug_txt IS drawn (black text appears left of Zakum when hit_testing=true).
            let mut black_left = 0u32;
            for y in 58..74usize {
                for x in 383..500usize {
                    let i = (y * fb_b.w as usize + x) * 4;
                    if fb_b.pixels[i] < 40 && fb_b.pixels[i + 1] < 40 && fb_b.pixels[i + 2] < 40 {
                        black_left += 1;
                    }
                }
            }
            assert!(
                black_left > 50,
                "quality={quality}: expected hitdebug_txt ink left of Zakum when hit_testing=true, got {black_left}px"
            );

            // Inside True Zakum's opaque brown interior (skip 1px AA edge where
            // Zakum alpha < 1.0 legitimately blends over the text underneath),
            // toggling hitdebug_txt white->black must not change a single pixel.
            let is_brown = |px: usize, py: usize| -> bool {
                let j = (py * fb_w.w as usize + px) * 4;
                let (cr, cg, cb) = (fb_w.pixels[j], fb_w.pixels[j + 1], fb_w.pixels[j + 2]);
                cr > 80 && cr < 170 && cg > 30 && cg < 95 && cb < 25
            };
            let mut brown_over_dbg = 0u32;
            let mut overwritten = 0u32;
            let mut max_diff = 0i32;
            let mut sample_diff = None;
            for y in 58..74usize {
                for x in 520..635usize {
                    if is_brown(x, y)
                        && is_brown(x - 1, y)
                        && is_brown(x + 1, y)
                        && is_brown(x, y - 1)
                        && is_brown(x, y + 1)
                    {
                        brown_over_dbg += 1;
                        let i = (y * fb_w.w as usize + x) * 4;
                        let diff = (fb_b.pixels[i] as i32 - fb_w.pixels[i] as i32)
                            .abs()
                            .max((fb_b.pixels[i + 1] as i32 - fb_w.pixels[i + 1] as i32).abs())
                            .max((fb_b.pixels[i + 2] as i32 - fb_w.pixels[i + 2] as i32).abs());
                        if diff > max_diff {
                            max_diff = diff;
                            sample_diff = Some((
                                x,
                                y,
                                [fb_w.pixels[i], fb_w.pixels[i + 1], fb_w.pixels[i + 2]],
                                [fb_b.pixels[i], fb_b.pixels[i + 1], fb_b.pixels[i + 2]],
                            ));
                        }
                        if fb_b.pixels[i] < 40 && fb_b.pixels[i + 1] < 40 && fb_b.pixels[i + 2] < 40
                        {
                            overwritten += 1;
                        }
                    }
                }
            }
            assert!(
                brown_over_dbg > 500,
                "quality={quality}: expected True Zakum brown over hitdebug_txt band, got {brown_over_dbg}px"
            );
            assert!(
                overwritten == 0 && max_diff <= 10,
                "quality={quality}: hitdebug_txt must not overwrite True Zakum pixels (overwritten={overwritten}, max_diff={max_diff}, sample={sample_diff:?})"
            );
        }
    }

    #[test]
    fn mission77_placeholder_renders_black() {
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut sim = Sim::new(hs_core::Save::default());
        sim.save.totalgp = 10_000.0;
        let mut fb = Framebuffer::new();
        // Page 15 (0-indexed) displays missions 76..=80; row 2 (y ~ 72..92) is Mission 77.
        let _ = r.render(&sim, &pack, Panel::Missions, 15, &mut fb);
        let mut black_px = 0u32;
        let mut red_px = 0u32;
        for y in 72..94usize {
            for x in 290..530usize {
                let i = (y * fb.w as usize + x) * 4;
                let (cr, cg, cb) = (fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]);
                if cr < 60 && cg < 60 && cb < 60 {
                    black_px += 1;
                }
                if cr > 180 && cg < 80 && cb < 80 {
                    red_px += 1;
                }
            }
        }
        assert!(
            black_px > 100,
            "expected black placeholder text ink on Mission 77 row, got {black_px}px"
        );
        assert_eq!(
            red_px, 0,
            "Mission 77 placeholder must render BLACK (EditText 1196), got {red_px} red px"
        );
    }

    #[test]
    fn record_only_matches_full_recording_and_skips_pixels() {
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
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
        let save = hs_core::Save {
            lastver: 122.0,
            level: 137.0,
            hasxbadge: true,
            ..hs_core::Save::default()
        };
        for panel in panels {
            let mut sim = Sim::new(save.clone());
            sim.phase = Phase::Menu;
            sim.intro_page = 1;
            let mut fb_full = Framebuffer::new();
            fb_full.start_recording();
            let mut zones = Vec::new();
            r.render_into(&sim, &pack, panel, 0, &mut fb_full, &mut zones);
            let cmds_full = fb_full.take_commands().expect("recording active");

            let mut fb_ro = Framebuffer::new();
            fb_ro.start_recording_only();
            r.render_into(&sim, &pack, panel, 0, &mut fb_ro, &mut zones);
            assert!(
                fb_ro.recording_only(),
                "{panel:?}: record-only active during pass"
            );
            let cmds_ro = fb_ro.take_commands().expect("recording active");
            assert!(
                !fb_ro.recording_only(),
                "{panel:?}: flag cleared after take"
            );
            assert_eq!(
                cmds_ro.len(),
                cmds_full.len(),
                "{panel:?}: command count differs"
            );
            for (i, (a, b)) in cmds_ro.iter().zip(cmds_full.iter()).enumerate() {
                assert_eq!(a, b, "{panel:?}: command {i} differs");
            }
            assert!(
                fb_ro.pixels.iter().all(|&v| v == 0),
                "{panel:?}: record-only must not write pixels"
            );
            assert_eq!(
                fb_ro.dirty_band(),
                None,
                "{panel:?}: record-only must not mark dirty"
            );
        }
    }

    #[test]
    fn record_only_combat_and_effect_detection() {
        use crate::vector::DrawCmd;
        use hs_core::entities::Monster;
        fn mk_monster(id: u64, link: &'static str, x: f64, y: f64, fx: i32, scale: f64) -> Monster {
            Monster {
                id,
                slot: 0,
                x,
                y,
                hp: 1000.0,
                hpx: 1000.0,
                kb: 0.0,
                xvel: 0.0,
                xvela: 0.0,
                xp: 0.0,
                fx,
                link,
                hurt: 0,
                recoil: 0,
                kbdist: 0.0,
                kbdistp: 0.0,
                kbdx: 0.0,
                bossres: None,
                elite: false,
                alpha: 100.0,
                scale,
                anim_frame: 0,
                snail_frozen: false,
                dims_w: 0.0,
                dims_h: 0.0,
                dims_ox: 0.0,
                dims_oy: 0.0,
                mask_idx: None,
                mask_frames: None,
            }
        }
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut sim = Sim::new(hs_core::Save::default());
        sim.save.quality = hs_core::save::QUAL_NEW;
        sim.phase = Phase::Combat;
        sim.save.missionid = "90".into();
        sim.monsters = vec![
            mk_monster(1, "truezakum", 520.0, 240.0, 1, 0.5),
            mk_monster(2, "gm", 180.0, 240.0, 1, 1.0),
            mk_monster(3, "greensnail", 300.0, 240.0, 2, 1.0),
        ];
        let mut fb_full = Framebuffer::new();
        fb_full.start_recording();
        let mut zones = Vec::new();
        r.render_into(&sim, &pack, Panel::Menu, 0, &mut fb_full, &mut zones);
        let cmds_full = fb_full.take_commands().expect("recording active");
        // Tinted non-vector monster must emit a vector cxform Image command.
        assert!(
            cmds_full.iter().any(|c| matches!(
                c,
                DrawCmd::Image {
                    cxform: Some(_),
                    ..
                }
            )),
            "expected cxform Image for tinted monster"
        );
        assert!(
            cmds_full.iter().all(|c| c.raster_effect_rect().is_none()),
            "tinted monster frames must replay without CPU-raster fallback"
        );

        let mut fb_ro = Framebuffer::new();
        fb_ro.start_recording_only();
        r.render_into(&sim, &pack, Panel::Menu, 0, &mut fb_ro, &mut zones);
        let cmds_ro = fb_ro.take_commands().expect("recording active");
        assert_eq!(cmds_ro, cmds_full, "combat record-only stream differs");
        assert!(
            fb_ro.pixels.iter().all(|&v| v == 0),
            "record-only wrote pixels"
        );
    }

    #[test]
    fn record_only_skill_popup_and_state_restore() {
        let pack = AssetPack::load();
        let sim = Sim::new(hs_core::Save::default());
        let mut r_mouse = Renderer::new(&pack);
        r_mouse.mouse = (48.0, 68.0);
        let mut fb_full = Framebuffer::new();
        fb_full.start_recording();
        let mut zones = Vec::new();
        r_mouse.render_into(&sim, &pack, Panel::Skills, 0, &mut fb_full, &mut zones);
        let cmds_full = fb_full.take_commands().expect("recording active");
        let mut fb_ro = Framebuffer::new();
        fb_ro.start_recording_only();
        r_mouse.render_into(&sim, &pack, Panel::Skills, 0, &mut fb_ro, &mut zones);
        let cmds_ro = fb_ro.take_commands().expect("recording active");
        assert_eq!(cmds_ro, cmds_full, "skill popup record-only stream differs");
        assert!(
            fb_ro.pixels.iter().all(|&v| v == 0),
            "record-only popup wrote pixels"
        );

        // Snapshot/restore: a record-only pass + restore + raster pass must
        // produce the exact same pixels as a single raster pass.
        let mut save = hs_core::Save {
            lastver: 122.0,
            level: 137.0,
            ..hs_core::Save::default()
        };
        save.mesos = 123456.0;
        let sim = Sim::new(save);
        let r1 = Renderer::new(&pack);
        let mut fb_ref = Framebuffer::new();
        r1.render_into(&sim, &pack, Panel::Options, 0, &mut fb_ref, &mut zones);
        let r2 = Renderer::new(&pack);
        let state = r2.snapshot_state();
        let mut fb_replay = Framebuffer::new();
        fb_replay.start_recording_only();
        r2.render_into(&sim, &pack, Panel::Options, 0, &mut fb_replay, &mut zones);
        let _ = fb_replay.take_commands();
        r2.restore_state(state);
        r2.render_into(&sim, &pack, Panel::Options, 0, &mut fb_replay, &mut zones);
        assert_eq!(
            fb_replay.pixels, fb_ref.pixels,
            "restore+re-render pixels differ"
        );
    }

    #[test]
    fn glyph_cache_reuses_entries_across_integer_translation() {
        let pack = AssetPack::load();
        let r = Renderer::new(&pack);
        let mut a = Framebuffer::new();
        r.draw_layout_line_baseline(
            &mut a,
            FontSlot::Regular,
            10.5,
            30.5,
            16.0,
            [0, 0, 0],
            "M",
            1.0,
        );
        let first = r.glyph_cache_len();
        assert_eq!(first, 1, "expected one cached glyph entry");
        let mut b = Framebuffer::new();
        r.draw_layout_line_baseline(
            &mut b,
            FontSlot::Regular,
            110.5,
            130.5,
            16.0,
            [0, 0, 0],
            "M",
            1.0,
        );
        assert_eq!(
            r.glyph_cache_len(),
            first,
            "integer-shifted text must reuse relative-origin glyph entries"
        );
        let mut ink = 0usize;
        for y in 0..50u32 {
            for x in 0..40u32 {
                let ia = ((y * 640 + x) * 4) as usize;
                let ib = (((y + 100) * 640 + (x + 100)) * 4) as usize;
                if a.pixels[ia..ia + 4] != [0, 0, 0, 0] {
                    ink += 1;
                }
                assert_eq!(
                    &a.pixels[ia..ia + 4],
                    &b.pixels[ib..ib + 4],
                    "translated glyph pixel ({x},{y})"
                );
            }
        }
        assert!(ink > 30, "expected rendered ink, got {ink}");
    }
}
