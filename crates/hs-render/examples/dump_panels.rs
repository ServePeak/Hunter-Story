#![allow(clippy::field_reassign_with_default)] // fixture defaults (cont914)
use hs_assets::AssetPack;
use hs_core::{Save, Sim};
use hs_render::{Framebuffer, Panel, Renderer};

fn write_png(rgba: &[u8], path: &str) {
    std::fs::write(path, rgba).unwrap();
}
fn main() {
    let pack = AssetPack::load();
    let mut save = Save::default();
    save.level = 50.0;
    save.totalgp = 5000.0;
    save.totalscore = 1234567.0;
    save.mesos = 7654321.0;
    save.skillpoints = 42.0;
    save.yourbow = 5.0;
    for i in 1..=10 {
        save.set_badge(&i.to_string());
    }
    save.lastver = 122.0;
    save.skillpage = false;
    let mut sim = Sim::new(save);
    let r = Renderer::new(&pack);
    let shots: [(Panel, &str); 8] = [
        (Panel::Menu, "hub_missions"),
        (Panel::Skills, "hub_skills"),
        (Panel::Shop, "shop"),
        (Panel::Options, "options"),
        (Panel::Badges, "badges"),
        (Panel::Curiosity, "curiosity"),
        (Panel::TotalStats, "totalstats"),
    ]
    .into_iter()
    .chain(std::iter::once((Panel::Intro, "intro")))
    .collect::<Vec<_>>()
    .try_into()
    .unwrap();
    for (panel, name) in shots {
        let mut fb = Framebuffer::new();
        let _ = r.render(&sim, &pack, panel, 0, &mut fb);
        write_png(&fb.pixels, &format!("/tmp/panels/{name}.rgba"));
        eprintln!("wrote {name}");
        if name == "hub_missions" {
            sim.save.skillpage = true;
        } // cont682: hub_skills must render skills sub-view (was stats duplicate)
    }
    // interactive states: skill hover cell, options picking, shop buy hover, badges scrolled
    {
        let mut r2 = Renderer::new(&pack);
        r2.mouse = (48.0, 68.0); // inside skill cell 1 abs (32,52)-(64,84)
        let mut fb = Framebuffer::new();
        let _ = r2.render(&sim, &pack, Panel::Skills, 0, &mut fb);
        write_png(&fb.pixels, "/tmp/panels/skills_hover.rgba");
        eprintln!("wrote skills_hover");
    }
    {
        let mut r3 = Renderer::new(&pack);
        r3.mouse = (120.0, 160.0);
        let mut sim2 = Sim::new(sim.save.clone());
        sim2.cursor_x = 135.85;
        sim2.cursor_y = 161.35; // digit2 center abs
        sim2.key_pick_digit(2);
        for _ in 0..12 {
            sim2.tick();
        }
        let mut fb = Framebuffer::new();
        let _ = r3.render(&sim2, &pack, Panel::Options, 0, &mut fb);
        write_png(&fb.pixels, "/tmp/panels/options_hover.rgba");
        eprintln!("wrote options_hover");
        let _ = &mut sim2;
    }
    // combat shot
    sim.start_mission("1");
    sim.press_fire();
    for _ in 0..40 {
        sim.tick();
    }
    sim.release_fire(400.0, 180.0);
    for _ in 0..20 {
        sim.tick();
    }
    let mut fb = Framebuffer::new();
    let _ = r.render(&sim, &pack, Panel::Menu, 0, &mut fb);
    write_png(&fb.pixels, "/tmp/panels/combat.rgba");
    eprintln!("wrote combat phase={:?}", sim.phase);
}
