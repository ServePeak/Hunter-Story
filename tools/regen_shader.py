#!/usr/bin/env python3
"""Regenerate assets/blit.ir.postcard from the SHADER WGSL in
crates/hs-app/src/lib.rs (round 8: precompiled Naga IR, no WGSL parser
in shipped binaries).

Uses a throwaway cargo project pinned to naga 24 (the version the
vendored wgpu 24 deserializes with) built under /tmp. Bump together
with the wgpu vendor copy on upgrades.
"""
import pathlib, re, subprocess, sys, tempfile, os
ROOT = pathlib.Path(__file__).resolve().parent.parent
src = (ROOT / "crates/hs-app/src/lib.rs").read_text()
m = re.search(r"const SHADER: &str = r#\"(.*?)\"#;", src, re.S)
assert m, "SHADER not found"
wgsl = m.group(1)
tmp = pathlib.Path(tempfile.mkdtemp(prefix="hsshader-"))
(tmp / "Cargo.toml").write_text('''[package]
name = "hsshader"
version = "0.1.0"
edition = "2021"
[dependencies]
naga = { version = "24", features = ["wgsl-in", "serialize"] }
postcard = { version = "1", features = ["alloc"] }
[profile.release]
panic = "abort"
''')
(tmp / "src").mkdir()
(tmp / "src/main.rs").write_text('''fn main() {
    let a: Vec<String> = std::env::args().collect();
    let s = std::fs::read_to_string(&a[1]).unwrap();
    let module = naga::front::wgsl::parse_str(&s).expect("wgsl parse");
    let mut v = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::default());
    v.validate(&module).expect("validate");
    let b = postcard::to_allocvec(&module).expect("postcard");
    std::fs::write(&a[2], &b).unwrap();
    eprintln!("ir: {} bytes", b.len());
}
''')
wgsl_p = tmp / "blit.wgsl"; wgsl_p.write_text(wgsl)
out = ROOT / "assets/blit.ir.postcard"
env = {**os.environ, "CARGO_NET_OFFLINE": "true"}
r = subprocess.run(["cargo", "run", "--release", "-q", "--", str(wgsl_p), str(out)],
                   cwd=tmp, env=env, capture_output=True, text=True)
print((r.stderr or r.stdout).strip())
if r.returncode != 0:
    sys.exit(1)
print(f"wrote {out} ({out.stat().st_size} B)")
