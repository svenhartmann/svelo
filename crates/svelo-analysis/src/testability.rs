//! Deterministic, static testability analysis over a dependency [`Graph`]
//! and [`Report`] without filesystem access or test execution.

use std::borrow::Cow;
use std::cmp::Ordering;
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

/// One fixed concrete fan-out histogram bucket across production modules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanOutBucket {
    pub label: String,
    pub min: usize,
    pub max: Option<usize>,
    pub count: usize,
    pub exceeds_threshold: bool,
}

impl FanOutBucket {
    /// Fixed 5 zero-count buckets covering `0-3`, `4-7`, `8-11`, `12-15`, and `16+`.
    pub fn empty_set() -> Vec<Self> {
        [
            ("0-3", 0, Some(3)),
            ("4-7", 4, Some(7)),
            ("8-11", 8, Some(11)),
            ("12-15", 12, Some(15)),
            ("16+", 16, None),
        ]
        .into_iter()
        .map(|(label, min, max)| Self {
            label: label.to_string(),
            min,
            max,
            count: 0,
            exceeds_threshold: min >= HIGH_CONCRETE_FAN_OUT_THRESHOLD,
        })
        .collect()
    }

    /// Bucket index in `0..5` for a concrete fan-out count in `O(1)`.
    pub const fn bucket_index(fan_out: usize) -> usize {
        let idx = fan_out / 4;
        if idx < 4 { idx } else { 4 }
    }
}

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
    #[serde(default)]
    pub metric_value: Option<usize>,
    #[serde(default)]
    pub metric_threshold: Option<usize>,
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
    /// Fixed 5-bucket concrete fan-out histogram across all `production_modules`.
    #[serde(default)]
    pub fan_out_buckets: Vec<FanOutBucket>,
    pub limitation: String,
    pub findings: Vec<TestabilityFinding>,
}

/// Optional static hints collected outside the dependency graph (e.g. inline
/// `#[cfg(test)]` files, out-of-line `#[cfg(test)] mod` targets, disk
/// `tests/*.rs` files excluded from the architecture graph, and Rust files
/// without executable function definitions).
#[derive(Debug, Default, Clone)]
pub struct TestabilityHints {
    /// Graph file node names that contain inline tests (e.g. Rust `#[cfg(test)]`).
    pub inline_tested: HashSet<String>,
    /// Graph file node names that are test-only modules (e.g. out-of-line
    /// `#[cfg(test)] mod <name>;` targets) excluded from production counts.
    pub excluded_test_files: HashSet<String>,
    /// Additional graph-relative test file paths discovered outside the graph
    /// (e.g. `crates/*/tests/*.rs` when `**/tests/**` is excluded from the graph).
    pub extra_test_files: Vec<String>,
    /// Graph file node names containing no executable function definitions
    /// (e.g. Rust type/re-export/trait-signature modules), exempted from
    /// `testability-untested-module` while remaining in `production_modules`.
    pub data_only_files: HashSet<String>,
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

impl FileInfo<'_> {
    fn is_rust_facade(self) -> bool {
        self.ext == "rs" && matches!(self.stem, "lib" | "mod" | "main")
    }

    fn is_rust_lib_facade(self) -> bool {
        self.ext == "rs" && self.stem == "lib"
    }

    fn is_rust_child_of(self, parent: Self) -> bool {
        if parent.ext != "rs" || self.ext != "rs" || parent.stem.is_empty() {
            return false;
        }
        let rest = if parent.dir.is_empty() {
            self.dir
        } else {
            let Some(after_dir) = self.dir.strip_prefix(parent.dir) else {
                return false;
            };
            let Some(after_slash) = after_dir.strip_prefix('/') else {
                return false;
            };
            after_slash
        };
        rest.strip_prefix(parent.stem)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
    }
}

#[derive(Default)]
struct TestIndex<'a> {
    by_dir_stem: HashSet<(Cow<'a, str>, &'a str)>,
    by_root_stem_ext: HashSet<(&'a str, &'a str, &'a str)>,
    split_by_dir_ext: HashMap<(&'a str, &'a str), Vec<&'a str>>,
}

impl<'a> TestIndex<'a> {
    fn insert_test(&mut self, dir: &'a str, stem: &'a str, ext: &'a str) {
        if stem.is_empty() {
            return;
        }
        self.by_dir_stem.insert((Cow::Borrowed(dir), stem));
        self.split_by_dir_ext
            .entry((dir, ext))
            .or_default()
            .push(stem);
        self.insert_stripped_test_dir(dir, stem);
        self.insert_mirrored_dirs(dir, stem, ext);
    }

    fn finish(&mut self) {
        for stems in self.split_by_dir_ext.values_mut() {
            stems.sort_unstable();
            stems.dedup();
        }
    }

    fn insert_stripped_test_dir(&mut self, dir: &str, stem: &'a str) {
        let mut kept = Vec::new();
        let mut stripped = false;
        for seg in dir.split('/') {
            if matches!(seg, "__tests__" | "__specs__" | "tests") {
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
        if self.by_root_stem_ext.contains(&(root_prefix, stem, ext)) {
            return true;
        }
        self.has_split_sibling(dir, stem, ext)
    }

    fn has_split_sibling(&self, dir: &'a str, stem: &'a str, ext: &'a str) -> bool {
        let Some(stems) = self.split_by_dir_ext.get(&(dir, ext)) else {
            return false;
        };
        let idx = stems.partition_point(|cand| Self::cmp_with_underscore(cand, stem).is_lt());
        stems.get(idx).is_some_and(|cand| {
            cand.len() > stem.len() && cand.starts_with(stem) && cand.as_bytes()[stem.len()] == b'_'
        })
    }

    fn cmp_with_underscore(cand: &str, stem: &str) -> Ordering {
        let (a, b) = (cand.as_bytes(), stem.as_bytes());
        let common = a.len().min(b.len());
        match a[..common].cmp(&b[..common]) {
            Ordering::Equal => {
                if a.len() <= b.len() {
                    Ordering::Less
                } else {
                    a[b.len()].cmp(&b'_')
                }
            }
            ord => ord,
        }
    }
}

struct GraphIndex<'a> {
    id_to_idx: HashMap<NodeId, usize>,
    infos: Vec<FileInfo<'a>>,
    test_index: TestIndex<'a>,
}

struct HintsRef<'a> {
    inline_tested: &'a HashSet<String>,
    excluded_test_files: &'a HashSet<String>,
    extra_test_files: &'a [String],
    data_only_files: &'a HashSet<String>,
}

struct NodeEval {
    tested: bool,
    suppress_untested: bool,
    fan_in: usize,
    fan_out: usize,
    in_cycle: bool,
}

/// Analyze static testability signals in `O(V + E)` time without touching the filesystem.
pub fn analyze_testability(graph: &Graph, report: &Report) -> TestabilityReport {
    analyze_testability_with_hints(graph, report, &TestabilityHints::default())
}

/// Analyze static testability signals in `O(V + E)` time, additionally treating
/// file node names in `inline_tested` (e.g. Rust modules declaring `#[cfg(test)]`)
/// as covered by unit tests and exempting Rust module-facade hubs (`lib.rs`,
/// `mod.rs`, `main.rs`) and Rust-2018 parent-module child edges from
/// `testability-high-concrete-fan-out`.
pub fn analyze_testability_with_inline_tests(
    graph: &Graph,
    report: &Report,
    inline_tested: &HashSet<String>,
) -> TestabilityReport {
    let empty = HashSet::new();
    analyze_with(
        graph,
        report,
        HintsRef {
            inline_tested,
            excluded_test_files: &empty,
            extra_test_files: &[],
            data_only_files: &empty,
        },
    )
}

/// Analyze static testability signals in `O(V + E)` time using externally
/// gathered [`TestabilityHints`] (inline tests, out-of-line `#[cfg(test)] mod`
/// exclusions, extra disk `tests/*.rs` paths, and `data_only_files`).
pub fn analyze_testability_with_hints(
    graph: &Graph,
    report: &Report,
    hints: &TestabilityHints,
) -> TestabilityReport {
    analyze_with(
        graph,
        report,
        HintsRef {
            inline_tested: &hints.inline_tested,
            excluded_test_files: &hints.excluded_test_files,
            extra_test_files: &hints.extra_test_files,
            data_only_files: &hints.data_only_files,
        },
    )
}

fn analyze_with(graph: &Graph, report: &Report, hints: HintsRef<'_>) -> TestabilityReport {
    let indexed = index_graph(graph, hints.excluded_test_files, hints.extra_test_files);
    let in_cycle = collect_cyclic_flags(graph, report, &indexed.id_to_idx);
    let (fan_in, fan_out) = count_degrees(graph, &indexed.id_to_idx, &indexed.infos);

    let mut out = TestabilityReport {
        production_modules: 0,
        modules_with_tests: 0,
        untested_high_fan_in: 0,
        high_concrete_fan_out: 0,
        fan_out_buckets: FanOutBucket::empty_set(),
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
            || hints.inline_tested.contains(&node.name);
        let suppress_untested =
            info.is_rust_lib_facade() || hints.data_only_files.contains(&node.name);
        let concrete_fan_out = if info.is_rust_facade() {
            0
        } else {
            fan_out[idx]
        };
        evaluate_node(
            &node.name,
            NodeEval {
                tested,
                suppress_untested,
                fan_in: fan_in[idx],
                fan_out: concrete_fan_out,
                in_cycle: in_cycle[idx],
            },
            &mut out,
        );
    }

    out.findings.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn index_graph<'a>(
    graph: &'a Graph,
    excluded_test_files: &HashSet<String>,
    extra_test_files: &'a [String],
) -> GraphIndex<'a> {
    let mut id_to_idx = HashMap::with_capacity(graph.nodes.len());
    let mut infos = Vec::with_capacity(graph.nodes.len());
    let mut test_index = TestIndex::default();

    for (idx, node) in graph.nodes.iter().enumerate() {
        id_to_idx.insert(node.id, idx);
        let mut info = if node.kind == NodeKind::File {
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
        } else if info.role == FileRole::Production && excluded_test_files.contains(&node.name) {
            info.role = FileRole::Test;
        }
        infos.push(info);
    }

    for extra in extra_test_files {
        let info = classify_file(extra);
        if info.role == FileRole::Test {
            test_index.insert_test(info.dir, info.stem, info.ext);
        }
    }
    test_index.finish();

    GraphIndex {
        id_to_idx,
        infos,
        test_index,
    }
}

fn evaluate_node(node_name: &str, eval: NodeEval, out: &mut TestabilityReport) {
    out.fan_out_buckets[FanOutBucket::bucket_index(eval.fan_out)].count += 1;
    if eval.tested {
        out.modules_with_tests += 1;
    } else if !eval.suppress_untested {
        let high_fi = eval.fan_in >= HIGH_FAN_IN_THRESHOLD;
        if high_fi {
            out.untested_high_fan_in += 1;
        }
        if high_fi || eval.in_cycle {
            let message = untested_message(node_name, eval.fan_in, high_fi, eval.in_cycle);
            out.findings.push(build_finding(
                RULE_UNTESTED_MODULE,
                node_name,
                message,
                eval.fan_in,
                HIGH_FAN_IN_THRESHOLD,
            ));
        }
    }
    if eval.fan_out >= HIGH_CONCRETE_FAN_OUT_THRESHOLD {
        out.high_concrete_fan_out += 1;
        let message = format!(
            "Production module '{node_name}' has {} concrete outgoing dependencies (>= {HIGH_CONCRETE_FAN_OUT_THRESHOLD}), making isolated testing harder.",
            eval.fan_out
        );
        out.findings.push(build_finding(
            RULE_HIGH_CONCRETE_FAN_OUT,
            node_name,
            message,
            eval.fan_out,
            HIGH_CONCRETE_FAN_OUT_THRESHOLD,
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
            let to = infos[to_idx];
            if matches!(to.role, FileRole::Production | FileRole::External)
                && !to.is_rust_child_of(infos[from_idx])
            {
                fan_out[from_idx] += 1;
            }
            if to.role == FileRole::Production {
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
    if matches!(classify_dir(dir), Some(FileRole::Fixture)) || is_test_helper_stem(base) {
        return FileInfo {
            role: FileRole::Fixture,
            dir,
            stem: base,
            ext,
        };
    }
    if is_standalone_test_stem(base) {
        return FileInfo {
            role: FileRole::Test,
            dir,
            stem: "",
            ext,
        };
    }
    if matches!(classify_dir(dir), Some(FileRole::Test)) {
        return FileInfo {
            role: FileRole::Test,
            dir,
            stem: strip_test_affix(base, ext).unwrap_or(base),
            ext,
        };
    }
    match strip_test_affix(base, ext) {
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
    const SUFFIX: &str = "-test-support";
    const FIXTURE_DIRS: [&str; 13] = [
        "fixtures",
        "fixture",
        "__fixtures__",
        "testdata",
        "test_data",
        "testfixtures",
        "test_support",
        "test-support",
        "test_utils",
        "test-utils",
        "test_helpers",
        "test-helpers",
        "testhelpers",
    ];
    FIXTURE_DIRS.iter().any(|dir| seg.eq_ignore_ascii_case(dir))
        || (seg.len() > SUFFIX.len()
            && seg.is_char_boundary(seg.len() - SUFFIX.len())
            && seg[seg.len() - SUFFIX.len()..].eq_ignore_ascii_case(SUFFIX))
}

fn is_test_helper_stem(base: &str) -> bool {
    const HELPER_STEMS: [&str; 10] = [
        "test_helper",
        "test_helpers",
        "tests_helper",
        "tests_helpers",
        "spec_helper",
        "spec_helpers",
        "test_support",
        "test_util",
        "test_utils",
        "conftest",
    ];
    HELPER_STEMS
        .iter()
        .any(|stem| base.eq_ignore_ascii_case(stem))
}

fn is_standalone_test_stem(base: &str) -> bool {
    const STANDALONE: [&str; 4] = ["test", "tests", "spec", "specs"];
    STANDALONE
        .iter()
        .any(|stem| base.eq_ignore_ascii_case(stem))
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

fn build_finding(
    rule: &str,
    node: &str,
    message: String,
    metric_value: usize,
    metric_threshold: usize,
) -> TestabilityFinding {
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
        metric_value: Some(metric_value),
        metric_threshold: Some(metric_threshold),
    }
}
