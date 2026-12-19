//! Size of the generated `app.rs`: with `ui-live` Slint emits a thin
//! live-preview shell (about 1 MB), without it the full code (tens of MB).

#[test]
fn generated_app_rs_size_follows_the_ui_live_feature() {
    let bytes = svelo_desktop_ui::APP_RS_BYTES;
    if cfg!(feature = "ui-live") {
        assert!(bytes < 5_000_000, "ui-live app.rs is {bytes} bytes");
    } else {
        assert!(bytes > 20_000_000, "full app.rs is only {bytes} bytes");
    }
}
