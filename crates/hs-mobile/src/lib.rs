//! Mobile cdylib shim: Android (NativeActivity) + iOS static linking both
//! enter through hs-app. Android looks up `android_main` in the .so by name.
pub use hs_app::*;
