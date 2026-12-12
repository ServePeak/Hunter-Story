#![allow(clippy::field_reassign_with_default)] // fixture defaults (cont952)
//! Hot-path share probe: decomposes a panel render into
//!   bg-only   (fill + frame-bg blit, i.e. blit_frame_bg cost incl. decode-once)
//!   full      (the real panel render)
//! so background/panel-cache decisions rest on measured share.
//!
//!   cargo run --release -p hs-render --example hot_probe

use hs_assets::AssetPack;
use hs_core::{Save, Sim};
use hs_render::{Framebuffer, Panel, Renderer, Zone};
use std::time::Instant;

fn med(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}
fn bench(name: &str, reps: u32, mut f: impl FnMut()) {
    for _ in 0..3 {
        f();
    }
    let mut t = Vec::with_capacity(reps as usize);
    for _ in 0..reps {
        let t0 = Instant::now();
        f();
        t.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    eprintln!("{name:28} median {:>8.3} ms/call", med(t));
}

fn main() {
    let pack = AssetPack::load();
    let renderer = Renderer::new(&pack);
    let mut fb = Framebuffer::new();
    let mut zones: Vec<Zone> = Vec::with_capacity(64);
    let rich = {
        let mut s = Save::default();
        s.level = 50.0;
        s.totalgp = 5000.0;
        s.totalscore = 1234567.0;
        s.mesos = 7654321.0;
        s.skillpoints = 42.0;
        s.yourbow = 5.0;
        s.lastver = 122.0;
        for i in 1..=10 {
            s.set_badge(&i.to_string());
        }
        s
    };
    let sim = Sim::new(rich);
    // panel -> bg frame (render_menu mapping)
    for (panel, frame) in [
        (Panel::Menu, 2usize),
        (Panel::Shop, 5),
        (Panel::Options, 6),
        (Panel::Badges, 10),
        (Panel::Intro, 0), // intro has no frame bg (white fill + sprite)
    ] {
        bench(&format!("full {panel:?}"), 30, || {
            renderer.render_into(&sim, &pack, panel, 0, &mut fb, &mut zones);
            std::hint::black_box(&zones);
        });
        if frame > 0 {
            bench(&format!("bg-only f{frame} {panel:?}"), 30, || {
                fb.fill_rect(0, 0, 640, 300, [255, 255, 255, 255]);
                fb.blit_frame_bg(&pack, frame);
                std::hint::black_box(&fb.pixels[1024]);
            });
        }
    }
    // frame decode cold vs warm (first paint of each panel pays decode)
    bench("frame_into cold-ish f6", 30, || {
        let mut buf = vec![0u8; 640 * 300 * 4];
        let ok = pack.frame_into(6, &mut buf);
        std::hint::black_box((ok, buf.len()));
    });
}
