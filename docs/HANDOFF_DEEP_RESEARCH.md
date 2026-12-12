# HunterStory Rust rebuild — deep-research handoff (post-optimization state)

**Purpose.** Give this document to an LLM/engineer with deep-research capability
and *no prior session context*, so it can find the *next* optimizations in the
HunterStory Rust rebuild without redoing the work already done in
`docs/HANDOFF_OPTIMIZATION.md` (the earlier handoff) and ledger cont686–789.
Every factual claim cites `file:line` or a ledger continuation, verified
2026-12-11 at HEAD `2eb6a03`. Numbers marked *measured* come from
`crates/hs-render/examples/profile_bench.rs` on one machine (Intel
i7-8750H, macOS 15.8.1, x86_64, release opt3+ThinLTO); they are noisy between
runs and there is **no on-device (Android/iOS/Windows-hardware) performance
data yet** — treat rankings as hypotheses to re-measure, not facts.

> **Accuracy audit of `docs/HANDOFF_OPTIMIZATION.md`** (read this first — that
> document is now substantially stale):
> - “No benchmark harness exists” (§10) — **false now.** `profile_bench.rs`
>   (cont688) + cont789 per-panel scenarios + `HS_PROFILE` in both shells.
> - `hs-app` near-duplicate `main.rs`/`lib.rs` (§3.7) — **merged in cont686.**
>   `crates/hs-app/src/main.rs` is a 5-line wrapper over `lib.rs` (1,129 lines post-cont934).
> - Test count — **now 104** (hs-core 63, hs-render 39, hs-assets 2; cont924 adds
>   3 pure-helper tests). Line counts (§2 table, updated cont917/922): hs-app
>   `lib.rs` 1,159 + `main.rs` 5; hs-core `sim.rs` 4,632, `save.rs` 1,199,
>   `data_generated.rs` 4,734 (generated), `lib.rs` 128, `data.rs` 194,
>   `entities.rs` 306, `monster_masks.rs` 145; hs-assets 499; hs-render
>   `lib.rs` 6,541 + `framebuffer.rs` 1,180; hs-web 718; hs-mobile 3.
>   Hand-written Rust ≈ 17,240 lines excl. generated data (wc cont928).
> - Release profile opt-level 2 (§10) — **now opt3 + ThinLTO + codegen-units=1**
>   (`Cargo.toml` `[profile.release]`, cont686), plus `[profile.profiling]`
>   (line-tables-only) for Android simpleperf.
> - §9 hotspot hypotheses — **most are implemented** (cont686-687 Phases 0–4,
>   cont789 batch; see §7 below). §12 open questions are largely answered.
> - Still true from the old handoff: atlas **2048×5027, 115 sprites, 330 rects**
>   (`assets/pack/manifest.json` keys `w`/`h`/`sprites`); SHA256 of
>   `hunterstory.swf` `3269743661075df521fe17174967396265e797b1e2a65dd1ade5dcafa09ab4ae`;
>   framebuffer 640×300 = 768,000 B.
> - Hash-reference counts differ by round and must not be conflated (see §5):
>   cont687 preserved **25** reference `.rgba` hashes; cont789 re-verified a
>   **21-file** frames+panels subset, 21/21 identical.

Workspace root: `/Users/jia/MapleFlash/hunterstory`.

---

## 1. Provenance and the prime directive

- The game is an exact 1:1 rebuild of the Flash AS2 game `hunterstory.swf`
  (1,698,860 B, stage 640×300, 30 fps, 17 main-timeline frames, CWS v6) —
  `docs/FINDING_LEDGER.md:3-6`.
- REA rejects SWF; ground truth came from FFDec 26.6.0 exports + tag/AVM1
  parsing cross-checked against Ruffle sources — ledger cont1 header.
- Ground-truth/offline artifacts: `analysis/` (FFDec dumps, `hunter.xml`,
  `ffdec_all/`, `svg_frames/`), `tools/pack.py` (shelf-packs atlas + frames +
  font subsets into `assets/pack/`), `tools/gen_data.py` →
  `crates/hs-core/src/data_generated.rs` (**generated, do not edit by hand**),
  `tools/gen_masks.py` → `crates/hs-core/src/monster_masks.bin`.
- **Fidelity philosophy (prime directive).** Pixel/behaviour parity with the
  SWF player — including SWF bugs — outranks speed. Encoded quirks that must
  *not* be “fixed” while optimizing: AS2 `atan(y/x)` quadrant bug, `ascends`
  never-written key → NaN X1 scaling for fresh saves, digit-key `dy` drift,
  unclamped `_xscale` bars (ledger header “Superseded notes” + §Core loop).
- Practical consequence: an optimization is valid only if emitted framebuffer
  bytes and `Sim` state evolution stay **bit-identical**, unless the owner
  explicitly gates a non-bit-exact variant (§8 items R2–R4). The ledger
  (`docs/FINDING_LEDGER.md`, 7,509 lines at cont934) is the canonical decision record;
  skim its cont686–789 tail before proposing anything in §8.

## 2. Architecture (current, *measured*)

Six workspace crates (`Cargo.toml`, resolver 2, edition 2021;
`default-members` = core/assets/render/app; web+mobile opt-in):

| Crate | Role | Key file:line |
|---|---|---|
| `hs-core` | Deterministic 30 Hz `Sim`, `Save`, data tables, monster masks | `Sim` `crates/hs-core/src/sim.rs:24`, `tick()` `sim.rs:951`, `Save` `crates/hs-core/src/save.rs:23` |
| `hs-assets` | `AssetPack`: atlas/manifest/frames/fonts; dense `SpriteId` table | `rects_by_id` `crates/hs-assets/src/lib.rs:34`, `sprite_id()` `:312`, embedded `include_bytes!` `:402-405` |
| `hs-render` | CPU renderer `Sim` → 640×300 RGBA + click `Zone`s; `ab_glyph` text | `Framebuffer` `framebuffer.rs:9`, `Renderer` `lib.rs:126`, `render_into()` `:893`, `render()` wrapper `:930` |
| `hs-app` | winit+wgpu shell (desktop/macOS/Windows/Linux/iOS/Android) | `lib.rs` 1,129 lines (merged shells cont686; PointerState extracted cont934); `main.rs` 5-line wrapper |
| `hs-web` | wasm-bindgen + canvas2d shell | dirty-band `putImageData` `crates/hs-web/src/lib.rs:221-246`, cached `put_fn` `:33` |
| `hs-mobile` | 3-line cdylib shim `pub use hs_app::*` (exports `android_main`) | `crates/hs-mobile/src/lib.rs` |

Dependencies are minimal: `serde`/`serde_json`, `png`, `ab_glyph`, plus
`winit`/`wgpu` in `hs-app` (see each `crates/*/Cargo.toml`).

```mermaid
flowchart TB
    SWF["hunterstory.swf<br/>AS2, 30fps"] --> FFDec["FFDec exports<br/>analysis/, tools/pack.py"]
    FFDec --> PACK["assets/pack/<br/>atlas.png 2048x5027 · 115 sprites · 330 rects<br/>frame_1..17.png · 4 TTFs"]
    FFDec --> GEN["tools/gen_data.py · gen_masks.py"]
    PACK --> AP[hs-assets<br/>AssetPack dense SpriteId table]
    GEN --> CORE[hs-core<br/>Sim tick 30Hz · Save JSON]
    AP --> RENDER[hs-render<br/>Renderer::render_into<br/>Framebuffer 640x300 RGBA + zones]
    CORE --> RENDER
    RENDER --> APP[hs-app<br/>winit + wgpu write_texture, dirty band]
    RENDER --> WEB[hs-web<br/>canvas putImageData, dirty band]
    APP -->|hs-mobile| MOB["Android .so/APK · iOS (link blocked)"]
    CORE -.-> STORE["save file / localStorage"]
```

Per-frame flow (both shells): input → `Sim::tick()` at fixed 30 Hz →
`Renderer::render_into(sim, pack, panel, page, fb, zones)` → CPU framebuffer
768,000 B → wgpu `write_texture` of the dirty scanline band only
(`crates/hs-app/src/lib.rs:473-486`), or canvas dirty-rect `putImageData`
(`crates/hs-web/src/lib.rs:231-237`). Shells render **only when the scene can
change** (cont686 Phase 1): 30 Hz tick while Combat/pick-icons animate, input,
panel/phase change, or popup-hover latch flip; otherwise `WaitUntil` sleeps
(`crates/hs-app/src/lib.rs:575,669`). Idle intro measured 0 renders/s,
0 uploads/s, ~31 skipped/s (cont688).

## 3. Rendering internals that matter for optimization

- **Blits have two paths.** Fast/exact11 paths handle opaque 1:1 blits with
  integer row runs (`crates/hs-render/src/lib.rs:517-523`, rotated variant
  `:620-646`); everything else falls to `sample_poly()` per-pixel polygon
  sampling (`:428`, callers `:588,:646,:702,:735`). `blit_rotated_cx` is at
  `:660`; `blit_affine` at `:713` (digitkeys, `:1744,:1751`).
- **Blending.** `blend()` f32 continuous path `:151`; `blend_u8()` exact11
  integer path `:174-178`, gated by an exhaustive 16.7M-triple test
  (`:3041`) and boundary test (`:3030`). Popup blend is integer with an
  exhaustive 256-input test `popup_blend_integer_exact` (`:2377`).
- **Coverage rects** (`fill_rect_cov` `:343`): cont789 added interior-run
  dispatch (cov==1 rows → `fill_rect` row-slice copies) for
  `fill_rect_cov`/`stroke_fill_rect`/`stroke_rect_cov`.
- **Text.** `FontSlot` enum `:807`, per-call `ScaledFonts` views `:826`
  (Option-cached *within* a layout call only — cross-call hoist is R5 below),
  `glyph_cache` RefCell<HashMap<…>> `:791` (clear-all eviction, no segmented
  eviction — R6), ASCII gid tables `[[u16;128];4]` built in `Renderer::new`
  (cont789; this is why `renderer_new` regressed 0.2µs → ~29µs, paid back
  per-glyph). Single-pass layout preserves the legacy device-gid vs
  outline-gid kern parity quirk discovered via dump diffs (cont687) — do not
  “simplify” the two width computations into one without a dump-diff check.
- **Dirty-band invariant** is test-locked:
  `dirty_band_covers_every_changed_row` (`:3086`). Every direct-write site
  must mark rows; `blit_frame_bg` marks full height. Any new fast path must
  preserve this or uploads silently go stale.

## 4. Build profiles & toolchain (*measured* 2026-12-11)

- `rustc/cargo 1.99.0`; installed targets include `x86_64-apple-darwin`,
  `aarch64-apple-ios(-sim)`, `aarch64-linux-android`, `wasm32-unknown-unknown`,
  `x86_64-pc-windows-gnu`.
- `[profile.release]`: opt-level 3, ThinLTO, codegen-units 1 (`Cargo.toml`).
  `[profile.profiling]`: inherits release, `debug = "line-tables-only"`.
- `.cargo/config.toml`: Android linker `…/ndk/30.0.16248370/…/aarch64-linux-android30-clang`;
  Windows cross linker `/opt/local/bin/x86_64-w64-mingw32-gcc`.
- Icon (cont790): `assets/icon.png` (47×47, 1.9 KB) is the app icon on every
  platform — winit window icon, macOS `AppIcon.icns`, web favicon
  (`dist/icon.png`), Android mipmap `ic_launcher`, Windows
  `crates/hs-app/hunterstory.ico` embedded by `windres` in
  `crates/hs-app/build.rs` (`#[cfg(windows)]`, non-fatal on failure).

## 5. Verification protocol (use exactly this for any change)

```bash
cargo test --release                      # 105 tests: 63 core + 40 render + 2 assets
cargo run --release -p hs-render --example profile_bench -- <label> /tmp/<label>.json 30
# HS_PROFILE=1 (or =<path> for 1 JSON line/sec) in hs-app / hs-web shells;
# HS_PROFILE_OVERLAY=1 draws the last timing window on screen.
```

- **Hash parity:** `dump_frames` / `dump_panels` examples
  (`crates/hs-render/examples/`) write `.rgba` dumps; SHA-256 every file and
  diff against the pre-change baseline. cont687: 25 reference hashes
  identical. cont789: 21-file subset (frames+panels) 21/21 identical — a
  `skills_hover` diff there caught a real `u8` overflow in the new popup
  blend; that is the standard of evidence required.
- `profile_bench` scenarios are headless CPU renders only. `upload_full` is a
  CPU memcpy proxy, **not** wgpu queue time (cont688). RSS “after pack only”
  is the meaningful memory number; end-of-bench RSS is allocator-noisy.
- Release-profile builds at opt3+ThinLTO take ~1–2 min cold; incremental
  rebuilds after a no-change HEAD are seconds (both rebuilds in §10 were
  incremental no-ops over already-built objects — honest caveat).

## 6. Measured performance history (*measured*, i7-8750H, noisy)

**cont688 (opt2 @ `b4e9121` → opt3 HEAD @ cont687), n=30 medians:**

| Scenario | Before | After | Δ |
|---|---|---|---|
| `pack_load` | 145.6 ms | 86.4 ms | 1.69× |
| `renderer_new` | 287.9 µs | 0.3 µs (FontArc sharing) | — |
| `render_static` (Menu) | 38.43 ms | 10.32 ms | 3.72× |
| `render_combat` | 19.69 ms | 5.11 ms | 3.86× |
| RSS after pack | 110,641,152 B | 81,760,256 B | −27.5 MiB |

**cont789 (cont788 tree → `2eb6a03`), best-of-3-run medians; single-run
`/tmp/final2.json` in parentheses where it differs:**

| Scenario | Before | After |
|---|---|---|
| `pack_load` | 96.9 ms | 68.6 ms (78.5) |
| `render_static` | 7.26 ms | 6.47 ms (7.43) |
| `render_combat` | 4.13 ms | 3.53 ms (3.57) |
| RSS after pack | 84.3 MB | 75.0 MB (78,188,544 B) |
| `renderer_new` | 0.2 µs | ~29 µs (one-time ASCII tables) |
| Tests | 97 green | 99 green; 21/21 hashes identical |

Machine noise between runs is ±15–30% on render scenarios; never quote a
single run. **Per-panel (cont789, final2 single run):** `render_intro`
**62.3 ms**, `render_options` **18.3 ms**, `render_skills` 7.0 ms,
`render_badges` 7.4 ms, `render_static` 7.4 ms, `render_combat` 3.6 ms,
`render_curiosity` 1.1 ms, `render_shop` 0.43 ms, `render_totalstats`
0.28 ms, `tick_combat` ~0.2 µs, `save_serialize` ~9 µs. The intro/options
numbers are the largest known remaining costs (§8 R1).

## 7. Already done — do not re-propose (ledger cont686–789)

- **cont686 Phase 0+1:** shell merge; opt3+ThinLTO+codegen1; profiling
  profile; 30 Hz render gating + `WaitUntil`; edge-triggered Results save;
  dirty-band uploads (native + web); `HS_PROFILE` harness.
- **cont687 Phases 2–4:** `sample_poly` stack ping-pong arrays (no Vec
  clipping); opaque direct-copy + exact11 integer blend (exhaustive gates);
  `fill_rrect` squared-distance cull + solid runs; `fill_rect` row-slice
  copies; `FontSlot` + hoisted scaled fonts; single-pass layout (with kern
  parity preserved); exact-phase glyph cache; dense `SpriteId` table in
  `AssetPack`; `Cow` zone labels; `render_into` buffer reuse; Monster
  dims/mask cache + lazy arrow trig + Sim scratch; `FontArc` sharing;
  lazy compressed frame decode (owned `frame()`, 1-frame cache, ~12.3 MB
  less resident RGBA).
- **cont789 implementation batch** (all bit-exact, §6): cov interior runs;
  exact11 opaque row runs; oriented bbox in `blit_rotated_cx`; ring/combat
  strip row copies; popup integer blend (exhaustive-tested); `frame_into`
  + thread-local scratch (kills 768 KB clone/paint); font Vec + rect-map
  payload dropped on built packs; ASCII gid tables + Bold advance dedup +
  align-0 width-pass skip; wrapped-text O(n) fold; nag byte ranges;
  skill-cell const slices; `SkillInfo` Cow fields; `nag_text`/`outside_text`
  → `&'static str`; `Monster.link: &'static str`; Arrow `(sin,cos)` cached
  at integrate; Sim scratch vecs; index-carrying hits (no `position()`
  rescans); `0.65^k` LazyLock table; mask-frames `&'static` cache;
  badge snapshot `Vec<bool>` + `apply_commas_into` (+equivalence test) +
  `set_badge` entry API; stats rows via `fmt::Write` scratch; cached
  letterbox; `save_path` LazyLock; uniform-write-on-resize; frame latency
  2→1; hover-fingerprint dirty gate (exempting Combat/Options/Curiosity/
  Nag/Alloc); web `putImageData` Function cache; per-panel bench scenarios.
- **cont790:** `assets/icon.png` as the app icon everywhere (§4); Android APK
  dead `assets/` removed: 8.0 MB → **5.48 MB**, signature-verified, zero
  `assets/` entries (embedded pack is the on-device path).

## 8. Remaining open research problems (prioritized)

Each item: evidence → hypothesis → exactness gate → first experiment.
Items R2–R4 are **owner-gated non-bit-exact** territory: do not ship without
explicit owner approval and a quantified error bound.

- **R1 — Intro/Options `sample_poly` tax (largest measured cost).**
  *Status (cont843): RESOLVED by cont791 template sampler (6.55× paired, bit-exact gate test) + cont796 α=0 early-out (2.02×). Intro now ~8–11ms; remaining residual is exact template accumulation. Do not re-propose.*
  Evidence: `render_intro` 53–64 ms, `render_options` 16–19 ms (§6).
  Intro blits a sprite at fractional origin (38.1, 8.0) scale 1.0, so
  `exact11` (`lib.rs:517`) misses and `sample_poly` runs per pixel over
  ~600×280; Options runs 6× `blit_affine` digitkeys (`:1744,:1751`).
  Hypothesis: a fractional-origin 1:1 path (constant fractional offset,
  axis-aligned unit-square footprints) with integer-shift runs. Gate:
  **bit-exact is not automatic** — summation order in `sample_poly` must be
  reproduced or proven identical for this restricted geometry; start with a
  dump-diff on intro/options panels only. First experiment: instrument
  `profile_bench` with a synthetic fractional blit and compare ns/px and
  bytes vs `sample_poly`.
- **R2 — Separable `sample_poly` (ox·oy factorization).**
  *Status (cont843): error quantified cont791 — naive separable form differs on 3,193/5,630/4,023 final pixels (intro1/2/3, 1.7–3.1%). Exhaustive bound over atlas parameter space still owed if owner wants it. Owner-gated since*
  cont686 (“listed not recommended”). Changes float summation order ⇒
  ±1 LSB class differences. Research task: bound the error exhaustively over
  the atlas texel/affine parameter space actually used, and state the
  acceptance test the owner would need.
- **R3 — Q15/Q16 continuous blending.**
  *Status (cont843): Q15 proven 0 LSB over full quantized-alpha space (cont791 exhaustive sweep, round+trunc). Arbitrary-f32-alpha boundary proof still owed. Owner-gated. Same gate as R2. The exact11 integer*
  path (`blend_u8`, `:174`) is proven; the continuous-alpha path (`blend`,
  `:151`) is not integerized. Research: exhaustive error table vs f32 path
  over all (src,dst,alpha) triples reachable from the pack.
- **R4 — Quantized glyph-cache phases.**
  *Status (cont843): DROPPED by measurement — glyph cache warm/cold delta ~1ms total (cont791), eviction stress +6% = noise (cont796). Exact-phase hit rate is sufficient. Cache key includes exact f32 phase*
  (`lib.rs:791`); quantizing phases trades ≤1px-equivalent coverage changes
  for hit rate. Gate: visual-diff protocol (dump diff + ink-coverage ratio,
  cf. cont314’s 4×-supersampled analytic-area method) and a hit-rate
  measurement first — if exact-phase hit rate is already high, drop this.
- **R5 — SpriteId constants at call sites (cont689 #1, deferred).**
  *Status (cont843): REJECTED by measurement cont791 — rect(name) 70ns vs rect_by_id 10ns ≈ 2.6µs/render (<0.05%). Do not re-propose. `Renderer::blit` helpers*
  `Renderer::blit` helpers and 44 `pack.rect`/blit call sites still take
  `&str`; `AssetPack::rect()` hashes the name per call (`hs-assets:254`)
  despite the dense table (`:33`). Hypothesis: interning u16 ids as
  constants removes per-blit hashing. Gate: exact (same rects) — but first
  *measure* the hash share (perf/symbol profile on `render_static`) before
  touching 44 call sites in every panel fn.
- **R6 — `ScaledFonts` cross-call hoist (LOOP2c) + glyph-cache eviction**
  *Status (cont843): eviction measured no-stall (cont796, alternating-save stress +6% = noise); cross-call ScaledFonts hoist deferred pending on-device traces (R9). `ScaledFonts` is rebuilt per layout call*
  (LOOP8 note).** `ScaledFonts` is rebuilt per layout call (`:826,:953,:978`)
  though Option-cached within a call; a cross-call cache needs RefCell maps
  with lifetime care. Glyph cache evicts clear-all (`:791`); a clear-all
  hitch is plausible but **unmeasured on device** — measure eviction stalls
  under `HS_PROFILE` on Android before designing segmented eviction.
- **R7 — `pack_load` remains 68–86 ms** (now ~43–54ms at load 5–17, cont830/832)**.**
  *Status (cont843): png 0.18+zlib-rs shipped cont791 (byte-identical decode, ~20% faster isolated). Parallel decode rejected cont793 (serial inflate = 96% of load). Atlas PNG decode dominates*
  (1.7 MB → 41 MB RGBA, `hs-assets` load path; fonts now dropped post-parse,
  cont789). Research: decode/storage alternatives (pre-decoded raw embedded,
  mmap, parallel PNG rows) with binary-size and startup-latency tradeoffs
  per platform; embedded `include_bytes!` duplicates the atlas in `.rodata`
  (unavoidable without a storage change — cont689). Gate: exact pixels;
  measure on Android too, not just macOS.
- **R8 — wgpu view/encoder reuse (LOOP6).** Per-frame `TextureView` alloc is
  driver-side noise per cont789, and the encoder is consumable — likely
  a reject; research only if on-device tracing contradicts cont789.
- **R9 — On-device profiling.** All numbers here are one x86_64 Mac. The
  open question with the highest information value: simpleperf traces
  (Android, `[profile.profiling]`) and Windows-hardware timing for the
  §6 scenarios. Expect R1’s ranking to change on mobile GPUs/CPUs (the
  dirty-band upload and the CPU rasterizer interact differently).

## 9. Hard-blocked items (not solvable in this environment)

From ledger cont312/313/314 audits — restated so research does not chase them:

1. **Font AGG coverage.** No Flash Player reference exists in-environment
   (FFDec “clean” frames are SVG renders; tuning to them diverges from
   Flash, cont57). `ab_glyph` 1× coverage is already area-accurate
   (0.993–1.000 vs 4× analytic, cont314). Research may survey Ruffle/other
   rasterizers but cannot close this without a Flash reference.
2. **winit first-click cursor position.** winit 0.30.13 `MouseInput` carries
   no position and there is no cursor getter (verified in registry source,
   cont313). Mitigation shipped: shells seed mouse=(320,150) center.
3. **iOS link.** No Xcode.app / iphoneos SDK on this machine (CommandLineTools
   only, `xcode-select -p` → `/Library/Developer/CommandLineTools`);
   `aarch64-apple-ios` compile-checks pass, frameworks wired in
   `crates/hs-app/build.rs`, full link needs Xcode.
4. **`ascends` pre-ship `.sol` history.** The shipped SWF never writes the
   key, so fresh-save behaviour is literal-NaN parity; whether real Flash
   `.sol` files from the original distribution carried a value is
   unobservable here.

## 10. Rebuild recipes (verified 2026-12-11)

```bash
# macOS .app (x86_64 thin, adhoc codesigned, io.hunterstory.game)
cargo build --release -p hs-app
cp target/release/hs-app HunterStory.app/Contents/MacOS/hs-app
codesign -s - --force HunterStory.app
codesign --verify HunterStory.app          # "valid on disk" + DR satisfied
open -n HunterStory.app                    # smoke: hs-app process appears; pkill cleanly
# Bundle also carries Resources/assets/pack (pack_dir checks ../Resources/assets/pack)
# and AppIcon.icns (from assets/icon.png, cont790). NOTE: a stale duplicate
# binary HunterStory.app/Contents/MacOS/hunterstory (~9 MB) still sits in the
# bundle next to hs-app — dead weight, cleanup candidate, currently harmless.

# Windows (PE32+ x86_64, icon embedded via windres in hs-app/build.rs)
cargo build --release -p hs-app --target x86_64-pc-windows-gnu
cp target/x86_64-pc-windows-gnu/release/hs-app.exe hs-app.exe
# verify: python3 -c "d=open('hs-app.exe','rb').read(); print(b'\x89PNG\r\n\x1a\n' in d)"

# Web / Android / iOS-check (for completeness)
cargo build --release -p hs-web --target wasm32-unknown-unknown   # then wasm-bindgen → dist/
cargo build --release -p hs-mobile --target aarch64-linux-android # + aapt2/zipalign/apksigner (/tmp recipes, cont790)
cargo check -p hs-app --target aarch64-apple-ios                  # link blocked, check only (§9.3)
```

Artifacts are gitignored (`.gitignore`: `HunterStory.app/`, `dist/`, `*.apk`,
`hs-app.exe`, `target/`). Verified state at handoff (cont928): macOS binary 8.2 MB
(2026-12-11 16:42), codesign valid; Windows exe 11.27 MB (16:42), PNG icon
resource present; both builds were incremental over HEAD `2eb6a03`.

## 11. Repo map for the researcher

- `docs/FINDING_LEDGER.md` — canonical parity + optimization decision record
  (cont1–790). Start at cont686 (line ~4358) for optimization history.
- `docs/HANDOFF_OPTIMIZATION.md` — earlier handoff; **use §“Accuracy audit”
  above for what is stale in it.**
- `crates/hs-render/examples/{dump_frames,dump_panels,profile_bench}.rs` —
  parity/bench harnesses (§5).
- `tools/{pack,gen_data,gen_masks,fidelity_audit}.py` — asset/data generators.
  `data_generated.rs` and `monster_masks.bin` are generated outputs.
- `analysis/` — FFDec ground truth (read-only reference; do not regenerate
  casually — `pack.py` frame backgrounds depend on clean SVG renders).

## 12. Deliverable requested from deep research

For each candidate: (a) file:line evidence in the *current* tree, (b) measured
or measurable cost share (name the harness), (c) exactness argument or
non-bit-exact error bound + owner-gate statement, (d) dump-diff/test protocol
from §5 that would prove it, (e) expected saving with the machine/platform it
was measured on. Reject candidates already listed in §7. Prioritize R1/R9
measurement over new micro-optimizations: the remaining big costs are
structural (`sample_poly` fallbacks, PNG decode), not hash lookups.
