# Building

```bash
cargo build --release            # macOS/Linux desktop (HunterStory)
cargo test --release             # 105 tests
cargo run --release -p hs-render --example profile_bench   # benchmarks
cargo run --release -p hs-render --example profile_ab -- panels  # paired A/B
```
Cross-targets (linker names must be on `PATH`; see
`.cargo/config.toml` comments for env overrides):

```bash
cargo build --release -p hs-app --target x86_64-pc-windows-gnu   # Windows .exe
cargo build --release -p hs-mobile --target aarch64-linux-android # Android .so
cargo build --profile wasm-release -p hs-web --target wasm32-unknown-unknown  # Web wasm
cargo check -p hs-app --target aarch64-apple-ios                 # iOS (check only)
```
## Packaged builds

Packaged builds (all six platforms) are scripted in `tools/build_*.sh`:

```bash
tools/build_macos.sh [x86_64|aarch64-apple-darwin]   # HunterStory.app
tools/build_windows.sh                               # single self-contained .exe (GNU)
tools/build_apk.sh                                   # debug-signed .apk (aarch64)
tools/build_web.sh                                   # dist/ wasm bundle
tools/build_ios.sh                               # unsigned iOS device Payload zip (needs Xcode)
```
See [`DEVELOPMENT.md`](DEVELOPMENT.md) for benchmarks/PGO and asset regeneration.
