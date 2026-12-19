//! Safe ADR Markdown scanner and deterministic TOML/Markdown merger (F3).
//!
//! Scans `[architecture] adr_dir` without following symlinks or escaping `root`
//! (via `svelo_flow_common::project_files::read_repo_file`), parses ADR
//! metadata in a single linear pass with no backtracking regexes, merges with
//! `config.architecture.decisions`, and delegates enforcement evaluation to
//! [`svelo_analysis::evaluate_adr_drift`].

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::iter::Peekable;
use std::path::{Component, Path, PathBuf};
use std::str::Lines;

use svelo_core::{AdrDriftReport, ArchitectureDecision, Config, Finding, Graph};
use svelo_flow_common::project_files::read_repo_file;

/// Maximum byte size accepted per ADR Markdown file (256 KiB).
const MAX_ADR_FILE_BYTES: u64 = 256 * 1024;
/// Maximum number of ADR Markdown files scanned per project.
const MAX_ADR_FILES: usize = 500;
/// Upper bound on raw directory entries inspected while selecting candidates.
const MAX_DIR_ENTRIES: usize = 10_000;
/// Maximum number of distinct guards retained per ADR (bounds memory and evaluation cost).
const MAX_GUARDS_PER_ADR: usize = 64;

/// Scan configured Markdown ADRs, deterministically merge with
/// `config.architecture.decisions`, and evaluate drift against `config`, `graph`,
/// and `findings`.
#[tracing::instrument(skip_all)]
pub fn analyze_adr_drift(
    root: &Path,
    config: &Config,
    graph: &Graph,
    findings: &[Finding],
) -> AdrDriftReport {
    let scanned = scan_adr_dir(root, config.architecture.adr_dir.as_deref());
    let merged = merge_decisions(scanned, &config.architecture.decisions);
    svelo_analysis::evaluate_adr_drift(&merged, config, graph, findings)
}

fn scan_adr_dir(root: &Path, adr_dir: Option<&str>) -> Vec<ArchitectureDecision> {
    let Some(rel_dir) = adr_dir.and_then(sanitize_rel_dir) else {
        return Vec::new();
    };
    let Some(full_dir) = verify_non_symlink_dir(root, &rel_dir) else {
        return Vec::new();
    };
    let mut decisions = Vec::new();
    for file_name in collect_candidate_md_files(&full_dir) {
        let rel_file = rel_dir.join(&file_name);
        let Ok(bytes) = read_repo_file(root, &rel_file, MAX_ADR_FILE_BYTES) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        if let Some(decision) = parse_adr_markdown(&text) {
            decisions.push(decision);
        }
    }
    decisions
}

fn sanitize_rel_dir(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let mut normalized = PathBuf::new();
    for component in Path::new(trimmed).components() {
        match component {
            Component::Normal(seg) => normalized.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!normalized.as_os_str().is_empty()).then_some(normalized)
}

fn verify_non_symlink_dir(root: &Path, rel_dir: &Path) -> Option<PathBuf> {
    if !std::fs::metadata(root).ok()?.is_dir() {
        return None;
    }
    let mut current = root.to_path_buf();
    for component in rel_dir.components() {
        current.push(component);
        let meta = std::fs::symlink_metadata(&current).ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return None;
        }
    }
    Some(current)
}

fn collect_candidate_md_files(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut selected: BTreeSet<String> = BTreeSet::new();
    for entry in entries.take(MAX_DIR_ENTRIES).flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !Path::new(&name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
            continue;
        }
        if selected.len() < MAX_ADR_FILES {
            selected.insert(name);
        } else if selected.last().is_some_and(|last| name < *last) {
            selected.pop_last();
            selected.insert(name);
        }
    }
    selected.into_iter().collect()
}

struct BoundedSet {
    items: Vec<String>,
    seen: HashSet<String>,
    limit: usize,
}

impl BoundedSet {
    fn new(limit: usize) -> Self {
        Self {
            items: Vec::new(),
            seen: HashSet::new(),
            limit,
        }
    }

    fn is_full(&self) -> bool {
        self.items.len() >= self.limit
    }

    fn push(&mut self, raw: &str) {
        if self.is_full() {
            return;
        }
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !self.seen.contains(trimmed) {
            let owned = trimmed.to_string();
            self.seen.insert(owned.clone());
            self.items.push(owned);
        }
    }

    fn extend_from(&mut self, values: &[String]) {
        for value in values {
            if self.is_full() {
                break;
            }
            self.push(value);
        }
    }
}

struct MergedDecision {
    decision: ArchitectureDecision,
    guards: BoundedSet,
    seen_links: HashSet<String>,
}

fn merge_decisions(
    scanned: Vec<ArchitectureDecision>,
    configured: &[ArchitectureDecision],
) -> Vec<ArchitectureDecision> {
    let mut by_key: BTreeMap<String, MergedDecision> = BTreeMap::new();
    for mut decision in scanned {
        let raw_guards = std::mem::take(&mut decision.guards);
        let key = canonical_adr_key(&decision.id);
        let entry = by_key.entry(key).or_insert_with(|| MergedDecision {
            decision,
            guards: BoundedSet::new(MAX_GUARDS_PER_ADR),
            seen_links: HashSet::new(),
        });
        entry.guards.extend_from(&raw_guards);
    }
    for decision in configured {
        let key = canonical_adr_key(&decision.id);
        match by_key.get_mut(&key) {
            Some(existing) => apply_toml_override(existing, decision),
            None => {
                let mut cloned = decision.clone();
                let raw_guards = std::mem::take(&mut cloned.guards);
                let mut guards = BoundedSet::new(MAX_GUARDS_PER_ADR);
                guards.extend_from(&raw_guards);
                let seen_links = cloned.links.iter().map(|s| s.trim().to_string()).collect();
                by_key.insert(
                    key,
                    MergedDecision {
                        decision: cloned,
                        guards,
                        seen_links,
                    },
                );
            }
        }
    }
    let mut merged: Vec<ArchitectureDecision> = by_key
        .into_values()
        .map(|mut entry| {
            entry.decision.guards = entry.guards.items;
            entry.decision
        })
        .collect();
    merged.sort_by(|a, b| a.id.cmp(&b.id));
    merged
}

fn apply_toml_override(entry: &mut MergedDecision, configured: &ArchitectureDecision) {
    let target = &mut entry.decision;
    if !configured.title.trim().is_empty() {
        target.title = configured.title.clone();
    }
    if !configured.status.trim().is_empty() {
        target.status = configured.status.clone();
    }
    if !configured.chosen_option.trim().is_empty() {
        target.chosen_option = configured.chosen_option.clone();
    }
    if !configured.alternatives.is_empty() {
        target.alternatives = configured.alternatives.clone();
    }
    if !configured.trade_offs.is_empty() {
        target.trade_offs = configured.trade_offs.clone();
    }
    for link in &configured.links {
        let trimmed = link.trim();
        if !trimmed.is_empty() && entry.seen_links.insert(trimmed.to_string()) {
            target.links.push(trimmed.to_string());
        }
    }
    entry.guards.extend_from(&configured.guards);
}

fn canonical_adr_key(id: &str) -> String {
    let trimmed = id.trim();
    let digits = if let Some(rest) = strip_adr_prefix(trimmed) {
        Some(rest)
    } else if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        Some(trimmed)
    } else {
        None
    };
    if let Some(raw_digits) = digits
        && !raw_digits.is_empty()
        && raw_digits.bytes().all(|b| b.is_ascii_digit())
    {
        let stripped = raw_digits.trim_start_matches('0');
        let num = if stripped.is_empty() { "0" } else { stripped };
        return format!("ADR#{num}");
    }
    trimmed.to_ascii_uppercase()
}

fn strip_adr_prefix(s: &str) -> Option<&str> {
    let head = s.get(..3)?;
    if !head.eq_ignore_ascii_case("ADR") {
        return None;
    }
    let rest = &s[3..];
    let after_sep = rest
        .strip_prefix('-')
        .or_else(|| rest.strip_prefix(' '))?
        .trim_start_matches([' ', '-']);
    Some(after_sep)
}

fn parse_adr_markdown(text: &str) -> Option<ArchitectureDecision> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines().peekable();
    let mut guards = BoundedSet::new(MAX_GUARDS_PER_ADR);
    if lines.peek().is_some_and(|l| l.trim_end() == "---")
        && !parse_frontmatter(&mut lines, &mut guards)
    {
        return None;
    }

    let mut heading: Option<(String, String)> = None;
    let mut status: Option<String> = None;
    let mut fence: Option<(char, usize)> = None;

    for line in lines {
        if let Some((fc, flen)) = fence {
            if fence_closes(line, fc, flen) {
                fence = None;
            }
            continue;
        }
        if let Some(opened) = fence_marker(line) {
            fence = Some(opened);
            continue;
        }
        if heading.is_none()
            && let Some(parsed) = parse_adr_heading(line)
        {
            heading = Some(parsed);
            continue;
        }
        if let Some((label, value)) = parse_bullet_field(line) {
            if label.eq_ignore_ascii_case("status") && status.is_none() && !value.is_empty() {
                status = Some(value.to_string());
            } else if label.eq_ignore_ascii_case("guards") {
                parse_inline_guards(value, &mut guards);
            }
        }
    }

    let (id, title) = heading?;
    Some(ArchitectureDecision {
        id,
        title,
        status: status.unwrap_or_default(),
        guards: guards.items,
        ..Default::default()
    })
}

fn parse_frontmatter(lines: &mut Peekable<Lines<'_>>, guards: &mut BoundedSet) -> bool {
    if lines.next().is_none() {
        return false;
    }
    let mut in_guards_list = false;
    for line in lines {
        let end_trimmed = line.trim_end();
        if end_trimmed == "---" || end_trimmed == "..." {
            return true;
        }
        if !line.starts_with([' ', '\t']) {
            in_guards_list = handle_frontmatter_key(line, guards);
        } else if in_guards_list {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(rest) = trimmed
                .strip_prefix('-')
                .filter(|r| r.is_empty() || r.starts_with([' ', '\t']))
            {
                guards.push(clean_yaml_scalar(rest.trim()));
            } else {
                in_guards_list = false;
            }
        }
    }
    false
}

fn handle_frontmatter_key(line: &str, guards: &mut BoundedSet) -> bool {
    let Some((raw_key, raw_val)) = line.split_once(':') else {
        return false;
    };
    let key = raw_key.trim();
    if key != "guards" && key != "svelo_rules" {
        return false;
    }
    let val = raw_val.trim();
    if val.is_empty() || val.starts_with('#') {
        return true;
    }
    if val.starts_with('[') && val.ends_with(']') {
        for item in val[1..val.len() - 1].split(',') {
            if guards.is_full() {
                break;
            }
            guards.push(clean_yaml_scalar(item.trim()));
        }
    }
    false
}

fn clean_yaml_scalar(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
            || (bytes[0] == b'`' && bytes[bytes.len() - 1] == b'`'))
    {
        return raw[1..raw.len() - 1].trim();
    }
    raw.trim()
}

fn parse_adr_heading(line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix("# ")?.trim_start();
    let after_prefix = strip_adr_prefix(rest)?;
    let digit_len = after_prefix
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digit_len == 0 {
        return None;
    }
    let digits = &after_prefix[..digit_len];
    let after_digits = after_prefix[digit_len..].trim_start();
    let title = after_digits.strip_prefix(':')?.trim();
    if title.is_empty() {
        return None;
    }
    Some((format!("ADR-{digits}"), title.to_string()))
}

fn parse_bullet_field(line: &str) -> Option<(&str, &str)> {
    let rest = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))?
        .trim_start();
    let after_open = rest.strip_prefix("**")?;
    let (raw_label, after_close) = after_open.split_once("**")?;
    if let Some(label) = raw_label.strip_suffix(':') {
        return Some((label.trim(), after_close.trim()));
    }
    let after_colon = after_close.trim_start().strip_prefix(':')?;
    Some((raw_label.trim(), after_colon.trim()))
}

fn parse_inline_guards(value: &str, out: &mut BoundedSet) {
    for part in value.split(',') {
        if out.is_full() {
            break;
        }
        out.push(part.trim().trim_matches('`'));
    }
}

fn fence_marker(line: &str) -> Option<(char, usize)> {
    let spaces = line.bytes().take_while(|&b| b == b' ').count();
    if spaces > 3 {
        return None;
    }
    let rest = &line[spaces..];
    let ch = rest.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = rest.bytes().take_while(|&b| b == ch as u8).count();
    if count < 3 || (ch == '`' && rest[count..].contains('`')) {
        return None;
    }
    Some((ch, count))
}

fn fence_closes(line: &str, ch: char, min_len: usize) -> bool {
    let spaces = line.bytes().take_while(|&b| b == b' ').count();
    if spaces > 3 {
        return false;
    }
    let rest = &line[spaces..];
    let count = rest.bytes().take_while(|&b| b == ch as u8).count();
    count >= min_len && rest[count..].trim().is_empty()
}
