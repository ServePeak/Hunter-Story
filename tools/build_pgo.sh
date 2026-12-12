#!/bin/sh
# Two-stage PGO build (cont952): instrumented build of profile_bench ->
# train on the deterministic harness -> merge with llvm-profdata ->
# profile-use rebuild of the requested target(s). Measured on this
# machine (macOS x86_64, 6 interleaved rounds): median scenario ratio
# 0.933 vs non-PGO (badges 0.80, static 0.92, combat 0.91, intro 0.91;
# totalstats 1.17 on a ~0.35ms panel). Bit-exact: profile data only
# guides branch layout/inlining, never arithmetic.
#
# Prerequisites: rustup component llvm-tools (ships llvm-profdata
# matching rustc's LLVM; the CLT llvm-profdata is a format version
# behind and rejects the raw profiles).
#
# Usage: tools/build_pgo.sh [cargo-target] [package...]
#   tools/build_pgo.sh                      # native build of workspace default members
#   tools/build_pgo.sh x86_64-pc-windows-gnu -p hs-app
# Training always runs the native harness, so cross targets get
# native-profile-guided codegen (profile data is target-portable for
# the shared crates; target-specific code keeps heuristics).
set -eu

TARGET="${1:-}"
if [ -n "$TARGET" ]; then shift; fi
PKGS="${*:-}"

# Locate the rustc-matching llvm-profdata.
RUSTC_HOST=$(rustc -vV | sed -n 's/^host: //p')
PROFDATA=$(find "$(rustup which --toolchain stable rustc 2>/dev/null | xargs dirname | xargs dirname)/lib/rustlib/${RUSTC_HOST}/bin" -name llvm-profdata 2>/dev/null | head -1)
if [ -z "$PROFDATA" ]; then
  echo "llvm-profdata not found; run: rustup component add llvm-tools" >&2
  exit 1
fi

# HS_NATIVE=1 adds -C target-cpu=native (this-device builds only; the
# resulting binary requires the build host's CPU features).
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/prof"

echo "== stage 1: instrumented harness build"
RUSTFLAGS="-Cprofile-generate=$WORK/prof" \
  CARGO_NET_OFFLINE=true CARGO_TARGET_DIR="$WORK/t1" \
  cargo build --release -p hs-render --example profile_bench 2>&1 | tail -1

echo "== stage 1: training run (deterministic harness, all panels)"
"$WORK/t1/release/examples/profile_bench" pgo-train "$WORK/train.json" 30 >/dev/null 2>&1
"$PROFDATA" merge -sparse "$WORK"/prof/*.profraw -o "$WORK/merged.profdata"
ls -lh "$WORK/merged.profdata"

echo "== stage 2: profile-use build ${TARGET:+--target $TARGET} $PKGS"
NATIVE_FLAG=""
if [ "${HS_NATIVE:-}" = "1" ] && [ -z "$TARGET" ]; then NATIVE_FLAG="-C target-cpu=native"; fi
# shellcheck disable=SC2086
RUSTFLAGS="-Cprofile-use=$WORK/merged.profdata -Ccodegen-units=1 $NATIVE_FLAG" \
  CARGO_NET_OFFLINE=true \
  cargo build --release ${TARGET:+--target "$TARGET"} $PKGS 2>&1 | tail -1
echo "PGO build complete; profile data consumed from $WORK/merged.profdata (cleaned up on exit)"
