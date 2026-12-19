//! What the GORM reader does not read, as diagnostics and unknown names (ticket 16).
use super::super::sql_ddl::{Mention, Note};
use std::collections::BTreeSet;

/// A `.Table(` call whose argument is no literal: an unknown name, which the service
/// report turns into the "not a literal" diagnostic.
pub(super) fn variable_table(line: u32) -> Mention {
    Mention {
        name: None,
        schema: None,
        line,
        pointer: "Table(",
        description: "GORM Table() call; its argument is not a literal.",
    }
}

/// Whether the first argument, masked and starting at `rest`, is a variable or an expression
/// (`t`, `"a" + t`): neither empty nor a literal that ends the argument (`)` or `,`).
pub(super) fn is_expression(rest: &str) -> bool {
    match rest.bytes().next() {
        None | Some(b')') => false,
        Some(q @ (b'"' | b'`')) => rest[1..].find(q as char).is_some_and(|i| {
            !matches!(rest[i + 2..].trim_start().bytes().next(), Some(b')' | b','))
        }),
        Some(_) => true,
    }
}

/// `TableName() (name string) {`: the offset of the body's `{` when the result is named.
pub(super) fn named_result_body(params: &str, m: &str, r: usize) -> Option<usize> {
    let inner = m.get(r..)?.strip_prefix('(')?;
    let close = inner.find(')')?;
    let words: Vec<&str> = inner[..close].split_whitespace().collect();
    let rest = &inner[close + 1..];
    let body = rest.trim_start_matches([' ', '\t']);
    let named = params.trim().is_empty() && matches!(words[..], [_, "string"]);
    (named && body.starts_with('{')).then(|| m.len() - body.len())
}

/// `TableName()` methods `(type, line)` whose type is not declared in this file: its table is
/// not read.
pub(super) fn orphans<'a>(
    file: &str,
    methods: impl Iterator<Item = (&'a str, u32)>,
    declared: &BTreeSet<String>,
    notes: &mut Vec<(String, Note)>,
) {
    for (recv, line) in methods.filter(|(r, _)| !declared.contains(*r)) {
        let message = format!(
            "GORM TableName() of `{recv}` (line {line}): the type is not declared in this file, so it is not known to be a model; the table stays unknown."
        );
        notes.push((file.to_owned(), Note { message, gap: true }));
    }
}
