//! Types generated from `ui/app.slint` (window, structs, data globals).
//! The desktop app re-exports them as `crate::ui`.

slint::include_modules!();

/// Size of the generated `app.rs`; the `ui_live_check` test asserts on it.
pub const APP_RS_BYTES: usize = include_bytes!(env!("SLINT_INCLUDE_GENERATED")).len();
