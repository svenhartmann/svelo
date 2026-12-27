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

use svelo_analysis::TestabilityHints;
use svelo_core::{Config, Graph, NodeKind};
use svelo_flow_common::project_files;

const MAX_INLINE_TEST_FILE_BYTES: u64 = 1024 * 1024;
const MAX_INLINE_TEST_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const MAX_DISK_TESTS_DEPTH: usize = 6;
const MAX_DISK_TESTS_ENTRIES: usize = 4096;
const MAX_DISK_TESTS_FILES: usize = 2048;

struct CfgTestScan {
    has_cfg_test: bool,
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
}

/// Collect inline `#[cfg(test)]` files, out-of-line `#[cfg(test)] mod` target
/// files, and disk `tests/*.rs` files for all Rust crates present in `graph`.
pub(super) fn collect_rust_testability_hints(
    root: &Path,
    config: &Config,
    graph: &Graph,
) -> TestabilityHints {
    let mut hints = TestabilityHints::default();
    let mut known_rs: HashSet<&str> = HashSet::new();
    let mut crate_prefixes: BTreeSet<&str> = BTreeSet::new();

    for node in &graph.nodes {
        if node.kind == NodeKind::File && node.name.ends_with(".rs") {
            known_rs.insert(node.name.as_str());
            crate_prefixes.insert(crate_root_prefix(&node.name));
        }
    }
    if known_rs.is_empty() {
        return hints;
    }

    scan_graph_rust_files(root, config, graph, &known_rs, &mut hints);
    collect_disk_tests(root, config, &crate_prefixes, &mut hints.extra_test_files);
    hints
}

fn scan_graph_rust_files(
    root: &Path,
    config: &Config,
    graph: &Graph,
    known_rs: &HashSet<&str>,
    hints: &mut TestabilityHints,
) {
    let mut budget = MAX_INLINE_TEST_TOTAL_BYTES;
    for node in &graph.nodes {
        if node.kind != NodeKind::File || !node.name.ends_with(".rs") || budget == 0 {
            continue;
        }
        let Some(bytes) = read_graph_rs_file(root, config, &node.name) else {
            continue;
        };
        budget = budget.saturating_sub(bytes.len());
        let scan = scan_rust_cfg_test(&String::from_utf8_lossy(&bytes));
        if scan.has_cfg_test {
            hints.inline_tested.insert(node.name.clone());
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

fn read_graph_rs_file(root: &Path, config: &Config, node_name: &str) -> Option<Vec<u8>> {
    config
        .project
        .source_roots
        .iter()
        .filter(|r| !r.is_empty() && *r != ".")
        .map(|r| Path::new(r).join(node_name))
        .chain(std::iter::once(Path::new(node_name).to_path_buf()))
        .find_map(|rel| project_files::read_repo_file(root, &rel, MAX_INLINE_TEST_FILE_BYTES).ok())
}

struct CommentScanner {
    block_depth: usize,
}

impl CommentScanner {
    fn new() -> Self {
        Self { block_depth: 0 }
    }

    fn strip_leading<'a>(&mut self, mut line: &'a str) -> &'a str {
        loop {
            if self.block_depth > 0 {
                line = self.advance_block_comment(line);
                if self.block_depth > 0 {
                    return "";
                }
            }
            line = line.trim_start();
            if line.is_empty() || line.starts_with("//") {
                return "";
            }
            if let Some(after) = line.strip_prefix("/*") {
                self.block_depth = 1;
                line = after;
                continue;
            }
            return line;
        }
    }

    fn advance_block_comment<'a>(&mut self, line: &'a str) -> &'a str {
        let b = line.as_bytes();
        let mut i = 0usize;
        while i + 1 < b.len() && self.block_depth > 0 {
            if b[i] == b'/' && b[i + 1] == b'*' {
                self.block_depth += 1;
                i += 2;
            } else if b[i] == b'*' && b[i + 1] == b'/' {
                self.block_depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
        }
        if self.block_depth > 0 {
            return "";
        }
        &line[i..]
    }

    fn update_trailing(&mut self, line: &str) {
        let b = line.as_bytes();
        let mut i = 0usize;
        while i < b.len() {
            if self.block_depth == 0 && b[i] == b'"' {
                i = Self::skip_quoted(b, i + 1);
                continue;
            }
            if self.block_depth == 0 && b.get(i..i + 2) == Some(b"//") {
                return;
            }
            if b.get(i..i + 2) == Some(b"/*") {
                self.block_depth += 1;
                i += 2;
            } else if self.block_depth > 0 && b.get(i..i + 2) == Some(b"*/") {
                self.block_depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
        }
    }

    fn skip_quoted(bytes: &[u8], mut i: usize) -> usize {
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                return i + 1;
            }
            i += 1;
        }
        i
    }
}

fn scan_rust_cfg_test(text: &str) -> CfgTestScan {
    let mut out = CfgTestScan {
        has_cfg_test: false,
        out_of_line_mods: Vec::new(),
    };
    let mut comments = CommentScanner::new();
    let mut in_cfg_test = false;
    let mut pending_path: Option<String> = None;

    for line in text.lines() {
        let mut rest = comments.strip_leading(line);
        if rest.is_empty() {
            continue;
        }
        while rest.starts_with("#[") {
            let Some((body, tail)) = parse_outer_attr(rest) else {
                break;
            };
            if is_cfg_test_attr(body) {
                out.has_cfg_test = true;
                in_cfg_test = true;
            } else if let Some(path_val) = parse_path_attr(body) {
                pending_path = Some(path_val);
            }
            rest = comments.strip_leading(tail);
        }
        if !rest.is_empty() {
            if in_cfg_test && let Some(mod_name) = parse_out_of_line_mod(rest) {
                out.out_of_line_mods.push((mod_name, pending_path.take()));
            }
            in_cfg_test = false;
            pending_path = None;
            comments.update_trailing(rest);
        }
    }
    out
}

fn parse_outer_attr(rest: &str) -> Option<(&str, &str)> {
    let bytes = rest.as_bytes();
    if !rest.starts_with("#[") {
        return None;
    }
    let mut depth = 0usize;
    let mut in_str = false;
    let mut i = 1usize;
    while i < bytes.len() {
        if in_str {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'"' => in_str = true,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&rest[2..i], &rest[i + 1..]));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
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

fn parse_out_of_line_mod(mut rest: &str) -> Option<String> {
    if let Some(after_pub) = rest.strip_prefix("pub") {
        let first = after_pub.as_bytes().first().copied();
        if matches!(first, Some(b'(') | Some(b' ') | Some(b'\t')) {
            rest = after_pub.trim_start();
            if let Some(in_vis) = rest.strip_prefix('(') {
                let close = in_vis.find(')')?;
                rest = in_vis[close + 1..].trim_start();
            }
        }
    }
    let after_mod = rest.strip_prefix("mod")?;
    if !after_mod
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_whitespace)
    {
        return None;
    }
    let trimmed = after_mod.trim_start();
    let ident_src = trimmed.strip_prefix("r#").unwrap_or(trimmed);
    let end = ident_src
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    if end == 0 {
        return None;
    }
    let after_ident = ident_src[end..].trim_start();
    after_ident
        .starts_with(';')
        .then(|| ident_src[..end].to_string())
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
    config: &Config,
    crate_prefixes: &BTreeSet<&str>,
    out: &mut Vec<String>,
) {
    let mut budget = DiskWalkBudget::new(out);
    let mut visited: HashSet<PathBuf> = HashSet::new();

    for &prefix in crate_prefixes {
        let graph_tests_prefix = if prefix.is_empty() {
            "tests".to_string()
        } else {
            format!("{prefix}/tests")
        };
        let candidates = config
            .project
            .source_roots
            .iter()
            .filter(|r| !r.is_empty() && *r != ".")
            .map(|r| Path::new(r).join(&graph_tests_prefix))
            .chain(std::iter::once(PathBuf::from(&graph_tests_prefix)));

        for rel_dir in candidates {
            if !visited.insert(rel_dir.clone()) {
                continue;
            }
            walk_tests_dir(root, &rel_dir, &graph_tests_prefix, &mut budget);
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
