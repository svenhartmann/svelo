//! Deterministic, static testability analysis over a dependency [`Graph`]
//! and [`Report`] without filesystem access or test execution.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use svelo_core::{FindingKind, Graph, NodeId, NodeKind, QualitySubAttribute, Report, Severity};

/// Rule identifier for production modules without an associated test file.
pub const RULE_UNTESTED_MODULE: &str = "testability-untested-module";

/// Rule identifier for production modules with high concrete outgoing coupling.
pub const RULE_HIGH_CONCRETE_FAN_OUT: &str = "testability-high-concrete-fan-out";

/// Production fan-in threshold at or above which an untested module is flagged.
pub const HIGH_FAN_IN_THRESHOLD: usize = 4;

/// Concrete outgoing dependency threshold at or above which a module is flagged.
pub const HIGH_CONCRETE_FAN_OUT_THRESHOLD: usize = 12;

/// Explicit epistemic limitation attached to every [`TestabilityReport`].
pub const TESTABILITY_LIMITATION: &str =
    "Static test-file association heuristics do not replace measured test coverage.";

/// A deterministic static testability finding for a production file node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestabilityFinding {
    pub id: String,
    pub rule: String,
    pub node: String,
    pub severity: Severity,
    pub sub_attribute: QualitySubAttribute,
    pub message: String,
    pub fingerprint: String,
}

/// Aggregated static testability KPIs, limitation note, and sorted findings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestabilityReport {
    pub production_modules: usize,
    pub modules_with_tests: usize,
    /// Production modules with `fan_in >= 4` and no statically associated test file.
    pub untested_high_fan_in: usize,
    /// Production modules with `fan_out >= 12` concrete internal/external dependencies.
    pub high_concrete_fan_out: usize,
    pub limitation: String,
    pub findings: Vec<TestabilityFinding>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileRole {
    Production,
    Test,
    Fixture,
    External,
}

#[derive(Debug, Clone, Copy)]
struct FileInfo<'a> {
    role: FileRole,
    dir: &'a str,
    stem: &'a str,
    ext: &'a str,
}

#[derive(Default)]
struct TestIndex<'a> {
    by_dir_stem: HashSet<(Cow<'a, str>, &'a str)>,
    by_root_stem_ext: HashSet<(&'a str, &'a str, &'a str)>,
}

impl<'a> TestIndex<'a> {
    fn insert_test(&mut self, dir: &'a str, stem: &'a str, ext: &'a str) {
        self.by_dir_stem.insert((Cow::Borrowed(dir), stem));
        self.insert_stripped_test_dir(dir, stem);
        self.insert_mirrored_dirs(dir, stem, ext);
    }

    fn insert_stripped_test_dir(&mut self, dir: &str, stem: &'a str) {
        let mut kept = Vec::new();
        let mut stripped = false;
        for seg in dir.split('/') {
            if matches!(seg, "__tests__" | "__specs__") {
                stripped = true;
            } else if !seg.is_empty() {
                kept.push(seg);
            }
        }
        if stripped {
            self.by_dir_stem.insert((Cow::Owned(kept.join("/")), stem));
        }
    }

    fn insert_mirrored_dirs(&mut self, dir: &'a str, stem: &'a str, ext: &'a str) {
        let segments: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
        for (idx, &seg) in segments.iter().enumerate() {
            if seg == "test" && idx > 0 && segments[idx - 1] == "src" {
                let mut main_segs = segments.clone();
                main_segs[idx] = "main";
                self.by_dir_stem
                    .insert((Cow::Owned(main_segs.join("/")), stem));

                let mut src_segs = segments.clone();
                src_segs.remove(idx);
                self.by_dir_stem
                    .insert((Cow::Owned(src_segs.join("/")), stem));
                return;
            }
            if matches!(seg, "tests" | "specs")
                || (matches!(seg, "test" | "spec") && (idx == 0 || segments[idx - 1] != "src"))
            {
                let prefix = prefix_before_segment(dir, idx);
                self.by_root_stem_ext.insert((prefix, stem, ext));
                let mut src_segs = segments.clone();
                src_segs[idx] = "src";
                self.by_dir_stem
                    .insert((Cow::Owned(src_segs.join("/")), stem));
                return;
            }
        }
    }

    fn has_test(&self, dir: &'a str, stem: &'a str, ext: &'a str) -> bool {
        if self.by_dir_stem.contains(&(Cow::Borrowed(dir), stem)) {
            return true;
        }
        let root_prefix = prod_root_prefix(dir);
        self.by_root_stem_ext.contains(&(root_prefix, stem, ext))
    }
}

struct GraphIndex<'a> {
    id_to_idx: HashMap<NodeId, usize>,
    infos: Vec<FileInfo<'a>>,
    test_index: TestIndex<'a>,
}

/// Analyze static testability signals in `O(V + E)` time without touching the filesystem.
pub fn analyze_testability(graph: &Graph, report: &Report) -> TestabilityReport {
    analyze_testability_with_inline_tests(graph, report, &HashSet::new())
}

/// Analyze static testability signals in `O(V + E)` time, additionally treating
/// file node names in `inline_tested` (e.g. Rust modules declaring `#[cfg(test)]`)
/// as covered by unit tests and exempting Rust module-facade hubs (`lib.rs`, `mod.rs`)
/// from `testability-high-concrete-fan-out`.
pub fn analyze_testability_with_inline_tests(
    graph: &Graph,
    report: &Report,
    inline_tested: &HashSet<String>,
) -> TestabilityReport {
    let indexed = index_graph(graph);
    let in_cycle = collect_cyclic_flags(graph, report, &indexed.id_to_idx);
    let (fan_in, fan_out) = count_degrees(graph, &indexed.id_to_idx, &indexed.infos);

    let mut out = TestabilityReport {
        production_modules: 0,
        modules_with_tests: 0,
        untested_high_fan_in: 0,
        high_concrete_fan_out: 0,
        limitation: TESTABILITY_LIMITATION.to_string(),
        findings: Vec::new(),
    };

    for (idx, node) in graph.nodes.iter().enumerate() {
        let info = indexed.infos[idx];
        if node.kind != NodeKind::File || info.role != FileRole::Production {
            continue;
        }
        out.production_modules += 1;
        let tested = indexed.test_index.has_test(info.dir, info.stem, info.ext)
            || inline_tested.contains(&node.name);
        let is_rust_facade = info.ext == "rs" && matches!(info.stem, "lib" | "mod");
        let concrete_fan_out = if is_rust_facade { 0 } else { fan_out[idx] };
        evaluate_node(
            &node.name,
            tested,
            fan_in[idx],
            concrete_fan_out,
            in_cycle[idx],
            &mut out,
        );
    }

    out.findings.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn index_graph(graph: &Graph) -> GraphIndex<'_> {
    let mut id_to_idx = HashMap::with_capacity(graph.nodes.len());
    let mut infos = Vec::with_capacity(graph.nodes.len());
    let mut test_index = TestIndex::default();

    for (idx, node) in graph.nodes.iter().enumerate() {
        id_to_idx.insert(node.id, idx);
        let info = if node.kind == NodeKind::File {
            classify_file(&node.name)
        } else {
            FileInfo {
                role: FileRole::External,
                dir: "",
                stem: "",
                ext: "",
            }
        };
        if info.role == FileRole::Test {
            test_index.insert_test(info.dir, info.stem, info.ext);
        }
        infos.push(info);
    }

    GraphIndex {
        id_to_idx,
        infos,
        test_index,
    }
}

fn evaluate_node(
    node_name: &str,
    tested: bool,
    fan_in: usize,
    fan_out: usize,
    in_cycle: bool,
    out: &mut TestabilityReport,
) {
    if tested {
        out.modules_with_tests += 1;
    } else {
        let high_fi = fan_in >= HIGH_FAN_IN_THRESHOLD;
        if high_fi {
            out.untested_high_fan_in += 1;
        }
        if high_fi || in_cycle {
            let message = untested_message(node_name, fan_in, high_fi, in_cycle);
            out.findings
                .push(build_finding(RULE_UNTESTED_MODULE, node_name, message));
        }
    }
    if fan_out >= HIGH_CONCRETE_FAN_OUT_THRESHOLD {
        out.high_concrete_fan_out += 1;
        let message = format!(
            "Production module '{node_name}' has {fan_out} concrete outgoing dependencies (>= {HIGH_CONCRETE_FAN_OUT_THRESHOLD}), making isolated testing harder."
        );
        out.findings.push(build_finding(
            RULE_HIGH_CONCRETE_FAN_OUT,
            node_name,
            message,
        ));
    }
}

fn untested_message(node: &str, fan_in: usize, high_fan_in: bool, in_cycle: bool) -> String {
    match (high_fan_in, in_cycle) {
        (true, true) => format!(
            "Production module '{node}' participates in a dependency cycle and has fan-in {fan_in} (>= {HIGH_FAN_IN_THRESHOLD}) with no associated test file."
        ),
        (false, true) => format!(
            "Production module '{node}' participates in a dependency cycle with no associated test file."
        ),
        _ => format!(
            "Production module '{node}' has fan-in {fan_in} (>= {HIGH_FAN_IN_THRESHOLD}) with no associated test file."
        ),
    }
}

fn collect_cyclic_flags(
    graph: &Graph,
    report: &Report,
    id_to_idx: &HashMap<NodeId, usize>,
) -> Vec<bool> {
    let cyclic_names: HashSet<&str> = report
        .findings
        .iter()
        .filter(|f| f.kind == FindingKind::Cycle)
        .flat_map(|f| f.nodes.iter().map(String::as_str))
        .collect();
    if cyclic_names.is_empty() {
        return vec![false; graph.nodes.len()];
    }

    // State machine: 0 = unvisited, 1 = visiting (cycle guard), 2 = clean, 3 = cyclic.
    let mut states = vec![0u8; graph.nodes.len()];
    (0..graph.nodes.len())
        .map(|idx| resolve_cycle_flag(idx, graph, id_to_idx, &cyclic_names, &mut states))
        .collect()
}

fn resolve_cycle_flag(
    start: usize,
    graph: &Graph,
    id_to_idx: &HashMap<NodeId, usize>,
    cyclic_names: &HashSet<&str>,
    states: &mut [u8],
) -> bool {
    let mut trail = Vec::new();
    let mut cur = start;
    let result = loop {
        match states[cur] {
            3 => break true,
            2 | 1 => break false,
            _ => {}
        }
        if cyclic_names.contains(graph.nodes[cur].name.as_str()) {
            states[cur] = 3;
            break true;
        }
        states[cur] = 1;
        trail.push(cur);
        let Some(parent_id) = graph.nodes[cur].parent else {
            break false;
        };
        let Some(&parent_idx) = id_to_idx.get(&parent_id) else {
            break false;
        };
        cur = parent_idx;
    };
    let final_state = if result { 3 } else { 2 };
    for node_idx in trail {
        states[node_idx] = final_state;
    }
    result
}

fn count_degrees(
    graph: &Graph,
    id_to_idx: &HashMap<NodeId, usize>,
    infos: &[FileInfo<'_>],
) -> (Vec<usize>, Vec<usize>) {
    let mut seen_edges: HashSet<(NodeId, NodeId)> = HashSet::with_capacity(graph.edges.len());
    let mut fan_in = vec![0usize; graph.nodes.len()];
    let mut fan_out = vec![0usize; graph.nodes.len()];

    for edge in &graph.edges {
        if edge.from == edge.to || !seen_edges.insert((edge.from, edge.to)) {
            continue;
        }
        let (Some(&from_idx), Some(&to_idx)) = (id_to_idx.get(&edge.from), id_to_idx.get(&edge.to))
        else {
            continue;
        };
        if graph.nodes[from_idx].kind != NodeKind::File
            || graph.nodes[to_idx].kind != NodeKind::File
        {
            continue;
        }
        if infos[from_idx].role == FileRole::Production {
            fan_out[from_idx] += 1;
            if infos[to_idx].role == FileRole::Production {
                fan_in[to_idx] += 1;
            }
        }
    }
    (fan_in, fan_out)
}

fn classify_file(path: &str) -> FileInfo<'_> {
    if path.ends_with("/*") {
        return FileInfo {
            role: FileRole::External,
            dir: "",
            stem: "",
            ext: "",
        };
    }
    let normalized = path.strip_prefix("./").unwrap_or(path);
    let (dir, base, ext) = split_path(normalized);
    match classify_dir(dir) {
        Some(FileRole::Fixture) => FileInfo {
            role: FileRole::Fixture,
            dir,
            stem: base,
            ext,
        },
        Some(FileRole::Test) => FileInfo {
            role: FileRole::Test,
            dir,
            stem: strip_test_affix(base, ext).unwrap_or(base),
            ext,
        },
        _ => match strip_test_affix(base, ext) {
            Some(subject) => FileInfo {
                role: FileRole::Test,
                dir,
                stem: subject,
                ext,
            },
            None => FileInfo {
                role: FileRole::Production,
                dir,
                stem: base,
                ext,
            },
        },
    }
}

fn split_path(path: &str) -> (&str, &str, &str) {
    let (dir, file) = match path.rfind('/') {
        Some(idx) => (&path[..idx], &path[idx + 1..]),
        None => ("", path),
    };
    match file.rfind('.') {
        Some(dot) if dot > 0 => (dir, &file[..dot], &file[dot + 1..]),
        _ => (dir, file, ""),
    }
}

fn classify_dir(dir: &str) -> Option<FileRole> {
    if dir.is_empty() {
        return None;
    }
    let mut is_test = false;
    let mut prev: Option<&str> = None;
    for (idx, seg) in dir.split('/').filter(|s| !s.is_empty()).enumerate() {
        if is_fixture_segment(seg) {
            return Some(FileRole::Fixture);
        }
        if matches!(
            seg,
            "tests"
                | "__tests__"
                | "specs"
                | "__specs__"
                | "integrationTest"
                | "androidTest"
                | "unitTest"
        ) || (matches!(seg, "test" | "spec") && (idx == 0 || prev == Some("src")))
        {
            is_test = true;
        }
        prev = Some(seg);
    }
    is_test.then_some(FileRole::Test)
}

fn is_fixture_segment(seg: &str) -> bool {
    seg.eq_ignore_ascii_case("fixtures")
        || seg.eq_ignore_ascii_case("fixture")
        || seg.eq_ignore_ascii_case("__fixtures__")
        || seg.eq_ignore_ascii_case("testdata")
        || seg.eq_ignore_ascii_case("test_data")
        || seg.eq_ignore_ascii_case("testfixtures")
}

fn strip_test_affix<'a>(base: &'a str, ext: &str) -> Option<&'a str> {
    const DELIMITED: [&str; 12] = [
        ".tests", ".test", ".specs", ".spec", "_tests", "_test", "_specs", "_spec", "-tests",
        "-test", "-specs", "-spec",
    ];
    for suffix in DELIMITED {
        if let Some(stem) = base.strip_suffix(suffix).filter(|s| !s.is_empty()) {
            return Some(stem);
        }
    }
    if ext.eq_ignore_ascii_case("py")
        && let Some(stem) = base.strip_prefix("test_").filter(|s| !s.is_empty())
    {
        return Some(stem);
    }
    for suffix in ["Tests", "Test", "Specs", "Spec"] {
        if let Some(stem) = base.strip_suffix(suffix).filter(|s| {
            s.bytes()
                .last()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        }) {
            return Some(stem);
        }
    }
    base.strip_prefix("Test")
        .filter(|s| s.bytes().next().is_some_and(|b| b.is_ascii_uppercase()))
}

fn prefix_before_segment(dir: &str, target_idx: usize) -> &str {
    if target_idx == 0 {
        return "";
    }
    let mut seen = 0usize;
    let mut pos = 0usize;
    for part in dir.split('/') {
        if !part.is_empty() {
            if seen == target_idx {
                return dir[..pos].trim_end_matches('/');
            }
            seen += 1;
        }
        pos += part.len() + 1;
    }
    ""
}

fn prod_root_prefix(dir: &str) -> &str {
    if dir == "src" || dir.starts_with("src/") {
        return "";
    }
    if let Some(idx) = dir.find("/src/") {
        return &dir[..idx];
    }
    if let Some(prefix) = dir.strip_suffix("/src") {
        return prefix;
    }
    ""
}

fn build_finding(rule: &str, node: &str, message: String) -> TestabilityFinding {
    let mut digest = Sha256::new();
    for part in [rule, node] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part.as_bytes());
    }
    TestabilityFinding {
        id: format!("{rule}:{node}"),
        rule: rule.to_string(),
        node: node.to_string(),
        severity: Severity::Warning,
        sub_attribute: QualitySubAttribute::Testability,
        message,
        fingerprint: format!("{:x}", digest.finalize()),
    }
}
