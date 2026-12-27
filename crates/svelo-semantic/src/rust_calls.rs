//! Rust measurements: declarations and per-function complexity from `syn`, type
//! relations (`rust_types`), and call targets and type references from
//! rust-analyzer once the repository is trusted (`rust_scip`).
//! Nothing is compiled and no project code runs; the report stays `partial`. The counts follow `ast-decisions-v1` and
//! `source-maintainability/v1` of the compiler-backed scanners, mapped to Rust:
//! - cyclomatic: `if`, `for`, `while`, `loop`, `let … else`, each `match` arm except
//!   a final `_`, each arm guard, `&&`, `||` and `?` (the counterpart of `?.`).
//! - cognitive: as the scanners; `?` is an early exit and adds nothing.
//! - closures belong to their function one nesting level deeper; nested `fn` items
//!   and `#[cfg(test)]`/`#[test]` code are not measured.
//! - macro arguments count when they parse as expressions; other bodies stay opaque.
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::path::Path;

use quote::ToTokens;
use svelo_core::{
    CallAnalysis, CallAnalyzer, CallClass, CallLoopSite, CallMethod, Config, MethodComplexity,
    MethodLoopDepth, SemanticDetails, SourceMethodMetrics,
};
use svelo_extract::{Lang, strip_root};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Attribute, Expr, ImplItem, Item, Signature, TraitItem, Visibility};

use proc_macro2::Span;

use crate::rust_scip::CallSite;
use crate::rust_types::{Parsed, Region, TraitSite, TypeSites};

const SOURCE_LIMIT: u64 = 8 * 1024 * 1024;
const LIMITATION: &str = CallAnalyzer::RUST_SYNTAX;

#[derive(Default)]
struct Measure {
    cyclomatic: u32,
    cognitive: u32,
    depth: u32,
    max_nesting: u32,
    operators: BTreeSet<String>,
    operands: BTreeSet<String>,
    operator_count: u32,
    operand_count: u32,
    lines: BTreeSet<usize>,
    calls: Vec<(CallSite, u32)>,
    loop_depth: u32,
    max_loop_depth: u32,
}

impl Measure {
    fn operator(&mut self, key: &str, line: usize) {
        self.operators.insert(key.to_owned());
        self.operator_count += 1;
        self.lines.insert(line);
    }
    fn operand(&mut self, key: String, line: usize) {
        self.operands.insert(key);
        self.operand_count += 1;
        self.lines.insert(line);
    }
    fn nested(&mut self, body: impl FnOnce(&mut Self)) {
        self.depth += 1;
        self.max_nesting = self.max_nesting.max(self.depth);
        body(self);
        self.depth -= 1;
    }
    fn in_loop(&mut self, body: impl FnOnce(&mut Self)) {
        self.loop_depth += 1;
        self.max_loop_depth = self.max_loop_depth.max(self.loop_depth);
        body(self);
        self.loop_depth -= 1;
    }
    fn visit_loop_expr(&mut self, node: &Expr) {
        self.cyclomatic += 1;
        self.cognitive += 1 + self.depth;
        match node {
            Expr::ForLoop(for_loop) => self.nested(|m| {
                for attr in &for_loop.attrs {
                    m.visit_attribute(attr);
                }
                if let Some(label) = &for_loop.label {
                    m.visit_label(label);
                }
                m.visit_pat(&for_loop.pat);
                m.visit_expr(&for_loop.expr);
                m.in_loop(|m| m.visit_block(&for_loop.body));
            }),
            Expr::While(while_loop) => self.nested(|m| {
                for attr in &while_loop.attrs {
                    m.visit_attribute(attr);
                }
                if let Some(label) = &while_loop.label {
                    m.visit_label(label);
                }
                m.in_loop(|m| {
                    m.visit_expr(&while_loop.cond);
                    m.visit_block(&while_loop.body);
                });
            }),
            _ => self.nested(|m| m.in_loop(|m| visit::visit_expr(m, node))),
        }
    }
    fn record_call(&mut self, node: &Expr) {
        match node {
            Expr::Call(call) => {
                if let Expr::Path(path) = call.func.as_ref()
                    && let Some(last) = path.path.segments.last()
                {
                    let start = last.ident.span().start();
                    let label = path
                        .path
                        .segments
                        .iter()
                        .map(|segment| segment.ident.to_string())
                        .collect::<Vec<_>>()
                        .join("::");
                    self.calls.push((
                        CallSite {
                            line: start.line as u32,
                            column: start.column as u32,
                            label,
                            method_call: false,
                        },
                        self.loop_depth,
                    ));
                }
            }
            Expr::MethodCall(call) => {
                let start = call.method.span().start();
                self.calls.push((
                    CallSite {
                        line: start.line as u32,
                        column: start.column as u32,
                        label: call.method.to_string(),
                        method_call: true,
                    },
                    self.loop_depth,
                ));
            }
            _ => {}
        }
    }
    fn branch(&mut self, node: &syn::ExprIf, ladder: bool) {
        self.operator("if", node.if_token.span().start().line);
        self.cyclomatic += 1;
        self.cognitive += if ladder { 1 } else { 1 + self.depth };
        self.max_nesting = self.max_nesting.max(self.depth + 1);
        self.visit_expr(&node.cond);
        self.nested(|m| m.visit_block(&node.then_branch));
        if let Some((_, otherwise)) = &node.else_branch {
            if let Expr::If(next) = otherwise.as_ref() {
                self.branch(next, true);
            } else {
                self.cognitive += 1;
                self.nested(|m| m.visit_expr(otherwise));
            }
        }
    }
    /// Operands of a run of `&&`/`||`, with each change of operator counted once.
    fn sequence(&mut self, node: &Expr, list: &mut Vec<bool>) {
        match node {
            Expr::Paren(inner) => self.sequence(&inner.expr, list),
            Expr::Binary(binary) if logical(&binary.op).is_some() => {
                let and = logical(&binary.op) == Some(true);
                self.operator(if and { "&&" } else { "||" }, binary.op.span().start().line);
                self.cyclomatic += 1;
                self.sequence(&binary.left, list);
                list.push(and);
                self.sequence(&binary.right, list);
            }
            other => self.visit_expr(other),
        }
    }
}

fn logical(op: &syn::BinOp) -> Option<bool> {
    match op {
        syn::BinOp::And(_) => Some(true),
        syn::BinOp::Or(_) => Some(false),
        _ => None,
    }
}

fn expression_kind(node: &Expr) -> &'static str {
    match node {
        Expr::Array(_) => "array",
        Expr::Assign(_) => "assign",
        Expr::Async(_) => "async",
        Expr::Await(_) => "await",
        Expr::Block(_) => "block",
        Expr::Break(_) => "break",
        Expr::Call(_) => "call",
        Expr::Cast(_) => "cast",
        Expr::Closure(_) => "closure",
        Expr::Const(_) => "const",
        Expr::Continue(_) => "continue",
        Expr::Field(_) => "field",
        Expr::ForLoop(_) => "for",
        Expr::Index(_) => "index",
        Expr::Let(_) => "let",
        Expr::Loop(_) => "loop",
        Expr::Macro(_) => "macro",
        Expr::Match(_) => "match",
        Expr::MethodCall(_) => "method_call",
        Expr::Range(_) => "range",
        Expr::Reference(_) => "reference",
        Expr::Repeat(_) => "repeat",
        Expr::Return(_) => "return",
        Expr::Struct(_) => "struct",
        Expr::Try(_) => "try",
        Expr::TryBlock(_) => "try_block",
        Expr::Tuple(_) => "tuple",
        Expr::Unary(_) => "unary",
        Expr::Unsafe(_) => "unsafe",
        Expr::While(_) => "while",
        Expr::Yield(_) => "yield",
        _ => "other",
    }
}

impl<'ast> Visit<'ast> for Measure {
    fn visit_expr(&mut self, node: &'ast Expr) {
        let line = node.span().start().line;
        self.record_call(node);
        match node {
            Expr::If(branch) => return self.branch(branch, false),
            Expr::Paren(inner) => return self.visit_expr(&inner.expr),
            Expr::Path(_) | Expr::Lit(_) => return visit::visit_expr(self, node),
            Expr::Binary(binary) if logical(&binary.op).is_some() => {
                let mut list = Vec::new();
                self.sequence(node, &mut list);
                self.cognitive += 1 + list.windows(2).filter(|w| w[0] != w[1]).count() as u32;
                return;
            }
            Expr::Binary(binary) => {
                let key = binary.op.to_token_stream().to_string();
                self.operator(&key, line);
                return visit::visit_expr(self, node);
            }
            _ => self.operator(expression_kind(node), line),
        }
        match node {
            Expr::ForLoop(_) | Expr::While(_) | Expr::Loop(_) => self.visit_loop_expr(node),
            Expr::Match(choice) => {
                self.cognitive += 1 + self.depth;
                self.visit_expr(&choice.expr);
                let last = choice.arms.len().saturating_sub(1);
                self.nested(|m| {
                    for (index, arm) in choice.arms.iter().enumerate() {
                        let wildcard = matches!(arm.pat, syn::Pat::Wild(_));
                        m.cyclomatic += u32::from(!(wildcard && index == last));
                        m.cyclomatic += u32::from(arm.guard.is_some());
                        m.visit_arm(arm);
                    }
                });
            }
            Expr::Try(_) => {
                self.cyclomatic += 1;
                visit::visit_expr(self, node);
            }
            Expr::Break(syn::ExprBreak { label: Some(_), .. })
            | Expr::Continue(syn::ExprContinue { label: Some(_), .. }) => {
                self.cognitive += 1;
                visit::visit_expr(self, node);
            }
            Expr::Closure(_) => self.nested(|m| visit::visit_expr(m, node)),
            _ => visit::visit_expr(self, node),
        }
    }
    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        // Expression arguments are ordinary code; `matches!` patterns and DSLs stay opaque.
        if let Ok(arguments) =
            node.parse_body_with(Punctuated::<Expr, syn::Token![,]>::parse_terminated)
        {
            for argument in &arguments {
                self.visit_expr(argument);
            }
        }
    }
    fn visit_local(&mut self, node: &'ast syn::Local) {
        self.operator("let", node.span().start().line);
        if node
            .init
            .as_ref()
            .is_some_and(|init| init.diverge.is_some())
        {
            self.cyclomatic += 1;
            self.cognitive += 1 + self.depth;
            self.max_nesting = self.max_nesting.max(self.depth + 1);
        }
        visit::visit_local(self, node);
    }
    fn visit_ident(&mut self, node: &'ast proc_macro2::Ident) {
        self.operand(node.to_string(), node.span().start().line);
    }
    fn visit_lit(&mut self, node: &'ast syn::Lit) {
        self.operand(node.to_token_stream().to_string(), node.span().start().line);
    }
    // A nested item is its own scope, not part of this function.
    fn visit_item(&mut self, _: &'ast Item) {}
}

fn test_only(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path()
            .segments
            .last()
            .is_some_and(|seg| seg.ident == "test")
            || (attr.path().is_ident("cfg")
                && attr
                    .parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
                    .is_ok_and(|metas| metas.iter().any(cfg_requires_test)))
    })
}

fn cfg_requires_test(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::Path(path) => path.is_ident("test") || path.is_ident("doctest"),
        syn::Meta::List(list) if list.path.is_ident("all") => list
            .parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
            .is_ok_and(|metas| metas.iter().any(cfg_requires_test)),
        syn::Meta::List(list) if list.path.is_ident("any") => list
            .parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
            .is_ok_and(|metas| !metas.is_empty() && metas.iter().all(cfg_requires_test)),
        _ => false,
    }
}

fn has_conditional_cfg(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
                .is_ok_and(|metas| metas.iter().any(meta_is_conditional_cfg))
    })
}

fn meta_is_conditional_cfg(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::Path(_) | syn::Meta::NameValue(_) => true,
        syn::Meta::List(list) => list
            .parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
            .is_ok_and(|metas| metas.iter().any(meta_is_conditional_cfg)),
    }
}

struct Collector<'a> {
    file: &'a str,
    rel_path: &'a str,
    package: &'a str,
    report: &'a mut CallAnalysis,
    metrics: &'a mut Vec<SourceMethodMetrics>,
    method_loops: &'a mut Vec<MethodLoopDepth>,
    site_loops: &'a mut Vec<RustLoopSite>,
    sites: &'a mut Vec<(String, String, CallSite)>,
    types: &'a mut TypeSites,
}

pub(crate) struct RustLoopSite {
    pub(crate) from_method: String,
    pub(crate) file: String,
    pub(crate) line: u32,
    pub(crate) column: u32,
    pub(crate) loop_depth: u32,
}

/// A measured declaration. `unknown` marks a file whose types syntax cannot
/// enumerate, so its abstractness stays unknown.
fn new_class(
    file: &str,
    package: &str,
    name: &str,
    kind: &str,
    line: usize,
    visibility: Option<&Visibility>,
) -> CallClass {
    CallClass {
        language: Some("rust".into()),
        id: format!("{file}::{name}"),
        name: name.into(),
        package: package.into(),
        file: file.into(),
        graph_node: file.into(),
        line: line as u32,
        kind: kind.into(),
        is_abstract: (kind != "unknown").then_some(kind == "trait"),
        visibility: visibility.map(visibility_name),
        supertypes: Vec::new(),
        supertype_sites: None,
        declaration_files: None,
    }
}

impl Collector<'_> {
    fn class(
        &mut self,
        name: &str,
        kind: &str,
        line: usize,
        visibility: Option<&Visibility>,
    ) -> String {
        let class = new_class(self.file, self.package, name, kind, line, visibility);
        let id = class.id.clone();
        match self.report.classes.iter_mut().find(|c| c.id == id) {
            // An impl block written before the declaration of its type.
            Some(existing)
                if existing.kind == "impl" && !matches!(kind, "impl" | "module" | "unknown") =>
            {
                *existing = class;
            }
            Some(_) => {}
            None => self.report.classes.push(class),
        }
        id
    }
    fn region(&mut self, class_id: &str, method_id: Option<&str>, role: &'static str, span: Span) {
        let (start, end) = (span.start(), span.end());
        self.types.regions.push(Region {
            class_id: class_id.into(),
            method_id: method_id.map(str::to_owned),
            role,
            rel_path: self.rel_path.into(),
            start: (start.line as u32, start.column as u32),
            end: (end.line as u32, end.column as u32),
        });
    }
    fn trait_site(&mut self, class_id: &str, path: &syn::Path, prefix: &str, evidence_line: usize) {
        let Some(last) = path.segments.last() else {
            return;
        };
        let start = last.ident.span().start();
        self.types.traits.push(TraitSite {
            class_id: class_id.into(),
            rel_path: self.rel_path.into(),
            inline: prefix
                .split("::")
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
            path: path.segments.iter().map(|s| s.ident.to_string()).collect(),
            line: start.line as u32,
            column: start.column as u32,
            evidence_line: evidence_line as u32,
        });
    }
    /// `typed` records the signature and body as type-reference regions of the class.
    fn function(
        &mut self,
        class_id: &str,
        visibility: Option<&Visibility>,
        signature: &Signature,
        block: &syn::Block,
        typed: bool,
    ) {
        let line = signature.span().start().line as u32;
        let id = format!("{class_id}#{}@{line}", signature.ident);
        let mut measure = Measure {
            cyclomatic: 1,
            ..Default::default()
        };
        measure.visit_block(block);
        self.method_loops.push(MethodLoopDepth {
            method_id: id.clone(),
            max_loop_depth: measure.max_loop_depth,
        });
        for (site, loop_depth) in std::mem::take(&mut measure.calls) {
            if loop_depth > 0 {
                self.site_loops.push(RustLoopSite {
                    from_method: id.clone(),
                    file: self.file.into(),
                    line: site.line,
                    column: site.column + 1,
                    loop_depth,
                });
            }
            self.sites.push((class_id.into(), id.clone(), site));
        }
        if typed {
            if !signature.inputs.is_empty() {
                self.region(class_id, Some(&id), "parameter", signature.inputs.span());
            }
            if let syn::ReturnType::Type(_, output) = &signature.output {
                self.region(class_id, Some(&id), "return", output.span());
            }
            self.region(class_id, Some(&id), "local", block.span());
        }
        let sig_text = if matches!(visibility, Some(Visibility::Public(_))) {
            format!("pub {}", signature.to_token_stream())
        } else {
            signature.to_token_stream().to_string()
        };
        self.report.methods.push(CallMethod {
            id: id.clone(),
            class_id: class_id.into(),
            name: signature.ident.to_string(),
            signature: sig_text,
            file: self.file.into(),
            line,
            end_line: Some(block.span().end().line as u32),
            is_static: signature.receiver().is_none(),
            complexity: Some(MethodComplexity {
                cyclomatic: measure.cyclomatic,
                max_nesting: measure.max_nesting,
                definition: "ast-decisions-v1".into(),
            }),
        });
        self.metrics.push(SourceMethodMetrics {
            method_id: id,
            definition: "source-maintainability/v1".into(),
            cognitive: measure.cognitive,
            distinct_operators: measure.operators.len() as u32,
            distinct_operands: measure.operands.len() as u32,
            operators: measure.operator_count,
            operands: measure.operand_count,
            source_lines: measure.lines.len() as u32,
        });
    }
    /// A struct, enum or union; `fields` holds its field types.
    fn data(
        &mut self,
        name: String,
        kind: &str,
        item: &dyn Spanned,
        vis: &Visibility,
        fields: Option<Span>,
    ) {
        let class = self.class(&name, kind, item.span().start().line, Some(vis));
        if let Some(fields) = fields {
            self.region(&class, None, "field", fields);
        }
    }
    fn trait_item(&mut self, node: &syn::ItemTrait, prefix: &str) {
        let line = node.span().start().line;
        let name = format!("{prefix}{}", node.ident);
        let class = self.class(&name, "trait", line, Some(&node.vis));
        for bound in &node.supertraits {
            if let syn::TypeParamBound::Trait(bound) = bound {
                self.trait_site(&class, &bound.path, prefix, line);
            }
        }
        for member in &node.items {
            if let TraitItem::Fn(function) = member
                && let Some(block) = &function.default
                && !test_only(&function.attrs)
            {
                self.function(&class, Some(&node.vis), &function.sig, block, true);
            }
        }
    }
    fn impl_item(&mut self, node: &syn::ItemImpl, prefix: &str) {
        let syn::Type::Path(path) = node.self_ty.as_ref() else {
            return;
        };
        let Some(segment) = path.path.segments.last() else {
            return;
        };
        let line = node.span().start().line;
        let class = self.class(&format!("{prefix}{}", segment.ident), "impl", line, None);
        // `impl<T> Trait for T` names no type; `impl !Send for X` implements nothing.
        let blanket = path.path.segments.len() == 1
            && node
                .generics
                .type_params()
                .any(|p| p.ident == segment.ident);
        if let Some((None, trait_path, _)) = &node.trait_
            && !blanket
        {
            self.trait_site(&class, trait_path, prefix, line);
        }
        for member in &node.items {
            if let ImplItem::Fn(function) = member
                && !test_only(&function.attrs)
            {
                let vis = node.trait_.is_none().then_some(&function.vis);
                self.function(&class, vis, &function.sig, &function.block, !blanket);
            }
        }
    }
    fn items(&mut self, items: &[Item], prefix: &str) {
        for item in items {
            let scoped = |name: &syn::Ident| format!("{prefix}{name}");
            match item {
                Item::Fn(function) if !test_only(&function.attrs) => {
                    let name = if prefix.is_empty() {
                        "(module)".to_owned()
                    } else {
                        prefix.trim_end_matches("::").to_owned()
                    };
                    let class = self.class(&name, "module", 1, None);
                    self.function(
                        &class,
                        Some(&function.vis),
                        &function.sig,
                        &function.block,
                        false,
                    );
                }
                Item::Struct(node) if !test_only(&node.attrs) => {
                    let fields = (!node.fields.is_empty()).then(|| node.fields.span());
                    self.data(scoped(&node.ident), "struct", node, &node.vis, fields);
                }
                Item::Enum(node) if !test_only(&node.attrs) => {
                    let variants = (!node.variants.is_empty()).then(|| node.variants.span());
                    self.data(scoped(&node.ident), "enum", node, &node.vis, variants);
                }
                Item::Union(node) if !test_only(&node.attrs) => {
                    let fields = Some(node.fields.span());
                    self.data(scoped(&node.ident), "union", node, &node.vis, fields);
                }
                Item::Trait(node) if !test_only(&node.attrs) => self.trait_item(node, prefix),
                Item::Impl(node) if !test_only(&node.attrs) => self.impl_item(node, prefix),
                Item::Mod(node) if !test_only(&node.attrs) => {
                    if let Some((_, inner)) = &node.content {
                        self.items(inner, &format!("{prefix}{}::", node.ident));
                    }
                }
                // An invocation may declare types; a `macro_rules!` definition alone does not.
                Item::Macro(node)
                    if !test_only(&node.attrs) && !node.mac.path.is_ident("macro_rules") =>
                {
                    self.class(UNKNOWN_TYPES, "unknown", node.span().start().line, None);
                }
                _ => {}
            }
        }
    }
}

const UNKNOWN_TYPES: &str = "(unknown types)";

fn visibility_name(visibility: &Visibility) -> String {
    match visibility {
        Visibility::Public(_) => "public".into(),
        Visibility::Restricted(_) => "restricted".into(),
        Visibility::Inherited => "private".into(),
    }
}

const UNTRUSTED: &str = CallAnalyzer::RUST_UNTRUSTED;
const RESOLVED: &str = CallAnalyzer::RUST_RESOLVED;

#[tracing::instrument(skip_all)]
pub(crate) fn analyze_rust_calls(root: &Path, config: &Config) -> CallAnalysis {
    let trusted = crate::compiler_trust::trusted();
    let executable =
        svelo_core::env::var_os("RUST_ANALYZER").unwrap_or_else(|| "rust-analyzer".into());
    let analyzer = trusted.then_some(executable.as_os_str());
    crate::rust_parse::on_large_stack(|| analyze_with(root, config, analyzer)).unwrap_or_else(
        |error| CallAnalysis {
            status: "unavailable".into(),
            diagnostics: vec![error.to_string()],
            ..Default::default()
        },
    )
}

/// What the syntax pass collects for the resolution passes.
#[derive(Default)]
struct Collected {
    metrics: Vec<SourceMethodMetrics>,
    method_loops: Vec<MethodLoopDepth>,
    site_loops: Vec<RustLoopSite>,
    sites: Vec<(String, String, CallSite)>,
    sources: Vec<crate::rust_scip::Source>,
    types: TypeSites,
    parsed: Parsed,
}

impl Collected {
    fn measure_source(&mut self, idx: usize, report: &mut CallAnalysis) {
        let source = &self.sources[idx];
        let Some((_, syntax)) = self.parsed.syntax.get(&source.rel_path) else {
            return;
        };
        let package = source.stripped.rsplit_once('/').map_or("", |(dir, _)| dir);
        Collector {
            file: &source.stripped,
            rel_path: &source.rel_path,
            package,
            report,
            metrics: &mut self.metrics,
            method_loops: &mut self.method_loops,
            site_loops: &mut self.site_loops,
            sites: &mut self.sites,
            types: &mut self.types,
        }
        .items(&syntax.items, "");
    }
}

struct RustTestModGraph<'a> {
    known: &'a HashSet<String>,
    inner_test: HashSet<String>,
    has_parent: HashSet<String>,
    test_seeds: HashSet<String>,
    prod_children: HashMap<String, Vec<String>>,
    all_children: HashMap<String, Vec<String>>,
}

impl<'a> RustTestModGraph<'a> {
    fn excluded_files(known: &'a HashSet<String>, parsed: &Parsed) -> HashSet<String> {
        let mut graph = Self {
            known,
            inner_test: HashSet::new(),
            has_parent: HashSet::new(),
            test_seeds: HashSet::new(),
            prod_children: HashMap::new(),
            all_children: HashMap::new(),
        };
        let mut files = Vec::with_capacity(parsed.syntax.len());
        for (rel_path, (_, syntax)) in &parsed.syntax {
            let norm_rel = normalize_rel(rel_path);
            let is_inner_test = test_only(&syntax.attrs);
            if is_inner_test {
                graph.inner_test.insert(norm_rel.clone());
                graph.test_seeds.insert(norm_rel.clone());
            }
            let mut mod_stack = Vec::new();
            graph.scan_items(&norm_rel, &syntax.items, &mut mod_stack, is_inner_test);
            files.push(norm_rel);
        }
        graph.resolve_excluded(&files)
    }

    fn scan_items(
        &mut self,
        parent_rel: &str,
        items: &[Item],
        mod_stack: &mut Vec<String>,
        in_test: bool,
    ) {
        for item in items {
            let Item::Mod(node) = item else {
                continue;
            };
            let mod_test = in_test || test_only(&node.attrs);
            if let Some((_, inner)) = &node.content {
                mod_stack.push(node.ident.to_string());
                self.scan_items(parent_rel, inner, mod_stack, mod_test);
                mod_stack.pop();
                continue;
            }
            let Some(child) = RustExclusionScanner::resolve_out_of_line_mod(
                self.known, parent_rel, mod_stack, node,
            ) else {
                continue;
            };
            self.has_parent.insert(child.clone());
            self.all_children
                .entry(parent_rel.to_owned())
                .or_default()
                .push(child.clone());
            if mod_test {
                self.test_seeds.insert(child);
            } else {
                self.prod_children
                    .entry(parent_rel.to_owned())
                    .or_default()
                    .push(child);
            }
        }
    }

    fn bfs(
        seeds: impl IntoIterator<Item = String>,
        edges: &HashMap<String, Vec<String>>,
        blocked: Option<&HashSet<String>>,
    ) -> HashSet<String> {
        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        for seed in seeds {
            if blocked.is_none_or(|b| !b.contains(&seed)) && visited.insert(seed.clone()) {
                queue.push_back(seed);
            }
        }
        while let Some(file) = queue.pop_front() {
            let Some(children) = edges.get(&file) else {
                continue;
            };
            for child in children {
                if blocked.is_none_or(|b| !b.contains(child)) && visited.insert(child.clone()) {
                    queue.push_back(child.clone());
                }
            }
        }
        visited
    }

    fn resolve_excluded(self, files: &[String]) -> HashSet<String> {
        if self.test_seeds.is_empty() {
            return HashSet::new();
        }
        let test_reachable = Self::bfs(self.test_seeds, &self.all_children, None);
        let prod_roots = files
            .iter()
            .filter(|f| !self.inner_test.contains(*f) && !self.has_parent.contains(*f))
            .cloned();
        let prod_reachable = Self::bfs(prod_roots, &self.prod_children, Some(&self.inner_test));
        test_reachable
            .into_iter()
            .filter(|file| !prod_reachable.contains(file))
            .collect()
    }
}

#[tracing::instrument(skip_all)]
fn collect(
    root: &Path,
    config: &Config,
    files: &[svelo_extract::SourceFile],
    report: &mut CallAnalysis,
) -> Collected {
    let mut collected = Collected::default();
    let rust_files: Vec<&svelo_extract::SourceFile> = files
        .iter()
        .filter(|file| file.lang == Lang::Rust)
        .collect();
    let known: HashSet<String> = rust_files
        .iter()
        .map(|file| normalize_rel(&file.rel_path))
        .collect();
    for file in rust_files {
        report.files += 1;
        let stripped = strip_root(&file.rel_path, &config.project.source_roots);
        let package = stripped
            .rsplit_once('/')
            .map_or("", |(dir, _)| dir)
            .to_owned();
        let text = svelo_flow_common::project_files::read_repo_file(
            root,
            Path::new(&file.rel_path),
            SOURCE_LIMIT,
        )
        .map_err(|error| error.to_string())
        .and_then(|bytes| String::from_utf8(bytes).map_err(|error| error.to_string()));
        let parsed = text.and_then(|text| {
            crate::rust_parse::parse_file(&text)
                .map(|syntax| (syntax, text))
                .map_err(|error| error.to_string())
        });
        let (syntax, text) = match parsed {
            Ok(parsed) => parsed,
            Err(error) => {
                report.diagnostics.push(format!("{stripped}: {error}"));
                let marker = new_class(&stripped, &package, UNKNOWN_TYPES, "unknown", 1, None);
                report.classes.push(marker);
                continue;
            }
        };
        let parsed = &mut collected.parsed;
        parsed
            .stripped
            .insert(file.rel_path.clone(), stripped.clone());
        parsed
            .syntax
            .insert(file.rel_path.clone(), (text.clone(), syntax));
        collected.sources.push(crate::rust_scip::Source {
            rel_path: file.rel_path.clone(),
            stripped,
            text,
        });
    }
    let excluded = RustTestModGraph::excluded_files(&known, &collected.parsed);
    for idx in 0..collected.sources.len() {
        if !excluded.contains(&normalize_rel(&collected.sources[idx].rel_path)) {
            collected.measure_source(idx, report);
        }
    }
    collected
}

pub(crate) fn build_call_loops(
    site_loops: Vec<RustLoopSite>,
    calls: &[svelo_core::MethodCall],
) -> Vec<CallLoopSite> {
    let resolved: HashMap<(&str, &str, u32, u32), Option<String>> = calls
        .iter()
        .filter_map(|call| {
            let from = call.from_method.as_deref()?;
            Some((
                (from, call.file.as_str(), call.line, call.column),
                call.to_method.clone(),
            ))
        })
        .collect();
    site_loops
        .into_iter()
        .map(|site| {
            let to_method = resolved
                .get(&(
                    site.from_method.as_str(),
                    site.file.as_str(),
                    site.line,
                    site.column,
                ))
                .cloned()
                .flatten();
            CallLoopSite {
                from_method: site.from_method,
                to_method,
                file: site.file,
                line: site.line,
                loop_depth: site.loop_depth,
            }
        })
        .collect()
}

/// `analyzer` is the rust-analyzer executable once the repository is trusted.
pub(crate) fn analyze_with(root: &Path, config: &Config, analyzer: Option<&OsStr>) -> CallAnalysis {
    let mut report = CallAnalysis {
        java_release: 0,
        ..Default::default()
    };
    let files = match svelo_extract::walk_files(root, config) {
        Ok(files) => files,
        Err(error) => {
            report.status = "unavailable".into();
            report.diagnostics.push(error.to_string());
            return report;
        }
    };
    let collected = collect(root, config, &files, &mut report);
    if report.files == 0 {
        return report;
    }
    let mut backend = "syn";
    let mut version = None;
    let mut notes = vec![LIMITATION.to_string()];
    let index = match analyzer {
        None => {
            notes.push(UNTRUSTED.into());
            None
        }
        Some(executable) => match crate::rust_scip::index(root, executable, &collected.sources) {
            Ok(index) => {
                report.calls = crate::rust_scip::resolve(
                    &index,
                    &report,
                    &collected.sources,
                    &collected.sites,
                );
                backend = "syn + rust-analyzer scip";
                version = Some(index.version.clone());
                notes.extend(index.notes(RESOLVED));
                Some(index)
            }
            Err(error) => {
                notes.push(format!("rust-analyzer: {error}"));
                None
            }
        },
    };
    let parsed = &collected.parsed;
    crate::rust_types::supertypes(&mut report, parsed, &collected.types.traits, index.as_ref());
    let type_uses = index.as_ref().map_or_else(Vec::new, |index| {
        crate::rust_types::type_uses(index, &report, parsed, &collected.types.regions)
    });
    report.status = "partial".into();
    report.diagnostics.extend(notes.iter().cloned());
    report.analyzers.push(CallAnalyzer {
        language: "rust".into(),
        backend: backend.into(),
        status: "partial".into(),
        files: report.files,
        version,
        project: None,
        diagnostics: notes,
    });
    let mut details = SemanticDetails {
        enumeration_complete: Some(false),
        method_metrics: collected.metrics,
        type_uses,
        method_loops: collected.method_loops,
        call_loops: build_call_loops(collected.site_loops, &report.calls),
        ..Default::default()
    };
    crate::loop_normalize::normalize_loops(&mut details);
    report.details = Some(details);
    report
}

/// Rust-specific dead-code exclusions extracted from syntax (`impl Trait for Type`,
/// `#[serde(...)]` hooks, `#[cfg(test)]` modules, and `#[cfg(...)]`-gated items/files).
#[derive(Default)]
pub(crate) struct RustDeadCodeExclusions {
    pub(crate) scanned: bool,
    pub(crate) handler_symbols: BTreeSet<String>,
    pub(crate) structural_sites: BTreeSet<(String, u32)>,
    pub(crate) excluded_sites: BTreeSet<(String, u32)>,
    pub(crate) excluded_files: BTreeSet<String>,
    pub(crate) file_scoped_symbols: BTreeSet<(String, String)>,
}

/// Collect Rust-specific dead-code exclusions (`impl Trait for Type` methods,
/// `#[serde(...)]` hooks, `#[cfg(test)]` modules, and `#[cfg(...)]`-gated items/files).
pub(crate) fn collect_rust_dead_code_exclusions(
    root: &Path,
    config: &Config,
) -> RustDeadCodeExclusions {
    let mut out = RustDeadCodeExclusions::default();
    let Ok(files) = svelo_extract::walk_files(root, config) else {
        return out;
    };
    let rust_files: Vec<&svelo_extract::SourceFile> =
        files.iter().filter(|f| f.lang == Lang::Rust).collect();
    if rust_files.is_empty() {
        return out;
    }
    out.scanned = true;
    let known: std::collections::HashSet<String> = rust_files
        .iter()
        .map(|f| normalize_rel(&f.rel_path))
        .collect();
    let mut scanner = RustExclusionScanner {
        root,
        source_roots: &config.project.source_roots,
        known,
        mod_children: HashMap::new(),
        gated_files: BTreeSet::new(),
        out: &mut out,
    };
    for file in rust_files {
        scanner.scan_file(&file.rel_path);
    }
    scanner.propagate_gated_files();
    out
}

struct RustExclusionScanner<'a> {
    root: &'a Path,
    source_roots: &'a [String],
    known: std::collections::HashSet<String>,
    mod_children: HashMap<String, Vec<String>>,
    gated_files: BTreeSet<String>,
    out: &'a mut RustDeadCodeExclusions,
}

impl RustExclusionScanner<'_> {
    fn scan_file(&mut self, rel_path: &str) {
        let Ok(bytes) = svelo_flow_common::project_files::read_repo_file(
            self.root,
            Path::new(rel_path),
            SOURCE_LIMIT,
        ) else {
            return;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return;
        };
        let Ok(syntax) = crate::rust_parse::parse_file(&text) else {
            return;
        };
        let norm_rel = normalize_rel(rel_path);
        let stripped = normalize_rel(&strip_root(rel_path, self.source_roots));
        if has_conditional_cfg(&syntax.attrs) {
            self.gated_files.insert(norm_rel.clone());
        }
        let mut local_fns = std::collections::HashSet::new();
        let mut imports = HashMap::new();
        Self::index_file_scope(&syntax.items, &mut local_fns, &mut imports);
        let mut mod_stack = Vec::new();
        let ctx = FileScanCtx {
            rel: &norm_rel,
            stripped: &stripped,
            local_fns: &local_fns,
            imports: &imports,
        };
        self.scan_items(&syntax.items, &ctx, &mut mod_stack, false);
    }

    fn index_file_scope(
        items: &[Item],
        local_fns: &mut std::collections::HashSet<String>,
        imports: &mut HashMap<String, Vec<String>>,
    ) {
        for item in items {
            match item {
                Item::Fn(func) => {
                    local_fns.insert(func.sig.ident.to_string());
                }
                Item::Use(node) => {
                    let mut prefix = Vec::new();
                    Self::collect_use_tree(&node.tree, &mut prefix, imports);
                }
                Item::Mod(node) => {
                    if let Some((_, inner)) = &node.content {
                        Self::index_file_scope(inner, local_fns, imports);
                    }
                }
                _ => {}
            }
        }
    }

    fn collect_use_tree(
        tree: &syn::UseTree,
        prefix: &mut Vec<String>,
        imports: &mut HashMap<String, Vec<String>>,
    ) {
        match tree {
            syn::UseTree::Path(node) => {
                prefix.push(node.ident.to_string());
                Self::collect_use_tree(&node.tree, prefix, imports);
                prefix.pop();
            }
            syn::UseTree::Name(node) => {
                let mut full = prefix.clone();
                let name = node.ident.to_string();
                full.push(name.clone());
                imports.insert(name, full);
            }
            syn::UseTree::Rename(node) => {
                let mut full = prefix.clone();
                full.push(node.ident.to_string());
                imports.insert(node.rename.to_string(), full);
            }
            syn::UseTree::Group(group) => {
                for inner in &group.items {
                    Self::collect_use_tree(inner, prefix, imports);
                }
            }
            syn::UseTree::Glob(_) => {}
        }
    }

    fn add_excluded_site(&mut self, ctx: &FileScanCtx<'_>, line: u32) {
        if line == 0 {
            return;
        }
        self.out.excluded_sites.insert((ctx.rel.to_owned(), line));
        if ctx.stripped != ctx.rel {
            self.out
                .excluded_sites
                .insert((ctx.stripped.to_owned(), line));
        }
    }

    fn add_structural_site(&mut self, ctx: &FileScanCtx<'_>, line: u32) {
        if line == 0 {
            return;
        }
        self.out.structural_sites.insert((ctx.rel.to_owned(), line));
        if ctx.stripped != ctx.rel {
            self.out
                .structural_sites
                .insert((ctx.stripped.to_owned(), line));
        }
    }

    fn scan_items(
        &mut self,
        items: &[Item],
        ctx: &FileScanCtx<'_>,
        mod_stack: &mut Vec<String>,
        in_cfg: bool,
    ) {
        for item in items {
            match item {
                Item::Fn(func) => {
                    if in_cfg || has_conditional_cfg(&func.attrs) {
                        self.add_excluded_site(ctx, func.sig.span().start().line as u32);
                    }
                }
                Item::Struct(node) => self.scan_struct(node, ctx, in_cfg),
                Item::Enum(node) => self.scan_enum(node, ctx, in_cfg),
                Item::Union(node) => {
                    if in_cfg || has_conditional_cfg(&node.attrs) {
                        self.add_excluded_site(ctx, node.span().start().line as u32);
                    }
                }
                Item::Trait(node) => self.scan_trait(node, ctx, in_cfg),
                Item::Impl(node) => self.scan_impl(node, ctx, in_cfg),
                Item::Mod(node) => self.scan_mod(node, ctx, mod_stack, in_cfg),
                _ => {}
            }
        }
    }

    fn scan_struct(&mut self, node: &syn::ItemStruct, ctx: &FileScanCtx<'_>, in_cfg: bool) {
        if in_cfg || has_conditional_cfg(&node.attrs) {
            self.add_excluded_site(ctx, node.span().start().line as u32);
        }
        self.record_serde_attrs(&node.attrs, ctx);
        for field in &node.fields {
            self.record_serde_attrs(&field.attrs, ctx);
        }
    }

    fn scan_enum(&mut self, node: &syn::ItemEnum, ctx: &FileScanCtx<'_>, in_cfg: bool) {
        if in_cfg || has_conditional_cfg(&node.attrs) {
            self.add_excluded_site(ctx, node.span().start().line as u32);
        }
        self.record_serde_attrs(&node.attrs, ctx);
        for variant in &node.variants {
            self.record_serde_attrs(&variant.attrs, ctx);
            for field in &variant.fields {
                self.record_serde_attrs(&field.attrs, ctx);
            }
        }
    }

    fn scan_trait(&mut self, node: &syn::ItemTrait, ctx: &FileScanCtx<'_>, in_cfg: bool) {
        let trait_cfg = in_cfg || has_conditional_cfg(&node.attrs);
        if trait_cfg {
            self.add_excluded_site(ctx, node.span().start().line as u32);
        }
        for member in &node.items {
            if let TraitItem::Fn(func) = member
                && func.default.is_some()
                && (trait_cfg || has_conditional_cfg(&func.attrs))
            {
                self.add_excluded_site(ctx, func.sig.span().start().line as u32);
            }
        }
    }

    fn scan_impl(&mut self, node: &syn::ItemImpl, ctx: &FileScanCtx<'_>, in_cfg: bool) {
        let impl_cfg = in_cfg || has_conditional_cfg(&node.attrs);
        let is_trait = node.trait_.is_some();
        for member in &node.items {
            if let ImplItem::Fn(func) = member {
                let line = func.sig.span().start().line as u32;
                if impl_cfg || has_conditional_cfg(&func.attrs) {
                    self.add_excluded_site(ctx, line);
                } else if is_trait {
                    self.add_structural_site(ctx, line);
                }
            }
        }
    }

    fn scan_mod(
        &mut self,
        node: &syn::ItemMod,
        ctx: &FileScanCtx<'_>,
        mod_stack: &mut Vec<String>,
        in_cfg: bool,
    ) {
        let mod_cfg = in_cfg || has_conditional_cfg(&node.attrs);
        if let Some((_, inner)) = &node.content {
            mod_stack.push(node.ident.to_string());
            self.scan_items(inner, ctx, mod_stack, mod_cfg);
            mod_stack.pop();
            return;
        }
        if let Some(child) = Self::resolve_out_of_line_mod(&self.known, ctx.rel, mod_stack, node) {
            self.mod_children
                .entry(ctx.rel.to_owned())
                .or_default()
                .push(child.clone());
            if mod_cfg {
                self.gated_files.insert(child);
            }
        }
    }

    fn resolve_out_of_line_mod(
        known: &HashSet<String>,
        parent_rel: &str,
        mod_stack: &[String],
        node: &syn::ItemMod,
    ) -> Option<String> {
        let (dir, filename) = parent_rel.rsplit_once('/').unwrap_or(("", parent_rel));
        let stem = filename.strip_suffix(".rs").unwrap_or(filename);
        let mut base = if dir.is_empty() {
            String::new()
        } else {
            dir.to_owned()
        };
        if !matches!(filename, "lib.rs" | "main.rs" | "mod.rs") {
            base = join_rel_path(&base, stem);
        }
        for seg in mod_stack {
            base = join_rel_path(&base, seg);
        }
        if let Some(explicit) = path_attr_value(&node.attrs) {
            let from_dir = join_rel_path(dir, &explicit);
            if known.contains(&from_dir) {
                return Some(from_dir);
            }
            let from_base = join_rel_path(&base, &explicit);
            return known.contains(&from_base).then_some(from_base);
        }
        let mod_name = node.ident.to_string();
        let file_cand = join_rel_path(&base, &format!("{mod_name}.rs"));
        if known.contains(&file_cand) {
            return Some(file_cand);
        }
        let dir_cand = join_rel_path(&base, &format!("{mod_name}/mod.rs"));
        known.contains(&dir_cand).then_some(dir_cand)
    }

    fn propagate_gated_files(&mut self) {
        let mut queue: std::collections::VecDeque<String> =
            self.gated_files.iter().cloned().collect();
        while let Some(file) = queue.pop_front() {
            if let Some(children) = self.mod_children.get(&file) {
                for child in children {
                    if self.gated_files.insert(child.clone()) {
                        queue.push_back(child.clone());
                    }
                }
            }
        }
        for file in &self.gated_files {
            self.out.excluded_files.insert(file.clone());
            let stripped = normalize_rel(&strip_root(file, self.source_roots));
            if &stripped != file {
                self.out.excluded_files.insert(stripped);
            }
        }
    }

    fn record_serde_attrs(&mut self, attrs: &[Attribute], ctx: &FileScanCtx<'_>) {
        for attr in attrs {
            if attr.path().is_ident("serde") {
                self.record_serde_attr_args(attr, ctx);
            } else if attr.path().is_ident("cfg_attr") {
                self.record_cfg_attr_serde(attr, ctx);
            }
        }
    }

    fn record_serde_attr_args(&mut self, attr: &Attribute, ctx: &FileScanCtx<'_>) {
        let Ok(metas) =
            attr.parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
        else {
            return;
        };
        for meta in &metas {
            self.record_serde_meta(meta, ctx);
        }
    }

    fn record_cfg_attr_serde(&mut self, attr: &Attribute, ctx: &FileScanCtx<'_>) {
        let Ok(metas) =
            attr.parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
        else {
            return;
        };
        for meta in metas.iter().skip(1) {
            let syn::Meta::List(list) = meta else {
                continue;
            };
            if !list.path.is_ident("serde") {
                continue;
            }
            if let Ok(inner) =
                list.parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
            {
                for item in &inner {
                    self.record_serde_meta(item, ctx);
                }
            }
        }
    }

    fn record_serde_meta(&mut self, meta: &syn::Meta, ctx: &FileScanCtx<'_>) {
        let syn::Meta::NameValue(nv) = meta else {
            return;
        };
        let Some(raw) = meta_lit_str(&nv.value) else {
            return;
        };
        let Some(ident) = nv.path.get_ident() else {
            return;
        };
        match ident.to_string().as_str() {
            "default"
            | "skip_serializing_if"
            | "serialize_with"
            | "deserialize_with"
            | "getter" => {
                self.record_serde_fn_path(&raw, ctx);
            }
            "with" => {
                let trimmed = raw.trim().trim_end_matches("::");
                if !trimmed.is_empty() {
                    self.record_serde_fn_path(&format!("{trimmed}::serialize"), ctx);
                    self.record_serde_fn_path(&format!("{trimmed}::deserialize"), ctx);
                }
            }
            _ => {}
        }
    }

    fn record_serde_fn_path(&mut self, raw: &str, ctx: &FileScanCtx<'_>) {
        let trimmed = raw.trim().trim_start_matches("::");
        if trimmed.is_empty() || is_stdlib_serde_path(trimmed) {
            return;
        }
        let segments: Vec<&str> = trimmed
            .split("::")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if segments.len() == 1 {
            let name = segments[0];
            if !ctx.local_fns.contains(name)
                && let Some(imported) = ctx.imports.get(name)
                && imported.len() >= 2
            {
                let normalized = strip_rust_path_roots(imported).join(".");
                if normalized.contains('.') {
                    self.out.handler_symbols.insert(normalized);
                    return;
                }
            }
            self.out
                .file_scoped_symbols
                .insert((ctx.rel.to_owned(), name.to_owned()));
            if ctx.stripped != ctx.rel {
                self.out
                    .file_scoped_symbols
                    .insert((ctx.stripped.to_owned(), name.to_owned()));
            }
            return;
        }
        let owned: Vec<String> = segments.into_iter().map(str::to_owned).collect();
        let trimmed_segs = strip_rust_path_roots(&owned);
        if trimmed_segs.len() == 1 {
            self.out
                .file_scoped_symbols
                .insert((ctx.rel.to_owned(), trimmed_segs[0].to_owned()));
            if ctx.stripped != ctx.rel {
                self.out
                    .file_scoped_symbols
                    .insert((ctx.stripped.to_owned(), trimmed_segs[0].to_owned()));
            }
        } else if trimmed_segs.len() >= 2 {
            self.out.handler_symbols.insert(trimmed_segs.join("."));
        }
    }
}

struct FileScanCtx<'a> {
    rel: &'a str,
    stripped: &'a str,
    local_fns: &'a std::collections::HashSet<String>,
    imports: &'a HashMap<String, Vec<String>>,
}

fn normalize_rel(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches("./").to_owned()
}

fn join_rel_path(base: &str, rel: &str) -> String {
    let norm = rel.replace('\\', "/");
    let mut parts: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    for seg in norm.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn meta_lit_str(expr: &Expr) -> Option<String> {
    if let Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(s),
        ..
    }) = expr
    {
        Some(s.value())
    } else {
        None
    }
}

fn path_attr_value(attrs: &[Attribute]) -> Option<String> {
    attrs.iter().find_map(|attr| {
        if !attr.path().is_ident("path") {
            return None;
        }
        let syn::Meta::NameValue(nv) = &attr.meta else {
            return None;
        };
        meta_lit_str(&nv.value)
    })
}

fn strip_rust_path_roots(segments: &[String]) -> Vec<&str> {
    let mut start = 0;
    while start < segments.len() && matches!(segments[start].as_str(), "crate" | "self" | "super") {
        start += 1;
    }
    segments[start..].iter().map(String::as_str).collect()
}

fn is_stdlib_serde_path(path: &str) -> bool {
    matches!(
        path,
        "Option::is_none"
            | "Vec::is_empty"
            | "String::is_empty"
            | "BTreeMap::is_empty"
            | "BTreeSet::is_empty"
            | "HashMap::is_empty"
            | "HashSet::is_empty"
    ) || path.starts_with("std::")
        || path.starts_with("core::")
        || path.starts_with("alloc::")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compound_cfg_test_and_inner_cfg_test_are_skipped_while_not_test_stays() {
        let report = analyze(
            r#"
#[cfg(all(test, unix))]
mod unix_tests {
    fn unix_only_test() {}
}
#[cfg(not(test))]
fn prod_only() {}
"#,
        );
        let names: Vec<_> = report.methods.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["prod_only"]);

        let inner = analyze("#![cfg(test)]\nfn whole_file_test_helper() {}\n");
        assert!(
            inner.methods.is_empty(),
            "inner #![cfg(test)] file should have no measured methods: {:?}",
            inner.methods
        );
    }

    fn analyze(source: &str) -> CallAnalysis {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), source).unwrap();
        analyze_with(dir.path(), &Config::default(), None)
    }
    fn complexity(report: &CallAnalysis, name: &str) -> (u32, u32, u32) {
        let method = report.methods.iter().find(|m| m.name == name).unwrap();
        let measured = method.complexity.as_ref().unwrap();
        let raw = report.details.as_ref().unwrap().method_metrics.iter();
        let cognitive = raw
            .clone()
            .find(|m| m.method_id == method.id)
            .unwrap()
            .cognitive;
        (measured.cyclomatic, measured.max_nesting, cognitive)
    }

    #[test]
    fn counts_follow_the_shared_rules() {
        let report = analyze(
            r#"
fn plain() -> u32 { 1 }
fn branches(a: bool, b: bool) -> u32 {
    if a {
        if b { 1 } else { 2 }
    } else if b {
        3
    } else {
        4
    }
}
fn logic(a: bool, b: bool, c: bool) -> bool { a && b || c }
fn arms(x: u32) -> u32 {
    match x {
        0 => 1,
        n if n > 5 => 2,
        _ => 3,
    }
}
fn early(x: Option<u32>) -> Result<u32, ()> {
    let Some(y) = x else { return Err(()); };
    let z = "1".parse::<u32>().map_err(|_| ())?;
    Ok(y + z)
}
fn looped() { for _ in 0..2 { while true { loop { break; } } } }
fn closure(v: Vec<u32>) -> Vec<u32> { v.into_iter().map(|x| if x > 1 { x } else { 0 }).collect() }
fn in_macro(a: bool) { assert!(a && !a); }
"#,
        );
        assert_eq!(complexity(&report, "plain"), (1, 0, 0));
        // if, nested if, else-if: 1 + 2(nested) + 1(inner else) + 1(ladder) + 1(else).
        assert_eq!(complexity(&report, "branches"), (4, 2, 6));
        assert_eq!(complexity(&report, "logic"), (3, 0, 2));
        // Two counted arms and one guard; the final `_` does not count.
        assert_eq!(complexity(&report, "arms"), (4, 1, 1));
        // `let else` and `?` are decisions; only `let else` is cognitive.
        assert_eq!(complexity(&report, "early"), (3, 1, 1));
        assert_eq!(complexity(&report, "looped"), (4, 3, 6));
        // The closure's `if` sits one level deeper: 1 + 1(depth) + 1(else).
        assert_eq!(complexity(&report, "closure"), (2, 2, 3));
        assert_eq!(complexity(&report, "in_macro"), (2, 0, 1));
    }

    #[test]
    fn declarations_and_scopes_map_to_classes_and_methods() {
        let report = analyze(
            r#"
pub struct Thing;
impl Thing { pub fn new() -> Self { Self } fn get(&self) -> u32 { fn nested() { if true {} } 1 } }
trait Named { fn name(&self) -> String { String::new() } fn required(&self); }
mod inner { pub fn helper() {} }
fn free() {}
#[cfg(test)]
mod tests { fn ignored() {} }
#[test]
fn also_ignored() {}
"#,
        );
        let mut methods: Vec<_> = report.methods.iter().map(|m| m.name.as_str()).collect();
        methods.sort();
        assert_eq!(methods, ["free", "get", "helper", "name", "new"]);
        assert_eq!(
            complexity(&report, "get"),
            (1, 0, 0),
            "nested fn is its own scope"
        );
        let get = report.methods.iter().find(|m| m.name == "get").unwrap();
        assert!(!get.is_static);
        assert_eq!(report.status, "partial");
        assert_eq!(report.analyzers[0].backend, "syn");
        assert!(report.calls.is_empty());
        assert_eq!(
            report.details.as_ref().unwrap().enumeration_complete,
            Some(false)
        );
        let classes: BTreeSet<_> = report.classes.iter().map(|c| c.name.as_str()).collect();
        assert!(classes.is_superset(&BTreeSet::from(["Thing", "Named", "inner", "(module)"])));
    }

    #[test]
    fn code_metrics_report_complexity_and_leave_call_metrics_unmeasured() {
        let report = analyze(
            "pub struct Thing;\nimpl Thing {\n    pub fn a(&self, x: bool) -> u32 { if x { 1 } else { 2 } }\n    pub fn b(&self) -> u32 { 3 }\n}\n",
        );
        let metrics = crate::code_metrics::code_metrics(&report);
        let class = metrics
            .classes
            .iter()
            .find(|class| class.class_id.ends_with("::Thing"))
            .unwrap();
        assert_eq!(class.wmc.value, Some(3));
        assert_eq!(class.cbo.value, None, "calls are not resolved");
        assert_eq!(class.rfc.value, None, "calls are not resolved");
        assert_eq!(class.dit.value, None);
        let method = metrics
            .methods
            .iter()
            .find(|method| method.method_id.contains("#a@"))
            .unwrap();
        assert_eq!(method.cognitive, Some(2));
        assert!(method.halstead.is_some());
        assert!(method.maintainability_index.is_some());
    }

    #[test]
    fn invalid_syntax_is_reported_and_other_files_still_count() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bad.rs"), "fn broken(").unwrap();
        std::fs::write(dir.path().join("good.rs"), "fn fine() {}").unwrap();
        let report = analyze_rust_calls(dir.path(), &Config::default());
        assert_eq!(report.methods.len(), 1);
        assert!(report.diagnostics.iter().any(|d| d.starts_with("bad.rs:")));
    }

    #[test]
    fn projects_without_rust_are_not_applicable() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.ts"), "export const a = 1;").unwrap();
        assert_eq!(
            analyze_rust_calls(dir.path(), &Config::default()).status,
            "not_applicable"
        );
    }

    /// A crate whose `build.rs` would leave a marker file if it ever ran.
    fn cargo_project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("BUILD_RS_RAN");
        let files = [
            (
                "Cargo.toml",
                "[package]\nname = \"shopcrate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n".to_string(),
            ),
            (
                "build.rs",
                format!("fn main() {{ std::fs::write({:?}, \"x\").unwrap(); }}\n", marker),
            ),
            (
                "src/lib.rs",
                "mod shop;\npub struct Cart { items: Vec<u32> }\nimpl Cart {\n    pub fn new() -> Self { Cart { items: Vec::new() } }\n    pub fn add(&mut self, n: u32) { self.items.push(n); shop::audit(n); }\n}\npub fn checkout() -> usize { let mut c = Cart::new(); c.add(2); c.items.len() }\n".to_string(),
            ),
            ("src/shop.rs", "pub fn audit(n: u32) { let _ = n; }\n".to_string()),
        ];
        for (path, content) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    #[test]
    fn rust_analyzer_resolves_calls_without_running_build_scripts() {
        let dir = cargo_project();
        let report = analyze_with(
            dir.path(),
            &Config::default(),
            Some(std::ffi::OsStr::new("rust-analyzer")),
        );
        assert!(
            !dir.path().join("BUILD_RS_RAN").exists(),
            "build.rs must never run"
        );
        let call = |from: &str, label: &str| {
            report
                .calls
                .iter()
                .find(|call| {
                    call.from_method
                        .as_deref()
                        .is_some_and(|m| m.contains(&format!("#{from}@")))
                        && call.target_label == label
                })
                .unwrap_or_else(|| {
                    panic!(
                        "no call {from} -> {label}: {:?} {:?}",
                        report.calls, report.diagnostics
                    )
                })
        };
        let new = call("checkout", "Cart::new");
        assert_eq!(
            (new.resolution.as_str(), new.dispatch.as_str()),
            ("project", "static")
        );
        assert!(
            new.to_method
                .as_deref()
                .is_some_and(|m| m.contains("#new@"))
        );
        // A method call needs the receiver's type: rust-analyzer supplies it.
        let add = call("checkout", "add");
        assert_eq!(
            (add.resolution.as_str(), add.dispatch.as_str()),
            ("project", "instance")
        );
        assert!(
            add.to_method
                .as_deref()
                .is_some_and(|m| m.contains("::Cart#add@"))
        );
        let audit = call("add", "shop::audit");
        assert!(
            audit
                .to_method
                .as_deref()
                .is_some_and(|m| m.contains("shop.rs::(module)#audit@"))
        );
        assert_eq!(call("add", "push").resolution, "external");
        let analyzer = &report.analyzers[0];
        assert!(analyzer.backend.contains("rust-analyzer"), "{analyzer:?}");
        assert!(analyzer.version.is_some());
        assert_eq!(analyzer.status, "partial");
    }

    #[test]
    fn without_trust_calls_stay_unresolved_with_a_hint() {
        let dir = cargo_project();
        let report = analyze_with(dir.path(), &Config::default(), None);
        assert!(report.calls.is_empty());
        assert!(!report.methods.is_empty());
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.contains("SVELO_TRUST_PROJECT_COMPILER")),
            "{:?}",
            report.diagnostics
        );
    }

    #[test]
    fn a_missing_rust_analyzer_keeps_the_syntax_report() {
        let dir = cargo_project();
        let report = analyze_with(
            dir.path(),
            &Config::default(),
            Some(std::ffi::OsStr::new("/nonexistent/rust-analyzer")),
        );
        assert!(report.calls.is_empty());
        assert!(!report.methods.is_empty(), "syntax measurements survive");
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.contains("rust-analyzer")),
            "{:?}",
            report.diagnostics
        );
    }
}
