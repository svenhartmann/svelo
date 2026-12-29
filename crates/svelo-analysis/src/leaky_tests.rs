use crate::leaky::leaky_encapsulation;
use crate::tests_helpers::graph;
use svelo_core::{Graph, Ref, Visibility};

fn vis(file: &str, exported: &[&str], crate_internal: &[&str], internal: &[&str]) -> Visibility {
    Visibility {
        file: file.to_string(),
        exported: exported.iter().map(|s| s.to_string()).collect(),
        crate_internal: crate_internal.iter().map(|s| s.to_string()).collect(),
        internal: internal.iter().map(|s| s.to_string()).collect(),
    }
}

fn rust_edge(from: &str, to: &str, raw: &str) -> Graph {
    let mut g = graph(&[from, to], &[(from, to)]);
    g.edges[0].refs.push(Ref {
        file: from.to_string(),
        line: 10,
        raw: raw.to_string(),
    });
    g
}

fn leaked_symbols(g: &Graph, visibility: &[Visibility]) -> Vec<String> {
    leaky_encapsulation(g, visibility)
        .into_iter()
        .map(|l| l.symbol)
        .collect()
}

// SPEC: R2
#[test]
fn same_crate_crate_internal_overrides_same_named_file_private() {
    let target = vis(
        "svelo-flow-rust/src/walk.rs",
        &[],
        &["name"],
        &["name", "secret"],
    );

    let same_clean = rust_edge(
        "svelo-flow-rust/src/walker.rs",
        "svelo-flow-rust/src/walk.rs",
        "use crate::walk::name;",
    );
    assert!(
        leaked_symbols(&same_clean, std::slice::from_ref(&target)).is_empty(),
        "pub(super) fn name in crate_internal must override same-named file_private on same-crate edge"
    );

    let same_mixed = rust_edge(
        "svelo-flow-rust/src/walker.rs",
        "svelo-flow-rust/src/walk.rs",
        "use crate::walk::{name, secret};",
    );
    assert_eq!(
        leaked_symbols(&same_mixed, std::slice::from_ref(&target)),
        ["secret"]
    );

    let cross = rust_edge(
        "svelo-cli/src/main.rs",
        "svelo-flow-rust/src/walk.rs",
        "use svelo_flow_rust::walk::name;",
    );
    assert_eq!(leaked_symbols(&cross, &[target]), ["name"]);
}

// SPEC: R2
#[test]
fn same_crate_pub_super_inline_path_overrides_file_private_while_cross_crate_leaks() {
    let target = vis(
        "crates/app/src/walk.rs",
        &[],
        &["name"],
        &["name", "hidden"],
    );

    let intra_ok = rust_edge(
        "crates/app/src/run.rs",
        "crates/app/src/walk.rs",
        "let s = crate::walk::name(&item);",
    );
    assert!(
        leaked_symbols(&intra_ok, std::slice::from_ref(&target)).is_empty(),
        "same-crate inline call to pub(super) symbol must not leak"
    );

    let intra_leak = rust_edge(
        "crates/app/src/run.rs",
        "crates/app/src/walk.rs",
        "let s = crate::walk::hidden(&item);",
    );
    assert_eq!(
        leaked_symbols(&intra_leak, std::slice::from_ref(&target)),
        ["hidden"]
    );

    let cross = rust_edge(
        "crates/other/src/run.rs",
        "crates/app/src/walk.rs",
        "let s = app::walk::name(&item);",
    );
    assert_eq!(leaked_symbols(&cross, &[target]), ["name"]);
}

// SPEC: R2
#[test]
fn rust_use_leading_target_module_segments_do_not_match_file_private() {
    let kpi_vis = vis("svelo-engine/src/kpi.rs", &["foo"], &[], &["kpi", "secret"]);
    for raw in [
        "use crate::kpi;",
        "use crate::kpi as k;",
        "use crate::kpi::foo;",
        "use crate::kpi::{self, foo};",
    ] {
        let g = rust_edge("svelo-engine/src/report.rs", "svelo-engine/src/kpi.rs", raw);
        assert!(
            leaked_symbols(&g, std::slice::from_ref(&kpi_vis)).is_empty(),
            "leading target module segment must not leak for `{raw}`"
        );
    }

    let kpi_secret = rust_edge(
        "svelo-engine/src/report.rs",
        "svelo-engine/src/kpi.rs",
        "use crate::kpi::secret;",
    );
    assert_eq!(leaked_symbols(&kpi_secret, &[kpi_vis]), ["secret"]);

    let view_vis = vis(
        "svelo-report/src/rich/view.rs",
        &["Rich"],
        &[],
        &["rich", "view", "secret_row"],
    );
    let view_clean = rust_edge(
        "svelo-report/src/lib.rs",
        "svelo-report/src/rich/view.rs",
        "use super::rich::view::Rich;",
    );
    assert!(
        leaked_symbols(&view_clean, std::slice::from_ref(&view_vis)).is_empty(),
        "leading nested module segments `rich` and `view` must not leak"
    );

    let view_leak = rust_edge(
        "svelo-report/src/lib.rs",
        "svelo-report/src/rich/view.rs",
        "use super::rich::view::secret_row;",
    );
    assert_eq!(leaked_symbols(&view_leak, &[view_vis]), ["secret_row"]);
}

// SPEC: R2
#[test]
fn rust_inline_and_mod_rs_leading_module_segments_do_not_match_file_private() {
    let kpi_vis = vis(
        "svelo-engine/src/kpi.rs",
        &["foo"],
        &["internal_kpi"],
        &["kpi", "secret"],
    );
    let inline_clean = rust_edge(
        "svelo-engine/src/report.rs",
        "svelo-engine/src/kpi.rs",
        "let x = crate::kpi::foo();",
    );
    assert!(
        leaked_symbols(&inline_clean, std::slice::from_ref(&kpi_vis)).is_empty(),
        "inline leading module segment `kpi` must not match target.file_private"
    );

    let inline_leak = rust_edge(
        "svelo-engine/src/report.rs",
        "svelo-engine/src/kpi.rs",
        "let x = crate::kpi::secret();",
    );
    assert_eq!(
        leaked_symbols(&inline_leak, std::slice::from_ref(&kpi_vis)),
        ["secret"]
    );

    let cross_clean = rust_edge(
        "svelo-cli/src/main.rs",
        "svelo-engine/src/kpi.rs",
        "let x = svelo_engine::kpi::foo();",
    );
    assert!(leaked_symbols(&cross_clean, std::slice::from_ref(&kpi_vis)).is_empty());

    let cross_leak = rust_edge(
        "svelo-cli/src/main.rs",
        "svelo-engine/src/kpi.rs",
        "let x = svelo_engine::kpi::internal_kpi();",
    );
    assert_eq!(leaked_symbols(&cross_leak, &[kpi_vis]), ["internal_kpi"]);

    let mod_vis = vis(
        "svelo-report/src/rich/mod.rs",
        &["Rich"],
        &[],
        &["rich", "secret"],
    );
    let mod_clean = rust_edge(
        "svelo-report/src/lib.rs",
        "svelo-report/src/rich/mod.rs",
        "use crate::rich::Rich;",
    );
    assert!(leaked_symbols(&mod_clean, std::slice::from_ref(&mod_vis)).is_empty());

    let mod_leak = rust_edge(
        "svelo-report/src/lib.rs",
        "svelo-report/src/rich/mod.rs",
        "use crate::rich::secret;",
    );
    assert_eq!(leaked_symbols(&mod_leak, &[mod_vis]), ["secret"]);
}

// SPEC: R2
#[test]
fn rust_multi_branch_use_group_scopes_symbols_to_target_branch() {
    let target = vis(
        "svelo-services/src/service_communications.rs",
        &["Token", "lex"],
        &[],
        &[
            "deployment",
            "Deployment",
            "service_deployments",
            "internal_lex",
        ],
    );

    let clean = rust_edge(
        "svelo-services/src/lib.rs",
        "svelo-services/src/service_communications.rs",
        "use super::{service_communications::{Token, lex}, service_deployments::{self as deployment, Deployment}};",
    );
    assert!(
        leaked_symbols(&clean, std::slice::from_ref(&target)).is_empty(),
        "sibling branch symbols must not match target file_private"
    );

    let leaky = rust_edge(
        "svelo-services/src/lib.rs",
        "svelo-services/src/service_communications.rs",
        "use super::{service_communications::{Token, internal_lex}, service_deployments::{self as deployment, Deployment}};",
    );
    assert_eq!(leaked_symbols(&leaky, &[target]), ["internal_lex"]);
}

// SPEC: R2
#[test]
fn rust_multiline_formatted_use_group_scopes_nested_branches() {
    let target = vis(
        "svelo-services/src/service_communications.rs",
        &["Token", "lex"],
        &[],
        &["deployment", "Deployment", "secret_token"],
    );

    let formatted_clean = rust_edge(
        "svelo-services/src/lib.rs",
        "svelo-services/src/service_communications.rs",
        "pub use super::{\n    service_communications::{Token, lex},\n    service_deployments::{self as deployment, Deployment},\n};",
    );
    assert!(
        leaked_symbols(&formatted_clean, std::slice::from_ref(&target)).is_empty(),
        "rustfmt multi-line use group must ignore sibling branches"
    );

    let second_branch_clean = rust_edge(
        "svelo-services/src/lib.rs",
        "svelo-services/src/service_communications.rs",
        "use super::{service_deployments::{self as deployment, Deployment}, service_communications::{Token, lex}};",
    );
    assert!(
        leaked_symbols(&second_branch_clean, std::slice::from_ref(&target)).is_empty(),
        "target in second branch must ignore first branch symbols"
    );

    let single_item_leak = rust_edge(
        "svelo-services/src/lib.rs",
        "svelo-services/src/service_communications.rs",
        "use super::{service_communications::secret_token, service_deployments::{self as deployment, Deployment}};",
    );
    assert_eq!(
        leaked_symbols(&single_item_leak, std::slice::from_ref(&target)),
        ["secret_token"]
    );

    let second_branch_leak = rust_edge(
        "svelo-services/src/lib.rs",
        "svelo-services/src/service_communications.rs",
        "use super::{service_deployments::{self as deployment, Deployment}, service_communications::{Token, secret_token}};",
    );
    assert_eq!(
        leaked_symbols(&second_branch_leak, &[target]),
        ["secret_token"]
    );
}

// SPEC: R2
#[test]
fn rust_multi_path_inline_arc_and_box_new_do_not_leak_into_target() {
    let ui_flow_vis = vis(
        "svelo-engine/src/ui_flow.rs",
        &["analyze_with"],
        &["crate_only"],
        &["new", "ui_flow", "secret"],
    );
    let arc_clean = rust_edge(
        "svelo-desktop/src/flow_ui.rs",
        "svelo-engine/src/ui_flow.rs",
        "let res = Arc::new(svelo_engine::ui_flow::analyze_with(&ctx)?);",
    );
    assert!(
        leaked_symbols(&arc_clean, std::slice::from_ref(&ui_flow_vis)).is_empty(),
        "Arc::new must not match target `new` on multi-path inline line"
    );

    let arc_secret = rust_edge(
        "svelo-desktop/src/flow_ui.rs",
        "svelo-engine/src/ui_flow.rs",
        "let res = Arc::new(svelo_engine::ui_flow::secret(&ctx)?);",
    );
    assert_eq!(
        leaked_symbols(&arc_secret, std::slice::from_ref(&ui_flow_vis)),
        ["secret"]
    );

    let arc_crate_internal = rust_edge(
        "svelo-desktop/src/flow_ui.rs",
        "svelo-engine/src/ui_flow.rs",
        "let res = Arc::new(svelo_engine::ui_flow::crate_only(&ctx)?);",
    );
    assert_eq!(
        leaked_symbols(&arc_crate_internal, &[ui_flow_vis]),
        ["crate_only"]
    );

    let rust_vis = vis(
        "svelo-extract/src/rust.rs",
        &["RustExtractor"],
        &[],
        &["new", "rust", "parse_private"],
    );
    let box_clean = rust_edge(
        "svelo-extract/src/lib.rs",
        "svelo-extract/src/rust.rs",
        "Box::new(crate::rust::RustExtractor)",
    );
    assert!(
        leaked_symbols(&box_clean, std::slice::from_ref(&rust_vis)).is_empty(),
        "Box::new must not match target `new`"
    );

    let box_leak = rust_edge(
        "svelo-extract/src/lib.rs",
        "svelo-extract/src/rust.rs",
        "Box::new(crate::rust::parse_private())",
    );
    assert_eq!(leaked_symbols(&box_leak, &[rust_vis]), ["parse_private"]);
}

// SPEC: R2
#[test]
fn rust_multi_path_inline_sibling_module_arg_does_not_leak_into_target() {
    let target = vis(
        "svelo-desktop/src/project_set_ui.rs",
        &["wire"],
        &[],
        &["open", "project_set_ui"],
    );

    let clean_first = rust_edge(
        "svelo-desktop/src/shell_ui.rs",
        "svelo-desktop/src/project_set_ui.rs",
        "project_set_ui::wire(&ui, documents_ui::open);",
    );
    assert!(
        leaked_symbols(&clean_first, std::slice::from_ref(&target)).is_empty(),
        "documents_ui::open must not match project_set_ui's private `open`"
    );

    let clean_second = rust_edge(
        "svelo-desktop/src/shell_ui.rs",
        "svelo-desktop/src/project_set_ui.rs",
        "documents_ui::open(&ui, project_set_ui::wire);",
    );
    assert!(
        leaked_symbols(&clean_second, std::slice::from_ref(&target)).is_empty(),
        "target path in second position must ignore first sibling path"
    );

    let direct_leak = rust_edge(
        "svelo-desktop/src/shell_ui.rs",
        "svelo-desktop/src/project_set_ui.rs",
        "project_set_ui::open(&ui);",
    );
    assert_eq!(
        leaked_symbols(&direct_leak, std::slice::from_ref(&target)),
        ["open"]
    );

    let multi_leak = rust_edge(
        "svelo-desktop/src/shell_ui.rs",
        "svelo-desktop/src/project_set_ui.rs",
        "project_set_ui::open(&ui, documents_ui::wire);",
    );
    assert_eq!(leaked_symbols(&multi_leak, &[target]), ["open"]);
}

// SPEC: R2
#[test]
fn rust_inline_path_with_multibyte_utf8_and_trailing_comment_scopes_cleanly() {
    let target = vis(
        "svelo-desktop/src/project_set_ui.rs",
        &["wire"],
        &[],
        &["open", "secret"],
    );

    let clean = rust_edge(
        "svelo-desktop/src/shell_ui.rs",
        "svelo-desktop/src/project_set_ui.rs",
        "project_set_ui::wire(\"€🦀\", documents_ui::open); // äöü",
    );
    assert!(
        leaked_symbols(&clean, std::slice::from_ref(&target)).is_empty(),
        "sibling path after multi-byte UTF-8 literal must not leak"
    );

    let leaky = rust_edge(
        "svelo-desktop/src/shell_ui.rs",
        "svelo-desktop/src/project_set_ui.rs",
        "project_set_ui::secret(\"€🦀\", documents_ui::open); // äöü",
    );
    assert_eq!(leaked_symbols(&leaky, &[target]), ["secret"]);
}
