# HunterStory Rust rebuild — handoff for optimization research

**Purpose.** Give this document to another LLM (or engineer) with deep-research
capability and *no access to this repo or session*, so it can find performance
optimizations in the HunterStory Rust rebuild. It describes the current code
structure as-is, where time/allocations are likely being spent, and — critically —
the pixel/behaviour-parity constraints that any optimization must not break.
Every factual claim cites `file:line`. Numbers marked *measured* were obtained
by `grep`/`wc`/manifest inspection on 2026-12-11; numbers marked *estimate* are
reasoned, not profiled. **There is currently no benchmark or profiler harness in
the repo** (see §10), so all hotspot rankings are hypotheses to verify by
measurement, not established facts.

Workspace root: `/Users/jia/MapleFlash/hunterstory`. All paths below are
relative to it.

> **Corrections to the original brief** (verified against code, *measured*):
> atlas is **2048×5027** with **314 rects under 107 sprite names** (8 dead sprites dropped cont915)
> (`assets/pack/manifest.json` keys `w`/`h`/`sprites`), not 2048×4997/~329.
> `hs-app` shells were merged in cont686: `src/main.rs` is a 5-line wrapper
> over `src/lib.rs` (1,129 lines post-cont934). §3.7 below is historical.
> Test count is **105 tests** (cargo test: hs-core 63, hs-render 40, hs-assets 2).

---

## 1. Provenance: where this codebase comes from

- The game is an exact 1:1 rebuild of the Flash AS2 game `hunterstory.swf`
  (1,698,860 bytes, SHA256 prefix `3269743663…ab4ae`; stage 640×300, 30 fps,
  17 main-timeline frames, CWS v6 header) — `docs/FINDING_LEDGER.md:3-6`.
- REA tooling rejects SWF (`unsupported binary format`), so ground truth was
  established with **FFDec 26.6.0** exports plus tag/AVM1 parsing, cross-checked
  against Ruffle sources — `docs/FINDING_LEDGER.md:5-7`.
- Ground-truth artifacts in `analysis/` (*measured* sizes):
  `analysis/hunter.xml` (9.3 MB, 62,704 lines — FFDec's full SWF dump),
  `analysis/ffdec_all/{scripts,images,shapes,texts}` (decompiled AS2 + exported
  art), `analysis/ffdec_sprites/`, `analysis/svg_frames/`,
  `analysis/exports.json`, `analysis/inventory.json`, `analysis/pools.json`.
- `tools/pack.py` (18 KB) shelf-packs FFDec sprite frames into
  `assets/pack/atlas.png` + `manifest.json`, records each rect's SWF
  registration offset (`ox`,`oy`), and produces the frame backgrounds and font
  subsets — header docstring `tools/pack.py:1-11`. Main-timeline frames 1–17
  come from clean SVG renders because "FFDec's PNG frame export composites
  glyphs wrong" (`tools/pack.py:3-5`). Font-subset rationale (device Arial
  advances patched in at pack time) is at `tools/pack.py:273-293`; bold-subset
  handling at `tools/pack.py:358-368`.
- `tools/gen_data.py` parses weapon/badge/mission tables out of FFDec's
  `frame_1/DoAction.as` and emits `crates/hs-core/src/data_generated.rs`
  ("do not edit by hand" header in the generated file; generator at
  `tools/gen_data.py`). `tools/gen_masks.py` regenerates
  `crates/hs-core/src/monster_masks.bin` (398 KB, *measured*) from the atlas:
  bitpacked `alpha>20` rows per monster frame, twips-precision origins
  (`tools/gen_masks.py:1-4`).
- **Fidelity philosophy (the prime directive).** Pixel/behaviour parity with
  the SWF player — including SWF bugs — outranks speed. Examples already
  encoded and *not* to be "fixed" while optimizing: AS2 `atan(y/x)` quadrant
  bug on firing, `ascends` (never-written key → NaN X1 scaling for fresh
  saves), digit-key `dy` drift quirk, unclamped `_xscale` bars. These are
  documented in `docs/FINDING_LEDGER.md` (7,509 lines at cont934, *measured*; numbered
  "continuations" cont1…cont681+ record every parity decision — skim its
  structure at `docs/FINDING_LEDGER.md:9-66`, do not copy it wholesale).
  The practical consequence for optimization: **an optimization is only valid
  if the emitted framebuffer bytes and `Sim` state evolution stay bit-identical**
  (or provably within the player's own rasterization tolerance — see §11).

## 2. Architecture overview

Six workspace crates (`Cargo.toml:2-16`, resolver 2, edition 2021,
`default-members` = core/assets/render/app; web+mobile are opt-in members):

| Crate | Role | Size (*measured*, `wc -l`) |
|---|---|---|
| `hs-core` | game logic: `Sim`, `Save`, data tables, monster masks | `sim.rs` 4,556; `save.rs` 1,198; `data_generated.rs` 4,734 (generated); `monster_masks.rs` 144; `data.rs` 193; `entities.rs` 305; `lib.rs` 127 (post-fmt cont916) |
| `hs-assets` | `AssetPack`: atlas + manifest + frame backgrounds + fonts | `lib.rs` 498 |
| `hs-render` | CPU renderer: `Sim` → 640×300 RGBA framebuffer + clickable zones; text via `ab_glyph` | `lib.rs` 6,345 + `framebuffer.rs` 1,168; examples: dump_frames 101, dump_panels 87, profile_ab 119, profile_bench 214 |
| `hs-app` | winit+wgpu shell (desktop/macOS/Windows/Linux/iOS/Android) | `lib.rs` 1,129; `main.rs` 5-line wrapper (shells merged cont686) |
| `hs-web` | wasm-bindgen + canvas2d shell | `lib.rs` 718 |
| `hs-mobile` | Android/iOS cdylib shim re-exporting `hs-app` | `lib.rs` 3 |

Hand-written Rust ≈ 17,240 lines excl. generated `data_generated.rs` (wc cont928). The whole renderer is one file and the
whole sim is essentially one file; there is no module tree to speak of.

```mermaid
flowchart TB
    SWF["hunterstory.swf<br/>(AS2, 30fps)"] --> FFDec["FFDec exports<br/>analysis/hunter.xml, ffdec_all/"]
    FFDec --> PACK["tools/pack.py<br/>atlas.png 2048×5027 · manifest.json<br/>frame_1..17.png · 4 TTFs"]
    FFDec --> GEN["tools/gen_data.py / gen_masks.py"]
    PACK --> AP[hs-assets<br/>AssetPack::load]
    GEN --> CORE[hs-core<br/>Sim · Save · data_generated · monster_masks.bin]
    AP --> RENDER[hs-render<br/>Renderer::render → Framebuffer 640×300 RGBA<br/>+ Vec&lt;Zone&gt;]
    CORE --> RENDER
    RENDER --> APP[hs-app<br/>winit + wgpu write_texture]
    RENDER --> WEB[hs-web<br/>wasm canvas putImageData]
    APP -->|hs-mobile re-export| MOB["hs-mobile<br/>Android .so / iOS static"]
    CORE -.->|Save JSON| STORE["save: file (app) · localStorage (web)"]
```

Per-frame data flow (all shells, verified in §5): shell input events →
`Sim::tick()` at fixed 30 Hz → `Renderer::render(sim, pack, panel, page, fb)`
returns `Vec<Zone>` → CPU `Framebuffer.pixels` (768,000 bytes, *measured*:
640·300·4) → `wgpu::Queue::write_texture` (native/mobile) or canvas
`ImageData`/`putImageData` (web).

## 3. Crate-by-crate breakdown

### 3.1 `hs-core` — simulation and save (no rendering, no I/O except save (de)serialization)

Entry points re-exported at `crates/hs-core/src/lib.rs:10-13`:
`Sim, Save, Phase, Monster, Arrow, DmgNum, PickIcon, Results, recompute_stats,
howmany_bows, as_round`, constants `GRAVITY=0.45, GROUND_Y=256, HUNTER_X/Y,
STAGE_W/H` (`crates/hs-core/src/sim.rs:7-12`).

- **`Sim`** (`crates/hs-core/src/sim.rs:87-171`): owns `save: Save`, `phase:
  Phase::{Menu,Combat,Results}` (`sim.rs:81-85`), entity vectors
  `monsters/arrows/dmgnums` (`sim.rs:140-142`), damage-stack `HashMap<i64,f64>`
  ×2 (`sim.rs:143-144`), `badge_seen_snap: HashMap<String,bool>` (`sim.rs:160`),
  `pick_icons: Vec<PickIcon>` (`sim.rs:169`), `results: Option<Results>`
  (`sim.rs:170`). Doc header: "30 Hz combat simulation - 1:1 port of
  DefineSprite_1444 handlers" (`sim.rs:1`).
- **Entities**: `Monster` (`sim.rs:24-49`, note `link: String` at `sim.rs:36`),
  `Arrow` (`sim.rs:52-67`), `DmgNum` (`sim.rs:69-78`), `PickIcon`
  (`sim.rs:22`). All `#[derive(Clone,Debug)]` value structs in flat `Vec`s.
- **`tick()`** (`sim.rs:678-691`): increments `frame`, animates pick icons,
  dispatches `Phase::Combat ⇒ tick_combat()`, no-op otherwise.
  `tick_combat()` (`sim.rs:693-809`) is the hot sim function (§8).
- **`Save`** (`crates/hs-core/src/save.rs:19-110`): ~90 `f64` fields mirroring
  AS2 SharedObject names, plus `badges/badge_seen/missiongrade/missionscore:
  HashMap<String,…>` (`save.rs:105-109`), `keyconfigskno: [String;6]`
  (`save.rs:81`), `missionid: String` (`save.rs:104`), and the deliberately
  never-written `ascends: Option<f64>` (`save.rs:97-99`). Serde-derived;
  defaults in `impl Default` (`save.rs:113-141`).
- **Save migration** (`save.rs:143-255`): frame-1 boot chain `lastver 75 → 122`
  in verbatim SWF order, ending at `lastver = 122.0` (`save.rs:229-243`),
  called from `Sim::new` (`sim.rs:230-233`). Idempotence is test-gated
  (`save.rs:600-640`).
- **AS2 formatting helpers used by render**: `apply_commas`
  (`crates/hs-core/src/lib.rs:16-33`, allocates `format!` + `String`),
  `Save::fmt_as2` (`save.rs:530-536`), `r0` (`save.rs:408`).
- **Data tables** (`data.rs:3-41`): `WeaponInfo/BadgeInfo/SpawnSlot/MissionInfo`
  are `Clone+Copy` with `&'static str` fields; generated contents in
  `data_generated.rs` (51 weapons, 91 missions incl. `X1`, ~90 badges —
  counts from generator loops `tools/gen_data.py`).
- **Monster hit masks** (`monster_masks.rs:1-80`): embedded
  `monster_masks.bin` parsed once into `OnceLock<Vec<Entry>>` (`monster_masks.rs:8-44`);
  `mask_hit(link, frame, lx, ly)` (`monster_masks.rs:55-72`) does a **linear
  scan over all links by name** then a bit test. `monster_dims`
  (`sim.rs:1674-1676`) is likewise a linear `find` over `MONSTER_DIMS`.
- Tests: 51 in `sim.rs`, 5 in `save.rs`, 3 in `lib.rs`, 1 in
  `monster_masks.rs` (grep *measured*).

### 3.2 `hs-assets` — the shared asset pack

- `AssetPack` (`crates/hs-assets/src/lib.rs:24-34`): decoded `atlas: Vec<u8>`
  (2048·5027·4 = 41,181,184 bytes ≈ 39.3 MiB decoded, *measured* arithmetic),
  `rects: HashMap<String, Vec<Rect>>` (115 names / 330 rects, *measured*),
  `frames: Vec<Vec<u8>>` — 17 backgrounds × 768,000 B = 13,056,000 B retained
  for the process lifetime, and four font byte-vectors
  (`font`, `font_bold`, `font_bold_sub`, `font_full`).
- `Rect {x,y,w,h,frame,ox,oy}` (`lib.rs:11-21`): atlas rect + SWF registration
  offset. Lookup `rect(name, frame_idx)` (`lib.rs:151-158`) is a
  `HashMap<String,…>` get + clamp-index — called per sprite per frame (§9 H12).
- `decode_png` (`lib.rs:58-107`): `png` crate decode, `EXPAND|STRIP_16`,
  normalizes any color type to RGBA8 (extra alloc+copy loop for non-RGBA).
- `build()` (`lib.rs:109-140`): decodes atlas, parses manifest JSON, decodes
  17 frame PNGs, `to_vec()`-clones all four fonts (15 KB + 734 KB + 11 KB +
  756 KB on disk, *measured* `ls`).
- Load paths: `load()` (`lib.rs:165-173`) tries filesystem on native
  (`load_from_disk`, `lib.rs:176-191`; search order `HS_ASSET_DIR`, cwd
  `assets/pack`, compile-time manifest dir, exe-relative, macOS `.app`
  Resources — `lib.rs:225-255`), falls back to `include_bytes!` embedded pack
  (`lib.rs:193-221`, atlas+17 frames+4 fonts compiled in). Wasm uses embedded
  only. **Load is startup-only** in all shells (§5).
- 1 test (`lib.rs:257-273`).

### 3.3 `hs-render` — CPU renderer (the optimization target)

One file, `crates/hs-render/src/lib.rs`. Header: "`Sim` -> 640x300 RGBA
framebuffer + clickable zones. Every shell blits this framebuffer; all layout,
text and game-specific drawing lives here, once" (`lib.rs:1-4`).

Public surface:
- `UiAction` enum (`lib.rs:15-50`) — note `StartMission(String)` carries an
  owned `String` (`lib.rs:17`); `hit_test` returns `z.action.clone()`
  (`lib.rs:104-111`).
- `Panel` enum, 14 variants (`lib.rs:53-68`): Intro, Menu, Missions, Shop,
  Skills, Badges, Options, Curiosity, AscendNag, AscendAlloc, TotalStats,
  SecretBadges, DeleteConfirm, Credits.
- `Zone {x,y,w,h,action,label: String}` (`lib.rs:89-96`); `hit()` (`lib.rs:99-101`).
- `Framebuffer {w,h,pixels: Vec<u8>}` (`lib.rs:114-118`), `new()` zeroes
  768,000 B (`lib.rs:121-123`). All drawing primitives are methods on it (§6).
- `Renderer` (`lib.rs:480-505`): four `ab_glyph::FontVec`s, four per-font
  scale factors `fscale*`, mouse state, and `Cell`-based hover/drift latches
  for Options keycaps / Curiosity cost text (`lib.rs:495-504`).
  `Renderer::new(&pack)` (`lib.rs:513-527`) clones each font out of the pack
  (`pack.font.clone()` etc., `lib.rs:514-520` — startup only, ~1.5 MB copies).
- `render(&self, sim, pack, panel, page, fb) -> Vec<Zone>` (`lib.rs:678-699`):
  panel-change latches, then dispatch by `sim.phase` to `render_combat`
  (`lib.rs:1501-1661`), `render_results` (`lib.rs:1445-1471`), or `render_menu`
  (`lib.rs:701-728`, which blits a baked frame bg then calls a per-panel
  `render_*`: hub/stats/skills/shop/curiosity/options/badges/secret/total/
  ascend-nag/ascend-alloc — `lib.rs:730-1410`).
- 32 `#[test]`s, mostly pixel-parity regression gates with `contNNN`
  references (e.g. baseline gate `lib.rs:2072`, metrics gate `lib.rs:1977-1978`).

### 3.4 `hs-app` — winit + wgpu native shell

`crates/hs-app/src/lib.rs` (and twin `main.rs`, §3.7). Header contract:
"loads assets+save, maps input, fixed-steps Sim at 30 Hz, blits the
framebuffer" (`lib.rs:1-3`); `STEP = 1.0/30.0` (`lib.rs:18`).

- `App` struct (`lib.rs:66-94`): sim, renderer, pack, framebuffer, panel/page,
  `zones: Vec<Zone>`, wgpu surface/device/queue/config/texture/pipeline/
  bind-group/uniform/sampler, pointer state, `dirty_save` latch.
- `to_game(px,py)` (`lib.rs:97-103`): letterboxed inverse mapping, unclamped
  (Flash `_xmouse` semantics). Pure math per event — cheap.
- `apply(UiAction)` (`lib.rs:105-149+`): one giant match mutating sim/panel.
- `draw()` (`lib.rs:354-405`): full-frame `queue.write_texture(&fb.pixels, …)`
  640×300 (`lib.rs:378-383`), one fullscreen-triangle pass with a letterbox
  fragment shader (`SHADER`, `lib.rs:408-427`), `present()`.
- `ApplicationHandler` impl (`lib.rs:429-569`): `resumed` creates window +
  `ensure_surface`; `RedrawRequested` is the frame loop (§5.1);
  `CursorMoved/MouseInput/Touch/KeyboardInput` map input.
- Entries: desktop `run()` (`lib.rs:607-612`), Android
  `pub extern "C" fn android_main` (`lib.rs:615-625`, cfg android),
  `main_entry()` (`lib.rs:627`) for iOS bootstrap.
- Save: `save_path()` (`lib.rs:20-46`, `HS_SAVE_DIR` override; macOS
  `~/Library/Application Support/HunterStory/`), `load_save()` JSON
  (`lib.rs:48-53`), `store_save()` = `serde_json::to_string` + write tmp +
  atomic rename (`lib.rs:54-64`).
- `pollster::block_on` used only at surface init (`lib.rs:228-243`).

### 3.5 `hs-web` — wasm + canvas2d shell

`crates/hs-web/src/lib.rs`. `State` mirrors `App` minus wgpu
(`lib.rs:18-35` approx). `start()` (`lib.rs:188-412`, `#[wasm_bindgen(start)]`)
loads pack, builds `Sim::new(load_save())` (localStorage, `lib.rs:36-51`),
installs pointer/keyboard/visibility/pagehide closures (all `forget()`-ed,
`lib.rs:232,246,…`), and runs the rAF loop (§5.2). `blit()` (`lib.rs:166-169`)
wraps the *entire* `fb.pixels` in a new `ImageData` and `putImageData`s it.
`STEP` accumulator identical to native (`lib.rs:374-375`).

### 3.6 `hs-mobile` — 3-line shim

`crates/hs-mobile/src/lib.rs:1-3`: `pub use hs_app::*;` — Android NativeActivity
finds `android_main` in the cdylib by name; iOS statically links `hs-app`.
`crate-type = ["cdylib","rlib"]` (`crates/hs-mobile/Cargo.toml:7`).

### 3.7 The `main.rs`/`lib.rs` duplication (corrects the brief's crate map)

`crates/hs-app/Cargo.toml:7` declares `[lib] crate-type=["rlib"]` and relies on
auto-discovery: `src/main.rs` becomes the desktop binary `hs-app` (its entry is
`fn main()`, `main.rs:597`), while `src/lib.rs` (entry `pub fn run()`,
`lib.rs:607`) serves `hs-mobile`/iOS. The two files are 615 vs 627 lines and
differ only in formatting fixes and the entry wrapper (*measured* via `diff`).
**Any shell optimization must be applied twice unless the duplication is first
removed** — flag this to the reader as the cheapest structural fix.

## 5. Frame lifecycle per shell

### 5.1 Native (`hs-app`, incl. Android/iOS via same code)

- Startup: `default_app()` (`lib.rs:571-603`) → `AssetPack::load()` →
  `Renderer::new(&pack)` → `Sim::new(load_save())` → `Framebuffer::new()`.
- `resumed` (`lib.rs:436-444`): create window (960×450 logical), `ensure_surface`
  (wgpu adapter/device/pipeline/texture — `lib.rs:218-352`), `request_redraw`.
- **Redraw loop is continuous, not on-demand**: every `RedrawRequested`
  (`lib.rs:470-499`) does: `dt` clamp 0.25 s → accumulator while-catch-up
  `sim.tick()` at most **5 steps**, excess debt dropped (`lib.rs:476-482`) →
  save flush if `phase==Results || dirty_save` (`lib.rs:483-486`, see H5) →
  `zones = renderer.render(...)` into the persistent `fb` (`lib.rs:487`) →
  two `hit_test` hover passes (`lib.rs:488,490`) → `draw()` full texture upload
  (`lib.rs:497`) → `request_redraw()` again (`lib.rs:498`). So render+upload
  run at **display rate** (60/90/120 Hz), while `Sim` advances at 30 Hz:
  on a 120 Hz display up to 3 of 4 renders re-render an identical sim state
  (only mouse/hover latches can differ). *Estimate* — no vsync-mode code is
  present; pacing is whatever winit/wgpu surface present mode defaults to
  (no `PresentMode` selection visible in `ensure_surface`).
- Input events (cursor/touch/keys) only mutate state + `renderer.mouse`/
  `sim.cursor_*` (`lib.rs:504-565`); they do not render directly.
- `suspended` (`lib.rs:430-434`): `store_save` flush. Exit path in `run()`:
  `store_save(&app.sim)` (`lib.rs:611`).

### 5.2 Web (`hs-web`)

- rAF closure (`lib.rs:366-400`): same accumulator (max 5 ticks, debt dropped,
  `lib.rs:374-375`), then **unconditional** `renderer.render(...)`
  (`lib.rs:377`), two hover `hit_test`s (`lib.rs:379,382`), `blit()` full
  `ImageData` (`lib.rs:390`), save if dirty-or-Results (`lib.rs:391`).
  rAF self-reschedules (`lib.rs:396-399`); a synchronous first paint runs at
  startup (`lib.rs:402-409`). Browser-throttled when tab hidden (then
  `visibilitychange` → `blur_release` + save, `lib.rs:339-350`).
- No dirty-rect, no skip-if-unchanged anywhere in either shell.

### 5.3 Per-frame upload sizes (*measured* arithmetic)

- CPU framebuffer: 640·300·4 = **768,000 B**.
- wgpu: `queue.write_texture` copies all 768,000 B every presented frame
  (`lib.rs:378-383`); at 60 Hz ≈ 46 MB/s, 120 Hz ≈ 92 MB/s (*estimate* from
  size×rate). No subrect/dirty logic exists.
- Web: `ImageData::new_with_u8_clamped_array_and_sh(Clamped(&fb.pixels[..]))`
  (`lib.rs:167`) + `putImageData` (`lib.rs:168`) — at least one full copy into
  JS-owned memory per frame, plausibly two (wasm-bindgen clamp semantics are
  platform-defined; treat "extra copy" as *inference* to verify).

## 6. Rendering internals (`hs-render`) — what runs per frame and its exact math

### 6.1 Framebuffer primitives (`impl Framebuffer`, `lib.rs:120-478`)

- `idx(x,y)` (`lib.rs:127-132`): bounds check + `(y*w+x)*4` multiply, called
  **per pixel** by `fill_rect` (`lib.rs:146-154`), `blend` (`lib.rs:133-145`),
  `fill_button_face` (`lib.rs:157-170`), `fill_rrect` (`lib.rs:179-200`).
- `blend(x,y,r,g,b,a)` (`lib.rs:133-145`): clamps `a`, early-outs at 0, then
  per channel `(src*a + dst*(1-a)).round() as u8` in f32, forces alpha 255.
  This exact rounding is parity-relevant (§11).
- `fill_rect` (`lib.rs:146-154`): nested loops, `idx()` + 4-byte copy per pixel
  — no row-slice fast path even for interior rects.
- `fill_button_face` (`lib.rs:157-170`): allocates `saved: Vec<[u8;4]>` with
  capacity w·h (`lib.rs:158`), copies out, `fill_rect`, copies back pixels
  whose pre-fill sum < 420. Used for hover button faces (`lib.rs:804`).
- `border_rect` (`lib.rs:171-176`): four `fill_rect` calls.
- `fill_rrect` (`lib.rs:179-200`): analytic SDF coverage per pixel —
  `sqrt` per pixel (`lib.rs:188`), coverage `(0.5-d).clamp(0,1)`, skip ≤0.003,
  then inline f32 blend duplicating `blend`'s math (`lib.rs:194-197`).
- `pill` (`lib.rs:203-206`): two `fill_rrect` passes (black stroke outset +
  fill inset) — double coverage of the same pixels.
- `blit_frame_bg(frame_no)` (`lib.rs:464-477`): `copy_from_slice` of 768,000 B
  from the baked frame, then a per-4th-byte loop forcing alpha=255
  (`lib.rs:470-472`). Called once per `render` on every panel
  (`lib.rs:714-725`) and combat (`lib.rs:1502`) and results (`lib.rs:1446`).

### 6.2 Sprite blits — two paths, exactness-critical

- `blit_at` → `blit_at_aniso` (`lib.rs:279-328`). Computes the **exact
  fractional dest rect** (Flash places at fractional coords; cont575,
  `lib.rs:285-287`). Fast path `exact11` (`lib.rs:295-296`): scale 1.0,
  no flip, integer origin → dest pixel maps 1:1 to texel; still goes through
  per-pixel `blend` when `a>0.003` (`lib.rs:299-307`), i.e. no direct-row-copy
  even for fully opaque alpha=1 sprites.
  Slow path (`lib.rs:309-326`): per dest pixel computes source-space footprint
  rect, calls `sample_poly`, scales alpha by covered fraction, `blend`s.
- `blit_cxform[_scaled]` (`lib.rs:338-388`): SWF CXFORMWITHALPHA
  `out = clamp(src*mult/256 + add)` per channel (`lib.rs:353`), same
  exact11/sample_poly split (`lib.rs:354-387`). `blit_tinted` (`lib.rs:334-336`)
  is a wrapper.
- `blit_rotated[_cx]` (`lib.rs:390-433`): bounding box from farthest
  slack-expanded corner about the registration point (`lib.rs:400-401`);
  per dest pixel in the box inverse-rotates the center, builds the rotated
  1×1 footprint corners, `sample_poly`, optional CXFORM. **Every arrow every
  frame** goes through this (`lib.rs:1564`), plus up to two extra ghost blits
  for type-14 arrows (`lib.rs:1574-1575`).
- `blit_affine` (`lib.rs:437-463`): general place matrix, same pattern,
  used for the skewed keycap sprite (`lib.rs:1152,1159`).
- **`sample_poly`** (`lib.rs:215-276`) — the analytic coverage integrator:
  Sutherland–Hodgman clips the footprint parallelogram against each candidate
  texel rect (`clip_half` `lib.rs:226-242`, `clip_rect` `lib.rs:245-250`),
  area-weighted premultiplied accumulation, returns straight RGBA averages
  with `alpha = covered_area/total_area` (`lib.rs:275`). Replaced an AABB
  approximation whose per-pixel alpha error reached 0.15 at 30–45° (cont574,
  `lib.rs:207-214`). **Both `clip_half` and therefore `clip_rect` allocate a
  fresh `Vec` per call** (`Vec::with_capacity`, `lib.rs:229`): 4 clips per
  candidate texel, per dest pixel, per non-exact blit.

### 6.3 Text pipeline — the other hot path

All text goes through `draw_text_font` (`lib.rs:569-619`). Per call it picks
font-fallback strategy by pointer equality (`lib.rs:573-578`):
regular-text glyphs missing from the 1191 subset fall back to full system
Arial (`lib.rs:591-594`); bold fields take **outlines from the 1205 subset
but advances from device Arial Bold** (`lib.rs:574-576,602-606`).
Per character it: resolves up to three `glyph_id` lookups
(`lib.rs:584,588,604`), creates **two** `as_scaled(px_for(..))` views
(`lib.rs:595,607`), applies same-font kerning (`lib.rs:599-601`), rasterizes
via `oscaled.outline_glyph(glyph)` (`lib.rs:610-611`) at the glyph's
fractional caret position, and `fb.blend`s every covered pixel
(`lib.rs:613-615`). **A glyph cache now exists** (cont686, `glyph_cache:155`) — `outline_glyph`
re-rasterizes the same (font,size,char,subpixel-offset) glyph on every frame.
Newlines reset caret and advance `size*1.25` (`lib.rs:583`).

- `px_for` scaling (`lib.rs:529-532` + rationale `lib.rs:485-488`):
  `ab_glyph` scales by `height_unscaled`, not `units_per_em`; requested size
  is multiplied by `height_unscaled/units_per_em` per font (subset 962/1024,
  system 2288/2048) precomputed once in `Renderer::new` (`lib.rs:521-525`).
  Skipping this makes every advance/outline 6–11% wrong (cont641 #2).
- `text_width` (`lib.rs:533-557`) / `text_width_bold` (`lib.rs:620-632`):
  full per-char advance+ kern summation with the same fallback logic, done
  **separately from drawing**.
- `draw_field` / `draw_field_b` (`lib.rs:654-667` / `lib.rs:634-651`): the AS2
  edit-field entry points. Both `s.split('\n').collect()` into a fresh
  `Vec<&str>` per call (`lib.rs:635,655`), optionally erase the box
  (`fill_rect`, `lib.rs:637,657`), then **measure each line with
  `text_width`/`text_width_bold` and re-advance it inside `draw_text_font`**
  (`lib.rs:662-664,644-648`) — double layout work per field. Baseline model:
  Flash edit-field baseline = `placeY + fontHeight`; code shifts by
  `(size − ascent)` (`lib.rs:638-641,658-659`, cont680) because
  `draw_text_font` baselines at `y+ascent` (`lib.rs:580`).
  Line pitch is float-cumulative `size*1.25` (`lib.rs:636,656`).
- `draw_text_wrapped` (`lib.rs:1412-1427`): grows a candidate `String` word by
  word with `format!` per word (`lib.rs:1418`) and re-measures the *whole
  candidate* with `text_width` each step (`lib.rs:1419`) — O(n²) in line
  length. Only used by AscendNag buttons (`lib.rs:1258-1259`).
- `draw_nag_records` (`lib.rs:1430-1443`): `Vec<char>` flatten + per-segment
  `String` collect (`lib.rs:1433,1436`); nag pages 2–3 only.
- `draw_damage_hi` (`lib.rs:1677-1698`): digit-sprite blits (not font text) for
  high-gfx damage numbers; called per dmgnum with a fresh
  `format!("{}", as_i(d.value))` (`lib.rs:1595`).

### 6.4 What a frame actually redraws (menu vs combat)

`render()` (`lib.rs:678-699`) always starts from a full baked background
(`blit_frame_bg`, §6.1) and then redraws *everything* dynamic: every visible
field string, pill, bar and zone — there is no "unchanged panel" shortcut and
no retained-mode caching. Panel examples (*measured* by reading the fns):
- Hub/missions (`render_hub`, `lib.rs:730-812`): 5 mission rows × (grade
  aniso-blit + battle-disc blit + score field + name field + zone), page
  field, stats panel erases (`fill_rect 189×258` at `lib.rs:823`, `fill_rrect`
  stroke + inner fill `lib.rs:828-829`, up to ~12 pill fields `lib.rs:834,839`,
  12 `format!` stat strings `lib.rs:849-860`) or skills grid.
- Shop (`lib.rs:979-1031`): ≥4 header fields + 5 bow rows × fields/zones.
- Badges (`lib.rs:1367-1410`): earned-count loop `1..=86` with
  `k.to_string()` per iteration (`lib.rs:1371`), 6-per-page cells each with
  fills/text, plus `(1..=86).rev().find(...)` with `to_string()` per probe
  (`lib.rs:1389`).
- Combat (`render_combat`, `lib.rs:1501-1661`): bg copy, two strip-copy
  patches over the baked hunter/markers — 109×102 px + 3×(22×23) px looped
  per pixel with index math (`lib.rs:1511-1534`, 12,636 px *measured*
  arithmetic), all monsters (blit or cxform, `lib.rs:1536-1559`), all arrows
  (rotated, ×3 for st14 ghosts, `lib.rs:1560-1580`), hunter, ~8 fields
  (hitTesting/points/power/kills/MP/exp… `lib.rs:1586-1648`), markers, bars,
  boss bar, the static 92-char cheer field every frame (`lib.rs:1631-1633`),
  combo text. Damage numbers: hi-gfx sprite digits per dmgnum
  (`lib.rs:1594-1596`) or lo-gfx bold fields with per-number `format!`
  (`lib.rs:1634-1642`).

## 7. Asset pipeline (offline → runtime)

Offline (not runtime cost, but explains the data shapes):
`tools/pack.py` shelf-packs FFDec sprite PNG frames (`analysis/ffdec_sprites`,
keyed by `analysis/exports.json` linkids) into one atlas; rects record
`ox/oy` registration offsets derived from `analysis/hunter.xml` shape bounds
(`tools/pack.py:1-11,28-90`). Output in `assets/pack/` (*measured* `ls`):
`atlas.png` 1.7 MB encoded, `manifest.json` 39 KB, `frame_1..17.png`
(1.3–83 KB each), `arial.ttf` 15 KB (1191 subset, advances patched to system
Arial at pack time, `tools/pack.py:273-293`), `arial_bold.ttf` 734 KB (device),
`arial_full.ttf` 756 KB (device, fallback), `arial_bold_sub.ttf` 11 KB (1205
embedded outlines, `tools/pack.py:358-368`).

Runtime load (once per shell start): PNG-decode atlas (41 MB RGBA) + 17 frames
(13 MB) + manifest JSON parse + HashMap build (`hs-assets/lib.rs:109-140`);
then `Renderer::new` clones the four fonts again (`hs-render/lib.rs:514-520`).
On native this is disk-first with embedded fallback (§3.2); the embedded copy
also bloats the binary/.so by the encoded sizes above. Startup cost is real
but one-off; the *retained* cost is ~52 MB of decoded pixels+fonts for the
process lifetime (*measured* arithmetic), which matters on mobile.

## 8. Sim/save internals relevant to perf

- `tick_combat` order is parity-sensitive (recoil→hurt→mnow check→kb move→
  hits→splash→walk per monster; arrows integrate last; spawn; dmg expiry —
  `sim.rs:712-809`). Any reordering is a behaviour change, not just a refactor.
- Per-monster hit resolution (`resolve_hits_one`, `sim.rs:865-965`) allocates
  `hits: Vec<u32>` and `spent_arrows: Vec<u32>` **per monster per tick**
  (`sim.rs:868,878`); `Vec::new()` itself doesn't heap-allocate until first
  push, but every hit pushes. Hit detection loops arrows×monsters calling
  `arrow_shape_hit` (`sim.rs:872-874`) which: calls `monster_dims(&m.link)`
  (linear scan, `sim.rs:208`), recomputes `sin_cos` (`sim.rs:210-211`), does a
  bbox reject (`sim.rs:212-219`), then tests each of the 66 `ARROW_PX` points
  (`sim.rs:192-203,221-225`) via `mask_hit` (linear link scan per call,
  `monster_masks.rs:55-60`). `missed: Vec<u32>` (`sim.rs:766-773`),
  `expired: Vec<f64>` (`sim.rs:792-802`), `to_kill` in splash
  (`sim.rs:975-1000`) follow the same pattern; removals use
  `retain(|a| !missed.contains(&a.id))` — O(A·S) (`sim.rs:773,963`).
  Per-hit `arrows.iter().position(...)` linear search (`sim.rs:882`).
- `push_dmg` (`sim.rs:841-859`): two `HashMap<i64,f64>` gets + insert per hit
  (`sim.rs:850-856`) — cheap keys, fine.
- Spawning clones `link: String` per monster (`sim.rs:381,823`) — spawn-rate
  only, not per-frame.
- `set_badge` (`save.rs:260-265`) does `badges.insert(k.to_string(), true)` —
  called from many tick paths (e.g. `sim.rs:910,931,946` region) but only on
  trigger events, not per frame. `badge(&k)` (`save.rs:257-259`) is a
  `&str` get — callers that pass `&k.to_string()` allocate needlessly (§9 H7).
- **No `Save` clone exists in any per-frame path** (grep-verified): clones are
  panel-open (`badge_seen_snapshot` clones `badge_seen`, `sim.rs:507-510`,
  called from shell `apply` on panel switch) and test/example code.
- Save *write* cost is shell-side (§9 H5): `serde_json::to_string(&sim.save)`
  (`hs-app/lib.rs:55`) serializes ~90 fields + 3 maps, then tmp-write + rename.

## 9. KNOWN / SUSPECTED HOTSPOTS (hypotheses for the reader to verify)

> **Status update (2026-12-12, cont844):** every hypothesis in this section
> has since been measured and mostly resolved — see
> `docs/HANDOFF_DEEP_RESEARCH.md` §8 annotations and ledger cont686-843.
> H1 resolved (cont686 render gating + dirty-band uploads); H2 resolved
> (exact-phase glyph cache, cont686 + ASCII gid tables cont789);
> H3 resolved (stack polygons cont686, template sampler cont791,
> alpha0 skip cont796); H4 resolved (single-pass layout cont686,
> incremental wrapped fold cont789); H5 resolved (edge-triggered save
> cont686); H6 mostly resolved (stats scratch cont789, dmgnum/glyph
> scratch cont808; remaining sites measured <2us/render, cont809).
> Treat the ranked list below as historical. Line numbers are stale.

Ranked by suspected impact. Frequency abbreviations: F=per presented frame,
G=per glyph, P=per pixel, T=per 30 Hz tick. Counts marked *measured* are grep
counts in `crates/hs-render/src/lib.rs` unless stated.

**H1 — Full redraw + full upload every presented frame, at display rate.**
Evidence: native re-renders and `request_redraw`s unconditionally
(`crates/hs-app/src/lib.rs:487,498`); web renders+`putImageData` in every rAF
(`crates/hs-web/src/lib.rs:377,390`). Sim only advances 30 Hz
(`hs-app/lib.rs:476-480` accumulator), so at 120 Hz most renders repaint an
unchanged state. Cost: everything below × display rate + 768 KB upload/frame
(46–92 MB/s *estimate*). Directions: render only when a tick advanced or
hover/mouse state changed (careful: hover latches in `Renderer` are
frame-driven, `lib.rs:681-691`); or cap redraw to 30 Hz matching sim;
dirty-rect tracking in `Framebuffer` (exact, see §11). *First measure: how
many presents/sec and ms/render on target hardware.*

**H2 — Glyph re-rasterization every frame; no cache.** Evidence:
`outline_glyph` per char per field per frame (`lib.rs:610-615`), triple
`glyph_id`+double `as_scaled` per char (`lib.rs:584-607`). Frequency: G×
(estimated hundreds of glyphs/frame on hub/shop/badges; combat ~50 + per
dmgnum). Directions: glyph bitmap cache keyed by (font-id, glyph, size-bits,
subpixel phase) — subpixel phase matters because caret x/y are fractional
(`lib.rs:608-610`), so quantize/round phases only if pixel-identical (test!);
or whole-field raster cache keyed by (string,size,color,align-width) invalidated
on string change. `ab_glyph`'s own `OutlinedGlyph::draw` cost is per covered
pixel with an f32 `blend` per pixel (`lib.rs:613-615`).

**H3 — `sample_poly` heap allocations: 4 `Vec`s per candidate texel per dest
pixel.** Evidence: `clip_half` allocates (`lib.rs:229`), `clip_rect` chains 4
clips (`lib.rs:245-250`), loop over texels (`lib.rs:256-272`); called from
aniso (`lib.rs:322`), cxform-scaled (`lib.rs:380`), rotated (`lib.rs:426`),
affine (`lib.rs:459`) slow paths. Frequency: P×texels×blits — every arrow is
a rotated blit over a ~(43×33) box (`lib.rs:400-401` rad_box), st14 arrows ×3
(`lib.rs:1564,1574-1575`); fractional-scale sprites (grade medals
`lib.rs:745`) also land here. Directions: fixed-capacity stack polygon
(`[(f32,f32);8]`, Sutherland–Hodgman never exceeds 8 verts for rect clip),
early-out when footprint is texel-aligned, special-case axis-aligned rect
footprints with analytic overlap (the common aniso case). This is likely the
single biggest combat-frame cost — *hypothesis, measure first*.

**H4 — Double text layout: measure-then-draw repeats all advance/kern work.**
Evidence: `draw_field` measures (`lib.rs:662`) then `draw_text_font`
re-advances (`lib.rs:617`); bold twin (`lib.rs:644,648`); `text_width` itself
does fallback `glyph_id` lookups per char (`lib.rs:541-553`); `draw_text_wrapped`
re-measures growing candidates O(n²) (`lib.rs:1418-1420`). Frequency: F×fields
(measured 132 `draw_field*`/`draw_text*` call sites). Directions: single-pass
layout returning (width, per-glyph positions) reused by the rasterizer;
incremental width in wrapped (add word width, don't re-measure line).

**H5 — Save serialization + file write every frame while in Results.**
Evidence: native `if phase==Results || dirty_save { store_save }` inside the
redraw handler (`crates/hs-app/src/lib.rs:483-486`); web same
(`crates/hs-web/src/lib.rs:391`). `store_save` = full JSON serialize + tmp
write + rename (`hs-app/lib.rs:54-64`). Frequency: F at display rate for the
entire Results screen (*estimate*: potentially 60–120 full writes/sec until
user clicks OK). Directions: write once on entering Results (transition
hook) — verify SWF Flush semantics in ledger first; this may be an accidental
hot loop rather than a fidelity requirement.

**H6 — Per-field `String` formatting every frame.** Evidence *measured*:
63 `format!`, 23 `apply_commas` calls in `hs-render/src/lib.rs`; e.g. stats
panel builds a 12-element tuple array of fresh `format!` strings per frame
(`lib.rs:849-860`), hub score strings (`lib.rs:755-757`), combat fields
(`lib.rs:1586-1648`). `apply_commas` itself does `format!`+`String::new`
(`crates/hs-core/src/lib.rs:23-25`). Directions: cache field strings in
`Renderer` keyed by (panel,field) invalidated when the underlying value
changes; or write numbers into a reusable buffer passed to `draw_field`
(it takes `&str`, `lib.rs:654`). Beware AS2 number formatting must stay
byte-identical (§11).

**H7 — `HashMap<String,…>` lookups keyed by freshly allocated `to_string()`.**
Evidence: hub rows do `mid.to_string()` ×4 per row per frame — mission find
(`lib.rs:738`), grade get (`lib.rs:745`), score get (`lib.rs:752`), contains
(`lib.rs:753`), plus `StartMission(mid.to_string())` zone (`lib.rs:749`);
badges loop `1..=86` with `&k.to_string()` (`lib.rs:1371`) and a reverse find
(`lib.rs:1389`); `badge()` takes `&str` so no allocation is needed
(`crates/hs-core/src/save.rs:257`). The mission find is also a linear scan
over 91 `MISSIONS` comparing `m.key == mid.to_string()`. Directions: index
missions by numeric id (array), look up grade/score via the mission's
`&'static str` key (zero alloc), cache badge earned-count/highest (recompute
only when badges change). Sim-side: `badge_high` (`sim.rs:530-533`) and
grade loops (`sim.rs:1111,1258`) have the same pattern but are event-rate,
not per-frame — lower priority.

**H8 — `fill_rect`/`idx()` per-pixel bounds+multiply; erase-heavy panels.**
Evidence: `idx` per pixel (`lib.rs:127-132,146-154`); field erases call
`fill_rect` per field (`lib.rs:637,657`); stats erases 189×258 px
(`lib.rs:823`), nag erases 640×284 (`lib.rs:1246,1263`), scoredisp faces
(`lib.rs:796`), button-face save-Vec (`lib.rs:158`). Frequency: P (tens of
thousands of px/frame on menu panels, *estimate*). Directions: clamp rect to
framebuffer once, then per-row `slice.fill`/`copy_from_slice`; replace
`fill_button_face`'s saved-Vec with row-wise two-pass without allocation.

**H9 — `blend()` f32 math per pixel, even at alpha=1.** Evidence:
`lib.rs:133-145` (clamp + 3 round-mult-adds + `idx()`), called from exact11
path (`lib.rs:306`), cxform (`lib.rs:366`), text (`lib.rs:614`), and inlined
in `fill_rrect` with a `sqrt` per pixel (`lib.rs:188,194-197`); `pill` runs
`fill_rrect` twice over the same area (`lib.rs:203-206`). Directions:
alpha==1.0 fast path = direct 4-byte copy (exact11 path especially);
precompute per-alpha u8 multiply tables *only if* provably identical to the
f32 `.round()` formula for all 256×256 (src,dst,alpha) combos — tabular
verification is feasible and recommended; integer blend candidate must be
proven equivalent before use (§11). `fill_rrect`: skip sqrt via squared-distance
branches where coverage saturates.

**H10 — Full-frame bg copy + alpha-fix loop every frame.**
Evidence: `blit_frame_bg` copies 768,000 B then strides `step_by(4)` forcing
alpha=255 (`lib.rs:464-472`); invoked every render (`lib.rs:714-725,1446,1502`).
Directions: force alpha once at pack load (frames are decoded once,
`hs-assets/lib.rs:121-128`) and drop the loop; if dirty-rect lands (H1), bg
copy only touches dirty rows.

**H11 — Sim hit-detection quadratic-ish loops + repeated linear scans.**
Evidence: per-tick monster×arrow pairs call `arrow_shape_hit` (`sim.rs:872-874`) which does
`monster_dims` linear find (`sim.rs:208,1674-1676`), `sin_cos` (`sim.rs:211`),
66-point mask loop (`sim.rs:221-225`) each with linear-scan `mask_hit`
(`monster_masks.rs:55-60`); per-hit `position()` search (`sim.rs:882`);
`retain(contains)` O(A·S) (`sim.rs:773,963`); per-monster Vec allocs
(`sim.rs:868,878`). Frequency: T × monsters×arrows. Directions: hoist
dims/mask-entry/sin-cos per monster (cache on `Monster`), index mask entries
by hash or sort+binsearch, sort/compact arrows instead of retain-contains,
scratch Vecs reused across ticks. Preserve exact damage ordering (§8).

**H12 — `pack.rect(name)` HashMap<String> hashing per sprite per frame.**
Evidence: `rect()` (`hs-assets/lib.rs:151-158`) called via `blit`/`blit_aniso`
helpers (`lib.rs:671-676`) and directly in combat (`lib.rs:1539,1562`) —
measured 83 blit call sites, 13 direct `pack.rect`. Directions: intern sprite
names to `u32` ids at load (store rect slice in entity), or a lock-free
`&str`→rect match for the hot sprite set (arrow/monster/hunter/markers).

**H13 — Zones: fresh `Vec<Zone>` + `label.to_string()` + action clone per
frame.** Evidence: `Vec::new()` per render (`lib.rs:692`), `label.to_string()`
per zone (`lib.rs:668-670`, measured 57 zone call sites; most labels are
string literals), `hit_test` clones the action (`lib.rs:107`) — and shells
call `hit_test` twice per frame (`hs-app/lib.rs:488,490`;
`hs-web/lib.rs:379,382`). `UiAction::StartMission(String)` (`lib.rs:17`)
forces a clone per hover/click. Directions: `&'static str` labels (check the
few dynamic ones: `m.name` is already `&'static` via tables, `lib.rs:749`;
`format!("skill {}", n)` at `lib.rs:892` is not), reuse the zones Vec
(clear, keep capacity — shells already store it, `hs-app/lib.rs:73`,
`hs-web/lib.rs:206`), fuse the two hover hit-tests into one pass, make
`StartMission` carry an index/`&'static str`.

**H14 — Per-field `Vec<&str>` split allocation.** Evidence:
`s.split('\n').collect()` per `draw_field*` call (`lib.rs:635,655`) even for
single-line fields (the vast majority). Directions: iterate `s.split('\n')`
directly (height known after first pass or computed lazily), no collect.

**H15 — Combat strip patches + ghost blits.** Evidence: 12,636 px moved by
nested loops with two index computations each (`lib.rs:1511-1534`);
st14 arrows triple-blitted rotated (`lib.rs:1565-1576`). Directions: row-slice
`copy_within`/chunk copies for the strips; ghosts fall out of H3 improvements.

**H16 — Startup-only costs (low priority, mobile-relevant).** Font clones in
`build` (`hs-assets/lib.rs:135-138`) + again in `Renderer::new`
(`hs-render/lib.rs:514-520`); PNG decode of 41 MB atlas + 13 MB frames
(`hs-assets/lib.rs:58-140`); ~52 MB retained decoded assets (§7). Directions:
`mem::take`/move fonts instead of clone; consider whether all 17 frame bgs
must be decoded upfront vs per-panel lazy decode (memory, not frame rate).

**H17 — Web shell: per-event layout reads + per-frame `ImageData` creation.**
Evidence: `to_game` calls `get_bounding_client_rect()` per pointer event
(`hs-web/lib.rs:172-186`); `blit()` allocates a new `ImageData` per frame
(`hs-web/lib.rs:167`). Event-rate cost is fine; per-frame ImageData creation
is H1's copy (§5.3). Directions: reuse a persistent `Uint8ClampedArray`
backing if web-sys allows; cache bounding rect, invalidate on resize/scroll.

**H18 — Minor: `draw_text_font` redundant scaled-font construction.**
`as_scaled` called 2–3× per char (`lib.rs:578,595,607`) plus `px_for`
pointer-compare chain (`lib.rs:530`). Cheap individually, but free wins via
hoisting one `PxScale`+`ScaledFont` per (font,size) per call. Include in H2/H4.

*Non-hotspots (checked, do not chase):* coordinate conversion is per-event
arithmetic only (`hs-app/lib.rs:97-103`, `hs-web/lib.rs:172-186`); `Save` is
never cloned per frame (§8); `pollster` blocking is init-only
(`hs-app/lib.rs:228-243`); `badge_seen_snapshot` clone is panel-open rate
(`sim.rs:507-510`).

## 10. Build profiles, dependencies, verification tooling

**Build profile** (*measured*): workspace `Cargo.toml:18-19` sets only
`[profile.release] opt-level = 2`. No `lto`, `codegen-units`, `panic`, or
`incremental` settings anywhere (grep-verified); release defaults otherwise
(debug assertions off, overflow checks off). `.cargo/config.toml` pins Android
NDK linker and Windows mingw linker paths only. `opt-level=2` (not 3) is a
deliberate-or-accidental choice worth questioning — measure both.

**Dependencies that matter for perf** (requirements in per-crate `Cargo.toml`;
locked versions from `Cargo.lock`, *measured*):
`ab_glyph 0.2` → 0.2.32 (`crates/hs-render/Cargo.toml`); `wgpu 24` → 24.0.5,
`winit 0.30` (feature `android-native-activity`) → 0.30.13, `pollster 0.4`,
`bytemuck 1`, `serde_json 1.0` (`crates/hs-app/Cargo.toml:10-19`);
`png 0.17` → 0.17.16, `serde` (`crates/hs-assets/Cargo.toml`);
`serde` only (+ `serde_json` dev) in `hs-core`; `wasm-bindgen 0.2`, `web-sys
0.3` with canvas/pointer/storage features, `js-sys 0.3` in `hs-web`;
`objc-sys 0.3` iOS-only in `hs-app`. There is **no** image crate at runtime
beyond `png`, no rayon/threading anywhere, no GPU compute — all rasterization
is single-threaded CPU.

**Verification tooling — how an optimization must prove no regression:**
- Unit tests: 93 total (*measured*): hs-core 60 (51 sim + 5 save + 3 lib +
  1 mask), hs-render 32, hs-assets 1. Render tests are mostly *pixel-exact
  gates* referencing ledger continuations (font metrics `lib.rs:1977-1978`,
  baseline `lib.rs:2072`, masks `monster_masks.rs:74-79`).
- Headless dump examples: `crates/hs-render/examples/dump_frames.rs` (64 lines)
  renders canned states to raw `.rgba` (+`.ppm`) for diffing;
  `crates/hs-render/examples/dump_panels.rs` (64 lines) renders 8 panels +
  hover/picking/combat states to `/tmp/panels/*.rgba`. **These are the
  byte-diff oracle for any render optimization**: capture before/after and
  require identical bytes.
- `tools/fidelity_audit.py` (2.3 KB) extracts SWF root-frame placements +
  button zones from `hunter.xml` to JSON for comparison against render zones
  — it is a *placement* audit, not a pixel differ.
- The FFDec reference method: render the same state in the SWF/FFDec exports
  (`analysis/ffdec_all`, `analysis/svg_frames`) and diff against the dump
  examples; every past parity call is recorded in `docs/FINDING_LEDGER.md`
  (continuations cite the exact FFDec tag/script evidence).
- **Absent:** no Criterion/bench harness, no profiling examples, no frame-time
  instrumentation in any shell (grep-verified: no `bench`/`criterion`/
  `profil*` files or deps). The reader's first job is to add measurement
  (e.g. `std::time` accumulators behind an env flag around tick/render/upload,
  or the dump examples turned into a timing loop) — every hotspot above is a
  hypothesis until then.

## 11. Hard constraints for whoever optimizes

**Pixel-parity requirements (must preserve byte-identical framebuffer output
for identical sim+mouse state):**
1. **Blend rounding**: f32 `(src*a + dst*(1-a)).round()`, alpha forced 255,
   skip threshold `a>0.003` (`lib.rs:133-145,306`). Any integer replacement
   must be proven identical for all inputs (exhaustive 256×256×alpha table
   check is cheap — do it in a test).
2. **Coverage math**: fractional dest rects (cont575, `lib.rs:285-296`);
   exact parallelogram area sampling in `sample_poly` (cont574,
   `lib.rs:207-276`) — the old AABB approximation had up to 0.15 alpha error;
   do not regress to point sampling. Edge alpha scaled by covered fraction
   (`lib.rs:319-325`).
3. **Text baseline model**: edit fields baseline at `placeY + fontHeight`
   via `size − ascent` shift (cont680, `lib.rs:638-641,658-659`);
   non-field `draw_text` baselines at `y+ascent` (`lib.rs:580`). Float
   cumulative line pitch `size*1.25` (`lib.rs:636,656`).
4. **Font metric scaling**: `px_for` multiplies by `height_unscaled/upem`
   per font (`lib.rs:485-488,521-532`) — omitting it shifts every advance
   6–11%. Bold = 1205-subset outlines + device Arial Bold advances
   (cont678, `lib.rs:574-576,602-606`); regular fallback to full Arial for
   subset-missing glyphs (`lib.rs:570-573,591-594`); same-font kerning only,
   pairs break across fallback fonts (`lib.rs:596-601`).
5. **AS2 number formatting**: `fmt_as2f` integer-bare/shortest-decimal with
   Infinity/NaN spelled out (`lib.rs:1664-1670`); `fmt_pct` deliberately
   keeps float artifacts like `83.30000000000001` (`lib.rs:1671-1676`);
   `apply_commas` truncates, non-positive/NaN → `"0"`
   (`crates/hs-core/src/lib.rs:16-33`).
6. **CXFORM/SWF tint semantics**: `clamp(src*mult/256+add)`, alpha×amult/256
   (`lib.rs:337-353,428-429`).
7. **Sim ordering & quirks**: per-monster enterFrame order (§8),
   `retain` conditions incl. NaN handling (`sim.rs:758`), spawn/elite rolls,
   damage formulas — see ledger; tick order changes are behaviour changes.
8. **Save migration**: `lastver 75→122` chain verbatim & idempotent
   (`save.rs:143-255`); on-disk format stays JSON with String map keys
   (`.sol`-style fields by name) unless migration tests are extended.

**Platform targets:** macOS/Windows/Linux desktop via winit+wgpu
(`hs-app/lib.rs:1`), Android APK via NativeActivity + `android_main`
(`hs-app/lib.rs:615-625`, `.cargo/config.toml` aarch64 linker), iOS
compile-only via `main_entry`/UIApplicationMain (`hs-app/lib.rs:605-627`,
framework links in `crates/hs-app/build.rs:3-8`), web via wasm-bindgen +
canvas2d (`hs-web/lib.rs:188`). **No GPU compute anywhere** — the GPU only
samples the uploaded 640×300 texture (`hs-app/lib.rs:408-427`); all savings
must come from CPU work or upload reduction. Single-threaded assumption:
`Renderer` uses `Cell` latches (`lib.rs:496-504`), shells are single
event-loop threads; parallelizing render would be a redesign.

## 12. Open questions for the reader

> **Status update (2026-12-12, cont844):** most questions below were answered
> by the cont686-843 measurement program (see deep-research handoff §8
> annotations). Still open: on-device traces (R9), owner-gated R2/R3,
> pack-format change. Everything else here is historical.

1. What is the actual frame-time breakdown (tick vs render vs upload) on the
   slowest target (Android phone? low-end laptop? wasm)? No instrumentation
   exists — build it first (§10).
2. Is display-rate rendering (H1) intentional for hover/mouse smoothness, or
   an oversight? What breaks if mission/combat renders only on tick advance
   (30 Hz) + input events? (Check `Renderer` frame-driven latches,
   `lib.rs:681-691`, and sim `note_popup_hover` coupling.)
3. Is the Results-phase save-every-frame (H5) a deliberate crash-safety
   Flush analog or an accident? Check ledger for the `dirty_save` design.
4. Why `opt-level = 2`? Compile-time concern, or untested? Try 3 + LTO and
   measure the dump examples.
5. Glyph cache granularity: which subpixel phases actually occur? Caret
   positions are fractional sums of advances (`lib.rs:617`) — enumerate
   distinct phases in practice before choosing cache keys (H2).
6. Is `sample_poly`'s result for the axis-aligned aniso case provably equal
   to a separability-based area integral (which would allow a no-alloc,
   no-clip fast path)? The common case is scale-only (`lib.rs:309-326`).
7. Memory budget on Android: ~52 MB decoded assets + wgpu + wasm-less native
   — is lazy frame-bg decode (H16) needed, or is startup time the constraint?
8. The `main.rs`/`lib.rs` duplication (§3.7): consolidate to one file with
   `fn main() { hs_app::run() }` before optimizing the shell — confirm no
   build script depends on the current layout (§3.6, `hs-mobile` re-export).
9. Web: does `Clamped(&fb.pixels[..])` copy? (Verify wasm-bindgen semantics
   for this exact call, `hs-web/lib.rs:167`.) Is a persistent ImageData
   buffer achievable with web-sys 0.3 outside workers?
10. Any tolerated deviation budget? The project stance is bit-exact (§1), but
    if the owner accepts ≤1 LSB differences in blended pixels, H9's integer
    blend space widens considerably. Ask before assuming.

---
*Evidence method: static reading/grep/`wc` only; no builds or tests were run
for this document. Line numbers refer to the tree as of 2026-12-11.*
