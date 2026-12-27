//! Identifier and keyword helpers shared by the line-based language scanners.

/// `true` for a plain identifier: a letter or `_`, then letters, digits or
/// `_` (digits up front, punctuation and stray characters never match).
pub(crate) fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

/// First identifier token (letters, digits, `_`) of `text`, `None` when
/// there is none.
pub(crate) fn first_identifier(text: &str) -> Option<String> {
    first_token(text, |c| c.is_alphanumeric() || c == '_')
}

/// [`first_identifier`] that also counts `$` as an identifier character.
pub(crate) fn first_identifier_with_dollar(text: &str) -> Option<String> {
    first_token(text, |c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// The first run of `is_part` characters in `text`, `None` when there is none.
fn first_token(text: &str, is_part: impl Fn(char) -> bool) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0usize;
    while index < chars.len() && !is_part(chars[index]) {
        index += 1;
    }
    let start = index;
    while index < chars.len() && is_part(chars[index]) {
        index += 1;
    }
    (index > start).then(|| chars[start..index].iter().collect())
}

/// The remainder of `code` after the whole word `word` (followed by
/// whitespace) and its trailing whitespace, `None` when `code` does not
/// open with that word plus a non-empty remainder.
pub(crate) fn strip_word<'a>(code: &'a str, word: &str) -> Option<&'a str> {
    let rest = code.strip_prefix(word)?;
    let trimmed = rest.trim_start();
    (!trimmed.is_empty() && trimmed.len() != rest.len()).then_some(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_identifier_accepts_ascii_and_unicode_and_rejects_invalid() {
        for valid in [
            "a",
            "Z",
            "_",
            "_0",
            "foo_bar_9",
            "CamelCase",
            "über",
            "αβγ",
            "名前",
            "_λ42",
            "a²",
        ] {
            assert!(is_identifier(valid), "expected valid identifier: {valid:?}");
        }
        for invalid in [
            "", "0", "0abc", "9_foo", "foo-bar", "foo.bar", "foo bar", "$foo", "foo$bar", "foo\n",
            "foo\0bar", "²", "!", "@name",
        ] {
            assert!(
                !is_identifier(invalid),
                "expected invalid identifier: {invalid:?}"
            );
        }
    }

    #[test]
    fn is_identifier_rejects_lookalike_punctuation_and_invisibles() {
        for bad in [
            "\u{200B}foo",
            "foo\u{200B}",
            "\u{FEFF}foo",
            "\u{00A0}foo",
            "\u{FF3F}foo",
            "foo\u{2010}bar",
            "foo\u{2212}bar",
            "a\u{00B7}b",
            "\u{0301}",
            "e\u{0301}",
        ] {
            assert!(!is_identifier(bad), "expected rejected lookalike: {bad:?}");
        }
        // Cyrillic 'а' (U+0430) is Unicode alphabetic, distinct from ASCII 'a'.
        let cyrillic = "\u{0430}bc";
        assert!(is_identifier(cyrillic));
        assert_ne!(cyrillic, "abc");
    }

    #[test]
    fn first_identifier_extracts_first_token_across_boundaries() {
        assert_eq!(first_identifier("Foo").as_deref(), Some("Foo"));
        assert_eq!(
            first_identifier("  ::(bar_1) baz").as_deref(),
            Some("bar_1")
        );
        assert_eq!(first_identifier("foo-bar").as_deref(), Some("foo"));
        assert_eq!(first_identifier("foo.bar").as_deref(), Some("foo"));
        assert_eq!(first_identifier("foo$bar").as_deref(), Some("foo"));
        assert_eq!(first_identifier("$scope.x").as_deref(), Some("scope"));
        assert_eq!(first_identifier("  [über_42] ").as_deref(), Some("über_42"));
        assert_eq!(first_identifier("42x y").as_deref(), Some("42x"));
        assert_eq!(first_identifier(""), None);
        assert_eq!(first_identifier("   \t\n"), None);
        assert_eq!(first_identifier("::()+-*/$@"), None);
    }

    #[test]
    fn first_identifier_with_dollar_includes_dollar_and_handles_edge_cases() {
        assert_eq!(
            first_identifier_with_dollar("$scope.id").as_deref(),
            Some("$scope")
        );
        assert_eq!(
            first_identifier_with_dollar("a$b + c").as_deref(),
            Some("a$b")
        );
        assert_eq!(first_identifier_with_dollar("$$").as_deref(), Some("$$"));
        assert_eq!(
            first_identifier_with_dollar("  ($jquery_1) ").as_deref(),
            Some("$jquery_1")
        );
        assert_eq!(
            first_identifier_with_dollar("  $über_1 ").as_deref(),
            Some("$über_1")
        );
        assert_eq!(first_identifier_with_dollar(""), None);
        assert_eq!(first_identifier_with_dollar("  ::()+-*/@ "), None);
    }

    #[test]
    fn strip_word_requires_exact_word_whitespace_and_non_empty_remainder() {
        assert_eq!(strip_word("class Foo", "class"), Some("Foo"));
        assert_eq!(strip_word("class\t\n  Foo bar", "class"), Some("Foo bar"));
        assert_eq!(strip_word("class\u{00A0}Foo", "class"), Some("Foo"));
        assert_eq!(strip_word("  Foo", ""), Some("Foo"));

        for miss in [
            "classroom Foo",
            "class_name Foo",
            "class1 Foo",
            "class(Foo)",
            "class:Foo",
            "class.Foo",
            "class",
            "class   ",
            "class\t\n",
            " class Foo",
            "Class Foo",
            "",
        ] {
            assert_eq!(
                strip_word(miss, "class"),
                None,
                "unexpected match for {miss:?}"
            );
        }
        assert_eq!(strip_word("Foo", ""), None);
    }

    #[test]
    fn handles_large_adversarial_inputs_without_stall() {
        let punct = ":".repeat(100_000);
        assert_eq!(first_identifier(&punct), None);
        assert_eq!(first_identifier_with_dollar(&punct), None);

        let mut big_id = "a".repeat(100_000);
        assert!(is_identifier(&big_id));
        big_id.push('-');
        assert!(!is_identifier(&big_id));

        let wide_gap = format!("def{}target", " ".repeat(100_000));
        assert_eq!(strip_word(&wide_gap, "def"), Some("target"));
    }
}
