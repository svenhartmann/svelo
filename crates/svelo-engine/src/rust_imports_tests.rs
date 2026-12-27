//! Kept apart so the resolver itself never depends on the pipeline that calls it.
use crate::pipeline::build_graph;
use svelo_core::Config;

fn graph(files: &[(&str, &str)]) -> (svelo_core::Graph, Vec<String>) {
    let root = tempfile::tempdir().unwrap();
    for (name, source) in files {
        let path = root.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, source).unwrap();
    }
    let sources = svelo_extract::walk(root.path(), &[]).unwrap();
    build_graph(root.path(), &sources, &Config::default()).unwrap()
}
fn linked(graph: &svelo_core::Graph, from: &str, to: &str) -> bool {
    graph.edges.iter().any(|edge| {
        graph.node_name(edge.from) == Some(from) && graph.node_name(edge.to) == Some(to)
    })
}
fn edge_lines(graph: &svelo_core::Graph, from: &str, to: &str) -> Vec<u32> {
    let mut lines: Vec<u32> = graph
        .edges
        .iter()
        .filter(|edge| {
            graph.node_name(edge.from) == Some(from) && graph.node_name(edge.to) == Some(to)
        })
        .flat_map(|edge| edge.refs.iter().map(|r| r.line))
        .collect();
    lines.sort_unstable();
    lines
}
#[test]
fn bare_paths_resolve_in_the_current_module_since_edition_2018() {
    // Default source_roots strip `src/`, so nodes are named `lib.rs`, `kinds.rs`, …
    let (g, warnings) = graph(&[
        (
            "src/lib.rs",
            "mod inner; mod kinds; mod nested; pub use kinds::Kind;",
        ),
        ("src/inner.rs", "pub struct Deep;"),
        (
            "src/kinds.rs",
            "pub enum Kind { A, B }\nuse Kind::*;\nfn f(_: Kind) {}",
        ),
        (
            "src/nested.rs",
            "mod inner;\nuse inner::Deep;\nuse std::fmt;\nuse serde::Serialize;\npub struct Outer;",
        ),
        ("src/nested/inner.rs", "pub struct Deep;"),
    ]);
    assert!(warnings.is_empty(), "{warnings:?}");
    // `use Kind::*` names the enum in its own file, not the crate root's re-export.
    assert!(!linked(&g, "kinds.rs", "lib.rs"));
    // `use inner::Deep` inside `nested` names nested's child, not the root's `inner`.
    assert!(linked(&g, "nested.rs", "nested/inner.rs"));
    assert!(!linked(&g, "nested.rs", "inner.rs"));
    // External crates never fall back to a local file.
    assert!(!linked(&g, "nested.rs", "lib.rs"));
}
#[test]
fn declared_workspace_crates_link_to_the_defining_file() {
    let (g, warnings) = graph(&[
        ("core/Cargo.toml", "[package]\nname = \"app-core\"\n"),
        (
            "core/src/lib.rs",
            "pub mod model; pub use model::Thing; pub use model::Thing as Renamed;",
        ),
        ("core/src/model.rs", "pub struct Thing; pub struct Other;"),
        (
            "cli/Cargo.toml",
            "[package]\nname = \"app-cli\"\n[dependencies]\napp-core = { path = \"../core\" }\n",
        ),
        ("cli/src/lib.rs", "mod a; mod b; mod c;"),
        ("cli/src/a.rs", "use app_core::model::Other;"),
        ("cli/src/b.rs", "fn f() -> app_core::Thing { todo!() }"),
        ("cli/src/c.rs", "fn f() { let _ = app_core::model::Other; }"),
    ]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(linked(&g, "cli/src/a.rs", "core/src/model.rs"));
    assert!(linked(&g, "cli/src/b.rs", "core/src/lib.rs"));
    assert!(linked(&g, "cli/src/c.rs", "core/src/model.rs"));
}
#[test]
fn renamed_and_workspace_dependencies_are_followed_and_bins_reach_their_own_library() {
    let (g, _) = graph(&[
        ("core/Cargo.toml", "[package]\nname = \"app-core\"\n"),
        ("core/src/lib.rs", "pub struct Thing;"),
        (
            "cli/Cargo.toml",
            "[package]\nname = \"app-cli\"\n[dependencies]\nshared = { path = \"../core\", package = \"app-core\" }\n",
        ),
        ("cli/src/lib.rs", "use shared::Thing; pub struct Api;"),
        ("cli/src/main.rs", "use app_cli::Api;"),
        (
            "tool/Cargo.toml",
            "[package]\nname = \"app-tool\"\n[dependencies]\napp-core.workspace = true\n",
        ),
        ("tool/src/lib.rs", "use app_core::Thing;"),
    ]);
    assert!(linked(&g, "cli/src/lib.rs", "core/src/lib.rs"));
    assert!(linked(&g, "cli/src/main.rs", "cli/src/lib.rs"));
    assert!(linked(&g, "tool/src/lib.rs", "core/src/lib.rs"));
}
#[test]
fn undeclared_registry_dev_and_ambiguous_crates_create_no_edge() {
    let core = ("core/Cargo.toml", "[package]\nname = \"app-core\"\n");
    let core_lib = ("core/src/lib.rs", "pub struct Thing;");
    for manifest in [
        "[package]\nname = \"app-cli\"\n",
        "[package]\nname = \"app-cli\"\n[dependencies]\napp-core = \"1\"\n",
        "[package]\nname = \"app-cli\"\n[dev-dependencies]\napp-core = { path = \"../core\" }\n",
    ] {
        let (g, _) = graph(&[
            core,
            core_lib,
            ("cli/Cargo.toml", manifest),
            ("cli/src/lib.rs", "use app_core::Thing;"),
        ]);
        assert!(
            !linked(&g, "cli/src/lib.rs", "core/src/lib.rs"),
            "{manifest}"
        );
    }
    let (g, _) = graph(&[
        core,
        core_lib,
        ("copy/Cargo.toml", "[package]\nname = \"app-core\"\n"),
        ("copy/src/lib.rs", "pub struct Thing;"),
        (
            "cli/Cargo.toml",
            "[package]\nname = \"app-cli\"\n[dependencies]\napp-core = { path = \"../core\" }\n",
        ),
        ("cli/src/lib.rs", "use app_core::Thing;"),
    ]);
    assert!(!linked(&g, "cli/src/lib.rs", "core/src/lib.rs"));
    assert!(!linked(&g, "cli/src/lib.rs", "copy/src/lib.rs"));
}
#[test]
fn crate_items_reexports_multiline_groups_and_inline_super_resolve_to_files() {
    let (g, warnings) = graph(&[
        (
            "src/main.rs",
            "mod commands; mod model; pub use model::Thing; struct Cli; const EXIT: u8=0;",
        ),
        ("src/model.rs", "pub struct Thing;"),
        (
            "src/commands.rs",
            "use crate::{\n Cli, EXIT, Thing,\n};\nuse crate::model::Thing as Other;\n#[cfg(test)] mod tests {use super::*;}",
        ),
    ]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(linked(&g, "commands.rs", "main.rs"));
    assert!(linked(&g, "commands.rs", "model.rs"));
    assert!(g.edges.iter().all(|e| e.from != e.to));
}
#[test]
fn nested_super_self_and_path_attributes_follow_declared_modules() {
    let (g, warnings) = graph(&[
        (
            "src/lib.rs",
            "mod parent; #[path=\"elsewhere.rs\"] mod alias;",
        ),
        (
            "src/parent.rs",
            "pub struct Parent; mod child; pub mod inline { pub struct Item; }",
        ),
        (
            "src/parent/child.rs",
            "use super::Parent; use super::super::alias::Other; use self::local::Here; mod local {pub struct Here;}",
        ),
        ("src/elsewhere.rs", "pub struct Other;"),
    ]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(linked(&g, "parent/child.rs", "parent.rs"));
    assert!(linked(&g, "parent/child.rs", "elsewhere.rs"));
}
#[test]
fn identical_crate_names_do_not_cross_workspace_boundaries_and_unknowns_stay_visible() {
    let (g, warnings) = graph(&[
        ("a/src/lib.rs", "mod client; pub struct Shared;"),
        ("a/src/client.rs", "use crate::Shared; use crate::Missing;"),
        (
            "b/src/lib.rs",
            "mod client; pub struct Shared; pub struct Missing;",
        ),
        ("b/src/client.rs", "use crate::Shared;"),
    ]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("crate::Missing"));
    assert!(linked(&g, "a/src/client.rs", "a/src/lib.rs"));
    assert!(linked(&g, "b/src/client.rs", "b/src/lib.rs"));
    assert!(!linked(&g, "a/src/client.rs", "b/src/lib.rs"));
}
#[test]
fn strings_and_comments_are_not_imports_and_invalid_syntax_is_reported() {
    let (_, warnings) = graph(&[(
        "src/lib.rs",
        "const TEXT: &str = r#\"use crate::Fake;\"#; // use crate::Other;\n",
    )]);
    assert!(warnings.is_empty(), "{warnings:?}");
    let (_, warnings) = graph(&[("src/lib.rs", "fn broken(")]);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("could not parse"));
}
#[test]
fn local_glob_reexports_preserve_the_exporting_file_boundary() {
    let (g, warnings) = graph(&[
        ("src/lib.rs", "mod types; pub use types::*; mod client;"),
        ("src/types.rs", "pub struct Item;"),
        ("src/client.rs", "use crate::Item;"),
    ]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(linked(&g, "client.rs", "lib.rs"));
    assert!(linked(&g, "lib.rs", "types.rs"));
}
#[test]
fn macro_invocations_resolve_local_and_nested_paths_with_line_numbers() {
    let (g, warnings) = graph(&[
        ("src/lib.rs", "mod helper; mod parent;"),
        (
            "src/helper.rs",
            "pub fn fmt_val() -> &'static str { \"ok\" }",
        ),
        (
            "src/parent.rs",
            "mod child;\npub fn warning_line(w: &str) -> &str { w }\n",
        ),
        (
            "src/parent/child.rs",
            concat!(
                "mod inner;\n",
                "pub fn run(w: &str) {\n",
                "    eprintln!(\n",
                "        \"{}\",\n",
                "        super::warning_line(w)\n",
                "    );\n",
                "    let _ = format!(\"{}\", crate::helper::fmt_val());\n",
                "    let _ = vec![format!(\n",
                "        \"{}\",\n",
                "        self::inner::deep::id()\n",
                "    )];\n",
                "}\n",
            ),
        ),
        ("src/parent/child/inner.rs", "pub mod deep;"),
        ("src/parent/child/inner/deep.rs", "pub fn id() -> u32 { 1 }"),
    ]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(edge_lines(&g, "parent/child.rs", "parent.rs"), vec![5]);
    assert_eq!(edge_lines(&g, "parent/child.rs", "helper.rs"), vec![7]);
    assert_eq!(
        edge_lines(&g, "parent/child.rs", "parent/child/inner/deep.rs"),
        vec![10]
    );
}
#[test]
fn macro_invocations_resolve_workspace_crate_paths() {
    let (g, warnings) = graph(&[
        ("core/Cargo.toml", "[package]\nname = \"app-core\"\n"),
        ("core/src/lib.rs", "pub mod model;"),
        (
            "core/src/model.rs",
            "pub struct Other;\npub fn label() -> &'static str { \"other\" }\n",
        ),
        (
            "cli/Cargo.toml",
            "[package]\nname = \"app-cli\"\n[dependencies]\napp-core = { path = \"../core\" }\n",
        ),
        (
            "cli/src/lib.rs",
            concat!(
                "pub fn log() {\n",
                "    eprintln!(\n",
                "        \"{:?}\",\n",
                "        std::any::type_name::<app_core::model::Other>()\n",
                "    );\n",
                "    let _ = format!(\"{}\", app_core::model::label());\n",
                "}\n",
            ),
        ),
    ]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        edge_lines(&g, "cli/src/lib.rs", "core/src/model.rs"),
        vec![4, 6]
    );
}
#[test]
fn macro_lookalikes_strings_macro_rules_and_external_paths_create_no_edge() {
    let (g, warnings) = graph(&[
        ("src/lib.rs", "mod helper; mod parent;"),
        (
            "src/helper.rs",
            "pub fn fmt_val() -> &'static str { \"ok\" }",
        ),
        (
            "src/parent.rs",
            "mod child;\npub fn warning_line(w: &str) -> &str { w }\n",
        ),
        (
            "src/parent/child.rs",
            concat!(
                "macro_rules! log_warn {\n",
                "    ($w:expr) => {\n",
                "        eprintln!(\"{}\", super::warning_line($w));\n",
                "        let _ = $crate::helper::fmt_val();\n",
                "    };\n",
                "}\n",
                "pub fn lookalikes() {\n",
                "    macro_rules! inner_def {\n",
                "        () => {\n",
                "            let _ = super::warning_line(\"x\");\n",
                "        };\n",
                "    }\n",
                "    eprintln!(\"super::warning_line\");\n",
                "    let _ = format!(\"crate::helper::fmt_val\");\n",
                "    let _ = format!(\"{}\", std::any::type_name::<dyn std::fmt::Display>());\n",
                "    // super::warning_line(\"comment\")\n",
                "}\n",
            ),
        ),
    ]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(!linked(&g, "parent/child.rs", "parent.rs"));
    assert!(!linked(&g, "parent/child.rs", "helper.rs"));
    assert!(!linked(&g, "parent/child.rs", "lib.rs"));
}
#[test]
fn opaque_external_glob_reexport_resolves_imports_to_module_file() {
    let (g, warnings) = graph(&[
        ("src/lib.rs", "mod ui; mod caller; mod grouped;"),
        ("src/ui.rs", "pub use other_crate::*;"),
        ("src/caller.rs", "use crate::ui::AppWindow;"),
        ("src/grouped.rs", "use crate::ui::{AppWindow, StartData};"),
    ]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(linked(&g, "caller.rs", "ui.rs"));
    assert!(linked(&g, "grouped.rs", "ui.rs"));
}
#[test]
fn opaque_module_generating_macros_resolve_imports_to_module_file() {
    let (g, warnings) = graph(&[
        (
            "src/lib.rs",
            "mod gen; mod included; mod proto; mod caller; mod inc_caller; mod proto_caller;",
        ),
        ("src/gen.rs", "slint::include_modules!();"),
        (
            "src/included.rs",
            "include!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\"));",
        ),
        ("src/proto.rs", "tonic::include_proto!(\"pkg\");"),
        ("src/caller.rs", "use crate::gen::Widget;"),
        ("src/inc_caller.rs", "use crate::included::Generated;"),
        ("src/proto_caller.rs", "use crate::proto::Request;"),
    ]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(linked(&g, "caller.rs", "gen.rs"));
    assert!(linked(&g, "inc_caller.rs", "included.rs"));
    assert!(linked(&g, "proto_caller.rs", "proto.rs"));
}
#[test]
fn non_opaque_modules_and_lookalikes_still_warn_on_missing_symbols() {
    let (g, warnings) = graph(&[
        (
            "src/lib.rs",
            "mod plain; mod private_glob; mod local_glob; mod caller; mod priv_caller; mod local_caller;",
        ),
        (
            "src/plain.rs",
            "pub struct Present;\npub fn log() { println!(\"ok\"); }",
        ),
        (
            "src/private_glob.rs",
            "use other_crate::*;\npub struct Present;",
        ),
        ("src/local_glob.rs", "mod inner;\npub use inner::*;"),
        ("src/local_glob/inner.rs", "pub struct Real;"),
        ("src/caller.rs", "use crate::plain::Missing;"),
        ("src/priv_caller.rs", "use crate::private_glob::Missing;"),
        ("src/local_caller.rs", "use crate::local_glob::Missing;"),
    ]);
    assert_eq!(warnings.len(), 3, "{warnings:?}");
    assert!(
        warnings.iter().any(|w| {
            w.contains("unresolved Rust-local import") && w.contains("crate::plain::Missing")
        }),
        "{warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| {
            w.contains("unresolved Rust-local import") && w.contains("crate::private_glob::Missing")
        }),
        "{warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| {
            w.contains("unresolved Rust-local import") && w.contains("crate::local_glob::Missing")
        }),
        "{warnings:?}"
    );
    assert!(!linked(&g, "caller.rs", "plain.rs"));
    assert!(!linked(&g, "priv_caller.rs", "private_glob.rs"));
    assert!(!linked(&g, "local_caller.rs", "local_glob.rs"));
}
#[test]
fn opaque_grouped_nested_transitive_and_non_opaque_boundaries() {
    let (g, warnings) = graph(&[
        (
            "src/lib.rs",
            "pub use ext_root::*; mod grouped; mod self_glob; mod facade; mod plain; mod fn_inc; mod caller;",
        ),
        ("src/grouped.rs", "pub use other_crate::{Foo, *};"),
        ("src/self_glob.rs", "pub use other_crate::{self, *};"),
        ("src/facade.rs", "mod gen; pub use gen::*;"),
        ("src/facade/gen.rs", "slint::include_modules!();"),
        ("src/plain.rs", "pub struct Real;"),
        (
            "src/fn_inc.rs",
            "pub fn data() -> &'static str { include!(\"data.inc\") }",
        ),
        (
            "src/caller.rs",
            concat!(
                "use crate::RootGen;\n",
                "use crate::grouped::sub::Deep;\n",
                "use crate::self_glob::Bar;\n",
                "use crate::facade::Widget;\n",
                "use crate::plain::Missing;\n",
                "use crate::fn_inc::MissingFn;\n",
            ),
        ),
    ]);
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(
        warnings.iter().any(|w| w.contains("crate::plain::Missing")),
        "{warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("crate::fn_inc::MissingFn")),
        "{warnings:?}"
    );
    assert!(linked(&g, "caller.rs", "lib.rs"));
    assert!(linked(&g, "caller.rs", "grouped.rs"));
    assert!(linked(&g, "caller.rs", "self_glob.rs"));
    assert!(linked(&g, "caller.rs", "facade.rs"));
    assert!(!linked(&g, "caller.rs", "plain.rs"));
    assert!(!linked(&g, "caller.rs", "fn_inc.rs"));
}
fn graph_with_excludes(
    files: &[(&str, &str)],
    excludes: &[&str],
) -> (svelo_core::Graph, Vec<String>) {
    let root = tempfile::tempdir().unwrap();
    for (name, source) in files {
        let path = root.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, source).unwrap();
    }
    let patterns: Vec<String> = excludes.iter().map(|s| (*s).to_owned()).collect();
    let sources = svelo_extract::walk(root.path(), &patterns).unwrap();
    build_graph(root.path(), &sources, &Config::default()).unwrap()
}
#[test]
fn same_file_cross_module_aliases_resolve_while_same_module_missing_still_warns() {
    let (g, warnings) = graph(&[
        (
            "src/lib.rs",
            concat!(
                "mod backend;\n",
                "mod blazor;\n",
                "use ext_root::helper;\n",
                "use self::Missing;\n",
                "use crate::MissingCrate;\n",
                "mod child {\n",
                "    use super::helper::run;\n",
                "    use self::MissingChild;\n",
                "    use super::MissingParent;\n",
                "}\n",
            ),
        ),
        (
            "src/backend.rs",
            concat!(
                "use ext_clike::lex;\n",
                "mod inner {\n",
                "    use super::lex::{literal, words};\n",
                "    use super::lex::{\n",
                "        named,\n",
                "        positional,\n",
                "    };\n",
                "    mod deep {\n",
                "        use super::super::lex::split_top;\n",
                "    }\n",
                "}\n",
            ),
        ),
        (
            "src/blazor.rs",
            concat!(
                "mod text {\n",
                "    pub(super) use ext_common::lang::{balanced, ident_start};\n",
                "    pub(super) use ext_common::text::collapse as words;\n",
                "}\n",
                "mod parse {\n",
                "    use super::text::{balanced, ident_start, words};\n",
                "}\n",
            ),
        ),
    ]);
    assert_eq!(warnings.len(), 4, "{warnings:?}");
    for expected in [
        "self::Missing",
        "crate::MissingCrate",
        "self::MissingChild",
        "super::MissingParent",
    ] {
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("unresolved Rust-local import") && w.contains(expected)),
            "missing warning for {expected}: {warnings:?}"
        );
    }
    assert!(g.edges.iter().all(|e| e.from != e.to));
    assert!(linked(&g, "lib.rs", "backend.rs"));
    assert!(linked(&g, "lib.rs", "blazor.rs"));
    assert!(!linked(&g, "backend.rs", "blazor.rs"));
}
#[test]
fn item_level_macro_invocations_mark_module_opaque_without_fn_body_or_def_lookalikes() {
    let (g, warnings) = graph(&[
        (
            "src/lib.rs",
            "mod findings; mod context; mod flags; mod tls; mod cfg_mod; mod plain_fn_macro; mod macro_def_only; mod caller;",
        ),
        (
            "src/findings.rs",
            concat!(
                "macro_rules! es_gaps {\n",
                "    ($($name:ident => $text:expr,)+) => {\n",
                "        pub enum EsGap { $($name,)+ }\n",
                "    };\n",
                "}\n",
                "es_gaps! {\n",
                "    SavedObjects => \"saved\",\n",
                "    Unread => \"unread\",\n",
                "}\n",
            ),
        ),
        (
            "src/context.rs",
            "use crate::findings::EsGap;\npub fn check() { let _ = EsGap::SavedObjects; }\n",
        ),
        (
            "src/flags.rs",
            "bitflags::bitflags! { pub struct Flags: u32 { const A = 1; } }\n",
        ),
        (
            "src/tls.rs",
            "thread_local! { pub static SLOT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }\n",
        ),
        (
            "src/cfg_mod.rs",
            "cfg_if::cfg_if! { if #[cfg(unix)] { pub struct Platform; } }\n",
        ),
        (
            "src/plain_fn_macro.rs",
            "pub fn log() { println!(\"not an item macro\"); }\n",
        ),
        (
            "src/macro_def_only.rs",
            "macro_rules! only_defined { () => { pub struct NeverExpanded; }; }\n",
        ),
        (
            "src/caller.rs",
            concat!(
                "use crate::flags::Flags;\n",
                "use crate::tls::SLOT;\n",
                "use crate::cfg_mod::Platform;\n",
                "use crate::plain_fn_macro::MissingFnMacro;\n",
                "use crate::macro_def_only::NeverExpanded;\n",
            ),
        ),
    ]);
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    for expected in [
        "crate::plain_fn_macro::MissingFnMacro",
        "crate::macro_def_only::NeverExpanded",
    ] {
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("unresolved Rust-local import") && w.contains(expected)),
            "missing warning for {expected}: {warnings:?}"
        );
    }
    assert!(linked(&g, "context.rs", "findings.rs"));
    assert!(!linked(&g, "findings.rs", "context.rs"));
    assert!(linked(&g, "caller.rs", "flags.rs"));
    assert!(linked(&g, "caller.rs", "tls.rs"));
    assert!(linked(&g, "caller.rs", "cfg_mod.rs"));
    assert!(!linked(&g, "caller.rs", "plain_fn_macro.rs"));
    assert!(!linked(&g, "caller.rs", "macro_def_only.rs"));
}
#[test]
fn excluded_out_of_line_mod_registers_opaque_while_ambiguous_mod_still_warns() {
    let (g, warnings) = graph_with_excludes(
        &[
            (
                "src/lib.rs",
                "mod worker; mod excluded_child; mod ambig; mod caller; mod ambig_caller;",
            ),
            (
                "src/worker.rs",
                concat!(
                    "#[cfg(test)]\n",
                    "#[path = \"../../../svelo-update/tests/stub/mod.rs\"]\n",
                    "pub mod stub;\n",
                    "#[cfg(test)]\n",
                    "mod tests {\n",
                    "    use super::stub;\n",
                    "    use super::stub::Server;\n",
                    "}\n",
                ),
            ),
            ("src/excluded_child.rs", "pub struct Helper;"),
            ("src/ambig.rs", "pub struct FromFile;"),
            ("src/ambig/mod.rs", "pub struct FromDir;"),
            (
                "src/caller.rs",
                "use crate::worker::stub::Server;\nuse crate::excluded_child::Helper;\n",
            ),
            ("src/ambig_caller.rs", "use crate::ambig::Missing;\n"),
        ],
        &["**/excluded_child.rs"],
    );
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("unresolved Rust-local import")
                && w.contains("crate::ambig::Missing")),
        "{warnings:?}"
    );
    assert!(g.edges.iter().all(|e| e.from != e.to));
    assert!(linked(&g, "caller.rs", "worker.rs"));
    assert!(linked(&g, "caller.rs", "lib.rs"));
    assert!(!linked(&g, "ambig_caller.rs", "lib.rs"));
    assert!(!linked(&g, "ambig_caller.rs", "ambig.rs"));
    assert!(!linked(&g, "ambig_caller.rs", "ambig/mod.rs"));
}
