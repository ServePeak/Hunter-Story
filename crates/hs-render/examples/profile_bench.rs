#![allow(clippy::field_reassign_with_default)] // fixture defaults (cont914)
//! HS_PROFILE before/after benchmark (cont688).
//!
//! Deterministic headless harness on APIs stable across the pre-opt commit
//! (b4e9121) and HEAD, so the same file benchmarks both trees:
//!   cargo run --release -p hs-render --example profile_bench
//! Optional args: [label] [out_json_path]
//! Prints one JSON line: per-scenario median microseconds/call over N reps,
//! process peak RSS, and (post-opt only) dirty-band upload bytes.
//! Scenarios:
//!   pack_load      AssetPack::load (embedded pack, incl. frame decode)
//!   renderer_new   Renderer::new (font parse/share path)
//!   render_static  Menu panel, unchanged sim (the idle-screen cost)
//!   render_combat  combat scene with monsters+arrows after 90 ticks
//!   tick_combat    30 Sim::tick calls in combat (per-tick cost)
//!   save_serialize serde_json::to_string(Save) cost (old Results-screen loop)
//!   upload_full    framebuffer copy (memcpy proxy for queue.write_texture)
//! Reps default: profile_bench [label] [out] [reps]
use hs_assets::AssetPack;
use hs_core::{Save, Sim};
use hs_render::{Framebuffer, Panel, Renderer};
use std::time::Instant;

fn rss_bytes() -> u64 {
    // macOS: task_info TASK_BASIC_INFO resident_size via task_for_pid is not
    // exposed to Rust std. Use `ps -o rss=` on self (KB) — portable enough
    // for this dev-machine harness; returns 0 on failure.
    let pid = std::process::id();
    match std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
    {
        Ok(o) => String::from_utf8_lossy(&o.stdout)
            .trim()
            .parse::<u64>()
            .map(|kb| kb * 1024)
            .unwrap_or(0),
        Err(_) => 0,
    }
}

fn bench<F: FnMut()>(name: &str, reps: u32, mut f: F, results: &mut Vec<(String, f64, u32)>) {
    // warmup
    for _ in 0..3 {
        f();
    }
    let mut samples: Vec<f64> = Vec::with_capacity(reps as usize);
    for _ in 0..reps {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed().as_secs_f64() * 1e6); // us
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let med = samples[samples.len() / 2];
    results.push((name.to_string(), med, reps));
    eprintln!(
        "{name:16} median {:>10.1} us/call  (n={reps}, min {:.1}, max {:.1})",
        med,
        samples[0],
        samples[samples.len() - 1]
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let label = args.get(1).cloned().unwrap_or_else(|| "current".into());
    let out_path = args.get(2).cloned();
    let reps: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(30);
    eprintln!("== profile_bench [{label}] reps={reps} ==");
    let mut results: Vec<(String, f64, u32)> = Vec::new();

    // pack_load: full embedded load+decode (before: 17 frames decoded eagerly)
    bench(
        "pack_load",
        5,
        || {
            std::hint::black_box(AssetPack::load());
        },
        &mut results,
    );

    let pack = AssetPack::load();
    let rss_pack = rss_bytes();

    bench(
        "renderer_new",
        reps,
        || {
            std::hint::black_box(Renderer::new(&pack));
        },
        &mut results,
    );

    let renderer = Renderer::new(&pack);
    let mut fb = Framebuffer::new();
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
    let sim_menu = Sim::new(rich.clone());
    bench(
        "render_static",
        reps,
        || {
            std::hint::black_box(renderer.render(&sim_menu, &pack, Panel::Menu, 0, &mut fb));
        },
        &mut results,
    );

    // cont789 NEW-11a: per-panel scenarios (rich save, same sim).
    for (pname, panel) in [
        ("render_shop", Panel::Shop),
        ("render_skills", Panel::Skills),
        ("render_options", Panel::Options),
        ("render_badges", Panel::Badges),
        ("render_curiosity", Panel::Curiosity),
        ("render_totalstats", Panel::TotalStats),
        ("render_intro", Panel::Intro),
    ] {
        bench(
            pname,
            reps,
            || {
                std::hint::black_box(renderer.render(&sim_menu, &pack, panel, 0, &mut fb));
            },
            &mut results,
        );
    }

    // combat scenario: mission 1, 90 ticks to spawn, fire at monsters
    let mut sim = Sim::new(rich);
    sim.start_mission("1");
    for _ in 0..90 {
        sim.tick();
    }
    sim.press_fire();
    for _ in 0..20 {
        sim.tick();
    }
    sim.release_fire(500.0, 150.0);
    for _ in 0..30 {
        sim.tick();
    }
    eprintln!(
        "combat state: phase={:?} monsters={} arrows={}",
        sim.phase,
        sim.monsters.len(),
        sim.arrows.len()
    );
    bench(
        "render_combat",
        reps,
        || {
            std::hint::black_box(renderer.render(&sim, &pack, Panel::Menu, 0, &mut fb));
        },
        &mut results,
    );

    // per-tick cost in combat (sim advances; same work both trees)
    bench(
        "tick_combat",
        reps,
        || {
            sim.tick();
            std::hint::black_box(&sim);
        },
        &mut results,
    );

    bench(
        "save_serialize",
        reps,
        || {
            std::hint::black_box(serde_json::to_string(&sim.save).unwrap().len());
        },
        &mut results,
    );

    let pixels = fb.pixels.clone();
    let mut sink = vec![0u8; pixels.len()];
    bench(
        "upload_full",
        reps,
        || {
            sink.copy_from_slice(&pixels);
            std::hint::black_box(&sink);
        },
        &mut results,
    );

    let rss_end = rss_bytes();
    let scenarios: Vec<String> = results
        .iter()
        .map(|(n, us, r)| format!("\"{n}\":{{\"us_per_call\":{us:.1},\"n\":{r}}}"))
        .collect();
    let glyph_entries = renderer.glyph_cache_len();
    let json = format!(
        "{{\"label\":\"{label}\",\"reps\":{reps},\"rss_after_pack_bytes\":{rss_pack},\"rss_peak_end_bytes\":{rss_end},\"framebuffer_bytes\":{},\"glyph_cache_entries\":{glyph_entries},\"scenarios\":{{{}}}}}",
        fb.pixels.len(), scenarios.join(",")
    );
    println!("{json}");
    if let Some(p) = &out_path {
        std::fs::write(p, &json).unwrap();
    }
}
