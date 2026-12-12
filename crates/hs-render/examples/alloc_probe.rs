#![allow(clippy::field_reassign_with_default)] // fixture defaults (cont952)
//! Allocation-counting probe (counting-allocator harness).
//!
//! A counting #[global_allocator] wraps System and reports, per scenario,
//! allocator calls + requested bytes + peak-per-call live growth. This is
//! the measurement that gates any arena/scratch work: if a render already
//! allocates ~0, there is nothing to arena-ify.
//!
//!   cargo run --release -p hs-render --example alloc_probe
//!
//! Scenarios mirror profile_bench (rich save, same sims), measured through
//! render_into with a reused zone buffer (the shell hot path), after one
//! warmup render per scenario (glyph/frame caches warm).

use hs_assets::AssetPack;
use hs_core::{Save, Sim};
use hs_render::{Framebuffer, Panel, Renderer, Zone};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

static ALLOC_CALLS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE_BYTES: AtomicI64 = AtomicI64::new(0);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        LIVE_BYTES.fetch_add(layout.size() as i64, Ordering::Relaxed);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE_BYTES.fetch_sub(layout.size() as i64, Ordering::Relaxed);
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        LIVE_BYTES.fetch_add(
            (new_size as i64) - (layout.size() as i64),
            Ordering::Relaxed,
        );
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn snap() -> (u64, u64, i64) {
    (
        ALLOC_CALLS.load(Ordering::Relaxed),
        ALLOC_BYTES.load(Ordering::Relaxed),
        LIVE_BYTES.load(Ordering::Relaxed),
    )
}

fn report(name: &str, reps: u32, mut f: impl FnMut()) {
    f(); // warmup (caches, lazy decodes)
    let (c0, b0, l0) = snap();
    for _ in 0..reps {
        f();
    }
    let (c1, b1, l1) = snap();
    eprintln!(
        "{name:16} allocs/call {:>8.1}  bytes/call {:>10.1}  live-delta/call {:>9.1}",
        (c1 - c0) as f64 / reps as f64,
        (b1 - b0) as f64 / reps as f64,
        (l1 - l0) as f64 / reps as f64,
    );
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
    let sim_menu = Sim::new(rich.clone());
    for (name, panel) in [
        ("render_static", Panel::Menu),
        ("render_intro", Panel::Intro),
        ("render_options", Panel::Options),
        ("render_badges", Panel::Badges),
        ("render_shop", Panel::Shop),
        ("render_skills", Panel::Skills),
    ] {
        report(name, 30, || {
            renderer.render_into(&sim_menu, &pack, panel, 0, &mut fb, &mut zones);
            std::hint::black_box(&zones);
        });
    }

    // render() convenience path (fresh zones Vec per call) for contrast.
    report("render_allocvec", 30, || {
        let z = renderer.render(&sim_menu, &pack, Panel::Menu, 0, &mut fb);
        std::hint::black_box(&z);
    });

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
    report("render_combat", 30, || {
        renderer.render_into(&sim, &pack, Panel::Menu, 0, &mut fb, &mut zones);
        std::hint::black_box(&zones);
    });
    report("tick_combat", 300, || {
        sim.tick();
        std::hint::black_box(&sim);
    });
    report("save_serialize", 100, || {
        std::hint::black_box(serde_json::to_string(&sim.save).unwrap().len());
    });
}
