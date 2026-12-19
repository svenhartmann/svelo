//! Display helpers shared by the CLI and the desktop app.

use std::borrow::Cow;

/// Repository strings must not forge a line or reorder text in a text view.
/// Newlines, other control characters and bidi controls become `\u{..}`; tab,
/// umlauts and emoji stay. A backslash is left alone (ordinary Windows paths
/// stay byte-identical), so the escape is not reversible, which is fine for display.
/// Zero-width characters are escaped too: a ZWJ inside an emoji sequence becomes
/// visible, which is accepted.
pub fn one_line(text: &str) -> Cow<'_, str> {
    let hostile = |c: char| {
        (c.is_control() && c != '\t')
            || matches!(c, '\u{61c}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{2060}'
                    | '\u{feff}'
                    | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    if !text.chars().any(hostile) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if hostile(c) {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_borrowed_and_unchanged() {
        for s in ["", "src/main.rs", "Größe\tTab 🚀", r"C:\dir\file", "日本語"] {
            assert!(matches!(one_line(s), Cow::Borrowed(b) if b == s), "{s}");
        }
    }

    #[test]
    fn line_breaks_and_control_characters_become_visible() {
        assert_eq!(one_line("a\nb\rc"), "a\\u{a}b\\u{d}c");
        assert_eq!(one_line("x\u{1b}[2J"), "x\\u{1b}[2J");
        assert_eq!(
            one_line("a\u{0}b\u{7f}c\u{85}d"),
            "a\\u{0}b\\u{7f}c\\u{85}d"
        );
    }

    #[test]
    fn bidi_controls_become_visible() {
        for c in [
            '\u{61c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}',
        ] {
            let input = format!("a{c}b");
            assert_eq!(one_line(&input), format!("a\\u{{{:x}}}b", c as u32));
        }
    }

    #[test]
    fn separators_and_zero_width_characters_become_visible() {
        for c in [
            '\u{2028}', '\u{2029}', '\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}',
        ] {
            let input = format!("a{c}b");
            assert_eq!(one_line(&input), format!("a\\u{{{:x}}}b", c as u32));
        }
    }

    #[test]
    fn backslash_is_not_escaped() {
        assert_eq!(one_line(r"a\nb"), r"a\nb");
    }
}
