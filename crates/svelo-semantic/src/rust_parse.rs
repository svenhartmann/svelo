//! `syn` recurses with the depth of the tree it builds, and a stack overflow
//! aborts the process. Every Rust file is parsed through here: sources past the
//! limits are refused, and parsing, visiting and dropping run on a large stack.
use proc_macro2::{Delimiter, Spacing, Span, TokenStream, TokenTree, token_stream};

const MAX_NESTING: usize = 128;
/// Bounds operator, type and member chains, which recurse without brackets.
const MAX_WEIGHT: usize = 10_000;
/// Address space only; pages are committed as the recursion touches them.
const STACK_BYTES: usize = 256 << 20;

/// [`syn::parse_file`] that fails for sources past [`MAX_NESTING`] or
/// [`MAX_WEIGHT`]. Call it inside [`on_large_stack`].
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
        let message = "nesting or expression chain too deep";
        return Err(syn::Error::new(Span::call_site(), message));
    }
    syn::parse2(tokens)
}

/// Run `work`, which parses with [`parse_file`] and uses and drops the trees,
/// on a thread whose stack holds every source the limits admit. The thread
/// keeps the caller's tracing context; thread-local caches start empty.
pub(crate) fn on_large_stack<T: Send>(work: impl FnOnce() -> T + Send) -> std::io::Result<T> {
    let span = tracing::Span::current();
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, move || {
                tracing::dispatcher::with_default(&dispatch, || span.in_scope(work))
            })?;
        Ok(thread
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })
}

/// One bracket level of the walk.
struct Level {
    rest: token_stream::IntoIter,
    /// Weight of the group that opened this level.
    base: usize,
    /// Tokens since the last `;`, `,` or `{}` group.
    run: usize,
    /// Unclosed `<`: generic lists nest across their commas.
    angles: usize,
    /// `|` since the last `=>`: closure lists nest across their commas.
    pipes: usize,
    /// The previous token is a joint `-` or `=`.
    arrow: Option<char>,
}

impl Level {
    fn new(tokens: TokenStream, base: usize) -> Self {
        Self {
            rest: tokens.into_iter(),
            base,
            run: 0,
            angles: 0,
            pipes: 0,
            arrow: None,
        }
    }

    /// Count `token`; returns its weight.
    fn count(&mut self, token: &TokenTree) -> usize {
        self.run += 1;
        let weight = self.base + self.run + self.angles + self.pipes;
        let arrow = std::mem::take(&mut self.arrow);
        match token {
            TokenTree::Punct(punct) => match punct.as_char() {
                ';' => (self.run, self.angles, self.pipes) = (0, 0, 0),
                ',' => self.run = 0,
                '<' => self.angles += 1,
                '>' if arrow == Some('=') => self.pipes = 0,
                '>' if arrow.is_none() => self.angles = self.angles.saturating_sub(1),
                '|' => self.pipes += 1,
                c @ ('-' | '=') if punct.spacing() == Spacing::Joint => self.arrow = Some(c),
                _ => {}
            },
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => {
                (self.run, self.angles, self.pipes) = (0, 0, 0);
            }
            _ => {}
        }
        weight
    }
}

/// Bracket depth and token weight, walked without recursion. Brackets in
/// strings and comments are no groups and do not count.
fn too_deep(tokens: TokenStream) -> bool {
    let mut open = vec![Level::new(tokens, 0)];
    while let Some(level) = open.last_mut() {
        let Some(token) = level.rest.next() else {
            open.pop();
            continue;
        };
        let weight = level.count(&token);
        if weight > MAX_WEIGHT {
            return true;
        }
        if let TokenTree::Group(group) = token {
            if open.len() > MAX_NESTING {
                return true;
            }
            open.push(Level::new(group.stream(), weight));
        }
    }
    false
}
