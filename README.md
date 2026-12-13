# HunterStory — Rust rebuild

A byte-exact 1:1 rebuild of the Flash AS2 game `hunterstory.swf`
(640×300 stage, 30 fps, AVM1) in Rust: deterministic fixed-step sim,
CPU software renderer producing identical framebuffer bytes, and
winit/wgpu + wasm + Android shells over the shared core.

## Status

- **105 tests green**, 25 reference frame hashes byte-identical
  through every optimization round (see `docs/FINDING_LEDGER.md`,
  cont1–956 — the canonical decision record).
- Ships for macOS (Intel+ARM), Windows, Android, Web, and iOS (CI link via Xcode on GitHub runners; local link still needs Xcode).
- Performance: menu/combat renders ~1–2 ms on a 2018 laptop CPU,
  sim tick ~0.1 µs, idle = 0 renders/s (render gating), resident
  ~65–100 MiB. See `docs/HANDOFF_DEEP_RESEARCH.md` for the full
  measured history and remaining gated items.

## Building

```bash
cargo build --release            # macOS/Linux desktop (hs-app)
cargo test --release             # 105 tests
cargo run --release -p hs-render --example profile_bench   # benchmarks
cargo run --release -p hs-render --example profile_ab -- panels  # paired A/B
```
PGO (profile-guided) builds: `tools/build_pgo.sh [target]` runs the
instrument → train → merge → rebuild cycle (needs
`rustup component add llvm-tools` for a version-matched
`llvm-profdata`). Measured ~7% median faster (badges −20%, static
−8%, combat −9%) with identical framebuffer bytes; see
`docs/FINDING_LEDGER.md` cont952.

Cross-targets (linker names must be on `PATH`; see
`.cargo/config.toml` comments for env overrides):

```bash
cargo build --release -p hs-app --target x86_64-pc-windows-gnu   # Windows .exe
cargo build --release -p hs-mobile --target aarch64-linux-android # Android .so
cargo build --release -p hs-web --target wasm32-unknown-unknown  # Web wasm
cargo check -p hs-app --target aarch64-apple-ios                 # iOS (check only)
```

Packaged builds (all six platforms) are scripted in `tools/build_*.sh`:

```bash
tools/build_macos.sh [x86_64|aarch64-apple-darwin]   # HunterStory.app
tools/build_windows.sh                               # single self-contained .exe (GNU)
tools/build_apk.sh                                   # debug-signed .apk (aarch64)
tools/build_web.sh                                   # dist/ wasm bundle
tools/build_ios.sh [device|sim]                      # unsigned Payload zip (needs Xcode)
```

## Releases (CI autobuild)

Pushing a `v*` tag builds every platform on GitHub Actions and attaches
all of them to a single GitHub Release:

```bash
git tag v1.0.1 && git push origin v1.0.1
```

Every platform ships exactly one self-contained file (the asset pack is
compiled into each binary via `include_bytes!`):

| Artifact | Job | Notes |
|---|---|---|
| `HunterStory-macOS-intel.zip` / `-arm.zip` | `macos-15-intel` / `macos-latest` | ad-hoc codesigned `.app` (zip = the bundle folder) |
| `hs-app.exe` | `windows-latest` (MSVC) | single exe, no assets folder |
| `HunterStory.apk` | `ubuntu-latest` | debug-signed sideload APK (aarch64) |
| `HunterStory-ios-device.zip` / `-sim.zip` | `macos-latest` | unsigned Payload zip; re-sign with your team for a device |
| `HunterStory-web.zip` | `ubuntu-latest` | the one multi-file bundle (html+js+wasm); unzip and serve |

macOS/iOS zips are unavoidable: those platforms' apps are *folders*
(`.app` bundles / `Payload/*.app`), so the zip is the single download.

### Development pre-commit checks

The hook is tracked in `.githooks/` (mirrors CI: fmt + clippy
native/wasm + tests). Activate it once per clone:

```bash
git config core.hooksPath .githooks
```

Bypass a single commit with `HS_SKIP_PRECOMMIT=1 git commit …`.

### Save transfer (local file / copy-paste code / free cloud)

Your progress lives in `hunterstory_save.json` (desktop/mobile) or
browser `localStorage` (web). To move it between devices, open
**Options → Save transfer** in-game:

- **Export code / Import code** — a single-line `HS1.…` code
  (compressed + checksummed save). Copy it, paste it on any other
  build, import. Truncated/corrupted codes are rejected cleanly.
- **Export file / Import file** — plain `hunterstory_save.json`
  (download / file-picker on web; save dialog on desktop).
- **Cloud upload / download** — free, no server to run: stores the
  `HS1.…` code in the hidden **app-data folder of your own Google
  Drive** (scope `drive.appdata`; invisible in Drive UI, only this
  app can read it). Any Google account works, on every platform.
  One-time setup: create a Google Cloud **OAuth 2.0 Web client**:
  APIs & Services → Credentials → OAuth client ID → Web application,
  enable the Drive API, add your origins/redirects
  (`https://servepeak.github.io` / `http://127.0.0.1` for desktop).
  Then either (a) the publisher sets repo variable
  `HS_GOOGLE_CLIENT_ID` so the web build signs in with one click, or
  (b) each player pastes `GOOGLE_CLIENT <your-client-id>…` as the
  first line via Import code. Desktop then opens your browser for
  loopback + PKCE sign-in; web uses Google Identity Services. On
  Android/iOS paste `GOOGLE_CLIENT <id>` plus a `TOKEN <access-token>`
  (or `REFRESH <token>`) line via Import code. Native shells also
  accept `HS_GOOGLE_CLIENT_ID` / `HS_GOOGLE_ACCESS_TOKEN` /
  `HS_GOOGLE_REFRESH_TOKEN` env vars or a `hunterstory_cloud.json`
  beside the save file. The Drive app-data folder only ever holds
  your `HS1.…` code text.
**iOS** (`678024842729-kat6j21j03ekekihvq5g10nmmmphh14c…`) and
  **Desktop** (`678024842729-dfcbvd3s0hvv4d3h0iu59ntv12hfuvbv…`)
  clients are built into the app as defaults; the **Android**
  client (`678024842729-it3esct4i4rcmdgtcubbo06rv8ak7bna…`) is
  pasted via `GOOGLE_CLIENT` line on Android for now.
    Desktop builds have a built-in Desktop-app client id, so first
  Cloud upload just opens your browser (no setup).
  **iOS/Android clients:** create additional OAuth clients in the
  same Cloud project — iOS: application type **`iOS`**, Bundle ID
  **`com.servepeak.hunterstory`**; Android: application type **`Android`**,
  package name **`com.servepeak.hunterstory`** plus the **SHA-1 fingerprint
  of your signing key** (debug keystore default:
  `BA:E2:B8:22:61:CC:13:C5:B2:4D:12:E7:6C:E5:0C:5B:AA:58:3C:68`).
  Paste that platform's `GOOGLE_CLIENT <id>` + `TOKEN`/`REFRESH` lines
  via Import code on the device — mobile shells have no in-app
  browser sign-in yet.

Importing always replaces the current save (the confirmation line
shows the imported level/mesos afterwards).

### Play in your browser (GitHub Pages)

The Web build is also published to GitHub Pages automatically (see
`.github/workflows/pages.yml`): every `v*` tag and every manual
"Run workflow" rebuilds `dist/` and deploys it to
**https://servepeak.github.io/Hunter-Story/**, so the playable build
always mirrors the latest tagged Release. No action is needed beyond
pushing a tag.

Manual runs (Actions tab → Release → Run workflow) upload the same files
as workflow artifacts without creating a Release. The existing `ci.yml`
(fmt/clippy/tests on every push/PR) is unchanged.

## Repository layout

| Path | Contents |
|---|---|
| `crates/hs-core` | Deterministic 30 Hz `Sim`, `Save`, data tables, monster masks |
| `crates/hs-assets` | `AssetPack`: atlas + manifest + frames + fonts (dense SpriteId table) |
| `crates/hs-render` | CPU renderer to a 640×300 RGBA framebuffer + click zones; `ab_glyph` text |
| `crates/hs-app` | winit + wgpu desktop/Android/iOS shell |
| `crates/hs-web` | wasm-bindgen + canvas2d shell |
| `crates/hs-mobile` | Android/iOS cdylib shim (`pub use hs_app::*`) |
| `assets/pack` | Shipped pack: atlas, 17 frame backgrounds, font subsets |
| `analysis/` | FFDec ground-truth exports (pools/inventory tracked; hunter.xml + sprite/script dumps gitignored, regenerable via `tools/fetch_ffdec.sh`) |
| `tools/` | `pack.py` (atlas), `gen_data.py`, `gen_masks.py`, `fidelity_audit.py`, `fetch_ffdec.sh` |
| `docs/` | `FINDING_LEDGER.md` (parity decisions), two handoff documents |

## Regenerating assets

Asset generation is deterministic (verified byte-identical regen
for the data/mask generators, cont814/815; FFDec dump regen
verified cont917):

```bash
tools/fetch_ffdec.sh        # optional: FFDec toolchain + dumps (gitignored; regenerates analysis/ffdec_*/scripts)
python3 tools/gen_data.py   # -> crates/hs-core/src/data_generated.rs
python3 tools/gen_masks.py  # -> crates/hs-core/src/monster_masks.bin
python3 tools/pack.py       # -> assets/pack/ (needs /tmp/ffdec_frames_svg/*.clean.png)
```

## Fidelity philosophy

Pixel/behaviour parity with the SWF player — including its bugs —
outranks speed. Every optimization in the ledger is gated on
bit-identical framebuffer bytes (25 reference hashes) plus the
full test suite. See `docs/FINDING_LEDGER.md` header and
`docs/HANDOFF_DEEP_RESEARCH.md` §1.

## License

MIT (see `LICENSE`). The game `hunterstory.swf` and derived art
remain subject to their original terms; this repository is a
clean-room behavioral rebuild for preservation/research.
