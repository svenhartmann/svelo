//! Call-graph dead-code screening (ADR 0035, R4).
//!
//! Identifies statically unreferenced project methods and types from
//! [`CallAnalysis`] while conservatively excluding configured entry points,
//! `main` / constructors / tests, supertype/interface overrides, and externally
//! supplied HTTP route and domain event handlers. Results are screening signals,
//! never proof of dead code.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use svelo_core::{
    CallAnalysis, CallClass, CallMethod, DEEP_ANALYSIS_SCHEMA_VERSION, DeadCodeLanguageCoverage,
    DeadCodeReport, Excludes, SveloError, SymbolExposure, UnreferencedSymbol,
};

const REFLECTION_DISCLAIMER: &str = "Static call-graph screening cannot rule out callers invoked via reflection, dependency injection (DI), dynamic dispatch, serialization hooks, or external runtime wiring; treat results as screening candidates, not proof of dead code.";
const SYNTAX_ONLY_RUST_REASON: &str = "Syntax-only Rust analysis (`syn`) does not resolve calls; set SVELO_TRUST_PROJECT_COMPILER=1 with rust-analyzer installed to enable dead-code screening.";

/// External/framework entry points discovered outside the static call graph
/// (for example HTTP/UI-flow route handlers and domain/integration event handlers).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeadCodeEntryPoints {
    /// `(normalized_file, line)` declaration sites of known route/event handlers.
    pub handler_sites: BTreeSet<(String, u32)>,
    /// Handler symbol names such as `OrdersController.List`, `api.list_orders`,
    /// or `OrderPaidHandler`.
    pub handler_symbols: BTreeSet<String>,
    /// `(normalized_file, line)` declaration sites excluded structurally
    /// (for example Rust `impl Trait for Type` methods) without marking an
    /// unreferenced owning type alive.
    pub structural_sites: BTreeSet<(String, u32)>,
    /// `(normalized_file, line)` declaration sites excluded unconditionally
    /// (for example `#[cfg(...)]`-gated items).
    pub excluded_sites: BTreeSet<(String, u32)>,
    /// Normalized file paths wholly excluded (for example `#[cfg(...)]` or
    /// `#[cfg(test)]`-gated Rust module files).
    pub excluded_files: BTreeSet<String>,
    /// `(normalized_file, symbol_name)` hooks scoped to their declaring file
    /// (for example bare `#[serde(default = "fn_name")]` helpers).
    pub file_scoped_symbols: BTreeSet<(String, String)>,
    /// True when Rust AST scanning populated `structural_sites` so inherent
    /// methods on structs implementing external traits are not masked.
    pub rust_ast_scanned: bool,
}

impl DeadCodeEntryPoints {
    /// Register a handler declaration site (`file:line`).
    pub fn add_site(&mut self, file: impl AsRef<str>, line: u32) {
        let norm = normalize_path(file.as_ref());
        if !norm.is_empty() && line > 0 {
            self.handler_sites.insert((norm, line));
        }
    }

    /// Register a handler symbol name (`Class.method`, `module.fn`, or `HandlerClass`).
    pub fn add_symbol(&mut self, symbol: impl AsRef<str>) {
        let trimmed = symbol.as_ref().trim();
        if !trimmed.is_empty() {
            self.handler_symbols.insert(trimmed.to_owned());
        }
    }

    /// Register a structural method exclusion site (`file:line`, e.g. trait impl method).
    pub fn add_structural_site(&mut self, file: impl AsRef<str>, line: u32) {
        let norm = normalize_path(file.as_ref());
        if !norm.is_empty() && line > 0 {
            self.structural_sites.insert((norm, line));
        }
    }

    /// Register an excluded declaration site (`file:line`, e.g. `#[cfg(...)]`-gated item).
    pub fn add_excluded_site(&mut self, file: impl AsRef<str>, line: u32) {
        let norm = normalize_path(file.as_ref());
        if !norm.is_empty() && line > 0 {
            self.excluded_sites.insert((norm, line));
        }
    }

    /// Register a wholly excluded source file path.
    pub fn add_excluded_file(&mut self, file: impl AsRef<str>) {
        let norm = normalize_path(file.as_ref());
        if !norm.is_empty() {
            self.excluded_files.insert(norm);
        }
    }

    /// Register a file-scoped hook symbol (`(file, fn_name)`).
    pub fn add_file_scoped_symbol(&mut self, file: impl AsRef<str>, name: impl AsRef<str>) {
        let norm = normalize_path(file.as_ref());
        let trimmed = name.as_ref().trim();
        if !norm.is_empty() && !trimmed.is_empty() {
            self.file_scoped_symbols.insert((norm, trimmed.to_owned()));
        }
    }

    /// True when no entry points or exclusions were provided.
    pub fn is_empty(&self) -> bool {
        self.handler_sites.is_empty()
            && self.handler_symbols.is_empty()
            && self.structural_sites.is_empty()
            && self.excluded_sites.is_empty()
            && self.excluded_files.is_empty()
            && self.file_scoped_symbols.is_empty()
    }

    fn matches_class(&self, class: &CallClass, norm_file: &str) -> bool {
        if self.excluded_files.contains(norm_file)
            || self
                .excluded_sites
                .contains(&(norm_file.to_owned(), class.line))
            || self
                .handler_sites
                .contains(&(norm_file.to_owned(), class.line))
        {
            return true;
        }
        self.matches_handler_class_symbol(class)
    }

    fn matches_handler_class_symbol(&self, class: &CallClass) -> bool {
        let short = short_type_name(&class.name);
        let stripped_id = strip_lang_prefix(&class.id);
        self.handler_symbols.iter().any(|sym| {
            let class_part = split_symbol(sym).map_or(sym.as_str(), |(cls, _)| cls);
            class_part == class.id
                || class_part == stripped_id
                || class_part == class.name
                || class_part == short
        })
    }

    fn matches_exact_class_symbol(&self, class: &CallClass) -> bool {
        let short = short_type_name(&class.name);
        let stripped_id = strip_lang_prefix(&class.id);
        self.handler_symbols.iter().any(|sym| {
            split_symbol(sym).is_none()
                && (sym == &class.id || sym == stripped_id || sym == &class.name || sym == short)
        })
    }

    fn matches_structural_method(&self, method: &CallMethod, norm_file: &str) -> bool {
        self.excluded_files.contains(norm_file)
            || self
                .structural_sites
                .contains(&(norm_file.to_owned(), method.line))
            || self
                .excluded_sites
                .contains(&(norm_file.to_owned(), method.line))
    }

    fn matches_method(
        &self,
        method: &CallMethod,
        owner: Option<&CallClass>,
        norm_file: &str,
    ) -> bool {
        if self
            .handler_sites
            .contains(&(norm_file.to_owned(), method.line))
            || self
                .file_scoped_symbols
                .contains(&(norm_file.to_owned(), method.name.clone()))
        {
            return true;
        }
        if self.handler_symbols.contains(&method.id)
            || self.handler_symbols.contains(strip_lang_prefix(&method.id))
        {
            return true;
        }
        if self.matches_qualified_method(method, owner, norm_file) {
            return true;
        }
        owner.is_some_and(|cls| {
            !SymbolRules::is_synthetic_container(cls)
                && (self.matches_exact_class_symbol(cls)
                    || self
                        .handler_sites
                        .contains(&(normalize_path(&cls.file), cls.line)))
                && SymbolRules::is_conventional_handler_method(&method.name)
        })
    }

    fn matches_qualified_method(
        &self,
        method: &CallMethod,
        owner: Option<&CallClass>,
        norm_file: &str,
    ) -> bool {
        let is_container = owner.is_none_or(SymbolRules::is_synthetic_container);
        let owner_name = owner.map(|c| c.name.as_str()).unwrap_or("");
        let owner_short = short_type_name(owner_name);
        self.handler_symbols
            .iter()
            .any(|sym| match split_symbol(sym) {
                Some((prefix, member)) if member == method.name => {
                    if is_container {
                        file_matches_module_prefix(norm_file, prefix)
                            || owner.is_some_and(|c| {
                                c.name != "(module)"
                                    && (prefix == c.name || prefix == short_type_name(&c.name))
                            })
                    } else {
                        prefix == owner_name
                            || prefix == owner_short
                            || owner.is_some_and(|c| prefix == strip_lang_prefix(&c.id))
                    }
                }
                None if sym == &method.name => is_container || self.handler_sites.is_empty(),
                _ => false,
            })
    }
}

/// Collect Rust-specific dead-code exclusions (`impl Trait for Type` methods,
/// `#[serde(...)]` hooks, `#[cfg(test)]` modules, and `#[cfg(...)]`-gated items/files).
pub fn collect_rust_exclusions(
    root: &std::path::Path,
    config: &svelo_core::Config,
    entry_points: &mut DeadCodeEntryPoints,
) {
    // No thread means nothing scanned, which `scanned` already says.
    let found = crate::rust_parse::on_large_stack(|| {
        crate::rust_calls::collect_rust_dead_code_exclusions(root, config)
    })
    .unwrap_or_default();
    if !found.scanned {
        return;
    }
    entry_points.rust_ast_scanned = true;
    for sym in found.handler_symbols {
        entry_points.add_symbol(sym);
    }
    for (file, line) in found.structural_sites {
        entry_points.add_structural_site(file, line);
    }
    for (file, line) in found.excluded_sites {
        entry_points.add_excluded_site(file, line);
    }
    for file in found.excluded_files {
        entry_points.add_excluded_file(file);
    }
    for (file, name) in found.file_scoped_symbols {
        entry_points.add_file_scoped_symbol(file, name);
    }
}

/// Screen a [`CallAnalysis`] for statically unreferenced internal and exported
/// methods and types.
pub fn analyze_dead_code(
    calls: &CallAnalysis,
    entry_point_globs: &[String],
    extra_entry_sites: &DeadCodeEntryPoints,
) -> Result<DeadCodeReport, SveloError> {
    let index = ScreeningIndex::build(calls, entry_point_globs, extra_entry_sites)?;
    Ok(index.screen())
}

struct SupertypeInfo<'a> {
    project_supertypes: Vec<&'a str>,
    has_external_supertype: bool,
    has_empty_rust_trait: bool,
}

#[derive(Default)]
struct ScreeningOutput<'a> {
    internal: Vec<UnreferencedSymbol>,
    exported: Vec<UnreferencedSymbol>,
    excluded_entry_points: u32,
    entry_classes: HashSet<&'a str>,
}

impl ScreeningOutput<'_> {
    fn push(&mut self, sym: UnreferencedSymbol) {
        match sym.exposure {
            SymbolExposure::Internal => self.internal.push(sym),
            SymbolExposure::Exported => self.exported.push(sym),
        }
    }
}

struct ScreeningIndex<'a> {
    calls: &'a CallAnalysis,
    entry_globs: Excludes,
    extra: &'a DeadCodeEntryPoints,
    class_by_id: HashMap<&'a str, &'a CallClass>,
    class_langs: HashMap<&'a str, String>,
    classes_by_short: HashMap<(String, String), Vec<&'a str>>,
    method_names_by_class: HashMap<&'a str, HashSet<&'a str>>,
    referenced_methods: HashSet<&'a str>,
    referenced_classes: HashSet<&'a str>,
}

impl<'a> ScreeningIndex<'a> {
    fn build(
        calls: &'a CallAnalysis,
        entry_point_globs: &[String],
        extra: &'a DeadCodeEntryPoints,
    ) -> Result<Self, SveloError> {
        let entry_globs = Excludes::new(entry_point_globs)?;
        let mut class_by_id = HashMap::with_capacity(calls.classes.len());
        let mut class_langs = HashMap::with_capacity(calls.classes.len());
        let mut classes_by_short: HashMap<(String, String), Vec<&'a str>> = HashMap::new();
        for class in &calls.classes {
            let lang = SymbolRules::infer_class_language(class);
            class_by_id.insert(class.id.as_str(), class);
            classes_by_short
                .entry((lang.clone(), short_type_name(&class.name).to_owned()))
                .or_default()
                .push(class.id.as_str());
            class_langs.insert(class.id.as_str(), lang);
        }
        let mut method_names_by_class: HashMap<&'a str, HashSet<&'a str>> = HashMap::new();
        for method in &calls.methods {
            method_names_by_class
                .entry(method.class_id.as_str())
                .or_default()
                .insert(method.name.as_str());
        }
        let mut index = Self {
            calls,
            entry_globs,
            extra,
            class_by_id,
            class_langs,
            classes_by_short,
            method_names_by_class,
            referenced_methods: HashSet::new(),
            referenced_classes: HashSet::new(),
        };
        index.collect_incoming_refs();
        Ok(index)
    }

    fn collect_incoming_refs(&mut self) {
        let project_methods: HashSet<&str> =
            self.calls.methods.iter().map(|m| m.id.as_str()).collect();
        for call in &self.calls.calls {
            let known_method = call
                .to_method
                .as_deref()
                .is_some_and(|m| project_methods.contains(m));
            let known_class = call
                .to_class
                .as_deref()
                .is_some_and(|c| self.class_by_id.contains_key(c));
            if call.resolution != "project" && !known_method && !known_class {
                continue;
            }
            if let Some(to_method) = call.to_method.as_deref()
                && call.from_method.as_deref() != Some(to_method)
            {
                self.referenced_methods.insert(to_method);
            }
            if let Some(to_class) = call.to_class.as_deref()
                && call.from_class.as_str() != to_class
            {
                self.referenced_classes.insert(to_class);
            }
        }
        self.collect_type_and_supertype_refs();
    }

    fn collect_type_and_supertype_refs(&mut self) {
        if let Some(details) = &self.calls.details {
            for used in &details.type_uses {
                if let Some(to_class) = used.to_class.as_deref()
                    && used.from_class.as_str() != to_class
                {
                    self.referenced_classes.insert(to_class);
                }
            }
            for inh in &details.inheritance {
                if let Some(base) = inh.base_class.as_deref()
                    && inh.class_id.as_str() != base
                    && let Some(lang) = self.class_langs.get(inh.class_id.as_str())
                    && let Some(resolved) = self.resolve_supertype_id(base, lang)
                {
                    self.referenced_classes.insert(resolved);
                }
            }
        }
        for class in &self.calls.classes {
            let lang = self
                .class_langs
                .get(class.id.as_str())
                .map(String::as_str)
                .unwrap_or("unknown");
            for sup in &class.supertypes {
                if let Some(resolved) = self.resolve_supertype_id(sup, lang)
                    && resolved != class.id.as_str()
                {
                    self.referenced_classes.insert(resolved);
                }
            }
        }
    }

    fn resolve_supertype_id(&self, sup: &str, lang: &str) -> Option<&'a str> {
        if sup.starts_with("external:") || sup.starts_with("unresolved:") {
            return None;
        }
        if let Some(cls) = self.class_by_id.get(sup) {
            return Some(cls.id.as_str());
        }
        let stripped = strip_lang_prefix(sup);
        if let Some(cls) = self.class_by_id.get(stripped) {
            return Some(cls.id.as_str());
        }
        let short = short_type_name(stripped);
        let candidates = self
            .classes_by_short
            .get(&(lang.to_owned(), short.to_owned()))?;
        if lang == "rust" {
            let traits: Vec<&'a str> = candidates
                .iter()
                .copied()
                .filter(|id| self.class_by_id.get(id).is_some_and(|c| c.kind == "trait"))
                .collect();
            return (traits.len() == 1).then(|| traits[0]);
        }
        (candidates.len() == 1).then(|| candidates[0])
    }

    fn supertype_info(&self, class: &'a CallClass, lang: &str) -> SupertypeInfo<'a> {
        let mut visited: HashSet<&'a str> = HashSet::from([class.id.as_str()]);
        let mut stack: Vec<&'a CallClass> = vec![class];
        let mut info = SupertypeInfo {
            project_supertypes: Vec::new(),
            has_external_supertype: false,
            has_empty_rust_trait: false,
        };
        while let Some(current) = stack.pop() {
            self.visit_supertypes(current, lang, &mut visited, &mut stack, &mut info);
        }
        info
    }

    fn visit_supertypes(
        &self,
        current: &'a CallClass,
        lang: &str,
        visited: &mut HashSet<&'a str>,
        stack: &mut Vec<&'a CallClass>,
        info: &mut SupertypeInfo<'a>,
    ) {
        for sup in &current.supertypes {
            if SymbolRules::is_universal_root_type(sup) {
                continue;
            }
            match self.resolve_supertype_id(sup, lang) {
                Some(target_id) if visited.insert(target_id) => {
                    info.project_supertypes.push(target_id);
                    if let Some(target_cls) = self.class_by_id.get(target_id) {
                        if lang == "rust"
                            && target_cls.kind == "trait"
                            && !self.method_names_by_class.contains_key(target_id)
                        {
                            info.has_empty_rust_trait = true;
                        }
                        stack.push(target_cls);
                    }
                }
                Some(_) => {}
                None => info.has_external_supertype = true,
            }
        }
    }

    fn is_method_override(&self, method: &CallMethod, owner: &'a CallClass, lang: &str) -> bool {
        if lang == "rust" && self.extra.rust_ast_scanned {
            return false;
        }
        if owner.supertypes.is_empty() || method.is_static {
            return false;
        }
        let info = self.supertype_info(owner, lang);
        let overrides_project = info.project_supertypes.iter().any(|sup_id| {
            self.method_names_by_class
                .get(sup_id)
                .is_some_and(|names| names.contains(method.name.as_str()))
        });
        if overrides_project {
            return true;
        }
        !SymbolRules::is_clearly_private_method(method, lang)
            && (info.has_external_supertype || info.has_empty_rust_trait)
    }

    fn matches_entry_glob(&self, norm_file: &str, graph_node: Option<&str>) -> bool {
        self.entry_globs.is_match(norm_file, false)
            || graph_node.is_some_and(|n| self.entry_globs.is_match(&normalize_path(n), false))
    }

    fn method_exclusion_kind(
        &self,
        method: &CallMethod,
        owner: Option<&'a CallClass>,
        lang: &str,
        norm_file: &str,
    ) -> MethodExclusion {
        let graph_node = owner.map(|c| c.graph_node.as_str());
        if self.matches_entry_glob(norm_file, graph_node)
            || SymbolRules::is_test_path(norm_file)
            || SymbolRules::is_test_method_name(&method.name)
            || SymbolRules::is_main_entry_method(&method.name, lang)
            || self.extra.matches_method(method, owner, norm_file)
        {
            return MethodExclusion::EntryPoint;
        }
        if SymbolRules::is_constructor_or_dunder(&method.name, owner, lang)
            || self.extra.matches_structural_method(method, norm_file)
            || owner.is_some_and(|cls| self.is_method_override(method, cls, lang))
        {
            return MethodExclusion::Structural;
        }
        MethodExclusion::None
    }

    fn is_class_excluded(
        &self,
        class: &'a CallClass,
        norm_file: &str,
        entry_classes: &HashSet<&str>,
    ) -> bool {
        if entry_classes.contains(class.id.as_str())
            || self.matches_entry_glob(norm_file, Some(&class.graph_node))
            || SymbolRules::is_test_path(norm_file)
            || self.extra.matches_class(class, norm_file)
        {
            return true;
        }
        class.declaration_files.as_deref().is_some_and(|files| {
            files.iter().any(|f| {
                let norm = normalize_path(f);
                self.matches_entry_glob(&norm, None) || SymbolRules::is_test_path(&norm)
            })
        })
    }

    fn screen(self) -> DeadCodeReport {
        let mut coverage = CoverageBuilder::from_calls(self.calls, &self.class_langs);
        let mut out = ScreeningOutput::default();
        self.screen_methods(&mut coverage, &mut out);
        self.screen_classes(&mut coverage, &mut out);
        sort_unreferenced(&mut out.internal);
        sort_unreferenced(&mut out.exported);
        let (language_coverage, limitations) = coverage.finish(self.calls.calls.len());

        DeadCodeReport {
            schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
            internal_unreferenced: out.internal,
            exported_unreferenced: out.exported,
            excluded_entry_points: out.excluded_entry_points,
            language_coverage,
            limitations,
        }
    }

    fn screen_methods(&self, coverage: &mut CoverageBuilder, out: &mut ScreeningOutput<'a>) {
        for method in &self.calls.methods {
            let owner = self.class_by_id.get(method.class_id.as_str()).copied();
            let lang = self.method_language(method, owner);
            coverage.record_symbol(&lang);
            if coverage.is_unmeasured(&lang) {
                continue;
            }
            let norm_file = normalize_path(&method.file);
            let exclusion = self.method_exclusion_kind(method, owner, &lang, &norm_file);
            if exclusion == MethodExclusion::EntryPoint
                && let Some(cls) = owner
            {
                out.entry_classes.insert(cls.id.as_str());
            }
            if self.referenced_methods.contains(method.id.as_str()) {
                continue;
            }
            if exclusion != MethodExclusion::None {
                out.excluded_entry_points += 1;
                continue;
            }
            let exposure = SymbolRules::classify_method_exposure(method, owner, &lang);
            coverage.record_unreferenced(&lang, exposure);
            out.push(UnreferencedSymbol {
                symbol_id: method.id.clone(),
                kind: "method".into(),
                name: method.name.clone(),
                file: norm_file.clone(),
                line: method.line,
                exposure,
                module: module_label(owner, &norm_file),
                reason: SymbolRules::method_reason(exposure).into(),
            });
        }
    }

    fn screen_classes(&self, coverage: &mut CoverageBuilder, out: &mut ScreeningOutput<'a>) {
        for class in &self.calls.classes {
            if SymbolRules::is_synthetic_container(class) {
                continue;
            }
            let lang = self
                .class_langs
                .get(class.id.as_str())
                .cloned()
                .unwrap_or_else(|| SymbolRules::infer_class_language(class));
            coverage.record_symbol(&lang);
            if coverage.is_unmeasured(&lang) {
                continue;
            }
            if self.referenced_classes.contains(class.id.as_str()) {
                continue;
            }
            let norm_file = normalize_path(&class.file);
            if self.is_class_excluded(class, &norm_file, &out.entry_classes) {
                out.excluded_entry_points += 1;
                continue;
            }
            let exposure = SymbolRules::classify_class_exposure(class, &lang);
            coverage.record_unreferenced(&lang, exposure);
            out.push(UnreferencedSymbol {
                symbol_id: class.id.clone(),
                kind: "type".into(),
                name: class.name.clone(),
                file: norm_file.clone(),
                line: class.line,
                exposure,
                module: module_label(Some(class), &norm_file),
                reason: SymbolRules::type_reason(exposure).into(),
            });
        }
    }

    fn method_language(&self, method: &CallMethod, owner: Option<&CallClass>) -> String {
        if let Some(cls) = owner
            && let Some(lang) = self.class_langs.get(cls.id.as_str())
        {
            return lang.clone();
        }
        SymbolRules::infer_lang_from_id_or_file(&method.id, &method.file)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MethodExclusion {
    None,
    /// Excludes the method and marks its owning class as an active entry point.
    EntryPoint,
    /// Excludes the method itself (constructor, dunder, override) without marking a dead class alive.
    Structural,
}

struct CoverageEntry {
    statuses: Vec<String>,
    has_call_resolver: bool,
    has_syntax_only_analyzer: bool,
    total_symbols: u32,
    unresolved_calls: u32,
    unreferenced_internal: u32,
    unreferenced_exported: u32,
    diagnostics: Vec<String>,
}

impl CoverageEntry {
    fn new() -> Self {
        Self {
            statuses: Vec::new(),
            has_call_resolver: false,
            has_syntax_only_analyzer: false,
            total_symbols: 0,
            unresolved_calls: 0,
            unreferenced_internal: 0,
            unreferenced_exported: 0,
            diagnostics: Vec::new(),
        }
    }

    fn is_syntax_only(&self) -> bool {
        self.has_syntax_only_analyzer && !self.has_call_resolver
    }

    fn effective_status(&self, fallback_status: &str) -> String {
        if self.is_syntax_only() {
            return "unmeasured".into();
        }
        merge_statuses(&self.statuses, fallback_status)
    }

    fn unmeasured_reason(&self) -> String {
        if self.has_syntax_only_analyzer {
            return self
                .diagnostics
                .iter()
                .find(|d| d.contains("SVELO_TRUST_PROJECT_COMPILER=1"))
                .cloned()
                .unwrap_or_else(|| SYNTAX_ONLY_RUST_REASON.into());
        }
        self.diagnostics
            .first()
            .cloned()
            .unwrap_or_else(|| "Call analyzer unavailable for this language.".into())
    }

    fn into_coverage(self, language: String, fallback_status: &str) -> DeadCodeLanguageCoverage {
        let status = self.effective_status(fallback_status);
        let measured = status != "unmeasured";
        let reason = match status.as_str() {
            "unmeasured" => self.unmeasured_reason(),
            "partial" => {
                "Static call resolution is partial; unresolved calls may reference reported symbols."
                    .into()
            }
            _ => String::new(),
        };
        DeadCodeLanguageCoverage {
            language,
            status,
            measured,
            total_symbols: self.total_symbols,
            unresolved_calls: self.unresolved_calls,
            unreferenced_internal: self.unreferenced_internal,
            unreferenced_exported: self.unreferenced_exported,
            reason,
        }
    }
}

struct CoverageBuilder {
    fallback_status: String,
    entries: BTreeMap<String, CoverageEntry>,
}

impl CoverageBuilder {
    fn from_calls(calls: &CallAnalysis, class_langs: &HashMap<&str, String>) -> Self {
        let mut entries: BTreeMap<String, CoverageEntry> = BTreeMap::new();
        for analyzer in &calls.analyzers {
            let entry = entries
                .entry(analyzer.language.clone())
                .or_insert_with(CoverageEntry::new);
            if is_syntax_only_backend(&analyzer.backend) {
                entry.has_syntax_only_analyzer = true;
            } else {
                entry.has_call_resolver = true;
                entry.statuses.push(analyzer.status.clone());
            }
            entry
                .diagnostics
                .extend(analyzer.diagnostics.iter().cloned());
        }
        for call in &calls.calls {
            if call.resolution != "unresolved" {
                continue;
            }
            let lang = class_langs
                .get(call.from_class.as_str())
                .cloned()
                .unwrap_or_else(|| {
                    SymbolRules::infer_lang_from_id_or_file(&call.from_class, &call.file)
                });
            entries
                .entry(lang)
                .or_insert_with(CoverageEntry::new)
                .unresolved_calls += 1;
        }
        Self {
            fallback_status: calls.status.clone(),
            entries,
        }
    }

    fn is_unmeasured(&self, lang: &str) -> bool {
        self.entries
            .get(lang)
            .is_some_and(|e| e.effective_status(&self.fallback_status) == "unmeasured")
    }

    fn record_symbol(&mut self, lang: &str) {
        self.entries
            .entry(lang.to_owned())
            .or_insert_with(CoverageEntry::new)
            .total_symbols += 1;
    }

    fn record_unreferenced(&mut self, lang: &str, exposure: SymbolExposure) {
        let entry = self
            .entries
            .entry(lang.to_owned())
            .or_insert_with(CoverageEntry::new);
        match exposure {
            SymbolExposure::Internal => entry.unreferenced_internal += 1,
            SymbolExposure::Exported => entry.unreferenced_exported += 1,
        }
    }

    fn finish(self, total_calls: usize) -> (Vec<DeadCodeLanguageCoverage>, Vec<String>) {
        let mut coverage = Vec::with_capacity(self.entries.len());
        let mut total_unresolved = 0u32;
        let mut unmeasured_langs = Vec::new();
        for (lang, entry) in self.entries {
            let cov = entry.into_coverage(lang, &self.fallback_status);
            total_unresolved += cov.unresolved_calls;
            if !cov.measured {
                unmeasured_langs.push(cov.language.clone());
            }
            coverage.push(cov);
        }
        let mut limitations = vec![REFLECTION_DISCLAIMER.to_owned()];
        if total_unresolved > 0 && total_calls > 0 {
            let pct = (f64::from(total_unresolved) * 100.0) / (total_calls as f64);
            limitations.push(format!(
                "{total_unresolved} of {total_calls} static call site(s) ({pct:.1}%) remained unresolved and may reference reported symbols."
            ));
        }
        if !unmeasured_langs.is_empty() {
            limitations.push(format!(
                "Call analysis was unmeasured for: {} (symbols in these languages were not screened).",
                unmeasured_langs.join(", ")
            ));
        }
        (coverage, limitations)
    }
}

struct SymbolRules;

impl SymbolRules {
    fn is_synthetic_container(class: &CallClass) -> bool {
        matches!(
            class.kind.as_str(),
            "module" | "package" | "unknown" | "script" | "impl"
        ) || matches!(class.name.as_str(), "(module)" | "(unknown types)")
    }

    fn is_universal_root_type(sup: &str) -> bool {
        matches!(
            strip_lang_prefix(sup),
            "java.lang.Object"
                | "java.lang.Record"
                | "java.lang.Enum"
                | "System.Object"
                | "System.ValueType"
                | "System.Enum"
                | "Object"
                | "object"
                | "ABC"
                | "abc.ABC"
                | "Protocol"
                | "typing.Protocol"
                | "Generic"
                | "typing.Generic"
                | "Enum"
                | "enum.Enum"
        )
    }

    fn is_main_entry_method(name: &str, lang: &str) -> bool {
        matches!(name, "main" | "Main") || (name == "init" && lang == "go")
    }

    fn is_constructor_or_dunder(name: &str, owner: Option<&CallClass>, lang: &str) -> bool {
        if matches!(
            name,
            "<init>"
                | "<clinit>"
                | ".ctor"
                | ".cctor"
                | "constructor"
                | "__init__"
                | "__new__"
                | "__construct"
                | "initialize"
        ) {
            return true;
        }
        if name == "init" && lang == "swift" {
            return true;
        }
        if lang == "python" && name.len() > 4 && name.starts_with("__") && name.ends_with("__") {
            return true;
        }
        owner.is_some_and(|cls| {
            !Self::is_synthetic_container(cls) && name == short_type_name(&cls.name)
        })
    }

    fn is_test_path(norm_path: &str) -> bool {
        if norm_path
            .split('/')
            .any(|seg| matches!(seg, "test" | "tests" | "__tests__" | "spec" | "specs"))
        {
            return true;
        }
        let file = norm_path.rsplit('/').next().unwrap_or(norm_path);
        let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
        matches!(stem, "test" | "tests")
            || (file.ends_with(".py") && stem.starts_with("test_"))
            || stem.ends_with("_test")
            || stem.ends_with("_tests")
            || stem.ends_with(".test")
            || stem.ends_with(".spec")
            || stem.ends_with("Test")
            || stem.ends_with("Tests")
            || stem.ends_with("Spec")
    }

    fn is_test_method_name(name: &str) -> bool {
        if name.starts_with("test_")
            || matches!(
                name,
                "setUp"
                    | "tearDown"
                    | "setUpClass"
                    | "tearDownClass"
                    | "beforeEach"
                    | "afterEach"
                    | "beforeAll"
                    | "afterAll"
            )
        {
            return true;
        }
        ["Test", "Benchmark", "Fuzz"].iter().any(|prefix| {
            name.strip_prefix(prefix)
                .and_then(|rest| rest.chars().next())
                .is_some_and(|ch| ch.is_uppercase() || ch == '_')
        })
    }

    fn is_conventional_handler_method(name: &str) -> bool {
        matches!(
            name.to_ascii_lowercase().as_str(),
            "handle"
                | "handle_async"
                | "handleasync"
                | "consume"
                | "consume_async"
                | "consumeasync"
                | "invoke"
                | "invoke_async"
                | "invokeasync"
                | "execute"
                | "execute_async"
                | "executeasync"
                | "process"
                | "process_async"
                | "processasync"
                | "receive"
                | "on_event"
                | "onevent"
        )
    }

    fn is_clearly_private_method(method: &CallMethod, lang: &str) -> bool {
        match lang {
            "python" => method.name.starts_with('_'),
            "go" => method
                .name
                .chars()
                .next()
                .is_some_and(|ch| !ch.is_uppercase()),
            "typescript" | "javascript" => {
                method.name.starts_with('_')
                    || method.name.starts_with('#')
                    || method.signature.trim_start().starts_with("private ")
            }
            _ => method.signature.trim_start().starts_with("private "),
        }
    }

    fn infer_class_language(class: &CallClass) -> String {
        if let Some(lang) = &class.language
            && !lang.is_empty()
        {
            return lang.clone();
        }
        Self::infer_lang_from_id_or_file(&class.id, &class.file)
    }

    fn infer_lang_from_id_or_file(id: &str, file: &str) -> String {
        const EXT_LANGS: &[(&str, &str)] = &[
            ("java", "java"),
            ("cs", "csharp"),
            ("ts", "typescript"),
            ("tsx", "typescript"),
            ("mts", "typescript"),
            ("cts", "typescript"),
            ("js", "javascript"),
            ("jsx", "javascript"),
            ("mjs", "javascript"),
            ("cjs", "javascript"),
            ("py", "python"),
            ("rs", "rust"),
            ("go", "go"),
            ("php", "php"),
            ("kt", "kotlin"),
            ("kts", "kotlin"),
            ("cpp", "cpp"),
            ("cc", "cpp"),
            ("cxx", "cpp"),
            ("c", "cpp"),
            ("h", "cpp"),
            ("hpp", "cpp"),
            ("swift", "swift"),
            ("rb", "ruby"),
            ("scala", "scala"),
            ("painless", "painless"),
        ];
        let stripped = strip_lang_prefix(id);
        if stripped.len() != id.len()
            && let Some((prefix, _)) = id.split_once(':')
        {
            return prefix.to_owned();
        }
        let ext = file
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        EXT_LANGS
            .iter()
            .find_map(|(k, v)| (*k == ext).then_some(*v))
            .unwrap_or("unknown")
            .into()
    }

    fn classify_class_exposure(class: &CallClass, lang: &str) -> SymbolExposure {
        if let Some(vis) = class.visibility.as_deref() {
            return match vis.to_ascii_lowercase().as_str() {
                "public" | "exported" => SymbolExposure::Exported,
                _ => SymbolExposure::Internal,
            };
        }
        match lang {
            "go" if short_type_name(&class.name)
                .chars()
                .next()
                .is_some_and(|ch| ch.is_uppercase()) =>
            {
                SymbolExposure::Exported
            }
            "python" if !short_type_name(&class.name).starts_with('_') => SymbolExposure::Exported,
            _ => SymbolExposure::Internal,
        }
    }

    fn classify_method_exposure(
        method: &CallMethod,
        owner: Option<&CallClass>,
        lang: &str,
    ) -> SymbolExposure {
        let owner_internal = owner.is_some_and(|cls| {
            !Self::is_synthetic_container(cls)
                && Self::classify_class_exposure(cls, lang) == SymbolExposure::Internal
        });
        if owner_internal {
            return SymbolExposure::Internal;
        }
        match lang {
            "go" => {
                if method
                    .name
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_uppercase())
                {
                    SymbolExposure::Exported
                } else {
                    SymbolExposure::Internal
                }
            }
            "python" => {
                if method.name.starts_with('_') {
                    SymbolExposure::Internal
                } else {
                    SymbolExposure::Exported
                }
            }
            "rust" => {
                if method.signature.trim_start().starts_with("pub ") {
                    SymbolExposure::Exported
                } else {
                    SymbolExposure::Internal
                }
            }
            _ => Self::classify_default_method_exposure(method, owner, lang),
        }
    }

    fn classify_default_method_exposure(
        method: &CallMethod,
        owner: Option<&CallClass>,
        lang: &str,
    ) -> SymbolExposure {
        if Self::is_clearly_private_method(method, lang) {
            return SymbolExposure::Internal;
        }
        let sig = method.signature.trim_start();
        if sig.starts_with("public ") || sig.starts_with("pub ") {
            return SymbolExposure::Exported;
        }
        if sig.starts_with("internal ") || sig.starts_with("protected ") {
            return SymbolExposure::Internal;
        }
        owner
            .filter(|cls| !Self::is_synthetic_container(cls))
            .map_or(SymbolExposure::Internal, |cls| {
                Self::classify_class_exposure(cls, lang)
            })
    }

    fn method_reason(exposure: SymbolExposure) -> &'static str {
        match exposure {
            SymbolExposure::Internal => "No incoming static project call edges found.",
            SymbolExposure::Exported => {
                "No incoming static project call edges found (exported symbol may be called externally)."
            }
        }
    }

    fn type_reason(exposure: SymbolExposure) -> &'static str {
        match exposure {
            SymbolExposure::Internal => {
                "No incoming static project call, type-use, or supertype references found."
            }
            SymbolExposure::Exported => {
                "No incoming static project call, type-use, or supertype references found (exported symbol may be part of a public API)."
            }
        }
    }
}

fn sort_unreferenced(items: &mut [UnreferencedSymbol]) {
    items.sort_by(|a, b| {
        (&a.file, a.line, &a.kind, &a.name, &a.symbol_id).cmp(&(
            &b.file,
            b.line,
            &b.kind,
            &b.name,
            &b.symbol_id,
        ))
    });
}

fn is_syntax_only_backend(backend: &str) -> bool {
    backend.trim().eq_ignore_ascii_case("syn")
}

fn merge_statuses(statuses: &[String], fallback: &str) -> String {
    let raw = if statuses.is_empty() {
        vec![fallback]
    } else {
        statuses.iter().map(String::as_str).collect()
    };
    if raw.iter().all(|s| *s == "ready") {
        "ready".into()
    } else if raw.iter().any(|s| matches!(*s, "ready" | "partial")) {
        "partial".into()
    } else {
        "unmeasured".into()
    }
}

fn normalize_path(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches("./").to_owned()
}

fn short_type_name(name: &str) -> &str {
    let after_colon = name.rsplit("::").next().unwrap_or(name);
    let after_dot = after_colon.rsplit('.').next().unwrap_or(after_colon);
    after_dot.rsplit('/').next().unwrap_or(after_dot)
}

fn strip_lang_prefix(id: &str) -> &str {
    let Some((prefix, rest)) = id.split_once(':') else {
        return id;
    };
    if rest.starts_with(':') {
        return id;
    }
    const LANGS: [&str; 14] = [
        "java",
        "csharp",
        "typescript",
        "javascript",
        "python",
        "rust",
        "php",
        "go",
        "kotlin",
        "cpp",
        "swift",
        "ruby",
        "scala",
        "painless",
    ];
    if LANGS.contains(&prefix) { rest } else { id }
}

fn split_symbol(symbol: &str) -> Option<(&str, &str)> {
    for sep in ["::", "#", "."] {
        if let Some((left, right)) = symbol.rsplit_once(sep)
            && !left.is_empty()
            && !right.is_empty()
        {
            return Some((left, right));
        }
    }
    None
}

fn file_matches_module_prefix(norm_file: &str, prefix: &str) -> bool {
    let no_ext = norm_file
        .rsplit_once('.')
        .map_or(norm_file, |(stem, _)| stem);
    let no_init = no_ext
        .strip_suffix("/__init__")
        .or_else(|| no_ext.strip_suffix("/mod"))
        .unwrap_or(no_ext);
    let dotted = no_init.replace('/', ".");
    dotted == prefix
        || dotted.ends_with(&format!(".{prefix}"))
        || dotted.rsplit('.').next() == Some(prefix)
}

fn module_label(owner: Option<&CallClass>, norm_file: &str) -> String {
    if let Some(cls) = owner {
        if !cls.package.is_empty() {
            return cls.package.clone();
        }
        if !cls.graph_node.is_empty() {
            return normalize_path(&cls.graph_node);
        }
    }
    norm_file.to_owned()
}
