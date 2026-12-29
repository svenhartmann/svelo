//! Rust visibility scanner with lexical shielding. Rust imports are
//! resolved by the engine from syntax trees and Cargo manifests, so the
//! registered extractor reports no imports or declarations of its own;
//! strings, nested comments and raw-string bodies never create symbols.

use std::collections::HashSet;

use crate::extract::{Extraction, Extractor};
use crate::walk::Lang;

/// Rust scanner (T08), registered so the walk keeps Rust files.
///
/// [`Extractor::extract`] returns an empty [`Extraction`]: the engine reads
/// `use` and `mod` items itself from syntax trees, which a line scan cannot
/// match (multi-line groups, cfg, workspace crates). The Rust hierarchy is
/// path-derived, so there are no [`Extraction::declarations`] either.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RustExtractor;

impl Extractor for RustExtractor {
    fn lang(&self) -> Lang {
        Lang::Rust
    }

    fn extract(&self, _rel_path: &str, _content: &str) -> Extraction {
        Extraction::default()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RustVis {
    Private,
    CrateInternal,
    Exported,
}

/// Exported / crate-internal / file-private symbol split of one file (WP-02).
///
/// Rule: `pub` → exported, `pub(...)` and bare `mod` → crate-internal, private
/// declarations → internal. `#[cfg(test)]` items, trait impl (`impl ... for ...`),
/// `trait` bodies and private inherent `impl` items on non-exported types do not
/// contribute to `internal`; private `use` statements are ignored.
pub fn scan_visibility(content: &str) -> svelo_core::Visibility {
    let raw = crate::lex::tokens(content, crate::lex::Flavor::Rust);
    let tokens: Vec<&str> = raw
        .iter()
        .filter(|t| !t.literal && t.text != "\n")
        .map(|t| t.text)
        .collect();
    let mut scanner = VisibilityScanner::new(&tokens);
    scanner.scan();
    scanner.visibility
}

#[derive(Default)]
struct HeaderDepth {
    paren: usize,
    bracket: usize,
    angle: usize,
}

impl HeaderDepth {
    fn is_flat(&self) -> bool {
        self.paren == 0 && self.bracket == 0 && self.angle == 0
    }

    fn step(&mut self, tok: &str, prev: Option<&str>) {
        match tok {
            "(" => self.paren += 1,
            ")" => self.paren = self.paren.saturating_sub(1),
            "[" => self.bracket += 1,
            "]" => self.bracket = self.bracket.saturating_sub(1),
            "<" if self.paren == 0 && self.bracket == 0 => self.angle += 1,
            ">" if self.paren == 0 && self.bracket == 0 && !matches!(prev, Some("-" | "=")) => {
                self.angle = self.angle.saturating_sub(1);
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UseAlias<'a> {
    None,
    Underscore,
    Named(&'a str),
}

struct UseTreeState<'a> {
    parents: Vec<Option<&'a str>>,
    emitted_self_parents: HashSet<(usize, usize)>,
    last_seg: Option<&'a str>,
    alias: UseAlias<'a>,
    after_as: bool,
    is_glob: bool,
}

impl<'a> UseTreeState<'a> {
    fn new() -> Self {
        Self {
            parents: Vec::new(),
            emitted_self_parents: HashSet::new(),
            last_seg: None,
            alias: UseAlias::None,
            after_as: false,
            is_glob: false,
        }
    }

    fn reset_leaf(&mut self) {
        self.last_seg = None;
        self.alias = UseAlias::None;
        self.after_as = false;
        self.is_glob = false;
    }

    fn resolve_self_parent(&mut self) -> Option<&'a str> {
        let parent = self.parents.last().copied().flatten()?;
        self.emitted_self_parents
            .insert((parent.as_ptr() as usize, parent.len()))
            .then_some(parent)
    }

    fn flush(&mut self, scanner: &mut VisibilityScanner<'a>, vis: RustVis) {
        if !self.is_glob {
            let candidate = match self.alias {
                UseAlias::Underscore => None,
                UseAlias::Named(name) => Some(name),
                UseAlias::None if self.last_seg == Some("self") => self.resolve_self_parent(),
                UseAlias::None => self.last_seg,
            };
            if let Some(name) =
                candidate.filter(|name| !matches!(*name, "crate" | "super" | "self" | "_"))
            {
                scanner.record(name, vis);
            }
        }
        self.reset_leaf();
    }

    fn push_group(&mut self) {
        let parent = self
            .last_seg
            .or_else(|| self.parents.last().copied().flatten());
        self.parents.push(parent);
        self.reset_leaf();
    }

    fn accept_ident(&mut self, word: &'a str) {
        if self.after_as {
            self.alias = if word == "_" {
                UseAlias::Underscore
            } else {
                UseAlias::Named(word)
            };
            self.after_as = false;
        } else {
            self.last_seg = Some(word);
        }
    }

    fn scan(mut self, scanner: &mut VisibilityScanner<'a>, vis: RustVis) {
        while let Some(tok) = scanner.peek(0) {
            match tok {
                ";" => {
                    self.flush(scanner, vis);
                    scanner.pos += 1;
                    return;
                }
                "," => {
                    self.flush(scanner, vis);
                    scanner.pos += 1;
                }
                "}" => {
                    self.flush(scanner, vis);
                    self.parents.pop();
                    scanner.pos += 1;
                }
                "{" => {
                    self.push_group();
                    scanner.pos += 1;
                }
                "*" => {
                    self.is_glob = true;
                    scanner.pos += 1;
                }
                "as" => {
                    self.after_as = true;
                    scanner.pos += 1;
                }
                ":" => scanner.pos += 1,
                _ => {
                    if let Some(word) = scanner.read_ident() {
                        self.accept_ident(word);
                    } else {
                        scanner.pos += 1;
                    }
                }
            }
        }
        self.flush(scanner, vis);
    }
}

#[derive(Default)]
struct ImplHeader<'a> {
    in_where: bool,
    is_trait_impl: bool,
    target_type: Option<&'a str>,
}

impl<'a> ImplHeader<'a> {
    fn observe(
        &mut self,
        tok: &'a str,
        prev: Option<&str>,
        next1: Option<&str>,
        next2: Option<&str>,
    ) {
        if tok == "where" {
            self.in_where = true;
            return;
        }
        if self.in_where || self.is_trait_impl {
            return;
        }
        if tok == "for" {
            if !(next1 == Some("<") && next2 == Some("'")) {
                self.is_trait_impl = true;
            }
        } else if prev != Some("'") && is_ident_word(tok) {
            self.target_type = Some(tok);
        }
    }
}

#[derive(Clone, Copy)]
enum Scope {
    Block,
    Impl(usize),
}

struct VisibilityScanner<'a> {
    tokens: &'a [&'a str],
    pos: usize,
    visibility: svelo_core::Visibility,
    scopes: Vec<Scope>,
    deferred_impl_groups: Vec<(&'a str, Vec<&'a str>)>,
}

impl<'a> VisibilityScanner<'a> {
    fn new(tokens: &'a [&'a str]) -> Self {
        Self {
            tokens,
            pos: 0,
            visibility: svelo_core::Visibility::default(),
            scopes: Vec::new(),
            deferred_impl_groups: Vec::new(),
        }
    }

    fn peek(&self, offset: usize) -> Option<&'a str> {
        self.tokens.get(self.pos + offset).copied()
    }

    fn scan(&mut self) {
        while self.pos < self.tokens.len() {
            let start = self.pos;
            let skip_cfg_test = self.skip_attributes();
            if matches!(self.peek(0), Some("}" | ";")) {
                if self.peek(0) == Some("}") {
                    self.scopes.pop();
                }
                self.pos += 1;
                continue;
            }
            let Some(vis) = self.parse_visibility() else {
                continue;
            };
            self.skip_modifiers();
            if skip_cfg_test {
                self.skip_cfg_item();
                continue;
            }
            if !self.scan_item(vis) && self.pos == start {
                self.pos += 1;
            }
        }
        self.flush_deferred_impls();
    }

    fn flush_deferred_impls(&mut self) {
        for (target, names) in self.deferred_impl_groups.drain(..) {
            if target.is_empty() || !self.visibility.exported.contains(target) {
                continue;
            }
            self.visibility
                .internal
                .extend(names.into_iter().map(str::to_string));
        }
    }

    fn skip_attributes(&mut self) -> bool {
        let mut cfg_test = false;
        while self.peek(0) == Some("#") {
            if self.peek(1) == Some("[") {
                self.pos += 2;
                cfg_test |= is_cfg_test_tokens(self.tokens.get(self.pos..).unwrap_or_default());
                self.skip_balanced("[", "]");
            } else if self.peek(1) == Some("!") && self.peek(2) == Some("[") {
                self.pos += 3;
                self.skip_balanced("[", "]");
            } else {
                break;
            }
        }
        cfg_test
    }

    fn skip_cfg_item(&mut self) {
        let Some(keyword) = self.peek(0) else {
            return;
        };
        match keyword {
            "use" | "const" | "static" | "type" | "crate" => {
                self.pos += 1;
                self.skip_to_semi();
            }
            "macro_rules" if self.peek(1) == Some("!") => self.skip_macro_rules(),
            "{" => {
                self.pos += 1;
                self.skip_balanced("{", "}");
            }
            _ => {
                if self.skip_to_body_or_semi() {
                    self.skip_balanced("{", "}");
                }
            }
        }
    }

    fn parse_visibility(&mut self) -> Option<RustVis> {
        if self.peek(0) != Some("pub") {
            return Some(RustVis::Private);
        }
        self.pos += 1;
        if self.peek(0) != Some("(") {
            return Some(RustVis::Exported);
        }
        self.pos += 1;
        self.skip_balanced("(", ")")
            .then_some(RustVis::CrateInternal)
    }

    fn skip_modifiers(&mut self) {
        while let Some(tok) = self.peek(0) {
            let is_const_mod = tok == "const"
                && matches!(
                    self.peek(1),
                    Some("fn" | "unsafe" | "extern" | "trait" | "impl")
                );
            if matches!(tok, "unsafe" | "default" | "async" | "auto" | "extern") || is_const_mod {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn scan_item(&mut self, vis: RustVis) -> bool {
        let Some(keyword) = self.peek(0) else {
            return false;
        };
        match keyword {
            "use" => {
                self.pos += 1;
                if vis == RustVis::Private {
                    self.skip_to_semi();
                } else {
                    UseTreeState::new().scan(self, vis);
                }
            }
            "mod" => {
                self.pos += 1;
                self.scan_mod(vis);
            }
            "impl" => {
                self.pos += 1;
                self.scan_impl();
            }
            "trait" | "fn" | "struct" | "enum" | "union" => {
                self.pos += 1;
                self.scan_named_block_item(vis);
            }
            "const" | "static" | "type" => {
                self.pos += 1;
                self.scan_value_or_type_item(vis);
            }
            "macro_rules" if self.peek(1) == Some("!") => self.skip_macro_rules(),
            "crate" => self.skip_to_semi(),
            "{" => {
                self.scopes.push(Scope::Block);
                self.pos += 1;
            }
            _ => return false,
        }
        true
    }

    fn scan_mod(&mut self, vis: RustVis) {
        if let Some(name) = self.read_ident() {
            let effective = if vis == RustVis::Private {
                RustVis::CrateInternal
            } else {
                vis
            };
            self.record(name, effective);
        }
        match self.peek(0) {
            Some("{") => {
                self.scopes.push(Scope::Block);
                self.pos += 1;
            }
            Some(";") => self.pos += 1,
            _ => {}
        }
    }

    fn scan_named_block_item(&mut self, vis: RustVis) {
        if let Some(name) = self.read_ident() {
            self.record(name, vis);
        }
        if self.skip_to_body_or_semi() {
            self.skip_balanced("{", "}");
        }
    }

    fn scan_value_or_type_item(&mut self, vis: RustVis) {
        if self.peek(0) == Some("mut") {
            self.pos += 1;
        }
        if let Some(name) = self.read_ident()
            && name != "_"
        {
            self.record(name, vis);
        }
        self.skip_to_semi();
    }

    fn scan_impl(&mut self) {
        let mut depth = HeaderDepth::default();
        let mut header = ImplHeader::default();
        while let Some(tok) = self.peek(0) {
            let prev = self
                .pos
                .checked_sub(1)
                .and_then(|i| self.tokens.get(i).copied());
            let flat = depth.is_flat();
            if flat {
                header.observe(tok, prev, self.peek(1), self.peek(2));
            }
            self.pos += 1;
            if flat && tok == ";" {
                return;
            }
            if flat && tok == "{" {
                if header.is_trait_impl {
                    self.skip_balanced("{", "}");
                } else {
                    let idx = self.deferred_impl_groups.len();
                    self.deferred_impl_groups
                        .push((header.target_type.unwrap_or(""), Vec::new()));
                    self.scopes.push(Scope::Impl(idx));
                }
                return;
            }
            if tok == "{" {
                self.skip_balanced("{", "}");
            } else {
                depth.step(tok, prev);
            }
        }
    }

    fn skip_macro_rules(&mut self) {
        self.pos += 2;
        let _ = self.read_ident();
        match self.peek(0) {
            Some("{") => {
                self.pos += 1;
                self.skip_balanced("{", "}");
            }
            Some("(") => {
                self.pos += 1;
                self.skip_balanced("(", ")");
            }
            Some("[") => {
                self.pos += 1;
                self.skip_balanced("[", "]");
            }
            _ => {}
        }
    }

    fn read_ident(&mut self) -> Option<&'a str> {
        if self.peek(0) == Some("r")
            && self.peek(1) == Some("#")
            && self.peek(2).is_some_and(is_ident_word)
        {
            let word = self.tokens[self.pos + 2];
            self.pos += 3;
            return Some(word);
        }
        let tok = self.peek(0)?;
        if is_ident_word(tok) {
            self.pos += 1;
            Some(tok)
        } else {
            None
        }
    }

    fn record(&mut self, name: &'a str, vis: RustVis) {
        match vis {
            RustVis::Exported => {
                self.visibility.exported.insert(name.to_string());
            }
            RustVis::CrateInternal => {
                self.visibility.crate_internal.insert(name.to_string());
            }
            RustVis::Private => {
                if let Some(Scope::Impl(idx)) = self.scopes.last().copied() {
                    self.deferred_impl_groups[idx].1.push(name);
                } else {
                    self.visibility.internal.insert(name.to_string());
                }
            }
        }
    }

    fn skip_balanced(&mut self, open: &str, close: &str) -> bool {
        let mut depth = 1usize;
        while let Some(tok) = self.peek(0) {
            self.pos += 1;
            if tok == open {
                depth += 1;
            } else if tok == close {
                depth -= 1;
                if depth == 0 {
                    return true;
                }
            }
        }
        false
    }

    fn skip_to_body_or_semi(&mut self) -> bool {
        let mut depth = HeaderDepth::default();
        while let Some(tok) = self.peek(0) {
            let prev = self
                .pos
                .checked_sub(1)
                .and_then(|i| self.tokens.get(i).copied());
            let flat = depth.is_flat();
            self.pos += 1;
            if flat && tok == ";" {
                return false;
            }
            if flat && tok == "{" {
                return true;
            }
            if tok == "{" {
                self.skip_balanced("{", "}");
            } else {
                depth.step(tok, prev);
            }
        }
        false
    }

    fn skip_to_semi(&mut self) {
        while let Some(tok) = self.peek(0) {
            self.pos += 1;
            match tok {
                ";" => return,
                "{" => {
                    self.skip_balanced("{", "}");
                }
                "(" => {
                    self.skip_balanced("(", ")");
                }
                "[" => {
                    self.skip_balanced("[", "]");
                }
                _ => {}
            }
        }
    }
}

fn is_cfg_test_tokens(rest: &[&str]) -> bool {
    matches!(rest, ["cfg", "(", "test", ")", "]", ..])
}

fn is_ident_word(tok: &str) -> bool {
    tok.chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
}

#[cfg(test)]
mod visibility_tests {
    use super::*;

    #[test]
    fn pub_declarations_are_exported() {
        let source = "pub fn run() {}\npub struct Config;\npub(crate) fn helper() {}\npub trait Runner {}\nfn secret() {}\nstruct Impl;\n";
        let visibility = scan_visibility(source);
        assert!(visibility.exported.contains("run"));
        assert!(visibility.exported.contains("Config"));
        assert!(visibility.exported.contains("Runner"));
        assert!(
            visibility.crate_internal.contains("helper"),
            "pub(...) is crate-visible"
        );
        assert!(!visibility.internal.contains("helper"));
        assert!(visibility.internal.contains("secret"));
        assert!(visibility.internal.contains("Impl"));
        assert_eq!(visibility.exported.len(), 3, "{:?}", visibility.exported);
    }

    #[test]
    fn unsafe_and_doc_comments_do_not_disturb() {
        let source = "/// docs\n// comment\npub unsafe fn ffi() {}\nunsafe fn raw() {}\n";
        let visibility = scan_visibility(source);
        assert!(visibility.exported.contains("ffi"));
        assert!(visibility.internal.contains("raw"));
    }

    #[test]
    fn use_re_exports_publish_the_last_segment_or_alias() {
        let visibility = scan_visibility(
            "pub use crate::thing::Thing;\npub use crate::a::b as c;\npub(crate) use crate::mid::Mid;\nuse crate::other;\n",
        );
        assert!(visibility.exported.contains("Thing"));
        assert!(
            visibility.exported.contains("c"),
            "the `as` alias is published"
        );
        assert!(visibility.crate_internal.contains("Mid"));
        assert!(!visibility.internal.contains("other"));
        assert!(
            !visibility.exported.contains("crate"),
            "the path root is not a symbol: {:?}",
            visibility.exported
        );
    }

    #[test]
    fn private_use_imports_do_not_pollute_internal_symbols() {
        let visibility = scan_visibility(
            "use std::collections::BTreeMap;\nuse crate::other::Helper;\nfn real_private() {}\n",
        );
        assert!(
            !visibility.internal.contains("BTreeMap"),
            "imported std type is not a private symbol of this file"
        );
        assert!(
            !visibility.internal.contains("Helper"),
            "private `use` import is not an internal declaration"
        );
        assert!(visibility.internal.contains("real_private"));
    }

    #[test]
    fn trait_impl_and_trait_definition_methods_are_not_internal() {
        let source = r##"
pub struct Settings {
    pub name: String,
}

impl Default for Settings {
    fn default() -> Self {
        let brace_in_str = "opening { brace in string";
        let raw_brace = r#"another { brace in raw string"#;
        // comment with { and } braces
        /* block comment with { nested /* { */ braces */
        if !brace_in_str.is_empty() && !raw_brace.is_empty() {
            let nested = { 1usize };
            let _ = nested;
        }
        Self { name: String::new() }
    }
}

pub trait MyTrait {
    fn do_work(&self);
    fn default_impl(&self) {
        let s = "{ still inside trait }";
        let _ = s;
    }
}

trait PrivateTrait {
    fn hidden_contract(&self);
}
"##;
        let visibility = scan_visibility(source);
        assert!(visibility.exported.contains("Settings"));
        assert!(visibility.exported.contains("MyTrait"));
        assert!(visibility.internal.contains("PrivateTrait"));
        assert!(
            !visibility.internal.contains("default"),
            "impl Trait method `default` must not be internal: {:?}",
            visibility.internal
        );
        assert!(
            !visibility.internal.contains("do_work"),
            "trait required method must not be internal: {:?}",
            visibility.internal
        );
        assert!(
            !visibility.internal.contains("default_impl"),
            "trait default method must not be internal: {:?}",
            visibility.internal
        );
        assert!(
            !visibility.internal.contains("hidden_contract"),
            "private trait method must not be internal: {:?}",
            visibility.internal
        );
    }

    #[test]
    fn inherent_impl_private_methods_and_top_level_fns_stay_internal() {
        let source = r#"
pub struct Settings;

impl Default for Settings {
    fn default() -> Self {
        let s = "{"; // {
        let _ = s;
        Self
    }
}

impl Settings {
    pub fn public_api(&self) {}
    fn private_helper(&self) {}
}

fn secret_fn() {}
"#;
        let visibility = scan_visibility(source);
        assert!(visibility.exported.contains("Settings"));
        assert!(visibility.exported.contains("public_api"));
        assert!(
            !visibility.internal.contains("default"),
            "trait impl method `default` must not be internal: {:?}",
            visibility.internal
        );
        assert!(
            visibility.internal.contains("private_helper"),
            "inherent impl private method must remain internal: {:?}",
            visibility.internal
        );
        assert!(
            visibility.internal.contains("secret_fn"),
            "top-level private fn must remain internal: {:?}",
            visibility.internal
        );
    }

    #[test]
    fn grouped_and_multiline_pub_use_export_all_reexported_symbols() {
        let source = "\
mod sbom;
pub use sbom::{
    Sbom, sbom, to_cyclonedx as export_cdx,
};
pub use single::{Alpha, beta as gamma};
pub(crate) use internal_mod::{
    CrateHelper,
    raw_helper as crate_alias,
};
";
        let visibility = scan_visibility(source);
        assert!(
            visibility.exported.contains("Sbom"),
            "grouped pub use must export Sbom: {:?}",
            visibility.exported
        );
        assert!(
            visibility.exported.contains("sbom"),
            "grouped pub use must export sbom: {:?}",
            visibility.exported
        );
        assert!(
            visibility.exported.contains("export_cdx"),
            "grouped pub use must export `as` alias export_cdx: {:?}",
            visibility.exported
        );
        assert!(
            !visibility.exported.contains("to_cyclonedx"),
            "renamed original identifier must not be exported: {:?}",
            visibility.exported
        );
        assert!(
            visibility.exported.contains("Alpha"),
            "single-line grouped pub use must export Alpha: {:?}",
            visibility.exported
        );
        assert!(
            visibility.exported.contains("gamma"),
            "single-line grouped pub use must export `as` alias gamma: {:?}",
            visibility.exported
        );
        assert!(
            visibility.crate_internal.contains("CrateHelper"),
            "grouped pub(crate) use must record CrateHelper: {:?}",
            visibility.crate_internal
        );
        assert!(
            visibility.crate_internal.contains("crate_alias"),
            "grouped pub(crate) use must record alias crate_alias: {:?}",
            visibility.crate_internal
        );
        assert!(
            !visibility.internal.contains("sbom"),
            "bare `mod sbom;` must not remain in file-private internal: {:?}",
            visibility.internal
        );
    }

    #[test]
    fn bare_mod_declaration_is_crate_internal_not_file_private() {
        let source =
            "mod editor;\npub mod api;\npub(crate) mod internal_mod;\nfn file_secret() {}\n";
        let visibility = scan_visibility(source);
        assert!(
            visibility.crate_internal.contains("editor"),
            "bare `mod editor;` must be crate_internal: {:?}",
            visibility.crate_internal
        );
        assert!(
            !visibility.internal.contains("editor"),
            "bare `mod editor;` must not be file-private internal: {:?}",
            visibility.internal
        );
        assert!(visibility.exported.contains("api"));
        assert!(visibility.crate_internal.contains("internal_mod"));
        assert!(visibility.internal.contains("file_secret"));
    }

    #[test]
    fn multiline_generic_trait_impl_and_hrtb_inherent_impl() {
        let source = r#"
pub struct Baz<T>(T);

impl<T: Foo>
    Trait<Bar<T>>
    for Baz<T>
where
    T: Clone + for<'a> Fn(&'a str) -> bool,
{
    fn trait_method(&self) {}
}

impl<T: for<'a> Fn(&'a str) -> bool> Baz<T>
where
    for<'b> &'b T: Debug,
{
    pub fn inherent_pub(&self) {}
    fn inherent_priv(&self) {}
}
"#;
        let visibility = scan_visibility(source);
        assert!(visibility.exported.contains("Baz"));
        assert!(visibility.exported.contains("inherent_pub"));
        assert!(
            !visibility.internal.contains("trait_method"),
            "multiline generic trait impl method must not be internal: {:?}",
            visibility.internal
        );
        assert!(
            visibility.internal.contains("inherent_priv"),
            "inherent impl with HRTB `for<'a>` must keep private methods internal: {:?}",
            visibility.internal
        );
    }

    #[test]
    fn nested_pub_use_groups_self_glob_and_underscore_alias() {
        let source = "\
pub use root::{
    a,
    b::{c, d as e, self},
    self,
    glob_mod::*,
    HiddenTrait as _,
};
pub use crate::{self, CrateItem};
pub use aliased::{self as renamed_mod};
";
        let visibility = scan_visibility(source);
        for name in ["a", "c", "e", "b", "root", "CrateItem", "renamed_mod"] {
            assert!(
                visibility.exported.contains(name),
                "expected `{name}` in exported: {:?}",
                visibility.exported
            );
        }
        for absent in [
            "d",
            "self",
            "crate",
            "HiddenTrait",
            "_",
            "glob_mod",
            "aliased",
        ] {
            assert!(
                !visibility.exported.contains(absent),
                "`{absent}` must not be exported: {:?}",
                visibility.exported
            );
        }
    }

    #[test]
    fn deeply_nested_or_unclosed_inputs_finish_linearly_without_panic() {
        let deep_use = format!("pub use {}a", "{".repeat(2_000));
        let vis = scan_visibility(&deep_use);
        assert!(vis.exported.contains("a"));
        let _ = scan_visibility(&"pub(".repeat(500));
        let _ = scan_visibility(&"impl Foo { ".repeat(2_000));
    }

    #[test]
    fn repeated_self_in_pub_use_deduplicates_parent_in_o1() {
        let mut state = UseTreeState::new();
        state.accept_ident("large_parent");
        state.push_group();
        assert_eq!(state.resolve_self_parent(), Some("large_parent"));
        assert_eq!(state.resolve_self_parent(), None);
        state.push_group();
        assert_eq!(state.resolve_self_parent(), None);

        let large_a = "a".repeat(20_000);
        let flat = format!("pub use {large_a}::{{{}}};", "self,".repeat(4_000));
        let flat_vis = scan_visibility(&flat);
        assert_eq!(flat_vis.exported.len(), 1);
        assert!(flat_vis.exported.contains(&large_a));

        let large_b = "b".repeat(20_000);
        let nested = format!("pub use {large_b}::{{{}}};", "{self},".repeat(2_000));
        let nested_vis = scan_visibility(&nested);
        assert_eq!(nested_vis.exported.len(), 1);
        assert!(nested_vis.exported.contains(&large_b));

        let multi = scan_visibility("pub use outer::{inner::{self, self}, self, {self}};");
        assert!(multi.exported.contains("outer"));
        assert!(multi.exported.contains("inner"));
        assert_eq!(multi.exported.len(), 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "\
use crate::billing::invoice::total;
use super::x::{a::deep, b};
pub mod api;
mod storage;
pub use crate::reexport::item;
";

    fn extract(content: &str) -> Extraction {
        RustExtractor.extract("src/app/lib.rs", content)
    }

    #[test]
    fn rust_never_reports_declarations() {
        let extraction = extract(FIXTURE);
        assert!(extraction.declarations.is_empty());
    }

    #[test]
    fn rust_extraction_is_empty_because_the_engine_resolves_rust_itself() {
        assert_eq!(extract(FIXTURE), Extraction::default());
    }

    #[test]
    fn extractor_reports_the_rust_language() {
        assert_eq!(RustExtractor.lang(), Lang::Rust);
    }
}
