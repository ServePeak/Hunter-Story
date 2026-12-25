# Changelog

All notable changes to HunterStory are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
versions follow [Semantic Versioning](https://semver.org/).

This file is the source of truth for GitHub Release notes: the
release workflow extracts the section matching the pushed tag and
publishes it as the release body. **Add a new section at the top
(in the same commit as the release) before tagging.**

## [2.2.0] — 2026-12-25

### Added

- **High-resolution native New quality:** desktop, Android, and iOS now replay the recorded vector command stream at the physical viewport resolution through tiny-skia and a high-resolution wgpu texture, keeping text, shapes, and gradients crisp at any display scale. **Original** quality remains the bit-exact 640×300 rasterizer, and oversized viewports or empty frames fall back safely to it.
- **Android immersive fullscreen:** `HunterActivity` hides the status and navigation bars, supports transient swipe reveal, re-hides on resume/focus, and draws into the landscape cutout.
- **Mission 90 vector sprites (`New` quality):** vectorized Flash-drawn Hunter special form, GM, and True Zakum frames with SWF layering, affine transforms, and spawn/elite tinting; `Original` retains the untouched bitmaps.
- **Packed Arial on Web:** web builds ship `arial_full.ttf` and `arial_bold.ttf` as `HSArial` and wait for them to load before New-quality Canvas text, keeping glyph metrics consistent across operating systems.
- **Device-font ink parity in native replay:** recorded glyph runs carry per-field device-text gamma so replayed text matches the CPU/web ink weight.

### Changed

- **Flash Projector text alignment:** calibrated dynamic text baselines, gutters, and field positions across Shop, Curiosity Shop, Total Stats, Missions, Badges, Options, and HUD; restored Curiosity Shop `"(non-refundable)"` subtext; recentered the XP counter; floored scaled HUD device-font sizes to Flash letter spacing; comma-formatted Shop GP (`5,000`).
- **Uniform Arial font slots:** regular and bold text use consistent full Arial faces, fixing mismatched glyph heights and widths caused by mixing SWF subset glyphs.
- **Combat rendering:** static ground and scene layers now draw beneath dynamic monsters, arrows, and damage numbers; the ground line renders as a crisp single row; boss HP bar/hit-debug layering matches the SWF order.
- **Renderer performance:** reused thread-local scratch buffers, skipped command cloning when not recording, cached glyph coverage, batched solid full-coverage path runs, precomputed polygon row crossings, and culled stroke edges — about 27% lower panel render time with pixel-identical output and near-zero hot-path allocations.
- **Repository hygiene:** local build snapshots and root `hunterstory.swf` are untracked and ignored.

### Fixed

- **Badge card corruption:** non-numeric keys in the badge map no longer zero out every regular badge card.
- **Mission 77 placeholder color:** empty option slots no longer overwrite the black replacement text with blue/red frame-1 color.
- **Native high-resolution texture safety:** replay is skipped when viewport dimensions exceed the GPU texture limit, falling back to the raster path.

## [2.1.1] — 2026-12-20

### Added

- **3 independent Google Drive cloud save slots:** `appDataFolder` now stores `hunterstory_cloud_slot_{1..3}.txt` (with read-only fallback on Cloud Slot 1 for legacy `hunterstory_save_code.txt`). Cloud Upload uses a 2-step flow (pick Local Slot 1–3 → pick Cloud Slot 1–3 with `UPLOAD HERE` / `OVERWRITE` previews) and Cloud Download lets you pick an occupied Cloud Slot 1–3 before choosing a local destination slot across Web, Desktop, Android, and iOS.
- **More Options navigation bar:** replaced the single bottom-left blue `Options` button with side-by-side `MISSION` (orange) and `OPTIONS` (Missions-page teal `[0, 153, 102]`) SWF buttons matching Curiosity Shop's bottom-right layout.

### Changed

- **Vectorized combo/multiplier burst circle:** replaced the raster `burst` sprite (`DefineSprite 1440` `blit_cxform`) in combat with a crisp vector `fill_stroke_ellipse` matching exact SWF `DefineShape 1439` / `DefineSprite 1440` / `DefineSprite 1441` radii, alpha fade, and 5 multiplier colors.

### Fixed

- **Curiosity Shop button actions:** fixed the swapped hit zones on `MISSION` (left, now opens `Panel::Menu`) and `SHOP` (right, now opens `Panel::Shop`).

## [2.1.0] — 2026-12-20

### Added

- **Uncompressed 32×32 pixel-art skill, badge, and HUD icons (`New` quality):** tracked the 20 uncompressed source PNGs in `assets/icons/` and updated `tools/gen_swf_vectors.py` to generate crisp 32×32 straight-RGBA sprites for skills `#1–#25`, the badge shield (`badges.png`), combat HUD `arrowtype`/`shottype`, and Options Key Config hotkey icons.
- **Rebuilt derived icons matching MapleStory's classic pixel style:** `#2 Critical Force` with a clean white background, `#5 Critical Chance`, framed `#6/#8/#11` quiver icons, `#16 Bow Expertise` with clean transparent corners and denoised whites/blacks, V-job `#21 Advanced Booster` (with clean pink border corners), `#22 Skip Arrow` (vertically flipped burst flood-filled to neon green/cyan-white), `#23 Judgment Arrows`, `#25 B55 S.PIKE` (redrawn in the matching 32×32 rounded-square pink pixel-art style), and padded 32×32 `Normal Arrows` HUD icon.
- **Quality-aware icon sets:** **`Original`** quality retains the untouched original SWF bitmaps (`1241–1301`, `1411`, `1592`) and original SWF vector `#25` (`DefineShape 1303`), while **`New`** quality renders the uncompressed/rebuilt pixel-art icons.

### Changed

- **Nearest-neighbor pixel scaling for `StaticImage` icons:** disabled image smoothing during icon draws on both Web Canvas2D (`imageSmoothingEnabled = false` scoped inside `save()`/`restore()`) and the CPU framebuffer (`blit_static_rgba_alpha`) so 64×64 badge shields and high-DPR icons stay crisp without bilinear blur.
- Added global `alpha` support to `DrawCmd::StaticImage` and routed combat HUD (`arrowtype`/`shottype`) and Options Key Config hotkey icons through `swf_vectors`.

### Fixed

- Realigned Tab 5 skill `#21` (`Advanced Booster`) from `(1, 0)` to `(0, 0)` so its icon, hit box, and hover popup align identically to `#1/#7/#14/#16/#24` on the other tabs.

## [2.0.1] — 2026-12-20

### Fixed

- **Badge card icons & locked badge cards** (all quality modes): replaced the white-masked `badgeicon`/`badgeicon3` atlas crops on earned `Badges` and `Secret Badges` cards with the untouched transparent `32×32` `DefineBitsLossless2 1592` shield bitmap (`DrawCmd::StaticImage`) at exact SWF card coordinates, eliminating white background bleed. Fixed locked badge cards (e.g. `#1`) to render the full-card gray `[168, 168, 168]` SWF frame-1 backdrop without a bogus shield silhouette so locked `#N` numbers are clearly visible.
- **Skill icons overlapped by hover popup on Tabs 2–5** (all quality modes): replaced cropped `skillgrid`/`skillinfo` atlas tiles (where FFDec baked `skillinfo_mc` over cells `(64, 64)` and `(128, 64)`) with all 25 untouched SWF skill icons extracted directly from `analysis/hunter.xml` (`DefineBitsLossless[2]` bitmaps for skills `#1–#24` preserving native `32×31` dims and exact horizontal flips for `#19`/`#20`, plus exact vector paths for `#25` `DefineShape 1303`).
- **Web Pages cache-busting**: appended `?v=__HS_VERSION__` to `./hs_web.js` and `./hs_web_bg.wasm` in `web/index.html` so new deployments immediately load fresh JS/WASM instead of stale 10-minute cached bundles.

## [2.0.0] — 2026-12-20

### Added

- **High-DPR vector UI rendering on Web (Canvas2D replay)** driven by a platform-neutral `DrawCmd` command stream (`hs-render`). All UI chrome, rounded rectangles, pills, borders, buttons, text runs, and drawn SWF graphics stay crisp at any DPR or browser zoom while MapleStory bitmap sprites (hunter, monsters, skill icons, badge shield) remain faithful raster art.
- **Exact SWF vector geometry extracted from `analysis/hunter.xml`** (`tools/gen_swf_vectors.py` → `swf_vectors.rs`): Century Gothic Intro typography and splash arrow (including dark-green color change on pages 2–3), Map Grade medals (`S–X` with linear rainbow and radial gradients), 3D keycaps with skewed `Q W E A S D` glyphs, battle discs, Roman skill tabs, combat markers, badge headings (including stretched `Secret Badges`), and rotated in-game fired arrows.
- **Options Quality toggle (`New` / `Original`)**: replaces the legacy `LOW`/`MEDIUM`/`HIGH`/`BEST` placeholder with a persisted toggle between **`New`** (high-DPR vectorized rendering) and **`Original`** (640×300 CPU raster pixelation). Legacy `HIGH`/`BEST` saves automatically upgrade to `New`.
- **Git short hash build stamp** in the web Pages build (`tools/build_web.sh` / `web/index.html`).

### Fixed

- Isolated per-sprite offscreen canvases in the web replayer to eliminate 0px-gap atlas bleed across neighboring sprites under bilinear scaling.
- Removed baked timeline frame background blits from production panels in favor of clean vector rendering (eliminating ghost borders when switching between `Skill` and `Stats`).
- Fixed `FontSlot::Full` (slot 3 fallback glyphs such as `G`) rendering bold instead of regular weight in web Canvas2D replay.
- Restored the untouched `32×32` `DefineBitsLossless2 1592` badge header shield bitmap via `DrawCmd::StaticImage` with smooth bilinear scaling on both `Badges` and `Secret Badges`, and aligned the red circled page indicator (`scrollsphere_mc`) to exact SWF center `x = 607.0`.
- Aligned `Skill`/`Stats` side tabs flush with the panel top/border (`y = 40.0`), scaled `Stats` pink pill borders cleanly at high resolution (`pill_sw`), matched SWF vertical button text baselines across all buttons, restored exact `Text 1636` 13px body wrapping with bold inline warning sentence and bottom button baselines (`270.0`/`288.0`) on `Ascend Alloc`, and fixed `Ascend Nag` page 1 wrapping and left arrow.

## [1.4.1] — 2026-12-19

### Fixed

- **Web canvas resolution now tracks browser zoom, display scaling, and viewport changes live in every mode** (1x, 2x, and Dynamic). A per-frame presentation poll plus resize/viewport observers detect zoom, DPR, and visual-viewport changes and re-run the fit for all modes; fixed 1x/2x canvases no longer keep their old size after a zoom. Sizing is computed in physical device pixels (`devicePixelRatio × visualViewport.scale`), uniformly clamped to the available box while preserving aspect ratio, and converted back through the zoom factor, so the picture stays correctly scaled, centered, and click-aligned at every zoom (30% through 110%+) and when cycling resolution modes. The competing CSS `max-width`/`max-height` clamps that could distort the picture at extreme zoom were removed.

## [1.4.0] — 2026-12-18

### Added

- **Three local save slots** with a card-style chooser (Bloons TD 6 / Steam cloud style), on desktop and web. Pick an occupied slot to **Load**, or an empty one to start a **New game**; the active slot is marked, and each card shows level, mesos, missions, total score, save age, and the save time. Every slot keeps its own game save and timestamp, persisted on both desktop and web.
- **Slot-targeted save transfer**: importing a code/file or downloading from Google Drive asks which slot to write to (**Import here** on an empty slot, **Use slot** on an occupied one), while exporting a code/file or backing up to the cloud asks which slot to read from (**Export** / **Back up**). Empty source slots are not selectable. The 1.3.0 compare-and-choose dialog still guards any incoming save that conflicts with an occupied destination.

### Fixed

- Chooser action buttons no longer cross the card border: wide labels (**New game**, **Import here**) are measured and right-aligned inside the card, **Load** and **New game** share one left edge, and the width math lives in one `game_button_width` helper.
- Replaced glyphs the embedded subset font lacks (middle-dot and bullet separators) with supported characters, removing the tofu squares between level, mesos, and missions and in the compare/active-slot labels.
- The chooser title aligns to the slot card's left edge, and **Cancel** is right-aligned within the card instead of running past the canvas edge.

## [1.3.0] — 2026-12-18

### Added

- **Save compare-and-choose dialog** before any imported, file, code, or Google Drive save overwrites the current game (Bloons TD 6 / Steam cloud-conflict style), on desktop and web. Clipboard code, file import, and cloud download all route through it.
  - Two cards, **this device** vs the import source, show level, mesos, missions, total score, a relative save age, and the absolute UTC date.
  - The provably newer save gets a yellow **LATEST SAVE** border and tag; the player must explicitly choose **Keep current** or **Use incoming** — the dialog cannot be dismissed with Esc or a click outside.
  - The recommendation is conservative: when either date is unknown or the two dates tie, neither side is tagged, so an old undated save is never falsely called newer.
- **Save timestamps**: every local save now records when it was written (native and browser); older desktop saves without a timestamp fall back to the file's modified time, and the web build reads the browser clock. These dates power the compare cards and the newer-side detection.

### Fixed

- The compare dialog's green **Use** buttons are centered within their cards instead of sitting left of center.

## [1.2.0] — 2026-12-17

### Fixed

- **Android Google sign-in** now works end to end: Play services returns
  the access token directly (used as-is), the server auth code is only
  exchanged when a Web client secret is configured, and the helper loads
  through the Activity classloader with Resource IDs bound at runtime.
- **Google Drive save transfer** shares one implementation across every
  platform: creating the cloud save uploads to the multipart endpoint
  (the file lands in the app data folder instead of the Drive root, which
  caused `403 insufficient permissions`), updating an existing save uses
  `PATCH`, and the browser build now checks the HTTP status instead of
  reporting a failed upload as success.
- **Cancelling sign-in** shows one plain "User cancelled connection"
  message on every platform instead of raw debug output.
- **Mobile display**: rotation, resize and fold changes keep state;
  resolution scaling (1x / 2x / Dynamic) applies uniformly; long decimal
  values are capped at hundredths.
- Save-transfer status text is drawn on screen, wraps with a visible
  `...` when it runs out of room, and the Google error body is included
  in failure messages.

## [1.1.3] — 2026-12-15

### Changed

- **Binary and memory diet** (no gameplay or visual change):
  desktop executable 12.9 MB → 5.4 MB (−58%), web wasm
  5.8 MB → 3.4 MB raw (−41%), sprite atlas RAM 41 MB → ~10.6 MB.
  Highlights: font subsetting, brotli-embedded asset pack,
  palette-indexed atlas, `panic=abort`, stripped binaries,
  split opt-level profile (dependencies at `s`, game crates at 3),
  vendored wgpu with precompiled shader IR (no WGSL parser
  shipped), ring TLS provider, hand-rolled HTTP client.
- **Windows icon:** the GNU cross-built `.exe` now embeds the app
  icon and version resource (`#[cfg(windows)]` in the build
  script keyed on the host OS, so macOS/Linux cross builds
  silently shipped icon-less executables).

### Verified

- Bit-exact against v1.1.2: all 10 frame dumps and 11 panel
  dumps byte-identical (SHA-256), 120 tests green. A retain-gids
  bold-font fix restored exact kern parity after subsetting
  briefly drifted two panels by ≤5 LSB.

## [1.1.2] — 2026-12-14

### Added

- **Resolution sizing in Options → More Options** (desktop + web):
  cycle `1x → 2x → Dynamic`.
  - `1x`/`2x`: window/canvas sized to exactly 640×300 / 1280×600
    and locked; `Dynamic` (the default): resizable window with
    draggable edges (desktop), fits the browser window (web).
  - The choice persists in the save (`res_scale`). Legacy 4x
    saves normalise to Dynamic at boot. iOS/Android are
    unaffected — they always fit the screen.
- **Flash-styled buttons** rebuilt on measured Flash geometry:
  canonical 33px height, 2px black square-corner stroke, flat
  sampled fills (Mission orange / Shop blue / toggle green–red),
  bold black uppercase labels, width auto-fit. Applies to the
  More Options entry button, the Resolution value button
  (red `DYNAMIC`, green `1X`/`2X`), Save Transfer (now aligned
  under the resolution button), and all Save Transfer panel rows.

## [1.1.1] — 2026-12-13

### Changed

- Unified platform naming and icons across macOS, Windows, web,
  Android, and iOS; `HunterStory.exe` now uses the GUI subsystem
  (no console window).

### Fixed

- **Cloud save:** Windows OAuth via `rundll32` (no cmd window, URL
  intact past `&`); sign-in is non-blocking (OAuth loopback wait +
  Drive HTTP on a worker thread — closing the tab no longer
  freezes the game); repeat cloud click cancels the in-flight job
  and restarts, and the busy branch repaints dirty scenes.
- **iOS:** single device build, one `HunterStory-ios.zip` (no
  simulator artifact).
- **Pages:** web deploys on tags again (dropped the job-level
  environment blocking tag refs).

## [1.1.0] — 2026-12-13

### Added

- **Save transfer** (Options → Save Transfer):
  - HS1 compressed + checksummed save codes (copy/paste).
  - JSON file export/import, with an import-wipe guard.
- **Google Drive cloud save** via `drive.appdata` (app-private
  storage): web GIS sign-in, desktop loopback + PKCE, mobile
  pasted tokens. Per-platform OAuth client IDs; bundle ID
  `com.servepeak.hunterstory`.
- GitHub Pages auto-publish for the web build.

### Fixed

- White-screen wasm boot failure.
- CI: clippy and rfd/xdg-portal fixes; mobile allocator/clipboard
  gating; pre-commit hook (`.githooks`).

Adopted from `edd3fa1` (v1.0.0): this release carried two squash
commits — the save-transfer feature (`8252521`) plus an iOS build
fix gating clipboard/rfd to desktop OSes (`36072be`, tagged).

## [1.0.0] — 2026-12-13

### Added

- **First public release**: the complete 1:1 SWF→Rust rebuild of
  HunterStory (640×300, byte-identical framebuffer output).
- **CI + packaging + release pipeline**: tag pushes autobuild
  every platform and publish one GitHub Release — macOS
  Intel+ARM, Windows MSVC, Android, iOS (device+simulator at the
  time), and Web (wasm).
  - `tools/build_*.sh` for every platform, `packaging/`
    (macOS/iOS bundles + icons), `android/` manifest + icons,
    `web/` shell, direct sdkmanager paths, iOS deployment-target
    link fix, `macos-15-intel` runner, workspace inheritance.
  - Unified single-file packaging: bare self-contained
    `HunterStory.exe` (no assets folder), `.app` without a
    duplicated embedded pack, `HunterStory.apk`,
    `HunterStory-web.zip`.
- Release tag corrected to semver `v1.0.0` (was the erroneous `v1`).
