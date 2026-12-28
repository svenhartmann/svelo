//! Regression and adversarial tests for Rust visibility extraction (`crate::rust::scan_visibility`).
//! Covers R1 (`#[cfg(test)]` skipping and private inherent `impl` methods on non-exported types).

use crate::rust::scan_visibility;

// SPEC: R1
#[test]
fn cfg_test_block_items_are_skipped_without_leaking_symbols() {
    let source = r##"
#[cfg(test)]
mod tests {
    pub fn pub_helper() {}
    fn helper() {
        let brace = "}";
        let raw = r#"still } inside"#;
        // comment with } brace
        /* nested /* } */ comment */
        let _ = (brace, raw);
    }
    struct Fixture;
    const LIMIT: usize = 7;

    mod inner {
        fn deep_helper() {}
    }
}

#[cfg(test)]
fn standalone_test_fn() {
    let _ = { 1usize };
}

#[allow(dead_code)]
#[cfg(test)]
#[allow(unused)]
mod multi_attr_tests {
    fn hidden_by_cfg() {}
}

pub struct Api;

#[cfg(test)]
impl Api {
    pub fn test_only_api() {}
    fn test_only_priv() {}
}

fn after_cfg_blocks() {}
pub fn after_pub() {}
"##;
    let vis = scan_visibility(source);
    for skipped in [
        "tests",
        "pub_helper",
        "helper",
        "Fixture",
        "LIMIT",
        "inner",
        "deep_helper",
        "standalone_test_fn",
        "multi_attr_tests",
        "hidden_by_cfg",
        "test_only_api",
        "test_only_priv",
    ] {
        assert!(
            !vis.internal.contains(skipped),
            "`#[cfg(test)]` item `{skipped}` leaked into internal: {:?}",
            vis.internal
        );
        assert!(
            !vis.crate_internal.contains(skipped),
            "`#[cfg(test)]` item `{skipped}` leaked into crate_internal: {:?}",
            vis.crate_internal
        );
        assert!(
            !vis.exported.contains(skipped),
            "`#[cfg(test)]` item `{skipped}` leaked into exported: {:?}",
            vis.exported
        );
    }
    assert!(vis.exported.contains("Api"));
    assert!(vis.exported.contains("after_pub"));
    assert!(vis.internal.contains("after_cfg_blocks"));
}

// SPEC: R1
#[test]
fn cfg_test_semicolon_items_do_not_swallow_following_production_code() {
    let source = r#"
#[cfg(test)]
mod external_tests;
fn prod_after_mod() {}

#[cfg(test)]
#[path = "custom_tests.rs"]
mod path_tests;
fn prod_after_path_mod() {}

#[cfg(test)]
use crate::test_helpers::FakeClock;
struct ProdAfterUse;

#[cfg(test)]
const TEST_LIMIT: usize = 42;
pub(crate) fn crate_after_const() {}

#[cfg(test)]
pub use crate::testing::{Alpha, Beta};
pub fn exported_after_pub_use() {}

#[cfg(test)]
type TestAlias = Vec<u8>;
const PROD_CONST: u8 = 1;
"#;
    let vis = scan_visibility(source);
    for skipped in [
        "external_tests",
        "path_tests",
        "FakeClock",
        "TEST_LIMIT",
        "Alpha",
        "Beta",
        "TestAlias",
    ] {
        assert!(
            !vis.internal.contains(skipped)
                && !vis.crate_internal.contains(skipped)
                && !vis.exported.contains(skipped),
            "semicolon `#[cfg(test)]` item `{skipped}` leaked: {vis:?}"
        );
    }
    assert!(vis.internal.contains("prod_after_mod"));
    assert!(vis.internal.contains("prod_after_path_mod"));
    assert!(vis.internal.contains("ProdAfterUse"));
    assert!(vis.internal.contains("PROD_CONST"));
    assert!(vis.crate_internal.contains("crate_after_const"));
    assert!(vis.exported.contains("exported_after_pub_use"));
}

// SPEC: R1
#[test]
fn cfg_test_attribute_lookalikes_do_not_skip_production_items() {
    let source = r#"
#[cfg(not(test))]
fn prod_only_fn() {}

#[cfg(feature = "test")]
fn feature_test_fn() {}

#[cfg(unix)]
fn unix_fn() {}

#[cfg_attr(test, allow(dead_code))]
fn cfg_attr_fn() {}

#[my_cfg(test)]
fn custom_attr_fn() {}

#[cfg(test)]
fn real_cfg_test_fn() {}
"#;
    let vis = scan_visibility(source);
    for kept in [
        "prod_only_fn",
        "feature_test_fn",
        "unix_fn",
        "cfg_attr_fn",
        "custom_attr_fn",
    ] {
        assert!(
            vis.internal.contains(kept),
            "lookalike attribute must not skip `{kept}`: {:?}",
            vis.internal
        );
    }
    assert!(
        !vis.internal.contains("real_cfg_test_fn"),
        "real `#[cfg(test)]` fn must be skipped: {:?}",
        vis.internal
    );
}

// SPEC: R1
#[test]
fn private_inherent_impl_methods_on_private_types_are_not_bare_internal_symbols() {
    let source = r#"
struct Scorer {
    weight: usize,
}

impl Scorer {
    fn new(weight: usize) -> Self {
        Self { weight }
    }

    fn score(&self) -> usize {
        self.weight
    }
}

enum PrivateState {
    Idle,
}

impl PrivateState {
    fn reset(&mut self) {}
}

struct GenericPrivate<T>(T);

impl<T: Clone> GenericPrivate<T>
where
    T: Default,
{
    fn make() -> Self {
        Self(T::default())
    }
}

fn top_level_secret() {}
"#;
    let vis = scan_visibility(source);
    for kept in [
        "Scorer",
        "PrivateState",
        "GenericPrivate",
        "top_level_secret",
    ] {
        assert!(
            vis.internal.contains(kept),
            "top-level private item `{kept}` must stay internal: {:?}",
            vis.internal
        );
    }
    for bare_method in ["new", "score", "reset", "make"] {
        assert!(
            !vis.internal.contains(bare_method),
            "private inherent method `{bare_method}` on non-exported type must not leak as bare internal symbol: {:?}",
            vis.internal
        );
    }
}

// SPEC: R1
#[test]
fn exported_type_inherent_methods_and_all_top_level_visibilities_remain_captured() {
    let source = r#"
pub struct PublicWidget;

impl PublicWidget {
    pub fn open(&self) {}
    pub(crate) fn crate_helper(&self) {}
    fn internal_helper(&self) {}
}

struct LocalOnly;

impl LocalOnly {
    fn new() -> Self {
        Self
    }
}

fn secret() {}
struct PrivStruct;
enum PrivEnum {
    One,
}
const PRIV_CONST: usize = 1;
static PRIV_STATIC: usize = 2;
type PrivType = usize;
trait PrivTrait {
    fn trait_sig(&self);
}

pub(crate) fn k() {}
pub(super) fn s() {}
pub(in crate::rust) fn scoped() {}
"#;
    let vis = scan_visibility(source);
    assert!(vis.exported.contains("PublicWidget"));
    assert!(vis.exported.contains("open"));
    for internal_sym in [
        "internal_helper",
        "LocalOnly",
        "secret",
        "PrivStruct",
        "PrivEnum",
        "PRIV_CONST",
        "PRIV_STATIC",
        "PrivType",
        "PrivTrait",
    ] {
        assert!(
            vis.internal.contains(internal_sym),
            "`{internal_sym}` must remain in visibility.internal: {:?}",
            vis.internal
        );
    }
    for crate_sym in ["crate_helper", "k", "s", "scoped"] {
        assert!(
            vis.crate_internal.contains(crate_sym),
            "`{crate_sym}` must remain in visibility.crate_internal: {:?}",
            vis.crate_internal
        );
        assert!(!vis.internal.contains(crate_sym));
    }
    assert!(
        !vis.internal.contains("new"),
        "private inherent `new` on private `LocalOnly` must not be in internal: {:?}",
        vis.internal
    );
    assert!(!vis.internal.contains("trait_sig"));
}

// SPEC: R1
#[test]
fn multibyte_utf8_at_line_comment_and_token_boundaries_scans_cleanly() {
    let source = concat!(
        "// Überblick € 🦀\n",
        "/* verschachtelt ä /* € */ 🦀 */\n",
        "#[cfg(test)]\n",
        "mod übung_tests {\n",
        "    // Kommentar mit } und 🦀\n",
        "    fn prüf_helfer() {\n",
        "        let preis = \"100 € } 🦀\";\n",
        "        let roh = r#\"ä € } 🦀\"#;\n",
        "        let _ = (preis, roh);\n",
        "    }\n",
        "}\n",
        "#[cfg(test)]\n",
        "mod externe_übung; // Ende 🦀\n",
        "struct Zähler; // ä\n",
        "impl Zähler {\n",
        "    fn new() -> Self { Self } // €\n",
        "}\n",
        "fn echt_privat() {} // ä € 🦀\n",
        "pub(crate) fn kiste_intern() {} // 🦀\n",
    );
    let vis = scan_visibility(source);
    for skipped in ["übung_tests", "prüf_helfer", "externe_übung", "new"] {
        assert!(
            !vis.internal.contains(skipped)
                && !vis.crate_internal.contains(skipped)
                && !vis.exported.contains(skipped),
            "UTF-8 boundary test leaked `{skipped}`: {vis:?}"
        );
    }
    assert!(vis.internal.contains("Zähler"));
    assert!(vis.internal.contains("echt_privat"));
    assert!(vis.crate_internal.contains("kiste_intern"));
}

// SPEC: R1
#[test]
fn large_repeated_and_nested_cfg_test_and_impl_inputs_scan_linearly() {
    let mut repeated_semi = String::with_capacity(20_000 * 24 + 32);
    for _ in 0..20_000 {
        repeated_semi.push_str("#[cfg(test)] mod t;\n");
    }
    repeated_semi.push_str("fn prod_tail() {}\n");
    let vis_semi = scan_visibility(&repeated_semi);
    assert!(!vis_semi.crate_internal.contains("t"));
    assert!(!vis_semi.internal.contains("t"));
    assert!(vis_semi.internal.contains("prod_tail"));

    let mut repeated_block = String::with_capacity(20_000 * 32 + 32);
    for _ in 0..20_000 {
        repeated_block.push_str("#[cfg(test)] fn f() { let _ = 1; }\n");
    }
    repeated_block.push_str("pub fn pub_tail() {}\n");
    let vis_block = scan_visibility(&repeated_block);
    assert!(!vis_block.internal.contains("f"));
    assert!(vis_block.exported.contains("pub_tail"));

    let deep_cfg = format!(
        "#[cfg(test)] mod deep {{{}}} fn after_deep() {{}}",
        "{".repeat(2_000) + &"}".repeat(2_000)
    );
    let vis_deep = scan_visibility(&deep_cfg);
    assert!(!vis_deep.crate_internal.contains("deep"));
    assert!(vis_deep.internal.contains("after_deep"));

    let mut repeated_impl = String::from("struct P;\n");
    for _ in 0..20_000 {
        repeated_impl.push_str("impl P { fn new() {} }\n");
    }
    let vis_impl = scan_visibility(&repeated_impl);
    assert!(vis_impl.internal.contains("P"));
    assert!(!vis_impl.internal.contains("new"));

    let unbalanced = format!(
        "struct U; impl<{} fn tail_after_unbalanced() {{}}",
        "A<".repeat(5_000)
    );
    let _ = scan_visibility(&unbalanced);
    let long_name = "x".repeat(20_000);
    let long_src = format!(
        "#[cfg(test)] fn {long_name}_t() {{}}\nstruct {long_name};\nimpl {long_name} {{ fn new() {{}} }}\n"
    );
    let vis_long = scan_visibility(&long_src);
    assert!(vis_long.internal.contains(&long_name));
    assert!(!vis_long.internal.contains("new"));
    assert!(!vis_long.internal.contains(&format!("{long_name}_t")));
}
