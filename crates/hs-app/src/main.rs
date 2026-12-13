//! Desktop binary entry: thin wrapper over hs-app lib (cont686: shells merged;
//! this file previously duplicated the entire ~600-line shell).
//!
//! `#![windows_subsystem = "windows"]` makes the MSVC/GNU Windows builds
//! GUI-subsystem apps: launching HunterStory.exe from Explorer shows no
//! console window (the previous console-subsystem build left a terminal
//! attached). stdout/stderr still work when launched from a terminal that
//! already has a console (HS_PROFILE / HS_TRANSFER_TEST harness output),
//! they are just not allocated a fresh console window by the loader.
#![windows_subsystem = "windows"]

fn main() {
    if std::env::var_os("HS_TRANSFER_TEST").is_some() {
        std::process::exit(hs_app::transfer_test_main());
    }
    hs_app::run();
}
