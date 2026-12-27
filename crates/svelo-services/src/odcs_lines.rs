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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_comment_only_files_default_to_line_one() {
        for input in ["", "\n\n   \n", "# leading comment\n  # indented comment\n"] {
            let mut map = LineMap::scan(input);
            assert_eq!(map.root_line, 1);
            assert_eq!(map.kind_line, 1);
            assert_eq!(map.take_name_line("missing"), 1);
        }
    }

    #[test]
    fn resolves_top_level_kind_and_ignores_indented_kind() {
        let yaml = "\n# header\nversion: 1.0\nschema:\n  kind: Table\nkind: DataContract\n";
        let map = LineMap::scan(yaml);
        assert_eq!(map.root_line, 3);
        assert_eq!(map.kind_line, 6);

        let indented_only = "\nmetadata:\n  kind: Table\n\tkind: View\n";
        let fallback = LineMap::scan(indented_only);
        assert_eq!(fallback.root_line, 2);
        assert_eq!(fallback.kind_line, 2);

        let quoted_double = "\n\"kind\": \"DataContract\",\n";
        assert_eq!(LineMap::scan(quoted_double).kind_line, 2);

        let quoted_single = "\n'kind': 'DataContract'\n";
        assert_eq!(LineMap::scan(quoted_single).kind_line, 2);
    }

    #[test]
    fn resolves_yaml_list_quoted_and_json_names_in_fifo_order() {
        let doc = "\
# ODCS contract
kind: DataContract
schema:
  - name: orders
    properties:
      - name: id
      - \"name\": \"customer_id\",
      - 'name': 'line_item'
      - rename: ignored_rename
      - namespace: ignored_ns
  - name: invoices
    properties:
      - name: id
";
        let mut map = LineMap::scan(doc);
        assert_eq!(map.root_line, 2);
        assert_eq!(map.kind_line, 2);
        assert_eq!(map.take_name_line("orders"), 4);
        assert_eq!(map.take_name_line("id"), 6);
        assert_eq!(map.take_name_line("id"), 13);
        assert_eq!(map.take_name_line("id"), 2);
        assert_eq!(map.take_name_line("customer_id"), 7);
        assert_eq!(map.take_name_line("line_item"), 8);
        assert_eq!(map.take_name_line("invoices"), 11);
        assert_eq!(map.take_name_line("ignored_rename"), 2);
        assert_eq!(map.take_name_line("ignored_ns"), 2);
    }

    #[test]
    fn handles_inline_comments_and_hash_inside_quotes_or_tokens() {
        let doc = "\
# name: ghost
kind: DataContract # top comment
schema:
  - name: orders # inline comment
  - name: \"a # kept\" # trailing comment
  - name: 'b # kept' # trailing comment
  - name: foo#bar # hash inside token stays
";
        let mut map = LineMap::scan(doc);
        assert_eq!(map.root_line, 2);
        assert_eq!(map.kind_line, 2);
        assert_eq!(map.take_name_line("ghost"), 2);
        assert_eq!(map.take_name_line("orders"), 4);
        assert_eq!(map.take_name_line("a # kept"), 5);
        assert_eq!(map.take_name_line("b # kept"), 6);
        assert_eq!(map.take_name_line("foo#bar"), 7);
    }

    #[test]
    fn resolves_multiline_name_values_across_comments_and_blanks() {
        let doc = "\
kind: DataContract
schema:
  - name:
      orders
  - name: # value follows below
      # comment between key and value

      \"shipments\", # trailing comment
  - name:
      'item_code'
";
        let mut map = LineMap::scan(doc);
        assert_eq!(map.take_name_line("orders"), 4);
        assert_eq!(map.take_name_line("shipments"), 8);
        assert_eq!(map.take_name_line("item_code"), 10);
    }

    #[test]
    fn scan_scales_linearly_with_line_count() {
        use std::fmt::Write as _;
        let build = |n: usize| {
            let mut s = String::from("kind: DataContract\nschema:\n");
            for i in 0..n {
                let _ = writeln!(s, "  - name: table_{i} # comment {i}");
            }
            s
        };
        let small = build(1_000);
        let large = build(4_000);
        let (t_small, t_large) = svelo_test_support::test_clock::fastest_pair(
            3,
            || {
                let mut m = LineMap::scan(&small);
                assert_eq!(m.take_name_line("table_999"), 1_002);
            },
            || {
                let mut m = LineMap::scan(&large);
                assert_eq!(m.take_name_line("table_3999"), 4_002);
            },
        );
        let ratio = t_large / t_small;
        assert!(
            ratio < 8.0,
            "expected linear scan ratio < 8.0, got {ratio:.2}"
        );
    }
}
