//! Single-pass line index for YAML/JSON data-contract and semantic-model files.
//! Scans each file once so evidence line lookup never re-scans from byte 0.
use std::collections::{BTreeMap, VecDeque};

/// Indexed declaration lines extracted in one linear pass over a file.
pub(crate) struct LineMap {
    pub kind_line: usize,
    pub root_line: usize,
    /// Normalized key value -> ordered queue of 1-based line numbers where
    /// `name: <val>` / `"name": "<val>"` appeared.
    names: BTreeMap<String, VecDeque<usize>>,
}

impl LineMap {
    pub(crate) fn scan(text: &str) -> Self {
        let mut map = Self {
            kind_line: 0,
            root_line: 0,
            names: BTreeMap::new(),
        };
        let mut pending = false;
        for (idx, raw) in text.lines().enumerate() {
            map.scan_line(raw, idx + 1, &mut pending);
        }
        map.root_line = map.root_line.max(1);
        if map.kind_line == 0 {
            map.kind_line = map.root_line;
        }
        map
    }

    fn scan_line(&mut self, raw: &str, line_no: usize, pending: &mut bool) {
        let trimmed = strip_comment(raw).trim();
        if trimmed.is_empty() {
            return;
        }
        if self.root_line == 0 {
            self.root_line = line_no;
        }
        if *pending {
            *pending = false;
            let val = unquote(trimmed);
            if !val.is_empty() {
                self.names.entry(val).or_default().push_back(line_no);
                return;
            }
        }
        let body = trimmed.strip_prefix("- ").map_or(trimmed, str::trim_start);
        if self.kind_line == 0 && !raw.starts_with([' ', '\t']) && is_key(body, "kind") {
            self.kind_line = line_no;
        }
        let Some(rest) = key_value(body, "name") else {
            return;
        };
        let val = unquote(rest);
        if val.is_empty() {
            *pending = true;
        } else {
            self.names.entry(val).or_default().push_back(line_no);
        }
    }

    /// Consume the next 1-based line recorded for `name`, or fall back to `root_line`.
    pub(crate) fn take_name_line(&mut self, name: &str) -> usize {
        self.names
            .get_mut(name)
            .and_then(VecDeque::pop_front)
            .unwrap_or(self.root_line)
    }
}

fn is_key(body: &str, key: &str) -> bool {
    key_value(body, key).is_some()
}

fn key_value<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    if let Some(rest) = body.strip_prefix(key) {
        return rest.strip_prefix(':').map(str::trim);
    }
    let quoted = body
        .strip_prefix('"')
        .and_then(|s| s.strip_prefix(key))
        .and_then(|s| s.strip_prefix('"'))
        .or_else(|| {
            body.strip_prefix('\'')
                .and_then(|s| s.strip_prefix(key))
                .and_then(|s| s.strip_prefix('\''))
        })?;
    quoted.trim_start().strip_prefix(':').map(str::trim)
}

fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let (mut in_single, mut in_double) = (false, false);
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\'' && !in_double {
            in_single = !in_single;
        } else if b == b'"' && !in_single {
            in_double = !in_double;
        } else if b == b'#'
            && !in_single
            && !in_double
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
        {
            return &line[..i];
        }
    }
    line
}

fn unquote(raw: &str) -> String {
    let s = raw.trim().trim_end_matches(',').trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}
