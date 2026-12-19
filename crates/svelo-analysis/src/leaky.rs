//! Leaky encapsulation (R17).
//!
//! A file references a symbol from another file that does not export it
//! (the symbol is only in the target's internal set). The visibility
//! input is produced by the language scanners in `svelo-extract`.
//!
//! Evidence-based rule: a reference exists when the import site (`Ref::raw`)
//! mentions the symbol as a whole identifier. Files without visibility data
//! make no claim at all — silence means "not measured", never "clean".

use std::collections::{BTreeMap, HashMap, HashSet};

use svelo_core::{Graph, Leak, Visibility};

struct TargetPrivate<'a> {
    file_private: HashSet<&'a str>,
    crate_internal: HashSet<&'a str>,
}

/// References that reach past a file's exported surface.
///
/// Deterministic: results sorted by `(from_file, in_file, symbol)`,
/// evidence sorted and deduplicated. Self-references (a file reaching
/// into its own internals) are not leaks. Rust `pub(crate)` / `pub(super)`
/// symbols (`crate_internal`) only leak across crate boundaries.
pub fn leaky_encapsulation(graph: &Graph, visibility: &[Visibility]) -> Vec<Leak> {
    let private_by_file = build_private_index(visibility);
    if private_by_file.is_empty() {
        return Vec::new();
    }
    let mut leaks: BTreeMap<(&str, &str, &str), Vec<String>> = BTreeMap::new();
    let mut matched_in_ref: HashSet<&str> = HashSet::new();
    for edge in &graph.edges {
        let (Some(from), Some(to)) = (graph.node_name(edge.from), graph.node_name(edge.to)) else {
            continue;
        };
        let Some(target) = (from != to).then(|| private_by_file.get(to)).flatten() else {
            continue;
        };
        record_edge_leaks(
            from,
            to,
            &edge.refs,
            target,
            &mut matched_in_ref,
            &mut leaks,
        );
    }
    leaks
        .into_iter()
        .map(|((from_file, in_file, symbol), mut evidence)| {
            evidence.sort();
            evidence.dedup();
            Leak {
                from_file: from_file.to_string(),
                symbol: symbol.to_string(),
                in_file: in_file.to_string(),
                evidence,
            }
        })
        .collect()
}

fn build_private_index(visibility: &[Visibility]) -> HashMap<&str, TargetPrivate<'_>> {
    let mut by_file: HashMap<&str, TargetPrivate<'_>> = HashMap::with_capacity(visibility.len());
    for entry in visibility {
        let file_private: HashSet<&str> = entry
            .internal
            .iter()
            .filter(|sym| !sym.is_empty() && !entry.exported.contains(*sym))
            .map(String::as_str)
            .collect();
        let crate_internal: HashSet<&str> = entry
            .crate_internal
            .iter()
            .filter(|sym| !sym.is_empty() && !entry.exported.contains(*sym))
            .map(String::as_str)
            .collect();
        if !file_private.is_empty() || !crate_internal.is_empty() {
            by_file.insert(
                entry.file.as_str(),
                TargetPrivate {
                    file_private,
                    crate_internal,
                },
            );
        }
    }
    by_file
}

fn same_rust_crate(from: &str, to: &str) -> bool {
    if !from.ends_with(".rs") || !to.ends_with(".rs") {
        return false;
    }
    match (from.split_once("/src/"), to.split_once("/src/")) {
        (Some((fc, _)), Some((tc, _))) => fc == tc,
        (None, None) => true,
        _ => false,
    }
}

fn record_edge_leaks<'a>(
    from: &'a str,
    to: &'a str,
    refs: &'a [svelo_core::Ref],
    target: &TargetPrivate<'a>,
    matched: &mut HashSet<&'a str>,
    leaks: &mut BTreeMap<(&'a str, &'a str, &'a str), Vec<String>>,
) {
    let check_crate_internal = !target.crate_internal.is_empty() && !same_rust_crate(from, to);
    let is_rust = from.ends_with(".rs") && to.ends_with(".rs");
    for reference in refs {
        matched.clear();
        if is_rust {
            scan_rust_path_identifiers(&reference.raw, &target.file_private, matched);
            if check_crate_internal {
                scan_rust_path_identifiers(&reference.raw, &target.crate_internal, matched);
            }
        } else {
            scan_private_identifiers(&reference.raw, &target.file_private, matched);
            if check_crate_internal {
                scan_private_identifiers(&reference.raw, &target.crate_internal, matched);
            }
        }
        if matched.is_empty() {
            continue;
        }
        let site = format!("{}:{}", reference.file, reference.line);
        for &symbol in matched.iter() {
            leaks
                .entry((from, to, symbol))
                .or_default()
                .push(site.clone());
        }
    }
}

fn is_rust_use_statement(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("use ") || trimmed.starts_with("pub use ") || trimmed.contains(") use ")
}

fn ident_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && is_ident_byte(bytes[i]) {
        i += 1;
    }
    i
}

fn update_brace_depth(byte: u8, depth: usize) -> Option<usize> {
    match byte {
        b'{' => Some(depth + 1),
        b'}' => Some(depth.saturating_sub(1)),
        _ => None,
    }
}

/// Scan identifiers referenced through Rust path segments (`::ident` or inside
/// `use ... { ... }`), ignoring unrelated local variables and `.field` accesses.
fn scan_rust_path_identifiers<'a>(
    text: &'a str,
    private: &HashSet<&'a str>,
    matched: &mut HashSet<&'a str>,
) {
    if private.is_empty() {
        return;
    }
    let is_use_stmt = is_rust_use_statement(text);
    let bytes = text.as_bytes();
    let (mut brace_depth, mut after_colons, mut i) = (0usize, false, 0usize);
    while i < bytes.len() {
        if bytes[i..].starts_with(b"::") {
            after_colons = true;
            i += 2;
            continue;
        }
        if is_use_stmt && let Some(next_depth) = update_brace_depth(bytes[i], brace_depth) {
            brace_depth = next_depth;
            after_colons = false;
            i += 1;
            continue;
        }
        if is_ident_byte(bytes[i]) {
            let end = ident_end(bytes, i);
            let eligible = after_colons || (is_use_stmt && brace_depth > 0);
            if eligible && let Some(&sym) = private.get(&text[i..end]) {
                matched.insert(sym);
            }
            after_colons = false;
            i = end;
            continue;
        }
        after_colons &= bytes[i].is_ascii_whitespace();
        i += 1;
    }
}

/// Tokenize `text` into whole identifiers in one linear pass and record
/// every identifier present in `private`.
fn scan_private_identifiers<'a>(
    text: &'a str,
    private: &HashSet<&'a str>,
    matched: &mut HashSet<&'a str>,
) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !is_ident_byte(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && is_ident_byte(bytes[i]) {
            i += 1;
        }
        if let Some(&sym) = private.get(&text[start..i]) {
            matched.insert(sym);
        }
    }
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests_helpers::graph;

    fn visibility(file: &str, exported: &[&str], internal: &[&str]) -> Visibility {
        Visibility {
            file: file.to_string(),
            exported: exported.iter().map(|s| s.to_string()).collect(),
            crate_internal: Default::default(),
            internal: internal.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn access_to_an_internal_symbol_is_a_leak_with_evidence() {
        let mut g = graph(&["src/a.ts", "src/b.ts"], &[("src/a.ts", "src/b.ts")]);
        g.edges[0].refs.push(svelo_core::Ref {
            file: "src/a.ts".to_string(),
            line: 3,
            raw: "import { Thing, Secret } from './b';".to_string(),
        });
        let visibility = vec![visibility("src/b.ts", &["Thing"], &["Thing", "Secret"])];
        let leaks = leaky_encapsulation(&g, &visibility);
        assert_eq!(leaks.len(), 1, "only the non-exported symbol leaks");
        assert_eq!(leaks[0].from_file, "src/a.ts");
        assert_eq!(leaks[0].in_file, "src/b.ts");
        assert_eq!(leaks[0].symbol, "Secret");
        assert_eq!(leaks[0].evidence, ["src/a.ts:3"]);
    }

    #[test]
    fn exported_access_is_clean() {
        let mut g = graph(&["src/a.ts", "src/b.ts"], &[("src/a.ts", "src/b.ts")]);
        g.edges[0].refs.push(svelo_core::Ref {
            file: "src/a.ts".to_string(),
            line: 1,
            raw: "import { Thing } from './b';".to_string(),
        });
        let visibility = vec![visibility("src/b.ts", &["Thing"], &["Thing"])];
        assert!(leaky_encapsulation(&g, &visibility).is_empty());
    }

    #[test]
    fn underscore_prefixed_python_helpers_leak_when_reached() {
        let mut g = graph(&["a.py", "b.py"], &[("a.py", "b.py")]);
        g.edges[0].refs.push(svelo_core::Ref {
            file: "a.py".to_string(),
            line: 2,
            raw: "from b import _helper".to_string(),
        });
        let visibility = vec![visibility("b.py", &[], &["_helper"])];
        let leaks = leaky_encapsulation(&g, &visibility);
        assert_eq!(leaks.len(), 1);
        assert_eq!(leaks[0].symbol, "_helper");
    }

    #[test]
    fn identifier_boundaries_prevent_substring_false_positives() {
        let mut g = graph(&["a.ts", "b.ts"], &[("a.ts", "b.ts")]);
        g.edges[0].refs.push(svelo_core::Ref {
            file: "a.ts".to_string(),
            line: 1,
            raw: "import { Secrets } from './b'; // SecretVault too".to_string(),
        });
        let visibility = vec![visibility("b.ts", &[], &["Secret"])];
        assert!(
            leaky_encapsulation(&g, &visibility).is_empty(),
            "`Secrets`/`SecretVault` are not `Secret`"
        );
    }

    #[test]
    fn self_reference_and_unknown_visibility_make_no_claim() {
        // a → a touching its own internals is fine.
        let mut g = graph(&["a.ts"], &[("a.ts", "a.ts")]);
        g.edges[0].refs.push(svelo_core::Ref {
            file: "a.ts".to_string(),
            line: 1,
            raw: "const x = _internal;".to_string(),
        });
        let own = visibility("a.ts", &[], &["_internal"]);
        assert!(leaky_encapsulation(&g, std::slice::from_ref(&own)).is_empty());
        // A target without any visibility entry: not measured, not clean.
        let mut g2 = graph(&["a.ts", "b.ts"], &[("a.ts", "b.ts")]);
        g2.edges[0].refs.push(svelo_core::Ref {
            file: "a.ts".to_string(),
            line: 1,
            raw: "import { _x } from './b';".to_string(),
        });
        assert!(leaky_encapsulation(&g2, &[own]).is_empty());
    }

    #[test]
    fn rust_inline_path_ignores_unrelated_field_and_local_identifiers() {
        let mut g = graph(
            &["svelo-cli/src/cmd.rs", "svelo-engine/src/lib.rs"],
            &[("svelo-cli/src/cmd.rs", "svelo-engine/src/lib.rs")],
        );
        g.edges[0].refs.push(svelo_core::Ref {
            file: "svelo-cli/src/cmd.rs".to_string(),
            line: 16,
            raw: "let loaded = svelo_engine::load_config(cli.config.as_deref(), root);".to_string(),
        });
        let vis = vec![visibility(
            "svelo-engine/src/lib.rs",
            &["load_config"],
            &["config"],
        )];
        assert!(
            leaky_encapsulation(&g, &vis).is_empty(),
            "`cli.config` is a field access, not `svelo_engine::config`"
        );

        // Positive counterpart: an actual qualified path segment `::config` MUST leak.
        let mut g2 = graph(
            &["svelo-cli/src/cmd.rs", "svelo-engine/src/lib.rs"],
            &[("svelo-cli/src/cmd.rs", "svelo-engine/src/lib.rs")],
        );
        g2.edges[0].refs.push(svelo_core::Ref {
            file: "svelo-cli/src/cmd.rs".to_string(),
            line: 20,
            raw: "svelo_engine::config::load();".to_string(),
        });
        let leaks = leaky_encapsulation(&g2, &vis);
        assert_eq!(leaks.len(), 1);
        assert_eq!(leaks[0].symbol, "config");
    }

    #[test]
    fn rust_crate_internal_is_allowed_within_same_crate_and_leaks_across_crates() {
        let mut vis = visibility("svelo-analysis/src/b.rs", &[], &["secret"]);
        vis.crate_internal.insert("helper".to_string());

        // Same crate: `pub(crate)` helper is clean, file-private `secret` still leaks.
        let mut intra = graph(
            &["svelo-analysis/src/a.rs", "svelo-analysis/src/b.rs"],
            &[("svelo-analysis/src/a.rs", "svelo-analysis/src/b.rs")],
        );
        intra.edges[0].refs.push(svelo_core::Ref {
            file: "svelo-analysis/src/a.rs".to_string(),
            line: 5,
            raw: "use crate::b::{helper, secret};".to_string(),
        });
        let intra_leaks = leaky_encapsulation(&intra, std::slice::from_ref(&vis));
        assert_eq!(intra_leaks.len(), 1);
        assert_eq!(intra_leaks[0].symbol, "secret");

        // Cross crate: `pub(crate)` helper leaks across crate boundary.
        let mut cross = graph(
            &["svelo-cli/src/main.rs", "svelo-analysis/src/b.rs"],
            &[("svelo-cli/src/main.rs", "svelo-analysis/src/b.rs")],
        );
        cross.edges[0].refs.push(svelo_core::Ref {
            file: "svelo-cli/src/main.rs".to_string(),
            line: 9,
            raw: "use svelo_analysis::b::helper;".to_string(),
        });
        let cross_leaks = leaky_encapsulation(&cross, &[vis]);
        assert_eq!(cross_leaks.len(), 1);
        assert_eq!(cross_leaks[0].symbol, "helper");
    }

    #[test]
    fn rust_trait_impl_default_is_clean_while_inherent_and_top_level_privates_leak() {
        let vis = vec![visibility(
            "crates/app/src/settings.rs",
            &["Settings"],
            &["private_helper", "secret_fn"],
        )];

        // Trait impl method (`Default::default`) is not internal -> 0 leaks.
        let mut clean = graph(
            &["crates/app/src/main.rs", "crates/app/src/settings.rs"],
            &[("crates/app/src/main.rs", "crates/app/src/settings.rs")],
        );
        clean.edges[0].refs.push(svelo_core::Ref {
            file: "crates/app/src/main.rs".to_string(),
            line: 4,
            raw: "let settings = Settings::default();".to_string(),
        });
        assert!(
            leaky_encapsulation(&clean, &vis).is_empty(),
            "Settings::default() from impl Default must not leak"
        );

        // Lookalike: inherent `impl Settings { fn private_helper() }` and top-level `fn secret_fn()` leak.
        let mut leaky = graph(
            &["crates/app/src/main.rs", "crates/app/src/settings.rs"],
            &[("crates/app/src/main.rs", "crates/app/src/settings.rs")],
        );
        leaky.edges[0].refs.push(svelo_core::Ref {
            file: "crates/app/src/main.rs".to_string(),
            line: 7,
            raw: "Settings::private_helper();".to_string(),
        });
        leaky.edges[0].refs.push(svelo_core::Ref {
            file: "crates/app/src/main.rs".to_string(),
            line: 8,
            raw: "use crate::settings::secret_fn;".to_string(),
        });
        let leaks = leaky_encapsulation(&leaky, &vis);
        let symbols: Vec<&str> = leaks.iter().map(|l| l.symbol.as_str()).collect();
        assert_eq!(symbols, ["private_helper", "secret_fn"]);
    }

    #[test]
    fn rust_grouped_pub_use_reexport_over_mod_prevents_leak() {
        let mut vis = visibility(
            "crates/svelo-engine/src/lib.rs",
            &["Sbom", "sbom", "export_cdx"],
            &[],
        );
        vis.crate_internal.insert("sbom".to_string());

        let mut g = graph(
            &[
                "crates/svelo-cli/src/main.rs",
                "crates/svelo-engine/src/lib.rs",
            ],
            &[(
                "crates/svelo-cli/src/main.rs",
                "crates/svelo-engine/src/lib.rs",
            )],
        );
        g.edges[0].refs.push(svelo_core::Ref {
            file: "crates/svelo-cli/src/main.rs".to_string(),
            line: 3,
            raw: "use svelo_engine::{Sbom, sbom, export_cdx};".to_string(),
        });
        assert!(
            leaky_encapsulation(&g, &[vis]).is_empty(),
            "re-exported symbols from grouped pub use must not leak"
        );
    }

    #[test]
    fn rust_bare_mod_crate_internal_allows_intra_crate_and_leaks_cross_crate() {
        let mut vis = visibility("my-crate/src/lib.rs", &[], &[]);
        vis.crate_internal.insert("editor".to_string());

        let mut intra = graph(
            &["my-crate/src/ui/panel.rs", "my-crate/src/lib.rs"],
            &[("my-crate/src/ui/panel.rs", "my-crate/src/lib.rs")],
        );
        intra.edges[0].refs.push(svelo_core::Ref {
            file: "my-crate/src/ui/panel.rs".to_string(),
            line: 1,
            raw: "use super::editor::Editor;".to_string(),
        });
        intra.edges[0].refs.push(svelo_core::Ref {
            file: "my-crate/src/ui/panel.rs".to_string(),
            line: 2,
            raw: "use crate::editor::open;".to_string(),
        });
        assert!(
            leaky_encapsulation(&intra, std::slice::from_ref(&vis)).is_empty(),
            "intra-crate import of bare `mod editor;` must not leak"
        );

        let mut cross = graph(
            &["other-crate/src/main.rs", "my-crate/src/lib.rs"],
            &[("other-crate/src/main.rs", "my-crate/src/lib.rs")],
        );
        cross.edges[0].refs.push(svelo_core::Ref {
            file: "other-crate/src/main.rs".to_string(),
            line: 4,
            raw: "use my_crate::editor::Editor;".to_string(),
        });
        let cross_leaks = leaky_encapsulation(&cross, &[vis]);
        assert_eq!(cross_leaks.len(), 1);
        assert_eq!(cross_leaks[0].symbol, "editor");
        assert_eq!(cross_leaks[0].evidence, ["other-crate/src/main.rs:4"]);
    }

    #[test]
    fn signature_is_stable() {
        let f: fn(&Graph, &[Visibility]) -> Vec<Leak> = leaky_encapsulation;
        let _ = f;
    }
}
