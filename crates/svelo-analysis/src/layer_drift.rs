//! Layer drift: declared versus derived layer model (R08).
//!
//! Compares the node assignments of the `[[layers]]` entries written in
//! `svelo.toml` with the zero-config derivation. Assignment follows
//! the same rule as [`check_layers`]: slice order is priority, the first
//! layer whose `contains` globs match a node name wins. When `derived`
//! contains derived layers (`LayerOrigin::Derived`), derived layer names
//! are structurally aligned onto declared layer names via a deterministic
//! injective maximum-overlap matching (with exact-name and lexicographical
//! tie-breaking) so custom layer names match identical partitions; pure
//! declared-vs-declared comparisons retain direct name matching.

use std::collections::{BTreeMap, BTreeSet};

use globset::{Glob, GlobSet, GlobSetBuilder};
use svelo_core::{Graph, LayerConfig, LayerDrift, LayerOrigin};

const MAX_EXACT_SMALL: usize = 64;
const MAX_EXACT_LARGE: usize = 256;
const HUNGARIAN_INF: i64 = i64::MAX / 4;

/// Drift between the declared and the derived layer model over the
/// nodes of `graph`.
///
/// `agreement` is `None` when nothing is comparable: an empty declared
/// model (no layers, or nothing assigned) leaves no reference model to
/// measure drift against — reported, not defaulted to zero.
pub fn layer_drift(declared: &[LayerConfig], derived: &[LayerConfig], graph: &Graph) -> LayerDrift {
    let declared_map = assign_layers(declared, graph);
    let derived_map = assign_layers(derived, graph);

    let mut drift = LayerDrift::default();
    if declared_map.is_empty() {
        // Without a declared reference there is no drift to measure.
        drift.derived_only = derived_map.keys().cloned().collect();
        return drift;
    }
    let alignment = derived
        .iter()
        .any(|layer| layer.origin == LayerOrigin::Derived)
        .then(|| align_derived_layers(&declared_map, &derived_map));
    let considered: Vec<&String> = declared_map
        .keys()
        .chain(derived_map.keys())
        .collect::<BTreeSet<&String>>()
        .into_iter()
        .collect();
    if considered.is_empty() {
        return drift;
    }
    let mut agreed = 0usize;
    for name in considered {
        match (declared_map.get(name), derived_map.get(name)) {
            (Some(d), Some(r)) if mapped_eq(d, r, alignment.as_ref()) => agreed += 1,
            (Some(_), Some(_)) => drift.violated.push(name.clone()),
            (Some(_), None) => drift.declared_only.push(name.clone()),
            (None, Some(_)) => drift.derived_only.push(name.clone()),
            (None, None) => {}
        }
    }
    let considered =
        agreed + drift.declared_only.len() + drift.derived_only.len() + drift.violated.len();
    drift.agreement = Some(agreed as f64 / considered as f64);
    drift
}

fn assign_layers(layers: &[LayerConfig], graph: &Graph) -> BTreeMap<String, String> {
    let sets = compile(layers);
    let mut assigned = BTreeMap::new();
    for node in &graph.nodes {
        if let Some(index) = sets.iter().position(|set| set.is_match(&node.name)) {
            assigned.insert(node.name.clone(), layers[index].name.clone());
        }
    }
    assigned
}

fn mapped_eq(declared: &str, derived: &str, alignment: Option<&BTreeMap<String, String>>) -> bool {
    match alignment {
        Some(map) => map.get(derived).is_some_and(|mapped| mapped == declared),
        None => declared == derived,
    }
}

/// Deterministic injective mapping from derived layer names to declared
/// layer names maximizing shared-node overlap (breaking ties by exact name
/// match, then lexicographically).
fn align_derived_layers(
    declared_map: &BTreeMap<String, String>,
    derived_map: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut overlaps: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    let mut derived_set: BTreeSet<&str> = BTreeSet::new();
    let mut declared_set: BTreeSet<&str> = BTreeSet::new();
    for (node, dec) in declared_map {
        if let Some(der) = derived_map.get(node) {
            *overlaps.entry((der.as_str(), dec.as_str())).or_insert(0) += 1;
            derived_set.insert(der.as_str());
            declared_set.insert(dec.as_str());
        }
    }
    if overlaps.is_empty() {
        return BTreeMap::new();
    }
    let derived_names: Vec<&str> = derived_set.into_iter().collect();
    let declared_names: Vec<&str> = declared_set.into_iter().collect();
    let small = derived_names.len().min(declared_names.len());
    let large = derived_names.len().max(declared_names.len());
    if small <= MAX_EXACT_SMALL && large <= MAX_EXACT_LARGE {
        align_exact(&derived_names, &declared_names, &overlaps)
    } else {
        align_greedy(&overlaps)
    }
}

fn align_exact(
    derived: &[&str],
    declared: &[&str],
    overlaps: &BTreeMap<(&str, &str), usize>,
) -> BTreeMap<String, String> {
    let transposed = derived.len() > declared.len();
    let (rows, cols) = if transposed {
        (declared.len(), derived.len())
    } else {
        (derived.len(), declared.len())
    };
    let w_overlap = (rows + 1) as i64;
    let mut weights = vec![vec![0i64; cols]; rows];
    for (r, row_weights) in weights.iter_mut().enumerate() {
        for (c, cell) in row_weights.iter_mut().enumerate() {
            let (der, dec) = if transposed {
                (derived[c], declared[r])
            } else {
                (derived[r], declared[c])
            };
            if let Some(&count) = overlaps.get(&(der, dec)) {
                *cell = (count as i64) * w_overlap + i64::from(der == dec);
            }
        }
    }
    let matched = Hungarian::solve(&weights, rows, cols);
    let mut mapping = BTreeMap::new();
    for (r, col) in matched.into_iter().enumerate() {
        let Some(c) = col else { continue };
        let (der, dec) = if transposed {
            (derived[c], declared[r])
        } else {
            (derived[r], declared[c])
        };
        if overlaps.contains_key(&(der, dec)) {
            mapping.insert(der.to_string(), dec.to_string());
        }
    }
    mapping
}

fn align_greedy(overlaps: &BTreeMap<(&str, &str), usize>) -> BTreeMap<String, String> {
    let mut pairs: Vec<(&str, &str, usize)> = overlaps
        .iter()
        .map(|(&(der, dec), &count)| (der, dec, count))
        .collect();
    pairs.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| (b.0 == b.1).cmp(&(a.0 == a.1)))
            .then_with(|| a.0.cmp(b.0))
            .then_with(|| a.1.cmp(b.1))
    });
    let mut mapping = BTreeMap::new();
    let mut used_declared: BTreeSet<&str> = BTreeSet::new();
    for (der, dec, _) in pairs {
        if !mapping.contains_key(der) && used_declared.insert(dec) {
            mapping.insert(der.to_string(), dec.to_string());
        }
    }
    mapping
}

struct Hungarian<'a> {
    weights: &'a [Vec<i64>],
    u: Vec<i64>,
    v: Vec<i64>,
    p: Vec<usize>,
}

impl<'a> Hungarian<'a> {
    fn solve(weights: &'a [Vec<i64>], rows: usize, cols: usize) -> Vec<Option<usize>> {
        let mut state = Self {
            weights,
            u: vec![0; rows + 1],
            v: vec![0; cols + 1],
            p: vec![0; cols + 1],
        };
        for row in 1..=rows {
            state.augment(row);
        }
        let mut result = vec![None; rows];
        for col in 1..=cols {
            if state.p[col] != 0 {
                result[state.p[col] - 1] = Some(col - 1);
            }
        }
        result
    }

    fn augment(&mut self, row: usize) {
        let cols = self.v.len() - 1;
        let mut way = vec![0usize; cols + 1];
        let mut minv = vec![HUNGARIAN_INF; cols + 1];
        let mut used = vec![false; cols + 1];
        self.p[0] = row;
        let mut j0 = 0usize;
        loop {
            used[j0] = true;
            j0 = self.relax(j0, &used, &mut minv, &mut way);
            if self.p[j0] == 0 {
                break;
            }
        }
        while j0 != 0 {
            let j1 = way[j0];
            self.p[j0] = self.p[j1];
            j0 = j1;
        }
    }

    fn relax(&mut self, j0: usize, used: &[bool], minv: &mut [i64], way: &mut [usize]) -> usize {
        let cols = self.v.len() - 1;
        let i0 = self.p[j0];
        let row_weights = &self.weights[i0 - 1];
        let mut delta = HUNGARIAN_INF;
        let mut j1 = 0usize;
        for j in 1..=cols {
            if used[j] {
                continue;
            }
            let cur = -row_weights[j - 1] - self.u[i0] - self.v[j];
            if cur < minv[j] {
                minv[j] = cur;
                way[j] = j0;
            }
            if minv[j] < delta {
                delta = minv[j];
                j1 = j;
            }
        }
        for j in 0..=cols {
            if used[j] {
                self.u[self.p[j]] += delta;
                self.v[j] -= delta;
            } else {
                minv[j] -= delta;
            }
        }
        j1
    }
}

/// One [`GlobSet`] per layer (empty `contains` matches nothing).
///
/// A `<prefix>/**` glob (as emitted by [`crate::derive::infer_layers`]) also
/// matches the module root `<prefix>` itself so view-level nodes are assigned.
fn compile(layers: &[LayerConfig]) -> Vec<GlobSet> {
    layers
        .iter()
        .map(|layer| {
            let mut builder = GlobSetBuilder::new();
            for pattern in &layer.contains {
                if let Ok(glob) = Glob::new(pattern) {
                    builder.add(glob);
                }
                if let Some(prefix) = pattern.strip_suffix("/**")
                    && !prefix.is_empty()
                    && let Ok(glob) = Glob::new(prefix)
                {
                    builder.add(glob);
                }
            }
            builder.build().unwrap_or_else(|_| GlobSet::empty())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests_helpers::graph;
    use svelo_core::LayerConfig;

    fn layer(name: &str, contains: &[&str]) -> LayerConfig {
        LayerConfig {
            name: name.to_string(),
            contains: contains.iter().map(|p| p.to_string()).collect(),
            may_depend_on: Vec::new(),
            origin: svelo_core::LayerOrigin::Declared,
        }
    }

    fn derived_layer(name: &str, contains: &[&str]) -> LayerConfig {
        LayerConfig {
            name: name.to_string(),
            contains: contains.iter().map(|p| p.to_string()).collect(),
            may_depend_on: Vec::new(),
            origin: svelo_core::LayerOrigin::Derived,
        }
    }

    #[test]
    fn identical_models_agree_completely() {
        let g = graph(&["domain/money", "app/billing"], &[]);
        let declared = vec![layer("domain", &["domain/**"]), layer("app", &["app/**"])];
        let derived = vec![layer("domain", &["domain/**"]), layer("app", &["app/**"])];
        let drift = layer_drift(&declared, &derived, &g);
        assert_eq!(drift.agreement, Some(1.0));
        assert!(drift.declared_only.is_empty());
        assert!(drift.derived_only.is_empty());
        assert!(drift.violated.is_empty());
    }

    #[test]
    fn completely_different_assignments_agree_on_nothing() {
        let g = graph(&["domain/money"], &[]);
        let declared = vec![layer("domain", &["domain/**"])];
        let derived = vec![layer("util", &["domain/**"])];
        let drift = layer_drift(&declared, &derived, &g);
        assert_eq!(drift.agreement, Some(0.0));
        assert_eq!(drift.violated, ["domain/money"]);
    }

    #[test]
    fn empty_declared_model_has_no_agreement_value() {
        let g = graph(&["domain/money"], &[]);
        let derived = vec![layer("domain", &["domain/**"])];
        let drift = layer_drift(&[], &derived, &g);
        assert_eq!(drift.agreement, None, "no reference model to compare");
        assert_eq!(drift.derived_only, ["domain/money"]);
    }

    #[test]
    fn one_sided_and_mismatched_nodes_are_listed() {
        let g = graph(&["a/x", "b/y", "c/z"], &[]);
        let declared = vec![layer("l", &["a/**", "c/**"])];
        let derived = vec![layer("l", &["a/**", "b/**"])];
        let drift = layer_drift(&declared, &derived, &g);
        assert_eq!(drift.declared_only, ["c/z"]);
        assert_eq!(drift.derived_only, ["b/y"]);
        assert!(drift.violated.is_empty());
        // Only a/x agrees out of three considered nodes.
        assert!((drift.agreement.unwrap() - 1.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn inferred_layers_match_module_nodes_in_layer_drift() {
        // `infer_layers` emits `<member>/**` globs; `layer_drift` runs on the
        // same module view where node names are `<member>` without a trailing `/`.
        let g = graph(
            &["domain", "app", "api"],
            &[("api", "app"), ("app", "domain")],
        );
        let declared = vec![
            layer("domain", &["domain", "domain/**"]),
            layer("app", &["app", "app/**"]),
            layer("api", &["api", "api/**"]),
        ];
        let derived = crate::derive::infer_layers(&g, &[]).layers;
        let drift = layer_drift(&declared, &derived, &g);
        assert_eq!(
            drift.agreement,
            Some(1.0),
            "derived layers must match view nodes themselves, not leave them declared_only: {drift:?}"
        );
        assert!(drift.declared_only.is_empty());
        assert!(drift.derived_only.is_empty());
        assert!(drift.violated.is_empty());
    }

    #[test]
    fn custom_declared_layer_names_agree_with_structurally_identical_derived_layers() {
        let g = graph(
            &["pkg-core", "pkg-engine", "pkg-cli"],
            &[("pkg-cli", "pkg-engine"), ("pkg-engine", "pkg-core")],
        );
        let declared = vec![
            layer("core", &["pkg-core", "pkg-core/**"]),
            layer("engine", &["pkg-engine", "pkg-engine/**"]),
            layer("cli", &["pkg-cli", "pkg-cli/**"]),
        ];
        let derived = crate::derive::infer_layers(&g, &[]).layers;
        let derived_names: Vec<&str> = derived.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(derived_names, ["layer-0", "layer-1", "layer-2"]);
        let drift = layer_drift(&declared, &derived, &g);
        assert_eq!(drift.agreement, Some(1.0), "identical partition: {drift:?}");
        assert!(drift.violated.is_empty(), "no drift: {drift:?}");
        assert!(drift.declared_only.is_empty());
        assert!(drift.derived_only.is_empty());
    }

    #[test]
    fn structural_alignment_reports_only_drifted_node_in_violated() {
        let g = graph(&["core/types", "engine/helper", "engine/app"], &[]);
        let declared = vec![layer("core", &["core/**"]), layer("engine", &["engine/**"])];
        let derived = vec![
            derived_layer("layer-0", &["core/types", "engine/helper"]),
            derived_layer("layer-1", &["engine/app"]),
        ];
        let drift = layer_drift(&declared, &derived, &g);
        assert_eq!(drift.violated, ["engine/helper"]);
        assert!(drift.declared_only.is_empty());
        assert!(drift.derived_only.is_empty());
        let agreement = drift.agreement.expect("agreement present");
        assert!(
            agreement < 1.0,
            "drifted partition must have agreement < 1.0"
        );
        assert!((agreement - 2.0 / 3.0).abs() < 1e-9, "got {agreement}");
    }

    #[test]
    fn structural_alignment_is_injective_when_derived_splits_declared_layer() {
        let g = graph(&["core/a", "core/b", "core/c"], &[]);
        let declared = vec![layer("core", &["core/**"])];
        let derived = vec![
            derived_layer("layer-0", &["core/a", "core/b"]),
            derived_layer("layer-1", &["core/c"]),
        ];
        let drift = layer_drift(&declared, &derived, &g);
        assert_eq!(drift.violated, ["core/c"]);
        assert!(drift.declared_only.is_empty());
        assert!(drift.derived_only.is_empty());
        let agreement = drift.agreement.expect("agreement present");
        assert!((agreement - 2.0 / 3.0).abs() < 1e-9, "got {agreement}");
    }

    #[test]
    fn signature_is_stable() {
        let f: fn(&[LayerConfig], &[LayerConfig], &Graph) -> LayerDrift = layer_drift;
        let _ = f;
    }

    #[test]
    fn structural_alignment_is_globally_optimal_regardless_of_layer_name_order() {
        // Adversarial naming where naive greedy (layer-0 -> aaa) would only
        // agree on 1/3 nodes instead of the optimal 2/3 (layer-0 -> zzz, layer-1 -> aaa).
        let g = graph(&["zzz/types", "aaa/helper", "aaa/app"], &[]);
        let declared = vec![layer("aaa", &["aaa/**"]), layer("zzz", &["zzz/**"])];
        let derived = vec![
            derived_layer("layer-0", &["zzz/types", "aaa/helper"]),
            derived_layer("layer-1", &["aaa/app"]),
        ];
        let drift = layer_drift(&declared, &derived, &g);
        assert_eq!(drift.violated, ["aaa/helper"]);
        let agreement = drift.agreement.expect("agreement present");
        assert!((agreement - 2.0 / 3.0).abs() < 1e-9, "got {agreement}");
    }

    #[test]
    fn structural_alignment_breaks_equal_overlap_ties_by_exact_name() {
        let g = graph(&["a/1", "a/2", "b/1", "b/2"], &[]);
        let declared = vec![layer("core", &["a/**"]), layer("engine", &["b/**"])];
        let derived = vec![
            derived_layer("core", &["a/1", "b/1"]),
            derived_layer("engine", &["a/2", "b/2"]),
        ];
        let drift = layer_drift(&declared, &derived, &g);
        assert_eq!(drift.violated, ["a/2", "b/1"]);
        assert!((drift.agreement.unwrap() - 0.5).abs() < 1e-9);
    }
}
