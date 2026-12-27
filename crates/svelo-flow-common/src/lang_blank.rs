//! Blanking of comments and literal contents for the language readers of
//! ADR 0021/0022: offsets and lines stay those of the source.
use crate::lang_text::{is_id, next_nonws};

/// `src` with every region `region_at` finds replaced by spaces (line breaks
/// kept), so offsets and lines stay those of the source. `region_at(b, i)`
/// gives (blank from, blank to, continue at) for a comment or literal at `i`.
/// A byte order mark is blanked too: it would glue onto the first identifier.
pub fn blank_regions(
    src: &str,
    region_at: impl Fn(&[u8], usize) -> Option<(usize, usize, usize)>,
) -> String {
    let mut b = src.as_bytes().to_vec();
    if b.starts_with("\u{FEFF}".as_bytes()) {
        b[..3].fill(b' ');
    }
    let mut i = 0;
    while i < b.len() {
        match region_at(&b, i) {
            Some((from, to, next)) => {
                blank(&mut b, from, to);
                i = next.max(i + 1);
            }
            None => i += 1,
        }
    }
    String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Spaces for `b[from..to]`, line breaks kept; bounds are clamped.
pub fn blank(b: &mut [u8], from: usize, to: usize) {
    let to = to.min(b.len());
    for c in &mut b[from.min(to)..to] {
        if *c != b'\n' {
            *c = b' ';
        }
    }
}

/// Offset of `pat` at or after `from`.
pub fn find(b: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    if pat.is_empty() {
        return (from <= b.len()).then_some(from);
    }
    b.get(from..)?
        .windows(pat.len())
        .position(|w| w == pat)
        .map(|p| from + p)
}

/// Offset of the line break ending the line of `i`, or the end.
pub fn line_end(b: &[u8], i: usize) -> usize {
    let i = i.min(b.len());
    b[i..]
        .iter()
        .position(|&c| c == b'\n')
        .map_or(b.len(), |p| i + p)
}

fn matching_parens(b: &[u8]) -> Vec<usize> {
    let mut close = vec![0usize; b.len()];
    let mut stack = Vec::new();
    for (i, &c) in b.iter().enumerate() {
        if c == b'(' {
            stack.push(i);
        } else if c == b')'
            && let Some(open) = stack.pop()
        {
            close[open] = i;
        }
    }
    close
}

/// `raw` with every `@a.B(…)` (Java annotation, TypeScript decorator) replaced
/// by spaces; offsets unchanged.
pub fn blank_at_markers(raw: &str) -> String {
    let mut b = raw.as_bytes().to_vec();
    let mut parens: Option<Vec<usize>> = None;
    let mut k = 0;
    while k < b.len() {
        if b[k] != b'@' {
            k += 1;
            continue;
        }
        let mut end = (k + 1..b.len())
            .find(|&j| !(is_id(b[j]) || b[j] == b'.'))
            .unwrap_or(b.len());
        if let Some(o) = next_nonws(&b, end).filter(|&o| b[o] == b'(') {
            let table = parens.get_or_insert_with(|| matching_parens(&b));
            if table[o] > o {
                end = table[o] + 1;
            }
        }
        blank(&mut b, k, end);
        k = end;
    }
    String::from_utf8(b).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_test_support::test_clock::fastest_pair;

    fn sample_region_at(b: &[u8], i: usize) -> Option<(usize, usize, usize)> {
        if b[i..].starts_with(b"//") {
            let end = line_end(b, i + 2);
            return Some((i, end, end));
        }
        if b[i..].starts_with(b"/*") {
            let end = find(b, i + 2, b"*/").map_or(b.len(), |p| p + 2);
            return Some((i, end, end));
        }
        if b[i] == b'"' {
            let mut j = i + 1;
            while j < b.len() {
                if b[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if b[j] == b'"' {
                    return Some((i + 1, j, j + 1));
                }
                j += 1;
            }
            return Some((i + 1, b.len(), b.len()));
        }
        None
    }

    #[test]
    fn blank_regions_blanks_comments_strings_multiline_and_bom() {
        let src = "\u{FEFF}let a = \"hi \\\"x\\\"\"; // note\n/* line1\nline2 */let b = 1;\n";
        let out = blank_regions(src, sample_region_at);
        assert_eq!(out.len(), src.len());
        assert_eq!(out.lines().count(), src.lines().count());
        assert!(
            out.starts_with("   let a = \"        \";        \n"),
            "{out:?}"
        );
        assert!(out.contains("        \n        let b = 1;\n"), "{out:?}");
        assert!(!out.contains("note") && !out.contains("line1") && !out.contains("hi"));
    }

    #[test]
    fn blank_regions_handles_empty_unclosed_and_non_advancing_regions() {
        assert_eq!(blank_regions("", sample_region_at), "");
        assert_eq!(blank_regions("\u{FEFF}", sample_region_at), "   ");

        let unclosed_comment = "fn f() /* open\nstill comment";
        let out = blank_regions(unclosed_comment, sample_region_at);
        assert_eq!(out, "fn f()        \n             ");

        let unclosed_str = "let s = \"unterminated\nnext";
        let out_str = blank_regions(unclosed_str, sample_region_at);
        assert_eq!(out_str, "let s = \"            \n    ");

        // Non-advancing callback must still make progress and terminate.
        let non_advancing = blank_regions("abc", |_, i| Some((i, i + 1, 0)));
        assert_eq!(non_advancing, "   ");

        // Partial blanking across a multi-byte UTF-8 character does not panic.
        let lossy = blank_regions("äx", |_, i| (i == 0).then_some((0, 1, 1)));
        assert!(lossy.ends_with('x'), "{lossy:?}");
    }

    #[test]
    fn blank_clamps_bounds_and_preserves_newlines() {
        let mut buf = b"ab\ncd\r\nef".to_vec();
        blank(&mut buf, 1, 100);
        assert_eq!(buf, b"a \n   \n  ");

        let mut rev = b"hello".to_vec();
        blank(&mut rev, 4, 2);
        assert_eq!(rev, b"hello");

        let mut empty = Vec::new();
        blank(&mut empty, 0, 5);
        assert!(empty.is_empty());
    }

    #[test]
    fn find_and_line_end_cover_hits_misses_and_boundaries() {
        let data = b"alpha\nbeta\r\ngamma";
        assert_eq!(find(data, 0, b"alpha"), Some(0));
        assert_eq!(find(data, 6, b"beta"), Some(6));
        assert_eq!(find(data, 7, b"beta"), None);
        assert_eq!(find(data, data.len(), b"a"), None);
        assert_eq!(find(data, data.len() + 5, b"a"), None);
        assert_eq!(find(b"hi", 0, b"longer"), None);

        assert_eq!(line_end(data, 0), 5);
        assert_eq!(line_end(data, 5), 5);
        assert_eq!(line_end(data, 6), 11);
        assert_eq!(line_end(data, 12), data.len());
        assert_eq!(line_end(data, data.len()), data.len());
        assert_eq!(line_end(b"", 0), 0);
    }

    #[test]
    fn find_empty_pattern_and_line_end_past_eof_do_not_panic() {
        assert_eq!(find(b"abc", 0, b""), Some(0));
        assert_eq!(find(b"abc", 3, b""), Some(3));
        assert_eq!(find(b"abc", 4, b""), None);
        assert_eq!(line_end(b"abc", 10), 3);
    }

    #[test]
    fn blank_at_markers_strips_annotations_and_handles_edge_cases() {
        let src = "@Override\n@javax.ws.Path(\"/a\",\n nested = (1, 2))\npublic class C {}\n";
        let out = blank_at_markers(src);
        assert_eq!(out.len(), src.len());
        assert_eq!(out.lines().count(), src.lines().count());
        assert!(out.ends_with("\npublic class C {}\n"), "{out:?}");
        assert!(!out.contains("Override") && !out.contains("Path") && !out.contains("nested"));

        assert_eq!(blank_at_markers("@Foo (1) x"), "         x");
        assert_eq!(blank_at_markers("@"), " ");
        assert_eq!(blank_at_markers("@ x"), "  x");

        // Unclosed paren blanks only the marker name and still blanks a later balanced marker.
        assert_eq!(blank_at_markers("@Foo(@Bar(1) z"), "    (        z");

        let unicode = "@Übung(1) int x;";
        let out_u = blank_at_markers(unicode);
        assert_eq!(out_u.len(), unicode.len());
        assert!(out_u.ends_with(" int x;"), "{out_u:?}");
    }

    #[test]
    fn blank_at_markers_scales_linearly_on_unclosed_parens() {
        let small = "@a(".repeat(2_000);
        let large = "@a(".repeat(8_000);
        let (t_small, t_large) = fastest_pair(
            3,
            || {
                std::hint::black_box(blank_at_markers(&small));
            },
            || {
                std::hint::black_box(blank_at_markers(&large));
            },
        );
        let ratio = t_large / t_small;
        assert!(
            ratio < 8.0,
            "expected linear scaling on unclosed parens, got ratio {ratio:.2}"
        );
    }
}
