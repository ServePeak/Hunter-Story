#![allow(clippy::field_reassign_with_default)] // fixture defaults (cont914)
//! Paired-ratio bench (cont812): interleaved A/B blocks with min-of-blocks
//! statistics — robust under machine load (both arms share conditions).
//! Usage: cargo run --release -p hs-render --example profile_ab -- <scenario>
//! Scenarios are fixed pairs defined below; gauge scenario runs identical
//! code in both arms (expect ~1.00x).
use hs_assets::AssetPack;
use hs_core::{Save, Sim};
use hs_render::{Framebuffer, Panel, Renderer};
use std::time::Instant;

fn paired<F: FnMut(), G: FnMut()>(
    name: &str,
    aname: &str,
    bname: &str,
    reps: u32,
    blocks: u32,
    mut a: F,
    mut b: G,
) {
    for _ in 0..3 {
        a();
        b();
    }
    let (mut amin, mut bmin) = (f64::MAX, f64::MAX);
    for blk in 0..blocks {
        let t = Instant::now();
        for _ in 0..reps {
            a();
        }
        let ea = t.elapsed().as_secs_f64() * 1e6 / reps as f64;
        let t = Instant::now();
        for _ in 0..reps {
            b();
        }
        let eb = t.elapsed().as_secs_f64() * 1e6 / reps as f64;
        amin = amin.min(ea);
        bmin = bmin.min(eb);
        eprintln!(
            "  block{}: {}={:.1}us {}={:.1}us ratio={:.2}x",
            blk,
            aname,
            ea,
            bname,
            eb,
            ea / eb
        );
    }
    eprintln!(
        "AB {}: min {}={:.1}us {}={:.1}us => {:.2}x",
        name,
        aname,
        amin,
        bname,
        bmin,
        amin / bmin
    );
}

fn main() {
    let scenario = std::env::args().nth(1).unwrap_or_else(|| "gauge".into());
    let pack = AssetPack::load();
    let r = Renderer::new(&pack);
    let mut fb = Framebuffer::new();
    let mut save = Save::default();
    save.level = 50.0;
    save.totalgp = 5000.0;
    save.totalscore = 1234567.0;
    save.mesos = 7654321.0;
    save.skillpoints = 42.0;
    save.yourbow = 5.0;
    save.lastver = 122.0;
    let sim = Sim::new(save);
    match scenario.as_str() {
        "gauge" => {
            let r2 = Renderer::new(&pack);
            let mut fb2 = Framebuffer::new();
            paired(
                "gauge Skills (same code)",
                "A",
                "B",
                30,
                5,
                || {
                    std::hint::black_box(r.render(&sim, &pack, Panel::Skills, 0, &mut fb));
                },
                || {
                    std::hint::black_box(r2.render(&sim, &pack, Panel::Skills, 0, &mut fb2));
                },
            );
        }
        "panels" => {
            for p in [
                Panel::Menu,
                Panel::Skills,
                Panel::Options,
                Panel::Badges,
                Panel::Intro,
            ] {
                let r2 = Renderer::new(&pack);
                let mut fb2 = Framebuffer::new();
                paired(
                    &format!("{:?}", p),
                    "A",
                    "B",
                    30,
                    4,
                    || {
                        std::hint::black_box(r.render(&sim, &pack, p, 0, &mut fb));
                    },
                    || {
                        std::hint::black_box(r2.render(&sim, &pack, p, 0, &mut fb2));
                    },
                );
            }
        }
        _ => eprintln!("unknown scenario {scenario} (gauge|panels)"),
    }
}
