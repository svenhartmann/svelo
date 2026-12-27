//! Rust-local imports resolved against syntax and module declarations, never compiler execution.
//! Workspace crates declared as local `[dependencies]` link to their defining file; registry
//! crates, macro expansion and cfg evaluation are intentionally outside this index.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use proc_macro2::{Spacing, TokenStream, TokenTree};
use svelo_core::{Ref, SveloError};
use syn::{Item, UseTree, spanned::Spanned, visit::Visit};

use crate::scanned_file::ScannedFile;

#[path = "rust_imports_globs.rs"]
mod globs;
#[path = "rust_imports_manifest.rs"]
mod manifest;
#[path = "rust_imports_opaque.rs"]
mod opaque;
pub(crate) use globs::{GlobLimits, MAX_GLOB_ALIASES, MAX_GLOB_STEPS};
pub use manifest::{Manifest, crate_directory, hash_manifests, read_manifest};

/// Longest evidence text; every edge carries its own copy.
const RAW_BYTES: usize = 1024;

/// `lines` joined and cut to [`RAW_BYTES`] without copying the rest.
fn excerpt(lines: &[&str]) -> String {
    let mut raw = String::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            raw.push('\n');
        }
        let room = RAW_BYTES.saturating_sub(raw.len());
        raw.push_str(&line[..line.floor_char_boundary(room)]);
        if raw.len() >= RAW_BYTES {
            break;
        }
    }
    raw
}

type Edge = (String, String, Ref);
/// Edges plus warnings.
type Resolved = (Vec<Edge>, Vec<String>);
#[derive(Clone)]
struct Import {
    // Shared: one line can hold thousands of imports.
    file: Arc<str>,
    module: Arc<[String]>,
    path: Vec<String>,
    line: u32,
    raw: Arc<str>,
}
struct Unit<'a> {
    sources: &'a BTreeMap<String, (String, syn::File)>,
    unparsed: &'a BTreeSet<String>,
    names: BTreeMap<Vec<String>, BTreeSet<String>>,
    modules: BTreeMap<Vec<String>, BTreeSet<String>>,
    aliases: globs::AliasMap,
    /// `use` bindings: module path plus bound name → indices into `imports`.
    bindings: BTreeMap<Vec<String>, Vec<usize>>,
    /// File → the module path its top level is declared at.
    roots: BTreeMap<String, Vec<String>>,
    active: BTreeSet<String>,
    visited: BTreeSet<(String, Vec<String>)>,
    imports: Vec<Import>,
    /// Multi-segment paths in code, which only matter when rooted at a workspace crate.
    crate_paths: Vec<Import>,
    /// Modules with external glob re-exports or module-generating macros.
    opaque_modules: BTreeSet<Vec<String>>,
    pub_globs: Vec<opaque::PubGlob>,
    edges: Vec<Edge>,
}
impl<'a> Unit<'a> {
    fn new(
        sources: &'a BTreeMap<String, (String, syn::File)>,
        unparsed: &'a BTreeSet<String>,
    ) -> Self {
        Self {
            sources,
            unparsed,
            names: BTreeMap::new(),
            modules: BTreeMap::new(),
            aliases: globs::AliasMap::default(),
            bindings: BTreeMap::new(),
            roots: BTreeMap::new(),
            active: BTreeSet::new(),
            visited: BTreeSet::new(),
            imports: Vec::new(),
            crate_paths: Vec::new(),
            opaque_modules: BTreeSet::new(),
            pub_globs: Vec::new(),
            edges: Vec::new(),
        }
    }
    fn file(&mut self, file: &str, module: Vec<String>, directory: PathBuf) {
        if module.len() > 64
            || self.active.contains(file)
            || !self.visited.insert((file.into(), module.clone()))
        {
            return;
        }
        let Some((source, syntax)) = self.sources.get(file) else {
            return;
        };
        let lines: Vec<&'a str> = source.lines().collect();
        self.active.insert(file.into());
        self.roots
            .entry(file.into())
            .or_insert_with(|| module.clone());
        self.modules
            .entry(module.clone())
            .or_default()
            .insert(file.into());
        let mut visitor = Scanner {
            unit: self,
            file: file.into(),
            last_line: (0, Arc::from("")),
            trimmed: lines.iter().map(|line| line.trim()).collect(),
            lines,
            module: module.into(),
            directory,
        };
        visitor.visit_file(syntax);
        self.active.remove(file);
    }
    fn is_local_segment(&self, module: &[String], first: &str) -> bool {
        let mut scoped = module.to_vec();
        scoped.push(first.to_owned());
        if self.modules.contains_key(&scoped) || self.names.contains_key(&scoped) {
            return true;
        }
        if !self.aliases.contains(module, first) {
            return false;
        }
        // Aliases without an explicit `use` binding came from `propagate_globs` (local).
        self.bindings.get(&scoped).is_none_or(|imports| {
            imports
                .iter()
                .any(|&imp| self.is_local_import_root(module, &self.imports[imp].path))
        })
    }
    fn is_local_import_root(&self, module: &[String], path: &[String]) -> bool {
        let Some(head) = path.first() else {
            return false;
        };
        if matches!(head.as_str(), "crate" | "self" | "super") {
            return true;
        }
        let mut scoped = module.to_vec();
        scoped.push(head.clone());
        self.modules.contains_key(&scoped) || self.names.contains_key(&scoped)
    }
}
struct Scanner<'a, 'b> {
    unit: &'a mut Unit<'b>,
    file: Arc<str>,
    /// The line of the last qualified path and its shared evidence.
    last_line: (usize, Arc<str>),
    lines: Vec<&'b str>,
    /// `lines` without surrounding blanks, so no path trims its line again.
    trimmed: Vec<&'b str>,
    module: Arc<[String]>,
    directory: PathBuf,
}
impl Scanner<'_, '_> {
    fn definition(&mut self, name: String) {
        let mut path = self.module.to_vec();
        path.push(name);
        self.unit
            .names
            .entry(path)
            .or_default()
            .insert(self.file.to_string());
    }
    fn alias(&mut self, name: String) {
        self.unit
            .aliases
            .insert(&self.module, Arc::from(name), &self.file);
    }
    fn use_tree(&mut self, tree: &UseTree, prefix: Vec<String>, line: u32, raw: &Arc<str>) {
        match tree {
            UseTree::Path(path) => {
                let mut next = prefix;
                next.push(path.ident.to_string());
                self.use_tree(&path.tree, next, line, raw);
            }
            UseTree::Group(group) => {
                for item in &group.items {
                    self.use_tree(item, prefix.clone(), line, raw);
                }
            }
            _ => {
                let mut path = prefix;
                let bound = match tree {
                    UseTree::Name(name) => {
                        if name.ident != "self" {
                            path.push(name.ident.to_string());
                        }
                        path.last().cloned()
                    }
                    UseTree::Rename(rename) => {
                        if rename.ident != "self" {
                            path.push(rename.ident.to_string());
                        }
                        Some(rename.rename.to_string())
                    }
                    UseTree::Glob(_) => {
                        path.push("*".into());
                        None
                    }
                    _ => unreachable!(),
                };
                let import = Import {
                    file: self.file.clone(),
                    module: self.module.clone(),
                    path,
                    line,
                    raw: raw.clone(),
                };
                if let Some(name) = bound {
                    self.alias(name.clone());
                    let mut key = self.module.to_vec();
                    key.push(name);
                    let index = self.unit.imports.len();
                    self.unit.bindings.entry(key).or_default().push(index);
                }
                self.unit.imports.push(import);
            }
        }
    }
    fn record_path(&mut self, path: Vec<String>, line: usize) {
        if self.last_line.0 != line {
            let text = self.trimmed.get(line.saturating_sub(1));
            self.last_line = (line, excerpt(&[text.copied().unwrap_or_default()]).into());
        }
        self.unit.crate_paths.push(Import {
            file: self.file.clone(),
            module: self.module.clone(),
            path,
            line: line as u32,
            raw: self.last_line.1.clone(),
        });
    }
    fn scan_macro_tokens(&mut self, tokens: TokenStream) {
        let mut stack = vec![tokens];
        while let Some(stream) = stack.pop() {
            self.scan_token_stream(stream, &mut stack);
        }
    }
    fn scan_token_stream(&mut self, stream: TokenStream, groups: &mut Vec<TokenStream>) {
        let tokens: Vec<TokenTree> = stream.into_iter().collect();
        let mut i = 0;
        while i < tokens.len() {
            if Self::is_macro_rules_def(&tokens, i) {
                i += 4;
                continue;
            }
            match &tokens[i] {
                TokenTree::Group(group) => {
                    groups.push(group.stream());
                    i += 1;
                }
                TokenTree::Ident(ident) => {
                    let dollar = i > 0
                        && matches!(&tokens[i - 1], TokenTree::Punct(p) if p.as_char() == '$');
                    i = self.scan_path_at(&tokens, i, ident, dollar);
                }
                _ => i += 1,
            }
        }
    }
    fn scan_path_at(
        &mut self,
        tokens: &[TokenTree],
        start: usize,
        first: &proc_macro2::Ident,
        dollar_prefixed: bool,
    ) -> usize {
        let mut path = vec![first.to_string()];
        let mut next = start + 1;
        while Self::is_double_colon(tokens, next) {
            let Some(TokenTree::Ident(seg)) = tokens.get(next + 2) else {
                break;
            };
            path.push(seg.to_string());
            next += 3;
        }
        if !dollar_prefixed && path.len() > 1 {
            self.record_path(path, first.span().start().line);
        }
        next
    }
    fn is_double_colon(tokens: &[TokenTree], pos: usize) -> bool {
        matches!(
            (tokens.get(pos), tokens.get(pos + 1)),
            (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b)))
                if a.as_char() == ':'
                    && a.spacing() == Spacing::Joint
                    && b.as_char() == ':'
                    && b.spacing() == Spacing::Alone
        )
    }
    fn is_macro_rules_def(tokens: &[TokenTree], pos: usize) -> bool {
        matches!(
            (
                tokens.get(pos),
                tokens.get(pos + 1),
                tokens.get(pos + 2),
                tokens.get(pos + 3),
            ),
            (
                Some(TokenTree::Ident(kw)),
                Some(TokenTree::Punct(bang)),
                Some(TokenTree::Ident(_)),
                Some(TokenTree::Group(_)),
            ) if kw == "macro_rules" && bang.as_char() == '!'
        )
    }
    fn out_of_line_mod(&mut self, item: &syn::ItemMod, name: &str, module: Vec<String>) {
        let explicit = item.attrs.iter().find_map(|attr| {
            if !attr.path().is_ident("path") {
                return None;
            }
            if let syn::Meta::NameValue(value) = &attr.meta
                && let syn::Expr::Lit(value) = &value.value
                && let syn::Lit::Str(path) = &value.lit
            {
                return Some(path.value());
            }
            None
        });
        let candidates = if let Some(path) = explicit {
            // #[path] in an out-of-line module is relative to its source directory.
            vec![
                Path::new(&*self.file)
                    .parent()
                    .unwrap_or(Path::new(""))
                    .join(path),
            ]
        } else {
            vec![
                self.directory.join(format!("{name}.rs")),
                self.directory.join(name).join("mod.rs"),
            ]
        };
        let normalized: Vec<_> = candidates
            .iter()
            .filter_map(|path| normalize(path))
            .collect();
        let targets: Vec<_> = normalized
            .iter()
            .filter(|path| self.unit.sources.contains_key(path.as_str()))
            .collect();
        if targets.len() == 1 {
            let target = targets[0];
            let line = item.span().start().line as u32;
            self.unit.edges.push((
                self.file.to_string(),
                target.clone(),
                Ref {
                    file: self.file.to_string(),
                    line,
                    raw: format!("mod {name};"),
                },
            ));
            self.unit.file(target, module, module_directory(target));
        } else if targets.is_empty()
            && !normalized
                .iter()
                .any(|path| self.unit.unparsed.contains(path.as_str()))
        {
            self.unit
                .modules
                .entry(module.clone())
                .or_default()
                .insert(self.file.to_string());
            self.unit.opaque_modules.insert(module);
        }
    }
}
impl<'ast> Visit<'ast> for Scanner<'_, '_> {
    fn visit_item(&mut self, item: &'ast Item) {
        let ident = match item {
            Item::Const(x) => Some(&x.ident),
            Item::Enum(x) => Some(&x.ident),
            Item::Fn(x) => Some(&x.sig.ident),
            Item::Static(x) => Some(&x.ident),
            Item::Struct(x) => Some(&x.ident),
            Item::Trait(x) => Some(&x.ident),
            Item::TraitAlias(x) => Some(&x.ident),
            Item::Type(x) => Some(&x.ident),
            Item::Union(x) => Some(&x.ident),
            _ => None,
        };
        if let Some(name) = ident {
            self.definition(name.to_string());
        }
        syn::visit::visit_item(self, item);
    }
    fn visit_path(&mut self, path: &'ast syn::Path) {
        if path.segments.len() > 1 {
            let segments = path.segments.iter().map(|s| s.ident.to_string()).collect();
            self.record_path(segments, path.span().start().line);
        }
        syn::visit::visit_path(self, path);
    }
    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if opaque::is_opaque_macro(item) {
            self.unit.opaque_modules.insert(self.module.to_vec());
        }
        syn::visit::visit_item_macro(self, item);
    }
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if mac.path.is_ident("macro_rules") {
            return;
        }
        self.scan_macro_tokens(mac.tokens.clone());
        syn::visit::visit_macro(self, mac);
    }
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let start = item.span().start().line;
        let end = item.span().end().line;
        let from = start.saturating_sub(1).min(self.lines.len());
        let to = from
            .saturating_add(end.saturating_sub(start) + 1)
            .min(self.lines.len());
        let raw = excerpt(&self.lines[from..to]).into();
        if opaque::is_reexport_vis(&item.vis) {
            opaque::collect_pub_globs(
                &item.tree,
                item.leading_colon.is_some(),
                &self.module,
                &mut self.unit.pub_globs,
            );
        }
        self.use_tree(&item.tree, Vec::new(), start as u32, &raw);
    }
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let name = item.ident.to_string();
        let mut module = self.module.to_vec();
        module.push(name.clone());
        if let Some((_, items)) = &item.content {
            self.unit
                .modules
                .entry(module.clone())
                .or_default()
                .insert(self.file.to_string());
            let previous = std::mem::replace(&mut self.module, module.into());
            let directory = self.directory.clone();
            self.directory.push(&name);
            for item in items {
                self.visit_item(item);
            }
            self.module = previous;
            self.directory = directory;
        } else {
            self.out_of_line_mod(item, &name, module);
        }
    }
}
fn normalize(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for part in path.components() {
        match part {
            Component::Normal(s) => parts.push(s.to_str()?.to_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            _ => return None,
        }
    }
    Some(parts.join("/"))
}
fn module_directory(file: &str) -> PathBuf {
    let path = Path::new(file);
    let parent = path.parent().unwrap_or(Path::new(""));
    if matches!(
        path.file_name().and_then(|s| s.to_str()),
        Some("lib.rs" | "main.rs" | "mod.rs")
    ) {
        parent.into()
    } else {
        parent.join(path.file_stem().unwrap_or_default())
    }
}
/// The crate-absolute path of `import` plus the length of its scope prefix
/// (the module a `self`/`super`/bare path starts in), which is not written.
fn absolute_path(unit: &Unit<'_>, import: &Import) -> Option<(Vec<String>, usize)> {
    let mut path = import.path.clone();
    let mut base = Vec::new();
    match path.first().map(String::as_str) {
        Some("crate") => {
            path.remove(0);
        }
        Some("self") => {
            path.remove(0);
            base = import.module.to_vec();
        }
        Some("super") => {
            base = import.module.to_vec();
            while path.first().is_some_and(|p| p == "super") {
                path.remove(0);
                base.pop()?;
            }
        }
        // Since edition 2018 a bare path starts in the current module when its
        // first segment is declared or imported there; otherwise it names an
        // external crate (`std`, `serde`, …), which this index never links.
        Some(first) => {
            let mut scoped = import.module.to_vec();
            scoped.push(first.to_owned());
            if !(unit.names.contains_key(&scoped)
                || unit.modules.contains_key(&scoped)
                || unit.aliases.contains(&import.module, first))
            {
                return None;
            }
            base = import.module.to_vec();
        }
        None => {}
    }
    let scope = base.len();
    base.extend(path);
    let glob = base.last().is_some_and(|p| p == "*");
    if glob {
        base.pop();
    }
    Some((base, scope))
}
fn resolve(unit: &Unit<'_>, import: &Import) -> Option<String> {
    if import.path.len() > crate::rust_parse::MAX_SEGMENTS {
        return None;
    }
    let (base, scope) = absolute_path(unit, import)?;
    if base.len() > crate::rust_parse::MAX_SEGMENTS {
        return None;
    }
    let matches = unit.names.get(&base).or_else(|| unit.modules.get(&base));
    if let Some(files) = matches {
        return (files.len() == 1).then(|| files.first().unwrap().clone());
    }
    if let Some(file) = unit.aliases.other_file(&base, &import.file, &import.module) {
        return Some(file);
    }
    // Associated items and enum variants belong to their declared type's file;
    // the walk keeps the first written segment, never the bare scope module.
    let mut len = base.len();
    while len > (scope + 1).max(1) {
        len -= 1;
        let prefix = &base[..len];
        if let Some(file) = unit
            .aliases
            .other_file(prefix, &import.file, &import.module)
        {
            return Some(file);
        }
        if let Some(files) = unit.names.get(prefix) {
            return (files.len() == 1).then(|| files.first().unwrap().clone());
        }
    }
    opaque::resolve_opaque(&unit.modules, &unit.opaque_modules, &base, scope)
}

/// Where a type path written in Rust source points, from syntax alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemTarget {
    /// Declared in this crate: the declaring file and the item's path inside it.
    Project { file: String, name: String },
    /// Rooted at `std`, `core` or `alloc`, as written after following `use`.
    External(String),
    /// A prelude name, an external glob, another crate (possibly a workspace
    /// member), a macro-generated item or an ambiguous binding.
    Unresolved,
}

/// Crate-local item resolution over the module tree of the import edges.
pub struct CrateItems<'a> {
    units: Vec<(String, Unit<'a>)>,
    /// File → the first unit that reaches it.
    owner: BTreeMap<String, usize>,
}
impl<'a> CrateItems<'a> {
    pub fn new(sources: &'a BTreeMap<String, (String, syn::File)>) -> Self {
        static EMPTY_UNPARSED: BTreeSet<String> = BTreeSet::new();
        let (units, _) =
            units(sources, &EMPTY_UNPARSED, None, MAX_GLOB_ALIASES.into()).unwrap_or_default();
        let mut owner = BTreeMap::new();
        for (index, (_, unit)) in units.iter().enumerate() {
            for file in unit.roots.keys() {
                owner.entry(file.clone()).or_insert(index);
            }
        }
        Self { units, owner }
    }
    /// `path` as written in `file`, inside its inline modules `inline`.
    pub fn resolve(&self, file: &str, inline: &[String], path: &[String]) -> ItemTarget {
        let Some(unit) = self.owner.get(file).map(|&index| &self.units[index].1) else {
            return ItemTarget::Unresolved;
        };
        let mut module = unit.roots[file].clone();
        module.extend_from_slice(inline);
        match item(unit, module, path, 0) {
            Some((file, path)) => {
                let root = &unit.roots[&file];
                if path.len() > root.len() && path.starts_with(root) {
                    ItemTarget::Project {
                        name: path[root.len()..].join("::"),
                        file,
                    }
                } else {
                    ItemTarget::Unresolved
                }
            }
            None if is_std(path) || std_binding(unit, path, &unit.roots[file], inline) => {
                ItemTarget::External(external_path(unit, file, inline, path))
            }
            None => ItemTarget::Unresolved,
        }
    }
}
fn is_std(path: &[String]) -> bool {
    path.len() > 1 && matches!(path[0].as_str(), "std" | "core" | "alloc")
}
/// The single `use` binding of `name` in `module`; several (cfg variants) are ambiguous.
fn binding<'u>(unit: &'u Unit<'_>, module: &[String], name: &str) -> Option<&'u Import> {
    let mut key = module.to_vec();
    key.push(name.to_owned());
    match unit.bindings.get(&key)?.as_slice() {
        [import] => unit.imports.get(*import),
        _ => None,
    }
}
/// Whether the first segment is bound by `use` to a `std`/`core`/`alloc` path.
fn std_binding(unit: &Unit<'_>, path: &[String], root: &[String], inline: &[String]) -> bool {
    let module = [root, inline].concat();
    path.first()
        .and_then(|first| binding(unit, &module, first))
        .is_some_and(|import| is_std(&import.path))
}
fn external_path(unit: &Unit<'_>, file: &str, inline: &[String], path: &[String]) -> String {
    let module = [unit.roots[file].as_slice(), inline].concat();
    match path.first().and_then(|first| binding(unit, &module, first)) {
        Some(import) if !is_std(path) => [&import.path[..], &path[1..]].concat().join("::"),
        _ => path.join("::"),
    }
}
/// A local item's declaring file and crate-absolute path.
type Found = Option<(String, Vec<String>)>;

/// Where `path` starts: an absolute module path and the segments after it.
/// `Err` carries the answer once a `use` binding or a glob decides.
fn start<'p>(
    unit: &Unit<'_>,
    module: Vec<String>,
    path: &'p [String],
    depth: u8,
) -> Result<(Vec<String>, &'p [String]), Found> {
    let first = path.first().ok_or(None)?;
    match first.as_str() {
        "crate" => Ok((Vec::new(), &path[1..])),
        "self" => Ok((module, &path[1..])),
        "super" => {
            let supers = path.iter().take_while(|p| *p == "super").count();
            let mut base = module;
            for _ in 0..supers {
                base.pop().ok_or(None)?;
            }
            Ok((base, &path[supers..]))
        }
        _ => {
            if let Some(import) = binding(unit, &module, first) {
                let target = [&import.path[..], &path[1..]].concat();
                return Err(item(unit, import.module.to_vec(), &target, depth + 1));
            }
            let scoped = [&module[..], std::slice::from_ref(first)].concat();
            if unit.names.contains_key(&scoped) || unit.modules.contains_key(&scoped) {
                Ok((module, path))
            } else {
                Err(glob(unit, &module, path, depth))
            }
        }
    }
}
/// The declaring file and crate-absolute path of a local item, following `use`
/// bindings, re-exports and globs from local modules.
fn item(unit: &Unit<'_>, module: Vec<String>, path: &[String], depth: u8) -> Found {
    if depth > 8 {
        return None;
    }
    let (mut absolute, rest) = match start(unit, module, path, depth) {
        Ok(start) => start,
        Err(found) => return found,
    };
    for (index, segment) in rest.iter().enumerate() {
        absolute.push(segment.clone());
        let last = index + 1 == rest.len();
        if (last && unit.names.contains_key(&absolute))
            || (!last && unit.modules.contains_key(&absolute))
        {
            continue;
        }
        // A `pub use` re-export inside a module.
        let (name, parent) = absolute.split_last()?;
        let import = binding(unit, parent, name)?;
        let target = [&import.path[..], &rest[index + 1..]].concat();
        return item(unit, import.module.to_vec(), &target, depth + 1);
    }
    match unit
        .names
        .get(&absolute)?
        .iter()
        .collect::<Vec<_>>()
        .as_slice()
    {
        [file] => Some(((*file).clone(), absolute)),
        _ => None,
    }
}
/// A name brought in by `use local::module::*`; only a single local match counts.
fn glob(unit: &Unit<'_>, module: &[String], path: &[String], depth: u8) -> Found {
    let found: BTreeSet<_> = unit
        .imports
        .iter()
        .filter(|import| *import.module == *module && import.path.last().is_some_and(|p| p == "*"))
        .filter_map(|import| {
            let base = &import.path[..import.path.len() - 1];
            item(
                unit,
                import.module.to_vec(),
                &[base, path].concat(),
                depth + 1,
            )
        })
        .collect();
    let [only] = found.into_iter().collect::<Vec<_>>().try_into().ok()?;
    Some(only)
}

/// Edges from imports and paths rooted at a declared workspace crate. A package
/// name found in two directories is ambiguous and links nowhere.
fn workspace_edges(root: &Path, units: &[(String, Unit<'_>)]) -> Vec<Edge> {
    let mut manifests = BTreeMap::new();
    let mut packages: BTreeMap<String, Vec<&Path>> = BTreeMap::new();
    for directory in units
        .iter()
        .filter_map(|(file, _)| crate_directory(file))
        .collect::<BTreeSet<_>>()
    {
        if let Some(manifest) = read_manifest(root, directory) {
            packages
                .entry(manifest.package.clone())
                .or_default()
                .push(directory);
            manifests.insert(directory, manifest);
        }
    }
    let libraries: BTreeMap<_, _> = units.iter().map(|(file, unit)| (file, unit)).collect();
    let mut seen = BTreeSet::new();
    let mut edges = Vec::new();
    for (file, unit) in units {
        let Some(manifest) = crate_directory(file).and_then(|d| manifests.get(d)) else {
            continue;
        };
        for import in unit.imports.iter().chain(&unit.crate_paths) {
            let Some(first) = import.path.first() else {
                continue;
            };
            let Some(package) = manifest.dependencies.get(first) else {
                continue;
            };
            let [directory] = packages.get(package).map_or(&[][..], Vec::as_slice) else {
                continue;
            };
            let library = directory.join("src/lib.rs").to_string_lossy().into_owned();
            // A local module of that name shadows the crate.
            if unit.modules.contains_key(std::slice::from_ref(first)) {
                continue;
            }
            let Some(target_unit) = libraries.get(&library) else {
                continue;
            };
            let mut inner = import.clone();
            inner.path[0] = "crate".into();
            inner.module = Arc::from([]);
            let target = resolve(target_unit, &inner).unwrap_or(library);
            let file = import.file.to_string();
            if target != file && seen.insert((file.clone(), target.clone(), import.line)) {
                edges.push((
                    file.clone(),
                    target,
                    Ref {
                        file,
                        line: import.line,
                        raw: import.raw.to_string(),
                    },
                ));
            }
        }
    }
    edges
}

type UnitsResult<'a> = (Vec<(String, Unit<'a>)>, Vec<globs::GlobLimitHit>);

/// One unit per crate root: `lib.rs`/`main.rs` first, then every unattached
/// source file as its own root rather than guessing another crate's scope.
fn units<'a>(
    sources: &'a BTreeMap<String, (String, syn::File)>,
    unparsed: &'a BTreeSet<String>,
    deadline: Option<Instant>,
    glob_limits: globs::GlobLimits,
) -> Option<UnitsResult<'a>> {
    let is_root = |p: &String| {
        matches!(
            Path::new(p).file_name().and_then(|p| p.to_str()),
            Some("lib.rs" | "main.rs")
        )
    };
    let roots: Vec<_> = sources
        .keys()
        .filter(|p| is_root(p))
        .chain(sources.keys().filter(|p| !is_root(p)))
        .cloned()
        .collect();
    let mut visited = BTreeSet::new();
    let mut units = Vec::new();
    let mut glob_limited = Vec::new();
    for file in roots {
        if visited.contains(&file) {
            continue;
        }
        let mut unit = Unit::new(sources, unparsed);
        unit.file(&file, Vec::new(), module_directory(&file));
        let globs = unit
            .imports
            .iter()
            .map(|imp| (&imp.module, imp.path.as_slice(), &imp.file));
        let ctx = globs::GlobContext {
            names: &unit.names,
            modules: &unit.modules,
            aliases: &mut unit.aliases,
        };
        match globs::propagate_globs(ctx, globs, deadline, glob_limits) {
            globs::GlobOutcome::Done => {}
            globs::GlobOutcome::LimitReached(hit) => glob_limited.push(hit),
            globs::GlobOutcome::BudgetExceeded => return None,
        }
        let pub_globs = std::mem::take(&mut unit.pub_globs);
        let mut opaque_modules = std::mem::take(&mut unit.opaque_modules);
        opaque::propagate_opaque(
            &pub_globs,
            &mut opaque_modules,
            deadline,
            |module, first| unit.is_local_segment(module, first),
        )?;
        unit.opaque_modules = opaque_modules;
        visited.extend(unit.visited.iter().map(|(file, _)| file.clone()));
        units.push((file, unit));
    }
    Some((units, glob_limited))
}

/// Edges of one unit from its `use` imports and qualified paths in code.
fn import_edges(
    unit: &Unit<'_>,
    names: &BTreeMap<String, String>,
    warnings: &mut Vec<String>,
) -> Vec<Edge> {
    let edge = |from: &str, to: String, line: u32, raw: &str| {
        let evidence = Ref {
            file: from.to_owned(),
            line,
            raw: raw.to_owned(),
        };
        (from.to_owned(), to, evidence)
    };
    let mut edges = Vec::new();
    for import in &unit.imports {
        if let Some(target) = resolve(unit, import) {
            if *target != *import.file {
                edges.push(edge(&import.file, target, import.line, &import.raw));
            }
        } else if matches!(
            import.path.first().map(String::as_str),
            Some("crate" | "super" | "self")
        ) {
            warnings.push(format!(
                "unresolved Rust-local import `{}` in {} (line {}): {}",
                import.path.join("::"),
                names[&*import.file],
                import.line,
                import.raw
            ));
        }
    }
    // Qualified paths in code (`crate::b::Repo::new()`) link without a `use`;
    // unresolved ones are mostly external (`Vec::new`) and stay silent.
    let mut seen = BTreeSet::new();
    for path in &unit.crate_paths {
        if let Some(target) = resolve(unit, path)
            && *target != *path.file
            && seen.insert((path.file.clone(), target.clone(), path.line))
        {
            edges.push(edge(&path.file, target, path.line, &path.raw));
        }
    }
    edges
}

pub fn edges(root: &Path, files: &[ScannedFile]) -> Result<Resolved, SveloError> {
    Ok(edges_until(root, files, None)?.unwrap_or_default())
}

/// [`edges`], giving up with `None` once `deadline` passes before a file is
/// parsed or before the imports are resolved.
#[tracing::instrument(skip_all)]
pub fn edges_until(
    root: &Path,
    files: &[ScannedFile],
    deadline: Option<Instant>,
) -> Result<Option<Resolved>, SveloError> {
    crate::rust_parse::on_large_stack(|| resolve_files(root, files, deadline))?
}

/// The work of [`edges_until`]; the trees live and die on its stack.
pub(crate) fn resolve_files(
    root: &Path,
    files: &[ScannedFile],
    deadline: Option<Instant>,
) -> Result<Option<Resolved>, SveloError> {
    resolve_files_with_glob_limit(
        root,
        files,
        deadline,
        GlobLimits {
            aliases: MAX_GLOB_ALIASES,
            steps: MAX_GLOB_STEPS,
        },
    )
}

struct ParsedSources {
    sources: BTreeMap<String, (String, syn::File)>,
    unparsed: BTreeSet<String>,
    warnings: Vec<String>,
}

fn parse_sources(
    root: &Path,
    files: &[ScannedFile],
    deadline: Option<Instant>,
) -> Result<Option<ParsedSources>, SveloError> {
    let rs_files: Vec<&ScannedFile> = files.iter().filter(|f| f.lang == "rs").collect();
    let read_chunks = svelo_flow_common::parallel::map_chunks(&rs_files, 16, |chunk| {
        let mut out = Vec::with_capacity(chunk.len());
        for file in chunk {
            let source =
                String::from_utf8_lossy(&std::fs::read(root.join(&file.rel_path))?).into_owned();
            out.push((*file, source));
        }
        Ok::<_, SveloError>(out)
    });
    let mut sources = BTreeMap::new();
    let mut unparsed = BTreeSet::new();
    let mut warnings = Vec::new();
    for chunk in read_chunks {
        for (file, source) in chunk? {
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Ok(None);
            }
            match crate::rust_parse::parse_file(&source) {
                Ok(syntax) => {
                    sources.insert(file.rel_path.clone(), (source, syntax));
                }
                Err(error) => {
                    unparsed.insert(file.rel_path.clone());
                    warnings.push(format!(
                        "Rust import analysis could not parse {}: {error}",
                        file.stripped
                    ));
                }
            }
        }
    }
    Ok(Some(ParsedSources {
        sources,
        unparsed,
        warnings,
    }))
}

pub(crate) fn resolve_files_with_glob_limit(
    root: &Path,
    files: &[ScannedFile],
    deadline: Option<Instant>,
    glob_limits: impl Into<GlobLimits>,
) -> Result<Option<Resolved>, SveloError> {
    let glob_limits = glob_limits.into();
    let Some(ParsedSources {
        sources,
        unparsed,
        mut warnings,
    }) = parse_sources(root, files, deadline)?
    else {
        return Ok(None);
    };
    let names: BTreeMap<_, _> = files
        .iter()
        .map(|f| (f.rel_path.clone(), f.stripped.clone()))
        .collect();
    let Some((mut units, glob_limited)) = units(&sources, &unparsed, deadline, glob_limits) else {
        return Ok(None);
    };
    for hit in glob_limited {
        warnings.push(globs::limit_warning(&names, &hit));
    }
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        return Ok(None);
    }
    let mut edges = Vec::new();
    for (_, unit) in &mut units {
        edges.append(&mut unit.edges);
        edges.extend(import_edges(unit, &names, &mut warnings));
    }
    edges.extend(workspace_edges(root, &units));
    let edges = edges
        .into_iter()
        .filter(|(from, to, _)| from != to)
        .map(|(from, to, mut evidence)| {
            evidence.file = names[&from].clone();
            (names[&from].clone(), names[&to].clone(), evidence)
        })
        .collect();
    Ok(Some((edges, warnings)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unparsed_out_of_line_mod_does_not_synthesize_owner_edge() {
        let dir = tempfile::tempdir().expect("tempdir");
        let entries = [
            (
                "src/lib.rs",
                "pub mod broken;\n#[path = \"bad_path.rs\"]\npub mod explicit;\npub mod excluded;\npub mod caller;\n",
            ),
            ("src/broken.rs", "fn broken( { not valid rust"),
            ("src/bad_path.rs", "fn bad_path( { not valid rust"),
            (
                "src/caller.rs",
                "use crate::broken::X;\nuse crate::explicit::Y;\nuse crate::excluded::Z;\n",
            ),
        ];
        std::fs::create_dir_all(dir.path().join("src")).expect("mkdir");
        let files: Vec<ScannedFile> = entries
            .iter()
            .map(|(rel, content)| {
                std::fs::write(dir.path().join(rel), content).expect("write");
                ScannedFile {
                    rel_path: (*rel).into(),
                    stripped: (*rel).into(),
                    prefix: String::new(),
                    node_name: (*rel).into(),
                    lang: "rs",
                    extraction: Default::default(),
                }
            })
            .collect();
        let (edges, warnings) = edges(dir.path(), &files).expect("edges");
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("could not parse src/broken.rs")),
            "{warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("could not parse src/bad_path.rs")),
            "{warnings:?}"
        );
        assert!(
            !warnings.iter().any(|w| w.contains("crate::excluded::Z")),
            "{warnings:?}"
        );
        let caller_to_lib: Vec<_> = edges
            .iter()
            .filter(|(from, to, _)| from == "src/caller.rs" && to == "src/lib.rs")
            .collect();
        assert_eq!(caller_to_lib.len(), 1, "{caller_to_lib:?}");
        assert!(caller_to_lib[0].2.raw.contains("crate::excluded::Z"));
    }
}
