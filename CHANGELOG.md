# Changelog

All notable changes to HunterStory are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
versions follow [Semantic Versioning](https://semver.org/).

This file is the source of truth for GitHub Release notes: the
release workflow extracts the section matching the pushed tag and
publishes it as the release body. **Add a new section at the top
(in the same commit as the release) before tagging.**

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
