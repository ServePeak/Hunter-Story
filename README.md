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
