# Development

Perf numbers, benchmarks, fidelity policy, asset regeneration, and
the pre-commit hook. (Player-facing build/release/save docs live in
[`BUILDING.md`](BUILDING.md), [`RELEASING.md`](RELEASING.md), and
[`SAVE_TRANSFER.md`](SAVE_TRANSFER.md).)

## Status numbers

- **105 tests green**, 25 reference frame hashes byte-identical
  through every optimization round (canonical history kept locally in the owner's notes).
- Ships for macOS (Intel+ARM), Windows, Android, Web, and iOS (CI link via Xcode on GitHub runners; local link still needs Xcode).
- Performance: menu/combat renders ~1–2 ms on a 2018 laptop CPU,
  sim tick ~0.1 µs, idle = 0 renders/s (render gating), resident
  ~65–100 MiB. Full measured history is kept in the owner's local notes.

## Building (quick reference)

```bash
cargo build --release            # macOS/Linux desktop (HunterStory)
cargo test --release             # 105 tests
cargo run --release -p hs-render --example profile_bench   # benchmarks
cargo run --release -p hs-render --example profile_ab -- panels  # paired A/B
```

PGO (profile-guided) builds: `tools/build_pgo.sh [target]` runs the
instrument → train → merge → rebuild cycle (needs
`rustup component add llvm-tools` for a version-matched
`llvm-profdata`). Measured ~7% median faster (badges −20%, static
−8%, combat −9%) with identical framebuffer bytes.

Cross-targets and packaged builds: see [`BUILDING.md`](BUILDING.md).

## Development pre-commit checks

The hook is tracked in `.githooks/` (mirrors CI: fmt + clippy
native/wasm + tests). Activate it once per clone:

```bash
git config core.hooksPath .githooks
```

Bypass a single commit with `HS_SKIP_PRECOMMIT=1 git commit …`.

## Regenerating assets

Asset generation is deterministic (verified byte-identical regen
for the data/mask generators and the FFDec dump):

```bash
tools/fetch_ffdec.sh        # optional: FFDec toolchain + dumps (gitignored; regenerates analysis/ffdec_*/scripts)
python3 tools/gen_data.py   # -> crates/hs-core/src/data_generated.rs
python3 tools/gen_masks.py  # -> crates/hs-core/src/monster_masks.bin
python3 tools/pack.py       # -> assets/pack/ (needs /tmp/ffdec_frames_svg/*.clean.png)
```

## Fidelity philosophy

Pixel/behaviour parity with the SWF player — including its bugs —
outranks speed. Every optimization is gated on
bit-identical framebuffer bytes (25 reference hashes) plus the
full test suite.
