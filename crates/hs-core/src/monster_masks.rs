//! Exact-shape monster hit masks (alpha>20 per packed frame), generated from assets/pack/atlas.png.
//! Binary: u32 links; link: u8 namelen, name, u8 nframes; frame: i32 w,h,ox20,oy20 (twips), u32 off, u32 len; then bit rows (MSB first).
use std::sync::OnceLock;

struct Entry {
    name: &'static str,
    frames: Vec<MaskFrame>,
}
static INDEX: OnceLock<Vec<Entry>> = OnceLock::new();
static DATA_OFF: OnceLock<usize> = OnceLock::new();
static BLOB: &[u8] = include_bytes!("monster_masks.bin");

fn index() -> &'static [Entry] {
    INDEX.get_or_init(|| {
        // Fallible parse (cont634): the blob is compile-time embedded and
        // generator-verified, but never panic on malformed bytes - an empty
        // index makes mask_hit return false (arrows pass through) instead.
        let b = BLOB;
        let mut p = 0usize;
        fn rd32(b: &[u8], p: &mut usize) -> Option<u32> {
            let v = u32::from_le_bytes(b.get(*p..*p + 4)?.try_into().ok()?);
            *p += 4;
            Some(v)
        }
        let mut parse = || -> Option<(Vec<Entry>, usize)> {
            let n = rd32(b, &mut p)? as usize;
            let mut v = Vec::new();
            for _ in 0..n {
                let nl = *b.get(p)? as usize;
                p += 1;
                let name = std::str::from_utf8(b.get(p..p + nl)?).ok()?;
                p += nl;
                let nf = *b.get(p)? as usize;
                p += 1;
                let mut frames = Vec::new();
                for _ in 0..nf {
                    let w = rd32(b, &mut p)? as i32;
                    let h = rd32(b, &mut p)? as i32;
                    let ox = rd32(b, &mut p)? as i32;
                    let oy = rd32(b, &mut p)? as i32;
                    let off = rd32(b, &mut p)? as usize;
                    let len = rd32(b, &mut p)? as usize;
                    frames.push((w, h, ox, oy, off, len));
                }
                v.push(Entry { name, frames });
            }
            Some((v, p))
        };
        match parse() {
            Some((v, end)) => {
                let _ = DATA_OFF.set(end);
                v
            }
            None => Vec::new(),
        }
    })
}

/// Dense mask entry index for a monster link (cached on Monster).
pub fn mask_entry_index(link: &str) -> Option<usize> {
    // cont686 H11: dense entry index cached on Monster at spawn; avoids the
    // per-pixel linear name scan in mask_hit.
    index().iter().position(|e| e.name == link)
}

/// One frame of a monster's alpha mask (twips origin + bitpacked rows).
pub type MaskFrame = (i32, i32, i32, i32, usize, usize);

/// Mask frames for a dense entry index.
pub fn mask_frames(entry: Option<usize>) -> Option<&'static [MaskFrame]> {
    let e = index().get(entry?)?;
    if e.frames.is_empty() {
        None
    } else {
        Some(&e.frames)
    }
}

/// cont789 NEW-16a: hit test against a pre-resolved frames slice (skips the
/// per-pixel index().get + DATA_OFF OnceLock atomics of mask_hit_indexed).
/// Identical arithmetic/bit test to mask_hit_indexed.
pub fn mask_hit_frames(frames: &[MaskFrame], frame: usize, lx: f64, ly: f64) -> bool {
    let (w, h, ox20, oy20, off, _len) = frames[frame.min(frames.len() - 1)];
    let xi = (((lx * 20.0) + 1e-9) as i32 + ox20).div_euclid(20);
    let yi = (((ly * 20.0) + 1e-9) as i32 + oy20).div_euclid(20);
    if xi < 0 || yi < 0 || xi >= w || yi >= h {
        return false;
    }
    let rowb = ((w + 7) / 8) as usize;
    let idx = *DATA_OFF.get().unwrap_or(&0) + off + (yi as usize) * rowb + ((xi as usize) >> 3);
    if idx >= BLOB.len() {
        return false;
    }
    BLOB[idx] & (0x80u8 >> ((xi as usize) & 7)) != 0
}

/// Point-in-mask test by dense entry index (lx,ly rel registration).
pub fn mask_hit_indexed(entry: Option<usize>, frame: usize, lx: f64, ly: f64) -> bool {
    let Some(entry) = entry else { return false };
    let Some(e) = index().get(entry) else {
        return false;
    };
    if e.frames.is_empty() {
        return false;
    }
    let (w, h, ox20, oy20, off, len) = e.frames[frame.min(e.frames.len() - 1)];
    let xi = (((lx * 20.0) + 1e-9) as i32 + ox20).div_euclid(20);
    let yi = (((ly * 20.0) + 1e-9) as i32 + oy20).div_euclid(20);
    if xi < 0 || yi < 0 || xi >= w || yi >= h {
        return false;
    }
    let rowb = ((w + 7) / 8) as usize;
    let idx = *DATA_OFF.get().unwrap_or(&0) + off + (yi as usize) * rowb + ((xi as usize) >> 3);
    if idx >= BLOB.len() {
        return false;
    }
    let _ = len;
    BLOB[idx] & (0x80u8 >> ((xi as usize) & 7)) != 0
}

/// Point-in-mask test by frames slice (lx,ly rel registration origin).
pub fn mask_hit(link: &str, frame: usize, lx: f64, ly: f64) -> bool {
    // lx,ly: sprite-local px rel to SWF registration origin (0,0), x right, y down, unscaled.
    mask_hit_indexed(mask_entry_index(link), frame, lx, ly)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mask_shape_sanity() {
        let mut hits = 0;
        let mut total = 0;
        for xi in 0..43 {
            for yi in 0..33 {
                total += 1;
                if mask_hit("greensnail", 0, xi as f64, yi as f64 - 7.0) {
                    hits += 1;
                }
            }
        }
        assert!(
            hits > total / 4,
            "greensnail mask too sparse: {hits}/{total}"
        );
        assert!(!mask_hit("greensnail", 0, -50.0, -50.0));
        assert!(!mask_hit("greensnail", 0, 500.0, 500.0));
        assert!(!mask_hit("nonexistent", 0, 0.0, 0.0));
    }

    #[test]
    fn entry_index_roundtrip() {
        // cont924 cycle6: mask_entry_index must resolve the same dense
        // entry mask_hit uses (index consistency between APIs).
        let idx = mask_entry_index("greensnail").expect("greensnail in mask index");
        let frames = mask_frames(Some(idx)).expect("frames for entry");
        assert!(!frames.is_empty());
        assert_eq!(mask_entry_index("no_such_monster_xyz"), None);
        // indexed hit agrees with named hit on a coarse grid.
        for xi in (0..43).step_by(7) {
            for yi in (0..33).step_by(7) {
                let named = mask_hit("greensnail", 0, xi as f64, yi as f64 - 7.0);
                let indexed = mask_hit_indexed(Some(idx), 0, xi as f64, yi as f64 - 7.0);
                assert_eq!(named, indexed, "index mismatch at ({xi},{yi})");
            }
        }
    }
}
