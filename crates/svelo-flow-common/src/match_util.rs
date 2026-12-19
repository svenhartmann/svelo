//! Linear-time Ant/glob pattern matching and per-file line-number tables shared across readers.

use std::collections::BTreeMap;

/// Wildcard matcher (`*` matches any byte sequence, `?` matches one byte) in O(|p| * |s|) time.
pub fn glob_match(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0usize, 0usize);
    let (mut star_p, mut star_s) = (None::<usize>, 0usize);
    while si < s.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_p = Some(pi);
            star_s = si;
            pi += 1;
        } else if let Some(sp) = star_p {
            star_s += 1;
            si = star_s;
            pi = sp + 1;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Three-valued Ant path matcher (`**` matches zero or more path segments) using O(|pat| * |path|) DP.
pub fn ant_match<T, P, S>(pat: &[P], path: &[S], seg: impl Fn(&str, &str) -> T, no: T, yes: T) -> T
where
    T: Copy + Ord,
    P: AsRef<str>,
    S: AsRef<str>,
{
    let n = path.len();
    let mut dp = vec![no; n + 1];
    dp[n] = yes;
    let mut next = vec![no; n + 1];
    for r in pat.iter().rev() {
        let r = r.as_ref();
        if r == "**" {
            let mut best = no;
            for j in (0..=n).rev() {
                best = best.max(dp[j]);
                next[j] = best;
            }
        } else {
            next[n] = no;
            for j in 0..n {
                next[j] = seg(r, path[j].as_ref()).min(dp[j + 1]);
            }
        }
        std::mem::swap(&mut dp, &mut next);
    }
    dp[0]
}

/// Per-file newline offset table for O(log N) 1-based line lookups.
pub struct LineIndex {
    newlines: Vec<usize>,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let newlines = text
            .as_bytes()
            .iter()
            .enumerate()
            .filter_map(|(i, &b)| (b == b'\n').then_some(i))
            .collect();
        Self { newlines }
    }

    /// 1-based line number of byte offset `at`.
    pub fn line(&self, at: usize) -> u32 {
        let count = self.newlines.partition_point(|&n| n < at);
        u32::try_from(count + 1).unwrap_or(u32::MAX)
    }
}

/// Build a single-pass map of YAML dotted key paths and leaf keys to their 1-based line numbers.
/// Ignores blank lines and `#` comments so evidence lines never point to comments.
pub fn yaml_key_lines(text: &str) -> (BTreeMap<String, u32>, BTreeMap<String, u32>) {
    let mut full = BTreeMap::new();
    let mut leaf = BTreeMap::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" || trimmed == "..." {
            continue;
        }
        let indent = raw.len() - trimmed.len();
        let body = trimmed.trim_start_matches("- ").trim_start();
        let Some((key, _)) = body.split_once(':') else {
            continue;
        };
        let key = key.trim().trim_matches(|c| c == '\'' || c == '"');
        if key.is_empty() {
            continue;
        }
        while stack.last().is_some_and(|(ind, _)| *ind >= indent) {
            stack.pop();
        }
        stack.push((indent, key.to_string()));
        let line = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        let dotted = stack
            .iter()
            .map(|(_, k)| k.as_str())
            .collect::<Vec<_>>()
            .join(".");
        full.entry(dotted).or_insert(line);
        leaf.entry(key.to_string()).or_insert(line);
    }
    (full, leaf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_and_ant_avoid_exponential_backtracking() {
        let pat = format!("{}b", "*a".repeat(30));
        let txt = "a".repeat(60);
        assert!(!glob_match(pat.as_bytes(), txt.as_bytes()));
        assert!(glob_match(b"a*c?e", b"axxxcde"));

        let ant_pat: Vec<&str> = std::iter::repeat_n("**", 25).chain(["z"]).collect();
        let ant_path: Vec<&str> = std::iter::repeat_n("a", 30).collect();
        let res = ant_match(&ant_pat, &ant_path, |r, p| u8::from(r == p), 0u8, 2u8);
        assert_eq!(res, 0);
    }

    #[test]
    fn line_index_matches_naive_newline_count() {
        let text = "a\nb\n\nc";
        let idx = LineIndex::new(text);
        assert_eq!(idx.line(0), 1);
        assert_eq!(idx.line(2), 2);
        assert_eq!(idx.line(4), 3);
        assert_eq!(idx.line(5), 4);
    }
}
