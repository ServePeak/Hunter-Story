// hs-web: wasm-bindgen + canvas2d shell over hs-core/hs-render. Blits only.
#![allow(clippy::all)]

use hs_assets::AssetPack;
use hs_core::{Phase, Save, Sim};
use hs_render::{hit_test, Framebuffer, Panel, Renderer, UiAction, Zone, H, W};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData, KeyboardEvent, PointerEvent};

const STEP: f64 = 1.0 / 30.0;
const SAVE_KEY: &str = "hunterstory_save";

struct State {
    sim: Sim,
    renderer: Renderer,
    pack: AssetPack,
    fb: Framebuffer,
    panel: Panel,
    page: i32,
    zones: Vec<Zone>,
    mouse: (f64, f64),
    charging: bool,
    active_pointer: Option<i32>, // single-pointer like Flash (cont544)
    pending_action: Option<UiAction>,
    cursor_pointer: bool, // hover-cursor latch (cont641 #9)
    hover_fp: Option<UiAction>, // cont789 NEW-29a: last hover fingerprint
    put_fn: Option<js_sys::Function>, // cont789 LOOP7: cached putImageData (was Reflect per band upload)
    last: f64,
    acc: f64,
    dirty: bool,
    // cont686 H1/H17: skip render+blit when the scene cannot have changed;
    // cache the canvas rect (layout query per pointer event was a thrash risk).
    scene_dirty: bool,
    prev_phase: Phase,
    rendered_panel: Panel,
    full_upload: bool,
    rect_cache: Option<(f64, f64, f64, f64, f64, f64)>, // left, top, cw, ch, client_left, client_top
    prof: Prof,
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
}

/// HS_PROFILE=1 timing (cont686): rolling 1s log; wasm Instant has ms grain.
#[derive(Default)]
struct Prof {
    on: bool,
    tick_ms: f64,
    render_ms: f64,
    upload_ms: f64,
    save_ms: f64,
    ticks: u64,
    renders: u64,
    uploads: u64,
    saves: u64,
    skipped: u64,
    window_start: Option<std::time::Instant>,
}
impl Prof {
    fn new() -> Self {
        // ?HS_PROFILE=1 in the page URL enables it (no extra web-sys features).
        let on = js_sys::Reflect::get(&js_sys::global(), &wasm_bindgen::JsValue::from_str("location"))
            .ok()
            .and_then(|loc| js_sys::Reflect::get(&loc, &wasm_bindgen::JsValue::from_str("search")).ok())
            .and_then(|v| v.as_string())
            .map(|q| q.contains("HS_PROFILE"))
            .unwrap_or(false);
        Self { on, ..Default::default() }
    }
    fn maybe_log(&mut self) {
        if !self.on { return; }
        let now = std::time::Instant::now();
        let start = match self.window_start { Some(s) => s, None => { self.window_start = Some(now); return; } };
        if (now - start).as_secs_f64() < 1.0 { return; }
        let msg = format!("HS_PROFILE tick {:.2}ms x{} | render {:.2}ms x{} | upload {:.2}ms x{} | save {:.2}ms x{} | skipped {}",
            self.tick_ms / (self.ticks.max(1) as f64), self.ticks,
            self.render_ms / (self.renders.max(1) as f64), self.renders,
            self.upload_ms / (self.uploads.max(1) as f64), self.uploads,
            self.save_ms / (self.saves.max(1) as f64), self.saves,
            self.skipped);
        let _ = js_sys::Reflect::get(&js_sys::global(), &wasm_bindgen::JsValue::from_str("console"))
            .and_then(|c| js_sys::Reflect::get(&c, &wasm_bindgen::JsValue::from_str("log")))
            .and_then(|f| f.dyn_into::<js_sys::Function>().map_err(|e| e))
            .map(|f| { let args = js_sys::Array::new(); args.push(&wasm_bindgen::JsValue::from_str(&msg)); let _ = f.apply(&js_sys::global(), &args); });
        *self = Self { on: true, window_start: Some(now), ..Default::default() };
    }
}

fn load_save() -> Save {
    let win = web_sys::window().unwrap();
    if let Some(storage) = win.local_storage().ok().flatten() {
        if let Ok(Some(s)) = storage.get_item(SAVE_KEY) {
            if let Ok(v) = serde_json::from_str(&s) {
                return v;
            }
        }
    }
    Save::default()
}
fn store_save(sim: &Sim) {
    let win = web_sys::window().unwrap();
    if let Some(storage) = win.local_storage().ok().flatten() {
        if let Ok(s) = serde_json::to_string(&sim.save) {
            let _ = storage.set_item(SAVE_KEY, &s);
        }
    }
}

impl State {
    fn apply(&mut self, a: UiAction) {
        self.scene_dirty = true; // cont686 H1
        match a {
            UiAction::OpenPanel(p) => { if p == Panel::Menu || p == Panel::Missions { self.sim.recompute_menu(); } if p == Panel::Skills { self.sim.enter_skills_view(); } if p == Panel::Options { self.sim.enter_options_view(); } if p == Panel::Curiosity { self.sim.clear_fortune_msg(); } if p == Panel::Menu || p == Panel::Missions || p == Panel::Shop || p == Panel::Skills { self.sim.reset_indecisive(); } self.panel = p; self.page = 0; if p == Panel::Badges { self.sim.view_badges(); self.dirty = true; } if p == Panel::Badges || p == Panel::SecretBadges { self.sim.badge_seen_snap = self.sim.badge_seen_snapshot(); } if p == Panel::AscendNag { self.sim.phase = Phase::Menu; self.sim.enter_ascend_nag(); if self.sim.nag_page == 4 && !self.sim.save.secondchance { /* frame13 already at nag frame4 */ } if !self.sim.save.nagme { self.panel = Panel::AscendAlloc; self.sim.enter_ascend_alloc(); } } }
            UiAction::StartMission(k) => { self.sim.start_mission(&k); }
            UiAction::StartAscendance => { self.sim.start_ascendance(); }
            UiAction::BuyTotalStats => { if self.sim.buy_total_stats() { self.panel = Panel::TotalStats; self.dirty = true; } }
            UiAction::DeleteSave => { self.sim.delete_save(); self.panel = Panel::Intro; self.page = 0; self.dirty = true; }
            UiAction::SecretBadges => { self.panel = Panel::SecretBadges; self.sim.badge_seen_snap = self.sim.badge_seen_snapshot(); } // frame11 drawBadge load (cont531)
            UiAction::Credits => { self.panel = Panel::Credits; }
            UiAction::KeyPickDigit(d) => { self.sim.key_pick_digit(d); }
            UiAction::KeyAssign(st) => { self.sim.key_assign(st); self.dirty = true; }
            UiAction::AscendNagNext => { self.sim.nag_next(); }
            UiAction::AscendNagPrev => { self.sim.nag_prev(); }
            UiAction::AscendNagNo => { if self.sim.nag_no() { self.panel = Panel::AscendAlloc; } self.dirty = true; }
            UiAction::AscendNagYes => { self.sim.nag_yes(); self.panel = Panel::AscendAlloc; self.dirty = true; }
            UiAction::AscendAlloc(i) => { self.sim.ascend_alloc(i); self.dirty = true; }
            UiAction::AscendResetBp => { self.sim.ascend_reset_bp(); self.dirty = true; }
            UiAction::AscendCancel => { self.sim.ascend_cancel(); self.panel = Panel::Menu; self.dirty = true; }
            UiAction::AscendConfirm => { if self.sim.ascend_confirm() { self.panel = Panel::Menu; self.dirty = true; } }
            UiAction::BuyBow(id) => { self.sim.buy_bow(id); self.dirty = true; }
            UiAction::BuySpReset => { self.sim.buy_sp_reset(); self.dirty = true; }
            UiAction::BuyFortune => { let _ = self.sim.buy_fortune(); self.dirty = true; }
            UiAction::BuyScoreType => { if self.sim.buy_score_type() { self.dirty = true; } }
            UiAction::UnlockZakum => { self.sim.unlock_zakum(); }
            UiAction::SpendSkill(n, shift) => { let sh = shift || self.sim.shiftkeydown; self.sim.spend_skill(n, sh); self.dirty = true; }
            UiAction::IntroNext => { self.sim.intro_page = (self.sim.intro_page + 1).min(3); }
            UiAction::IntroPrev => { self.sim.intro_page = (self.sim.intro_page - 1).max(1); }
            UiAction::CycleQuality => { self.sim.cycle_quality(); self.dirty = true; }
            UiAction::ToggleDmgGfx => { self.sim.save.dmggfx = !self.sim.save.dmggfx; self.dirty = true; }
            UiAction::SetSkillTab(n) => { self.sim.save.skilltab = n.clamp(1, 6); self.sim.save.skillpage = true; self.dirty = true; }
            UiAction::SetSkillPage(skills) => { if skills { self.sim.enter_skills_view(); } self.sim.save.skillpage = skills; self.dirty = true; }
            UiAction::SetScoreDisp(ty) => { self.sim.save.scoredisptype = ty as f64; self.dirty = true; }
            UiAction::ToggleOops => { self.sim.save.oops = !self.sim.save.oops; self.dirty = true; }
            UiAction::QuitToResults => { self.sim.quit_to_results(); self.dirty = true; }
            UiAction::Page(p, d) => { self.panel = p; self.page = (self.page + d).max(0);
                match p { Panel::Missions => { if d < 0 { self.sim.save.pageoffset = (self.sim.save.pageoffset - 5.0).max(0.0); } else { let m = self.sim.howmany_missions() as f64; if self.sim.save.pageoffset + 5.0 < m { self.sim.save.pageoffset += 5.0; } } }
                    Panel::Shop => { let howmanybows = hs_core::howmany_bows(self.sim.save.yourbow); if d < 0 { if self.sim.save.bowpageoffset >= self.sim.save.yourbow { self.sim.save.bowpageoffset = (self.sim.save.bowpageoffset - 5.0).max(0.0); } } else if self.sim.save.bowpageoffset + 5.0 < howmanybows { self.sim.save.bowpageoffset += 5.0; } }
                    Panel::Badges => { self.sim.page_badges(d); }
                    Panel::SecretBadges => { self.sim.page_sbadges(d); }
                    Panel::Skills => { self.sim.save.skillpage = d > 0; }
                    _ => {} }
                self.dirty = true; }
            UiAction::Noop => {}
        }
    }
    fn press_at(&mut self, gx: f64, gy: f64) { self.press_at_id(gx, gy, -1); }
    fn press_at_id(&mut self, gx: f64, gy: f64, pid: i32) {
        self.scene_dirty = true; // cont686 H1
        if self.active_pointer.is_some() { return; } // second contact: Flash has no such event (cont544)
        self.active_pointer = Some(pid);
        self.renderer.mouse_down = true;
        self.mouse = (gx, gy);
        self.renderer.mouse = (gx as f32, gy as f32);
        self.sim.cursor_x = gx;
        self.sim.cursor_y = gy;
        if self.sim.phase == Phase::Combat {
            self.charging = true;
            self.sim.press_fire();
        } else {
            // Menu + Results buttons fire on release (SWF btn1453 on(release)); press only records.
            self.pending_action = None; // stale release (lost pointerup) must not linger
            if let Some(a) = hit_test(&self.zones, gx as f32, gy as f32) {
                self.pending_action = Some(a);
            }
        }
    }
    fn release_at(&mut self, gx: f64, gy: f64) { self.release_at_id(gx, gy, -1); }
    fn release_at_id(&mut self, gx: f64, gy: f64, pid: i32) {
        self.scene_dirty = true; // cont686 H1
        if self.active_pointer.map(|a| a != pid).unwrap_or(false) { return; } // non-active pointer release: ignore (cont544)
        self.active_pointer = None;
        self.renderer.mouse_down = false;
        self.mouse = (gx, gy);
        self.sim.cursor_x = gx;
        self.sim.cursor_y = gy;
        if self.charging && self.sim.phase == Phase::Combat {
            self.sim.release_fire(gx, gy);
        }
        self.charging = false;
        if self.sim.phase == Phase::Menu || self.sim.phase == Phase::Results {
            if let Some(pa) = self.pending_action.take() {
                match hit_test(&self.zones, gx as f32, gy as f32) {
                    Some(a) if a == pa => { if self.sim.phase == Phase::Results { self.sim.phase = Phase::Menu; self.dirty = true; } self.apply(a); }
                    _ => {
                        // releaseOutside (btns 1194/1460): indecisive badges 72/73/74 setup
                        match &pa {
                            UiAction::StartMission(k) => { let n: f64 = k.parse().unwrap_or(0.0); self.sim.set_indecisive_mission(n); }
                            UiAction::BuyBow(_) => { self.sim.set_indecisive(); }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
    /// Tab hidden (visibilitychange): Flash delivers releaseOutside (NOT release).
    /// Combat charge cancels silently; menu pending runs only 1194/1460 setups.
    fn blur_release(&mut self) {
        self.active_pointer = None;
        self.renderer.mouse_down = false;
        self.charging = false;
        if let Some(pa) = self.pending_action.take() {
            match &pa {
                UiAction::StartMission(k) => { let n: f64 = k.parse().unwrap_or(0.0); self.sim.set_indecisive_mission(n); }
                UiAction::BuyBow(_) => { self.sim.set_indecisive(); }
                _ => {}
            }
        }
        store_save(&self.sim);
        self.dirty = false;
    }
    fn blit(&mut self) {
        // cont686 H1: dirty-band putImageData when only part of the frame changed.
        // (The dirty-rect overload is web-sys-unstable-gated; invoke via Reflect
        // with a plain putImageData fallback. ImageData construction still wraps
        // the full buffer - browsers copy it - so the win is compositing rows.)
        let t0 = if self.prof.on { Some(std::time::Instant::now()) } else { None };
        let data = ImageData::new_with_u8_clamped_array_and_sh(wasm_bindgen::Clamped(&self.fb.pixels[..]), W, H).unwrap();
        let band = if self.full_upload { None } else { self.fb.dirty_band() };
        let mut done = false;
        if let Some((y0, y1)) = band {
            if y1 > y0 {
                // cont789 LOOP7: cache the Function once (was Reflect get per upload).
                if self.put_fn.is_none() {
                    self.put_fn = js_sys::Reflect::get(&wasm_bindgen::JsCast::unchecked_into::<js_sys::Object>(self.ctx.clone()), &wasm_bindgen::JsValue::from_str("putImageData")).ok()
                        .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
                }
                if let Some(f) = &self.put_fn { let f = f.clone();
                    let args = js_sys::Array::new();
                    args.push(&data);
                    args.push(&0.0f64.into());
                    args.push(&0.0f64.into());
                    args.push(&0.0f64.into());
                    args.push(&(y0 as f64).into());
                    args.push(&(W as f64).into());
                    args.push(&((y1 - y0) as f64).into());
                    let this: wasm_bindgen::JsValue = wasm_bindgen::JsCast::unchecked_into(self.ctx.clone());
                    done = f.apply(&this, &args).is_ok();
                }
            }
        }
        if !done { let _ = self.ctx.put_image_data(&data, 0.0, 0.0); }
        self.full_upload = false;
        self.fb.reset_dirty();
        if let Some(t) = t0 { self.prof.upload_ms += t.elapsed().as_secs_f64() * 1000.0; self.prof.uploads += 1; }
    }
}

fn fetch_rect(canvas: &HtmlCanvasElement) -> (f64, f64, f64, f64, f64, f64) {
    let el = web_sys::Element::from(canvas.clone());
    let rect = el.get_bounding_client_rect();
    // bounding rect includes CSS border (2px in index.html); content box starts client_left/top inside it
    let bl = el.client_left() as f64;
    let bt = el.client_top() as f64;
    let cw = (rect.width() - bl * 2.0).max(1.0);
    let ch = (rect.height() - bt * 2.0).max(1.0);
    (rect.left(), rect.top(), cw, ch, bl, bt)
}
fn to_game(canvas: &HtmlCanvasElement, cx: f64, cy: f64) -> (f64, f64) {
    let (left, top, cw, ch, bl, bt) = fetch_rect(canvas);
    let scale = (cw / W as f64).min(ch / H as f64);
    let ox = (cw - W as f64 * scale) / 2.0;
    let oy = (ch - H as f64 * scale) / 2.0;
    let gx = (cx - left - bl - ox) / scale; // unclamped like Flash _xmouse (cont530)
    let gy = (cy - top - bt - oy) / scale;
    (gx, gy)
}
impl State {
    /// cont686 H17: cached rect (invalidated on resize/scroll); falls back to a
    /// live fetch when the cache is cold. Identical math to to_game().
    fn to_game_cached(&mut self, cx: f64, cy: f64) -> (f64, f64) {
        if self.rect_cache.is_none() { self.rect_cache = Some(fetch_rect(&self.canvas)); }
        let (left, top, cw, ch, bl, bt) = self.rect_cache.unwrap();
        let scale = (cw / W as f64).min(ch / H as f64);
        let ox = (cw - W as f64 * scale) / 2.0;
        let oy = (ch - H as f64 * scale) / 2.0;
        ((cx - left - bl - ox) / scale, (cy - top - bt - oy) / scale)
    }
    fn invalidate_rect(&mut self) {
        self.rect_cache = None;
        self.scene_dirty = true;
        self.full_upload = true;
    }
}

#[wasm_bindgen(start)]
pub fn start() {
    let doc = web_sys::window().unwrap().document().unwrap();
    let canvas_el = doc.get_element_by_id("game").expect("#game canvas");
    let canvas: HtmlCanvasElement = canvas_el.dyn_into().unwrap();
    canvas.set_width(W);
    canvas.set_height(H);
    let ctx: CanvasRenderingContext2d = canvas.get_context("2d").unwrap().unwrap().dyn_into().unwrap();

    let pack = AssetPack::load();
    let renderer = Renderer::new(&pack);
    let state = Rc::new(RefCell::new(State {
        sim: Sim::new(load_save()),
        renderer,
        pack,
        fb: Framebuffer::new(),
        panel: Panel::Intro,
        page: 0,
        zones: Vec::new(),
        mouse: (320.0, 150.0),
        charging: false,
        active_pointer: None,
        pending_action: None,
        cursor_pointer: false, hover_fp: None, put_fn: None,
        last: 0.0,
        acc: 0.0,
        dirty: false,
        scene_dirty: true,
        prev_phase: Phase::Menu,
        rendered_panel: Panel::Intro,
        full_upload: true,
        rect_cache: None,
        prof: Prof::new(),
        canvas: canvas.clone(),
        ctx,
    }));

    // pointer events
    {
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |e: PointerEvent| {
            if e.button() != 0 { return; } // Flash buttons are primary-only; right/middle never press (cont545)
            let (gx, gy) = { let mut b = st.borrow_mut(); b.scene_dirty = true; b.to_game_cached(e.client_x() as f64, e.client_y() as f64) };
            // Capture so a release outside the canvas still reaches release_at
            // (genuine releaseOutside; unclamped coords). Without this the bow
            // charge sticks forever on drag-outside releases (cont543).
            let _ = web_sys::Element::from(st.borrow().canvas.clone()).set_pointer_capture(e.pointer_id());
            st.borrow_mut().press_at_id(gx, gy, e.pointer_id());
        }) as Box<dyn FnMut(PointerEvent)>);
        canvas.add_event_listener_with_callback("pointerdown", f.as_ref().unchecked_ref()).unwrap();
        f.forget();
    }
    {
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |e: PointerEvent| {
            let (gx, gy) = { let mut b = st.borrow_mut(); b.to_game_cached(e.client_x() as f64, e.client_y() as f64) };
            let mut s = st.borrow_mut();
            if s.active_pointer.map(|a| a != e.pointer_id()).unwrap_or(false) { return; }
            s.mouse = (gx, gy);
            s.renderer.mouse = (gx as f32, gy as f32);
            s.sim.cursor_x = gx;
            s.sim.cursor_y = gy;
            // cont789 NEW-29a: same hover gate as hs-app (exempt panels poll mouse).
            let exempt = s.sim.phase == Phase::Combat
                || matches!(s.panel, Panel::Options | Panel::Curiosity | Panel::AscendNag | Panel::AscendAlloc)
                || s.sim.save.dynascoretype;
            // While dragging (active pointer held), mouse-down states poll in
            // render (options digits) - options is exempt above; combat too.
            if exempt || s.active_pointer.is_some() {
                s.scene_dirty = true;
            } else {
                let fp = hit_test(&s.zones, gx as f32, gy as f32);
                if fp != s.hover_fp { s.hover_fp = fp; s.scene_dirty = true; }
            }
        }) as Box<dyn FnMut(PointerEvent)>);
        canvas.add_event_listener_with_callback("pointermove", f.as_ref().unchecked_ref()).unwrap();
        f.forget();
    }
    {
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |e: PointerEvent| {
            let (gx, gy) = { let mut b = st.borrow_mut(); b.scene_dirty = true; b.to_game_cached(e.client_x() as f64, e.client_y() as f64) };
            st.borrow_mut().release_at_id(gx, gy, e.pointer_id());
        }) as Box<dyn FnMut(PointerEvent)>);
        canvas.add_event_listener_with_callback("pointerup", f.as_ref().unchecked_ref()).unwrap();
        f.forget();
    }
    {
        // pointercancel (browser takes over the gesture): releaseOutside semantics, no fire
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |_e: PointerEvent| {
            st.borrow_mut().blur_release();
        }) as Box<dyn FnMut(PointerEvent)>);
        canvas.add_event_listener_with_callback("pointercancel", f.as_ref().unchecked_ref()).unwrap();
        f.forget();
    }
    {
        // Window-level pointerup safety net: if capture somehow missed (denied/
        // unsupported), a release outside the canvas must still complete the
        // press as releaseOutside (coords unclamped; hit_test decides).
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |e: PointerEvent| {
            let mut s = st.borrow_mut();
            if s.charging || s.pending_action.is_some() {
                let (gx, gy) = s.to_game_cached(e.client_x() as f64, e.client_y() as f64); s.scene_dirty = true;
                s.release_at(gx, gy);
            }
        }) as Box<dyn FnMut(PointerEvent)>);
        web_sys::window().unwrap().add_event_listener_with_callback("pointerup", f.as_ref().unchecked_ref()).unwrap();
        f.forget();
    }
    {
        // lostpointercapture: capture ended without pointerup completing the
        // press (e.g. browser interrupt) -> releaseOutside semantics, no fire.
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |_e: PointerEvent| {
            let mut s = st.borrow_mut();
            if s.charging || s.pending_action.is_some() { s.blur_release(); }
        }) as Box<dyn FnMut(PointerEvent)>);
        canvas.add_event_listener_with_callback("lostpointercapture", f.as_ref().unchecked_ref()).unwrap();
        f.forget();
    }
    {
        // Right-click over the canvas: Flash shows its player menu, never game
        // buttons; suppress the browser menu so the game owns the surface.
        let f = Closure::wrap(Box::new(move |e: web_sys::Event| {
            e.prevent_default();
        }) as Box<dyn FnMut(web_sys::Event)>);
        canvas.add_event_listener_with_callback("contextmenu", f.as_ref().unchecked_ref()).unwrap();
        f.forget();
    }
    // keyboard (window-level)
    {
        let win = web_sys::window().unwrap();
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |e: KeyboardEvent| {
            // Keys the game consumes must not trigger browser defaults
            // (Space scrolls, Shift+/ opens Firefox quick-find) (cont545).
            match e.key().as_str() {
                " " | "q" | "w" | "e" | "a" | "s" | "d" | "P" | "J" | "!" | "?" => e.prevent_default(),
                _ => {}
            }
            let mut s = st.borrow_mut();
            s.scene_dirty = true; s.rect_cache = None; // cont686: keys may scroll/zoom; refresh rect lazily
            match e.key().as_str() {
                "q" => s.sim.select_hotkey(1),
                "w" => s.sim.select_hotkey(2),
                "e" => s.sim.select_hotkey(3),
                "a" => s.sim.select_hotkey(4),
                "s" => s.sim.select_hotkey(5),
                "d" => s.sim.select_hotkey(6),
                " " => {
                    // SWF Space handler lives on 1200_1 inside 1333: skills sub-view only (cont542)
                    if s.sim.phase == Phase::Menu && s.panel == Panel::Skills { s.sim.toggle_shiftkeydown(); }
                }
                "Escape" => {
                    // SWF: no Escape handler anywhere (cont530)
                }
                "P" => {
                    if s.sim.phase == Phase::Combat { s.sim.quit_to_results(); s.dirty = true; }
                }
                "J" => { if s.sim.phase == Phase::Combat { s.sim.press_j() } } // btn1443: shift+J only, combat-only (cont530)
                "!" => { if s.sim.phase == Phase::Menu && matches!(s.panel, Panel::Menu | Panel::Missions | Panel::Skills) { s.panel = Panel::DeleteConfirm; } } // btn1210 hub only (cont530)
                "?" => { if s.sim.phase == Phase::Menu && s.panel == Panel::Skills { s.sim.save.badgx[3] = true; s.sim.save.hasxbadge = true; s.panel = Panel::SecretBadges; s.sim.badge_seen_snap = s.sim.badge_seen_snapshot(); s.dirty = true; } else if s.sim.phase == Phase::Combat { s.sim.hit_testing = true; } } // btn1443 '?': textColor 0 one-way (cont542)
                _ => {}
            }
        }) as Box<dyn FnMut(KeyboardEvent)>);
        win.add_event_listener_with_callback("keydown", f.as_ref().unchecked_ref()).unwrap();
        f.forget();
    }
    // cont686 H17: canvas rect cache invalidation on resize/scroll
    for evname in ["resize", "scroll"] {
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |_e: web_sys::Event| {
            st.borrow_mut().invalidate_rect();
        }) as Box<dyn FnMut(web_sys::Event)>);
        (if evname == "resize" { web_sys::window().unwrap() } else { web_sys::window().unwrap() })
            .add_event_listener_with_callback(evname, f.as_ref().unchecked_ref()).unwrap();
        f.forget();
    }
    // visibilitychange: tab hidden -> releaseOutside semantics + save (rAF stops when hidden)
    {
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |_e: web_sys::Event| {
            let doc = web_sys::window().unwrap().document().unwrap();
            if doc.hidden() {
                st.borrow_mut().blur_release();
            }
        }) as Box<dyn FnMut(web_sys::Event)>);
        web_sys::window().unwrap().add_event_listener_with_callback("visibilitychange", f.as_ref().unchecked_ref()).unwrap();
        f.forget();
    }
    // pagehide (tab close/navigation): flush save synchronously (SWF flush-on-unload analog)
    {
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |_e: web_sys::Event| {
            let s = st.borrow();
            store_save(&s.sim);
        }) as Box<dyn FnMut(web_sys::Event)>);
        web_sys::window().unwrap().add_event_listener_with_callback("pagehide", f.as_ref().unchecked_ref()).unwrap();
        f.forget();
    }
    // rAF loop (self-handle + panic surfacing + synchronous first paint)
    {
        let st = state.clone();
        let handle: Rc<RefCell<Option<Closure<dyn FnMut(f64)>>>> = Rc::new(RefCell::new(None));
        let h2 = handle.clone();
        let loop_fn = Closure::wrap(Box::new(move |ts: f64| {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut s = st.borrow_mut();
                if s.last == 0.0 { s.last = ts; }
                let dt = ((ts - s.last) / 1000.0).min(0.25);
                s.last = ts;
                s.acc += dt;
                let t0 = if s.prof.on { Some(std::time::Instant::now()) } else { None };
                let mut n = 0;
                while s.acc >= STEP && n < 5 { s.sim.tick(); s.acc -= STEP; n += 1; }
                if let Some(t) = t0 { s.prof.tick_ms += t.elapsed().as_secs_f64() * 1000.0; s.prof.ticks += n as u64; }
                if n >= 5 && s.acc >= STEP { s.acc = 0.0; } // drop debt (SWF skips frames, no fast-forward)
                // cont686 H5: edge-triggered Results save (was every rAF while on Results)
                if s.sim.phase == Phase::Results && s.prev_phase != Phase::Results { s.dirty = true; s.scene_dirty = true; }
                s.prev_phase = s.sim.phase;
                if s.dirty {
                    let t0 = if s.prof.on { Some(std::time::Instant::now()) } else { None };
                    store_save(&s.sim);
                    if let Some(t) = t0 { s.prof.save_ms += t.elapsed().as_secs_f64() * 1000.0; s.prof.saves += 1; }
                    s.dirty = false;
                }
                // cont686 H1: skip render+blit when the scene cannot have changed
                let animated = n > 0 && (s.sim.phase == Phase::Combat || s.sim.now_picking);
                if animated || s.scene_dirty {
                    s.scene_dirty = false;
                    if s.panel != s.rendered_panel { s.full_upload = true; s.rendered_panel = s.panel; }
                    let t0 = if s.prof.on { Some(std::time::Instant::now()) } else { None };
                    let (panel, page) = (s.panel, s.page);
                    { let State { renderer, sim, pack, fb, zones, .. } = &mut *s; renderer.render_into(sim, pack, panel, page, fb, zones); } // cont686 H13
                    let hov = match hit_test(&s.zones, s.mouse.0 as f32, s.mouse.1 as f32) { Some(UiAction::SpendSkill(n, _)) => Some(n), _ => None };
                    if s.sim.note_popup_hover(hov) { s.scene_dirty = true; } // cont472 parity + settling render
                    if let Some(t) = t0 { s.prof.render_ms += t.elapsed().as_secs_f64() * 1000.0; s.prof.renders += 1; }
                    // Hover cursor: pointer over any clickable zone (cont641 #9).
                    let over_zone = hit_test(&s.zones, s.mouse.0 as f32, s.mouse.1 as f32).is_some();
                    if over_zone != s.cursor_pointer {
                        s.cursor_pointer = over_zone;
                        let el: web_sys::Element = s.canvas.clone().into();
                        if let Some(html) = el.dyn_into::<web_sys::HtmlElement>().ok() {
                            let _ = html.style().set_property("cursor", if over_zone { "pointer" } else { "default" });
                        }
                    }
                    s.blit();
                } else if s.prof.on { s.prof.skipped += 1; }
                s.prof.maybe_log();
            }));
            if r.is_err() {
                if let Some(d) = web_sys::window().and_then(|w| w.document()) { let _ = d.set_title("HS PANIC in rAF"); }
            }
            let cb = h2.borrow();
            if let Some(f) = cb.as_ref() {
                let _ = web_sys::window().unwrap().request_animation_frame(f.as_ref().unchecked_ref());
            }
        }) as Box<dyn FnMut(f64)>);
        *handle.borrow_mut() = Some(loop_fn);
        // synchronous first paint so the menu is visible even if rAF is throttled
        {
            let mut s = state.borrow_mut();
            let (panel, page) = (s.panel, s.page);
            { let State { renderer, sim, pack, fb, zones, .. } = &mut *s; renderer.render_into(sim, pack, panel, page, fb, zones); } // cont686 H13
            s.blit();
        }
        let _ = web_sys::window().unwrap().request_animation_frame(handle.borrow().as_ref().unwrap().as_ref().unchecked_ref());
    }
}
