//! hs-web: wasm-bindgen + canvas2d shell over hs-core/hs-render.
//!
//! Mirrors hs-app's shell role (30 Hz fixed step, event listeners,
//! dirty-band canvas upload, rAF-gated rendering) for the browser.
#![allow(clippy::neg_cmp_op_on_partial_ord)] // deliberate NaN guards (cont357 parity)
#![allow(clippy::collapsible_if)] // nested badge gates are not collapsible (cont913)
mod vector_canvas;

use hs_assets::AssetPack;
use hs_core::cloud::{
    drive_create_slot_body, drive_download_url, drive_error_detail, drive_find_slot_files,
    drive_list_slots_url, drive_upload_url, is_sign_in_cancel, url_encode as url_encode_form,
    DriveSlotFiles, CLOUD_SLOT_COUNT, DRIVE_SCOPE, SIGN_IN_CANCELLED,
};
use hs_core::{CloudSlotBank, Phase, Save, Sim, SlotBank, SlotChoice, SlotFlow};
use hs_render::{
    hit_test, DrawCmd, Framebuffer, Panel, RenderState, Renderer, UiAction, Zone, H, W,
};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, KeyboardEvent, PointerEvent};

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
    // Shared pointer state machine (cont934).
    ptr: hs_render::PointerState<i32>,
    cursor_pointer: bool,                  // hover-cursor latch (cont641 #9)
    hover_fp: Option<UiAction>,            // cont789 NEW-29a: last hover fingerprint
    replay: vector_canvas::VectorReplayer, // 2.0.0 high-DPR Canvas2D command replay
    last: f64,
    acc: f64,
    dirty: bool,
    // cont686 H1/H17: skip render+blit when the scene cannot have changed;
    // cache the canvas rect (layout query per pointer event was a thrash risk).
    scene_dirty: bool,
    prev_phase: Phase,
    rect_cache: Option<(f64, f64, f64, f64, f64, f64)>, // left, top, cw, ch, client_left, client_top
    prof: Prof,
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    pending_drive: Option<PendingDriveOp>,
    // 1.4.1: last live (devicePixelRatio, visualViewport.scale, inner_w,
    // inner_h); the rAF poll re-fits on zoom/DSF-only changes that fire no
    // resize/ResizeObserver event (Chromium). None = baseline not sampled.
    pres_sig: Option<(f64, f64, f64, f64)>,
}

/// Monotonic ms clock for HS_PROFILE timing. std::time::Instant panics on
/// wasm32-unknown-unknown (unsupported time), so use performance.now().
fn perf_now_ms() -> f64 {
    // performance.now() via Reflect (avoids a web-sys "Performance" feature).
    let perf = js_sys::Reflect::get(
        &js_sys::global(),
        &wasm_bindgen::JsValue::from_str("performance"),
    )
    .ok();
    perf.and_then(|p| {
        js_sys::Reflect::get(&p, &wasm_bindgen::JsValue::from_str("now"))
            .ok()
            .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
            .and_then(|f| f.call0(&p).ok())
            .and_then(|v| v.as_f64())
    })
    .unwrap_or(0.0)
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
    window_start: Option<f64>,
}
impl Prof {
    fn new() -> Self {
        // ?HS_PROFILE=1 in the page URL enables it (no extra web-sys features).
        let on = js_sys::Reflect::get(
            &js_sys::global(),
            &wasm_bindgen::JsValue::from_str("location"),
        )
        .ok()
        .and_then(|loc| js_sys::Reflect::get(&loc, &wasm_bindgen::JsValue::from_str("search")).ok())
        .and_then(|v| v.as_string())
        .map(|q| q.contains("HS_PROFILE"))
        .unwrap_or(false);
        Self {
            on,
            ..Default::default()
        }
    }
    fn maybe_log(&mut self) {
        if !self.on {
            return;
        }
        let now = perf_now_ms();
        let start = match self.window_start {
            Some(s) => s,
            None => {
                self.window_start = Some(now);
                return;
            }
        };
        if now - start < 1000.0 {
            return;
        }
        let msg = format!("HS_PROFILE tick {:.2}ms x{} | render {:.2}ms x{} | upload {:.2}ms x{} | save {:.2}ms x{} | skipped {}",
            self.tick_ms / (self.ticks.max(1) as f64), self.ticks,
            self.render_ms / (self.renders.max(1) as f64), self.renders,
            self.upload_ms / (self.uploads.max(1) as f64), self.uploads,
            self.save_ms / (self.saves.max(1) as f64), self.saves,
            self.skipped);
        let _ = js_sys::Reflect::get(
            &js_sys::global(),
            &wasm_bindgen::JsValue::from_str("console"),
        )
        .and_then(|c| js_sys::Reflect::get(&c, &wasm_bindgen::JsValue::from_str("log")))
        .and_then(|f| f.dyn_into::<js_sys::Function>())
        .map(|f| {
            let args = js_sys::Array::new();
            args.push(&wasm_bindgen::JsValue::from_str(&msg));
            let _ = f.apply(&js_sys::global(), &args);
        });
        *self = Self {
            on: true,
            window_start: Some(now),
            ..Default::default()
        };
    }
}

/// Boot clock for the frame-1 migration: JS `Date.now()` ms (the SWF
/// `Date.getTime()`). wasm32 std has no SystemTime (panics), so the web
/// shell supplies the browser clock explicitly via Sim::new_with_now.
fn wall_now_ms_js() -> u64 {
    let d = js_sys::Date::new_0();
    let ms = d.get_time();
    if ms.is_finite() && ms > 0.0 {
        ms as u64
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// Save transfer (web): clipboard code, file download/upload, Google
// Drive app-data cloud via fetch() + Google Identity Services sign-in.
// Tokens live in localStorage beside the save.
// ---------------------------------------------------------------------------

fn ls_get(key: &str) -> Option<String> {
    let win = web_sys::window()?;
    let storage = win.local_storage().ok().flatten()?;
    storage.get_item(key).ok().flatten()
}
fn ls_set(key: &str, val: &str) {
    if let Some(win) = web_sys::window() {
        if let Some(storage) = win.local_storage().ok().flatten() {
            let _ = storage.set_item(key, val);
        }
    }
}

fn google_client_id() -> String {
    let stored = ls_get("hunterstory_google_client_id").unwrap_or_default();
    if !stored.trim().is_empty() {
        return stored;
    }
    // Build-stamped window.__HS_GOOGLE_CLIENT_ID__ (web/index.html).
    let global = js_sys::global();
    js_sys::Reflect::get(
        &global,
        &wasm_bindgen::JsValue::from_str("__HS_GOOGLE_CLIENT_ID__"),
    )
    .ok()
    .and_then(|v| v.as_string())
    .unwrap_or_default()
}

fn google_access_token() -> String {
    ls_get("hunterstory_google_access_token").unwrap_or_default()
}
fn google_refresh_token() -> String {
    ls_get("hunterstory_google_refresh_token").unwrap_or_default()
}
fn google_expires_at() -> u64 {
    ls_get("hunterstory_google_expires_at")
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}
fn store_drive_tokens(access: &str, refresh: &str, expires_in: u64) {
    if !access.is_empty() {
        ls_set("hunterstory_google_access_token", access);
    }
    if !refresh.is_empty() {
        ls_set("hunterstory_google_refresh_token", refresh);
    }
    if expires_in > 0 {
        ls_set(
            "hunterstory_google_expires_at",
            &(wall_now_ms_js() / 1000 + expires_in).to_string(),
        );
    }
}
fn store_token_value(v: &serde_json::Value) {
    let access = v
        .get("access_token")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let refresh = v
        .get("refresh_token")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let expires_in = v.get("expires_in").and_then(|x| x.as_u64()).unwrap_or(0);
    store_drive_tokens(&access, &refresh, expires_in);
}

fn apply_google_setup_line(line: &str) -> bool {
    let t = line.trim_start();
    for (prefix, key) in [
        ("GOOGLE_CLIENT_ID ", "hunterstory_google_client_id"),
        ("GOOGLE_CLIENT ", "hunterstory_google_client_id"),
        ("TOKEN ", "hunterstory_google_access_token"),
        ("REFRESH ", "hunterstory_google_refresh_token"),
    ] {
        if let Some(v) = t.strip_prefix(prefix) {
            let v = v.trim();
            if !v.is_empty() {
                ls_set(key, v);
                if key == "hunterstory_google_access_token" {
                    ls_set("hunterstory_google_expires_at", "0");
                }
            }
            return true;
        }
    }
    false
}

/// navigator.clipboard.writeText (async; fire-and-forget with fallback msg).
fn clipboard_write(text: &str) -> Result<(), String> {
    let global = js_sys::global();
    let nav = js_sys::Reflect::get(&global, &wasm_bindgen::JsValue::from_str("navigator"))
        .map_err(|_| "no navigator".to_string())?;
    let clip = js_sys::Reflect::get(&nav, &wasm_bindgen::JsValue::from_str("clipboard"))
        .map_err(|_| "clipboard API unavailable (needs secure context)".to_string())?;
    let write = js_sys::Reflect::get(&clip, &wasm_bindgen::JsValue::from_str("writeText"))
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .ok_or_else(|| "clipboard.writeText unavailable".to_string())?;
    let args = js_sys::Array::new();
    args.push(&wasm_bindgen::JsValue::from_str(text));
    let _ = write.call1(&clip, &args.get(0));
    Ok(())
}

/// navigator.clipboard.readText (async). Returns None until resolved;
/// caller polls via a one-shot promise then-import. For simplicity the
/// web Import-code flow uses prompt() fallback in transfer() below.
fn file_download(filename: &str, text: &str) -> Result<(), String> {
    // Blob + URL.createObjectURL via Reflect (web-sys ctor names vary).
    let global = js_sys::global();
    let blob_ctor = js_sys::Reflect::get(&global, &wasm_bindgen::JsValue::from_str("Blob"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok())
        .ok_or_else(|| "Blob unavailable".to_string())?;
    let parts = js_sys::Array::new();
    parts.push(&wasm_bindgen::JsValue::from_str(text));
    let opts = js_sys::Object::new();
    js_sys::Reflect::set(
        &opts,
        &wasm_bindgen::JsValue::from_str("type"),
        &wasm_bindgen::JsValue::from_str("application/json"),
    )
    .ok();
    let args = js_sys::Array::new();
    args.push(&parts);
    args.push(&opts);
    let blob = js_sys::Reflect::construct(&blob_ctor, &args)
        .map_err(|_| "Blob construct failed".to_string())?;
    let url_ns = js_sys::Reflect::get(&global, &wasm_bindgen::JsValue::from_str("URL"))
        .map_err(|_| "URL unavailable".to_string())?;
    let create = js_sys::Reflect::get(&url_ns, &wasm_bindgen::JsValue::from_str("createObjectURL"))
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .ok_or_else(|| "createObjectURL unavailable".to_string())?;
    let cargs = js_sys::Array::new();
    cargs.push(&blob);
    let urlv = create
        .apply(&url_ns, &cargs)
        .map_err(|_| "createObjectURL failed".to_string())?;
    let url = urlv
        .as_string()
        .ok_or_else(|| "bad object URL".to_string())?;
    let win = web_sys::window().ok_or_else(|| "no window".to_string())?;
    let doc = win.document().ok_or_else(|| "no document".to_string())?;
    let a: web_sys::HtmlElement = doc
        .create_element("a")
        .map_err(|_| "createElement a".to_string())?
        .dyn_into()
        .map_err(|_| "a cast".to_string())?;
    a.set_attribute("href", &url)
        .map_err(|_| "href".to_string())?;
    a.set_attribute("download", filename)
        .map_err(|_| "download".to_string())?;
    a.click();
    // Best-effort revoke.
    if let Ok(revoke) =
        js_sys::Reflect::get(&url_ns, &wasm_bindgen::JsValue::from_str("revokeObjectURL"))
    {
        if let Ok(f) = revoke.dyn_into::<js_sys::Function>() {
            let rargs = js_sys::Array::new();
            rargs.push(&wasm_bindgen::JsValue::from_str(&url));
            let _ = f.apply(&url_ns, &rargs);
        }
    }
    Ok(())
}
// Async transfer callbacks need a handle to the one game State (wasm is
// single-threaded; start() registers it here right after construction).
thread_local! {
    static STATE_KEY: std::cell::RefCell<Option<Rc<RefCell<State>>>> =
        const { std::cell::RefCell::new(None) };
}

fn self_state_clone() -> Option<Rc<RefCell<State>>> {
    STATE_KEY.with(|c| c.borrow().clone())
}

fn import_code_text(state: Rc<RefCell<State>>, text: &str, source: &str) {
    let mut s = state.borrow_mut();
    s.apply_import_code_text(text, source);
}

fn drive_then_json(
    resp: wasm_bindgen::JsValue,
    on_text: impl FnOnce(String) + 'static,
) -> Result<(), String> {
    let json_fn = js_sys::Reflect::get(&resp, &wasm_bindgen::JsValue::from_str("json"))
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .ok_or_else(|| "response.json unavailable".to_string())?;
    let promise_v = json_fn
        .call0(&resp)
        .map_err(|_| "response.json() failed".to_string())?;
    let promise: js_sys::Promise = promise_v
        .dyn_into()
        .map_err(|_| "json promise cast".to_string())?;
    let mut on_text = Some(on_text);
    let cb = Closure::wrap(Box::new(move |v: wasm_bindgen::JsValue| {
        let text = js_sys::JSON::stringify(&v)
            .ok()
            .and_then(|x| x.as_string())
            .unwrap_or_default();
        if let Some(f) = on_text.take() {
            f(text);
        }
    }) as Box<dyn FnMut(wasm_bindgen::JsValue)>);
    let _ = promise.then(&cb);
    cb.forget(); // one-shot async; game-lifetime leak is intentional.
    Ok(())
}

fn fetch_json<F>(url: &str, method: &str, token: &str, body: Option<String>, on_done: F)
where
    F: FnOnce(Result<String, String>) + 'static,
{
    let init = js_sys::Object::new();
    js_sys::Reflect::set(
        &init,
        &wasm_bindgen::JsValue::from_str("method"),
        &wasm_bindgen::JsValue::from_str(method),
    )
    .ok();
    let headers = js_sys::Object::new();
    js_sys::Reflect::set(
        &headers,
        &wasm_bindgen::JsValue::from_str("Accept"),
        &wasm_bindgen::JsValue::from_str("application/json"),
    )
    .ok();
    if !token.trim().is_empty() {
        js_sys::Reflect::set(
            &headers,
            &wasm_bindgen::JsValue::from_str("Authorization"),
            &wasm_bindgen::JsValue::from_str(&format!("Bearer {}", token.trim())),
        )
        .ok();
    }
    if body.is_some() {
        js_sys::Reflect::set(
            &headers,
            &wasm_bindgen::JsValue::from_str("Content-Type"),
            &wasm_bindgen::JsValue::from_str("application/json"),
        )
        .ok();
    }
    js_sys::Reflect::set(&init, &wasm_bindgen::JsValue::from_str("headers"), &headers).ok();
    if let Some(b) = body {
        js_sys::Reflect::set(
            &init,
            &wasm_bindgen::JsValue::from_str("body"),
            &wasm_bindgen::JsValue::from_str(&b),
        )
        .ok();
    }
    let global = js_sys::global();
    let fetch_fn = js_sys::Reflect::get(&global, &wasm_bindgen::JsValue::from_str("fetch"))
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok());
    let fetch_fn = match fetch_fn {
        Some(f) => f,
        None => {
            on_done(Err("fetch unavailable".to_string()));
            return;
        }
    };
    let args = js_sys::Array::new();
    args.push(&wasm_bindgen::JsValue::from_str(url));
    args.push(&init);
    let promise_v = match fetch_fn.apply(&global, &args) {
        Ok(v) => v,
        Err(_) => {
            on_done(Err("fetch failed to start".to_string()));
            return;
        }
    };
    let promise: js_sys::Promise = match promise_v.dyn_into() {
        Ok(pr) => pr,
        Err(_) => {
            on_done(Err("fetch promise cast".to_string()));
            return;
        }
    };
    let mut on_done = Some(on_done);
    let cb = Closure::wrap(Box::new(move |v: wasm_bindgen::JsValue| {
        let f = on_done.take();
        // drive_then_json's inner closure needs its own owner of `f` on the
        // Ok arm and the Err arm below; split via a RefCell<Option<F>>.
        let cell = std::rc::Rc::new(std::cell::RefCell::new(f));
        let cell_ok = cell.clone();
        match drive_then_json(v, move |text| {
            if let Some(f) = cell_ok.borrow_mut().take() {
                f(Ok(text));
            }
        }) {
            Ok(()) => {}
            Err(e) => {
                if let Some(f) = cell.borrow_mut().take() {
                    f(Err(e));
                }
            }
        }
    }) as Box<dyn FnMut(wasm_bindgen::JsValue)>);
    let _ = promise.then(&cb);
    cb.forget();
}

/// fetch with explicit Content-Type and text (non-JSON) response.
fn fetch_request<F>(
    url: &str,
    method: &str,
    token: &str,
    content_type: Option<&str>,
    body: Option<String>,
    want_json: bool,
    on_done: F,
) where
    F: FnOnce(Result<String, String>) + 'static,
{
    let init = js_sys::Object::new();
    let set = |k: &str, v: &wasm_bindgen::JsValue| {
        let _ = js_sys::Reflect::set(&init, &wasm_bindgen::JsValue::from_str(k), v);
    };
    set("method", &wasm_bindgen::JsValue::from_str(method));
    let headers = js_sys::Object::new();
    let hset = |k: &str, v: &str| {
        let _ = js_sys::Reflect::set(
            &headers,
            &wasm_bindgen::JsValue::from_str(k),
            &wasm_bindgen::JsValue::from_str(v),
        );
    };
    hset("Accept", if want_json { "application/json" } else { "*/*" });
    if !token.trim().is_empty() {
        hset("Authorization", &format!("Bearer {}", token.trim()));
    }
    if let Some(ct) = content_type {
        hset("Content-Type", ct);
    }
    set("headers", &headers);
    if let Some(b) = body {
        set("body", &wasm_bindgen::JsValue::from_str(&b));
    }
    let global = js_sys::global();
    let fetch_fn = match js_sys::Reflect::get(&global, &wasm_bindgen::JsValue::from_str("fetch"))
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
    {
        Some(f) => f,
        None => {
            on_done(Err("fetch unavailable".to_string()));
            return;
        }
    };
    let args = js_sys::Array::new();
    args.push(&wasm_bindgen::JsValue::from_str(url));
    args.push(&init);
    let promise_v = match fetch_fn.apply(&global, &args) {
        Ok(v) => v,
        Err(_) => {
            on_done(Err("fetch failed to start".to_string()));
            return;
        }
    };
    let promise: js_sys::Promise = match promise_v.dyn_into() {
        Ok(pr) => pr,
        Err(_) => {
            on_done(Err("fetch promise cast".to_string()));
            return;
        }
    };
    let mut on_done = Some(on_done);
    let cb = Closure::wrap(Box::new(move |v: wasm_bindgen::JsValue| {
        let f = on_done.take();
        let cell = std::rc::Rc::new(std::cell::RefCell::new(f));
        // fetch() resolves even for HTTP errors: check Response.ok so a
        // failed Drive/OAuth call is reported, not printed as success
        // (the native shell checks the status too - same behavior).
        let ok = js_sys::Reflect::get(&v, &wasm_bindgen::JsValue::from_str("ok"))
            .ok()
            .and_then(|x| x.as_bool())
            .unwrap_or(true);
        let status = js_sys::Reflect::get(&v, &wasm_bindgen::JsValue::from_str("status"))
            .ok()
            .and_then(|x| x.as_f64())
            .unwrap_or(0.0) as i32;
        let read = |resp: wasm_bindgen::JsValue,
                    as_json: bool,
                    on_text: Box<dyn FnOnce(String)>|
         -> Result<(), String> {
            let resolve_fn = js_sys::Reflect::get(
                &resp,
                &wasm_bindgen::JsValue::from_str(if as_json { "json" } else { "text" }),
            )
            .ok()
            .and_then(|x| x.dyn_into::<js_sys::Function>().ok())
            .ok_or_else(|| "response body reader unavailable".to_string())?;
            let pv = resolve_fn
                .call0(&resp)
                .map_err(|_| "response body read failed".to_string())?;
            let prom: js_sys::Promise =
                pv.dyn_into().map_err(|_| "body promise cast".to_string())?;
            let mut on_text = Some(on_text);
            let cb2 = Closure::wrap(Box::new(move |bv: wasm_bindgen::JsValue| {
                let text = if as_json {
                    js_sys::JSON::stringify(&bv)
                        .ok()
                        .and_then(|x| x.as_string())
                        .unwrap_or_default()
                } else {
                    bv.as_string().unwrap_or_default()
                };
                if let Some(g) = on_text.take() {
                    g(text);
                }
            }) as Box<dyn FnMut(wasm_bindgen::JsValue)>);
            let _ = prom.then(&cb2);
            cb2.forget();
            Ok(())
        };
        if ok {
            let cell_ok = cell.clone();
            match read(
                v,
                want_json,
                Box::new(move |text| {
                    if let Some(g) = cell_ok.borrow_mut().take() {
                        g(Ok(text));
                    }
                }),
            ) {
                Ok(()) => {}
                Err(e) => {
                    if let Some(g) = cell.borrow_mut().take() {
                        g(Err(e));
                    }
                }
            }
        } else {
            // Error responses carry the explanation in the body.
            let cell_err = cell.clone();
            match read(
                v,
                false,
                Box::new(move |text| {
                    if let Some(g) = cell_err.borrow_mut().take() {
                        let detail = drive_error_detail(&text);
                        g(Err(if detail.is_empty() {
                            format!("HTTP {status}")
                        } else {
                            format!("HTTP {status}: {detail}")
                        }));
                    }
                }),
            ) {
                Ok(()) => {}
                Err(e) => {
                    if let Some(g) = cell.borrow_mut().take() {
                        g(Err(format!("HTTP {status}: {e}")));
                    }
                }
            }
        }
    }) as Box<dyn FnMut(wasm_bindgen::JsValue)>);
    let _ = promise.then(&cb);
    cb.forget();
}

fn fetch_raw<F>(url: &str, method: &str, token: &str, ctype: &str, body: String, on_done: F)
where
    F: FnOnce(Result<(), String>) + 'static,
{
    fetch_request(
        url,
        method,
        token,
        Some(ctype),
        Some(body),
        false,
        move |r| {
            on_done(r.map(|_| ()));
        },
    );
}

fn fetch_text<F>(url: &str, token: &str, on_done: F)
where
    F: FnOnce(Result<String, String>) + 'static,
{
    fetch_request(url, "GET", token, None, None, false, on_done);
}

fn read_selected_file(state: Rc<RefCell<State>>) {
    let win = match web_sys::window() {
        Some(w) => w,
        None => return,
    };
    let doc = match win.document() {
        Some(d) => d,
        None => return,
    };
    let input = doc
        .get_element_by_id("hs-import-file")
        .and_then(|el| el.dyn_into::<web_sys::HtmlInputElement>().ok());
    let input = match input {
        Some(i) => i,
        None => return,
    };
    let files = match input.files() {
        Some(f) => f,
        None => return,
    };
    let file: web_sys::File = match files.item(0) {
        Some(f) => f,
        None => return,
    };
    let reader = match web_sys::FileReader::new() {
        Ok(r) => r,
        Err(_) => return,
    };
    let reader2 = reader.clone();
    let st3 = state.clone();
    let onload = Closure::wrap(Box::new(move |_e: web_sys::Event| {
        if let Ok(res) = reader2.result() {
            if let Some(text) = res.as_string() {
                let mut s = st3.borrow_mut();
                match Save::import_json(&text) {
                    Ok(save) => {
                        s.sim.start_import(save, "Imported save file");
                        s.panel = Panel::SlotPicker;
                    }
                    Err(e) => s.sim.transfer_msg = format!("Import failed: {e}"),
                }
                s.scene_dirty = true;
            }
        }
    }) as Box<dyn FnMut(web_sys::Event)>);
    let _ = reader.add_event_listener_with_callback("loadend", onload.as_ref().unchecked_ref());
    onload.forget();
    let _ = reader.read_as_text(&file);
}

impl State {
    /// Execute a transfer action on the web shell. Returns true when
    /// handled here (caller skips apply_action). Clipboard read, file
    /// pick, and cloud fetch are async: they settle into transfer_msg.
    fn transfer(&mut self, a: &UiAction) -> bool {
        match a {
            UiAction::ExportCode => {
                // Choose which local slot to copy as a save code.
                self.sim.request_slot(SlotFlow::ExportCode);
                self.panel = Panel::SlotPicker;
                self.scene_dirty = true;
                true
            }
            UiAction::ExportFile => {
                // Choose which local slot to export as a .json file.
                self.sim.request_slot(SlotFlow::ExportFile);
                self.panel = Panel::SlotPicker;
                self.scene_dirty = true;
                true
            }
            UiAction::ImportCode => {
                // Clipboard read is async; the decoded code opens the
                // destination-slot picker in the import_code_text callback.
                self.sim.transfer_msg = "Reading clipboard...".to_string();
                self.scene_dirty = true;
                self.import_code_async();
                true
            }
            UiAction::ImportFile => {
                // File pick + async read; on load it starts the destination picker.
                self.pick_file_and_import();
                true
            }
            UiAction::CloudUpload => {
                // Pick which local slot to back up; the upload starts from
                // the PickSlot outcome (stashed code drives the fetch chain).
                self.sim.request_slot(SlotFlow::CloudUpload);
                self.panel = Panel::SlotPicker;
                self.scene_dirty = true;
                true
            }
            UiAction::CloudDownload => {
                // Fetch the 3 cloud slots; opening CloudDownloadSource picker when ready.
                self.sim.transfer_msg = "Loading cloud save slots from Google Drive...".to_string();
                self.pending_drive = Some(PendingDriveOp::FetchForDownload);
                self.scene_dirty = true;
                self.drive_with_token();
                true
            }
            UiAction::PickSlot(slot) => {
                let slot_idx = *slot;
                let outcome = self.sim.choose_slot(slot_idx);
                match outcome {
                    SlotChoice::Compare { .. } => {
                        // Occupied destination: compare dialog is now pending.
                        self.panel = Panel::Compare;
                    }
                    SlotChoice::Imported { .. } => {
                        self.panel = Panel::Transfer;
                        self.dirty = true;
                        store_save(&mut self.sim);
                    }
                    SlotChoice::Switched { .. } => {
                        self.panel = Panel::Menu;
                        self.dirty = true;
                        store_save(&mut self.sim);
                        self.apply_res_mode();
                    }
                    SlotChoice::ExportCode { save, .. } => {
                        match hs_core::encode_save_code(&save) {
                            Ok(code) => {
                                self.sim.transfer_msg = match clipboard_write(&code) {
                                    Ok(()) => format!(
                                        "Slot {} code copied ({} chars). Paste to import.",
                                        slot_idx + 1,
                                        code.chars().count()
                                    ),
                                    Err(e) => format!("Copy failed ({e}). Code:\n{code}"),
                                };
                            }
                            Err(e) => self.sim.transfer_msg = format!("Encode failed: {e}"),
                        }
                        self.panel = Panel::Transfer;
                    }
                    SlotChoice::ExportFile { save, .. } => {
                        let json = save.export_json();
                        self.sim.transfer_msg = match file_download("hunterstory_save.json", &json)
                        {
                            Ok(()) => format!(
                                "Slot {} exported (hunterstory_save.json download).",
                                slot_idx + 1
                            ),
                            Err(e) => format!("Export failed: {e}"),
                        };
                        self.panel = Panel::Transfer;
                    }
                    SlotChoice::Upload {
                        save,
                        slot: local_slot,
                    } => {
                        // Step 1 picked a local slot; fetch the 3 cloud slots so Step 2 can pick a target.
                        self.sim.transfer_msg =
                            "Loading cloud save slots from Google Drive...".to_string();
                        self.pending_drive =
                            Some(PendingDriveOp::FetchForUpload { save, local_slot });
                        self.panel = Panel::Transfer;
                        self.drive_with_token();
                    }
                    SlotChoice::CloudUploadCommit {
                        save,
                        local_slot,
                        cloud_slot,
                        existing_file_id,
                    } => match hs_core::encode_save_code(&save) {
                        Ok(code) => {
                            self.sim.transfer_msg = format!(
                                "Uploading Local Slot {} to Cloud Slot {}...",
                                local_slot + 1,
                                cloud_slot + 1
                            );
                            self.pending_drive = Some(PendingDriveOp::UploadSlot {
                                code,
                                local_slot,
                                cloud_slot,
                                existing_file_id,
                            });
                            self.panel = Panel::Transfer;
                            self.drive_with_token();
                        }
                        Err(e) => self.sim.transfer_msg = format!("Encode failed: {e}"),
                    },
                    SlotChoice::CloudDownloadPicked { .. } => {
                        // Core transitioned slot_picker to SlotFlow::Import for choosing the local slot.
                        self.panel = Panel::SlotPicker;
                    }
                    SlotChoice::Invalid => {
                        // Empty source / bad index: picker stays; msg set by core.
                    }
                }
                self.scene_dirty = true;
                true
            }
            _ => false,
        }
    }

    fn import_code_async(&mut self) {
        let state = match self_state_clone() {
            Some(st) => st,
            None => {
                self.prompt_import_code();
                return;
            }
        };
        let global = js_sys::global();
        let nav = match js_sys::Reflect::get(&global, &wasm_bindgen::JsValue::from_str("navigator"))
        {
            Ok(v) => v,
            Err(_) => {
                self.prompt_import_code();
                return;
            }
        };
        let clip = match js_sys::Reflect::get(&nav, &wasm_bindgen::JsValue::from_str("clipboard")) {
            Ok(v) => v,
            Err(_) => {
                self.prompt_import_code();
                return;
            }
        };
        let read_fn =
            match js_sys::Reflect::get(&clip, &wasm_bindgen::JsValue::from_str("readText"))
                .ok()
                .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
            {
                Some(f) => f,
                None => {
                    self.prompt_import_code();
                    return;
                }
            };
        let promise_v = match read_fn.call0(&clip) {
            Ok(v) => v,
            Err(_) => {
                self.prompt_import_code();
                return;
            }
        };
        let promise: js_sys::Promise = match promise_v.dyn_into() {
            Ok(pr) => pr,
            Err(_) => {
                self.prompt_import_code();
                return;
            }
        };
        let cb = Closure::wrap(Box::new(move |v: wasm_bindgen::JsValue| {
            let text = v.as_string().unwrap_or_default();
            import_code_text(state.clone(), &text, "Imported save code");
        }) as Box<dyn FnMut(wasm_bindgen::JsValue)>);
        let _ = promise.then(&cb);
        cb.forget();
    }

    fn prompt_import_code(&mut self) {
        if let Some(win) = web_sys::window() {
            let v = win
                .prompt_with_message("Paste HS1 save code")
                .unwrap_or(None);
            match v {
                Some(text) => self.apply_import_code_text(&text, "Imported save code"),
                None => self.sim.transfer_msg = "Import cancelled.".to_string(),
            }
        }
    }

    fn apply_import_code_text(&mut self, text: &str, source: &str) {
        // Accept GOOGLE_CLIENT / TOKEN / REFRESH setup lines pasted
        // ahead of (or instead of) the save code.
        let mut changed = false;
        // Setup lines may appear anywhere in the paste; rest is code.
        let mut code_text = String::new();
        for line in text.lines() {
            if apply_google_setup_line(line) {
                changed = true;
            } else {
                if !code_text.is_empty() {
                    code_text.push('\n');
                }
                code_text.push_str(line);
            }
        }
        if code_text.trim().is_empty() {
            self.sim.transfer_msg = if changed {
                "Google setup saved. Paste an HS1 code to import, or use Cloud upload/download."
                    .to_string()
            } else {
                "No save code in that text. Paste an HS1 code (Export code first), or a GOOGLE_CLIENT/TOKEN setup line."
                    .to_string()
            };
        } else {
            match hs_core::decode_save_code(&code_text) {
                Ok(save) => {
                    self.sim.start_import(save, source);
                    self.panel = Panel::SlotPicker;
                }
                Err(e) => self.sim.transfer_msg = format!("Import failed: {e}"),
            }
        }
        self.scene_dirty = true;
    }

    fn pick_file_and_import(&mut self) {
        let win = match web_sys::window() {
            Some(w) => w,
            None => return,
        };
        let doc = match win.document() {
            Some(d) => d,
            None => return,
        };
        let input: web_sys::HtmlInputElement = match doc.create_element("input") {
            Ok(el) => match el.dyn_into() {
                Ok(i) => i,
                Err(_) => return,
            },
            Err(_) => return,
        };
        let _ = input.set_attribute("type", "file");
        let _ = input.set_attribute("id", "hs-import-file");
        let _ = input.set_attribute("accept", ".json,application/json");
        let state = match self_state_clone() {
            Some(st) => st,
            None => return,
        };
        let cb = Closure::wrap(Box::new(move |_e: web_sys::Event| {
            read_selected_file(state.clone());
        }) as Box<dyn FnMut(web_sys::Event)>);
        let _ = input.add_event_listener_with_callback("change", cb.as_ref().unchecked_ref());
        cb.forget();
        if let Some(body) = doc.body() {
            let _ = body.append_child(&input);
        }
        input.click();
        self.sim.transfer_msg = "Choose hunterstory_save.json...".to_string();
        self.scene_dirty = true;
    }

    /// Route a Drive action once we know a usable access token exists:
    /// stored+fresh passes through; stale+refresh-token refreshes via
    /// fetch; otherwise GIS one-click sign-in (needs a client id);
    /// none of those -> guidance message.
    fn drive_with_token(&mut self) {
        let now = wall_now_ms_js() / 1000;
        let access = google_access_token();
        let expires = google_expires_at();
        if !access.trim().is_empty() && expires > now + 60 {
            self.drive_with_access_token(access);
            return;
        }
        let refresh = google_refresh_token();
        let client_id = google_client_id();
        if !refresh.trim().is_empty() && !client_id.trim().is_empty() {
            let state = match self_state_clone() {
                Some(st) => st,
                None => return,
            };
            let form = format!(
                "client_id={}&grant_type=refresh_token&refresh_token={}",
                url_encode_form(&client_id),
                url_encode_form(&refresh)
            );
            fetch_request(
                "https://oauth2.googleapis.com/token",
                "POST",
                "",
                Some("application/x-www-form-urlencoded"),
                Some(form),
                true,
                move |result| {
                    let mut s = state.borrow_mut();
                    match result {
                        Ok(text) => {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                                store_token_value(&v);
                            }
                            let tok = google_access_token();
                            if tok.trim().is_empty() {
                                s.sim.transfer_msg =
                                    "Google token refresh failed. Sign in again via Cloud upload."
                                        .to_string();
                                s.pending_drive = None;
                                s.scene_dirty = true;
                            } else {
                                s.drive_with_access_token(tok);
                            }
                        }
                        Err(e) => {
                            s.sim.transfer_msg = format!("Google token refresh failed: {e}");
                            s.pending_drive = None;
                            s.scene_dirty = true;
                        }
                    }
                },
            );
            return;
        }
        if !client_id.trim().is_empty() {
            self.drive_sign_in_gis();
            return;
        }
        self.pending_drive = None;
        self.sim.transfer_msg = "No Google sign-in yet. Paste 'GOOGLE_CLIENT <id>.apps.googleusercontent.com' via Import code (see README), then try again — or paste 'TOKEN <access-token>'.".to_string();
        self.scene_dirty = true;
    }

    fn drive_sign_in_gis(&mut self) {
        let client_id = google_client_id();
        let state = match self_state_clone() {
            Some(st) => st,
            None => return,
        };
        let global = js_sys::global();
        let google = match js_sys::Reflect::get(&global, &wasm_bindgen::JsValue::from_str("google"))
        {
            Ok(v) => v,
            Err(_) => {
                self.pending_drive = None;
                self.sim.transfer_msg =
                    "Google sign-in library not loaded yet — wait a moment and retry.".to_string();
                self.scene_dirty = true;
                return;
            }
        };
        let accounts =
            match js_sys::Reflect::get(&google, &wasm_bindgen::JsValue::from_str("accounts")) {
                Ok(v) => v,
                Err(_) => return,
            };
        let oauth2 =
            match js_sys::Reflect::get(&accounts, &wasm_bindgen::JsValue::from_str("oauth2")) {
                Ok(v) => v,
                Err(_) => return,
            };
        let init_fn = match js_sys::Reflect::get(
            &oauth2,
            &wasm_bindgen::JsValue::from_str("initTokenClient"),
        )
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        {
            Some(f) => f,
            None => {
                self.pending_drive = None;
                self.sim.transfer_msg = "Google sign-in unavailable in this browser.".to_string();
                self.scene_dirty = true;
                return;
            }
        };
        let cfg = js_sys::Object::new();
        let set = |k: &str, v: &str| {
            let _ = js_sys::Reflect::set(
                &cfg,
                &wasm_bindgen::JsValue::from_str(k),
                &wasm_bindgen::JsValue::from_str(v),
            );
        };
        set("client_id", &client_id);
        set("scope", DRIVE_SCOPE);
        let cb = Closure::wrap(Box::new(move |resp: wasm_bindgen::JsValue| {
            let access =
                js_sys::Reflect::get(&resp, &wasm_bindgen::JsValue::from_str("access_token"))
                    .ok()
                    .and_then(|v| v.as_string())
                    .unwrap_or_default();
            let err = js_sys::Reflect::get(&resp, &wasm_bindgen::JsValue::from_str("error"))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default();
            let mut st = state.borrow_mut();
            if access.trim().is_empty() {
                st.pending_drive = None;
                st.sim.transfer_msg = if is_sign_in_cancel(&err) {
                    SIGN_IN_CANCELLED.to_string()
                } else if err.trim().is_empty() {
                    "Google sign-in returned no token.".to_string()
                } else {
                    format!("Google sign-in failed: {err}")
                };
                st.scene_dirty = true;
                return;
            }
            store_drive_tokens(&access, "", 3600);
            st.sim.transfer_msg = "Signed in to Google. Continuing cloud transfer...".to_string();
            st.scene_dirty = true;
            st.drive_with_access_token(access);
        }) as Box<dyn FnMut(wasm_bindgen::JsValue)>);
        let _ = js_sys::Reflect::set(
            &cfg,
            &wasm_bindgen::JsValue::from_str("callback"),
            &cb.as_ref().clone(),
        );
        let client_v = match init_fn.call1(&oauth2, &cfg) {
            Ok(v) => v,
            Err(_) => {
                self.pending_drive = None;
                self.sim.transfer_msg = "Google sign-in failed to start.".to_string();
                self.scene_dirty = true;
                return;
            }
        };
        cb.forget(); // one-shot per click; game-lifetime leak intentional.
        let req_fn = match js_sys::Reflect::get(
            &client_v,
            &wasm_bindgen::JsValue::from_str("requestAccessToken"),
        )
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        {
            Some(f) => f,
            None => return,
        };
        let _ = req_fn.call1(&client_v, &js_sys::Object::new());
    }

    fn drive_with_access_token(&mut self, token: String) {
        let Some(op) = self.pending_drive.take() else {
            return;
        };
        let Some(state) = self_state_clone() else {
            return;
        };
        match op {
            PendingDriveOp::FetchForUpload { save, local_slot } => {
                let list_url = drive_list_slots_url();
                let tok = token.clone();
                fetch_json(&list_url, "GET", tok.trim(), None, move |result| {
                    let files = match result {
                        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
                            Ok(v) => drive_find_slot_files(&v),
                            Err(e) => {
                                let mut s = state.borrow_mut();
                                s.sim.transfer_msg = format!("Google Drive lookup failed: {e}");
                                s.scene_dirty = true;
                                return;
                            }
                        },
                        Err(e) => {
                            let mut s = state.borrow_mut();
                            s.sim.transfer_msg = format!("Google Drive lookup failed: {e}");
                            s.scene_dirty = true;
                            return;
                        }
                    };
                    let bank = CloudSlotBank {
                        write_ids: files.write_ids.clone(),
                        ..CloudSlotBank::default()
                    };
                    fetch_cloud_slots_web(state, token, files, 0, bank, move |s, res| {
                        match res {
                            Ok(cloud) => {
                                s.sim.open_cloud_upload_picker(*save, local_slot, cloud);
                                s.panel = Panel::SlotPicker;
                            }
                            Err(e) => s.sim.transfer_msg = e,
                        }
                        s.scene_dirty = true;
                    });
                });
            }
            PendingDriveOp::FetchForDownload => {
                let list_url = drive_list_slots_url();
                let tok = token.clone();
                fetch_json(&list_url, "GET", tok.trim(), None, move |result| {
                    let files = match result {
                        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
                            Ok(v) => drive_find_slot_files(&v),
                            Err(e) => {
                                let mut s = state.borrow_mut();
                                s.sim.transfer_msg = format!("Google Drive lookup failed: {e}");
                                s.scene_dirty = true;
                                return;
                            }
                        },
                        Err(e) => {
                            let mut s = state.borrow_mut();
                            s.sim.transfer_msg = format!("Google Drive lookup failed: {e}");
                            s.scene_dirty = true;
                            return;
                        }
                    };
                    let bank = CloudSlotBank {
                        write_ids: files.write_ids.clone(),
                        ..CloudSlotBank::default()
                    };
                    fetch_cloud_slots_web(state, token, files, 0, bank, move |s, res| {
                        match res {
                            Ok(cloud) => {
                                if s.sim.open_cloud_download_picker(cloud) {
                                    s.panel = Panel::SlotPicker;
                                }
                            }
                            Err(e) => s.sim.transfer_msg = e,
                        }
                        s.scene_dirty = true;
                    });
                });
            }
            PendingDriveOp::UploadSlot {
                code,
                local_slot,
                cloud_slot,
                existing_file_id,
            } => {
                if let Some(id) = existing_file_id.filter(|s| !s.trim().is_empty()) {
                    self.drive_upload_slot_with_token(
                        token,
                        local_slot,
                        cloud_slot,
                        code,
                        Some(id),
                    );
                } else {
                    let list_url = drive_list_slots_url();
                    let tok = token.clone();
                    fetch_json(&list_url, "GET", tok.trim(), None, move |result| {
                        let mut s = state.borrow_mut();
                        let found = match result {
                            Ok(text) => serde_json::from_str::<serde_json::Value>(&text)
                                .ok()
                                .and_then(|v| {
                                    drive_find_slot_files(&v)
                                        .write_ids
                                        .get(cloud_slot as usize)
                                        .and_then(|o| o.clone())
                                }),
                            Err(e) => {
                                s.sim.transfer_msg = format!("Google Drive lookup failed: {e}");
                                s.scene_dirty = true;
                                return;
                            }
                        };
                        s.drive_upload_slot_with_token(token, local_slot, cloud_slot, code, found);
                    });
                }
            }
        }
    }

    fn drive_upload_slot_with_token(
        &mut self,
        token: String,
        local_slot: u8,
        cloud_slot: u8,
        code: String,
        existing: Option<String>,
    ) {
        let state = match self_state_clone() {
            Some(st) => st,
            None => return,
        };
        let url = drive_upload_url(existing.as_deref());
        let (method, ctype, body) = match &existing {
            Some(_) => (
                "PATCH",
                "text/plain; charset=UTF-8".to_string(),
                code.clone(),
            ),
            None => {
                let (body, ctype) = drive_create_slot_body(cloud_slot, &code);
                ("POST", ctype, body)
            }
        };
        fetch_raw(&url, method, token.trim(), &ctype, body, move |result| {
            let mut s = state.borrow_mut();
            s.sim.transfer_msg = match result {
                Ok(()) => format!(
                    "Uploaded Local Slot {} to Cloud Slot {} (Google Drive app data folder). Download anywhere signed in to the same Google account.",
                    local_slot + 1,
                    cloud_slot + 1
                ),
                Err(e) => format!("Google Drive upload failed: {e}"),
            };
            s.scene_dirty = true;
        });
    }
}

enum PendingDriveOp {
    FetchForUpload {
        save: Box<Save>,
        local_slot: u8,
    },
    FetchForDownload,
    UploadSlot {
        code: String,
        local_slot: u8,
        cloud_slot: u8,
        existing_file_id: Option<String>,
    },
}

fn fetch_cloud_slots_web<F>(
    state: Rc<RefCell<State>>,
    token: String,
    files: DriveSlotFiles,
    mut idx: usize,
    bank: CloudSlotBank,
    on_done: F,
) where
    F: FnOnce(&mut State, Result<CloudSlotBank, String>) + 'static,
{
    while idx < CLOUD_SLOT_COUNT && files.read_ids[idx].is_none() {
        idx += 1;
    }
    if idx >= CLOUD_SLOT_COUNT {
        let mut s = state.borrow_mut();
        on_done(&mut s, Ok(bank));
        return;
    }
    let id = files.read_ids[idx].clone().unwrap_or_default();
    let url = drive_download_url(&id);
    let tok = token.clone();
    fetch_text(&url, tok.trim(), move |result| match result {
        Ok(text) => {
            let mut bank = bank;
            if let Ok(save) = hs_core::decode_save_code(text.trim()) {
                bank.slots[idx] = Some(save);
            }
            fetch_cloud_slots_web(state, token, files, idx + 1, bank, on_done);
        }
        Err(e) => {
            let mut s = state.borrow_mut();
            on_done(&mut s, Err(format!("Google Drive download failed: {e}")));
        }
    });
}

fn load_bank() -> SlotBank {
    let win = web_sys::window().unwrap();
    if let Some(storage) = win.local_storage().ok().flatten() {
        if let Ok(Some(s)) = storage.get_item(SAVE_KEY) {
            // from_json migrates a legacy single-save blob into slot 1.
            return SlotBank::from_json(&s);
        }
    }
    SlotBank::default()
}
fn store_save(sim: &mut Sim) {
    // Persist time = last local write; dates the compare/slot cards and
    // drives newer-side detection. The wasm clock is fed from Date.now()
    // each frame; 0 before boot must not erase a real stamp.
    let now = hs_core::save::wall_now_ms();
    if now > 0 {
        sim.save.saved_at_ms = now;
    }
    // The running save lives in the active slot; sync into the bank, then
    // persist all three slots + active index under the existing key.
    sim.sync_active_to_bank();
    let json = sim.slots.to_json();
    if json.is_empty() {
        return;
    }
    let win = web_sys::window().unwrap();
    if let Some(storage) = win.local_storage().ok().flatten() {
        let _ = storage.set_item(SAVE_KEY, &json);
    }
}

impl State {
    fn apply(&mut self, a: UiAction) {
        self.scene_dirty = true; // cont686 H1
        if self.transfer(&a) {
            return;
        }
        let is_res = matches!(a, UiAction::CycleResScale);
        let accepted_import = matches!(a, UiAction::UseIncomingSave);
        hs_render::apply_action(
            &mut self.sim,
            &mut self.panel,
            &mut self.page,
            a,
            &mut self.dirty,
        );
        // The compare dialog's accept applied the imported save: persist
        // it exactly like the direct import paths used to.
        if accepted_import && self.sim.pending_import.is_none() {
            store_save(&mut self.sim);
            self.dirty = true;
        }
        if is_res {
            self.apply_res_mode();
        }
    }
    /// Size the canvas DISPLAY (CSS) to the saved resolution mode, live
    /// at any browser zoom / display scale. The backing store ALWAYS
    /// stays W x H: blit() putImageData's the 640x300 framebuffer at the
    /// origin, so changing canvas.width would crop/scale the upload.
    ///
    /// Dynamic (factor 0) is the fractional letterbox fill of the CSS
    /// content box; the browser's own zoom/DPR scaling makes its painted
    /// physical size zoom-invariant (content_css * (dpr*vv) is the
    /// physical viewport). Fixed 1x/2x use monkeystory's physical-target
    /// model: the nominal size is factor*stage in DEVICE px, clamped
    /// (shrink only, aspect kept) to the physical content box, then
    /// converted back through the live divisor k = devicePixelRatio *
    /// visualViewport.scale. That /k is what the old fixed CSS-px nominal
    /// lacked: at low zoom k<1 inflates the CSS size so the painted
    /// physical size does not shrink with the page, and at high zoom /
    /// DSF-only changes the uniform clamp + per-frame poll keep it fitted
    /// and centered. Pointer mapping still goes through the displayed
    /// rect (fetch_rect / letterbox).
    fn apply_res_mode(&mut self) {
        let factor = hs_core::res_scale_factor(self.sim.save.res_scale);
        let win = web_sys::window().unwrap();
        let vw = win
            .inner_width()
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(960.0);
        let vh = win
            .inner_height()
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(450.0);
        // Live CSS->device scale. Chromium folds page zoom into
        // devicePixelRatio and leaves visualViewport.scale at 1;
        // Safari-style percent/pinch zoom rides visualViewport.scale
        // while DPR stays at the display scale. k is the zoom/DPI
        // divisor (monkeystory fitCanvas).
        let dpr = win.device_pixel_ratio().max(0.0001);
        let vv_scale = win
            .visual_viewport()
            .map(|vv| vv.scale())
            .unwrap_or(1.0)
            .max(0.0001);
        let k = dpr * vv_scale;
        // Layout content box in CSS px: .wrap padding 16*2, plus the
        // in-flow note/gap/padding vertical budget.
        let avail_w = (vw - 32.0).max(1.0);
        let avail_h = (vh - 64.0).max(1.0);
        let (dw, dh) = if factor == 0 {
            // Dynamic: fractional letterbox fill. avail_css * k is the
            // physical box, so the browser zoom/DPR paint is invariant.
            hs_render::css_fit_size(avail_w, avail_h, 0)
        } else {
            // Fixed 1x/2x: nominal PHYSICAL device size, a uniform
            // aspect-preserved shrink clamp to the physical box, then
            // physical -> CSS through k so page zoom never changes the
            // painted physical size (only the CSS px inverse-scale).
            let bw = W as f64;
            let bh = H as f64;
            let box_w = avail_w * k;
            let box_h = avail_h * k;
            let mut pw = bw * (factor as f64);
            let mut ph = bh * (factor as f64);
            let s = if pw > box_w || ph > box_h {
                (box_w / pw).min(box_h / ph).clamp(0.0001, 1.0)
            } else {
                1.0
            };
            pw = (pw * s).floor().max(1.0);
            ph = (ph * s).floor().max(1.0);
            ((pw / k).round().max(1.0), (ph / k).round().max(1.0))
        };
        let el: web_sys::Element = self.canvas.clone().into();
        if let Ok(html) = el.dyn_into::<web_sys::HtmlElement>() {
            let _ = html.style().set_property("width", &format!("{dw:.0}px"));
            let _ = html.style().set_property("height", &format!("{dh:.0}px"));
        }
        // 2.0.0: device-resolution backing store. The CSS box stays dw x dh
        // (set above); blit maps the 640x300 stage onto these physical px so
        // vector replay + image draws are crisp under DPR/zoom. Cap the
        // longest side to bound pinch-zoom/huge-DPR allocation.
        let mut bw = (dw * k).round().max(W as f64) as u32;
        let mut bh = (dh * k).round().max(H as f64) as u32;
        let longest = bw.max(bh);
        if longest > 4096 {
            let f = 4096.0 / longest as f64;
            bw = (bw as f64 * f).round() as u32;
            bh = (bh as f64 * f).round() as u32;
        }
        self.canvas.set_width(bw);
        self.canvas.set_height(bh);
        self.rect_cache = None;
        self.scene_dirty = true;
    }
    fn press_at_id(&mut self, gx: f64, gy: f64, pid: i32) {
        self.scene_dirty = true; // cont686 H1
        self.mouse = (gx, gy);
        self.renderer.mouse = (gx as f32, gy as f32);
        self.ptr.press(
            &mut self.sim,
            &self.zones,
            &mut self.renderer.mouse_down,
            pid,
            gx,
            gy,
        );
    }
    fn release_at(&mut self, gx: f64, gy: f64) {
        self.release_at_id(gx, gy, -1);
    }
    fn release_at_id(&mut self, gx: f64, gy: f64, pid: i32) {
        self.scene_dirty = true; // cont686 H1
        self.mouse = (gx, gy);
        self.renderer.mouse = (gx as f32, gy as f32);
        let was_results = self.sim.phase == Phase::Results;
        if let Some(a) = self.ptr.release(
            &mut self.sim,
            &self.zones,
            &mut self.renderer.mouse_down,
            pid,
            gx,
            gy,
        ) {
            if was_results {
                self.dirty = true; // web superset: Results->Menu latch marks save dirty
            }
            self.apply(a);
        }
    }
    /// Tab hidden (visibilitychange): Flash delivers releaseOutside (NOT release).
    /// Combat charge cancels silently; menu pending runs only 1194/1460 setups.
    fn blur_release(&mut self) {
        self.ptr.blur(&mut self.sim, &mut self.renderer.mouse_down);
        store_save(&mut self.sim);
        self.dirty = false;
    }
    /// Present the frame. `cmds` is the vector command stream (None for the
    /// all-raster quality). A record-only pass leaves the CPU framebuffer
    /// stale (`cpu_valid == false`); when the frame must be presented via the
    /// bit-exact raster path (no vector stream, or a replay failure), restore
    /// the pre-pass RenderState and re-render rasterized first so the upload
    /// is the exact frame rather than stale pixels.
    fn blit(&mut self, cmds: Option<Vec<DrawCmd>>, cpu_valid: bool, ui_state: Option<RenderState>) {
        // 2.0.0: replay the recorded vector stream to the device-resolution
        // canvas; unsupported effects or a replay failure fall back to the
        // bit-exact CPU frame. The visible ctx is never raw putImageData (its
        // backing is physical px); the raster path stages through a 640x300
        // offscreen canvas and drawImage-scales it.
        if cmds.is_none() && !cpu_valid {
            if let Some(state) = ui_state {
                self.renderer.restore_state(state);
                self.renderer.render_into(
                    &self.sim,
                    &self.pack,
                    self.panel,
                    self.page,
                    &mut self.fb,
                    &mut self.zones,
                );
            }
        }
        let t0 = if self.prof.on {
            Some(perf_now_ms())
        } else {
            None
        };
        let dev_w = self.canvas.width() as f64;
        let dev_h = self.canvas.height() as f64;
        {
            let State {
                replay,
                ctx,
                pack,
                fb,
                ..
            } = &mut *self;
            let replayed = match cmds {
                Some(c) => replay.try_replay(ctx, pack, c, dev_w, dev_h, &fb.pixels),
                None => false,
            };
            if !replayed {
                replay.fallback(ctx, &fb.pixels, dev_w, dev_h);
            }
            fb.reset_dirty();
        }
        if let Some(t) = t0 {
            self.prof.upload_ms += perf_now_ms() - t;
            self.prof.uploads += 1;
        }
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
impl State {
    /// cont686 H17: cached rect (invalidated on resize/scroll); falls back to a
    /// live fetch when the cache is cold. Identical math to to_game().
    #[allow(clippy::wrong_self_convention)] // &mut needed for rect cache (cont913)
    fn to_game_cached(&mut self, cx: f64, cy: f64) -> (f64, f64) {
        if self.rect_cache.is_none() {
            self.rect_cache = Some(fetch_rect(&self.canvas));
        }
        let (left, top, cw, ch, bl, bt) = self.rect_cache.unwrap();
        let (scale, ox, oy) = hs_render::letterbox_fit(cw, ch);
        hs_render::letterbox_to_game(cx, cy, scale, ox, oy, left + bl, top + bt)
    }
    fn invalidate_rect(&mut self) {
        self.rect_cache = None;
        self.scene_dirty = true;
    }
    /// Browser page zoom / visual-viewport scale can change DPR without any
    /// resize or ResizeObserver event (Chromium fires none for DSF-only
    /// changes; at 30%/110%+ the inline CSS size and cached pointer rect go
    /// stale). Poll the live metrics each rAF and, on any change, re-run the
    /// full presentation fit: apply_res_mode handles Dynamic and fixed
    /// 1x/2x with the live dpr*vv physical/k divisor and already invalidates
    /// the pointer rect. The first sample only records the baseline; the
    /// boot fit in start() sized the canvas. Mirrors monkeystory fitCanvas's
    /// per-frame dpr/vv/viewport/mode re-check; HunterStory keeps its
    /// flexbox + letterbox centering and Rust pointer mapping, so no
    /// absolute/translate stage transform is ported.
    fn poll_presentation(&mut self) {
        let Some(win) = web_sys::window() else {
            return;
        };
        let dpr = win.device_pixel_ratio();
        let vv_scale = win.visual_viewport().map(|vv| vv.scale()).unwrap_or(1.0);
        let iw = win
            .inner_width()
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let ih = win
            .inner_height()
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let sig = (dpr, vv_scale, iw, ih);
        let changed = self.pres_sig.is_some_and(|old| old != sig);
        self.pres_sig = Some(sig);
        if changed {
            self.apply_res_mode();
        }
    }
}

type RafClosure = Closure<dyn FnMut(f64)>;

/// wasm entry point: build state, wire input listeners, kick the
/// rAF loop and paint the first frame synchronously.
#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
    let doc = web_sys::window().unwrap().document().unwrap();
    let canvas_el = doc.get_element_by_id("game").expect("#game canvas");
    let canvas: HtmlCanvasElement = canvas_el.dyn_into().unwrap();
    canvas.set_width(W);
    canvas.set_height(H);
    let ctx: CanvasRenderingContext2d = canvas
        .get_context("2d")
        .unwrap()
        .unwrap()
        .dyn_into()
        .unwrap();

    let pack = AssetPack::load();
    let renderer = Renderer::new(&pack);
    let state = Rc::new(RefCell::new(State {
        sim: Sim::new_with_bank(load_bank(), wall_now_ms_js()),
        renderer,
        pack,
        fb: Framebuffer::new(),
        panel: Panel::Intro,
        page: 0,
        zones: Vec::new(),
        mouse: (320.0, 150.0),
        ptr: hs_render::PointerState {
            active: None,
            charging: false,
            pending: None,
        },
        cursor_pointer: false,
        hover_fp: None,
        replay: vector_canvas::VectorReplayer::new(),
        last: 0.0,
        acc: 0.0,
        dirty: false,
        scene_dirty: true,
        prev_phase: Phase::Menu,
        rect_cache: None,
        prof: Prof::new(),
        canvas: canvas.clone(),
        ctx,
        pending_drive: None,
        pres_sig: None,
    }));
    STATE_KEY.with(|c| *c.borrow_mut() = Some(state.clone()));
    // Resolution mode from the save (1x/2x exact px; Dynamic = fit
    // window at boot size). Sets backing store + CSS size once.
    state.borrow_mut().apply_res_mode();

    // pointer events
    {
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |e: PointerEvent| {
            if e.button() != 0 {
                return;
            } // Flash buttons are primary-only; right/middle never press (cont545)
            let (gx, gy) = {
                let mut b = st.borrow_mut();
                b.scene_dirty = true;
                b.to_game_cached(e.client_x() as f64, e.client_y() as f64)
            };
            // Capture so a release outside the canvas still reaches release_at
            // (genuine releaseOutside; unclamped coords). Without this the bow
            // charge sticks forever on drag-outside releases (cont543).
            let _ = web_sys::Element::from(st.borrow().canvas.clone())
                .set_pointer_capture(e.pointer_id());
            st.borrow_mut().press_at_id(gx, gy, e.pointer_id());
        }) as Box<dyn FnMut(PointerEvent)>);
        canvas
            .add_event_listener_with_callback("pointerdown", f.as_ref().unchecked_ref())
            .unwrap();
        f.forget();
    }
    {
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |e: PointerEvent| {
            let (gx, gy) = {
                let mut b = st.borrow_mut();
                b.to_game_cached(e.client_x() as f64, e.client_y() as f64)
            };
            let mut s = st.borrow_mut();
            if s.ptr.active.map(|a| a != e.pointer_id()).unwrap_or(false) {
                return;
            }
            s.mouse = (gx, gy);
            s.renderer.mouse = (gx as f32, gy as f32);
            s.sim.cursor_x = gx;
            s.sim.cursor_y = gy;
            // cont789 NEW-29a: same hover gate as hs-app (exempt panels poll mouse).
            let exempt = s.sim.phase == Phase::Combat
                || matches!(
                    s.panel,
                    Panel::Options | Panel::Curiosity | Panel::AscendNag | Panel::AscendAlloc
                )
                || s.sim.save.dynascoretype;
            // While dragging (active pointer held), mouse-down states poll in
            // render (options digits) - options is exempt above; combat too.
            if exempt || s.ptr.active.is_some() {
                s.scene_dirty = true;
            } else {
                let fp = hit_test(&s.zones, gx as f32, gy as f32);
                if fp != s.hover_fp {
                    s.hover_fp = fp;
                    s.scene_dirty = true;
                }
            }
        }) as Box<dyn FnMut(PointerEvent)>);
        canvas
            .add_event_listener_with_callback("pointermove", f.as_ref().unchecked_ref())
            .unwrap();
        f.forget();
    }
    {
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |e: PointerEvent| {
            let (gx, gy) = {
                let mut b = st.borrow_mut();
                b.scene_dirty = true;
                b.to_game_cached(e.client_x() as f64, e.client_y() as f64)
            };
            st.borrow_mut().release_at_id(gx, gy, e.pointer_id());
        }) as Box<dyn FnMut(PointerEvent)>);
        canvas
            .add_event_listener_with_callback("pointerup", f.as_ref().unchecked_ref())
            .unwrap();
        f.forget();
    }
    {
        // pointercancel (browser takes over the gesture): releaseOutside semantics, no fire
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |_e: PointerEvent| {
            st.borrow_mut().blur_release();
        }) as Box<dyn FnMut(PointerEvent)>);
        canvas
            .add_event_listener_with_callback("pointercancel", f.as_ref().unchecked_ref())
            .unwrap();
        f.forget();
    }
    {
        // Window-level pointerup safety net: if capture somehow missed (denied/
        // unsupported), a release outside the canvas must still complete the
        // press as releaseOutside (coords unclamped; hit_test decides).
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |e: PointerEvent| {
            let mut s = st.borrow_mut();
            if s.ptr.charging || s.ptr.pending.is_some() {
                let (gx, gy) = s.to_game_cached(e.client_x() as f64, e.client_y() as f64);
                s.scene_dirty = true;
                s.release_at(gx, gy);
            }
        }) as Box<dyn FnMut(PointerEvent)>);
        web_sys::window()
            .unwrap()
            .add_event_listener_with_callback("pointerup", f.as_ref().unchecked_ref())
            .unwrap();
        f.forget();
    }
    {
        // lostpointercapture: capture ended without pointerup completing the
        // press (e.g. browser interrupt) -> releaseOutside semantics, no fire.
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |_e: PointerEvent| {
            let mut s = st.borrow_mut();
            if s.ptr.charging || s.ptr.pending.is_some() {
                s.blur_release();
            }
        }) as Box<dyn FnMut(PointerEvent)>);
        canvas
            .add_event_listener_with_callback("lostpointercapture", f.as_ref().unchecked_ref())
            .unwrap();
        f.forget();
    }
    {
        // Right-click over the canvas: Flash shows its player menu, never game
        // buttons; suppress the browser menu so the game owns the surface.
        let f = Closure::wrap(Box::new(move |e: web_sys::Event| {
            e.prevent_default();
        }) as Box<dyn FnMut(web_sys::Event)>);
        canvas
            .add_event_listener_with_callback("contextmenu", f.as_ref().unchecked_ref())
            .unwrap();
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
                " " | "q" | "w" | "e" | "a" | "s" | "d" | "P" | "J" | "!" | "?" => {
                    e.prevent_default()
                }
                _ => {}
            }
            let mut s = st.borrow_mut();
            s.scene_dirty = true;
            s.rect_cache = None; // cont686: keys may scroll/zoom; refresh rect lazily
            match e.key().as_str() {
                "q" => s.sim.select_hotkey(1),
                "w" => s.sim.select_hotkey(2),
                "e" => s.sim.select_hotkey(3),
                "a" => s.sim.select_hotkey(4),
                "s" => s.sim.select_hotkey(5),
                "d" => s.sim.select_hotkey(6),
                " " => {
                    // SWF Space handler lives on 1200_1 inside 1333: skills sub-view only (cont542)
                    if s.sim.phase == Phase::Menu && s.panel == Panel::Skills {
                        s.sim.toggle_shiftkeydown();
                    }
                }
                "Escape" => {
                    // SWF: no Escape handler anywhere (cont530)
                }
                "P" => {
                    if s.sim.phase == Phase::Combat {
                        s.sim.quit_to_results();
                        s.dirty = true;
                    }
                }
                "J" => {
                    if s.sim.phase == Phase::Combat {
                        s.sim.press_j()
                    }
                } // btn1443: shift+J only, combat-only (cont530)
                "!" => {
                    if s.sim.phase == Phase::Menu
                        && matches!(s.panel, Panel::Menu | Panel::Missions | Panel::Skills)
                    {
                        s.panel = Panel::DeleteConfirm;
                    }
                } // btn1210 hub only (cont530)
                "?" => {
                    if s.sim.phase == Phase::Menu && s.panel == Panel::Skills {
                        s.sim.save.badgx[3] = true;
                        s.sim.save.hasxbadge = true;
                        s.panel = Panel::SecretBadges;
                        s.sim.badge_seen_snap = s.sim.badge_seen_snapshot();
                        s.dirty = true;
                    } else if s.sim.phase == Phase::Combat {
                        s.sim.hit_testing = true;
                    }
                } // btn1443 '?': textColor 0 one-way (cont542)
                _ => {}
            }
        }) as Box<dyn FnMut(KeyboardEvent)>);
        win.add_event_listener_with_callback("keydown", f.as_ref().unchecked_ref())
            .unwrap();
        f.forget();
    }
    // Observe the canvas box: window/zoom-driven layout changes re-run the
    // full presentation fit in EVERY mode. apply_res_mode does the Dynamic
    // letterbox and the fixed 1x/2x physical/k clamp and already invalidates
    // the pointer rect. The rAF poll covers DSF/page-zoom-only changes that
    // fire no ResizeObserver event; this covers ordinary layout resizes.
    {
        let st = state.clone();
        let cb = Closure::wrap(Box::new(move |_entries: js_sys::Array| {
            let mut s = st.borrow_mut();
            s.apply_res_mode();
        }) as Box<dyn FnMut(js_sys::Array)>);
        let obs = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()).unwrap();
        let el: web_sys::Element = state.borrow().canvas.clone().into();
        obs.observe(&el);
        cb.forget();
        std::mem::forget(obs);
    }
    // cont686 H17: window resize re-fits the presentation in all modes;
    // scroll only shifts the canvas rect, so it invalidates the cached
    // pointer mapping without a size re-fit / full re-upload.
    {
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |_e: web_sys::Event| {
            let mut s = st.borrow_mut();
            s.apply_res_mode();
        }) as Box<dyn FnMut(web_sys::Event)>);
        web_sys::window()
            .unwrap()
            .add_event_listener_with_callback("resize", f.as_ref().unchecked_ref())
            .unwrap();
        f.forget();
    }
    {
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |_e: web_sys::Event| {
            let mut s = st.borrow_mut();
            s.invalidate_rect();
        }) as Box<dyn FnMut(web_sys::Event)>);
        web_sys::window()
            .unwrap()
            .add_event_listener_with_callback("scroll", f.as_ref().unchecked_ref())
            .unwrap();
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
        web_sys::window()
            .unwrap()
            .add_event_listener_with_callback("visibilitychange", f.as_ref().unchecked_ref())
            .unwrap();
        f.forget();
    }
    // pagehide (tab close/navigation): flush save synchronously (SWF flush-on-unload analog)
    {
        let st = state.clone();
        let f = Closure::wrap(Box::new(move |_e: web_sys::Event| {
            let mut s = st.borrow_mut();
            store_save(&mut s.sim);
        }) as Box<dyn FnMut(web_sys::Event)>);
        web_sys::window()
            .unwrap()
            .add_event_listener_with_callback("pagehide", f.as_ref().unchecked_ref())
            .unwrap();
        f.forget();
    }
    // rAF loop (self-handle + panic surfacing + synchronous first paint)
    {
        let st = state.clone();
        let handle: Rc<RefCell<Option<RafClosure>>> = Rc::new(RefCell::new(None));
        let h2 = handle.clone();
        let loop_fn = Closure::wrap(Box::new(move |ts: f64| {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut s = st.borrow_mut();
                s.poll_presentation();
                if s.last == 0.0 {
                    s.last = ts;
                }
                let dt = ((ts - s.last) / 1000.0).min(0.25);
                s.last = ts;
                s.acc += dt;
                let t0 = if s.prof.on { Some(perf_now_ms()) } else { None };
                let mut n = 0;
                while s.acc >= STEP && n < 5 {
                    s.sim.tick();
                    s.acc -= STEP;
                    n += 1;
                }
                // wasm has no std clock: keep hs-core's shared clock
                // current (save timestamps, compare dialog) from Date.now().
                hs_core::save::set_wasm_now_ms(wall_now_ms_js());
                if let Some(t) = t0 {
                    s.prof.tick_ms += perf_now_ms() - t;
                    s.prof.ticks += n as u64;
                }
                if n >= 5 && s.acc >= STEP {
                    s.acc = 0.0;
                } // drop debt (SWF skips frames, no fast-forward)
                  // cont686 H5: edge-triggered Results save (was every rAF while on Results)
                if s.sim.phase == Phase::Results && s.prev_phase != Phase::Results {
                    s.dirty = true;
                    s.scene_dirty = true;
                }
                s.prev_phase = s.sim.phase;
                if s.dirty {
                    let t0 = if s.prof.on { Some(perf_now_ms()) } else { None };
                    store_save(&mut s.sim);
                    if let Some(t) = t0 {
                        s.prof.save_ms += perf_now_ms() - t;
                        s.prof.saves += 1;
                    }
                    s.dirty = false;
                }
                // cont686 H1: skip render+blit when the scene cannot have changed
                let animated = n > 0 && (s.sim.phase == Phase::Combat || s.sim.now_picking);
                if animated || s.scene_dirty {
                    s.scene_dirty = false;
                    let t0 = if s.prof.on { Some(perf_now_ms()) } else { None };
                    let (panel, page) = (s.panel, s.page);
                    let record_only = s.sim.is_vector_quality();
                    let ui_state = if record_only {
                        Some(s.renderer.snapshot_state())
                    } else {
                        None
                    };
                    let mut cmds = None;
                    let mut cpu_valid = !record_only;
                    {
                        let State {
                            renderer,
                            sim,
                            pack,
                            fb,
                            zones,
                            replay,
                            ..
                        } = &mut *s;
                        if let Some(old) = replay.take_recycled_commands() {
                            fb.recycle_commands(old);
                        }
                        if record_only {
                            fb.start_recording_only();
                        }
                        renderer.render_into(sim, pack, panel, page, fb, zones);
                        if record_only {
                            cmds = fb.take_commands();
                            let needs_raster = cmds.as_ref().is_none_or(|c| {
                                c.is_empty()
                                    || c.iter().any(|cmd| cmd.raster_effect_rect().is_some())
                            });
                            if needs_raster {
                                if let Some(state) = ui_state {
                                    renderer.restore_state(state);
                                }
                                renderer.render_into(sim, pack, panel, page, fb, zones);
                                cpu_valid = true;
                            }
                        }
                    } // cont686 H13
                    let hov = match hit_test(&s.zones, s.mouse.0 as f32, s.mouse.1 as f32) {
                        Some(UiAction::SpendSkill(n, _)) => Some(n),
                        _ => None,
                    };
                    if s.sim.note_popup_hover(hov) {
                        s.scene_dirty = true;
                    } // cont472 parity + settling render
                    if let Some(t) = t0 {
                        s.prof.render_ms += perf_now_ms() - t;
                        s.prof.renders += 1;
                    }
                    // Hover cursor: pointer over any clickable zone (cont641 #9).
                    let over_zone =
                        hit_test(&s.zones, s.mouse.0 as f32, s.mouse.1 as f32).is_some();
                    if over_zone != s.cursor_pointer {
                        s.cursor_pointer = over_zone;
                        let el: web_sys::Element = s.canvas.clone().into();
                        if let Ok(html) = el.dyn_into::<web_sys::HtmlElement>() {
                            let _ = html.style().set_property(
                                "cursor",
                                if over_zone { "pointer" } else { "default" },
                            );
                        }
                    }
                    s.blit(cmds, cpu_valid, ui_state);
                } else if s.prof.on {
                    s.prof.skipped += 1;
                }
                s.prof.maybe_log();
            }));
            if r.is_err() {
                if let Some(d) = web_sys::window().and_then(|w| w.document()) {
                    d.set_title("HS PANIC in rAF");
                }
            }
            let cb = h2.borrow();
            if let Some(f) = cb.as_ref() {
                let _ = web_sys::window()
                    .unwrap()
                    .request_animation_frame(f.as_ref().unchecked_ref());
            }
        }) as Box<dyn FnMut(f64)>);
        *handle.borrow_mut() = Some(loop_fn);
        // synchronous first paint so the menu is visible even if rAF is throttled
        {
            let mut s = state.borrow_mut();
            let (panel, page) = (s.panel, s.page);
            let record_only = s.sim.is_vector_quality();
            let ui_state = if record_only {
                Some(s.renderer.snapshot_state())
            } else {
                None
            };
            let mut cmds = None;
            let mut cpu_valid = !record_only;
            {
                let State {
                    renderer,
                    sim,
                    pack,
                    fb,
                    zones,
                    replay,
                    ..
                } = &mut *s;
                if let Some(old) = replay.take_recycled_commands() {
                    fb.recycle_commands(old);
                }
                if record_only {
                    fb.start_recording_only();
                }
                renderer.render_into(sim, pack, panel, page, fb, zones);
                if record_only {
                    cmds = fb.take_commands();
                    let needs_raster = cmds.as_ref().is_none_or(|c| {
                        c.is_empty() || c.iter().any(|cmd| cmd.raster_effect_rect().is_some())
                    });
                    if needs_raster {
                        if let Some(state) = ui_state {
                            renderer.restore_state(state);
                        }
                        renderer.render_into(sim, pack, panel, page, fb, zones);
                        cpu_valid = true;
                    }
                }
            } // cont686 H13
            s.blit(cmds, cpu_valid, ui_state);
        }
        let _ = web_sys::window()
            .unwrap()
            .request_animation_frame(handle.borrow().as_ref().unwrap().as_ref().unchecked_ref());
    }
}
