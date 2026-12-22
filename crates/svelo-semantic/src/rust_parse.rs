//! `syn` recurses once per nesting level, so a deeply nested source overflows
//! the stack and aborts the process. Every Rust file is parsed through here.
use proc_macro2::{Span, TokenStream, TokenTree};

const MAX_NESTING: usize = 128;

/// [`syn::parse_file`] that fails for sources nested deeper than [`MAX_NESTING`].
pub(crate) fn parse_file(source: &str) -> syn::Result<syn::File> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    // A shebang line is dropped before lexing, keeping the line numbers.
    let body = match source.strip_prefix("#!") {
        Some(rest) if !rest.trim_start().starts_with('[') => {
            rest.find('\n').map_or("", |end| &rest[end..])
        }
        _ => source,
    };
    let tokens: TokenStream = body.parse()?;
    if too_deep(tokens.clone()) {
        let message = format!("nesting deeper than {MAX_NESTING} levels");
        return Err(syn::Error::new(Span::call_site(), message));
    }
    syn::parse2(tokens)
}

/// Bracket depth of the token tree, walked without recursion. Brackets in
/// strings and comments are no groups and do not count.
fn too_deep(tokens: TokenStream) -> bool {
    let mut open = vec![tokens.into_iter()];
    while let Some(level) = open.last_mut() {
        match level.next() {
            Some(TokenTree::Group(group)) => {
                if open.len() > MAX_NESTING {
                    return true;
                }
                open.push(group.stream().into_iter());
            }
            Some(_) => {}
            None => {
                open.pop();
            }
        }
    }
    false
}
