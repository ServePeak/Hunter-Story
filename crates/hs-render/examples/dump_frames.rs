#![allow(clippy::field_reassign_with_default)] // fixture defaults (cont914)
//! Headless framebuffer dump: renders Sim states with hs-render and writes
//! raw RGBA + PNG (via hs-assets PNG encoder if present, else PPM->PNG in post).
//! Usage: cargo run -p hs-render --example dump_frames -- <outdir> [frames...]
use hs_core::{Save, Sim};
use hs_render::{Framebuffer, Panel, Renderer};
use std::io::Write;

fn write_png_rgba(path: &str, fb: &Framebuffer) {
    // Minimal PNG writer using stored zlib blocks (no external crate): encode
    // via hs_assets::decode_png inverse is decode-only, so write a PPM and let
    // the caller convert; also write raw .rgba for exact diffs.
    let raw = format!("{}.rgba", path.trim_end_matches(".png"));
    std::fs::write(&raw, &fb.pixels).unwrap();
    // PPM P6
    let ppm = format!("{}.ppm", path.trim_end_matches(".png"));
    let mut f = std::fs::File::create(&ppm).unwrap();
    write!(f, "P6\n{} {}\n255\n", fb.w, fb.h).unwrap();
    for px in fb.pixels.as_chunks::<4>().0 {
        f.write_all(&px[..3]).unwrap();
    }
    eprintln!("wrote {} + {}", raw, ppm);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let outdir = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "/tmp/hs_frames".into());
    std::fs::create_dir_all(&outdir).unwrap();
    let pack = hs_assets::AssetPack::load();
    let renderer = Renderer::new(&pack);

    // Menu (fresh save) — SWF frame 2 hub equivalent
    let mut sim = Sim::new(Save::default());
    let mut fb = Framebuffer::new();
    renderer.render(&sim, &pack, Panel::Intro, 0, &mut fb);
    write_png_rgba(&format!("{}/intro.png", outdir), &fb);
    eprintln!(
        "fresh: totalgp={} m1unlocked={}",
        sim.save.totalgp,
        sim.mission_unlocked(hs_core::MISSIONS.iter().find(|m| m.key == "1").unwrap())
    );
    renderer.render(&sim, &pack, Panel::Menu, 0, &mut fb);
    write_png_rgba(&format!("{}/menu.png", outdir), &fb);

    for panel in [
        Panel::Missions,
        Panel::Shop,
        Panel::Skills,
        Panel::Badges,
        Panel::Options,
        Panel::Curiosity,
    ] {
        let mut fb = Framebuffer::new();
        renderer.render(&sim, &pack, panel, 0, &mut fb);
        write_png_rgba(&format!("{}/menu_{:?}.png", outdir, panel), &fb);
    }

    // Combat: start mission 1, tick 90 frames (3s) so monsters spawn
    sim.start_mission("1");
    for _ in 0..90 {
        sim.tick();
    }
    let mut fb = Framebuffer::new();
    renderer.render(&sim, &pack, Panel::Menu, 0, &mut fb);
    write_png_rgba(&format!("{}/combat_t90.png", outdir), &fb);
    eprintln!(
        "phase={:?} monsters={} arrows={} points={}",
        sim.phase,
        sim.monsters.len(),
        sim.arrows.len(),
        sim.points
    );

    // Fire a few shots toward monsters, tick more
    for _ in 0..300 {
        sim.press_fire();
        for _ in 0..10 {
            sim.tick();
        }
        sim.release_fire(500.0, 150.0);
        for _ in 0..20 {
            sim.tick();
        }
        if sim.phase != hs_core::Phase::Combat {
            break;
        }
    }
    let mut fb = Framebuffer::new();
    renderer.render(&sim, &pack, Panel::Menu, 0, &mut fb);
    write_png_rgba(&format!("{}/combat_late.png", outdir), &fb);
    eprintln!(
        "after firing phase={:?} monsters={} points={} results={:?}",
        sim.phase,
        sim.monsters.len(),
        sim.points,
        sim.results.as_ref().map(|r| r.grade)
    );
}
