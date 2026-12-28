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
    exported: HashSet<&'a str>,
}

impl<'a> TargetPrivate<'a> {
    fn has_private(&self, same_crate: bool) -> bool {
        if same_crate {
            !self.file_private.is_empty()
        } else {
            !self.file_private.is_empty() || !self.crate_internal.is_empty()
        }
    }

    fn is_private(&self, sym: &str, same_crate: bool) -> bool {
        if same_crate {
            self.file_private.contains(sym) && !self.crate_internal.contains(sym)
        } else {
            self.file_private.contains(sym) || self.crate_internal.contains(sym)
        }
    }

    fn is_known_owner(&self, sym: &str, same_crate: bool) -> bool {
        self.exported.contains(sym) || (same_crate && self.crate_internal.contains(sym))
    }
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
            let exported: HashSet<&str> = entry
                .exported
                .iter()
                .filter(|sym| !sym.is_empty())
                .map(String::as_str)
                .collect();
            by_file.insert(
                entry.file.as_str(),
                TargetPrivate {
                    file_private,
                    crate_internal,
                    exported,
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
    let is_rust = from.ends_with(".rs") && to.ends_with(".rs");
    let same_crate = is_rust && same_rust_crate(from, to);
    if !target.has_private(same_crate) {
        return;
    }
    let rust_target = is_rust.then(|| RustTargetPath::from_file(to));
    for reference in refs {
        matched.clear();
        if let Some(ref target_path) = rust_target {
            let scanner = RustRefScanner {
                target,
                path: target_path,
                same_crate,
            };
            scanner.scan(&reference.raw, matched);
        } else {
            scan_private_identifiers(&reference.raw, &target.file_private, matched);
            if !target.crate_internal.is_empty() {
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

const MAX_MOD_SEGMENTS: usize = 63;

struct RustTargetPath {
    crate_name: Option<String>,
    module_segments: Vec<String>,
}

impl RustTargetPath {
    fn from_file(to: &str) -> Self {
        let (crate_name, rel) = if let Some((prefix, rest)) = to.split_once("/src/") {
            let dir = prefix.rsplit('/').next().unwrap_or(prefix);
            let name = (!dir.is_empty()).then(|| dir.replace('-', "_"));
            (name, rest)
        } else if let Some(rest) = to.strip_prefix("src/") {
            (None, rest)
        } else {
            (None, to)
        };
        let stripped = rel.strip_suffix(".rs").unwrap_or(rel);
        let mut segments: Vec<String> = stripped
            .split('/')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        if segments.last().is_some_and(|s| s == "mod") {
            segments.pop();
        } else if segments.len() == 1 && matches!(segments[0].as_str(), "lib" | "main") {
            segments.clear();
        }
        if segments.len() > MAX_MOD_SEGMENTS {
            segments.drain(..segments.len() - MAX_MOD_SEGMENTS);
        }
        Self {
            crate_name,
            module_segments: segments,
        }
    }

    fn match_segment_start(&self, seg: &str) -> PathState {
        let len = self.module_segments.len();
        let (mut next_mask, mut in_target) = (0u64, false);
        for (idx, part) in self.module_segments.iter().enumerate() {
            if part == seg {
                if idx + 1 == len {
                    in_target = true;
                } else {
                    next_mask |= 1u64 << (idx + 1);
                }
            }
        }
        Self::state_from_bits(next_mask, in_target)
    }

    fn advance_matching(&self, next_mask: u64, in_target: bool, seg: &str) -> (PathState, bool) {
        let len = self.module_segments.len();
        let (mut adv_mask, mut adv_target) = (0u64, false);
        for (idx, part) in self.module_segments.iter().enumerate() {
            if (next_mask & (1u64 << idx)) != 0 && part == seg {
                if idx + 1 == len {
                    adv_target = true;
                } else {
                    adv_mask |= 1u64 << (idx + 1);
                }
            }
        }
        if adv_mask != 0 || adv_target {
            (Self::state_from_bits(adv_mask, adv_target), false)
        } else if in_target {
            (PathState::InTarget, true)
        } else {
            (PathState::Mismatch, false)
        }
    }

    fn state_from_bits(next_mask: u64, in_target: bool) -> PathState {
        if next_mask == 0 && !in_target {
            PathState::Mismatch
        } else if next_mask == 0 {
            PathState::InTarget
        } else {
            PathState::Matching {
                next_mask,
                in_target,
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathState {
    Start,
    RootKeywords,
    AfterCrateName,
    Matching { next_mask: u64, in_target: bool },
    InTarget,
    Mismatch,
}

struct RustRefScanner<'a, 'b> {
    target: &'b TargetPrivate<'a>,
    path: &'b RustTargetPath,
    same_crate: bool,
}

impl<'a, 'b> RustRefScanner<'a, 'b> {
    fn scan(&self, text: &'a str, matched: &mut HashSet<&'a str>) {
        if let Some(body) = rust_use_body(text) {
            self.scan_use_tree(body, matched);
        } else {
            self.scan_inline_paths(text, matched);
        }
    }

    fn check_symbol(&self, seg: &'a str, matched: &mut HashSet<&'a str>) {
        if seg != "self" && self.target.is_private(seg, self.same_crate) {
            matched.insert(seg);
        }
    }

    fn step_start(&self, seg: &'a str) -> PathState {
        if matches!(seg, "crate" | "self" | "super") {
            return if self.same_crate {
                PathState::RootKeywords
            } else {
                PathState::Mismatch
            };
        }
        if self.path.crate_name.as_deref() == Some(seg) {
            return if self.path.module_segments.is_empty() {
                PathState::InTarget
            } else {
                PathState::AfterCrateName
            };
        }
        let mod_state = self.path.match_segment_start(seg);
        if mod_state != PathState::Mismatch {
            return mod_state;
        }
        if self.target.is_known_owner(seg, self.same_crate) {
            PathState::InTarget
        } else {
            PathState::Mismatch
        }
    }

    fn step_root(
        &self,
        seg: &'a str,
        allow_keywords: bool,
        matched: &mut HashSet<&'a str>,
    ) -> PathState {
        if allow_keywords && matches!(seg, "crate" | "self" | "super") {
            return PathState::RootKeywords;
        }
        if self.path.module_segments.is_empty() {
            self.check_symbol(seg, matched);
            return PathState::InTarget;
        }
        self.path.match_segment_start(seg)
    }

    fn step(&self, state: PathState, seg: &'a str, matched: &mut HashSet<&'a str>) -> PathState {
        match state {
            PathState::Start => self.step_start(seg),
            PathState::RootKeywords => self.step_root(seg, true, matched),
            PathState::AfterCrateName => self.step_root(seg, false, matched),
            PathState::Matching {
                next_mask,
                in_target,
            } => {
                let (next, should_check) = self.path.advance_matching(next_mask, in_target, seg);
                if should_check {
                    self.check_symbol(seg, matched);
                }
                next
            }
            PathState::InTarget => {
                self.check_symbol(seg, matched);
                PathState::InTarget
            }
            PathState::Mismatch => PathState::Mismatch,
        }
    }

    fn scan_use_tree(&self, body: &'a str, matched: &mut HashSet<&'a str>) {
        let bytes = body.as_bytes();
        let mut stack: Vec<PathState> = Vec::new();
        let mut state = PathState::Start;
        let mut expect_alias = false;
        let mut i = 0;
        while i < bytes.len() {
            if let Some(next) = RustLex::skip_comment(bytes, i) {
                i = next;
                continue;
            }
            match bytes[i] {
                b'{' => {
                    stack.push(state);
                    expect_alias = false;
                    i += 1;
                }
                b',' => {
                    state = stack.last().copied().unwrap_or(PathState::Start);
                    expect_alias = false;
                    i += 1;
                }
                b'}' => {
                    state = stack.pop().unwrap_or(PathState::Mismatch);
                    expect_alias = false;
                    i += 1;
                }
                b';' => break,
                _ => {
                    if let Some((ident, next)) = RustLex::read_ident(body, i) {
                        if expect_alias {
                            expect_alias = false;
                        } else if ident == "as" {
                            expect_alias = true;
                        } else {
                            state = self.step(state, ident, matched);
                        }
                        i = next;
                    } else {
                        i += 1;
                    }
                }
            }
        }
    }

    fn scan_inline_paths(&self, text: &'a str, matched: &mut HashSet<&'a str>) {
        let bytes = text.as_bytes();
        let mut state = PathState::Start;
        let mut after_colons = false;
        let mut i = 0;
        while i < bytes.len() {
            if let Some(next) = RustLex::skip_trivia_or_literal(text, i) {
                if bytes[i] != b'/' && !bytes[i].is_ascii_whitespace() {
                    state = PathState::Start;
                    after_colons = false;
                }
                i = next;
                continue;
            }
            if bytes[i..].starts_with(b"::") {
                after_colons = state != PathState::Start;
                i += 2;
                continue;
            }
            if let Some((ident, next)) = RustLex::read_ident(text, i) {
                if after_colons {
                    state = self.step(state, ident, matched);
                } else if RustLex::followed_by_colons(bytes, next) {
                    state = self.step_start(ident);
                } else {
                    state = PathState::Start;
                }
                after_colons = false;
                i = next;
                continue;
            }
            state = PathState::Start;
            after_colons = false;
            i += 1;
        }
    }
}

struct RustLex;

impl RustLex {
    fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        i
    }

    fn followed_by_colons(bytes: &[u8], i: usize) -> bool {
        bytes[Self::skip_ws(bytes, i)..].starts_with(b"::")
    }

    fn read_ident(text: &str, i: usize) -> Option<(&str, usize)> {
        let bytes = text.as_bytes();
        if bytes[i..].starts_with(b"r#") && i + 2 < bytes.len() && is_ident_byte(bytes[i + 2]) {
            let end = ident_end(bytes, i + 2);
            return Some((&text[i + 2..end], end));
        }
        if is_ident_byte(bytes[i]) {
            let end = ident_end(bytes, i);
            return Some((&text[i..end], end));
        }
        None
    }

    fn skip_comment(bytes: &[u8], i: usize) -> Option<usize> {
        if bytes[i..].starts_with(b"//") {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j] != b'\n' {
                j += 1;
            }
            return Some(j);
        }
        if bytes[i..].starts_with(b"/*") {
            let (mut j, mut depth) = (i + 2, 1usize);
            while j + 1 < bytes.len() && depth > 0 {
                if bytes[j..].starts_with(b"/*") {
                    depth += 1;
                    j += 2;
                } else if bytes[j..].starts_with(b"*/") {
                    depth -= 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            return Some(if depth == 0 { j } else { bytes.len() });
        }
        None
    }

    fn skip_raw_string(bytes: &[u8], i: usize) -> Option<usize> {
        let prefix = if bytes[i] == b'r' {
            1
        } else if bytes[i..].starts_with(b"br") {
            2
        } else {
            return None;
        };
        if i > 0 && is_ident_byte(bytes[i - 1]) {
            return None;
        }
        let mut j = i + prefix;
        while j < bytes.len() && bytes[j] == b'#' {
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b'"' {
            return None;
        }
        let hashes = j - (i + prefix);
        j += 1;
        while j < bytes.len() {
            if bytes[j] != b'"' {
                j += 1;
                continue;
            }
            j += 1;
            let mut found = 0;
            while found < hashes && j < bytes.len() && bytes[j] == b'#' {
                found += 1;
                j += 1;
            }
            if found == hashes {
                return Some(j);
            }
        }
        Some(bytes.len())
    }

    fn skip_quoted_string(bytes: &[u8], start: usize) -> usize {
        let mut j = start + 1;
        while j < bytes.len() {
            if bytes[j] == b'\\' {
                j += 1;
                if j < bytes.len() && bytes[j] < 0x80 {
                    j += 1;
                }
            } else if bytes[j] == b'"' {
                return j + 1;
            } else {
                j += 1;
            }
        }
        bytes.len()
    }

    fn skip_char_or_lifetime(text: &str, i: usize) -> usize {
        let bytes = text.as_bytes();
        let rest = &text[i + 1..];
        if rest.starts_with('\\') {
            let mut j = i + 2;
            if j < bytes.len() && bytes[j] < 0x80 {
                j += 1;
            }
            let limit = bytes.len().min(i + 14);
            while j < limit && bytes[j] != b'\n' {
                if bytes[j] == b'\'' {
                    return j + 1;
                }
                j += 1;
            }
        } else if let Some(ch) = rest.chars().next() {
            let after = i + 1 + ch.len_utf8();
            if after < bytes.len() && bytes[after] == b'\'' {
                return after + 1;
            }
        }
        ident_end(bytes, i + 1)
    }

    fn skip_trivia_or_literal(text: &str, i: usize) -> Option<usize> {
        let bytes = text.as_bytes();
        if bytes[i].is_ascii_whitespace() {
            return Some(Self::skip_ws(bytes, i));
        }
        if let Some(next) = Self::skip_comment(bytes, i) {
            return Some(next);
        }
        if let Some(next) = Self::skip_raw_string(bytes, i) {
            return Some(next);
        }
        if bytes[i] == b'"' {
            return Some(Self::skip_quoted_string(bytes, i));
        }
        if bytes[i..].starts_with(b"b\"") && (i == 0 || !is_ident_byte(bytes[i - 1])) {
            return Some(Self::skip_quoted_string(bytes, i + 1));
        }
        if bytes[i] == b'\'' {
            return Some(Self::skip_char_or_lifetime(text, i));
        }
        None
    }
}

fn rust_use_body(text: &str) -> Option<&str> {
    let mut s = text.trim_start();
    while s.starts_with("#[") {
        let end = skip_balanced(s, b'[', b']')?;
        s = s[end..].trim_start();
    }
    if let Some(rest) = s.strip_prefix("pub") {
        let after_pub = rest.trim_start();
        if after_pub.starts_with('(') {
            let end = skip_balanced(after_pub, b'(', b')')?;
            s = after_pub[end..].trim_start();
        } else if rest.starts_with(|c: char| c.is_ascii_whitespace()) {
            s = after_pub;
        }
    }
    let rest = s.strip_prefix("use")?;
    rest.starts_with(|c: char| c.is_ascii_whitespace())
        .then_some(rest)
}

fn skip_balanced(text: &str, open: u8, close: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let (mut i, mut depth) = (0usize, 0usize);
    while i < bytes.len() {
        if bytes[i] == open {
            depth += 1;
        } else if bytes[i] == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

fn ident_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && is_ident_byte(bytes[i]) {
        i += 1;
    }
    i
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
