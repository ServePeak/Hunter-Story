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
    // Embed the current app icon (hunterstory.ico, derived from
    // assets/icon.png) as the Windows exe icon, plus a version resource.
    // mingw runners use windres with the PNG-compressed .ico; MSVC runners
    // have no windres, so fall back to rc.exe (Windows SDK) with the
    // BMP-based hunterstory-bmp.ico (rc.exe cannot compile PNG entries).
    // Failure is non-fatal (icon is cosmetic) but logged.
    // Gate on TARGET, not cfg(windows): cfgs in a build script key on the
    // HOST, so `#[cfg(windows)]` silently disabled the icon embed for
    // macOS/Linux -> windows-gnu cross builds (exe shipped with no .rsrc).
    let target_env = std::env::var("TARGET").unwrap_or_default();
    if target_env.contains("windows") {
        embed_icon_windows();
    }
    // GUI subsystem at link level as well (belt-and-braces with the
    // #![windows_subsystem] attribute in src/main.rs): no console window.
    // MSVC only: `-SUBSYSTEM:WINDOWS` is MSVC-linker syntax; the GNU
    // driver rejects it (verified: unrecognized option breaks the link),
    // and GNU builds already get the GUI subsystem from the attribute.
    if target_env.contains("windows-msvc") {
        println!("cargo:rustc-link-arg=-SUBSYSTEM:WINDOWS");
    }
}

fn embed_icon_windows() {
    use std::process::Command;
    let out_dir = std::env::var("OUT_DIR").unwrap();
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let target = std::env::var("TARGET").unwrap_or_default();
    let rc = format!("{out_dir}/hsicon.rc");
    let body = if target.contains("windows-gnu") {
        format!("1 ICON \"{manifest_dir}/hunterstory.ico\"\n")
    } else {
        format!("1 ICON \"{manifest_dir}/hunterstory-bmp.ico\"\n")
    };
    let version = r#"
#include <windows.h>
VS_VERSION_INFO VERSIONINFO
FILEVERSION 1,2,0,0
PRODUCTVERSION 1,2,0,0
FILEOS VOS__WINDOWS32
FILETYPE VFT_APP
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "ServePeak"
            VALUE "FileDescription", "HunterStory"
            VALUE "FileVersion", "1.2.0.0"
            VALUE "InternalName", "HunterStory"
            VALUE "OriginalFilename", "HunterStory.exe"
            VALUE "ProductName", "HunterStory"
            VALUE "ProductVersion", "1.2.0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#;
    std::fs::write(&rc, format!("{body}{version}")).ok();
    let obj = format!("{out_dir}/hsicon.res");
    let obj_coff = format!("{out_dir}/hsicon.o");
    let is_gnu = target.contains("windows-gnu");
    let tool = if is_gnu {
        if target.contains("windows-gnu") {
            "x86_64-w64-mingw32-windres"
        } else {
            "windres"
        }
    } else {
        "rc.exe"
    };
    let st = if is_gnu {
        Command::new(tool)
            .args(["-O", "coff", "-o", &obj_coff, &rc])
            .status()
    } else {
        Command::new(tool)
            .args(["/nologo", "/fo", &obj, &rc])
            .status()
    };
    match st {
        Ok(s) if s.success() => {
            println!(
                "cargo:rustc-link-arg={}",
                if is_gnu { &obj_coff } else { &obj }
            );
        }
        other => println!("cargo:warning=windres/rc icon embed failed: {other:?}"),
    }
    println!("cargo:rerun-if-changed=hunterstory.ico");
    println!("cargo:rerun-if-changed=hunterstory-bmp.ico");
}
