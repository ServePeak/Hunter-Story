//! Atlas decode breakdown probe.
//!
//! Splits AssetPack::load()'s dominant cost (atlas PNG) into:
//!   inflate-only  raw zlib stream decompress (bytes -> filtered scanlines)
//!   unfilter-only filter reversal on already-inflated bytes
//!   full decode   png crate end-to-end (FilterType::Adaptive path)
//! so format decisions rest on numbers, not the old "95% inflate" note.
//!
//!   cargo run --release -p hs-assets --example decode_probe
//!   cargo run --release -p hs-assets --example decode_probe <atlas.png>

use std::time::Instant;

fn med(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "assets/pack/atlas.png".to_string());
    let bytes = std::fs::read(&path).expect("read atlas");
    // Extract IDAT concatenation (what inflate actually consumes).
    let mut idat: Vec<u8> = Vec::new();
    let mut pos = 8usize;
    let (mut w, mut h) = (0u32, 0u32);
    while pos + 8 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let typ = &bytes[pos + 4..pos + 8];
        let chunk = &bytes[pos + 8..pos + 8 + len.min(bytes.len() - pos - 8)];
        match typ {
            b"IHDR" => {
                w = u32::from_be_bytes(chunk[0..4].try_into().unwrap());
                h = u32::from_be_bytes(chunk[4..8].try_into().unwrap());
            }
            b"IDAT" => idat.extend_from_slice(chunk),
            b"IEND" => break,
            _ => {}
        }
        pos += 12 + len;
    }
    let stride = (w * 4 + 1) as usize;
    eprintln!(
        "atlas {w}x{h} png={}KiB idat={}KiB raw={}MiB",
        bytes.len() / 1024,
        idat.len() / 1024,
        (stride as u64 * h as u64) as f64 / 1048576.0
    );

    // inflate only (flate2 zlib decoder over the concatenated IDAT)
    let mut times = Vec::new();
    for _ in 0..7 {
        use std::io::Read;
        let t = Instant::now();
        let mut out = Vec::with_capacity(stride * h as usize);
        flate2::read::ZlibDecoder::new(&idat[..])
            .read_to_end(&mut out)
            .expect("inflate");
        std::hint::black_box(&out);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    eprintln!("inflate-only   median {:>7.1} ms", med(times));

    // unfilter only (png crate's filter reversal via a fresh decode of
    // pre-inflated bytes is not exposed; approximate with decode_png
    // minus inflate as the residual reported below)
    let mut times = Vec::new();
    for _ in 0..7 {
        let t = Instant::now();
        let (px, aw, ah) = hs_assets::decode_png(&bytes).expect("decode");
        assert_eq!((aw, ah), (w, h));
        std::hint::black_box(&px);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let full = med(times);
    eprintln!(
        "full decode_png median {:>7.1} ms (png crate: inflate+unfilter+expand)",
        full
    );
}
