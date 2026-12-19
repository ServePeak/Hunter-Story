# Changelog

All notable changes to HunterStory are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
versions follow [Semantic Versioning](https://semver.org/).

This file is the source of truth for GitHub Release notes: the
release workflow extracts the section matching the pushed tag and
publishes it as the release body. **Add a new section at the top
(in the same commit as the release) before tagging.**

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
