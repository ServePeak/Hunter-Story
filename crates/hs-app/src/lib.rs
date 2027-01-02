//! hs-app: single winit+wgpu shell for macOS/Windows/Linux/iOS/Android.
//!
//! All game logic lives in hs-core; all drawing in hs-render. This file only:
//! loads assets+save, maps input, fixed-steps Sim at 30 Hz, blits the framebuffer.
#![allow(clippy::neg_cmp_op_on_partial_ord)] // deliberate NaN guards (cont357 parity)
#![allow(clippy::collapsible_if)] // nested badge gates are not collapsible (cont913)

use hs_assets::AssetPack;
use hs_core::cloud::{
    drive_create_slot_body, drive_download_url, drive_error_detail, drive_find_slot_files,
    drive_list_slots_url, drive_upload_url, is_sign_in_cancel, url_encode, DriveSlotFiles,
    CLOUD_SLOT_COUNT, DRIVE_SCOPE, SIGN_IN_CANCELLED,
};
use hs_core::{CloudSlotBank, Phase, Save, Sim, SlotBank, SlotChoice, SlotFlow};
use hs_render::{hit_test, Framebuffer, Panel, Renderer, UiAction, Zone, H, W};
use std::sync::Arc;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

// Round 9: mimalloc removed. Fresh interleaved A/B on AssetPack::load
// through this crate (system vs mimalloc, n=3): load time and peak RSS
// tied (medians 64.3ms vs 62.4ms, ~25.8MB both), while mimalloc cost
// +138,272 B of binary. The cont952-era -22% pack_load claim did not
// reproduce on the current loader; system allocator everywhere now
// (which also removes the Android/iOS dlopen TLS caveat by construction).

const STEP: f64 = 1.0 / 30.0;

/// App-private writable directory set at startup on Android/iOS (where
/// cwd is unwritable: Android NativeActivity cwd is "/", iOS app cwd is
/// read-only). Set before first save access; see android_main/run().
static MOBILE_SAVE_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Blit-uniform upload cache key: (surface w,h, viewport w,h, res_scale).
/// Module-level (not fn-local) so `drop_gpu` can reset it — a rebuilt
/// uniform buffer is zeroed, and an unchanged key would otherwise skip
/// the re-upload forever (stage drawn at wrong size/offset).
static LAST_UNI: std::sync::Mutex<(u32, u32, u32, u32, u8)> =
    std::sync::Mutex::new((0, 0, 0, 0, 255));

fn save_path() -> std::path::PathBuf {
    // cont789 NEW-37a: resolve once (env read at first call - same semantics);
    // was create_dir_all + 2 exists() stats per edge-triggered save.
    static CACHED: std::sync::LazyLock<std::path::PathBuf> =
        std::sync::LazyLock::new(resolve_save_path);
    CACHED.clone()
}

/// is the desktop path; the mobile_save_path_is_absolute test asserts the
/// injected-dir branch yields an absolute path (the Android/iOS bug was a
/// cwd-relative fallthrough into a read-only "/").
#[cfg(test)]
fn save_path_for_test() -> std::path::PathBuf {
    resolve_save_path_with(None)
}
fn resolve_save_path() -> std::path::PathBuf {
    resolve_save_path_with(MOBILE_SAVE_DIR.get().map(|p| p.as_path()))
}
fn resolve_save_path_with(mobile_dir: Option<&std::path::Path>) -> std::path::PathBuf {
    // HS_SAVE_DIR override (tests/automation)
    if let Ok(d) = std::env::var("HS_SAVE_DIR") {
        return std::path::PathBuf::from(d).join("hunterstory_save.json");
    }
    // Android/iOS: app-private dir injected at startup (cwd is read-only).
    if let Some(dir) = mobile_dir {
        let _ = std::fs::create_dir_all(dir);
        return dir.join("hunterstory_save.json");
    }
    // macOS .app: ~/Library/Application Support/HunterStory/hunterstory_save.json
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            let dir =
                std::path::PathBuf::from(home).join("Library/Application Support/HunterStory");
            let _ = std::fs::create_dir_all(&dir);
            // App Support is canonical; fall back to a cwd-relative save only
            // when no App Support save exists yet (dev runs in the repo).
            let app_save = dir.join("hunterstory_save.json");
            if app_save.exists() {
                return app_save;
            }
            let local = std::path::PathBuf::from("hunterstory_save.json");
            if local.exists() {
                return local;
            }
            return app_save;
        }
    }
    // Desktop (Windows/Linux dev runs): cwd-relative, writable there.
    // Mobile never reaches here: MOBILE_SAVE_DIR is set in android_main /
    // run() before the first save access.
    std::path::PathBuf::from("hunterstory_save.json")
}

fn load_bank() -> SlotBank {
    let path = save_path();
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut bank = SlotBank::from_json(&text);
    // Saves written before timestamps existed deserialize to 0. The file's
    // own modification time is the local save's last-write time
    // (Steam-style), so the compare dialog can still date this device and
    // tell whether an imported/cloud save is actually newer. Backfill the
    // active slot (legacy installs have their single save in slot 1).
    let active = bank.active as usize;
    if let Some(slot) = bank.slots.get_mut(active).and_then(|o| o.as_mut()) {
        if slot.saved_at_ms == 0 {
            if let Ok(meta) = std::fs::metadata(&path) {
                if let Ok(mt) = meta.modified() {
                    if let Ok(dur) = mt.duration_since(std::time::UNIX_EPOCH) {
                        slot.saved_at_ms = dur.as_millis() as u64;
                    }
                }
            }
        }
    }
    bank
}

fn store_save(sim: &mut Sim) {
    // Persist time = last local write; the compare dialog uses it to date
    // "this device" and detect the newer side. now==0 only before the wasm
    // clock boots; never overwrite a real stamp with it.
    let now = hs_core::save::wall_now_ms();
    if now > 0 {
        sim.save.saved_at_ms = now;
    }
    // The running save lives in the active slot; sync it into the bank, then
    // persist all three slots + active index atomically.
    sim.sync_active_to_bank();
    let json = sim.slots.to_json();
    if json.is_empty() {
        return;
    }
    let path = save_path();
    // Atomic replace: a crash mid-write must not corrupt the previous save
    // (SWF Flush writes .sol atomically-ish; direct truncation could lose progress).
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, &json).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}
/// HS_PROFILE=1 timing accumulators (cont686 H1 harness): rolling 1s log of
/// tick/render/upload/save ms + counts. Zero-cost when disabled (one branch).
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
    window_start: Option<Instant>,
    // cont688: HS_PROFILE=<path> appends one JSON line/sec for tooling;
    // HS_PROFILE_OVERLAY=1 draws the last window as on-screen text.
    log_path: Option<String>,
    overlay: bool,
    last_line: String,
}
impl Prof {
    fn new() -> Self {
        let v = std::env::var("HS_PROFILE").ok();
        let on = v.is_some();
        // valueless/1/true -> stderr only; any other value is a file path
        let log_path = v.filter(|x| !x.is_empty() && x != "1" && x != "true");
        let overlay = std::env::var_os("HS_PROFILE_OVERLAY").is_some();
        Self {
            on,
            log_path,
            overlay,
            ..Default::default()
        }
    }
    fn maybe_log(&mut self) {
        if !self.on {
            return;
        }
        let now = Instant::now();
        let start = match self.window_start {
            Some(s) => s,
            None => {
                self.window_start = Some(now);
                return;
            }
        };
        if (now - start).as_secs_f64() < 1.0 {
            return;
        }
        let line = format!("[HS_PROFILE] tick {:.2}ms x{} | render {:.2}ms x{} | upload {:.2}ms x{} | save {:.2}ms x{} | skipped {}",
            self.tick_ms / (self.ticks.max(1) as f64), self.ticks,
            self.render_ms / (self.renders.max(1) as f64), self.renders,
            self.upload_ms / (self.uploads.max(1) as f64), self.uploads,
            self.save_ms / (self.saves.max(1) as f64), self.saves,
            self.skipped);
        eprintln!("{line}");
        self.last_line = line;
        if let Some(path) = self.log_path.clone() {
            let j = format!("{{\"tick_us\":{:.1},\"ticks\":{},\"render_us\":{:.1},\"renders\":{},\"upload_us\":{:.1},\"uploads\":{},\"save_us\":{:.1},\"saves\":{},\"skipped\":{}}}",
                self.tick_ms * 1000.0 / (self.ticks.max(1) as f64), self.ticks,
                self.render_ms * 1000.0 / (self.renders.max(1) as f64), self.renders,
                self.upload_ms * 1000.0 / (self.uploads.max(1) as f64), self.uploads,
                self.save_ms * 1000.0 / (self.saves.max(1) as f64), self.saves,
                self.skipped);
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                let _ = writeln!(f, "{j}");
            }
        }
        let keep = (self.log_path.clone(), self.overlay, self.last_line.clone());
        *self = Self {
            on: true,
            log_path: keep.0,
            overlay: keep.1,
            last_line: keep.2,
            window_start: Some(now),
            ..Default::default()
        };
    }
}

struct App {
    sim: Sim,
    renderer: Renderer,
    pack: AssetPack,
    fb: Framebuffer,
    panel: Panel,
    page: i32,
    zones: Vec<Zone>,
    mouse: (f64, f64),
    win_size: (f64, f64),
    // cont789 NEW-30a: cached letterbox (scale, ox, oy) - recomputed on resize only.
    lb_scale: f64,
    lb_ox: f64,
    lb_oy: f64,
    last: Instant,
    acc: f64,
    // cont686 H1: render only when the scene can have changed (tick in an
    // animated phase, input, panel/phase change); WaitUntil sleeps otherwise.
    scene_dirty: bool,
    prev_phase: Phase,
    rendered_panel: Panel,
    full_upload: bool,
    prof: Prof,
    window: Option<Arc<Window>>,
    surface: Option<wgpu::Surface<'static>>,
    // Owning instance for surface/device: recreating a Surface from a
    // fresh Instance while the Device belongs to the old one aborts
    // ("Device does not exist"). Kept for the app's lifetime.
    instance: Option<wgpu::Instance>,
    device: Option<wgpu::Device>,
    queue: Option<wgpu::Queue>,
    config: Option<wgpu::SurfaceConfiguration>,
    // True only after a *successful* Surface::configure. wgpu installs
    // the surface error sink only on configure success; acquiring from
    // an unconfigured/failed surface hits wgpu's fatal-panic path
    // (abort with panic=abort). Set by configure attempts via the
    // device uncaptured-error handler flag below.
    surface_ok: bool,
    configure_failed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    tex: Option<wgpu::Texture>,
    tex_view: Option<wgpu::TextureView>,
    pipeline: Option<wgpu::RenderPipeline>,
    bind_group: Option<wgpu::BindGroup>,
    uni_buf: Option<wgpu::Buffer>,
    sampler: Option<wgpu::Sampler>,
    bind_layout: Option<wgpu::BindGroupLayout>,
    /// New-quality high-resolution vector target (None until first replay).
    hi_tex: Option<wgpu::Texture>,
    hi_bind_group: Option<wgpu::BindGroup>,
    hi_size: (u32, u32),
    native_vec: hs_render::NativeVectorReplayer,
    // Shared pointer state machine (cont934); mouse pid = u64::MAX sentinel.
    ptr: hs_render::PointerState<u64>,
    cursor_pointer: bool, // hover-cursor latch: only call set_cursor_icon on change (cont641 #9)
    // cont789 NEW-29a: last hover fingerprint; CursorMoved dirties only on change.
    hover_fp: Option<UiAction>,
    dirty_save: bool,
    // Cloud transfer runs on a detached worker thread (sign-in wait +
    // token exchange + Drive HTTP): the event-loop thread must never
    // block on it — closing the browser tab mid-sign-in used to freeze
    // the window for the full 180 s wait (Windows "Not responding").
    cloud_rx: Option<std::sync::mpsc::Receiver<CloudEvent>>,
    // Set by the loop thread to abort the in-flight cloud job (user
    // clicked a cloud button again after closing the browser tab).
    // The worker polls it during the sign-in wait and between HTTP
    // steps, so retry clicks take effect within ~10 ms instead of
    // being swallowed for the remainder of the 180 s wait.
    cloud_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

// ---------------------------------------------------------------------------
// Save transfer (local file / clipboard code / Google Drive cloud).
// All routes share the hs-core codec, so a code/file produced anywhere
// imports anywhere. Cloud stores the HS1 code in the player's own
// Google Drive app-data folder (hidden, app-only; scope drive.appdata):
// no backend to run, and any Google account works. Config via
// HS_GOOGLE_CLIENT_ID / HS_GOOGLE_ACCESS_TOKEN / HS_GOOGLE_REFRESH_TOKEN
// env or hunterstory_cloud.json beside the save. Desktop sign-in is
// OAuth loopback + PKCE (installed-app client); pasted setup lines
// ("GOOGLE_CLIENT ...", "TOKEN ...", "REFRESH ...") work everywhere.
// ---------------------------------------------------------------------------

/// Desktop (installed-app) OAuth client id, built in (public identifier,
/// not a secret; restrictions live in the Google Cloud client config).
/// This is a Desktop-app client for loopback PKCE — deliberately NOT
/// the Web client below. Android's server-client parameter must be a
/// Web client; substituting this desktop client there makes Play
/// services fail after account selection with INTERNAL_ERROR [28405].
/// Env/config/pasted GOOGLE_CLIENT lines override it.
const DESKTOP_GOOGLE_CLIENT_ID: &str =
    "678024842729-dfcbvd3s0hvv4d3h0iu59ntv12hfuvbv.apps.googleusercontent.com";
/// iOS OAuth client id (Bundle ID com.servepeak.hunterstory), built in
/// as the default on iOS only; same override rules as desktop.
#[cfg(target_os = "ios")]
const PLATFORM_GOOGLE_CLIENT_ID: &str =
    "678024842729-kat6j21j03ekekihvq5g10nmmmphh14c.apps.googleusercontent.com";
/// Android OAuth: the WEB (server) client id is the default on
/// Android, because native sign-in uses Play services'
/// AuthorizationClient.requestOfflineAccess(webClientId) — the scope
/// grant is bound to the Android app (package + signing SHA-1) at
/// runtime, and the server auth code is exchanged against this web
/// client. There is no Android redirect URI: native GMS handles the
/// consent UI itself (custom-scheme/loopback redirects are rejected
/// by Google policy for Android clients). Built-in default below;
/// env/config/pasted GOOGLE_CLIENT lines override it.
#[cfg(any(target_os = "android", test))]
const ANDROID_GOOGLE_CLIENT_ID: &str = WEB_GOOGLE_CLIENT_ID;
/// Web application OAuth client id (also the Android
/// AuthorizationClient server client). Public identifier, not a
/// secret. Created/configured for the web build; unlike the desktop
/// loopback client above, this is the client type GMS expects in
/// AuthorizationRequest.Builder.requestOfflineAccess(serverClientId).
#[cfg(any(target_os = "android", test))]
const WEB_GOOGLE_CLIENT_ID: &str =
    "678024842729-c5v0lgq13sj7tl1gj715bu12kmu0msca.apps.googleusercontent.com";
const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

fn cloud_config_path() -> std::path::PathBuf {
    save_path().with_file_name("hunterstory_cloud.json")
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct CloudConfig {
    client_id: String,
    /// Web application client secret. Google REQUIRES it to exchange a
    /// Play-services server auth code (probed: without it the token
    /// endpoint answers "client_secret is missing."). It is NOT a
    /// hardcoded constant: the user supplies it at runtime
    /// (`CLIENT_SECRET <value>` setup line / HS_GOOGLE_CLIENT_SECRET);
    /// the alternative is using the access token GMS returns directly,
    /// which needs no secret at all.
    #[serde(default)]
    client_secret: String,
    access_token: String,
    refresh_token: String,
    /// Epoch seconds when access_token expires (0 = unknown/pasted).
    access_expires_at: u64,
}

fn load_cloud_config() -> CloudConfig {
    // Built-in platform client id (desktop, iOS, or Android); a pasted
    // GOOGLE_CLIENT line / env / config file may still override below.
    #[cfg(target_os = "ios")]
    let default_client_id = PLATFORM_GOOGLE_CLIENT_ID;
    #[cfg(target_os = "android")]
    let default_client_id = ANDROID_GOOGLE_CLIENT_ID;
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let default_client_id = DESKTOP_GOOGLE_CLIENT_ID;
    let mut cfg = CloudConfig {
        client_id: default_client_id.to_string(),
        ..CloudConfig::default()
    };
    if let Ok(v) = std::env::var("HS_GOOGLE_CLIENT_ID") {
        cfg.client_id = v;
    }
    if let Ok(v) = std::env::var("HS_GOOGLE_ACCESS_TOKEN") {
        cfg.access_token = v;
    }
    if let Ok(v) = std::env::var("HS_GOOGLE_REFRESH_TOKEN") {
        cfg.refresh_token = v;
    }
    if let Ok(v) = std::env::var("HS_GOOGLE_CLIENT_SECRET") {
        cfg.client_secret = v;
    }
    if cfg.client_id.is_empty()
        || cfg.client_id == default_client_id
        || cfg.refresh_token.is_empty()
        || cfg.client_secret.is_empty()
    {
        if let Ok(text) = std::fs::read_to_string(cloud_config_path()) {
            if let Ok(file_cfg) = serde_json::from_str::<CloudConfig>(&text) {
                if (cfg.client_id.is_empty() || cfg.client_id == default_client_id)
                    && !file_cfg.client_id.is_empty()
                {
                    cfg.client_id = file_cfg.client_id;
                }
                if cfg.client_secret.is_empty() {
                    cfg.client_secret = file_cfg.client_secret;
                }
                if cfg.access_token.is_empty() {
                    cfg.access_token = file_cfg.access_token;
                }
                if cfg.refresh_token.is_empty() {
                    cfg.refresh_token = file_cfg.refresh_token;
                }
                if cfg.access_expires_at == 0 {
                    cfg.access_expires_at = file_cfg.access_expires_at;
                }
            }
        }
    }
    cfg
}

fn save_cloud_config(cfg: &CloudConfig) {
    if let Ok(text) = serde_json::to_string(cfg) {
        let _ = std::fs::write(cloud_config_path(), text);
    }
}

/// One `KEY value` setup line pasted ahead of a save code via Import
/// code: GOOGLE_CLIENT <id>, CLIENT_SECRET <secret>, TOKEN <access
/// token>, REFRESH <token>. True when the line was consumed as setup
/// (even if value empty). The secret is only needed for the server
/// auth code exchange; a GMS access token needs no secret.
fn apply_google_setup_line(cfg: &mut CloudConfig, line: &str) -> bool {
    let t = line.trim_start();
    for (prefix, slot) in [
        ("GOOGLE_CLIENT_ID ", 0usize),
        ("GOOGLE_CLIENT ", 0),
        ("CLIENT_SECRET ", 3),
        ("TOKEN ", 1),
        ("REFRESH ", 2),
    ] {
        if let Some(v) = t.strip_prefix(prefix) {
            let v = v.trim();
            if !v.is_empty() {
                match slot {
                    0 => cfg.client_id = v.to_string(),
                    1 => {
                        cfg.access_token = v.to_string();
                        cfg.access_expires_at = 0;
                    }
                    2 => cfg.refresh_token = v.to_string(),
                    _ => cfg.client_secret = v.to_string(),
                }
            }
            return true;
        }
    }
    false
}

fn now_epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn b64url_no_pad(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(T[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(T[n as usize & 63] as char);
        }
    }
    out
}

fn google_token_request(form: &[(&str, &str)]) -> Result<serde_json::Value, String> {
    let body = form
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let text = http_post(
        GOOGLE_TOKEN_URL,
        &[],
        "application/x-www-form-urlencoded",
        &body,
    )
    .map_err(|e| format!("Google token request failed: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("bad Google token response: {e}"))
}

fn store_token_response(cfg: &mut CloudConfig, v: &serde_json::Value) {
    if let Some(t) = v.get("access_token").and_then(|x| x.as_str()) {
        cfg.access_token = t.to_string();
    }
    if let Some(t) = v.get("refresh_token").and_then(|x| x.as_str()) {
        cfg.refresh_token = t.to_string();
    }
    let exp_in = v.get("expires_in").and_then(|x| x.as_u64()).unwrap_or(3600);
    cfg.access_expires_at = now_epoch_secs() + exp_in;
}

/// A currently usable access token: stored one if fresh, else refreshed,
/// else interactive sign-in (desktop loopback), else a clear error.
fn ensure_access_token(
    cfg: &mut CloudConfig,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<String, String> {
    let now = now_epoch_secs();
    if !cfg.access_token.is_empty() && cfg.access_expires_at > now + 60 {
        return Ok(cfg.access_token.clone());
    }
    if !cfg.refresh_token.is_empty() && !cfg.client_id.is_empty() {
        let refreshed = google_token_request(&[
            ("client_id", &cfg.client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", &cfg.refresh_token),
        ]);
        if let Ok(v) = refreshed {
            store_token_response(cfg, &v);
            save_cloud_config(cfg);
            if !cfg.access_token.is_empty() {
                return Ok(cfg.access_token.clone());
            }
        }
        // Refresh failed (revoked?): fall through to interactive sign-in.
    }
    if !cfg.access_token.is_empty() && cfg.access_expires_at == 0 {
        // Pasted token with unknown expiry: try it; Drive will say if stale.
        return Ok(cfg.access_token.clone());
    }
    if !cfg.client_id.is_empty() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("Google sign-in cancelled.".into());
        }
        google_sign_in_desktop(cfg, cancel)?;
        save_cloud_config(cfg);
        return Ok(cfg.access_token.clone());
    }
    Err("No Google sign-in yet. Paste 'GOOGLE_CLIENT <id>.apps.googleusercontent.com' via Import code (see README), then Cloud upload again — or paste 'TOKEN <access-token>'.".into())
}

#[cfg(target_os = "macos")]
fn open_browser(url: &str) -> std::io::Result<std::process::Child> {
    // Detached + stdio nulled: `open` is a GUI tool, but never inherit
    // (or allocate) a console/terminal for it.
    std::process::Command::new("open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
}
#[cfg(target_os = "linux")]
fn open_browser(url: &str) -> std::io::Result<std::process::Child> {
    std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
}
#[cfg(target_os = "windows")]
fn open_browser(url: &str) -> std::io::Result<std::process::Child> {
    // ShellExecuteW via rundll32: opens the default browser with the URL
    // intact. The previous `cmd /C start <url>` was doubly broken: cmd
    // splits the URL at every '&' (truncating all OAuth params after
    // client_id -> Google "Required parameter is missing:
    // response_type"), and spawning a console app from our GUI-subsystem
    // process allocates a visible CLI window. rundll32 avoids both.
    // (url is a build-time constant shape: https + encoded params, no
    // embedded quotes.)
    std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
}
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn open_browser(_url: &str) -> std::io::Result<std::process::Child> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "no browser opener on this platform",
    ))
}

/// Poll `listener.accept()` until one connection arrives or `timeout`
/// elapses. Extracted from google_sign_in_desktop so the timeout path
/// (browser tab closed mid-sign-in) is unit-testable without a browser.
#[cfg(not(target_os = "android"))]
fn wait_for_callback(
    listener: &std::net::TcpListener,
    timeout: std::time::Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<std::net::TcpStream, String> {
    use std::time::{Duration, Instant};
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("loopback configure failed: {e}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((stream, _)) => return Ok(stream),
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err("Google sign-in cancelled.".into());
                }
                if Instant::now() >= deadline {
                    return Err("Google sign-in timed out waiting for the browser callback.".into());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("loopback accept failed: {e}")),
        }
    }
}

/// Desktop OAuth: loopback redirect + PKCE (S256), installed-app client.
/// Opens the system browser, waits (blocking transfer action) for the
/// callback on 127.0.0.1:<ephemeral>, then exchanges the code.
#[cfg(not(target_os = "android"))]
fn google_sign_in_desktop(
    cfg: &mut CloudConfig,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(), String> {
    use sha2::Digest as _;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    let verifier = {
        let mut seed: Vec<u8> = Vec::new();
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            let mut buf = [0u8; 32];
            if f.read_exact(&mut buf).is_ok() {
                seed = buf.to_vec();
            }
        }
        if seed.is_empty() {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let mut h = sha2::Sha256::new();
            h.update(nanos.to_le_bytes());
            h.update(std::process::id().to_le_bytes());
            h.update(cfg.client_id.as_bytes());
            seed = h.finalize().to_vec();
        }
        b64url_no_pad(&seed)
    };
    let challenge = b64url_no_pad(&sha2::Sha256::digest(verifier.as_bytes()));

    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("loopback bind failed: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/");
    let _ = port; // (port is inside redirect_uri; kept for the wait helper below)
    let auth_url = format!(
        "{GOOGLE_AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent&code_challenge={challenge}&code_challenge_method=S256",
        url_encode(&cfg.client_id),
        url_encode(&redirect_uri),
        url_encode(DRIVE_SCOPE),
    );
    open_browser(&auth_url)
        .map_err(|e| format!("could not open browser ({e}); sign in at: {auth_url}"))?;

    // Wait for the single callback request (poll: TcpListener has no
    // accept timeout on stable). Runs on the cloud worker thread, so
    // expiry here (tab closed) is a clean error, never a frozen window.
    let mut stream = wait_for_callback(&listener, Duration::from_secs(180), cancel)?;
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut buf = [0u8; 8192];
    let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
    let reply =
        "HunterStory: Google sign-in received — you can close this tab and return to the game.\r\n";
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        )
        .as_bytes(),
    );
    let _ = stream.flush();
    drop(stream);

    let query = req
        .split_whitespace()
        .nth(1)
        .and_then(|p| p.split_once('?').map(|(_, q)| q.to_string()))
        .unwrap_or_default();
    let mut code: Option<String> = None;
    let mut error: Option<String> = None;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "code" => code = Some(percent_decode(v)),
                "error" => error = Some(percent_decode(v)),
                _ => {}
            }
        }
    }
    if let Some(e) = error {
        if is_sign_in_cancel(&e) {
            return Err(SIGN_IN_CANCELLED.into());
        }
        return Err(format!("Google sign-in was cancelled ({e})."));
    }
    let code = code.ok_or_else(|| "Google sign-in callback had no code.".to_string())?;
    let v = google_token_request(&[
        ("code", &code),
        ("client_id", &cfg.client_id),
        ("redirect_uri", &redirect_uri),
        ("grant_type", "authorization_code"),
        ("code_verifier", &verifier),
    ])?;
    store_token_response(cfg, &v);
    if cfg.access_token.is_empty() {
        return Err("Google sign-in returned no access token.".into());
    }
    Ok(())
}

/// Android OAuth: native Play-services AuthorizationClient (no
/// browser redirect — Google rejects custom-scheme/loopback redirects
/// for Android clients with a 400 "doesn't comply" policy page).
/// Launches OAuthHelper (tools/OAuthHelper.java, dexed into
/// classes.dex with the GMS auth AARs by tools/build_apk.sh), which
/// runs Identity.getAuthorizationClient().authorize(...) for the
/// Drive app-data scope with offline access against the WEB server
/// client id, shows the system consent UI if needed, then writes
/// oauth_result.txt (code=... / access_token=... / error=...) in the
/// app files dir. This worker polls that file (cancel checks, 180 s
/// bound like desktop) and exchanges any server auth code for tokens
/// itself.
#[cfg(target_os = "android")]
fn google_sign_in_desktop(
    cfg: &mut CloudConfig,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(), String> {
    use std::time::{Duration, Instant};
    let result_path = oauth_result_path();
    let _ = std::fs::remove_file(&result_path);
    android_launch_oauth_helper(&cfg.client_id, DRIVE_SCOPE, !cfg.client_secret.is_empty())?;
    let deadline = Instant::now() + Duration::from_secs(180);
    let text = loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("Google sign-in cancelled.".into());
        }
        if let Ok(t) = std::fs::read_to_string(&result_path) {
            let t = t.trim().to_string();
            if !t.is_empty() {
                break t;
            }
        }
        if Instant::now() >= deadline {
            return Err("Google sign-in timed out waiting for the system sign-in screen.".into());
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let _ = std::fs::remove_file(&result_path);
    let parsed = parse_oauth_result(&text);
    if let Some(e) = parsed.error {
        if is_sign_in_cancel(&e) {
            return Err(SIGN_IN_CANCELLED.into());
        }
        return Err(format!("Google sign-in failed: {e}"));
    }
    if let Some(token) = parsed.access_token {
        // Play services already minted a usable access token: use it
        // directly. Exchanging the server auth code instead would
        // REQUIRE the web client secret (Google: "client_secret is
        // missing."), which the app deliberately does not embed.
        cfg.access_token = token;
        cfg.access_expires_at = now_epoch_secs() + 3600;
    } else if let Some(code) = parsed.code {
        if cfg.client_secret.is_empty() {
            return Err("Google returned a server auth code, but exchanging it needs the Web client secret: paste 'CLIENT_SECRET <secret>' via Import code (Cloud Console -> Credentials -> Web client), or retry so Play services returns an access token directly.".into());
        }
        let v = google_token_request(&[
            ("code", &code),
            ("client_id", &cfg.client_id),
            ("client_secret", &cfg.client_secret),
            ("grant_type", "authorization_code"),
        ])?;
        store_token_response(cfg, &v);
    } else {
        return Err("Google sign-in returned no code or token.".into());
    }
    if cfg.access_token.is_empty() {
        return Err("Google sign-in returned no access token.".into());
    }
    Ok(())
}

/// Parsed native sign-in result file written by OAuthHelper
/// (tools/OAuthHelper.java): line-based `code=...`,
/// `access_token=...`, `error=...` (plus trailing status info in the
/// error text). Pure and unit-tested without a device.
#[cfg(any(target_os = "android", test))]
struct OAuthResult {
    code: Option<String>,
    access_token: Option<String>,
    error: Option<String>,
}

#[cfg(any(target_os = "android", test))]
fn parse_oauth_result(text: &str) -> OAuthResult {
    let mut r = OAuthResult {
        code: None,
        access_token: None,
        error: None,
    };
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("code=") {
            let v = v.trim();
            if !v.is_empty() {
                r.code = Some(v.to_string());
            }
        } else if let Some(v) = line.strip_prefix("access_token=") {
            let v = v.trim();
            if !v.is_empty() {
                r.access_token = Some(v.to_string());
            }
        } else if let Some(v) = line.strip_prefix("error=") {
            let v = v.trim();
            if !v.is_empty() {
                r.error = Some(v.to_string());
            }
        }
    }
    r
}

fn drive_find_slots(token: &str) -> Result<DriveSlotFiles, String> {
    let url = drive_list_slots_url();
    let auth = format!("Bearer {token}");
    let text = http_get(&url, &[("Authorization", &auth)])
        .map_err(|e| format!("Google Drive lookup failed: {e}"))?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok(drive_find_slot_files(&v))
}

// ---------------------------------------------------------------------------
// Minimal HTTP/1.1 client for the four Google Drive/OAuth call sites
// (round 10; replaces ureq + http + ureq_proto). Deliberately narrow:
// absolute http/https URLs, GET/POST string bodies, Content-Length or
// chunked responses, <=10 redirects (301/302/303 -> GET, 307/308 replay;
// Authorization forwarded only to the same host). Non-2xx after redirects
// is an error carrying the status, matching the former ureq handling.
// No connection pooling (Connection: close): cloud calls are rare, run on
// the detached cloud worker, and every socket op is bounded by 30 s
// timeouts so a dead peer can never hang the worker (the old
// ureq timeout_global role).

struct Url {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(url: &str) -> Result<Url, String> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("unsupported URL scheme: {url}"));
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.contains('@') {
        return Err(format!("userinfo in URL not supported: {url}"));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            let port: u16 = p.parse().map_err(|_| format!("bad port in URL: {url}"))?;
            (h.to_string(), port)
        }
        _ => (authority.to_string(), if secure { 443 } else { 80 }),
    };
    if host.is_empty() {
        return Err(format!("missing host in URL: {url}"));
    }
    Ok(Url {
        secure,
        host,
        port,
        path: path.to_string(),
    })
}

impl Url {
    fn authority(&self) -> String {
        let default_port = if self.secure { 443 } else { 80 };
        if self.port == default_port {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
    fn resolve(&self, location: &str) -> Result<Url, String> {
        if location.starts_with("https://") || location.starts_with("http://") {
            parse_url(location)
        } else if let Some(p) = location.strip_prefix('/') {
            Ok(Url {
                secure: self.secure,
                host: self.host.clone(),
                port: self.port,
                path: format!("/{p}"),
            })
        } else {
            // Relative to the current path's directory.
            let dir = match self.path.rfind('/') {
                Some(i) => &self.path[..=i],
                None => "/",
            };
            Ok(Url {
                secure: self.secure,
                host: self.host.clone(),
                port: self.port,
                path: format!("{dir}{location}"),
            })
        }
    }
}

enum Conn {
    Plain(std::net::TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>>),
}

impl std::io::Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(s) => s.read(buf),
        }
    }
}

impl std::io::Write for Conn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
        }
    }
}

/// Shared rustls config: ring provider + webpki roots + TLS 1.2 (the
/// level production traffic already used via ureq's rustls config) with
/// ALPN http/1.1. Built once; the provider install mirrors the former
/// cloud_http_config side effect.
fn tls_config() -> Result<std::sync::Arc<rustls::ClientConfig>, String> {
    use std::sync::OnceLock;
    static CFG: OnceLock<Result<std::sync::Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    CFG.get_or_init(|| {
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let _ = rustls::crypto::CryptoProvider::install_default(provider.clone());
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let mut cfg = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS12])
            .map_err(|e| format!("TLS protocol versions: {e}"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        cfg.alpn_protocols.push(b"http/1.1".to_vec());
        Ok(std::sync::Arc::new(cfg))
    })
    .clone()
}

fn connect(url: &Url) -> Result<Conn, String> {
    use std::io::Write as _;
    use std::net::ToSocketAddrs as _;
    let timeout = std::time::Duration::from_secs(30);
    let addr = (url.host.as_str(), url.port)
        .to_socket_addrs()
        .map_err(|e| format!("DNS {}:{}: {e}", url.host, url.port))?
        .next()
        .ok_or_else(|| format!("DNS {}:{}: no addresses", url.host, url.port))?;
    let sock = std::net::TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("connect {}:{}: {e}", url.host, url.port))?;
    sock.set_read_timeout(Some(timeout))
        .map_err(|e| format!("socket timeouts: {e}"))?;
    sock.set_write_timeout(Some(timeout))
        .map_err(|e| format!("socket timeouts: {e}"))?;
    let _ = sock.set_nodelay(true);
    if !url.secure {
        return Ok(Conn::Plain(sock));
    }
    let server_name = rustls::pki_types::ServerName::try_from(url.host.clone())
        .map_err(|e| format!("bad server name {}: {e}", url.host))?;
    let conn = rustls::ClientConnection::new(tls_config()?, server_name)
        .map_err(|e| format!("TLS client init: {e}"))?;
    let mut stream = rustls::StreamOwned::new(conn, sock);
    // Flush drives the TLS handshake (StreamOwned completes IO on
    // write/flush) under the socket timeouts set above.
    stream.flush().map_err(|e| format!("TLS handshake: {e}"))?;
    Ok(Conn::Tls(Box::new(stream)))
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

fn read_line_limited(
    r: &mut std::io::BufReader<Conn>,
    acc: &mut Vec<u8>,
) -> Result<Vec<u8>, String> {
    use std::io::BufRead as _;
    let mut line = Vec::new();
    let n = r
        .read_until(b'\n', &mut line)
        .map_err(|e| format!("read response: {e}"))?;
    if n == 0 {
        return Err("unexpected EOF in response".into());
    }
    acc.extend_from_slice(&line);
    if acc.len() > 64 * 1024 {
        return Err("response headers too large".into());
    }
    Ok(line)
}

fn read_response(conn: Conn) -> Result<Response, String> {
    use std::io::Read as _;
    let mut r = std::io::BufReader::new(conn);
    loop {
        // Header block (re-entered on 1xx informational responses).
        let mut raw = Vec::new();
        let status_line = read_line_limited(&mut r, &mut raw)?;
        let status_text = String::from_utf8_lossy(&status_line);
        let mut parts = status_text.split_whitespace();
        let version = parts.next().unwrap_or("");
        if !version.starts_with("HTTP/") {
            return Err(format!("bad HTTP status line: {}", status_text.trim()));
        }
        let status: u16 = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("bad HTTP status: {}", status_text.trim()))?;
        let mut headers: Vec<(String, String)> = Vec::new();
        loop {
            let line = read_line_limited(&mut r, &mut raw)?;
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches(['\r', '\n']);
            if text.is_empty() {
                break;
            }
            if let Some((k, v)) = text.split_once(':') {
                headers.push((k.trim().to_lowercase(), v.trim().to_string()));
            }
        }
        if (100..200).contains(&status) && status != 101 {
            continue; // informational: real response follows
        }
        let resp = Response {
            status,
            headers,
            body: Vec::new(),
        };
        let mut resp = resp;
        if status == 204 || status == 304 {
            return Ok(resp);
        }
        let chunked = resp
            .header("transfer-encoding")
            .map(|v| v.to_lowercase().contains("chunked"))
            .unwrap_or(false);
        if chunked {
            loop {
                let mut discard = Vec::new();
                let size_line = read_line_limited(&mut r, &mut discard)?;
                let size_text = String::from_utf8_lossy(&size_line);
                let size_hex = size_text.trim().split(';').next().unwrap_or("0").trim();
                let size = usize::from_str_radix(size_hex, 16)
                    .map_err(|_| format!("bad chunk size: {size_text:?}"))?;
                if size == 0 {
                    // Trailers until empty line.
                    loop {
                        let mut d = Vec::new();
                        let l = read_line_limited(&mut r, &mut d)?;
                        if l == b"\r\n" || l == b"\n" {
                            break;
                        }
                    }
                    break;
                }
                let start = resp.body.len();
                resp.body.resize(start + size, 0);
                r.read_exact(&mut resp.body[start..])
                    .map_err(|e| format!("read chunk: {e}"))?;
                // Trailing CRLF after chunk data.
                let mut crlf = Vec::new();
                read_line_limited(&mut r, &mut crlf)?;
            }
            return Ok(resp);
        }
        match resp
            .header("content-length")
            .and_then(|v| v.parse::<usize>().ok())
        {
            Some(len) => {
                resp.body.resize(len, 0);
                r.read_exact(&mut resp.body)
                    .map_err(|e| format!("read body: {e}"))?;
            }
            None => {
                r.read_to_end(&mut resp.body)
                    .map_err(|e| format!("read body: {e}"))?;
            }
        }
        return Ok(resp);
    }
}

fn http_request(
    method: &str,
    url: &Url,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Result<Response, String> {
    use std::io::Write as _;
    let mut conn = connect(url)?;
    let mut req = String::new();
    req.push_str(&format!("{method} {} HTTP/1.1\r\n", url.path));
    req.push_str(&format!("Host: {}\r\n", url.authority()));
    req.push_str("User-Agent: HunterStory\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("Connection: close\r\n\r\n");
    conn.write_all(req.as_bytes())
        .map_err(|e| format!("write request: {e}"))?;
    if let Some(b) = body {
        conn.write_all(b.as_bytes())
            .map_err(|e| format!("write body: {e}"))?;
    }
    conn.flush().map_err(|e| format!("flush request: {e}"))?;
    read_response(conn)
}

/// GET with headers; returns the body text on 2xx.
fn http_get(url: &str, headers: &[(&str, &str)]) -> Result<String, String> {
    http_do("GET", url, headers, None)
}

/// POST with a content type and string body; returns the body text on 2xx.
fn http_post(
    url: &str,
    headers: &[(&str, &str)],
    content_type: &str,
    body: &str,
) -> Result<String, String> {
    let mut hs: Vec<(&str, &str)> = headers.to_vec();
    hs.push(("Content-Type", content_type));
    http_do("POST", url, &hs, Some(body))
}
/// PATCH with a content type and string body; returns the body text on 2xx.
/// Drive's files.update endpoint accepts PATCH only (a POST there is
/// answered 404 Not Found).
fn http_patch(
    url: &str,
    headers: &[(&str, &str)],
    content_type: &str,
    body: &str,
) -> Result<String, String> {
    let mut hs: Vec<(&str, &str)> = headers.to_vec();
    hs.push(("Content-Type", content_type));
    http_do("PATCH", url, &hs, Some(body))
}

fn http_do(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Result<String, String> {
    let mut current_url = parse_url(url)?;
    let mut current_method = method.to_string();
    let mut current_body: Option<String> = body.map(|b| b.to_string());
    let mut current_headers: Vec<(String, String)> = headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    for _ in 0..=10 {
        let hs: Vec<(&str, &str)> = current_headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let resp = http_request(&current_method, &current_url, &hs, current_body.as_deref())?;
        match resp.status {
            301 | 302 | 303 | 307 | 308 if resp.header("location").is_some() => {
                let location = resp.header("location").unwrap().to_string();
                let next = current_url.resolve(&location)?;
                if next.host != current_url.host || next.port != current_url.port {
                    // Never forward credentials across hosts.
                    current_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
                }
                if resp.status == 303
                    || ((resp.status == 301 || resp.status == 302) && current_method == "POST")
                {
                    current_method = "GET".into();
                    current_body = None;
                    current_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
                }
                current_url = next;
                continue;
            }
            200..=299 => {
                return String::from_utf8(resp.body)
                    .map_err(|e| format!("response body is not UTF-8: {e}"));
            }
            status => {
                // Google puts the cause in the body ("client_secret is
                // missing.", "insufficient permissions", ...); format it
                // with the same helper the web shell uses.
                let body = String::from_utf8_lossy(&resp.body);
                let detail = drive_error_detail(&body);
                return Err(if detail.is_empty() {
                    format!("HTTP {status}")
                } else {
                    format!("HTTP {status}: {detail}")
                });
            }
        }
    }
    Err("too many redirects".into())
}

/// Progress/final events from the cloud worker thread. The event-loop
/// thread polls `cloud_rx` in `about_to_wait` and applies them there
/// (all Sim mutation stays on the loop thread).
enum CloudEvent {
    /// Informational status (e.g. browser opened, waiting for sign-in).
    Progress(String),
    /// Cloud slot metadata/saves fetched for Step 2 of upload (choose cloud slot).
    CloudSlotsForUpload {
        save: Box<Save>,
        local_slot: u8,
        result: Result<CloudSlotBank, String>,
    },
    /// Cloud slot metadata/saves fetched for Step 1 of download (choose cloud slot).
    CloudSlotsForDownload(Result<CloudSlotBank, String>),
    /// Upload to a specific cloud slot finished (Ok) or failed (Err message).
    Uploaded {
        local_slot: u8,
        cloud_slot: u8,
        result: Result<(), String>,
    },
}

/// Spawn the cloud job on a detached thread and return its receiver.
/// The worker owns an isolated CloudConfig copy; token persistence
/// happens inside ensure_access_token via save_cloud_config.
fn spawn_cloud_worker<F>(
    job: F,
) -> (
    std::sync::mpsc::Receiver<CloudEvent>,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
)
where
    F: FnOnce(&std::sync::mpsc::Sender<CloudEvent>, &std::sync::atomic::AtomicBool)
        + Send
        + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel::<CloudEvent>();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel2 = cancel.clone();
    std::thread::Builder::new()
        .name("hs-cloud".into())
        .spawn(move || job(&tx, &cancel2))
        .ok();
    (rx, cancel)
}

fn drive_fetch_cloud_slots(
    cfg: &mut CloudConfig,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<CloudSlotBank, String> {
    let token = ensure_access_token(cfg, cancel)?;
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("Google sign-in cancelled.".into());
    }
    let files = drive_find_slots(&token)?;
    let auth = format!("Bearer {token}");
    let mut bank = CloudSlotBank {
        write_ids: files.write_ids.clone(),
        ..CloudSlotBank::default()
    };
    for i in 0..CLOUD_SLOT_COUNT {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("Google sign-in cancelled.".into());
        }
        let Some(id) = files.read_ids[i].as_deref() else {
            continue;
        };
        let url = drive_download_url(id);
        let text = http_get(&url, &[("Authorization", &auth)])
            .map_err(|e| format!("Google Drive download failed: {e}"))?;
        if let Ok(save) = hs_core::decode_save_code(text.trim()) {
            bank.slots[i] = Some(save);
        }
    }
    Ok(bank)
}

fn drive_cloud_upload_slot(
    cfg: &mut CloudConfig,
    cloud_slot: u8,
    existing_file_id: Option<String>,
    code: &str,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(), String> {
    let token = ensure_access_token(cfg, cancel)?;
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("Google sign-in cancelled.".into());
    }
    let existing = match existing_file_id {
        Some(id) if !id.trim().is_empty() => Some(id),
        _ => drive_find_slots(&token)?
            .write_ids
            .get(cloud_slot as usize)
            .and_then(|o| o.clone()),
    };
    let auth = format!("Bearer {token}");
    let result = match &existing {
        Some(id) => http_patch(
            &drive_upload_url(Some(id)),
            &[("Authorization", &auth)],
            "text/plain; charset=utf-8",
            code,
        ),
        None => {
            let (body, ctype) = drive_create_slot_body(cloud_slot, code);
            http_post(
                &drive_upload_url(None),
                &[("Authorization", &auth)],
                &ctype,
                &body,
            )
        }
    };
    result.map_err(|e| format!("Google Drive upload failed: {e}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Android JNI bridge: clipboard (ClipboardManager), browser intent, and
// the OAuth deep-link callback file. State captured in android_main
// before the event loop starts (vm/activity raw pointers + files dir).
// All calls attach the current thread; exceptions are cleared so a
// failed JNI call degrades to the same user-facing errors desktop sees
// instead of aborting the process (panic=abort in release).
#[cfg(target_os = "android")]
struct AndroidBridge {
    vm: *mut jni::sys::JavaVM,
    activity: *mut std::ffi::c_void,
    files_dir: std::path::PathBuf,
}
// SAFETY: raw vm/activity pointers are process-lifetime JNI globals for
// the single NativeActivity; the bridge is set once in android_main and
// read from the event-loop/cloud threads thereafter.
#[cfg(target_os = "android")]
unsafe impl Send for AndroidBridge {}
#[cfg(target_os = "android")]
unsafe impl Sync for AndroidBridge {}
#[cfg(target_os = "android")]
static ANDROID_BRIDGE: std::sync::OnceLock<AndroidBridge> = std::sync::OnceLock::new();

#[cfg(target_os = "android")]
fn android_with_env<F, T>(f: F) -> Result<T, String>
where
    F: FnOnce(&mut jni::Env) -> Result<T, String>,
{
    use jni::JavaVM;
    let bridge = ANDROID_BRIDGE
        .get()
        .ok_or_else(|| "Android JNI bridge not initialized".to_string())?;
    // SAFETY: vm_as_ptr() from the live AndroidApp in android_main.
    let vm = unsafe { JavaVM::from_raw(bridge.vm) };
    let mut out: Result<T, String> = Err("jni attach failed".into());
    let mut java_detail: Option<String> = None;
    let r = vm.attach_current_thread_for_scope(|env| -> Result<(), jni::errors::Error> {
        out = f(env);
        // jni-rs returns a bare JavaException error on a failed call
        // and leaves the exception pending; its Display drops the
        // actual exception. Capture class+message here (while still
        // attached) so failures are diagnosable, then clear it.
        if env.exception_check() {
            java_detail = Some(jni_exception_detail(env));
            env.exception_clear();
        }
        Ok(())
    });
    match r {
        Ok(()) => match out {
            Ok(v) => Ok(v),
            Err(e) => match java_detail {
                Some(d) => Err(format!("{e}; java: {d}")),
                None => Err(e),
            },
        },
        Err(e) => match java_detail {
            Some(d) => Err(format!("jni attach: {e}; java: {d}")),
            None => Err(format!("jni attach: {e}")),
        },
    }
}

/// Describe the pending Java exception as "ClassName: message"
/// (best effort; clears nothing — caller clears).
#[cfg(target_os = "android")]
fn jni_exception_detail(env: &mut jni::Env) -> String {
    let Some(t) = env.exception_occurred() else {
        return "<no pending exception>".into();
    };
    let msg = t
        .get_message(env)
        .ok()
        .and_then(|j| env.get_string(&j).ok().map(|g| g.to_string()))
        .unwrap_or_default();
    let class_name = env
        .call_method(
            &t,
            jni_name("getClass"),
            jni_sig("()Ljava/lang/Class;").method_signature(),
            &[],
        )
        .ok()
        .and_then(|v| v.l().ok())
        .and_then(|cls| {
            env.call_method(
                &cls,
                jni_name("getName"),
                jni_sig("()Ljava/lang/String;").method_signature(),
                &[],
            )
            .ok()
            .and_then(|v| v.l().ok())
            .and_then(|n| {
                env.as_cast::<jni::objects::JString>(&n)
                    .ok()
                    .and_then(|j| env.get_string(&j).ok().map(|g| g.to_string()))
            })
        })
        .unwrap_or_else(|| "java.lang.Throwable".into());
    if msg.is_empty() {
        class_name
    } else {
        format!("{class_name}: {msg}")
    }
}

#[cfg(target_os = "android")]
fn jni_clear(env: &mut jni::Env) {
    if env.exception_check() {
        let _ = env.exception_occurred();
        env.exception_clear();
    }
}

#[cfg(target_os = "android")]
fn jni_name(s: &str) -> jni::strings::JNIString {
    jni::strings::JNIString::from(s)
}

#[cfg(target_os = "android")]
fn jni_sig(s: &str) -> jni::signature::RuntimeMethodSignature {
    jni::signature::RuntimeMethodSignature::from_str(s)
        .unwrap_or_else(|_| jni::signature::RuntimeMethodSignature::from_str("()V").unwrap())
}

/// Borrowed cast of the NativeActivity (unowned global). Callers pass
/// `&*cast` (Global derefs to JObject) — never take ownership, or the
/// global ref would be deleted on drop.
#[cfg(target_os = "android")]
fn android_activity<'e>(env: &mut jni::Env<'e>) -> Result<jni::objects::JObject<'e>, String> {
    use jni::objects::JObject;
    let bridge = ANDROID_BRIDGE.get().ok_or("bridge not set")?;
    let raw: jni::sys::jobject = bridge.activity.cast();
    if raw.is_null() {
        return Err("activity pointer is null".into());
    }
    // SAFETY: activity_as_ptr() is an unowned *global* ref for the current
    // NativeActivity (android-activity contract), valid for the process
    // lifetime. Wrap it transiently (forgetting the wrapper so the global
    // is never deleted), then take a proper owned local ref.
    let global_wrap = unsafe { JObject::from_raw(env, raw) };
    let local = env
        .new_local_ref(&global_wrap)
        .map_err(|e| format!("activity local ref: {e}"))?;
    std::mem::forget(global_wrap);
    Ok(local)
}

/// Run `f` with the system ClipboardManager object.
#[cfg(target_os = "android")]
fn android_clipboard_manager<F, T>(f: F) -> Result<T, String>
where
    F: FnOnce(&mut jni::Env, &jni::objects::JObject) -> Result<T, String>,
{
    use jni::{objects::JObject, JValue};
    android_with_env(|env| {
        let activity = android_activity(env)?;
        let svc = env
            .new_string("clipboard")
            .map_err(|e| format!("svc name: {e}"))?;
        let svc_obj: JObject = svc.into();
        let sig = jni_sig("(Ljava/lang/String;)Ljava/lang/Object;");
        let mgr = env
            .call_method(
                &activity,
                jni_name("getSystemService"),
                sig.method_signature(),
                &[JValue::Object(&svc_obj)],
            )
            .map_err(|e| format!("getSystemService: {e}"))?
            .l()
            .map_err(|e| format!("manager cast: {e}"))?;
        if mgr.as_raw().is_null() {
            jni_clear(env);
            return Err("no clipboard service".into());
        }
        let r = f(env, &mgr);
        jni_clear(env);
        r
    })
}

#[cfg(target_os = "android")]
fn android_clipboard_set(text: &str) -> Result<(), String> {
    use jni::{objects::JObject, JValue};
    android_clipboard_manager(|env, mgr| {
        let clip_data = env
            .find_class(jni_name("android/content/ClipData"))
            .map_err(|e| format!("ClipData class: {e}"))?;
        let label = env
            .new_string("HunterStory save code")
            .map_err(|e| format!("label: {e}"))?;
        let body = env.new_string(text).map_err(|e| format!("body: {e}"))?;
        let label_obj: JObject = label.into();
        let body_obj: JObject = body.into();
        let sig =
            jni_sig("(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;");
        let clip = env
            .call_static_method(
                &clip_data,
                jni_name("newPlainText"),
                sig.method_signature(),
                &[JValue::Object(&label_obj), JValue::Object(&body_obj)],
            )
            .map_err(|e| format!("newPlainText: {e}"))?
            .l()
            .map_err(|e| format!("clip cast: {e}"))?;
        let sig2 = jni_sig("(Landroid/content/ClipData;)V");
        env.call_method(
            mgr,
            jni_name("setPrimaryClip"),
            sig2.method_signature(),
            &[JValue::Object(&clip)],
        )
        .map_err(|e| format!("setPrimaryClip: {e}"))?;
        Ok(())
    })
}

#[cfg(target_os = "android")]
fn android_clipboard_get() -> Result<String, String> {
    use jni::JValue;
    android_clipboard_manager(|env, mgr| {
        let sig = jni_sig("()Landroid/content/ClipData;");
        let clip = env
            .call_method(mgr, jni_name("getPrimaryClip"), sig.method_signature(), &[])
            .map_err(|e| format!("getPrimaryClip: {e}"))?
            .l()
            .map_err(|e| format!("clip cast: {e}"))?;
        if clip.as_raw().is_null() {
            return Err("clipboard is empty".into());
        }
        let sig_item = jni_sig("(I)Landroid/content/ClipData$Item;");
        let item = env
            .call_method(
                &clip,
                jni_name("getItemAt"),
                sig_item.method_signature(),
                &[JValue::Int(0)],
            )
            .map_err(|e| format!("getItemAt: {e}"))?
            .l()
            .map_err(|e| format!("item cast: {e}"))?;
        let activity = android_activity(env)?;
        let sig_text = jni_sig("(Landroid/content/Context;)Ljava/lang/CharSequence;");
        let text_obj = env
            .call_method(
                &item,
                jni_name("coerceToText"),
                sig_text.method_signature(),
                &[JValue::Object(&activity)],
            )
            .map_err(|e| format!("coerceToText: {e}"))?
            .l()
            .map_err(|e| format!("text cast: {e}"))?;
        if text_obj.as_raw().is_null() {
            return Err("clipboard has no text".into());
        }
        let jstr = env
            .as_cast::<jni::objects::JString>(&text_obj)
            .map_err(|e| format!("string cast: {e}"))?;
        let chars = env
            .get_string(&jstr)
            .map_err(|e| format!("get_string: {e}"))?;
        Ok(chars.to_string())
    })
}

/// Launch OAuthHelper (declared in the manifest, dexed into classes.dex)
/// with the web server client id + Drive scope extras. The helper
/// runs Play services AuthorizationClient, shows the system consent
/// sheet if needed, and writes oauth_result.txt; the cloud worker
/// polls that file.
#[cfg(target_os = "android")]
fn android_launch_oauth_helper(
    server_client_id: &str,
    scope: &str,
    offline: bool,
) -> Result<(), String> {
    use jni::{objects::JObject, JValue};
    android_with_env(|env| {
        let activity = android_activity(env)?;
        // Load via the Activity's classloader, NOT Class.forName(name):
        // forName without a loader uses the CALLER's classloader, and
        // the caller here is a native-attached thread (bootstrap
        // loader) -> ClassNotFoundException for any app-dex class.
        // activity.getClassLoader() is the APK PathClassLoader.
        let helper_name = env
            .new_string("com.servepeak.hunterstory.OAuthHelper")
            .map_err(|e| format!("helper name: {e}"))?;
        let helper_name_obj: JObject = helper_name.into();
        let sig_getloader = jni_sig("()Ljava/lang/ClassLoader;");
        let loader = env
            .call_method(
                &activity,
                jni_name("getClassLoader"),
                sig_getloader.method_signature(),
                &[],
            )
            .map_err(|e| format!("activity classloader: {e}"))?
            .l()
            .map_err(|e| format!("classloader cast: {e}"))?;
        let sig_load = jni_sig("(Ljava/lang/String;)Ljava/lang/Class;");
        let helper_cls = env
            .call_method(
                &loader,
                jni_name("loadClass"),
                sig_load.method_signature(),
                &[JValue::Object(&helper_name_obj)],
            )
            .map_err(|e| format!("classloader loadClass OAuthHelper: {e}"))?
            .l()
            .map_err(|e| format!("helper class cast: {e}"))?;
        let intent_cls = env
            .find_class(jni_name("android/content/Intent"))
            .map_err(|e| format!("Intent class: {e}"))?;
        let sig_ctor = jni_sig("(Landroid/content/Context;Ljava/lang/Class;)V");
        let intent = env
            .new_object(
                &intent_cls,
                sig_ctor.method_signature(),
                &[JValue::Object(&activity), JValue::Object(&helper_cls)],
            )
            .map_err(|e| format!("Intent ctor: {e}"))?;
        let put_extra =
            |env: &mut jni::Env, intent: &JObject, key: &str, val: &str| -> Result<(), String> {
                let k = env.new_string(key).map_err(|e| format!("key: {e}"))?;
                let v = env.new_string(val).map_err(|e| format!("value: {e}"))?;
                let k_obj: JObject = k.into();
                let v_obj: JObject = v.into();
                let sig = jni_sig("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;");
                env.call_method(
                    intent,
                    jni_name("putExtra"),
                    sig.method_signature(),
                    &[JValue::Object(&k_obj), JValue::Object(&v_obj)],
                )
                .map_err(|e| format!("putExtra {key}: {e}"))?;
                Ok(())
            };
        put_extra(env, &intent, "server_client_id", server_client_id)?;
        put_extra(env, &intent, "scope", scope)?;
        if offline {
            // Boolean extra (primitive overload), only when a client
            // secret exists so the code can actually be exchanged.
            let sig_bool = jni_sig("(Ljava/lang/String;Z)Landroid/content/Intent;");
            let k = env.new_string("offline").map_err(|e| format!("key: {e}"))?;
            let k_obj: JObject = k.into();
            env.call_method(
                &intent,
                jni_name("putExtra"),
                sig_bool.method_signature(),
                &[JValue::Object(&k_obj), JValue::Bool(true)],
            )
            .map_err(|e| format!("putExtra offline: {e}"))?;
        }
        let sig_start = jni_sig("(Landroid/content/Intent;)V");
        env.call_method(
            &activity,
            jni_name("startActivity"),
            sig_start.method_signature(),
            &[JValue::Object(&intent)],
        )
        .map_err(|e| format!("startActivity OAuthHelper: {e}"))?;
        Ok(())
    })
}

#[cfg(target_os = "android")]
fn oauth_result_path() -> std::path::PathBuf {
    let dir = ANDROID_BRIDGE
        .get()
        .map(|b| b.files_dir.clone())
        .unwrap_or_default();
    dir.join("oauth_result.txt")
}

fn clipboard_set(text: &str) -> Result<(), String> {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
        cb.set_text(text.to_string()).map_err(|e| e.to_string())
    }
    #[cfg(target_os = "android")]
    {
        android_clipboard_set(text)
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        Err("clipboard unavailable in this shell; use file/cloud export".into())
    }
}

fn clipboard_get() -> Result<String, String> {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
        cb.get_text().map_err(|e| e.to_string())
    }
    #[cfg(target_os = "android")]
    {
        android_clipboard_get()
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        Err("clipboard unavailable in this shell; use file/cloud import".into())
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn export_file_dialog(json: &str) -> Result<String, String> {
    use rfd::FileDialog;
    let path = FileDialog::new()
        .set_file_name("hunterstory_save.json")
        .add_filter("HunterStory save", &["json"])
        .save_file()
        .ok_or_else(|| "export cancelled".to_string())?;
    std::fs::write(&path, json).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn import_file_dialog() -> Result<String, String> {
    use rfd::FileDialog;
    let path = FileDialog::new()
        .add_filter("HunterStory save", &["json"])
        .pick_file()
        .ok_or_else(|| "import cancelled".to_string())?;
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn export_file_dialog(_json: &str) -> Result<String, String> {
    Err("file export via shell storage in this shell; use code/cloud transfer".into())
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn import_file_dialog() -> Result<String, String> {
    Err("file import via shell storage in this shell; use code/cloud transfer".into())
}

impl App {
    /// Execute a transfer action on the native shell. Returns true when
    /// handled here (caller must not also run apply_action).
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
                match clipboard_get() {
                    Ok(text) => {
                        // Accept GOOGLE_CLIENT / TOKEN / REFRESH setup lines
                        // pasted ahead of (or instead of) the save code.
                        let mut changed = false;
                        let mut cfg = load_cloud_config();
                        // Setup lines may appear anywhere in the paste
                        // (before/after the code); remaining text is code.
                        let mut code_text = String::new();
                        for line in text.lines() {
                            if apply_google_setup_line(&mut cfg, line.trim_start()) {
                                changed = true;
                            } else {
                                if !code_text.is_empty() {
                                    code_text.push('\n');
                                }
                                code_text.push_str(line);
                            }
                        }
                        if changed {
                            save_cloud_config(&cfg);
                        }
                        if code_text.trim().is_empty() {
                            self.sim.transfer_msg = if changed {
                                "Google setup saved. Paste an HS1 code to import, or use Cloud upload/download.".to_string()
                            } else {
                                "Clipboard had no save code. Export code first, then paste it here."
                                    .to_string()
                            };
                        } else {
                            match hs_core::decode_save_code(&code_text) {
                                Ok(save) => {
                                    // Pick the destination slot (compare if occupied).
                                    self.sim.start_import(save, "Imported save code");
                                    self.panel = Panel::SlotPicker;
                                }
                                Err(e) => {
                                    self.sim.transfer_msg = format!("Import failed: {e}");
                                }
                            }
                        }
                    }
                    Err(e) => self.sim.transfer_msg = format!("Clipboard read failed: {e}"),
                }
                self.scene_dirty = true;
                true
            }
            UiAction::ImportFile => {
                match import_file_dialog() {
                    Ok(text) => match Save::import_json(&text) {
                        Ok(save) => {
                            // Pick the destination slot (compare if occupied).
                            self.sim.start_import(save, "Imported save file");
                            self.panel = Panel::SlotPicker;
                        }
                        Err(e) => self.sim.transfer_msg = format!("Import failed: {e}"),
                    },
                    Err(e) => self.sim.transfer_msg = format!("Import failed: {e}"),
                }
                self.scene_dirty = true;
                true
            }
            UiAction::CloudUpload => {
                // Pick which local slot to back up; the sign-in/upload worker
                // starts from the PickSlot outcome (so a misclick is cancellable).
                self.sim.request_slot(SlotFlow::CloudUpload);
                self.panel = Panel::SlotPicker;
                self.scene_dirty = true;
                true
            }
            UiAction::CloudDownload => {
                // Non-blocking: sign-in wait + HTTP run on a worker thread.
                // The downloaded code opens the destination-slot picker when done.
                if let Some(c) = &self.cloud_cancel {
                    c.store(true, std::sync::atomic::Ordering::Relaxed);
                    self.sim.transfer_msg =
                        "Cancelled previous sign-in; retrying download...".to_string();
                    self.cloud_rx = None;
                    self.cloud_cancel = None;
                }
                {
                    let needs_signin = {
                        let cfg = load_cloud_config();
                        cfg.access_token.is_empty() && cfg.refresh_token.is_empty()
                    };
                    self.sim.transfer_msg = if needs_signin {
                        "Opening browser for Google sign-in — finish sign-in there, then return. Click the cloud button again to cancel and retry (game stays responsive)."
                            .to_string()
                    } else {
                        "Downloading from Google Drive...".to_string()
                    };
                    let (rx, cancel) = spawn_cloud_worker(move |tx, cancel| {
                        let mut cfg = load_cloud_config();
                        if needs_signin {
                            let _ = tx.send(CloudEvent::Progress(
                                "Waiting for Google sign-in in your browser (click Cloud download again to cancel and retry)..."
                                    .to_string(),
                            ));
                        }
                        let result = drive_fetch_cloud_slots(&mut cfg, cancel);
                        let _ = tx.send(CloudEvent::CloudSlotsForDownload(result));
                    });
                    self.cloud_rx = Some(rx);
                    self.cloud_cancel = Some(cancel);
                }
                self.scene_dirty = true;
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
                        // Incoming written directly into an empty slot.
                        self.panel = Panel::Transfer;
                        self.dirty_save = true;
                        store_save(&mut self.sim);
                    }
                    SlotChoice::Switched { .. } => {
                        // Active slot reloaded in place; persist + refit viewport.
                        self.panel = Panel::Menu;
                        self.dirty_save = true;
                        store_save(&mut self.sim);
                        self.set_win_size(self.win_size.0, self.win_size.1);
                        self.full_upload = true;
                    }
                    SlotChoice::ExportCode { save, .. } => {
                        match hs_core::encode_save_code(&save) {
                            Ok(code) => match clipboard_set(&code) {
                                Ok(()) => {
                                    self.sim.transfer_msg = format!(
                                        "Slot {} code copied ({} chars). Paste it anywhere to import.",
                                        slot_idx + 1,
                                        code.chars().count()
                                    );
                                }
                                Err(e) => {
                                    self.sim.transfer_msg =
                                        format!("Clipboard failed ({e}). Code:\n{code}");
                                }
                            },
                            Err(e) => self.sim.transfer_msg = format!("Encode failed: {e}"),
                        }
                        self.panel = Panel::Transfer;
                    }
                    SlotChoice::ExportFile { save, .. } => {
                        let json = save.export_json();
                        match export_file_dialog(&json) {
                            Ok(path) => {
                                self.sim.transfer_msg =
                                    format!("Slot {} exported to {path}", slot_idx + 1);
                            }
                            Err(e) => self.sim.transfer_msg = format!("Export failed: {e}"),
                        }
                        self.panel = Panel::Transfer;
                    }
                    SlotChoice::Upload {
                        save,
                        slot: local_slot,
                    } => {
                        // Step 1 picked a local slot; fetch the 3 cloud slots so Step 2 can choose a destination.
                        if let Some(c) = &self.cloud_cancel {
                            c.store(true, std::sync::atomic::Ordering::Relaxed);
                            self.cloud_rx = None;
                            self.cloud_cancel = None;
                        }
                        let needs_signin = {
                            let cfg = load_cloud_config();
                            cfg.access_token.is_empty() && cfg.refresh_token.is_empty()
                        };
                        self.sim.transfer_msg = if needs_signin {
                            "Opening browser for Google sign-in — finish sign-in there, then return. Click the cloud button again to cancel and retry (game stays responsive)."
                                .to_string()
                        } else {
                            "Loading cloud save slots from Google Drive...".to_string()
                        };
                        let (rx, cancel) = spawn_cloud_worker(move |tx, cancel| {
                            let mut cfg = load_cloud_config();
                            if needs_signin {
                                let _ = tx.send(CloudEvent::Progress(
                                    "Waiting for Google sign-in in your browser (click Cloud upload again to cancel and retry)..."
                                        .to_string(),
                                ));
                            }
                            let result = drive_fetch_cloud_slots(&mut cfg, cancel);
                            let _ = tx.send(CloudEvent::CloudSlotsForUpload {
                                save,
                                local_slot,
                                result,
                            });
                        });
                        self.cloud_rx = Some(rx);
                        self.cloud_cancel = Some(cancel);
                        self.panel = Panel::Transfer;
                    }
                    SlotChoice::CloudUploadCommit {
                        save,
                        local_slot,
                        cloud_slot,
                        existing_file_id,
                    } => {
                        // Step 2 picked a cloud slot; encode + upload on worker thread.
                        if let Some(c) = &self.cloud_cancel {
                            c.store(true, std::sync::atomic::Ordering::Relaxed);
                            self.cloud_rx = None;
                            self.cloud_cancel = None;
                        }
                        match hs_core::encode_save_code(&save) {
                            Ok(code) => {
                                let needs_signin = {
                                    let cfg = load_cloud_config();
                                    cfg.access_token.is_empty() && cfg.refresh_token.is_empty()
                                };
                                self.sim.transfer_msg = if needs_signin {
                                    "Opening browser for Google sign-in — finish sign-in there, then return. Click the cloud button again to cancel and retry (game stays responsive)."
                                        .to_string()
                                } else {
                                    format!(
                                        "Uploading Local Slot {} to Cloud Slot {}...",
                                        local_slot + 1,
                                        cloud_slot + 1
                                    )
                                };
                                let (rx, cancel) = spawn_cloud_worker(move |tx, cancel| {
                                    let mut cfg = load_cloud_config();
                                    if needs_signin {
                                        let _ = tx.send(CloudEvent::Progress(
                                            "Waiting for Google sign-in in your browser (click Cloud upload again to cancel and retry)..."
                                                .to_string(),
                                        ));
                                    }
                                    let result = drive_cloud_upload_slot(
                                        &mut cfg,
                                        cloud_slot,
                                        existing_file_id,
                                        &code,
                                        cancel,
                                    );
                                    let _ = tx.send(CloudEvent::Uploaded {
                                        local_slot,
                                        cloud_slot,
                                        result,
                                    });
                                });
                                self.cloud_rx = Some(rx);
                                self.cloud_cancel = Some(cancel);
                            }
                            Err(e) => self.sim.transfer_msg = format!("Encode failed: {e}"),
                        }
                        self.panel = Panel::Transfer;
                    }
                    SlotChoice::CloudDownloadPicked { .. } => {
                        // Core transitioned slot_picker to SlotFlow::Import for choosing the local slot.
                        self.panel = Panel::SlotPicker;
                    }
                    SlotChoice::Invalid => {
                        // Empty source / bad index: picker stays open; msg set by core.
                    }
                }
                self.scene_dirty = true;
                true
            }
            _ => false,
        }
    }
}

/// What `resumed()` must (re)build. Pure decision so the lifecycle
/// contract is testable without a GPU/window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResumeAction {
    None,
    CreateWindowAndSurface,
    CreateSurface,
}

fn resume_action(has_window: bool, has_surface: bool) -> ResumeAction {
    match (has_window, has_surface) {
        (false, _) => ResumeAction::CreateWindowAndSurface,
        (true, false) => ResumeAction::CreateSurface,
        (true, true) => ResumeAction::None,
    }
}

/// Foldable/split-screen resizes pass through 0x0 mid-transition, and a
/// resize can arrive while suspended (no surface). Configuring a zero-size
/// surface is a wgpu validation error; skip both, keep the last good size
/// in `win_size` for letterbox purposes and configure on the next real size.
fn should_configure_surface(w: u32, h: u32, has_surface: bool) -> bool {
    has_surface && w > 0 && h > 0
}

impl App {
    fn to_game(&self, px: f64, py: f64) -> (f64, f64) {
        // cont789 NEW-30a: cached letterbox from resize sites (same f64 ops, cont922 kernel).
        hs_render::letterbox_to_game(px, py, self.lb_scale, self.lb_ox, self.lb_oy, 0.0, 0.0)
    }
    fn set_win_size(&mut self, ww: f64, wh: f64) {
        self.win_size = (ww, wh);
        // Input letterbox must match the blit viewport exactly.
        // Dynamic: plain-fit the surface. Fixed 1x/2x: stage at exactly
        // factor*stage px centered (clamped to fit small screens) — the
        // same css_fit_size math the web shell uses, so mobile/web/desktop
        // modes behave identically. (Desktop fixed modes also resize the
        // window to the exact size, where this degenerates to plain-fit.)
        let (dw, _dh, ox, oy) = surface_viewport(ww, wh, self.sim.save.res_scale);
        let scale = if dw > 0.0 { dw / W as f64 } else { 1.0 };
        self.lb_scale = scale.max(0.01);
        self.lb_ox = ox;
        self.lb_oy = oy;
    }
    /// Recompute letterbox after a res-mode change (mobile: the mode now
    /// takes effect via surface_viewport; desktop handled by apply_res_mode).
    #[cfg(any(target_os = "ios", target_os = "android"))]
    fn refresh_letterbox(&mut self) {
        let (ww, wh) = self.win_size;
        self.set_win_size(ww, wh);
        self.scene_dirty = true;
        self.full_upload = true;
    }
    /// Window inner size (logical px) for a resolution mode + optional
    /// current size. Desktop fixed modes size the window to the exact stage
    /// multiple; desktop Dynamic defaults to 2x (1280x600) and stays
    /// resizable, matching what cycling back to Dynamic produces.
    fn mode_window_size(&self, cur: Option<(f64, f64)>) -> (f64, f64) {
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            let _ = cur;
            desktop_window_size(self.sim.save.res_scale)
        }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            let _ = self;
            cur.unwrap_or((960.0, 450.0))
        }
    }
    /// Apply the current resolution mode: resize + resizable-lock the
    /// desktop window (fixed = exact size, not resizable; Dynamic =
    /// resizable at the 2x default size).
    /// Desktop only; mobile choreography never calls this.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn apply_res_mode(&mut self) {
        let Some(w) = self.window.clone() else { return };
        let fixed = hs_core::res_scale_factor(self.sim.save.res_scale) > 0;
        let cur = {
            let sz = w.inner_size();
            (sz.width as f64, sz.height as f64)
        };
        let (tw, th) = self.mode_window_size(Some(cur));
        w.set_resizable(true);
        if (tw - cur.0).abs() > 0.5 || (th - cur.1).abs() > 0.5 {
            let _ = w.request_inner_size(winit::dpi::LogicalSize::new(tw, th));
        }
        if fixed {
            w.set_resizable(false);
        }
        self.set_win_size(tw, th);
        self.scene_dirty = true;
        self.full_upload = true;
    }

    /// Drain cloud-worker events (called from about_to_wait every
    /// frame). Applies results on the loop thread; a closed channel
    /// (worker exited without a final event) clears the busy state.
    fn poll_cloud(&mut self) {
        let Some(rx) = self.cloud_rx.as_ref() else {
            return;
        };
        let mut done = false;
        loop {
            match rx.try_recv() {
                Ok(CloudEvent::Progress(msg)) => {
                    self.sim.transfer_msg = msg;
                    self.scene_dirty = true;
                }
                Ok(CloudEvent::CloudSlotsForUpload {
                    save,
                    local_slot,
                    result,
                }) => {
                    match result {
                        Ok(cloud) => {
                            self.sim.open_cloud_upload_picker(*save, local_slot, cloud);
                            self.panel = Panel::SlotPicker;
                        }
                        Err(e) => {
                            self.sim.transfer_msg = e;
                        }
                    }
                    self.scene_dirty = true;
                    done = true;
                }
                Ok(CloudEvent::CloudSlotsForDownload(result)) => {
                    match result {
                        Ok(cloud) => {
                            if self.sim.open_cloud_download_picker(cloud) {
                                self.panel = Panel::SlotPicker;
                            }
                        }
                        Err(e) => {
                            self.sim.transfer_msg = e;
                        }
                    }
                    self.scene_dirty = true;
                    done = true;
                }
                Ok(CloudEvent::Uploaded {
                    local_slot,
                    cloud_slot,
                    result: Ok(()),
                }) => {
                    self.sim.transfer_msg = format!(
                        "Uploaded Local Slot {} to Cloud Slot {} (Google Drive app data folder). Download anywhere signed in to the same Google account.",
                        local_slot + 1,
                        cloud_slot + 1
                    );
                    self.scene_dirty = true;
                    done = true;
                }
                Ok(CloudEvent::Uploaded { result: Err(e), .. }) => {
                    self.sim.transfer_msg = e;
                    self.scene_dirty = true;
                    done = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    done = true;
                    break;
                }
            }
            if done {
                break;
            }
        }
        if done {
            self.cloud_rx = None;
            self.cloud_cancel = None;
        }
    }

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
            &mut self.dirty_save,
        );
        // The compare dialog's accept applied the imported save: persist
        // it exactly like the direct import paths used to.
        if accepted_import && self.sim.pending_import.is_none() {
            self.dirty_save = true;
            store_save(&mut self.sim);
        }
        if is_res {
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            {
                self.apply_res_mode();
            }
            #[cfg(any(target_os = "ios", target_os = "android"))]
            {
                // Mobile: fixed modes letterbox the stage at exactly
                // factor*stage px inside the surface (surface_viewport);
                // Dynamic plain-fits. Takes effect immediately.
                self.refresh_letterbox();
            }
        }
    }

    fn press_at(&mut self, gx: f64, gy: f64) {
        self.press_at_id(gx, gy, u64::MAX);
    }
    fn press_at_id(&mut self, gx: f64, gy: f64, pid: u64) {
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
        self.release_at_id(gx, gy, u64::MAX);
    }
    fn release_at_id(&mut self, gx: f64, gy: f64, pid: u64) {
        self.mouse = (gx, gy);
        if let Some(a) = self.ptr.release(
            &mut self.sim,
            &self.zones,
            &mut self.renderer.mouse_down,
            pid,
            gx,
            gy,
        ) {
            self.apply(a);
        }
    }
    /// Focus loss: Flash delivers releaseOutside (NOT release) to the pressed button.
    /// Combat: charge cancels silently (1443 has no releaseOutside handler - shot never fires).
    /// Menu/Results: only releaseOutside badge setups (1194/1460) run; button action does not fire.
    fn blur_release(&mut self) {
        self.ptr.blur(&mut self.sim, &mut self.renderer.mouse_down);
        store_save(&mut self.sim);
        self.dirty_save = false;
    }

    /// Drop every GPU object that depends on the native surface. Called on
    /// suspend (Android SurfaceView destroyed / iOS resign-active): the
    /// retained wgpu surface would be invalid, and configuring it aborts.
    /// Game state (Sim/renderer/pack/fb) is deliberately untouched - resume
    /// rebuilds GPU objects around the same window, no reset.
    fn drop_gpu(&mut self) {
        self.surface = None;
        self.pipeline = None;
        self.bind_group = None;
        self.bind_layout = None;
        self.hi_tex = None;
        self.hi_bind_group = None;
        self.hi_size = (0, 0);
        self.uni_buf = None;
        self.sampler = None;
        self.tex_view = None;
        self.tex = None;
        self.queue = None;
        self.device = None;
        self.config = None;
        self.surface_ok = false;
        self.full_upload = true;
        self.scene_dirty = true;
        // Force the blit uniform re-upload on the rebuilt surface: the
        // key (surface size + viewport + res_scale) can be identical
        // across a suspend/resume, but the new uni_buf is zeroed.
        if let Ok(mut last) = LAST_UNI.lock() {
            *last = (0, 0, 0, 0, 255);
        }
    }

    /// (Re)configure the live surface at a physical size and record
    /// whether it succeeded (via the handler flag - configure errors
    /// are delivered synchronously to the device uncaptured handler).
    /// Zero sizes (fold/split transitions) and the suspended state are
    /// skipped; the caller has already recorded the size for letterbox.
    fn configure_surface(&mut self, w: u32, h: u32) {
        if !should_configure_surface(w, h, self.surface.is_some()) {
            return;
        }
        if let (Some(s), Some(cfg), Some(dev)) = (&self.surface, &mut self.config, &self.device) {
            cfg.width = w;
            cfg.height = h;
            self.configure_failed
                .store(false, std::sync::atomic::Ordering::SeqCst);
            s.configure(dev, cfg);
            self.surface_ok = !self
                .configure_failed
                .load(std::sync::atomic::Ordering::SeqCst);
            // (failure detail already logged by the uncaptured handler)
        }
    }

    /// Recreate ONLY the wgpu Surface object against the current window
    /// and reconfigure. Needed when the native window was swapped under
    /// us (rotation during startup, fold to another display): the old
    /// Surface object stays "Invalid surface" forever, re-configuring
    /// it never recovers. Device/pipeline/state are untouched.
    fn recreate_surface(&mut self) {
        let (Some(win), Some(mut cfg)) = (self.window.clone(), self.config.clone()) else {
            return;
        };
        let size = win.inner_size();
        if size.width > 0 && size.height > 0 {
            cfg.width = size.width;
            cfg.height = size.height;
            self.set_win_size(size.width as f64, size.height as f64);
        }
        // Drop the old Surface BEFORE creating the new one: two live
        // wgpu surfaces on one ANativeWindow abort inside hal with
        // ERROR_NATIVE_WINDOW_IN_USE_KHR (emulator repro).
        self.surface = None;
        self.surface_ok = false;
        let Some(instance) = &self.instance else {
            eprintln!("hs-app: surface recreation skipped (no instance)");
            return;
        };
        match instance.create_surface(win) {
            Ok(s) => {
                self.surface = Some(s);
                self.configure_surface(cfg.width, cfg.height);
            }
            Err(e) => eprintln!("hs-app: surface recreation failed ({e})"),
        }
    }

    fn ensure_surface(&mut self, window: Arc<Window>) {
        let size = window.inner_size();
        // (size recorded for letterbox; failures surface via handler)
        self.set_win_size(size.width as f64, size.height as f64);
        let instance = wgpu::Instance::default();
        let surface = match instance.create_surface(window.clone()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("hs-app: surface creation failed ({e}); running headless (no drawing)");
                return;
            }
        };
        // Adapter-less environments (headless CI, VM, broken driver): fall back
        // to wgpu's software adapter instead of panicking (cont560).
        let adapter =
            match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })) {
                Some(a) => a,
                None => match pollster::block_on(instance.request_adapter(
                    &wgpu::RequestAdapterOptions {
                        power_preference: wgpu::PowerPreference::default(),
                        compatible_surface: Some(&surface),
                        force_fallback_adapter: true,
                    },
                )) {
                    Some(a) => a,
                    None => {
                        eprintln!("hs-app: no GPU adapter; running headless (no drawing)");
                        return;
                    }
                },
            };
        let (device, queue) = match pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: None,
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::default(),
            },
            None,
        )) {
            Ok(dq) => dq,
            Err(e) => {
                eprintln!("hs-app: device creation failed ({e}); running headless (no drawing)");
                return;
            }
        };
        // Non-fatal wgpu errors: with panic=abort a validation error
        // (e.g. configuring a surface whose window is mid-rotation at
        // launch) aborts the whole process. Forward to a log handler
        // instead - transient surface errors self-heal via the draw()
        // rebuild path. Desktop visuals verified unchanged (handler
        // only fires on errors that previously crashed).
        let failed_flag = self.configure_failed.clone();
        device.on_uncaptured_error(Box::new(move |e| {
            let msg = format!("{e}");
            if msg.contains("Surface::configure") {
                failed_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            eprintln!("hs-app: wgpu uncaptured error (non-fatal): {e}");
        }));
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .unwrap_or(wgpu::TextureFormat::Rgba8UnormSrgb);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: caps
                .present_modes
                .first()
                .copied()
                .unwrap_or(wgpu::PresentMode::Fifo),
            alpha_mode: caps
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto),
            view_formats: vec![],
            desired_maximum_frame_latency: 1, // cont789 NEW-80a: 2->1 A/B on device only (pixels identical)
        };
        self.configure_failed
            .store(false, std::sync::atomic::Ordering::SeqCst);
        surface.configure(&device, &config);
        let initial_ok = !self
            .configure_failed
            .load(std::sync::atomic::Ordering::SeqCst);

        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fb"),
            size: wgpu::Extent3d {
                width: W,
                height: H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let tex_view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        // Round 8: precompiled Naga IR (598 B postcard) - no WGSL
        // parser in any binary. Regenerate from SHADER below with
        // tools/regen_shader.py (naga 24, matching wgpu 24).
        let blit_module: wgpu::naga::Module =
            postcard::from_bytes(BLIT_IR).expect("blit.ir.postcard deserialize");
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit"),
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(blit_module)),
        });
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let uni_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("view"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&tex_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uni_buf.as_entire_binding(),
                },
            ],
        });
        let pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&bind_layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit"),
            layout: Some(&pipe_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        self.surface = Some(surface);
        self.instance = Some(instance);
        self.device = Some(device);
        self.queue = Some(queue);
        self.config = Some(config);
        self.tex = Some(tex);
        self.surface_ok = initial_ok;
        self.pipeline = Some(pipeline);
        self.bind_group = Some(bind_group);
        self.uni_buf = Some(uni_buf);
        self.bind_layout = Some(bind_layout);
        // A fresh device/bind-layout invalidates any old vector target.
        self.hi_tex = None;
        self.hi_bind_group = None;
        self.hi_size = (0, 0);
        self.sampler = Some(sampler);
        self.window = Some(window);
    }

    /// Ensure the high-resolution vector target texture and its bind group
    /// match `w x h`. Bind groups are immutable in wgpu, so a resize rebuilds
    /// both.
    fn ensure_hi_texture(&mut self, w: u32, h: u32) -> bool {
        if self.hi_tex.is_some() && self.hi_bind_group.is_some() && self.hi_size == (w, h) {
            return true;
        }
        let (Some(device), Some(layout), Some(sampler), Some(uni_buf)) = (
            self.device.as_ref(),
            self.bind_layout.as_ref(),
            self.sampler.as_ref(),
            self.uni_buf.as_ref(),
        ) else {
            return false;
        };
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fb-hi"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fb-hi"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uni_buf.as_entire_binding(),
                },
            ],
        });
        self.hi_tex = Some(tex);
        self.hi_bind_group = Some(bind_group);
        self.hi_size = (w, h);
        true
    }

    fn draw(
        &mut self,
        cmds: Option<Vec<hs_render::DrawCmd>>,
        cpu_valid: bool,
        ui_state: Option<hs_render::RenderState>,
    ) {
        // Never acquire from a surface whose last configure failed:
        // wgpu's fatal-panic path (sink missing) aborts the process.
        // Retry configure at the last known size and skip this frame;
        // the next Resized/Redraw retries. Game state untouched.
        // Recovery ladder for a failed configure: (1) re-configure the
        // same Surface at the current window size; (2) if that still
        // fails, the native window was swapped under us - recreate the
        // Surface object. Keep requesting redraws so retries continue
        // at frame cadence until one succeeds (transient at launch /
        // during rotation settle). Game state untouched throughout.
        if !self.surface_ok {
            // Record-only pass left the CPU framebuffer stale; restore the
            // rasterized frame before the retry path can upload it.
            if !cpu_valid {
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
                    self.full_upload = true;
                }
            }
            if self.surface.is_some() {
                let (w, h) = self.win_size;
                self.configure_surface(w as u32, h as u32);
                if !self.surface_ok {
                    self.recreate_surface();
                }
            }
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            return;
        }
        // Record-only pass produced no CPU pixels. If the command stream is
        // skipped (no GPU config) or replay later fails, re-render the frame
        // rasterized from the pre-pass RenderState so the fallback CPU upload
        // is the exact frame rather than stale pixels.
        let mut cpu_valid = cpu_valid;
        if !cpu_valid && cmds.is_none() {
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
                self.full_upload = true;
                cpu_valid = true;
            }
        }
        // New quality: replay the recorded command stream at the physical
        // display resolution. Any replay/allocation failure falls through to
        // the bit-exact 640x300 CPU framebuffer (Original-quality fallback).
        let mut use_hi = false;
        if let (Some(cmds), Some(cfg)) = (cmds, self.config.as_ref()) {
            let (vdw, _, _, _) =
                surface_viewport(cfg.width as f64, cfg.height as f64, self.sim.save.res_scale);
            let tw = vdw.round().max(1.0) as u32;
            let th = ((tw as f64) * (H as f64) / (W as f64)).round().max(1.0) as u32;
            let max_dim = self
                .device
                .as_ref()
                .map(|d| d.limits().max_texture_dimension_2d)
                .unwrap_or(0);
            let had_hi = self.hi_tex.is_some() && self.hi_size == (tw, th);
            if !cmds.is_empty()
                && tw <= max_dim
                && th <= max_dim
                && self.native_vec.replay_owned(
                    &self.renderer,
                    &self.pack,
                    cmds,
                    tw,
                    th,
                    &self.fb.pixels,
                )
                && self.ensure_hi_texture(tw, th)
            {
                if let (Some(tex), Some(queue)) = (self.hi_tex.as_ref(), self.queue.as_ref()) {
                    // Retained replay reports only changed disjoint sub-rects;
                    // a recreated texture must be fully populated.
                    let full = [(0, 0, tw, th)];
                    let rects: &[(u32, u32, u32, u32)] = if had_hi {
                        self.native_vec.dirty_rects()
                    } else {
                        &full
                    };
                    let px = self.native_vec.pixels();
                    let stride = tw as usize * 4;
                    for &(dx, dy, dw, dh) in rects {
                        if dw == 0 || dh == 0 {
                            continue;
                        }
                        let start = dy as usize * stride + dx as usize * 4;
                        let end = (dy + dh - 1) as usize * stride + (dx + dw) as usize * 4;
                        if end > px.len() {
                            continue;
                        }
                        queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: tex,
                                mip_level: 0,
                                origin: wgpu::Origin3d { x: dx, y: dy, z: 0 },
                                aspect: wgpu::TextureAspect::All,
                            },
                            &px[start..end],
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(tw * 4),
                                rows_per_image: Some(dh),
                            },
                            wgpu::Extent3d {
                                width: dw,
                                height: dh,
                                depth_or_array_layers: 1,
                            },
                        );
                    }
                    use_hi = true;
                }
            }
        }
        if !use_hi && !cpu_valid {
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
                self.full_upload = true;
            }
        }
        // Scoped acquire: the error path must be able to drop_gpu()
        // (surface lost), which needs &mut self - refs can't outlive it.
        let frame = {
            let Some(surface) = self.surface.as_ref() else {
                return;
            };
            if self.queue.is_none()
                || self.config.is_none()
                || self.pipeline.is_none()
                || self.bind_group.is_none()
            {
                return;
            }
            match surface.get_current_texture() {
                Ok(f) => f,
                Err(e) => {
                    // Surface lost/outdated (sleep, display reconfig, fold):
                    // NEVER re-configure a suspect surface - on Android a
                    // stale wgpu surface aborts with "Invalid surface"
                    // (emulator repro). Drop GPU objects and immediately
                    // rebuild around the retained window (self-heals a
                    // launch-race configure failure; no Resumed needed).
                    // Game state untouched.
                    eprintln!("hs-app: surface lost ({e:?}); rebuilding GPU objects");
                    let win = self.window.clone();
                    self.drop_gpu();
                    if let Some(w) = win {
                        self.ensure_surface(w);
                    }
                    return;
                }
            }
        };
        let active_bind = if use_hi {
            self.hi_bind_group.as_ref()
        } else {
            self.bind_group.as_ref()
        };
        let (Some(_surface), Some(queue), Some(config), Some(pipeline), Some(bind_group)) = (
            &self.surface,
            &self.queue,
            &self.config,
            &self.pipeline,
            active_bind,
        ) else {
            return;
        };
        // cont789 NEW-47a: uniform values only change on resize; skip the
        // 32B write_buffer when (width,height) match the last upload.
        {
            let mut last = LAST_UNI.lock().unwrap();
            // Viewport-aware key: res-mode changes at the same surface size
            // must re-upload (fixed modes shrink the drawn stage rect).
            let (vdw, vdh, vox, voy) = surface_viewport(
                config.width as f64,
                config.height as f64,
                self.sim.save.res_scale,
            );
            let key = (
                config.width,
                config.height,
                vdw as u32,
                vdh as u32,
                self.sim.save.res_scale,
            );
            if *last != key {
                if let Some(buf) = &self.uni_buf {
                    let data: [f32; 8] = [
                        config.width as f32,
                        config.height as f32,
                        vdw as f32,
                        vdh as f32,
                        vox as f32,
                        voy as f32,
                        0.0,
                        0.0,
                    ];
                    queue.write_buffer(buf, 0, bytemuck::cast_slice(&data));
                }
                *last = key;
            }
        }
        // cont686 H1: upload only the dirty scanline band when possible.
        // Row stride 640*4=2560 is a multiple of the 256B alignment, so the
        // band keeps bytes_per_row aligned; full_upload on first/resize/panel
        // transitions (fb.reset_dirty happens after a successful band upload).
        let t0u = if self.prof.on {
            Some(Instant::now())
        } else {
            None
        };
        if use_hi {
            // The high-res target was uploaded above. Force a full raster
            // upload if a later frame falls back to Original quality.
            self.full_upload = true;
            self.fb.reset_dirty();
        } else {
            let band = if self.full_upload {
                None
            } else {
                self.fb.dirty_band()
            };
            match band {
                Some((y0, y1)) if y1 > y0 => {
                    let row_bytes = (W * 4) as usize;
                    let slice =
                        &self.fb.pixels[(y0 as usize) * row_bytes..(y1 as usize) * row_bytes];
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: self.tex.as_ref().unwrap(),
                            mip_level: 0,
                            origin: wgpu::Origin3d { x: 0, y: y0, z: 0 },
                            aspect: wgpu::TextureAspect::All,
                        },
                        slice,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(W * 4),
                            rows_per_image: Some(y1 - y0),
                        },
                        wgpu::Extent3d {
                            width: W,
                            height: y1 - y0,
                            depth_or_array_layers: 1,
                        },
                    );
                }
                _ => {
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: self.tex.as_ref().unwrap(),
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        &self.fb.pixels,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(W * 4),
                            rows_per_image: Some(H),
                        },
                        wgpu::Extent3d {
                            width: W,
                            height: H,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }
            self.full_upload = false;
            self.fb.reset_dirty();
        }
        if let Some(t) = t0u {
            self.prof.upload_ms += t.elapsed().as_secs_f64() * 1000.0;
            self.prof.uploads += 1;
        }
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = self
            .device
            .as_ref()
            .unwrap()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.0784,
                            g: 0.0863,
                            b: 0.1098,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit(std::iter::once(enc.finish()));
        frame.present();
        let _ = config;
    }
}

/// Desktop window inner size (logical px) for a resolution mode. Fixed
/// 1x/2x use exact stage multiples; Dynamic opens the same 2x default
/// (1280x600) while remaining resizable, so cycling 1x -> 2x -> Dynamic
/// lands on the same size as a fresh Dynamic launch.
#[cfg(any(test, not(any(target_os = "ios", target_os = "android"))))]
fn desktop_window_size(res_scale: u8) -> (f64, f64) {
    let f = match hs_core::res_scale_factor(res_scale) {
        0 => 2,
        f => f,
    };
    (W as f64 * f as f64, H as f64 * f as f64)
}

/// Display rect (w, h, ox, oy) of the 640x300 stage inside a (sw, sh)
/// physical surface for a resolution mode. Dynamic (factor 0) plain-fits
/// the surface; fixed 1x/2x shows the stage at exactly factor*stage px,
/// centered, clamped to fit smaller surfaces (aspect preserved) — the
/// same math as hs_render::css_fit_size (web). Pure: unit-tested.
fn surface_viewport(sw: f64, sh: f64, res_scale: u8) -> (f64, f64, f64, f64) {
    let f = hs_core::res_scale_factor(res_scale);
    let (dw, dh) = if f > 0 {
        let dw = W as f64 * f as f64;
        let dh = H as f64 * f as f64;
        let k = (sw.max(1.0) / dw).min(sh.max(1.0) / dh).min(1.0);
        (dw * k, dh * k)
    } else {
        let (scale, _, _) = hs_render::letterbox_fit(sw, sh);
        (W as f64 * scale, H as f64 * scale)
    };
    (dw, dh, (sw - dw) * 0.5, (sh - dh) * 0.5)
}

const BLIT_IR: &[u8] = include_bytes!("../../../assets/blit.ir.postcard");

/// WGSL source of BLIT_IR (readable source of truth; never parsed at
/// runtime). After editing, run `python3 tools/regen_shader.py`.
/// view.game is the DISPLAY size (px) of the stage rect chosen by
/// surface_viewport; view.off is its top-left offset in the surface.
#[allow(dead_code)] // source-of-truth for tools/regen_shader.py, intentionally unreferenced
const SHADER: &str = r#"
@group(0) @binding(0) var t: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
struct View { surface: vec2<f32>, game: vec2<f32>, off: vec2<f32>, pad: vec2<f32> }
@group(0) @binding(2) var<uniform> view: View;
@vertex fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    var p = array<vec2<f32>,3>(vec2<f32>(-1.0,-1.0), vec2<f32>(3.0,-1.0), vec2<f32>(-1.0,3.0));
    return vec4<f32>(p[i], 0.0, 1.0);
}
@fragment fn fs_main(@builtin(position) fc: vec4<f32>) -> @location(0) vec4<f32> {
    let local = fc.xy - view.off;
    if (local.x < 0.0 || local.y < 0.0 || local.x >= view.game.x || local.y >= view.game.y) {
        return vec4<f32>(0.0784, 0.0863, 0.1098, 1.0);
    }
    return textureSample(t, samp, local / view.game);
}
"#;

impl ApplicationHandler for App {
    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        // Mobile lifecycle: flush save before possible process kill (SWF
        // flush-on-unload analog), then drop the GPU surface (Android
        // destroyed the SurfaceView; iOS resigned active). Sim/pack/fb
        // survive - resumed() rebuilds GPU objects, no state reset.
        store_save(&mut self.sim);
        self.dirty_save = false;
        self.drop_gpu();
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        match resume_action(self.window.is_some(), self.surface.is_some()) {
            ResumeAction::None => return,
            ResumeAction::CreateSurface => {
                // Window retained by winit across suspend; rebuild only
                // the surface around it (never a second window).
                let window = self.window.clone().expect("window retained");
                self.ensure_surface(window);
                self.scene_dirty = true;
                self.full_upload = true;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
                return;
            }
            ResumeAction::CreateWindowAndSurface => {}
        }
        let (init_w, init_h) = self.mode_window_size(None);
        let fixed_init = {
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            {
                hs_core::res_scale_factor(self.sim.save.res_scale) > 0
            }
            #[cfg(any(target_os = "ios", target_os = "android"))]
            {
                false
            }
        };
        let mut attrs = Window::default_attributes()
            .with_title("HunterStory")
            .with_inner_size(LogicalSize::new(init_w, init_h))
            .with_resizable(!fixed_init);
        // cont790: assets/icon.png as window/taskbar icon (embedded bytes;
        // decoded with the same PNG path as the pack - no new deps).
        if let Some((px, w, h)) = hs_assets::decode_png(include_bytes!("../../../assets/icon.png"))
        {
            if let Ok(icon) = winit::window::Icon::from_rgba(px, w, h) {
                attrs = attrs.with_window_icon(Some(icon));
            }
        }
        let window = Arc::new(event_loop.create_window(attrs).expect("window"));
        self.ensure_surface(window);
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            self.apply_res_mode();
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Apply finished cloud-worker results promptly (and keep the
        // loop waking while a transfer is in flight so status /
        // completion land without waiting for the 30 Hz deadline).
        self.poll_cloud();
        if self.cloud_rx.is_some() {
            // Wake at 10 Hz while waiting: prompt result delivery
            // without busy-spinning a core for a multi-minute wait.
            // Redraw when dirty so clicks/status changes are painted
            // (without this the retry-click feedback was invisible).
            if self.scene_dirty {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                Instant::now() + std::time::Duration::from_millis(100),
            ));
            return;
        }
        // cont686 H1: wake immediately for input-dirty scenes; otherwise sleep
        // until the next 30 Hz tick deadline. acc only grows inside
        // RedrawRequested, so pending time is estimated from `last` here -
        // this also covers platforms that don't auto-redraw at WaitUntil expiry.
        let pending = self.acc + (Instant::now() - self.last).as_secs_f64().min(0.25);
        if self.scene_dirty || pending >= STEP {
            event_loop.set_control_flow(winit::event_loop::ControlFlow::Poll);
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        } else {
            let remain = (STEP - pending).max(0.001);
            event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                Instant::now() + std::time::Duration::from_secs_f64(remain),
            ));
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                self.scene_dirty = true;
                self.full_upload = true; // cont686: resize repaints (letterbox change)
                                         // Rotate/fold/resize: always track the size for input
                                         // letterbox, but only configure a live non-zero surface
                                         // (0x0 occurs mid-fold; suspended has no surface).
                if size.width > 0 && size.height > 0 {
                    self.set_win_size(size.width as f64, size.height as f64);
                }
                self.configure_surface(size.width, size.height);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                // DPI change (monitor move / fold to another display)
                // without a Resized on some platforms: adopt the
                // window's new physical inner size (re-letterbox mapping).
                if let Some(w) = &self.window {
                    let sz = w.inner_size();
                    if sz.width > 0 && sz.height > 0 {
                        self.set_win_size(sz.width as f64, sz.height as f64);
                    }
                    self.configure_surface(sz.width, sz.height);
                }
            }
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                let dt = (now - self.last).as_secs_f64().min(0.25);
                self.last = now;
                self.acc += dt;
                let t0 = if self.prof.on {
                    Some(Instant::now())
                } else {
                    None
                };
                let mut steps = 0;
                while self.acc >= STEP && steps < 5 {
                    self.sim.tick();
                    self.acc -= STEP;
                    steps += 1;
                }
                if let Some(t) = t0 {
                    self.prof.tick_ms += t.elapsed().as_secs_f64() * 1000.0;
                    self.prof.ticks += steps as u64;
                }
                // Drop catch-up debt like SWF frame skipping (no fast-forward after stalls)
                if steps >= 5 && self.acc >= STEP {
                    self.acc = 0.0;
                }
                // cont686 H5: edge-triggered Results save (was: every presented frame
                // while resting on Results = 60-120 disk writes/s). The Combat->Results
                // transition inside tick() doesn't set dirty_save, so latch it here once.
                if self.sim.phase == Phase::Results && self.prev_phase != Phase::Results {
                    self.dirty_save = true;
                    self.scene_dirty = true;
                }
                self.prev_phase = self.sim.phase;
                if self.dirty_save {
                    let t0 = if self.prof.on {
                        Some(Instant::now())
                    } else {
                        None
                    };
                    store_save(&mut self.sim);
                    if let Some(t) = t0 {
                        self.prof.save_ms += t.elapsed().as_secs_f64() * 1000.0;
                        self.prof.saves += 1;
                    }
                    self.dirty_save = false;
                }
                // cont686 H1: render only when the scene can have changed. Menu/Results
                // ticks advance sim.frame only (pick icons excepted) - pixels are static.
                let animated =
                    steps > 0 && (self.sim.phase == Phase::Combat || self.sim.now_picking);
                if animated || self.scene_dirty {
                    self.scene_dirty = false;
                    if self.panel != self.rendered_panel {
                        self.full_upload = true;
                        self.rendered_panel = self.panel;
                    } // cont686: bg switch -> full upload
                    let t0 = if self.prof.on {
                        Some(Instant::now())
                    } else {
                        None
                    };
                    let record_vector = self.sim.is_vector_quality();
                    // New quality without the debug overlay: first pass records
                    // the vector command stream with CPU pixel writes skipped.
                    // Effect frames (baked button faces / direct CPU pixel
                    // patches) and any replay fallback re-render the same
                    // frame rasterized from the pre-pass RenderState, so the
                    // CPU framebuffer stays authoritative without paying
                    // raster cost on ordinary effect-free vector frames.
                    let record_only = record_vector && !self.prof.overlay;
                    let ui_state = if record_only {
                        Some(self.renderer.snapshot_state())
                    } else {
                        None
                    };
                    if record_vector {
                        if let Some(old) = self.native_vec.take_recycled_commands() {
                            self.fb.recycle_commands(old);
                        }
                    }
                    if record_only {
                        self.fb.start_recording_only();
                    } else if record_vector {
                        self.fb.start_recording();
                    }
                    self.renderer.render_into(
                        &self.sim,
                        &self.pack,
                        self.panel,
                        self.page,
                        &mut self.fb,
                        &mut self.zones,
                    ); // cont686 H13: reuse zone buffer
                    let mut ro_cmds = None;
                    let mut cpu_valid = !record_only;
                    if record_only {
                        ro_cmds = self.fb.take_commands();
                        let needs_raster = ro_cmds.as_ref().is_none_or(|cmds| {
                            cmds.is_empty() || cmds.iter().any(|c| c.raster_effect_rect().is_some())
                        });
                        if needs_raster {
                            if let Some(state) = ui_state {
                                self.renderer.restore_state(state);
                            }
                            self.renderer.render_into(
                                &self.sim,
                                &self.pack,
                                self.panel,
                                self.page,
                                &mut self.fb,
                                &mut self.zones,
                            );
                            cpu_valid = true;
                        }
                    }
                    if let Some(t) = t0 {
                        self.prof.render_ms += t.elapsed().as_secs_f64() * 1000.0;
                        self.prof.renders += 1;
                    }
                    // cont688: optional on-screen profiler overlay (top-left, debug red).
                    // Drawn AFTER timing so overlay cost is not in render_ms; it only
                    // marks the fb (real upload below carries it). Off by default.
                    if self.prof.overlay && !self.prof.last_line.is_empty() {
                        let txt = self.prof.last_line.clone();
                        self.renderer
                            .draw_text(&mut self.fb, 4, 4, 10.0, [255, 80, 80], &txt);
                    }
                    let vector_cmds = if record_only {
                        ro_cmds
                    } else if record_vector {
                        self.fb.take_commands()
                    } else {
                        None
                    };
                    // Hover cursor: pointer over any clickable zone (cont641 #9).
                    let hov =
                        hs_render::hit_test(&self.zones, self.mouse.0 as f32, self.mouse.1 as f32)
                            .is_some();
                    if hov != self.cursor_pointer {
                        self.cursor_pointer = hov;
                        if let Some(w) = &self.window {
                            w.set_cursor(if hov {
                                winit::window::CursorIcon::Pointer
                            } else {
                                winit::window::CursorIcon::Default
                            });
                        }
                    }
                    self.draw(vector_cmds, cpu_valid, ui_state);
                    // SWF rollOver latch is updated after the draw so a draw-time
                    // raster fallback re-render observes the same sim state.
                    let popup_flipped = self.sim.note_popup_hover(
                        match hs_render::hit_test(
                            &self.zones,
                            self.mouse.0 as f32,
                            self.mouse.1 as f32,
                        ) {
                            Some(UiAction::SpendSkill(n, _)) => Some(n),
                            _ => None,
                        },
                    );
                    if popup_flipped {
                        self.scene_dirty = true;
                    } // one settling render (latch flipped after render)
                } else if self.prof.on {
                    self.prof.skipped += 1;
                }
                self.prof.maybe_log();
                // cont686 H1: sleep until the next 30 Hz tick deadline instead of
                // chaining request_redraw at display rate (about_to_wait re-arms).
                event_loop.set_control_flow(if self.scene_dirty || self.acc >= STEP {
                    winit::event_loop::ControlFlow::Poll
                } else {
                    let remain = (STEP - self.acc).max(0.001);
                    winit::event_loop::ControlFlow::WaitUntil(
                        Instant::now() + std::time::Duration::from_secs_f64(remain),
                    )
                });
                if self.scene_dirty || self.acc >= STEP {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::Focused(false) => {
                // Focus loss mid-press: Flash sends releaseOutside (not release).
                self.blur_release();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let (gx, gy) = self.to_game(position.x, position.y);
                self.mouse = (gx, gy);
                self.renderer.mouse = (gx as f32, gy as f32);
                self.sim.cursor_x = gx;
                self.sim.cursor_y = gy;
                // cont789 NEW-29a: hover-gated dirty. Pixels change only when
                // the hovered zone identity changes (zone-driven panels), so
                // move floods coalesce. Exempt: Combat (cursor sprite follows
                // mouse; also animated ticks), Options (curhotkey follow icon
                // + digit states poll mouse), Curiosity/AscendNag/Alloc
                // (rect-hover fills + latch polling), dynascoretype hub hover.
                let exempt = self.sim.phase == Phase::Combat
                    || matches!(
                        self.panel,
                        Panel::Options | Panel::Curiosity | Panel::AscendNag | Panel::AscendAlloc
                    )
                    || self.sim.save.dynascoretype;
                if exempt {
                    self.scene_dirty = true;
                } else {
                    let fp = hit_test(&self.zones, gx as f32, gy as f32);
                    if fp != self.hover_fp {
                        self.hover_fp = fp;
                        self.scene_dirty = true;
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                self.scene_dirty = true; // cont686
                                         // CursorMoved may not have fired yet (click without prior move on macOS):
                                         // fall back to stored position only if it is non-origin; press_at updates mouse.
                self.press_at(self.mouse.0, self.mouse.1);
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                self.scene_dirty = true; // cont686
                self.release_at(self.mouse.0, self.mouse.1);
            }
            WindowEvent::Touch(winit::event::Touch {
                phase,
                location,
                id,
                ..
            }) => {
                self.scene_dirty = true; // cont686
                let (gx, gy) = self.to_game(location.x, location.y);
                let pid = id;
                match phase {
                    winit::event::TouchPhase::Started => self.press_at_id(gx, gy, pid),
                    winit::event::TouchPhase::Ended => self.release_at_id(gx, gy, pid),
                    winit::event::TouchPhase::Cancelled => {
                        if self.ptr.active == Some(pid) {
                            self.blur_release()
                        }
                    } // gesture taken over: releaseOutside, no fire
                    _ => {
                        if self.ptr.active.map(|a| a != pid).unwrap_or(false) { /* second contact move: cursor stays with active pointer (cont544) */
                        } else {
                            self.mouse = (gx, gy);
                            self.renderer.mouse = (gx as f32, gy as f32);
                            self.sim.cursor_x = gx;
                            self.sim.cursor_y = gy;
                        }
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if !event.state.is_pressed() {
                    return;
                }
                self.scene_dirty = true; // cont686: keys can change the scene (hotkeys, space toggle)
                match event.physical_key {
                    // AS2 keyPress "q"/"w"/... are character events: text must be the lowercase char (Shift+Q gives "Q", no fire)
                    PhysicalKey::Code(KeyCode::KeyQ) => {
                        if event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('q'))
                            .unwrap_or(false)
                        {
                            self.sim.select_hotkey(1)
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyW) => {
                        if event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('w'))
                            .unwrap_or(false)
                        {
                            self.sim.select_hotkey(2)
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyE) => {
                        if event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('e'))
                            .unwrap_or(false)
                        {
                            self.sim.select_hotkey(3)
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyA) => {
                        if event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('a'))
                            .unwrap_or(false)
                        {
                            self.sim.select_hotkey(4)
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyS) => {
                        if event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('s'))
                            .unwrap_or(false)
                        {
                            self.sim.select_hotkey(5)
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyD) => {
                        if event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('d'))
                            .unwrap_or(false)
                        {
                            self.sim.select_hotkey(6)
                        }
                    }
                    PhysicalKey::Code(KeyCode::Space) => {
                        // SWF Space handler lives on 1200_1 inside 1333: skills sub-view only (cont542)
                        if self.sim.phase == Phase::Menu && self.panel == Panel::Skills {
                            self.sim.toggle_shiftkeydown();
                        }
                    }
                    PhysicalKey::Code(KeyCode::Escape) => {
                        // SWF: no Escape handler anywhere (cont522; was menu->hub navigation)
                    }
                    PhysicalKey::Code(KeyCode::KeyP) => {
                        // AS2 keyPress "P" = Shift+P; text is "P" only when shifted
                        let shifted = event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('P'))
                            .unwrap_or(false);
                        if shifted && self.sim.phase == Phase::Combat {
                            self.sim.quit_to_results();
                            self.dirty_save = true;
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyJ) => {
                        let capj = event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('J'))
                            .unwrap_or(false);
                        if capj && self.sim.phase == Phase::Combat {
                            self.sim.press_j()
                        }
                    } // btn1443 keyPress "J" = Shift+J, combat-only (cont542)
                    PhysicalKey::Code(KeyCode::Digit1) => {
                        // btn 1210 keyPress "!": Shift+1 (text "!" when shifted) -> frame7 delete-confirm; only from hub/options
                        let bang = event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('!'))
                            .unwrap_or(false);
                        if bang
                            && self.sim.phase == Phase::Menu
                            && matches!(self.panel, Panel::Menu | Panel::Missions | Panel::Skills)
                        {
                            self.panel = Panel::DeleteConfirm;
                        } // btn1210 only in hub frame (cont523)
                    }
                    PhysicalKey::Code(KeyCode::Slash) => {
                        // event_mc 1200 keyPress "?": Shift+/ -> frame11 secret badges (+ badgex4/hasxbadge per SWF)
                        let ques = event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('?'))
                            .unwrap_or(false);
                        if ques && self.sim.phase == Phase::Menu && self.panel == Panel::Skills {
                            self.sim.save.badgx[3] = true;
                            self.sim.save.hasxbadge = true;
                            self.panel = Panel::SecretBadges;
                            self.sim.badge_seen_snap = self.sim.badge_seen_snapshot();
                            self.dirty_save = true;
                        }
                        // 1200_1 inside 1333 = skills sub-view only (cont542; cont420 widened wrongly)
                        else if ques && self.sim.phase == Phase::Combat {
                            self.sim.hit_testing = true;
                        } // btn1443 '?' sets textColor 0 one-way, never toggles back (cont542)
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

fn default_app() -> App {
    let pack = AssetPack::load();
    let renderer = Renderer::new(&pack);
    App {
        sim: Sim::new_with_bank(load_bank(), hs_core::save::wall_now_ms()),
        renderer,
        pack,
        fb: Framebuffer::new(),
        panel: Panel::Intro,
        page: 0,
        zones: Vec::new(),
        mouse: (320.0, 150.0),
        win_size: (960.0, 450.0),
        lb_scale: (960.0 / W as f64).min(450.0 / H as f64).max(0.01),
        lb_ox: 0.0,
        lb_oy: 0.0,
        last: Instant::now(),
        acc: 0.0,
        scene_dirty: true, // cont686: first frame always renders
        prev_phase: Phase::Menu,
        rendered_panel: Panel::Intro,
        full_upload: true,
        prof: Prof::new(),
        window: None,
        surface: None,
        device: None,
        instance: None,
        queue: None,
        config: None,
        surface_ok: false,
        configure_failed: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        tex: None,
        bind_layout: None,
        hi_tex: None,
        hi_bind_group: None,
        hi_size: (0, 0),
        native_vec: hs_render::NativeVectorReplayer::new(),
        tex_view: None,
        pipeline: None,
        bind_group: None,
        uni_buf: None,
        sampler: None,
        ptr: hs_render::PointerState {
            active: None,
            charging: false,
            pending: None,
        },
        dirty_save: false,
        cursor_pointer: false,
        hover_fp: None,
        cloud_rx: None,
        cloud_cancel: None,
    }
}

/// Desktop (macOS/Windows/Linux) entry point. Also the iOS entry point:
/// winit's iOS platform calls `main` via its UIApplicationMain bootstrap.
pub fn run() {
    // iOS: cwd is the app bundle (read-only). HOME points at the app
    // sandbox; save under its Documents dir.
    #[cfg(target_os = "ios")]
    if let Ok(home) = std::env::var("HOME") {
        let _ = MOBILE_SAVE_DIR.set(std::path::PathBuf::from(home).join("Documents"));
    }
    let mut app = default_app();
    let event_loop = EventLoop::new().expect("event loop");
    let _ = event_loop.run_app(&mut app);
    store_save(&mut app.sim);
}

/// Android entry point (android-activity native-activity feature).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn android_main(app: winit::platform::android::activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;
    // App-private writable dir (cwd "/" is read-only; save must never be
    // cwd-relative on Android). Set before default_app()/load_save().
    if let Some(dir) = app.internal_data_path() {
        let _ = MOBILE_SAVE_DIR.set(dir.clone());
        // JNI bridge for clipboard/browser/OAuth (set once, before any
        // transfer action can run).
        let _ = ANDROID_BRIDGE.set(AndroidBridge {
            vm: app.vm_as_ptr().cast(),
            activity: app.activity_as_ptr().cast(),
            files_dir: dir,
        });
    }
    let mut hs = default_app();
    let mut builder = winit::event_loop::EventLoopBuilder::<()>::new();
    builder.with_android_app(app);
    let event_loop = builder.build().expect("event loop");
    let _ = event_loop.run_app(&mut hs);
    store_save(&mut hs.sim);
}

/// Headless save-transfer smoke test (env-gated):
///   HS_TRANSFER_TEST=1 HS_TEST_SAVE_DIR=/tmp/dir ./hs-app
/// Boots without a window: encodes the current save to a code, mutates
/// the save, then imports the code back through the same shell path the
/// Transfer panel uses (apply_imported_save + store) and verifies the
/// restored fields, printing TRANSFER-TEST-PASS/FAIL. Exits 0/1.
pub fn transfer_test_main() -> i32 {
    let dir = std::env::var("HS_TEST_SAVE_DIR").unwrap_or_else(|_| "/tmp/hs-transfer-test".into());
    let _ = std::fs::create_dir_all(&dir);
    std::env::set_var("HS_SAVE_DIR", &dir);
    let mut sim = hs_core::Sim::new({
        let mut sv = hs_core::Save::default();
        sv.migrate_with_now(&mut || 0.5, 1_700_000_000_000);
        sv.level = 37.0;
        sv.mesos = 424242.0;
        sv
    });
    let code = match hs_core::encode_save_code(&sim.save) {
        Ok(c) => c,
        Err(e) => {
            println!("TRANSFER-TEST-FAIL encode: {e}");
            return 1;
        }
    };
    let json = sim.save.export_json();
    // Mutate, then import the code back (panel path).
    sim.save.level = 1.0;
    sim.save.mesos = 0.0;
    let back = match hs_core::decode_save_code(&code) {
        Ok(v) => v,
        Err(e) => {
            println!("TRANSFER-TEST-FAIL decode: {e}");
            return 1;
        }
    };
    sim.apply_imported_save(back);
    // File route: exported JSON must re-import identically.
    let file_ok = hs_core::Save::import_json(&json)
        .map(|v| (v.level, v.mesos) == (37.0, 424242.0))
        .unwrap_or(false);
    let ok = sim.save.level == 37.0 && sim.save.mesos == 424242.0 && file_ok;
    println!(
        "TRANSFER-TEST-{} level={} mesos={} file_ok={} code_len={}",
        if ok { "PASS" } else { "FAIL" },
        sim.save.level,
        sim.save.mesos,
        file_ok,
        code.chars().count()
    );
    if ok {
        0
    } else {
        1
    }
}

/// C/FFI entry for mobile shells (iOS bootstrap; Android uses
/// android_main in hs-mobile). Delegates to run().
pub fn main_entry() {
    if std::env::var_os("HS_TRANSFER_TEST").is_some() {
        std::process::exit(transfer_test_main());
    }
    run();
}

#[cfg(test)]
mod cloud_tests {
    use super::*;

    #[test]
    fn callback_wait_times_out_cleanly_when_tab_closed() {
        // Regression: closing the browser mid-sign-in must produce a
        // clean timeout error, not a hang. Short deadline keeps the
        // test fast; production waits 180 s on the worker thread.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let t0 = std::time::Instant::now();
        let never = std::sync::atomic::AtomicBool::new(false);
        let err = match wait_for_callback(&listener, std::time::Duration::from_millis(150), &never)
        {
            Ok(_) => panic!("closed tab must time out, not hang"),
            Err(e) => e,
        };
        assert!(err.contains("timed out"), "err: {err}");
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(2),
            "wait must respect its deadline"
        );
    }

    #[test]
    fn cloud_worker_is_nonblocking_and_reports_progress() {
        // Regression (Windows "Not responding" on browser-tab close):
        // spawning the cloud job must return immediately; results
        // arrive over the channel instead of blocking the caller.
        use std::sync::mpsc::TryRecvError;
        let t0 = std::time::Instant::now();
        let (rx, _cancel) = spawn_cloud_worker(|tx, _c| {
            // Simulate the long sign-in wait off the caller thread.
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = tx.send(CloudEvent::Progress("waiting".into()));
            let _ = tx.send(CloudEvent::Uploaded {
                local_slot: 0,
                cloud_slot: 0,
                result: Ok(()),
            });
        });
        assert!(
            t0.elapsed() < std::time::Duration::from_millis(100),
            "spawn must not block the caller"
        );
        // Poll like poll_cloud does: first event within ~1 s, no hang.
        let deadline = t0 + std::time::Duration::from_secs(2);
        let mut saw: Vec<String> = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(CloudEvent::Progress(m)) => saw.push(m),
                Ok(CloudEvent::Uploaded { result: Ok(()), .. }) => {
                    saw.push("done".into());
                    break;
                }
                Ok(_) => {}
                Err(TryRecvError::Empty) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "worker events must arrive promptly"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(TryRecvError::Disconnected) => panic!("worker exited without final event"),
            }
        }
        assert_eq!(saw, ["waiting", "done"]);
    }

    #[test]
    fn callback_wait_aborts_promptly_on_cancel() {
        // Regression ("loses click after closing the browser tab"):
        // closing the tab never connects, so the worker would sit in
        // accept() for the full timeout and swallow the user's retry
        // click. Setting the cancel flag (the retry click does this)
        // must abort the wait within ~100 ms with a clean error.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel2 = cancel.clone();
        let t0 = std::time::Instant::now();
        let handle = std::thread::spawn(move || {
            wait_for_callback(&listener, std::time::Duration::from_secs(180), &cancel2)
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let err = handle
            .join()
            .expect("wait thread panicked")
            .expect_err("cancelled wait must error, not connect");
        assert!(err.contains("cancelled"), "err: {err}");
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(2),
            "cancel must abort promptly, not after the 180 s wait"
        );
    }

    // Round 10: hand-rolled HTTP client fixture tests. The server is a
    // std TcpListener serving one canned response per connection; the
    // client reaches it over plain http://127.0.0.1 (the TLS path shares
    // the parser via the Conn enum).
    fn serve_once<F>(respond: F) -> (u16, std::thread::JoinHandle<Vec<u8>>)
    where
        F: FnOnce(&str) -> String + Send + 'static,
    {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fixture");
        let port = listener.local_addr().expect("local addr").port();
        let handle = std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            let mut stream = listener.accept().expect("accept").0;
            stream
                .set_read_timeout(Some(std::time::Duration::from_millis(400)))
                .ok();
            let mut n = 0;
            loop {
                match stream.read(&mut buf[n..]) {
                    Ok(0) | Err(_) => break,
                    Ok(m) => {
                        n += m;
                        if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                            // Headers complete; one more short read for body.
                            stream
                                .set_read_timeout(Some(std::time::Duration::from_millis(200)))
                                .ok();
                        }
                        if n >= 8192 {
                            break;
                        }
                    }
                }
            }
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let resp = respond(&req);
            stream.write_all(resp.as_bytes()).ok();
            stream.flush().ok();
            req.into_bytes()
        });
        (port, handle)
    }

    #[test]
    fn http_get_content_length() {
        let (port, srv) = serve_once(|req| {
            assert!(req.starts_with("GET /x?y=1 HTTP/1.1"), "req: {req}");
            assert!(
                req.to_lowercase().contains("authorization: bearer t"),
                "req: {req}"
            );
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello".into()
        });
        let url = format!("http://127.0.0.1:{port}/x?y=1");
        assert_eq!(
            http_get(&url, &[("Authorization", "Bearer T")]).expect("get"),
            "hello"
        );
        let _ = srv.join().expect("server thread");
    }

    #[test]
    fn http_get_chunked_with_trailer() {
        let (port, srv) = serve_once(|_| {
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\nX-T: 1\r\n\r\n".into()
        });
        let url = format!("http://127.0.0.1:{port}/");
        assert_eq!(http_get(&url, &[]).expect("chunked"), "hello world");
        let _ = srv.join().expect("server thread");
    }

    #[test]
    fn http_error_status_is_err_with_code() {
        let (port, srv) =
            serve_once(|_| "HTTP/1.1 403 Forbidden\r\nContent-Length: 2\r\n\r\nno".into());
        let url = format!("http://127.0.0.1:{port}/");
        let err = http_get(&url, &[]).expect_err("403 must error");
        assert!(err.contains("403"), "err: {err}");
        let _ = srv.join().expect("server thread");
    }

    #[test]
    fn http_post_sends_body_and_follows_redirect() {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fixture");
        let port = listener.local_addr().expect("local addr").port();
        let srv = std::thread::spawn(move || {
            let mut seen: Vec<String> = Vec::new();
            for expect_redirect in [true, false] {
                let mut stream = listener.accept().expect("accept").0;
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .ok();
                let mut buf = [0u8; 8192];
                let mut n = 0;
                loop {
                    match stream.read(&mut buf[n..]) {
                        Ok(0) | Err(_) => break,
                        Ok(m) => {
                            n += m;
                            if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                                stream
                                    .set_read_timeout(Some(std::time::Duration::from_millis(200)))
                                    .ok();
                            }
                            if n >= 8192 {
                                break;
                            }
                        }
                    }
                }
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                seen.push(req.clone());
                if expect_redirect {
                    assert!(req.starts_with("POST /up HTTP/1.1"), "req1: {req}");
                    assert!(
                        req.to_lowercase().contains("content-length: 4"),
                        "req1: {req}"
                    );
                    assert!(req.ends_with("BODY"), "req1: {req}");
                    stream
                        .write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /final\r\nContent-Length: 0\r\n\r\n")
                        .ok();
                } else {
                    assert!(req.starts_with("POST /final HTTP/1.1"), "req2: {req}");
                    assert!(req.ends_with("BODY"), "307 must replay body: {req}");
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .ok();
                }
                stream.flush().ok();
            }
            seen
        });
        let url = format!("http://127.0.0.1:{port}/up");
        let out = http_post(&url, &[], "text/plain", "BODY").expect("post+redirect");
        assert_eq!(out, "ok");
        let seen = srv.join().expect("server thread");
        assert_eq!(seen.len(), 2);
    }

    #[test]
    fn google_setup_line_parses_client_and_tokens() {
        let mut cfg = CloudConfig::default();
        assert!(apply_google_setup_line(
            &mut cfg,
            "GOOGLE_CLIENT ...apps.googleusercontent.com"
        ));
        assert_eq!(cfg.client_id, "...apps.googleusercontent.com");
        assert!(apply_google_setup_line(&mut cfg, "TOKEN ya29.token"));
        assert_eq!(cfg.access_token, "ya29.token");
        // a save code is not a setup line
        assert!(!apply_google_setup_line(&mut cfg, "HS1.abc"));
    }
    #[test]
    fn android_cloud_defaults_use_web_server_client() {
        // Regression test for ApiException 8:[28405]: the original
        // client IDs were supplied as web=c5v0..., desktop=dfcb...,
        // but code aliased both to dfcb... and passed that Desktop
        // client to AuthorizationClient.requestOfflineAccess().
        // Android native sign-in must use the distinct Web client;
        // desktop loopback must retain the Desktop client.
        assert_ne!(DESKTOP_GOOGLE_CLIENT_ID, WEB_GOOGLE_CLIENT_ID);
        assert!(DESKTOP_GOOGLE_CLIENT_ID.contains("dfcbvd3s0hvv4d3h0iu59ntv12hfuvbv"));
        assert!(WEB_GOOGLE_CLIENT_ID.contains("c5v0lgq13sj7tl1gj715bu12kmu0msca"));
        let cfg = load_cloud_config();
        if cfg!(target_os = "android") {
            assert_eq!(
                cfg.client_id, WEB_GOOGLE_CLIENT_ID,
                "android default must be the web server client id"
            );
            assert_eq!(ANDROID_GOOGLE_CLIENT_ID, WEB_GOOGLE_CLIENT_ID);
        } else {
            assert_eq!(cfg.client_id, DESKTOP_GOOGLE_CLIENT_ID);
        }
        let _ = cfg;
    }
    #[test]
    fn oauth_result_file_parses_code_token_error() {
        let r = parse_oauth_result("code=4/0AfJoh x\nerror=\n");
        assert_eq!(r.code.as_deref(), Some("4/0AfJoh x"));
        assert_eq!(r.access_token, None);
        assert_eq!(r.error, None);
        let r = parse_oauth_result("access_token=ya29.token\n");
        assert_eq!(r.access_token.as_deref(), Some("ya29.token"));
        assert_eq!(r.code, None);
        let r =
            parse_oauth_result("error=ApiException status=12501 user cancelled Google sign-in\n");
        assert_eq!(r.code, None);
        // Raw text keeps the status for logs; the user-facing path maps
        // any cancel wording to one plain message.
        let e = r.error.unwrap();
        assert!(e.contains("12501"));
        assert!(hs_core::cloud::is_sign_in_cancel(&e));
        let r = parse_oauth_result("");
        assert_eq!((r.code, r.access_token, r.error), (None, None, None));
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    // Mobile rotate/fold regression (emulator repro 2026-12-15):
    // `resumed()` early-returned whenever a window existed, so after
    // Android destroyed the SurfaceView (Suspended) the stale wgpu
    // surface was reused and `Surface::configure` aborted the process
    // ("Invalid surface", SIGABRT in android_main). State must survive
    // suspend/resume untouched; only GPU objects are rebuilt.
    #[test]
    fn resume_rebuilds_surface_when_missing_but_keeps_window() {
        // Fresh start: create window + surface.
        assert_eq!(
            resume_action(false, false),
            ResumeAction::CreateWindowAndSurface
        );
        // After Suspended (surface dropped, window retained by winit):
        // rebuild ONLY the surface - never a second window, never a
        // state reset.
        assert_eq!(resume_action(true, false), ResumeAction::CreateSurface);
        // Redundant back-to-back Resumed (winit docs: handle gracefully):
        // no-op.
        assert_eq!(resume_action(true, true), ResumeAction::None);
    }

    #[test]
    fn fold_resize_skips_zero_and_missing_surface() {
        // Foldable / split-screen transitions pass through 0x0; configuring
        // a 0-size surface is a validation error. And with no surface
        // (suspended), a resize must be remembered, not configured.
        assert!(!should_configure_surface(0, 2400, true));
        assert!(!should_configure_surface(2400, 0, true));
        assert!(!should_configure_surface(0, 0, true));
        assert!(!should_configure_surface(2400, 1080, false));
        // Normal rotate: new physical size, live surface -> configure.
        assert!(should_configure_surface(2400, 1080, true));
        assert!(should_configure_surface(1080, 2400, true));
    }

    #[test]
    fn mobile_save_path_is_absolute() {
        // Bug: on Android resolve_save_path fell through to cwd-relative
        // "hunterstory_save.json"; NativeActivity cwd is "/" (read-only),
        // so every store_save write failed silently. The injected
        // app-private dir branch must yield an absolute path verbatim.
        let dir = std::path::Path::new("/data/user/0/com.servepeak.hunterstory/files");
        let p = resolve_save_path_with(Some(dir));
        assert!(p.is_absolute(), "save path must be absolute: {p:?}");
        assert_eq!(p, dir.join("hunterstory_save.json"));
        // And the plain resolved path (what this host uses) is well-formed.
        let p = save_path_for_test();
        assert_eq!(p.file_name().unwrap(), "hunterstory_save.json");
    }

    #[test]
    fn fixed_res_modes_letterbox_into_surface() {
        // Bug: on mobile CycleResScale was inert (comment: "mode is inert").
        // Fixed modes must letterbox the stage at exactly factor*stage px
        // inside the surface; Dynamic fits the whole surface.
        // Surface 2400x1080: fit scale would be 3.6.
        let vp = surface_viewport(2400.0, 1080.0, hs_core::RES_1X);
        assert_eq!(vp, (640.0, 300.0, 880.0, 390.0));
        let vp = surface_viewport(2400.0, 1080.0, hs_core::RES_2X);
        assert_eq!(vp, (1280.0, 600.0, 560.0, 240.0));
        let vp = surface_viewport(2400.0, 1080.0, hs_core::RES_DYNAMIC);
        assert_eq!(vp, (2304.0, 1080.0, 48.0, 0.0));
        // Small fold cover screen: 2x clamps to fit, aspect kept.
        let vp = surface_viewport(800.0, 600.0, hs_core::RES_2X);
        assert_eq!(vp, (800.0, 375.0, 0.0, 112.5));
    }

    #[test]
    fn desktop_dynamic_window_defaults_to_2x() {
        assert_eq!(desktop_window_size(hs_core::RES_1X), (640.0, 300.0));
        assert_eq!(desktop_window_size(hs_core::RES_2X), (1280.0, 600.0));
        // Fresh Dynamic launches and cycling back to Dynamic both land on 2x.
        assert_eq!(desktop_window_size(hs_core::RES_DYNAMIC), (1280.0, 600.0));
    }
}
