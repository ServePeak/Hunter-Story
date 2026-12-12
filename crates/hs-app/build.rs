fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(target_os = "ios")]
    {
        for fw in [
            "Metal",
            "MetalKit",
            "QuartzCore",
            "CoreGraphics",
            "UIKit",
            "Foundation",
        ] {
            println!("cargo:rustc-link-lib=framework={fw}");
        }
    }
    // cont790: embed assets/icon.png-derived hunterstory.ico as the Windows
    // exe icon. windres (mingw-w64) compiles a one-line .rc; failure is
    // non-fatal (icon is cosmetic) but logged.
    #[cfg(windows)]
    embed_icon_windows();
}

#[cfg(windows)]
fn embed_icon_windows() {
    use std::process::Command;
    let out_dir = std::env::var("OUT_DIR").unwrap();
    let rc = format!("{out_dir}/hsicon.rc");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    std::fs::write(&rc, format!("1 ICON \"{manifest_dir}/hunterstory.ico\"\n")).ok();
    let obj = format!("{out_dir}/hsicon.o");
    let target = std::env::var("TARGET").unwrap_or_default();
    let windres = if target.contains("windows-gnu") {
        "x86_64-w64-mingw32-windres"
    } else {
        "windres"
    };
    let st = Command::new(windres)
        .args(["-O", "coff", "-o", &obj, &rc])
        .status();
    match st {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg={obj}");
        }
        other => println!("cargo:warning=windres icon embed failed: {other:?}"),
    }
    println!("cargo:rerun-if-changed=hunterstory.ico");
}
