//! Rust-specific static testability hints collected outside the dependency
//! graph: inline `#[cfg(test)]` blocks, out-of-line `#[cfg(test)] mod <name>;`
//! targets, and bounded, symlink-safe disk `tests/*.rs` discovery.
//!
//! Kept as a sibling module under `quality_goals_sources.rs` to stay below the
//! per-module compactness ceiling without touching `lib.rs`. Imports target
//! external workspace crates only (never `super::*` or `crate::*` re-exports)
//! so no file cycle is introduced under `deny_cycles = "file"`.

use std::collections::{BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};

use svelo_analysis::{TestabilityHints, TestabilityReport, analyze_testability_with_hints};
use svelo_core::{Config, Graph, NodeKind, Report};
use svelo_flow_common::project_files;

const MAX_INLINE_TEST_FILE_BYTES: u64 = 1024 * 1024;
const MAX_INLINE_TEST_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const MAX_INLINE_TEST_PROBES: usize = 8192;
const MAX_SOURCE_ROOTS: usize = 32;
const MAX_SOURCE_ROOT_PROBES: usize = 64;
const MAX_DISK_TESTS_DEPTH: usize = 6;
const MAX_DISK_TESTS_ENTRIES: usize = 4096;
const MAX_DISK_TESTS_FILES: usize = 2048;

struct RustFileScan {
    has_cfg_test: bool,
    has_prod_fn: bool,
    out_of_line_mods: Vec<(String, Option<String>)>,
}

struct DiskWalkBudget<'a> {
    remaining_entries: usize,
    remaining_files: usize,
    out: &'a mut Vec<String>,
}

impl<'a> DiskWalkBudget<'a> {
    fn new(out: &'a mut Vec<String>) -> Self {
        Self {
            remaining_entries: MAX_DISK_TESTS_ENTRIES,
            remaining_files: MAX_DISK_TESTS_FILES,
            out,
        }
    }

    fn take_entry(&mut self) -> bool {
        if self.remaining_entries == 0 || self.remaining_files == 0 {
            return false;
        }
        self.remaining_entries -= 1;
        true
    }

    fn push_file(&mut self, path: String) -> bool {
        if self.remaining_files == 0 {
            return false;
        }
        self.remaining_files -= 1;
        self.out.push(path);
        true
    }

    fn collect_nested_src_test_prefixes(node_name: &str, out: &mut BTreeSet<String>) {
        let Some((dir, _)) = node_name.rsplit_once('/') else {
            return;
        };
        let Some(src_end) = Self::src_root_end(dir) else {
            return;
        };
        let mut cur = dir[..src_end].to_string();
        out.insert(format!("{cur}/tests"));
        let tail = dir[src_end..].strip_prefix('/').unwrap_or("");
        for (depth, seg) in tail.split('/').filter(|s| !s.is_empty()).enumerate() {
            if depth >= MAX_DISK_TESTS_DEPTH || seg == "tests" {
                break;
            }
            cur.push('/');
            cur.push_str(seg);
            out.insert(format!("{cur}/tests"));
        }
    }

    fn src_root_end(dir: &str) -> Option<usize> {
        if dir == "src" || dir.starts_with("src/") {
            return Some(3);
        }
        if let Some(idx) = dir.find("/src/") {
            return Some(idx + 4);
        }
        dir.ends_with("/src").then_some(dir.len())
    }
}

/// Run static testability analysis over `graph` and `report`, enriched with
/// bounded, symlink-safe Rust inline/out-of-line/disk test hints collected
/// under `root`.
pub fn analyze_testability_project(
    root: &Path,
    config: &Config,
    graph: &Graph,
    report: &Report,
) -> TestabilityReport {
    let hints = collect_rust_testability_hints(root, config, graph);
    analyze_testability_with_hints(graph, report, &hints)
}

/// Collect inline `#[cfg(test)]` files, out-of-line `#[cfg(test)] mod` target
/// files, fn-free `data_only_files`, and disk `tests/*.rs` (crate-level and
/// nested `src/**/tests/*.rs`) files for all Rust crates present in `graph`.
pub(super) fn collect_rust_testability_hints(
    root: &Path,
    config: &Config,
    graph: &Graph,
) -> TestabilityHints {
    let mut hints = TestabilityHints::default();
    let mut known_rs: HashSet<&str> = HashSet::new();
    let mut crate_test_prefixes: BTreeSet<String> = BTreeSet::new();
    let mut nested_test_prefixes: BTreeSet<String> = BTreeSet::new();

    for node in &graph.nodes {
        if node.kind == NodeKind::File && node.name.ends_with(".rs") {
            known_rs.insert(node.name.as_str());
            let crate_prefix = crate_root_prefix(&node.name);
            let crate_tests = if crate_prefix.is_empty() {
                "tests".to_string()
            } else {
                format!("{crate_prefix}/tests")
            };
            crate_test_prefixes.insert(crate_tests);
            DiskWalkBudget::collect_nested_src_test_prefixes(&node.name, &mut nested_test_prefixes);
        }
    }
    if known_rs.is_empty() {
        return hints;
    }

    let source_roots = resolve_source_roots(root, config);
    scan_graph_rust_files(root, &source_roots, graph, &known_rs, &mut hints);
    let ordered: Vec<String> = crate_test_prefixes
        .into_iter()
        .chain(nested_test_prefixes)
        .collect();
    collect_disk_tests(root, &source_roots, &ordered, &mut hints.extra_test_files);
    hints
}

fn normalize_source_root(raw: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn is_existing_no_follow_dir(root: &Path, rel_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        DiskWalkBudget::open_no_follow_dir(root, rel_dir).is_some()
    }
    #[cfg(not(unix))]
    {
        DiskWalkBudget::verify_no_follow_dir(root, rel_dir).is_some()
    }
}

fn resolve_source_roots(root: &Path, config: &Config) -> Vec<PathBuf> {
    let mut seen_raw: HashSet<&str> = HashSet::new();
    let mut seen_norm: HashSet<PathBuf> = HashSet::new();
    let mut active = Vec::new();
    let mut probes = 0usize;

    for raw in &config.project.source_roots {
        if active.len() >= MAX_SOURCE_ROOTS || probes >= MAX_SOURCE_ROOT_PROBES {
            break;
        }
        if !seen_raw.insert(raw.as_str()) {
            continue;
        }
        probes += 1;
        let Some(norm) = normalize_source_root(raw) else {
            continue;
        };
        if !seen_norm.insert(norm.clone()) {
            continue;
        }
        if is_existing_no_follow_dir(root, &norm) {
            active.push(norm);
        }
    }
    active
}

fn scan_graph_rust_files(
    root: &Path,
    source_roots: &[PathBuf],
    graph: &Graph,
    known_rs: &HashSet<&str>,
    hints: &mut TestabilityHints,
) {
    let mut byte_budget = MAX_INLINE_TEST_TOTAL_BYTES;
    let mut probe_budget = MAX_INLINE_TEST_PROBES;
    for node in &graph.nodes {
        if byte_budget == 0 || probe_budget == 0 {
            break;
        }
        if node.kind != NodeKind::File || !node.name.ends_with(".rs") {
            continue;
        }
        let Some(bytes) = read_graph_rs_file(root, source_roots, &node.name, &mut probe_budget)
        else {
            continue;
        };
        byte_budget = byte_budget.saturating_sub(bytes.len());
        let scan = RustFileScanner::scan(&String::from_utf8_lossy(&bytes));
        if scan.has_cfg_test {
            hints.inline_tested.insert(node.name.clone());
        }
        if !scan.has_prod_fn {
            hints.data_only_files.insert(node.name.clone());
        }
        for (mod_name, path_attr) in scan.out_of_line_mods {
            resolve_mod_targets(
                &node.name,
                &mod_name,
                path_attr.as_deref(),
                known_rs,
                &mut hints.excluded_test_files,
            );
        }
    }
}

fn read_graph_rs_file(
    root: &Path,
    source_roots: &[PathBuf],
    node_name: &str,
    probe_budget: &mut usize,
) -> Option<Vec<u8>> {
    for rel in source_roots
        .iter()
        .map(|r| r.join(node_name))
        .chain(std::iter::once(PathBuf::from(node_name)))
    {
        if *probe_budget == 0 {
            return None;
        }
        *probe_budget -= 1;
        if let Ok(bytes) = project_files::read_repo_file(root, &rel, MAX_INLINE_TEST_FILE_BYTES) {
            return Some(bytes);
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RustTok<'a> {
    Ident(&'a str),
    RawIdent(&'a str),
    OuterAttr(&'a str),
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Semi,
    Other,
}

struct RustLexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> RustLexer<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn char_len_at(&self, idx: usize) -> usize {
        if self.bytes[idx] < 0x80 {
            1
        } else {
            self.src[idx..].chars().next().map_or(1, char::len_utf8)
        }
    }

    fn advance_char(&mut self) {
        self.pos += self.char_len_at(self.pos);
    }

    fn skip_ws_and_comments(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() {
                self.pos += 1;
            } else if self.bytes.get(self.pos..self.pos + 2) == Some(b"//") {
                self.skip_line_comment();
            } else if self.bytes.get(self.pos..self.pos + 2) == Some(b"/*") {
                self.skip_block_comment();
            } else {
                break;
            }
        }
    }

    fn skip_line_comment(&mut self) {
        self.pos += 2;
        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
            self.pos += 1;
        }
    }

    fn skip_block_comment(&mut self) {
        self.pos += 2;
        let mut depth = 1usize;
        while self.pos + 1 < self.bytes.len() && depth > 0 {
            if self.bytes[self.pos] == b'/' && self.bytes[self.pos + 1] == b'*' {
                depth += 1;
                self.pos += 2;
            } else if self.bytes[self.pos] == b'*' && self.bytes[self.pos + 1] == b'/' {
                depth -= 1;
                self.pos += 2;
            } else {
                self.pos += 1;
            }
        }
        if depth > 0 {
            self.pos = self.bytes.len();
        }
    }

    fn skip_quoted_string(&mut self) {
        self.pos += 1;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'\\' => {
                    self.pos += 1;
                    if self.pos < self.bytes.len() {
                        self.advance_char();
                    }
                }
                b'"' => {
                    self.pos += 1;
                    return;
                }
                _ => self.pos += 1,
            }
        }
    }

    fn try_skip_raw_string(&mut self) -> bool {
        let mut j = self.pos;
        if matches!(self.bytes[j], b'b' | b'c') {
            if self.bytes.get(j + 1) != Some(&b'r') {
                return false;
            }
            j += 2;
        } else if self.bytes[j] == b'r' {
            j += 1;
        } else {
            return false;
        }
        let hash_start = j;
        while self.bytes.get(j) == Some(&b'#') {
            j += 1;
        }
        if self.bytes.get(j) != Some(&b'"') {
            return false;
        }
        let hashes = j - hash_start;
        j += 1;
        while j < self.bytes.len() {
            if self.bytes[j] != b'"' {
                j += 1;
                continue;
            }
            j += 1;
            let mut matched = 0usize;
            while matched < hashes && self.bytes.get(j + matched) == Some(&b'#') {
                matched += 1;
            }
            if matched == hashes {
                self.pos = j + hashes;
                return true;
            }
            j += matched;
        }
        self.pos = self.bytes.len();
        true
    }

    fn skip_char_or_lifetime(&mut self) {
        self.pos += 1;
        let Some(&next) = self.bytes.get(self.pos) else {
            return;
        };
        if next == b'\\' {
            self.skip_escaped_char_tail();
            return;
        }
        if !matches!(next, b'\'' | b'\n' | b'\r') {
            let len = self.char_len_at(self.pos);
            if self.bytes.get(self.pos + len) == Some(&b'\'') {
                self.pos += len + 1;
                return;
            }
        }
        while self
            .bytes
            .get(self.pos)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            self.pos += 1;
        }
    }

    fn skip_escaped_char_tail(&mut self) {
        self.pos += 1;
        if self.pos < self.bytes.len() {
            self.advance_char();
        }
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'\'' => {
                    self.pos += 1;
                    return;
                }
                b'\n' | b'\r' => return,
                _ => self.pos += 1,
            }
        }
    }

    fn scan_outer_attr(&mut self) -> RustTok<'a> {
        self.pos += 2;
        let start = self.pos;
        let mut depth = 1usize;
        while self.pos < self.bytes.len() && depth > 0 {
            if self.bytes.get(self.pos..self.pos + 2) == Some(b"//") {
                self.skip_line_comment();
            } else if self.bytes.get(self.pos..self.pos + 2) == Some(b"/*") {
                self.skip_block_comment();
            } else if self.bytes[self.pos] == b'"' {
                self.skip_quoted_string();
            } else if self.bytes[self.pos] == b'\'' {
                self.skip_char_or_lifetime();
            } else if matches!(self.bytes[self.pos], b'r' | b'b' | b'c')
                && !self
                    .bytes
                    .get(self.pos.wrapping_sub(1))
                    .is_some_and(|p| p.is_ascii_alphanumeric() || *p == b'_')
                && self.try_skip_raw_string()
            {
                continue;
            } else if self.bytes[self.pos] == b'[' {
                depth += 1;
                self.pos += 1;
            } else if self.bytes[self.pos] == b']' {
                depth -= 1;
                if depth == 0 {
                    let body = &self.src[start..self.pos];
                    self.pos += 1;
                    return RustTok::OuterAttr(body);
                }
                self.pos += 1;
            } else {
                self.pos += 1;
            }
        }
        RustTok::Other
    }

    fn scan_word(&mut self) -> RustTok<'a> {
        let ch = self.bytes[self.pos];
        if matches!(ch, b'r' | b'b' | b'c') && self.try_skip_raw_string() {
            return RustTok::Other;
        }
        if matches!(ch, b'b' | b'c') && self.bytes.get(self.pos + 1) == Some(&b'"') {
            self.pos += 1;
            self.skip_quoted_string();
            return RustTok::Other;
        }
        if ch == b'b' && self.bytes.get(self.pos + 1) == Some(&b'\'') {
            self.pos += 1;
            self.skip_char_or_lifetime();
            return RustTok::Other;
        }
        if ch == b'r'
            && self.bytes.get(self.pos + 1) == Some(&b'#')
            && self
                .bytes
                .get(self.pos + 2)
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        {
            self.pos += 2;
            return RustTok::RawIdent(self.take_ascii_ident());
        }
        RustTok::Ident(self.take_ascii_ident())
    }

    fn take_ascii_ident(&mut self) -> &'a str {
        let start = self.pos;
        while self
            .bytes
            .get(self.pos)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            self.pos += 1;
        }
        &self.src[start..self.pos]
    }

    fn punct_tok(ch: u8) -> Option<RustTok<'static>> {
        match ch {
            b'(' => Some(RustTok::LParen),
            b')' => Some(RustTok::RParen),
            b'[' => Some(RustTok::LBracket),
            b']' => Some(RustTok::RBracket),
            b'{' => Some(RustTok::LBrace),
            b'}' => Some(RustTok::RBrace),
            b';' => Some(RustTok::Semi),
            _ => None,
        }
    }

    fn next_tok(&mut self) -> Option<RustTok<'a>> {
        self.skip_ws_and_comments();
        let ch = *self.bytes.get(self.pos)?;
        if let Some(punct) = Self::punct_tok(ch) {
            self.pos += 1;
            return Some(punct);
        }
        let tok = match ch {
            b'#' if self.bytes.get(self.pos + 1) == Some(&b'[') => self.scan_outer_attr(),
            b'"' => {
                self.skip_quoted_string();
                RustTok::Other
            }
            b'\'' => {
                self.skip_char_or_lifetime();
                RustTok::Other
            }
            b if b.is_ascii_alphabetic() || b == b'_' => self.scan_word(),
            _ => {
                self.advance_char();
                RustTok::Other
            }
        };
        Some(tok)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FnWatch {
    Idle,
    AfterFn,
    InSig {
        base_group: usize,
        seen_params: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CfgModWatch<'a> {
    None,
    Start,
    AfterPub,
    ExpectName,
    ExpectSemi(&'a str),
}

struct RustFileScanner<'a> {
    has_cfg_test: bool,
    has_prod_fn: bool,
    out_of_line_mods: Vec<(String, Option<String>)>,
    brace_depth: usize,
    group_depth: usize,
    cfg_test_skip_depth: Option<usize>,
    pending_cfg_test: bool,
    pending_path: Option<String>,
    cfg_mod: CfgModWatch<'a>,
    fn_watch: FnWatch,
}

impl<'a> RustFileScanner<'a> {
    fn scan(text: &'a str) -> RustFileScan {
        let mut scanner = Self {
            has_cfg_test: false,
            has_prod_fn: false,
            out_of_line_mods: Vec::new(),
            brace_depth: 0,
            group_depth: 0,
            cfg_test_skip_depth: None,
            pending_cfg_test: false,
            pending_path: None,
            cfg_mod: CfgModWatch::None,
            fn_watch: FnWatch::Idle,
        };
        let mut lexer = RustLexer::new(text);
        while let Some(tok) = lexer.next_tok() {
            scanner.step(tok);
        }
        RustFileScan {
            has_cfg_test: scanner.has_cfg_test,
            has_prod_fn: scanner.has_prod_fn,
            out_of_line_mods: scanner.out_of_line_mods,
        }
    }

    fn step(&mut self, tok: RustTok<'a>) {
        if self.cfg_test_skip_depth.is_some() {
            self.step_cfg_test_skip(tok);
            return;
        }
        if let RustTok::OuterAttr(body) = tok {
            self.step_outer_attr(body);
            return;
        }
        if self.pending_cfg_test {
            self.step_pending_cfg_test(tok);
            return;
        }
        self.pending_path = None;
        self.step_prod_tok(tok);
    }

    fn step_cfg_test_skip(&mut self, tok: RustTok<'a>) {
        match tok {
            RustTok::LBrace => self.brace_depth += 1,
            RustTok::RBrace => {
                self.brace_depth = self.brace_depth.saturating_sub(1);
                if self.cfg_test_skip_depth == Some(self.brace_depth) {
                    self.cfg_test_skip_depth = None;
                }
            }
            _ => {}
        }
    }

    fn step_outer_attr(&mut self, body: &'a str) {
        if self.group_depth != 0 {
            return;
        }
        if is_cfg_test_attr(body) {
            self.has_cfg_test = true;
            self.pending_cfg_test = true;
            self.cfg_mod = CfgModWatch::Start;
            self.fn_watch = FnWatch::Idle;
        } else if let Some(path) = parse_path_attr(body) {
            self.pending_path = Some(path);
        }
    }

    fn step_pending_cfg_test(&mut self, tok: RustTok<'a>) {
        match tok {
            RustTok::LParen | RustTok::LBracket => {
                self.group_depth += 1;
                return;
            }
            RustTok::RParen | RustTok::RBracket => {
                self.group_depth = self.group_depth.saturating_sub(1);
            }
            _ => {}
        }
        if self.group_depth > 0 {
            self.update_braces(tok);
            return;
        }
        match tok {
            RustTok::LBrace => {
                self.cfg_test_skip_depth = Some(self.brace_depth);
                self.brace_depth += 1;
                self.clear_pending_cfg_test();
            }
            RustTok::Semi => {
                if let CfgModWatch::ExpectSemi(name) = self.cfg_mod {
                    self.out_of_line_mods
                        .push((name.to_string(), self.pending_path.take()));
                }
                self.clear_pending_cfg_test();
            }
            RustTok::RBrace => {
                self.brace_depth = self.brace_depth.saturating_sub(1);
                self.clear_pending_cfg_test();
            }
            other => {
                self.cfg_mod = match (self.cfg_mod, other) {
                    (CfgModWatch::Start, RustTok::Ident("pub")) => CfgModWatch::AfterPub,
                    (CfgModWatch::Start | CfgModWatch::AfterPub, RustTok::Ident("mod")) => {
                        CfgModWatch::ExpectName
                    }
                    (CfgModWatch::AfterPub, RustTok::RParen) => CfgModWatch::AfterPub,
                    (CfgModWatch::ExpectName, RustTok::Ident(n) | RustTok::RawIdent(n)) => {
                        CfgModWatch::ExpectSemi(n)
                    }
                    _ => CfgModWatch::None,
                };
            }
        }
    }

    fn clear_pending_cfg_test(&mut self) {
        self.pending_cfg_test = false;
        self.pending_path = None;
        self.cfg_mod = CfgModWatch::None;
    }

    fn update_braces(&mut self, tok: RustTok<'a>) {
        match tok {
            RustTok::LBrace => self.brace_depth += 1,
            RustTok::RBrace => self.brace_depth = self.brace_depth.saturating_sub(1),
            _ => {}
        }
    }

    fn step_prod_tok(&mut self, tok: RustTok<'a>) {
        match self.fn_watch {
            FnWatch::Idle => {
                self.update_depths(tok);
                if tok == RustTok::Ident("fn") {
                    self.fn_watch = FnWatch::AfterFn;
                }
            }
            FnWatch::AfterFn => {
                if matches!(tok, RustTok::Ident(_) | RustTok::RawIdent(_)) {
                    self.fn_watch = FnWatch::InSig {
                        base_group: self.group_depth,
                        seen_params: false,
                    };
                } else {
                    self.update_depths(tok);
                    self.fn_watch = FnWatch::Idle;
                }
            }
            FnWatch::InSig {
                base_group,
                seen_params,
            } => self.step_fn_sig(tok, base_group, seen_params),
        }
    }

    fn step_fn_sig(&mut self, tok: RustTok<'a>, base_group: usize, seen_params: bool) {
        match tok {
            RustTok::LParen => {
                if self.group_depth == base_group {
                    self.fn_watch = FnWatch::InSig {
                        base_group,
                        seen_params: true,
                    };
                }
                self.group_depth += 1;
            }
            RustTok::LBracket => self.group_depth += 1,
            RustTok::RParen | RustTok::RBracket => {
                if self.group_depth == base_group {
                    self.fn_watch = FnWatch::Idle;
                }
                self.group_depth = self.group_depth.saturating_sub(1);
            }
            RustTok::Semi if self.group_depth == base_group => self.fn_watch = FnWatch::Idle,
            RustTok::LBrace => {
                self.brace_depth += 1;
                if self.group_depth == base_group {
                    if seen_params {
                        self.has_prod_fn = true;
                    }
                    self.fn_watch = FnWatch::Idle;
                }
            }
            RustTok::RBrace => {
                self.brace_depth = self.brace_depth.saturating_sub(1);
                if self.group_depth == base_group {
                    self.fn_watch = FnWatch::Idle;
                }
            }
            _ => {}
        }
    }

    fn update_depths(&mut self, tok: RustTok<'a>) {
        match tok {
            RustTok::LParen | RustTok::LBracket => self.group_depth += 1,
            RustTok::RParen | RustTok::RBracket => {
                self.group_depth = self.group_depth.saturating_sub(1);
            }
            RustTok::LBrace => self.brace_depth += 1,
            RustTok::RBrace => self.brace_depth = self.brace_depth.saturating_sub(1),
            _ => {}
        }
    }
}

fn is_cfg_test_attr(body: &str) -> bool {
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let Some(inner) = compact
        .strip_prefix("cfg(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    if inner == "test" {
        return true;
    }
    let Some(args) = inner
        .strip_prefix("all(")
        .or_else(|| inner.strip_prefix("any("))
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    let (mut depth, mut start) = (0usize, 0usize);
    for (i, ch) in args.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                if &args[start..i] == "test" {
                    return true;
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    &args[start..] == "test"
}

fn parse_path_attr(body: &str) -> Option<String> {
    let after_key = body.trim().strip_prefix("path")?.trim_start();
    let after_eq = after_key.strip_prefix('=')?.trim();
    let inner = after_eq.strip_prefix('"')?.strip_suffix('"')?;
    if inner.is_empty() || inner.contains('\\') {
        return None;
    }
    Some(inner.to_string())
}

fn resolve_mod_targets(
    parent_node: &str,
    mod_name: &str,
    path_attr: Option<&str>,
    known_rs: &HashSet<&str>,
    out: &mut HashSet<String>,
) {
    let (dir, file) = match parent_node.rfind('/') {
        Some(idx) => (&parent_node[..idx], &parent_node[idx + 1..]),
        None => ("", parent_node),
    };
    let stem = file.strip_suffix(".rs").unwrap_or(file);
    let is_root = matches!(stem, "lib" | "main" | "mod");
    let subdir = if is_root {
        dir.to_string()
    } else if dir.is_empty() {
        stem.to_string()
    } else {
        format!("{dir}/{stem}")
    };

    if let Some(rel) = path_attr {
        for base in [dir, subdir.as_str()] {
            if let Some(joined) = normalize_rel_join(base, rel)
                && known_rs.contains(joined.as_str())
            {
                out.insert(joined);
            }
        }
        return;
    }

    for suffix in [format!("{mod_name}.rs"), format!("{mod_name}/mod.rs")] {
        let candidate = if subdir.is_empty() {
            suffix
        } else {
            format!("{subdir}/{suffix}")
        };
        if known_rs.contains(candidate.as_str()) {
            out.insert(candidate);
        }
    }
}

fn normalize_rel_join(base: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => parts.push(seg.to_str()?),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn crate_root_prefix(node_name: &str) -> &str {
    let dir = match node_name.rfind('/') {
        Some(idx) => &node_name[..idx],
        None => "",
    };
    if dir == "src" || dir.starts_with("src/") {
        return "";
    }
    if let Some(idx) = dir.find("/src/") {
        return &dir[..idx];
    }
    dir.strip_suffix("/src").unwrap_or("")
}

fn collect_disk_tests(
    root: &Path,
    source_roots: &[PathBuf],
    test_dir_prefixes: &[String],
    out: &mut Vec<String>,
) {
    let mut budget = DiskWalkBudget::new(out);
    let mut visited: HashSet<PathBuf> = HashSet::new();

    for graph_tests_prefix in test_dir_prefixes {
        let candidates = source_roots
            .iter()
            .map(|r| r.join(graph_tests_prefix))
            .chain(std::iter::once(PathBuf::from(graph_tests_prefix)));

        for rel_dir in candidates {
            if !budget.take_entry() {
                return;
            }
            if !visited.insert(rel_dir.clone()) {
                continue;
            }
            walk_tests_dir(root, &rel_dir, graph_tests_prefix, &mut budget);
        }
    }
}

#[cfg(unix)]
struct UnixDirFrame {
    dir_fd: rustix::fd::OwnedFd,
    prefix: String,
    depth: usize,
    pending_dirs: Vec<String>,
}

#[cfg(unix)]
impl DiskWalkBudget<'_> {
    fn open_no_follow_dir(root: &Path, rel_dir: &Path) -> Option<rustix::fd::OwnedFd> {
        use rustix::fs::{Mode, openat};
        use svelo_flow_common::project_files::safe::dir_flags;

        if rel_dir
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return None;
        }
        let mut cur = openat(rustix::fs::CWD, root, dir_flags(true), Mode::empty()).ok()?;
        for comp in rel_dir.components() {
            cur = openat(
                &cur,
                Path::new(comp.as_os_str()),
                dir_flags(false),
                Mode::empty(),
            )
            .ok()?;
        }
        Some(cur)
    }

    fn resolve_entry_type(
        dir_fd: &rustix::fd::OwnedFd,
        entry: &rustix::fs::DirEntry,
    ) -> rustix::fs::FileType {
        use rustix::fs::{AtFlags, FileType, statat};

        match entry.file_type() {
            FileType::Unknown => statat(dir_fd, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW)
                .map(|st| FileType::from_raw_mode(st.st_mode))
                .unwrap_or(FileType::Unknown),
            other => other,
        }
    }

    fn scan_unix_dir(
        &mut self,
        dir_fd: &rustix::fd::OwnedFd,
        prefix: &str,
        depth: usize,
    ) -> (Vec<String>, bool) {
        use rustix::fs::FileType;

        let Ok(entries) = rustix::fs::Dir::read_from(dir_fd) else {
            return (Vec::new(), true);
        };
        let mut pending = Vec::new();
        for entry in entries.flatten() {
            if !self.take_entry() {
                return (Vec::new(), false);
            }
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if name == "." || name == ".." {
                continue;
            }
            match Self::resolve_entry_type(dir_fd, &entry) {
                FileType::RegularFile if name.ends_with(".rs") => {
                    if !self.push_file(format!("{prefix}/{name}")) {
                        return (Vec::new(), false);
                    }
                }
                FileType::Directory if depth < MAX_DISK_TESTS_DEPTH => {
                    pending.push(name.to_string());
                }
                _ => {}
            }
        }
        (pending, true)
    }
}

#[cfg(unix)]
fn walk_tests_dir(
    root: &Path,
    rel_dir: &Path,
    graph_prefix: &str,
    budget: &mut DiskWalkBudget<'_>,
) {
    use rustix::fs::{Mode, openat};
    use svelo_flow_common::project_files::safe::dir_flags;

    let Some(start) = DiskWalkBudget::open_no_follow_dir(root, rel_dir) else {
        return;
    };
    let (pending_dirs, keep_going) = budget.scan_unix_dir(&start, graph_prefix, 0);
    if !keep_going || pending_dirs.is_empty() {
        return;
    }
    let mut stack = vec![UnixDirFrame {
        dir_fd: start,
        prefix: graph_prefix.to_string(),
        depth: 0,
        pending_dirs,
    }];
    while let Some(frame) = stack.last_mut() {
        let Some(child_name) = frame.pending_dirs.pop() else {
            stack.pop();
            continue;
        };
        let child_prefix = format!("{}/{}", frame.prefix, child_name);
        let child_depth = frame.depth + 1;
        let Ok(child_fd) = openat(
            &frame.dir_fd,
            child_name.as_str(),
            dir_flags(false),
            Mode::empty(),
        ) else {
            continue;
        };
        let (child_pending, keep_going) =
            budget.scan_unix_dir(&child_fd, &child_prefix, child_depth);
        if !keep_going {
            return;
        }
        if !child_pending.is_empty() {
            stack.push(UnixDirFrame {
                dir_fd: child_fd,
                prefix: child_prefix,
                depth: child_depth,
                pending_dirs: child_pending,
            });
        }
    }
}

#[cfg(not(unix))]
impl DiskWalkBudget<'_> {
    fn verify_no_follow_dir(root: &Path, rel_dir: &Path) -> Option<PathBuf> {
        if rel_dir
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return None;
        }
        let mut start = root.to_path_buf();
        for comp in rel_dir.components() {
            start.push(comp);
            let meta = std::fs::symlink_metadata(&start).ok()?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return None;
            }
        }
        Some(start)
    }

    fn visit_std_entry(
        &mut self,
        entry: &std::fs::DirEntry,
        prefix: &str,
        depth: usize,
        stack: &mut Vec<(PathBuf, String, usize)>,
    ) -> bool {
        if !self.take_entry() {
            return false;
        }
        let Ok(ft) = entry.file_type() else {
            return true;
        };
        if ft.is_symlink() {
            return true;
        }
        let Ok(name) = entry.file_name().into_string() else {
            return true;
        };
        if ft.is_file() && name.ends_with(".rs") {
            return self.push_file(format!("{prefix}/{name}"));
        }
        if ft.is_dir() && depth < MAX_DISK_TESTS_DEPTH {
            stack.push((entry.path(), format!("{prefix}/{name}"), depth + 1));
        }
        true
    }
}

#[cfg(not(unix))]
fn walk_tests_dir(
    root: &Path,
    rel_dir: &Path,
    graph_prefix: &str,
    budget: &mut DiskWalkBudget<'_>,
) {
    let Some(start) = DiskWalkBudget::verify_no_follow_dir(root, rel_dir) else {
        return;
    };
    let mut stack = vec![(start, graph_prefix.to_string(), 0usize)];
    while let Some((dir_path, prefix, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir_path) else {
            continue;
        };
        for entry in entries.flatten() {
            if !budget.visit_std_entry(&entry, &prefix, depth, &mut stack) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::Path;

    use svelo_analysis::{
        HIGH_CONCRETE_FAN_OUT_THRESHOLD, RULE_HIGH_CONCRETE_FAN_OUT, RULE_UNTESTED_MODULE,
        TESTABILITY_LIMITATION, TestabilityReport,
    };
    use svelo_core::{Config, Graph, GraphBuilder, NodeId, Ref, Report, Severity, Status, Summary};
    use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

    use super::analyze_testability_project;

    fn empty_report() -> Report {
        Report {
            schema_version: 1,
            summary: Summary {
                nodes: 0,
                edges: 0,
                sccs: 0,
                largest_scc: 0,
                layer_violations: 0,
                status: Status::Pass,
                ccd: 0,
                acd: 0.0,
                nccd: 0.0,
            },
            config: BTreeMap::new(),
            findings: Vec::new(),
            metrics: BTreeMap::new(),
            semantic: None,
            review_kpis: None,
        }
    }

    fn write_file(root: &Path, rel: &str, contents: &str) {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, contents).expect("write fixture file");
    }

    fn seed_fan_in_graph(
        root: &Path,
        extra_nodes: &[&str],
        targets: &[&str],
        heavy_fan_out: Option<&str>,
    ) -> Graph {
        let mut b = GraphBuilder::new();
        let link = |b: &mut GraphBuilder, from: NodeId, to: NodeId| {
            let r = Ref {
                file: String::new(),
                line: 1,
                raw: "use".into(),
            };
            b.edge(from, to, r).expect("add graph edge");
        };
        for &node in extra_nodes {
            b.ensure_path(node, Some("rust"));
        }
        let callers: Vec<NodeId> = (0..4)
            .map(|i| b.ensure_path(&format!("demo/src/caller_{i}.rs"), Some("rust")))
            .collect();
        for &target in targets {
            let tid = b.ensure_path(target, Some("rust"));
            for &caller in &callers {
                link(&mut b, caller, tid);
            }
        }
        if let Some(heavy) = heavy_fan_out {
            let hid = b.ensure_path(heavy, Some("rust"));
            for i in 0..HIGH_CONCRETE_FAN_OUT_THRESHOLD {
                let dep = b.ensure_path(&format!("demo/src/dep_{i:02}.rs"), Some("rust"));
                link(&mut b, hid, dep);
            }
        }
        b.build(root.to_string_lossy().into_owned())
    }

    fn seed_scaling_project(root: &Path, count: usize, pad_lines: usize) -> (Config, Graph) {
        let mut b = GraphBuilder::new();
        let pad = "// padding comment line for linear testability scaling\n".repeat(pad_lines);
        for i in 0..count {
            let src =
                format!("{pad}pub fn f() {{}}\n#[cfg(test)]\nmod t {{ #[test] fn ok() {{}} }}\n");
            write_file(root, &format!("crates/demo/src/mod_{i:03}.rs"), &src);
            let prod = b.ensure_path(&format!("demo/src/mod_{i:03}.rs"), Some("rust"));
            for c in 0..4 {
                let caller = b.ensure_path(&format!("demo/src/c_{i:03}_{c}.rs"), Some("rust"));
                let r = Ref {
                    file: String::new(),
                    line: 1,
                    raw: "use".into(),
                };
                b.edge(caller, prod, r).expect("add graph edge");
            }
        }
        let mut cfg = Config::default();
        cfg.project.source_roots = vec!["crates".into()];
        cfg.project.exclude = vec!["**/tests/**".into()];
        (cfg, b.build(root.to_string_lossy().into_owned()))
    }

    // SPEC: R5
    #[test]
    fn analyze_testability_project_enriches_rust_hints_and_flags_both_rules() {
        let dir = tempfile::tempdir().expect("tempdir");
        for (rel, body) in [
            (
                "crates/demo/src/inline_ok.rs",
                "pub fn work() -> usize { 1 }\n#[cfg(test)]\nmod t { #[test] fn ok() {} }\n",
            ),
            ("crates/demo/src/disk_ok.rs", "pub fn run() {}\n"),
            ("crates/demo/tests/disk_ok.rs", "#[test]\nfn covers() {}\n"),
            ("crates/demo/src/untested_hub.rs", "pub fn hub() {}\n"),
            (
                "crates/demo/src/coupled.rs",
                "pub fn glue() {}\n#[cfg(test)]\nmod t { #[test] fn ok() {} }\n",
            ),
        ] {
            write_file(dir.path(), rel, body);
        }
        let targets = [
            "demo/src/inline_ok.rs",
            "demo/src/disk_ok.rs",
            "demo/src/untested_hub.rs",
            "demo/src/coupled.rs",
        ];
        let mut cfg = Config::default();
        cfg.project.source_roots = vec!["crates".into()];
        cfg.project.exclude = vec!["**/tests/**".into()];
        let graph = seed_fan_in_graph(dir.path(), &[], &targets, Some("demo/src/coupled.rs"));
        let out: TestabilityReport =
            analyze_testability_project(dir.path(), &cfg, &graph, &empty_report());

        assert_eq!(out.limitation, TESTABILITY_LIMITATION);
        assert_eq!(out.production_modules, 8 + HIGH_CONCRETE_FAN_OUT_THRESHOLD);
        assert_eq!(
            (
                out.modules_with_tests,
                out.untested_high_fan_in,
                out.high_concrete_fan_out
            ),
            (3, 1, 1)
        );
        let ids: BTreeSet<&str> = out.findings.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(
            ids,
            BTreeSet::from([
                "testability-high-concrete-fan-out:demo/src/coupled.rs",
                "testability-untested-module:demo/src/untested_hub.rs",
            ])
        );
        let rules: BTreeSet<&str> = out.findings.iter().map(|f| f.rule.as_str()).collect();
        assert_eq!(
            rules,
            BTreeSet::from([RULE_UNTESTED_MODULE, RULE_HIGH_CONCRETE_FAN_OUT])
        );
        assert!(out.findings.iter().all(|f| f.severity == Severity::Warning));
    }

    #[cfg(unix)]
    fn seed_escape_symlinks(root: &Path, outside: &Path) {
        use std::os::unix::fs::symlink;
        let td = root.join("crates/demo/tests");
        let dangling = Path::new("/nonexistent/svelo/dangling_r5.rs");
        symlink(outside.join("escaped.rs"), td.join("escaped.rs")).unwrap();
        symlink(outside.join("escaped_dir"), td.join("escaped_dir")).unwrap();
        symlink(dangling, td.join("dangling.rs")).unwrap();
        symlink(&td, td.join("cycle_dir")).unwrap();
        symlink(
            outside.join("escaped_lib.rs"),
            root.join("crates/demo/src/lib.rs"),
        )
        .unwrap();
    }

    // SPEC: R5
    #[test]
    fn analyze_testability_project_ignores_escaping_dangling_and_cyclic_symlinks() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (r, o) = (dir.path(), outside.path());
        write_file(o, "escaped.rs", "#[test]\nfn nope() {}\n");
        write_file(
            o,
            "escaped_dir/escaped_nested.rs",
            "#[test]\nfn nope() {}\n",
        );
        write_file(o, "escaped_lib.rs", "#[cfg(test)]\nmod should_stay_prod;\n");
        write_file(r, "crates/demo/tests/legit.rs", "#[test]\nfn ok() {}\n");
        let targets = [
            "demo/src/legit.rs",
            "demo/src/escaped.rs",
            "demo/src/escaped_nested.rs",
            "demo/src/dangling.rs",
            "demo/src/should_stay_prod.rs",
        ];
        for rel in targets {
            write_file(r, &format!("crates/{rel}"), "pub fn f() {}\n");
        }
        #[cfg(unix)]
        seed_escape_symlinks(r, o);

        let mut cfg = Config::default();
        cfg.project.source_roots = vec!["crates".into()];
        cfg.project.exclude = vec!["**/tests/**".into()];
        let graph = seed_fan_in_graph(r, &["demo/src/lib.rs"], &targets, None);
        let out = analyze_testability_project(r, &cfg, &graph, &empty_report());

        assert_eq!((out.modules_with_tests, out.untested_high_fan_in), (1, 4));
        let ids: BTreeSet<&str> = out.findings.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(
            ids,
            BTreeSet::from([
                "testability-untested-module:demo/src/dangling.rs",
                "testability-untested-module:demo/src/escaped.rs",
                "testability-untested-module:demo/src/escaped_nested.rs",
                "testability-untested-module:demo/src/should_stay_prod.rs",
            ])
        );
    }

    // SPEC: R5
    #[test]
    fn analyze_testability_project_scales_linearly_on_files_and_line_length() {
        let rep = empty_report();
        let run = |d: &Path, c: &Config, g: &Graph, reps: usize| {
            for _ in 0..reps {
                std::hint::black_box(analyze_testability_project(d, c, g, &rep).modules_with_tests);
            }
        };
        let (ds, dl) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (cs, gs) = seed_scaling_project(ds.path(), 20, 2);
        let (cl, gl) = seed_scaling_project(dl.path(), 60, 2);
        assert_eq!(
            analyze_testability_project(ds.path(), &cs, &gs, &rep).untested_high_fan_in,
            0
        );
        let (ts, tl) = fastest_pair(
            3,
            || run(ds.path(), &cs, &gs, 25),
            || run(dl.path(), &cl, &gl, 25),
        );
        assert!(ts >= MIN_SMALL_SECS, "file-count small={ts}s");
        assert!(tl / ts < 6.5, "file-count ratio={:.2}", tl / ts);

        let (ls, ll) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (lcs, lgs) = seed_scaling_project(ls.path(), 2, 3_000);
        let (lcl, lgl) = seed_scaling_project(ll.path(), 2, 6_000);
        let (ts, tl) = fastest_pair(
            3,
            || run(ls.path(), &lcs, &lgs, 40),
            || run(ll.path(), &lcl, &lgl, 40),
        );
        assert!(ts >= MIN_SMALL_SECS, "line-length small={ts}s");
        assert!(tl / ts < 3.5, "line-length ratio={:.2}", tl / ts);
    }

    // SPEC: R5
    #[test]
    fn analyze_testability_project_bounds_adversarial_source_roots() {
        let rep = empty_report();
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (r, o) = (dir.path(), outside.path());
        let inline = "pub fn f() {}\n#[cfg(test)]\nmod t { #[test] fn ok() {} }\n";
        write_file(r, "crates/demo/src/real.rs", inline);
        write_file(o, "demo/src/sym_target.rs", inline);
        #[cfg(unix)]
        std::os::unix::fs::symlink(o, r.join("sym_root")).unwrap();

        let mut dup_cfg = Config::default();
        dup_cfg.project.source_roots = std::iter::repeat_n("missing_dup".to_string(), 2_000)
            .chain(["sym_root".into(), "./crates/".into()])
            .collect();
        let mut gb = GraphBuilder::new();
        gb.ensure_path("demo/src/real.rs", Some("rust"));
        gb.ensure_path("demo/src/sym_target.rs", Some("rust"));
        let g = gb.build(r.to_string_lossy().into_owned());
        let dup_out = analyze_testability_project(r, &dup_cfg, &g, &rep);
        assert_eq!(dup_out.modules_with_tests, 1);

        let cap_dir = tempfile::tempdir().unwrap();
        for i in 0..40 {
            fs::create_dir_all(cap_dir.path().join(format!("r_{i:02}"))).unwrap();
        }
        write_file(cap_dir.path(), "r_00/demo/src/early.rs", inline);
        write_file(cap_dir.path(), "r_39/demo/src/late.rs", inline);
        let mut cap_cfg = Config::default();
        cap_cfg.project.source_roots = (0..40).map(|i| format!("r_{i:02}")).collect();
        let mut cap_gb = GraphBuilder::new();
        cap_gb.ensure_path("demo/src/early.rs", Some("rust"));
        cap_gb.ensure_path("demo/src/late.rs", Some("rust"));
        let cap_g = cap_gb.build(cap_dir.path().to_string_lossy().into_owned());
        let cap_out = analyze_testability_project(cap_dir.path(), &cap_cfg, &cap_g, &rep);
        assert_eq!(
            cap_out.modules_with_tests, 1,
            "source_roots above cap must not be scanned"
        );

        let scale_dir = tempfile::tempdir().unwrap();
        let pad = "// padding comment line for adversarial source_roots scaling\n".repeat(1_500);
        let mut sb = GraphBuilder::new();
        for i in 0..5 {
            write_file(
                scale_dir.path(),
                &format!("crates/demo/src/real_{i}.rs"),
                &format!("{pad}{inline}"),
            );
            sb.ensure_path(&format!("demo/src/real_{i}.rs"), Some("rust"));
        }
        for i in 0..40 {
            sb.ensure_path(&format!("demo/src/miss_{i:02}.rs"), Some("rust"));
        }
        let sg = sb.build(scale_dir.path().to_string_lossy().into_owned());
        let mut small_cfg = Config::default();
        small_cfg.project.source_roots = vec!["missing_0".into(), "crates".into()];
        let mut large_cfg = Config::default();
        large_cfg.project.source_roots = std::iter::repeat_n("missing_dup".to_string(), 200)
            .chain(std::iter::once("crates".into()))
            .chain((0..200).map(|i| format!("missing_{i}")))
            .collect();
        assert_eq!(
            analyze_testability_project(scale_dir.path(), &small_cfg, &sg, &rep).modules_with_tests,
            5
        );
        assert_eq!(
            analyze_testability_project(scale_dir.path(), &large_cfg, &sg, &rep).modules_with_tests,
            5
        );
        let run = |cfg: &Config| {
            for _ in 0..15 {
                std::hint::black_box(
                    analyze_testability_project(scale_dir.path(), cfg, &sg, &rep)
                        .modules_with_tests,
                );
            }
        };
        let (ts, tl) = fastest_pair(3, || run(&small_cfg), || run(&large_cfg));
        assert!(ts >= MIN_SMALL_SECS, "source-roots small={ts}s");
        assert!(
            tl / ts < 3.5,
            "adversarial source_roots ratio={:.2} (ts={ts:.4}s, tl={tl:.4}s)",
            tl / ts
        );
    }

    // SPEC: R5
    #[test]
    fn analyze_testability_project_enforces_file_probe_and_disk_duplicate_budgets() {
        let rep = empty_report();
        let inline = "pub fn f() {}\n#[cfg(test)]\nmod t { #[test] fn ok() {} }\n";

        // 32 existing roots × 300 missing .rs nodes = 9,900 probes > probe budget.
        let d1 = tempfile::tempdir().unwrap();
        for i in 0..32 {
            fs::create_dir_all(d1.path().join(format!("d_{i:02}"))).unwrap();
        }
        write_file(d1.path(), "z/late/src/probe_tail.rs", inline);
        let mut g1 = GraphBuilder::new();
        for i in 0..300 {
            g1.ensure_path(&format!("m/n_{i:03}/src/x.rs"), Some("rust"));
        }
        g1.ensure_path("z/late/src/probe_tail.rs", Some("rust"));
        let mut cfg1 = Config::default();
        cfg1.project.source_roots = (0..32).map(|i| format!("d_{i:02}")).collect();
        let out1 = analyze_testability_project(
            d1.path(),
            &cfg1,
            &g1.build(d1.path().to_string_lossy().into_owned()),
            &rep,
        );
        assert_eq!(
            out1.modules_with_tests, 0,
            "missing-file probe budget must stop scanning before z/late/src/probe_tail.rs"
        );

        // Colliding disk-test candidates (`a` + `c_i/tests` == `a/c_i/tests`) must still
        // charge MAX_DISK_TESTS_ENTRIES before `visited.insert(...)`.
        let d2 = tempfile::tempdir().unwrap();
        fs::create_dir_all(d2.path().join("a")).unwrap();
        write_file(d2.path(), "z/late/src/target.rs", "pub fn target() {}\n");
        write_file(
            d2.path(),
            "z/late/tests/target.rs",
            "#[test]\nfn covers() {}\n",
        );
        let build_colliding = |pairs: usize| {
            let mut gb = GraphBuilder::new();
            for i in 0..pairs {
                gb.ensure_path(&format!("a/c_{i:04}/src/x.rs"), Some("rust"));
                gb.ensure_path(&format!("c_{i:04}/src/x.rs"), Some("rust"));
            }
            gb.ensure_path("z/late/src/target.rs", Some("rust"));
            gb.build(d2.path().to_string_lossy().into_owned())
        };
        let mut cfg2 = Config::default();
        cfg2.project.source_roots = vec!["a".into()];
        cfg2.project.exclude = vec!["**/tests/**".into()];
        assert_eq!(
            analyze_testability_project(d2.path(), &cfg2, &build_colliding(100), &rep)
                .modules_with_tests,
            1,
            "under budget, z/late/tests/target.rs must be discovered"
        );
        assert_eq!(
            analyze_testability_project(d2.path(), &cfg2, &build_colliding(1_200), &rep)
                .modules_with_tests,
            0,
            "duplicate disk-test candidates must consume budget before visited.insert"
        );
    }
}
