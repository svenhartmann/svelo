//! Compiles the Slint UI with bundled translations.
//!
//! Translations live in parts, one per tab (`lang/<lang>/*.po`, entries
//! only, no header), so tabs can be built independently. They are merged
//! into the single file per language that Slint expects, named after this
//! crate (`<out>/lang/<lang>/LC_MESSAGES/svelo-desktop-ui.po`). A msgid
//! must appear in one part only.

use std::fs;
use std::path::{Path, PathBuf};

fn merge_translations(src: &Path, out: &Path) {
    println!("cargo:rerun-if-changed={}", src.display());
    for lang in fs::read_dir(src).expect("lang/ is readable").flatten() {
        if !lang.path().is_dir() {
            continue;
        }
        let code = lang.file_name().to_string_lossy().into_owned();
        let mut parts: Vec<PathBuf> = fs::read_dir(lang.path())
            .expect("language dir is readable")
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "po"))
            .collect();
        parts.sort();
        let mut merged = format!(
            "msgid \"\"\nmsgstr \"\"\n\"Content-Type: text/plain; charset=UTF-8\\n\"\n\"Language: {code}\\n\"\n\"Plural-Forms: nplurals=2; plural=(n != 1);\\n\"\n\n"
        );
        let mut seen = std::collections::BTreeMap::new();
        for part in parts {
            println!("cargo:rerun-if-changed={}", part.display());
            let text = fs::read_to_string(&part).expect("po part is readable");
            check_unique(&text, &part, &mut seen);
            merged.push_str(&text);
            merged.push('\n');
        }
        let dir = out.join(&code).join("LC_MESSAGES");
        fs::create_dir_all(&dir).expect("out dir is writable");
        let file = dir.join("svelo-desktop-ui.po");
        // Slint makes cargo watch this output: rewriting an unchanged file
        // would rebuild the desktop crate on every `cargo build`.
        if fs::read_to_string(&file).ok().as_deref() != Some(merged.as_str()) {
            fs::write(file, merged).expect("po is writable");
        }
    }
}

/// Fail the build when two parts define the same (context, msgid): gettext
/// would keep only one, silently. Shared words belong in `core.po`.
fn check_unique(text: &str, part: &Path, seen: &mut std::collections::BTreeMap<String, PathBuf>) {
    let mut context = String::new();
    for line in text.lines() {
        if let Some(c) = line.strip_prefix("msgctxt ") {
            context = c.to_string();
        } else if let Some(id) = line.strip_prefix("msgid ") {
            let key = format!("{context}\u{4}{id}");
            context.clear();
            if let Some(other) = seen.insert(key, part.to_path_buf()) {
                panic!(
                    "translation {id} is defined in both {} and {}; move it to core.po",
                    other.display(),
                    part.display()
                );
            }
        }
    }
}

/// The widget style of the target platform: Cupertino on macOS, Fluent
/// elsewhere (Windows' own; on Linux the neutral choice, as Cosmic only
/// matches Pop!_OS). `SLINT_STYLE` overrides it.
fn style() -> String {
    println!("cargo:rerun-if-env-changed=SLINT_STYLE");
    if let Ok(style) = std::env::var("SLINT_STYLE") {
        return style;
    }
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => "cupertino".into(),
        _ => "fluent".into(),
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_UI_LIVE");
    if std::env::var_os("CARGO_FEATURE_UI_LIVE").is_some() {
        // The compiler runs in this process and picks live preview from this
        // variable (i-slint-compiler-1.18.1/generator/rust.rs:177).
        // SAFETY: the build script is single-threaded at this point.
        unsafe { std::env::set_var("SLINT_LIVE_PREVIEW", "1") };
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("lang");
    merge_translations(Path::new("lang"), &out);
    let ui_style = style();
    let debug_info = std::env::var("PROFILE").as_deref() == Ok("debug");
    // Windows MSVC gives the main thread only a 1 MiB stack; compiling the
    // full Slint UI tree needs more recursion headroom (STATUS_STACK_OVERFLOW).
    const SLINT_COMPILER_STACK_BYTES: usize = 16 * 1024 * 1024;
    std::thread::Builder::new()
        .name("slint-compile".into())
        .stack_size(SLINT_COMPILER_STACK_BYTES)
        .spawn(move || {
            let config = slint_build::CompilerConfiguration::new()
                .with_style(ui_style)
                .with_bundled_translations(out)
                .with_default_translation_context(slint_build::DefaultTranslationContext::None)
                // Element ids and types for the testing backend's element search
                // (`src/app_check.rs`); debug builds only, so release stays lean.
                .with_debug_info(debug_info);
            slint_build::compile_with_config("ui/app.slint", config)
                .expect("ui/app.slint compiles");
        })
        .expect("spawn slint-compile thread")
        .join()
        .expect("slint-compile thread panicked");
}
