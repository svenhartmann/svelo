//! Windows: link the app icon into the .exe (Explorer, pinned taskbar entry).
//! `assets/icon.res` comes from `assets/make_icon_res.py`; link.exe and
//! lld-link take a `.res` file as input, so no resource compiler is needed.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.res");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let res = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon.res");
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}
