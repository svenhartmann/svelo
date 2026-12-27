//! One count limit for YAML read by libyaml, shared by every reader that parses YAML.

/// libyaml reads nested flow collections in quadratic time (32 000 levels 3.7 s, 100 000 levels
/// 14 s) and nothing short of its own lexer tells real nesting from quoted text: a YAML file
/// with more `[`/`{` bytes than this, wherever they stand, is not read.
pub const FLOW_BYTES: usize = 10_000;

/// True when `text` has more `[`/`{` bytes than `FLOW_BYTES`.
pub fn too_many_flow_bytes(text: &str) -> bool {
    too_many_flow_bytes_in(text.as_bytes())
}

/// The same check for bytes read from a file.
pub fn too_many_flow_bytes_in(bytes: &[u8]) -> bool {
    bytes.iter().filter(|b| matches!(b, b'[' | b'{')).count() > FLOW_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_test_support::test_clock::fastest_pair;

    #[test]
    fn accepts_empty_and_valid_block_or_small_flow_yaml() {
        assert!(!too_many_flow_bytes(""));
        assert!(!too_many_flow_bytes_in(b""));
        assert!(!too_many_flow_bytes("   \n\t\n"));
        let block_yaml = "\
            ---\n\
            service:\n\
              name: orders\n\
              ports:\n\
                - 8080\n\
                - 8443\n\
            items: [1, 2, 3]\n\
            meta: {env: prod, tags: [a, b]}\n";
        assert!(!too_many_flow_bytes(block_yaml));
        assert!(!too_many_flow_bytes_in(block_yaml.as_bytes()));
    }

    #[test]
    fn enforces_exact_flow_bytes_boundary() {
        let exact_brackets = "[".repeat(FLOW_BYTES);
        let over_brackets = "[".repeat(FLOW_BYTES + 1);
        assert!(!too_many_flow_bytes(&exact_brackets));
        assert!(too_many_flow_bytes(&over_brackets));

        let exact_braces = "{".repeat(FLOW_BYTES);
        let over_braces = "{".repeat(FLOW_BYTES + 1);
        assert!(!too_many_flow_bytes(&exact_braces));
        assert!(too_many_flow_bytes(&over_braces));

        let mixed_exact = format!(
            "{}{}",
            "[".repeat(FLOW_BYTES / 2),
            "{".repeat(FLOW_BYTES / 2)
        );
        let mixed_over = format!("{mixed_exact}[");
        assert!(!too_many_flow_bytes(&mixed_exact));
        assert!(too_many_flow_bytes(&mixed_over));
    }

    #[test]
    fn ignores_closing_brackets_and_counts_quoted_or_commented_openers() {
        let closers = "]}".repeat(FLOW_BYTES * 2);
        assert!(!too_many_flow_bytes(&closers));

        let quoted = format!("msg: \"{}\"\n", "[".repeat(FLOW_BYTES + 1));
        assert!(too_many_flow_bytes(&quoted));

        let commented = format!("# {}\nkey: value\n", "{".repeat(FLOW_BYTES + 1));
        assert!(too_many_flow_bytes(&commented));
    }

    #[test]
    fn rejects_deeply_nested_flow_collections_and_allows_large_block_yaml() {
        let nested_seq = format!(
            "{}{}",
            "[".repeat(FLOW_BYTES + 1),
            "]".repeat(FLOW_BYTES + 1)
        );
        assert!(too_many_flow_bytes(&nested_seq));

        let nested_map = format!(
            "{}{}",
            "{".repeat(FLOW_BYTES + 1),
            "}".repeat(FLOW_BYTES + 1)
        );
        assert!(too_many_flow_bytes(&nested_map));

        let large_block = "key: value\n".repeat(50_000);
        assert!(!too_many_flow_bytes(&large_block));
    }

    #[test]
    fn handles_raw_non_utf8_bytes() {
        let mut raw = vec![0xFF, 0xFE, 0x00, 0x80];
        raw.extend(std::iter::repeat_n(b'[', FLOW_BYTES));
        raw.extend([0xC0, 0xAF, b']', b'}']);
        assert!(!too_many_flow_bytes_in(&raw));

        raw.push(b'{');
        assert!(too_many_flow_bytes_in(&raw));
    }

    #[test]
    fn scales_linearly_with_input_size() {
        let small = format!("{}a: 1\n", "[".repeat(FLOW_BYTES / 2)).repeat(8);
        let large = small.repeat(4);
        let (t_small, t_large) = fastest_pair(
            3,
            || {
                std::hint::black_box(too_many_flow_bytes(&small));
            },
            || {
                std::hint::black_box(too_many_flow_bytes(&large));
            },
        );
        let ratio = t_large / t_small;
        assert!(ratio < 8.0, "expected linear scaling, got ratio {ratio:.2}");
    }
}
