fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(target_os = "ios")]
    {
        for fw in ["Metal", "MetalKit", "QuartzCore", "CoreGraphics", "UIKit", "Foundation"] {
            println!("cargo:rustc-link-lib=framework={fw}");
        }
    }
}
