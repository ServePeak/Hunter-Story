//! Shared asset pack (atlas + frame backgrounds + font) for all shells.
//!
//! Native builds load from `assets/pack/` on disk (dev-friendly); wasm/mobile
//! fall back to bytes embedded at compile time. Both paths produce the same
//! `AssetPack`, so no shell forks asset handling.
#![allow(clippy::all)]

use std::collections::HashMap;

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

#[derive(Clone, Debug)]
pub struct AssetPack {
    pub atlas: Vec<u8>, // RGBA8, atlas_w * atlas_h * 4
    pub atlas_w: u32,
    pub atlas_h: u32,
    pub rects: HashMap<String, Vec<Rect>>,
    pub frames: Vec<Vec<u8>>, // index 0 = frame_1, each 640*300*4 RGBA
    pub font: Vec<u8>,
    pub font_bold: Vec<u8>,
    pub font_bold_sub: Vec<u8>,
    pub font_full: Vec<u8>,
}

pub const FRAME_W: u32 = 640;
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

pub fn decode_png(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut dec = png::Decoder::new(bytes);
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut rdr = dec.read_info().ok()?;
    let mut buf = vec![0u8; rdr.output_buffer_size()];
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

fn build(atlas_png: &[u8], manifest_json: &[u8], frame_pngs: &[&[u8]], font: &[u8], font_bold: &[u8], font_full: &[u8], font_bold_sub: &[u8]) -> AssetPack {
    let (atlas, aw, ah) = decode_png(atlas_png).expect("atlas.png decode");
    let man: Manifest = serde_json::from_slice(manifest_json).expect("manifest.json parse");
    let mut rects: HashMap<String, Vec<Rect>> = HashMap::new();
    for (name, list) in man.sprites {
        let mut v: Vec<Rect> = list
            .into_iter()
            .map(|r| Rect { x: r.x, y: r.y, w: r.w, h: r.h, frame: r.frame, ox: r.ox, oy: r.oy })
            .collect();
        v.sort_by_key(|r| r.frame);
        rects.insert(name, v);
    }
    let frames: Vec<Vec<u8>> = frame_pngs
        .iter()
        .map(|b| {
            let (px, w, h) = decode_png(b).expect("frame png decode");
            debug_assert_eq!((w, h), (FRAME_W, FRAME_H));
            px
        })
        .collect();
    AssetPack {
        atlas,
        atlas_w: aw.max(man.w),
        atlas_h: ah.max(man.h),
        rects,
        frames,
        font: font.to_vec(),
        font_bold: font_bold.to_vec(),
        font_bold_sub: font_bold_sub.to_vec(),
        font_full: font_full.to_vec(),
    }
}

impl AssetPack {
    /// Frame number is 1-based (SWF main-timeline frame).
    pub fn frame(&self, n: usize) -> Option<&[u8]> {
        if n == 0 {
            return None;
        }
        self.frames.get(n - 1).map(|v| v.as_slice())
    }

    pub fn rect(&self, name: &str, frame_idx: usize) -> Option<Rect> {
        let list = self.rects.get(name)?;
        if list.is_empty() {
            return None;
        }
        let i = frame_idx.min(list.len() - 1);
        Some(list[i])
    }

    pub fn frame_count(&self, name: &str) -> usize {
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
        let atlas_png = read("atlas.png")?;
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
        Some(build(&atlas_png, &manifest_json, &refs, &font, &font_bold, &font_full, &font_bold_sub))
    }

    fn embedded() -> AssetPack {
        build(
            include_bytes!("../../../assets/pack/atlas.png"),
            include_bytes!("../../../assets/pack/manifest.json"),
            &[
                include_bytes!("../../../assets/pack/frame_1.png"),
                include_bytes!("../../../assets/pack/frame_2.png"),
                include_bytes!("../../../assets/pack/frame_3.png"),
                include_bytes!("../../../assets/pack/frame_4.png"),
                include_bytes!("../../../assets/pack/frame_5.png"),
                include_bytes!("../../../assets/pack/frame_6.png"),
                include_bytes!("../../../assets/pack/frame_7.png"),
                include_bytes!("../../../assets/pack/frame_8.png"),
                include_bytes!("../../../assets/pack/frame_9.png"),
                include_bytes!("../../../assets/pack/frame_10.png"),
                include_bytes!("../../../assets/pack/frame_11.png"),
                include_bytes!("../../../assets/pack/frame_12.png"),
                include_bytes!("../../../assets/pack/frame_13.png"),
                include_bytes!("../../../assets/pack/frame_14.png"),
                include_bytes!("../../../assets/pack/frame_15.png"),
                include_bytes!("../../../assets/pack/frame_16.png"),
                include_bytes!("../../../assets/pack/frame_17.png"),
            ],
            include_bytes!("../../../assets/pack/arial.ttf"),
            include_bytes!("../../../assets/pack/arial_bold.ttf"),
            include_bytes!("../../../assets/pack/arial_full.ttf"),
            include_bytes!("../../../assets/pack/arial_bold_sub.ttf"),
        )
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn pack_dir() -> Option<std::path::PathBuf> {
    if let Ok(d) = std::env::var("HS_ASSET_DIR") {
        let p = std::path::PathBuf::from(d);
        if p.join("atlas.png").exists() {
            return Some(p);
        }
    }
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("assets/pack"));
    }
    // Compile-time workspace location (dev runs).
    candidates.push(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/pack"),
    );
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("assets/pack"));
            candidates.push(dir.join("../assets/pack"));
            candidates.push(dir.join("../../assets/pack"));
        }
        // macOS .app: Contents/MacOS/hs-app -> Contents/Resources/assets/pack
        if let Some(mac_os) = exe.parent() {
            if mac_os.file_name().map(|n| n == "MacOS").unwrap_or(false) {
                candidates.push(mac_os.join("../Resources/assets/pack"));
                candidates.push(mac_os.join("../Resources/pack"));
            }
        }
    }
    candidates.into_iter().find(|p| p.join("atlas.png").exists())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn embedded_pack_loads() {
        let p = AssetPack::embedded();
        assert!(p.atlas_w >= 2048 && p.atlas_h > 0);
        assert_eq!(p.atlas.len(), (p.atlas_w * p.atlas_h * 4) as usize);
        assert_eq!(p.frames.len(), 17);
        assert_eq!(p.frames[1].len(), (FRAME_W * FRAME_H * 4) as usize);
        assert!(p.rects.contains_key("hunter"));
        assert!(p.rects.contains_key("arrow"));
        assert!(p.rects.contains_key("truezakum"));
        assert!(p.frame_count("hunter") >= 1);
        assert!(!p.font.is_empty());
    }
}
