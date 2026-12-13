//! Desktop binary entry: thin wrapper over hs-app lib (cont686: shells merged;
//! this file previously duplicated the entire ~600-line shell).
fn main() {
    if std::env::var_os("HS_TRANSFER_TEST").is_some() {
        std::process::exit(hs_app::transfer_test_main());
    }
    hs_app::run();
}
