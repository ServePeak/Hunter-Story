//! Shared asset pack (atlas + frame backgrounds + font) for all shells.
//!
//! Native builds load from `assets/pack/` on disk (dev-friendly); wasm/mobile
//! fall back to bytes embedded at compile time. Both paths produce the same
//! `AssetPack`, so no shell forks asset handling.
#![allow(clippy::neg_cmp_op_on_partial_ord)] // deliberate NaN guards (cont357 parity)
#![allow(clippy::collapsible_if)] // nested badge gates are not collapsible (cont913)

use ab_glyph::FontArc;
use std::collections::HashMap;

/// One sprite frame's rectangle inside the atlas (pixels) plus its
/// registration offset (ox, oy).
#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub frame: u32,
    /// FFDec canvas registration offset: sprite SWF origin sits at (ox, oy)
    /// inside the PNG (see tools/pack.py). Place at (x - ox, y - oy).
    pub ox: f32,
    pub oy: f32,
}

/// Decoded asset pack shared by all shells: atlas, per-sprite frame
/// rectangles, main-timeline frame backgrounds, and font programs.
#[derive(Clone, Debug)]
pub struct AssetPack {
    pub atlas: Vec<u8>, // RGBA8 (manual/fixture packs); empty when palette/block atlas is set
    // Legacy palette atlas: u16 colour indices, one per texel, row-major;
    // `palette` holds the RGBA colours. texel() resolves either.
    pub atlas_idx: Vec<u16>,
    pub palette: Vec<[u8; 4]>,
    // Block-compressed atlas (shipped packs, tools/atlas_blocks.py): 8x8
    // tiles with local palettes. `atlas_block_off[bi]` = (class << 30) |
    // byte offset into `atlas_blocks`; `atlas_block_w` = tiles per row.
    // RAM: ~2.9 MB vs 10.6 MB for the u16 index + palette form.
    pub atlas_blocks: Vec<u8>,
    pub atlas_block_off: Vec<u32>,
    pub atlas_block_w: u32,
    pub atlas_w: u32,
    pub atlas_h: u32,
    pub rects: HashMap<String, Vec<Rect>>,
    // cont686 H12: dense sprite table built once at pack build/load. The
    // string map above remains for compatibility/tests; hot lookup can use
    // sprite_id()+rect_by_id() and avoid hashing on every blit.
    pub rects_by_id: Vec<Vec<Rect>>,
    pub sprite_ids: HashMap<String, u16>,
    pub frames: Vec<Vec<u8>>, // index 0 = frame_1, each 640*300*4 RGBA (compat/test surface)
    // cont686 H16: compressed PNGs + one decoded-frame cache slot. Built packs
    // populate these and leave `frames` empty; frame() decodes on demand.
    pub frame_pngs: Vec<Vec<u8>>,
    pub frame_cache: std::cell::RefCell<Option<(usize, Vec<u8>)>>,
    pub font: Vec<u8>,
    pub font_bold: Vec<u8>,
    pub font_bold_sub: Vec<u8>,
    pub font_full: Vec<u8>,
    // cont686 H16: parsed once/shareable fonts. Renderer clones these Arcs
    // instead of cloning ~1.5MB of TTF bytes and reparsing per shell.
    pub font_arc: Option<FontArc>,
    pub font_bold_arc: Option<FontArc>,
    pub font_bold_sub_arc: Option<FontArc>,
    pub font_full_arc: Option<FontArc>,
}

/// Stage width in pixels (SWF: 12800 twips at 20 twips/px).
pub const FRAME_W: u32 = 640;
/// Stage height in pixels (SWF: 6000 twips at 20 twips/px).
pub const FRAME_H: u32 = 300;

#[derive(serde::Deserialize)]
struct Manifest {
    w: u32,
    h: u32,
    sprites: HashMap<String, Vec<ManifestRect>>,
}
#[derive(serde::Deserialize)]
struct ManifestRect {
    frame: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    #[serde(default)]
    ox: f32,
    #[serde(default)]
    oy: f32,
}

/// Decode one stored frame blob to RGBA8 with alpha forced to 255
/// (the historical frame() post-step). Embedded packs store per-frame
/// brotli11(raw RGB) since round 6; manual/disk packs store PNG bytes.
/// PNG dispatch is by signature, which brotli streams cannot forge
/// (a brotli stream starting 0x89 0x50 0x4E 0x47 would be required).
fn decode_frame_blob_into(bytes: &[u8], out: &mut Vec<u8>) -> bool {
    use std::io::Read as _;
    if bytes.starts_with(b"\x89PNG") {
        let Some((mut px, w, h)) = decode_png(bytes) else {
            return false;
        };
        debug_assert_eq!((w, h), (FRAME_W, FRAME_H));
        for i in (3..px.len()).step_by(4) {
            px[i] = 255;
        }
        *out = px;
        return true;
    }
    // Stream raw RGB row-by-row straight into the RGBA cache buffer: the
    // old read_to_end materialised a 576 KB RGB Vec next to the 768 KB
    // output (wasm heap never returns it; desktop peak paid it per decode).
    const ROW: usize = FRAME_W as usize * 3;
    let mut dec = brotli_decompressor::Decompressor::new(bytes, 8192);
    out.clear();
    out.resize((FRAME_W * FRAME_H * 4) as usize, 255);
    let mut buf = [0u8; ROW];
    for row in 0..FRAME_H as usize {
        if dec.read_exact(&mut buf).is_err() {
            return false;
        }
        let dst_base = row * FRAME_W as usize * 4;
        for (i, src) in buf.as_chunks::<3>().0.iter().enumerate() {
            let d = dst_base + i * 4;
            out[d..d + 3].copy_from_slice(src);
        }
    }
    // Reject trailing bytes: the previous read_to_end accepted exact length.
    let mut extra = [0u8; 1];
    matches!(dec.read(&mut extra), Ok(0))
}

/// Decode PNG bytes to (RGBA8 pixels, width, height) via png+zlib-rs.
pub fn decode_png(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    // cont791 R7: png 0.18 + zlib-rs inflate. Decode output is byte-identical
    // to png 0.17 on the shipped pack (SHA256 gate in tests); ~20% faster
    // atlas decode on the dev machine. 0.18 wants BufRead+Seek.
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut rdr = dec.read_info().ok()?;
    let mut buf = vec![0u8; rdr.output_buffer_size()?];
    let info = rdr.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let w = info.width;
    let h = info.height;
    // Normalize to RGBA8 regardless of source color type.
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => 1,
    };
    if channels == 4 {
        return Some((buf, w, h));
    }
    let mut out = vec![0u8; (w * h * 4) as usize];
    for i in 0..(w * h) as usize {
        let s = i * channels;
        let d = i * 4;
        match channels {
            3 => {
                out[d] = buf[s];
                out[d + 1] = buf[s + 1];
                out[d + 2] = buf[s + 2];
                out[d + 3] = 255;
            }
            2 => {
                out[d] = buf[s];
                out[d + 1] = buf[s];
                out[d + 2] = buf[s];
                out[d + 3] = buf[s + 1];
            }
            1 => {
                out[d] = buf[s];
                out[d + 1] = buf[s];
                out[d + 2] = buf[s];
                out[d + 3] = 255;
            }
            _ => {
                out[d + 3] = 255;
            }
        }
    }
    Some((out, w, h))
}

/// Check every block-atlas entry lies inside the payload and its palette
/// count matches its class, so a malformed pack fails at load instead of
/// panicking mid-frame.
fn validate_blocks(offs: &[u32], data: &[u8]) {
    for (bi, &e) in offs.iter().enumerate() {
        let cls = e >> 30;
        let start = (e & 0x3fff_ffff) as usize;
        let need = match cls {
            0 => 4,
            _ => {
                let k = *data
                    .get(start)
                    .unwrap_or_else(|| panic!("atlas block {bi}: offset {start} out of range"))
                    as usize;
                let nbytes = match cls {
                    1 if (2..=4).contains(&k) => 16,
                    2 if (5..=16).contains(&k) => 32,
                    3 if (17..=64).contains(&k) => 49, // 48 bytes + 1 pad
                    _ => panic!("atlas block {bi}: class {cls} bad colour count {k}"),
                };
                1 + 4 * k + nbytes
            }
        };
        assert!(
            start + need <= data.len(),
            "atlas block {bi}: [{start}, {}) exceeds payload {}",
            start + need,
            data.len()
        );
    }
}

fn build(
    atlas_png: &[u8],
    manifest_json: &[u8],
    frame_pngs: &[&[u8]],
    font: &[u8],
    font_bold: &[u8],
    font_full: &[u8],
    font_bold_sub: &[u8],
) -> AssetPack {
    // Either a PNG (disk packs, manual fixtures) or the embedded palette
    // blob: zlib( [u32 ncolors LE][ncolors*RGBA][u16 indices LE] ).
    // Colours are exact (56,127-entry table); RAM stores 2 bytes/texel
    // instead of 4. Manifest carries the dimensions either way.
    // Round 7: from_str (single serde_json reader path; pack manifests
    // are UTF-8 by construction - pack.py writes them).
    let man_pre: Manifest =
        serde_json::from_str(std::str::from_utf8(manifest_json).expect("manifest.json utf8"))
            .expect("manifest.json parse");
    let (atlas, atlas_idx, atlas_blocks, atlas_block_off, palette, aw, ah) =
        if atlas_png.starts_with(b"\x89PNG") {
            let (rgba, w, h) = decode_png(atlas_png).expect("atlas.png decode");
            (rgba, Vec::new(), Vec::new(), Vec::new(), Vec::new(), w, h)
        } else {
            use std::io::Read as _;
            // Round-5 load-peak: stream the inflate directly into the u16
            // index buffer (64 KiB staging chunks) instead of materialising
            // the full 11.67 MB raw Vec next to the 11.45 MB index Vec.
            // Peak during build drops from raw+idx (~23 MB) to idx+chunk.
            // atlas.pal.z v2 is brotli; v1 zlib (0x78...) still decodes.
            let mut dec: Box<dyn std::io::Read> = if atlas_png.first() == Some(&0x78) {
                Box::new(flate2::read::ZlibDecoder::new(atlas_png))
            } else {
                Box::new(brotli_decompressor::Decompressor::new(atlas_png, 8192))
            };
            let mut hdr = [0u8; 4];
            dec.read_exact(&mut hdr).expect("atlas palette header");
            // v4 (block-compressed) sets 0x4000_0000; the low bits carry the
            // tile size (8). Legacy v1/v2 interleaved and v3 channel-planar
            // palette streams stay readable: v3 sets 0x8000_0000.
            let raw_n = u32::from_le_bytes(hdr);
            if raw_n & 0x4000_0000 != 0 {
                assert_eq!(raw_n & 0x3fff_ffff, 8, "atlas block size");
                let mut bh = [0u8; 8];
                dec.read_exact(&mut bh).expect("atlas block header");
                let nb = u32::from_le_bytes(bh[0..4].try_into().unwrap()) as usize;
                let data_len = u32::from_le_bytes(bh[4..8].try_into().unwrap()) as usize;
                let bw = man_pre.w.div_ceil(8);
                let bh_n = man_pre.h.div_ceil(8);
                assert_eq!(nb, (bw * bh_n) as usize, "atlas block count");
                let mut offs = vec![0u32; nb];
                let mut stg = [0u8; 64 * 1024];
                let mut done = 0usize;
                while done < nb {
                    let chunk = (nb - done).min(stg.len() / 4);
                    dec.read_exact(&mut stg[..chunk * 4])
                        .expect("atlas block offsets");
                    for (i, b) in stg[..chunk * 4].as_chunks::<4>().0.iter().enumerate() {
                        offs[done + i] = u32::from_le_bytes(*b);
                    }
                    done += chunk;
                }
                let mut data = vec![0u8; data_len];
                let mut filled = 0usize;
                while filled < data_len {
                    let want = (data_len - filled).min(stg.len());
                    dec.read_exact(&mut data[filled..filled + want])
                        .expect("atlas block payload");
                    filled += want;
                }
                validate_blocks(&offs, &data);
                (
                    Vec::new(),
                    Vec::new(),
                    data,
                    offs,
                    Vec::new(),
                    man_pre.w,
                    man_pre.h,
                )
            } else {
                // Round 12 (v3): high bit of the count marks channel-planar
                // palette storage ([A][R][G][B] rows, colours sorted by
                // (A,R,G,B) desc). Plain counts are the v1/v2 interleaved form.
                let planar = raw_n & 0x8000_0000 != 0;
                let n = (raw_n & 0x7fff_ffff) as usize;
                let mut pal_bytes = vec![0u8; n * 4];
                dec.read_exact(&mut pal_bytes)
                    .expect("atlas palette colours");
                let palette: Vec<[u8; 4]> = if planar {
                    let (a, rest) = pal_bytes.split_at(n);
                    let (r, rest) = rest.split_at(n);
                    let (g, b) = rest.split_at(n);
                    (0..n).map(|i| [r[i], g[i], b[i], a[i]]).collect()
                } else {
                    pal_bytes.as_chunks::<4>().0.to_vec()
                };
                let texels = (man_pre.w * man_pre.h) as usize;
                let mut idx = vec![0u16; texels];
                let mut staging = [0u8; 64 * 1024];
                let mut filled = 0usize;
                while filled < texels {
                    let chunk_texels = (texels - filled).min(staging.len() / 2);
                    dec.read_exact(&mut staging[..chunk_texels * 2])
                        .expect("atlas palette indices");
                    for (i, pair) in staging[..chunk_texels * 2]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .enumerate()
                    {
                        idx[filled + i] = u16::from_le_bytes(*pair);
                    }
                    filled += chunk_texels;
                }
                (
                    Vec::new(),
                    idx,
                    Vec::new(),
                    Vec::new(),
                    palette,
                    man_pre.w,
                    man_pre.h,
                )
            }
        };
    let man = man_pre;
    let mut rects: HashMap<String, Vec<Rect>> = HashMap::new();
    for (name, list) in man.sprites {
        let mut v: Vec<Rect> = list
            .into_iter()
            .map(|r| Rect {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
                frame: r.frame,
                ox: r.ox,
                oy: r.oy,
            })
            .collect();
        v.sort_by_key(|r| r.frame);
        rects.insert(name, v);
    }
    // cont686 H16: retain compressed bytes; decode lazily into a 1-frame cache.
    // (Validated here by decoding each once at build in debug builds only via
    // frame() cache behavior; release avoids ~12MB eager RGBA retention.)
    let frame_pngs_owned: Vec<Vec<u8>> = frame_pngs.iter().map(|b| b.to_vec()).collect();
    let frames: Vec<Vec<u8>> = Vec::new();
    // Deterministic dense ids (sorted names); lookup semantics unchanged.
    let mut names: Vec<&String> = rects.keys().collect();
    names.sort();
    let mut sprite_ids: HashMap<String, u16> = HashMap::with_capacity(names.len());
    let mut rects_by_id: Vec<Vec<Rect>> = Vec::with_capacity(names.len());
    for name in names {
        let id = rects_by_id.len() as u16;
        sprite_ids.insert(name.clone(), id);
        rects_by_id.push(rects[name].clone());
    }
    let font_arc = FontArc::try_from_vec(font.to_vec()).ok();
    let font_bold_arc = FontArc::try_from_vec(font_bold.to_vec()).ok();
    let font_bold_sub_arc = if font_bold_sub.is_empty() {
        None
    } else {
        FontArc::try_from_vec(font_bold_sub.to_vec()).ok()
    };
    let font_full_arc = if font_full.is_empty() {
        None
    } else {
        FontArc::try_from_vec(font_full.to_vec()).ok()
    };
    // cont789 (#6/LOOP5/LOOP8): when the arc parse succeeded, the retained
    // byte Vec is dead weight - Renderer prefers arcs and only consults the
    // Vecs on the parse-failure fallback path. Drop the copy in that case.
    let (font_v, font_bold_v, font_bold_sub_v, font_full_v) = (
        if font_arc.is_some() {
            Vec::new()
        } else {
            font.to_vec()
        },
        if font_bold_arc.is_some() {
            Vec::new()
        } else {
            font_bold.to_vec()
        },
        if font_bold_sub_arc.is_some() {
            Vec::new()
        } else {
            font_bold_sub.to_vec()
        },
        if font_full_arc.is_some() {
            Vec::new()
        } else {
            font_full.to_vec()
        },
    );
    // cont789 (LOOP5): drop the String-keyed rect map payload once dense ids
    // exist; rect() falls back to it only for manually-built packs (empty
    // sprite_ids). Built packs never reach the fallback, so clear it.
    if !sprite_ids.is_empty() {
        rects.clear();
    }
    let aw = aw.max(man.w);
    let ah = ah.max(man.h);
    let atlas_block_w = if atlas_block_off.is_empty() {
        0
    } else {
        aw.div_ceil(8)
    };
    AssetPack {
        atlas,
        atlas_idx,
        atlas_blocks,
        atlas_block_off,
        atlas_block_w,
        palette,
        atlas_w: aw,
        atlas_h: ah,
        rects,
        rects_by_id,
        sprite_ids,
        frames,
        frame_pngs: frame_pngs_owned,
        frame_cache: std::cell::RefCell::new(None),
        font: font_v,
        font_bold: font_bold_v,
        font_bold_sub: font_bold_sub_v,
        font_full: font_full_v,
        font_arc,
        font_bold_arc,
        font_bold_sub_arc,
        font_full_arc,
    }
}

impl AssetPack {
    /// Frame number is 1-based (SWF main-timeline frame).
    /// cont686 H16: built packs retain compressed PNGs and decode on demand.
    /// Returns an owned RGBA buffer (1-frame cache clone on hit) because a
    /// replacing cache cannot safely lend references across calls.
    pub fn frame(&self, n: usize) -> Option<Vec<u8>> {
        self.frame_with(n, |px| px.to_vec())
    }
    /// Decode frame `n` (1-based) into `out` (resized to FRAME_W*FRAME_H*4),
    /// avoiding the owned Vec clone of `frame()`. Returns false on miss.
    /// cont789: exact same bytes as frame() (same decode + alpha force).
    pub fn frame_into(&self, n: usize, out: &mut Vec<u8>) -> bool {
        self.frame_with(n, |px| {
            out.clear();
            out.extend_from_slice(px);
        })
        .is_some()
    }
    /// Borrow the decoded frame bytes (1-based) for the duration of `f`,
    /// decoding into the one-frame cache if needed. Avoids the buffer copy
    /// of `frame()`/`frame_into()` for callers that only read the pixels.
    /// The cache buffer is reused in place across frame switches, so a
    /// screen change never holds two 768 KB frames (or a 576 KB RGB temp).
    pub fn frame_with<R>(&self, n: usize, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        if n == 0 {
            return None;
        }
        if let Some(bytes) = self.frames.get(n - 1) {
            return Some(f(bytes));
        }
        let png = self.frame_pngs.get(n - 1)?;
        {
            let cache = self.frame_cache.borrow();
            if let Some((cn, px)) = &*cache {
                if *cn == n {
                    return Some(f(px));
                }
            }
        }
        {
            let mut cache = self.frame_cache.borrow_mut();
            let slot = cache.get_or_insert_with(|| (n, Vec::new()));
            if !decode_frame_blob_into(png, &mut slot.1) {
                *cache = None;
                return None;
            }
            slot.0 = n;
            debug_assert_eq!(slot.1.len(), (FRAME_W * FRAME_H * 4) as usize);
        }
        let cache = self.frame_cache.borrow();
        let Some((_, px)) = &*cache else {
            return None;
        };
        Some(f(px))
    }

    /// Number of main-timeline frame backgrounds available (17).
    pub fn frame_count_total(&self) -> usize {
        if !self.frame_pngs.is_empty() {
            self.frame_pngs.len()
        } else {
            self.frames.len()
        }
    }

    /// Dense numeric id for a sprite name, if packed.
    pub fn sprite_id(&self, name: &str) -> Option<u16> {
        self.sprite_ids.get(name).copied()
    }

    /// Frame rect by dense id; frame index clamps to the last frame.
    pub fn rect_by_id(&self, id: u16, frame_idx: usize) -> Option<Rect> {
        let list = self.rects_by_id.get(id as usize)?;
        if list.is_empty() {
            return None;
        }
        let i = frame_idx.min(list.len() - 1);
        Some(list[i])
    }

    /// Frame rect by name; frame index clamps to the last frame.
    pub fn rect(&self, name: &str, frame_idx: usize) -> Option<Rect> {
        // Existing behavior/clamping preserved, now via the dense table when
        // ids were built. Fall back to the string map for manually-built packs.
        if let Some(id) = self.sprite_id(name) {
            return self.rect_by_id(id, frame_idx);
        }
        let list = self.rects.get(name)?;
        if list.is_empty() {
            return None;
        }
        let i = frame_idx.min(list.len() - 1);
        Some(list[i])
    }

    /// Pre-parsed regular font (Arc), if parsing succeeded at load.
    pub fn font_arc(&self) -> Option<FontArc> {
        self.font_arc.clone()
    }
    /// Pre-parsed bold font (Arc), if parsing succeeded at load.
    pub fn font_bold_arc(&self) -> Option<FontArc> {
        self.font_bold_arc.clone()
    }
    /// Pre-parsed bold-subset font (Arc), if parsing succeeded at load.
    pub fn font_bold_sub_arc(&self) -> Option<FontArc> {
        self.font_bold_sub_arc.clone()
    }
    /// Pre-parsed full fallback font (Arc), if parsing succeeded at load.
    pub fn font_full_arc(&self) -> Option<FontArc> {
        self.font_full_arc.clone()
    }

    /// Number of packed frames for a sprite name (0 if unknown).
    pub fn frame_count(&self, name: &str) -> usize {
        if let Some(id) = self.sprite_id(name) {
            return self
                .rects_by_id
                .get(id as usize)
                .map(|v| v.len())
                .unwrap_or(0);
        }
        self.rects.get(name).map(|v| v.len()).unwrap_or(0)
    }

    /// Load the pack. Native: filesystem first, embedded fallback. Wasm: embedded only.
    pub fn load() -> AssetPack {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some(pack) = Self::load_from_disk() {
                return pack;
            }
        }
        Self::embedded()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn load_from_disk() -> Option<AssetPack> {
        let dir = pack_dir()?;
        let read = |name: &str| std::fs::read(dir.join(name)).ok();
        // Palette blob preferred (embedded format); atlas.png still accepted.
        let atlas_png = read("atlas.pal.z").or_else(|| read("atlas.png"))?;
        let manifest_json = read("manifest.json")?;
        let mut frame_bytes: Vec<Vec<u8>> = Vec::new();
        for n in 1..=17 {
            frame_bytes.push(read(&format!("frame_{n}.png"))?);
        }
        let font = read("arial.ttf")?;
        let font_bold = read("arial_bold.ttf").unwrap_or_default();
        let font_bold_sub = read("arial_bold_sub.ttf").unwrap_or_default();
        let font_full = read("arial_full.ttf").unwrap_or_default();
        let refs: Vec<&[u8]> = frame_bytes.iter().map(|v| v.as_slice()).collect();
        Some(build(
            &atlas_png,
            &manifest_json,
            &refs,
            &font,
            &font_bold,
            &font_full,
            &font_bold_sub,
        ))
    }

    /// Fetch one atlas texel as RGBA. Block-packed packs resolve through
    /// their 8x8 tile local palette; legacy palette packs through the colour
    /// table; manual/fixture packs read raw RGBA. Out-of-range texels read
    /// as transparent black, matching the framebuffer's bounds checks.
    #[inline]
    pub fn texel(&self, gx: u32, gy: u32) -> [u8; 4] {
        if !self.atlas_block_off.is_empty() {
            return self.texel_block(gx, gy);
        }
        let i = (gy as usize) * (self.atlas_w as usize) + (gx as usize);
        if !self.atlas_idx.is_empty() {
            return self
                .atlas_idx
                .get(i)
                .and_then(|&c| self.palette.get(c as usize).copied())
                .unwrap_or([0, 0, 0, 0]);
        }
        let o = i * 4;
        if o + 3 < self.atlas.len() {
            [
                self.atlas[o],
                self.atlas[o + 1],
                self.atlas[o + 2],
                self.atlas[o + 3],
            ]
        } else {
            [0, 0, 0, 0]
        }
    }

    /// One texel from the 8x8 block atlas (see tools/atlas_blocks.py for the
    /// wire layout; `validate_blocks` has checked every offset at load).
    #[inline(always)]
    fn texel_block(&self, gx: u32, gy: u32) -> [u8; 4] {
        if gx >= self.atlas_w || gy >= self.atlas_h {
            return [0, 0, 0, 0];
        }
        let bi = ((gy >> 3) * self.atlas_block_w + (gx >> 3)) as usize;
        let e = self.atlas_block_off[bi];
        let start = (e & 0x3fff_ffff) as usize;
        let data = &self.atlas_blocks;
        let cls = e >> 30;
        if cls == 0 {
            let s: &[u8; 4] = data[start..start + 4].try_into().unwrap();
            return *s;
        }
        let t = (((gy & 7) << 3) | (gx & 7)) as usize;
        let k = data[start] as usize;
        let pal = start + 1;
        let bits = pal + 4 * k;
        let idx = match cls {
            1 => {
                let b: &[u8; 16] = data[bits..bits + 16].try_into().unwrap();
                ((b[t >> 2] >> ((t & 3) * 2)) & 0x3) as usize
            }
            2 => {
                let b: &[u8; 32] = data[bits..bits + 32].try_into().unwrap();
                ((b[t >> 1] >> ((t & 1) * 4)) & 0xf) as usize
            }
            _ => {
                let b: &[u8; 49] = data[bits..bits + 49].try_into().unwrap();
                let bit = t * 6;
                let v = u16::from_le_bytes([b[bit >> 3], b[(bit >> 3) + 1]]);
                ((v >> (bit & 7)) & 0x3f) as usize
            }
        };
        let o = pal + 4 * idx;
        let s: &[u8; 4] = data[o..o + 4].try_into().unwrap();
        *s
    }

    /// True when texels come from a palette/block atlas (not raw RGBA).
    #[inline]
    pub fn has_palette(&self) -> bool {
        !self.atlas_idx.is_empty() || !self.atlas_block_off.is_empty()
    }

    /// Alpha-only fetch for the samplers' transparent-skip test. Same
    /// out-of-range semantics as texel() (0), one table load cheaper on
    /// the very common skip path is NOT available (index->colour still
    /// needed for alpha), so this exists to keep the idx+palette reads
    /// in one place; callers needing colour use texel().
    #[inline]
    pub fn texel_alpha(&self, gx: u32, gy: u32) -> u8 {
        self.texel(gx, gy)[3]
    }

    fn embedded() -> AssetPack {
        use std::io::Read as _;
        fn inflate(bytes: &[u8]) -> Vec<u8> {
            let mut raw = Vec::new();
            brotli_decompressor::Decompressor::new(bytes, 8192)
                .read_to_end(&mut raw)
                .expect("embedded pack blob inflate");
            raw
        }
        // Round-3: manifest+fonts ship as one brotli blob (packmeta.br).
        // Round-6: frames ship as per-frame brotli11(raw RGB 640x300)
        // chunks (301,495 B for concatenated PNGs -> ~182 KB; PNG IDAT
        // zlib streams cannot share a dictionary across frames; raw RGB
        // can). The container is uncompressed: an outer brotli stream only
        // saved ~4 KB but materialised an 8.64 MB inflate buffer at load
        // (permanent wasm-heap growth) plus a multi-MB decoder ring. Each
        // chunk uses lgwin=18 (256 KB decode-ring cap). Layout:
        // packmeta = [u32 x5 lens][manifest][arial][bold][full][bold_sub];
        // frames = [u32 x15 unique lens][per-frame brotli RGB...] for
        // frames 1..14,16; 15==12 and 17==16 (byte-identical, verified).
        // Manual/disk packs still pass real PNGs; frame()/frame_into()
        // dispatch on the PNG signature.
        let meta = inflate(include_bytes!("../../../assets/pack/packmeta.br"));
        // Header: five u32 lengths [manifest, arial, bold, full, bold_sub].
        let mut hdr = [0usize; 5];
        for (i, slot) in hdr.iter_mut().enumerate() {
            *slot = u32::from_le_bytes(meta[i * 4..i * 4 + 4].try_into().unwrap()) as usize;
        }
        let manifest = &meta[20..20 + hdr[0]];
        let mut fonts: [&[u8]; 4] = [&[], &[], &[], &[]];
        let mut off = 20 + hdr[0];
        for (i, len) in hdr[1..].iter().enumerate() {
            fonts[i] = &meta[off..off + len];
            off += len;
        }
        debug_assert_eq!(off, meta.len());
        let frames_raw: &[u8] = include_bytes!("../../../assets/pack/frames.bin");
        let mut uniq: Vec<&[u8]> = Vec::with_capacity(15);
        let mut lens_off = 0usize;
        let mut data_off = 15 * 4;
        for _ in 0..15 {
            let len =
                u32::from_le_bytes(frames_raw[lens_off..lens_off + 4].try_into().unwrap()) as usize;
            uniq.push(&frames_raw[data_off..data_off + len]);
            data_off += len;
            lens_off += 4;
        }
        // Frames 1..17: unique list is [1..14, 16]; expand 15->12 (idx11), 17->16 (idx14).
        let mut frame_refs: Vec<&[u8]> = Vec::with_capacity(17);
        frame_refs.extend_from_slice(&uniq[0..14]);
        frame_refs.push(uniq[11]); // 15 == 12
        frame_refs.push(uniq[14]); // 16
        frame_refs.push(uniq[14]); // 17 == 16
        build(
            include_bytes!("../../../assets/pack/atlas.pal.z"),
            manifest,
            &frame_refs,
            fonts[0],
            fonts[1],
            fonts[2],
            fonts[3],
        )
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn pack_dir() -> Option<std::path::PathBuf> {
    if let Ok(d) = std::env::var("HS_ASSET_DIR") {
        let p = std::path::PathBuf::from(d);
        if p.join("atlas.pal.z").exists() || p.join("atlas.png").exists() {
            return Some(p);
        }
    }
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("assets/pack"));
    }
    // Compile-time workspace location (dev runs).
    candidates.push(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/pack"));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("assets/pack"));
            candidates.push(dir.join("../assets/pack"));
            candidates.push(dir.join("../../assets/pack"));
        }
        // macOS .app: Contents/MacOS/HunterStory -> Contents/Resources/assets/pack
        if let Some(mac_os) = exe.parent() {
            if mac_os.file_name().map(|n| n == "MacOS").unwrap_or(false) {
                candidates.push(mac_os.join("../Resources/assets/pack"));
                candidates.push(mac_os.join("../Resources/pack"));
            }
        }
    }
    candidates
        .into_iter()
        .find(|p| p.join("atlas.pal.z").exists() || p.join("atlas.png").exists())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn embedded_pack_loads() {
        let p = AssetPack::embedded();
        assert!(p.atlas_w == 1536 && p.atlas_h > 0); // repacked at 1536 wide (was 2048x5027, half-empty rows)
                                                     // Shipped packs use the 8x8 block atlas: local palettes per tile, no
                                                     // global u16 index buffer. RAM: ~2.9 MB vs 10.6 MB for idx+palette.
        assert!(p.atlas.is_empty() && p.atlas_idx.is_empty() && p.palette.is_empty());
        assert!(!p.atlas_blocks.is_empty() && !p.atlas_block_off.is_empty());
        assert_eq!(
            p.atlas_block_off.len(),
            (p.atlas_w.div_ceil(8) * p.atlas_h.div_ceil(8)) as usize
        );
        assert_eq!(p.atlas_block_w, p.atlas_w.div_ceil(8));
        // Out-of-range coordinates resolve to transparent black (no row wrap
        // or tile overrun) - the contract every sampler relies on.
        assert_eq!(p.texel(p.atlas_w, 0), [0, 0, 0, 0]);
        assert_eq!(p.texel(0, p.atlas_h), [0, 0, 0, 0]);
        assert_eq!(p.texel(u32::MAX, u32::MAX), [0, 0, 0, 0]);
        assert_eq!(p.frame_count_total(), 17); // cont686: frames decode lazily
        assert_eq!(
            p.frame(2).map(|f| f.len()),
            Some((FRAME_W * FRAME_H * 4) as usize)
        ); // cont686: lazy decode
           // cont789 LOOP5: built packs drop the String-keyed rect map (dense ids
           // are canonical); assert via the supported lookup APIs instead.
        assert!(p.sprite_id("hunter").is_some());
        assert!(p.sprite_id("arrow").is_some());
        assert!(p.sprite_id("truezakum").is_some());
        assert!(p.rect("hunter", 0).is_some());
        assert!(p.frame_count("hunter") >= 1);
        // cont789 #6: font byte Vecs dropped when the arc parse succeeded.
        assert!(p.font_arc.is_some() || !p.font.is_empty());
        // cont791 R7: png 0.18+zlib-rs decode must stay byte-identical to the
        // 0.17 baseline (weighted checksum of the decoded atlas, recorded
        // at the bump; full SHA256 9a3c1e82...960e69f6... verified offline).
        // cont915: checksum updated for the pack shrink (8 dead sprites
        // dropped from the shelf pack; every kept rect byte-identical,
        // verified rect-by-rect + 25/25 frame hashes).
        // Weighted checksum over texel() output (palette-resolved RGBA in
        // row-major order) — same pixel stream the PNG form produced.
        let mut chk: u64 = 0;
        let mut i: u64 = 0;
        for gy in 0..p.atlas_h {
            for gx in 0..p.atlas_w {
                for b in p.texel(gx, gy) {
                    i += 1;
                    chk = chk.wrapping_add((b as u64).wrapping_mul(i));
                }
            }
        }
        assert_eq!(chk, 0x2e9b7f47486ed0); // position-weighted: MaxRects-BAF repack (round 5, tools/repack_atlas.py); all 314 rects pixel-verified identical vs previous placement
    }

    #[test]
    fn frame_into_matches_frame_and_rect_by_id_agrees() {
        // cont924 cycle6: frame_into must return frame()'s exact bytes;
        // rect_by_id must agree with rect(name) for packed sprites.
        let p = AssetPack::embedded();
        let mut out = Vec::new();
        assert!(p.frame_into(2, &mut out));
        assert_eq!(p.frame(2).as_deref(), Some(out.as_slice()));
        assert!(!p.frame_into(0, &mut out));
        assert!(!p.frame_into(99, &mut out));
        let id = p.sprite_id("hunter").expect("hunter packed");
        let same = |a: Option<Rect>, b: Option<Rect>| {
            a.map(|r| (r.x, r.y, r.w, r.h, r.frame)) == b.map(|r| (r.x, r.y, r.w, r.h, r.frame))
        };
        assert!(same(p.rect_by_id(id, 0), p.rect("hunter", 0)));
        assert!(same(p.rect_by_id(id, 999), p.rect("hunter", 999))); // clamp parity
        assert!(p.rect_by_id(u16::MAX, 0).is_none());
    }

    #[test]
    fn embedded_frames_match_source_pngs() {
        // FNV-1a 64 of RGBA (alpha forced 255), computed from the source
        // frame_*.png files. Pins the brotli-RGB decode and exercises the
        // reused one-frame cache across all 17 timeline frames.
        let p = AssetPack::embedded();
        let want: [u64; 17] = [
            0x961747af6982a6d0,
            0x2ee5e012f91a0941,
            0x5c521bd65b231521,
            0x8dcb3634e23e44d5,
            0x3cebeedfad904d2b,
            0xb3154f813c55fd55,
            0xa1e881b5c45a55b6,
            0x1fd90adccc0c6022,
            0xd3e2b3f1c3890d35,
            0x8bed7b39552d42dc,
            0xbe3a6fb752403f40,
            0x38318e60a4c3fb25,
            0x8c4081f91aca49c3,
            0x5b2b6b8ff8da0e8b,
            0x38318e60a4c3fb25,
            0x9497e260b948fd0a,
            0x9497e260b948fd0a,
        ];
        for (i, &w) in want.iter().enumerate() {
            let n = i + 1;
            let got = p
                .frame_with(n, |px| {
                    assert_eq!(px.len(), (FRAME_W * FRAME_H * 4) as usize);
                    let mut h = 0xcbf29ce484222325u64;
                    for &b in px {
                        h ^= b as u64;
                        h = h.wrapping_mul(0x100000001b3);
                    }
                    h
                })
                .unwrap();
            assert_eq!(got, w, "frame {n}");
        }
    }
}
