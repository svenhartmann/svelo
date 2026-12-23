//! `syn` recurses with the depth of the tree it builds, and a stack overflow
//! aborts the process. Every Rust file is parsed through here: sources past the
//! limits are refused, and parsing, visiting and dropping run on a large stack.
use proc_macro2::{Delimiter, Punct, Spacing, Span, TokenStream, TokenTree, token_stream};
use syn::visit::Visit;

const MAX_NESTING: usize = 128;
/// Bounds operator, type and member chains, which recurse without brackets.
const MAX_WEIGHT: usize = 10_000;
/// Segments and bytes of a path, enclosing modules and `use` groups included:
/// every import copies its path.
pub(crate) const MAX_SEGMENTS: usize = 128;
const MAX_PATH_BYTES: usize = 1024;
/// Segments summed over all `use` leaves of a file, enclosing modules included.
/// The largest real file seen has 9,360 (objc2-app-kit).
const MAX_USE_SEGMENTS: usize = 50_000;
/// Address space only; pages are committed as the recursion touches them.
const STACK_BYTES: usize = 256 << 20;

/// [`syn::parse_file`] that fails for sources past [`MAX_NESTING`],
/// [`MAX_WEIGHT`], [`MAX_SEGMENTS`], [`MAX_PATH_BYTES`] or [`MAX_USE_SEGMENTS`]. Call it inside [`on_large_stack`].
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
    let refused = || {
        let message = "nesting, path or expression chain too deep";
        syn::Error::new(Span::call_site(), message)
    };
    if too_deep(tokens.clone()) {
        return Err(refused());
    }
    let file = syn::parse2(tokens)?;
    let mut uses = UseSegments::default();
    uses.visit_file(&file);
    if uses.total > MAX_USE_SEGMENTS {
        return Err(refused());
    }
    Ok(file)
}

#[derive(Default)]
struct UseSegments {
    modules: usize,
    total: usize,
}

impl UseSegments {
    fn add(&mut self, tree: &syn::UseTree, segments: usize) {
        match tree {
            syn::UseTree::Path(path) => self.add(&path.tree, segments + 1),
            syn::UseTree::Group(group) => {
                for item in &group.items {
                    self.add(item, segments);
                }
            }
            _ => self.total += segments + 1,
        }
    }
}

impl<'ast> Visit<'ast> for UseSegments {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.add(&item.tree, self.modules);
    }
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        self.modules += 1;
        syn::visit::visit_item_mod(self, item);
        self.modules -= 1;
    }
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
    /// The previous token is a `{}` group.
    block: bool,
    path: Path,
}

/// The path being read at one level.
#[derive(Default)]
struct Path {
    /// Segments and bytes of the enclosing modules and `use` groups.
    outer: (usize, usize),
    current: (usize, usize),
    colons: usize,
    /// Saved path lengths before open `<` in turbofish or generic segments.
    saved: Vec<(usize, usize)>,
    /// Previous token was a joint `-` or `=`.
    arrow: bool,
    /// The last one or two tokens are `mod` and its name.
    keyword: bool,
    name: bool,
}

impl Path {
    fn opens_angle(&self, colons: usize) -> bool {
        colons >= 2 || self.current.0 > self.outer.0
    }

    fn step_punct(&mut self, punct: &Punct, colons: usize, arrow: bool) {
        match punct.as_char() {
            ':' => {
                self.colons = colons + 1;
                // The `:` of `name: ::a::b` ends the path before it.
                if colons == 0 && punct.spacing() == Spacing::Alone {
                    self.current = self.outer;
                }
            }
            '<' => {
                if self.opens_angle(colons) && self.saved.len() < MAX_NESTING {
                    self.saved.push(self.current);
                }
                self.current = self.outer;
            }
            '>' if !arrow => self.current = self.saved.pop().unwrap_or(self.outer),
            ';' => {
                self.saved.clear();
                self.current = self.outer;
            }
            '-' | '=' if punct.spacing() == Spacing::Joint => {
                self.arrow = true;
                self.current = self.outer;
            }
            _ => self.current = self.outer,
        }
    }

    /// Read `token`; returns what a group opened by it inherits.
    fn step(&mut self, token: &TokenTree) -> (usize, usize) {
        let colons = std::mem::take(&mut self.colons);
        let name = std::mem::take(&mut self.name);
        let keyword = std::mem::take(&mut self.keyword);
        let arrow = std::mem::take(&mut self.arrow);
        match token {
            TokenTree::Ident(ident) => {
                let text = ident.to_string();
                let before = if colons >= 2 {
                    self.current
                } else {
                    self.outer
                };
                self.current = (before.0 + 1, before.1 + text.len());
                (self.name, self.keyword) = (keyword, text == "mod");
            }
            TokenTree::Punct(punct) => self.step_punct(punct, colons, arrow),
            TokenTree::Group(group) => {
                let module = name && group.delimiter() == Delimiter::Brace;
                if colons >= 2 || module {
                    return self.current;
                }
                self.current = self.outer;
            }
            _ => self.current = self.outer,
        }
        self.outer
    }
}

impl Level {
    fn new(tokens: TokenStream, base: usize, outer: (usize, usize)) -> Self {
        Self {
            rest: tokens.into_iter(),
            base,
            run: 0,
            angles: 0,
            pipes: 0,
            arrow: None,
            block: false,
            path: Path {
                outer,
                ..Path::default()
            },
        }
    }

    /// A chain goes on after `{}` unless a statement, item or arm starts.
    fn end_block(&mut self, token: &TokenTree) {
        if std::mem::take(&mut self.block) && starts_anew(token) {
            (self.run, self.angles, self.pipes) = (0, 0, 0);
        }
    }

    /// Count `token`; returns its weight.
    fn count(&mut self, token: &TokenTree) -> usize {
        self.end_block(token);
        self.run += 1;
        let weight = self.base + self.run + self.angles + self.pipes;
        let arrow = std::mem::take(&mut self.arrow);
        match token {
            TokenTree::Punct(punct) => match punct.as_char() {
                ';' => (self.run, self.angles, self.pipes) = (0, 0, 0),
                ',' if self.angles == 0 => self.run = 0,
                '<' => self.angles += 1,
                '>' if arrow == Some('=') => self.pipes = 0,
                '>' if arrow.is_none() => self.angles = self.angles.saturating_sub(1),
                '|' => self.pipes += 1,
                c @ ('-' | '=') if punct.spacing() == Spacing::Joint => self.arrow = Some(c),
                _ => {}
            },
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => {
                self.block = true;
            }
            _ => {}
        }
        weight
    }
}

fn starts_anew(token: &TokenTree) -> bool {
    match token {
        TokenTree::Punct(punct) => punct.as_char() == '#',
        TokenTree::Ident(ident) => !["as", "else", "in", "where"].iter().any(|k| ident == k),
        _ => false,
    }
}

/// Bracket depth, token weight and path length, walked without recursion. Brackets in
/// strings and comments are no groups and do not count.
fn too_deep(tokens: TokenStream) -> bool {
    let mut open = vec![Level::new(tokens, 0, (0, 0))];
    while let Some(level) = open.last_mut() {
        let Some(token) = level.rest.next() else {
            open.pop();
            continue;
        };
        let weight = level.count(&token);
        let path = level.path.step(&token);
        let (segments, bytes) = level.path.current;
        if weight > MAX_WEIGHT || segments > MAX_SEGMENTS || bytes > MAX_PATH_BYTES {
            return true;
        }
        if let TokenTree::Group(group) = token {
            if open.len() > MAX_NESTING {
                return true;
            }
            open.push(Level::new(group.stream(), weight, path));
        }
    }
    false
}
