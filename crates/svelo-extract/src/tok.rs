//! Lexer tokens shared by the Kotlin, Swift and Scala extractors: the token
//! record, operator merging and bracket pairs. Language rules (keywords,
//! interpolation, body ends) stay in each language's `tokens.rs`.

use std::collections::BTreeMap;

use crate::lex::{Flavor, tokens};

pub(crate) struct Tok {
    pub(crate) text: String,
    pub(crate) literal: bool,
    pub(crate) line: u32,
    pub(crate) end_line: u32,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl Tok {
    /// A name; backtick-quoted names count although the lexer marks them literal.
    pub(crate) fn is_name(&self) -> bool {
        (!self.literal
            && self
                .text
                .starts_with(|c: char| c.is_alphabetic() || c == '_'))
            || self.text.starts_with('`')
    }
}

/// Lexer tokens without line breaks, with adjacent operator characters merged
/// into the entries of `operators` (longest first).
pub(crate) fn merge_operators(source: &str, flavor: Flavor, operators: &[&str]) -> Vec<Tok> {
    let raw: Vec<_> = tokens(source, flavor)
        .into_iter()
        .filter(|token| token.text != "\n")
        .collect();
    let mut out: Vec<Tok> = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let width = operators
            .iter()
            .map(|op| op.chars().count())
            .find(|&n| {
                let part = &raw[i..(i + n).min(raw.len())];
                part.len() == n
                    && part.windows(2).all(|w| w[0].end == w[1].start)
                    && part.iter().all(|t| !t.literal)
                    && operators.contains(&&source[part[0].start..part[n - 1].end])
            })
            .unwrap_or(1);
        let (first, last) = (&raw[i], &raw[i + width - 1]);
        out.push(Tok {
            text: source[first.start..last.end].to_owned(),
            literal: first.literal,
            line: first.line,
            end_line: last.end_line,
            start: first.start,
            end: last.end,
        });
        i += width;
    }
    out
}

/// The index of the closing bracket for every opening one; `None` when unbalanced.
pub(crate) fn pairs(toks: &[Tok]) -> Option<BTreeMap<usize, usize>> {
    let mut open = Vec::new();
    let mut out = BTreeMap::new();
    for (index, token) in toks.iter().enumerate().filter(|(_, t)| !t.literal) {
        match token.text.as_str() {
            "(" | "[" | "{" => open.push(index),
            ")" | "]" | "}" => {
                out.insert(open.pop()?, index);
            }
            _ => {}
        }
    }
    open.is_empty().then_some(out)
}
