//! The full analysis pipeline (T22, ARCHITECTURE.md Kap. 6):
//! walk → extract → resolve → build → view → analyse → report.
//!
//! The derivation of the effective config (Kap. 6 steps 2 and 7)
//! lives in [`effective`](crate::effective); [`analyze`](crate::effective::analyze) feeds it a
//! plain config whose sections all count as undesclared, so they get
//! derived. What this module does, in Kap. 6 order:
//!
//! * **Walk** (step 3): [`svelo_extract::walk`] with the configured
//!   exclude globs.
//! * **Extract** (step 4): every file is read and scanned by the
//!   extractor registered for its language, against its *stripped*
//!   path (the source-root prefix removed by [`strip_root`]) so all
//!   downstream names are source-root-relative.
//! * **Resolve** (step 5): `TargetSpec::Path` specs via
//!   [`resolve_relative`] against the file tree; `TargetSpec::Symbol`
//!   specs via the [`DeclMap`] built from the real declarations, the
//!   path-derived entries and the PSR-4 prefixes of a `composer.json`
//!   in the project root (when present). Unique file → file edge,
//!   module-only → `<module>/*` pseudo node, unknown → **warning**
//!   (emitted on stderr by `analyze`, no edge).
//! * **Build** (step 6): one file node per source file — named by its
//!   [`Declaration`] module path plus file name when it declares one,
//!   else by its stripped path — plus the edges, frozen by
//!   [`GraphBuilder::build`].
//! * **View** (step 8): `Cut::at_depth(modules.depth)` (or every file
//!   node itself at [`Level::File`]) projected through
//!   [`svelo_core::aggregate`] — the view is itself a [`Graph`].
//! * **Analyse + report** (steps 9–10): SCCs → sampled cycles (caps
//!   100 cycles / 20 length) → cut suggestions (max 5 per SCC) →
//!   layer check → metrics → summary. Cycle findings are [`Severity`]
//!   `Error` exactly when `rules.deny_cycles` names the analysed
//!   [`Level`], `Warning` otherwise.

#[path = "cpp_includes.rs"]
mod cpp_includes;
#[path = "pipeline_paths.rs"]
mod paths;
use paths::{join_module, parent_dir, stem_path};
#[path = "pipeline_report.rs"]
mod report;
pub use report::Level;
use svelo_semantic::rust_imports;
pub(crate) use svelo_semantic::rust_imports::{crate_directory, read_manifest};
use svelo_semantic::scanned_file::ScannedFile;
#[path = "ruby_imports.rs"]
mod ruby_imports;
#[path = "source_names.rs"]
mod source_names;
#[cfg(test)]
pub(crate) use source_names::extractions;
pub use source_names::{DeclIndex, NamedGraph, SourceNames};
pub(crate) use source_names::{file_node_name, source_node_name};

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use svelo_flow_common::text_decode::{Decoded, decode_text};

use svelo_analysis::{Scc, check_layers, compute_metrics, find_sccs, summarize};
use svelo_core::{
    Config, ConfigSource, Cut, Graph, GraphBuilder, NodeId, Ref, Report, Severity, SveloError,
    aggregate,
};
use svelo_extract::{
    DeclMap, Declaration, RawImport, SourceFile, SymbolTarget, TargetSpec, parse_psr4,
    resolve_relative, strip_root, walk,
};

/// `schema_version` of the emitted [`Report`] (Kap. 5).
const REPORT_SCHEMA_VERSION: u32 = 1;
/// Upper bound of external-import warnings echoed to stderr per run.
const MAX_PRINTED_WARNINGS: usize = 20;
/// The [`Report`] config sections whose provenance `analyze` reports.
pub(crate) const PROVENANCE_KEYS: [&str; 11] = [
    "project",
    "modules",
    "layers",
    "rules",
    "review",
    "performance",
    "architecture",
    "semantic",
    "dependency_rules",
    "ownership_rules",
    "store",
];

/// Echo the collected external-import warnings to stderr the way
/// [`analyze`] does (bounded, with an overflow note).
pub(crate) fn print_warnings(warnings: &[String]) {
    for warning in warnings.iter().take(MAX_PRINTED_WARNINGS) {
        eprintln!("{}", warning_line(warning));
    }
    if let Some(overflow) = warnings.len().checked_sub(MAX_PRINTED_WARNINGS) {
        eprintln!("warning: ...and {overflow} more unresolved import(s).");
    }
}

/// `warning: {warning}` with every control character but `\n` and `\t`
/// (multi-line imports) written as `\u{..}`: import lines and paths come
/// from the repository and must not drive the terminal (titles, screen
/// clears, colours).
fn warning_line(warning: &str) -> String {
    let mut line = String::from("warning: ");
    for c in warning.chars() {
        if c.is_control() && c != '\n' && c != '\t' {
            line.extend(c.escape_unicode());
        } else {
            line.push(c);
        }
    }
    line
}

/// Include directories of the C/C++ files among `files`, echoing any
/// build-file warnings to stderr via [`warning_line`].
pub(crate) fn cpp_include_dirs(root: &Path, files: &[SourceFile]) -> BTreeSet<String> {
    let (dirs, warnings) = cpp_includes::cpp_include_dirs(root, files);
    for warning in warnings {
        eprintln!("{}", warning_line(&warning));
    }
    dirs
}

/// Kap. 6 step 3 alone: the walk with the configured exclude globs.
/// Crate-internal so the graph cache (T23) can fingerprint exactly the
/// file set [`build_graph`] would extract.
pub(crate) fn walk_files(root: &Path, config: &Config) -> Result<Vec<SourceFile>, SveloError> {
    walk_or_reuse_files(root, config, None)
}

/// Same as [`walk_files`], reusing an already-walked file list when the caller
/// walked `root` with the exact same exclude set (e.g. project derivation).
#[tracing::instrument(name = "walk_files", skip_all)]
pub(crate) fn walk_or_reuse_files(
    root: &Path,
    config: &Config,
    prewalked: Option<Vec<SourceFile>>,
) -> Result<Vec<SourceFile>, SveloError> {
    let mut files = match prewalked {
        Some(files) => files,
        None => walk(root, &config.project.exclude)?,
    };
    svelo_extract::filter_languages(&mut files, config);
    Ok(files)
}

/// Kap. 6 steps 4–6: extract, resolve and build over an already
/// walked file set; hands back the graph plus the collected
/// external-import warnings.
pub(crate) fn build_graph(
    root: &Path,
    files: &[SourceFile],
    config: &Config,
) -> Result<(Graph, Vec<String>), SveloError> {
    build_graph_named(root, files, config).map(|(graph, _, warnings)| (graph, warnings))
}

/// [`build_graph`] plus the [`SourceNames`] of the extracted files.
pub(crate) fn build_graph_named(
    root: &Path,
    files: &[SourceFile],
    config: &Config,
) -> Result<(Graph, SourceNames, Vec<String>), SveloError> {
    let (graph, names, _, warnings) =
        build_graph_included(root, files, config, cpp_include_dirs(root, files))?;
    Ok((graph, names, warnings))
}

/// [`build_graph_named`] over `cpp_dirs` read once by [`cpp_include_dirs`].
/// Keeps the span name `build_graph_named` that self-traces already show.
#[tracing::instrument(name = "build_graph_named", skip_all)]
pub(crate) fn build_graph_included(
    root: &Path,
    files: &[SourceFile],
    config: &Config,
    cpp_dirs: BTreeSet<String>,
) -> Result<(Graph, SourceNames, DeclIndex, Vec<String>), SveloError> {
    // ---- Kap. 6 step 4: extract every file against its stripped path.
    let scanned = scan(files, config)?;

    // ---- Kap. 6 step 5 preparation: the declaration map of the whole
    // run — real declarations, path-derived entries and PSR-4 prefixes.
    let mut declarations: Vec<Declaration> = scanned
        .iter()
        .flat_map(|file| file.extraction.declarations.clone())
        .collect();
    declarations.extend(psr4_declarations(root, &scanned)?);
    let indexes = Indexes::new(&scanned, &declarations, &config.project.source_roots);

    // ---- Kap. 6 step 6: one file node (plus ancestor modules) per file.
    let mut builder = GraphBuilder::new();
    let mut node_of: HashMap<String, NodeId> = HashMap::new();
    for file in &scanned {
        let id = builder.ensure_path(&file.node_name, Some(file.lang));
        node_of.insert(file.stripped.clone(), id);
    }

    // Configured roots can strip two paths to one name; such files share a node.
    let mut first_path: BTreeMap<&str, &str> = BTreeMap::new();
    let mut merged = Vec::new();
    for file in &scanned {
        if let Some(previous) = first_path.insert(&file.stripped, &file.rel_path) {
            merged.push(format!(
                "project.source_roots map {previous} and {} to the same node {}; their dependencies are merged",
                file.rel_path, file.stripped
            ));
        }
    }

    // ---- Kap. 6 step 5: resolve every import, record its edge or warn.
    let mut go_packages: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut go_mods = svelo_semantic::go_sources::GoModCache::default();
    for file in scanned.iter().filter(|file| file.lang == "go") {
        go_packages
            .entry(go_mods.package_path(root, &file.rel_path))
            .or_default()
            .insert(parent_dir(&file.stripped).to_string());
    }
    let swift_files = scanned.iter().filter(|file| file.lang == "swift");
    let swift_modules = svelo_semantic::swift_sources::modules(
        root,
        files,
        swift_files.map(|file| (file.rel_path.as_str(), file.stripped.as_str())),
    );
    let (rust_edges, mut warnings) = rust_imports::edges(root, &scanned)?;
    warnings.extend(merged);
    for (from, to, evidence) in rust_edges {
        builder.edge(node_of[&from], node_of[&to], evidence)?;
    }
    let includes = cpp_includes::Includes::new(cpp_dirs, &config.project.source_roots);
    let context = (&indexes, &go_packages, &swift_modules, &node_of, &includes);
    resolve_imports(&scanned, context, &mut builder, &mut warnings)?;
    let full = builder.build(root.to_string_lossy().into_owned());
    let names = scanned
        .iter()
        .map(|f| (f.rel_path.as_str(), f.node_name.as_str()));
    let decls = source_names::decl_index(&declarations, &first_path);
    Ok((full, source_names::names(names), decls, warnings))
}

/// Kap. 6 step 4: read and extract every file against its stripped path.
/// One language after the other, each in its own span (`extract <lang>`);
/// the result keeps the walk's file order.
fn scan(files: &[SourceFile], config: &Config) -> Result<Vec<ScannedFile>, SveloError> {
    let languages: BTreeSet<&str> = files.iter().map(|file| lang_name(file.lang)).collect();
    let mut scanned = Vec::with_capacity(files.len());
    for language in languages {
        let name = format!("extract {language}");
        let _span = tracing::info_span!("extract", otel.name = name.as_str()).entered();
        let lang_files: Vec<(usize, &SourceFile)> = files
            .iter()
            .enumerate()
            .filter(|(_, f)| lang_name(f.lang) == language)
            .collect();
        let chunks = svelo_flow_common::parallel::map_chunks(&lang_files, 16, |chunk| {
            let mut out = Vec::with_capacity(chunk.len());
            for &(index, file) in chunk {
                let Some(extractor) = svelo_extract::extractor_for(file.lang) else {
                    continue; // a language walk accepted but no scanner registered
                };
                let bytes = fs::read(&file.path)?;
                let content = match decode_text(&bytes) {
                    Decoded::Clean(text) | Decoded::Lossy(text) => text,
                    Decoded::Unreadable => String::from_utf8_lossy(&bytes).into_owned(),
                };
                let stripped =
                    svelo_extract::strip_root(&file.rel_path, &config.project.source_roots);
                let extraction = source_names::extract(extractor.as_ref(), &stripped, &content);
                let node_name = file_node_name(file, &stripped, &extraction.declarations);
                let prefix = source_names::project_prefix(file, &stripped).to_string();
                let lang = lang_name(file.lang);
                out.push((
                    index,
                    ScannedFile {
                        rel_path: file.rel_path.clone(),
                        stripped,
                        prefix,
                        node_name,
                        lang,
                        extraction,
                    },
                ));
            }
            Ok::<_, SveloError>(out)
        });
        for chunk in chunks {
            scanned.extend(chunk?);
        }
    }
    scanned.sort_by_key(|(index, _)| *index);
    Ok(scanned.into_iter().map(|(_, file)| file).collect())
}

/// Kap. 6 step 5 for every non-Rust import: record its edge or warn.
#[tracing::instrument(skip_all)]
fn resolve_imports(
    scanned: &[ScannedFile],
    (indexes, go_packages, swift_modules, node_of, includes): ImportContext<'_>,
    builder: &mut GraphBuilder,
    warnings: &mut Vec<String>,
) -> Result<(), SveloError> {
    let ruby = ruby_imports::RubyImports::new(scanned);
    let imports = scanned
        .iter()
        .filter(|file| file.lang != "rs")
        .flat_map(|file| file.extraction.imports.iter().map(move |raw| (file, raw)));
    for (file, raw_import) in imports {
        let family = import_family(file.lang);
        let index = indexes.global(family);
        let packages = if file.lang == "swift" {
            swift_modules
        } else {
            go_packages
        };
        let resolved = if matches!(file.lang, "go" | "swift") {
            match &raw_import.target {
                TargetSpec::Symbol { path, .. } => packages
                    .get(path)
                    .filter(|dirs| dirs.len() == 1)
                    .map(|dirs| builder.ensure_pseudo(dirs.first().unwrap())),
                _ => None,
            }
        } else if file.lang == "cpp" {
            includes.resolve(raw_import, &file.rel_path, node_of)
        } else if file.lang == "py" {
            resolve_python(raw_import, &index.dirs, node_of, builder)
        } else if file.lang == "rb" {
            ruby.resolve(raw_import, file)
                .and_then(|path| node_of.get(path).copied())
        } else if Indexes::logical(family) {
            indexes.resolve(raw_import, file, node_of, builder)
        } else {
            let same = |m: &str| Some(m.to_string());
            resolve_target(raw_import, index, node_of, builder, file, &same)
        };
        let Some(to) = resolved else {
            // A dotted name in code may be a member access, not a dependency;
            // an angled C/C++ include outside the include directories is a
            // system header.
            let system =
                file.lang == "cpp" && matches!(raw_import.target, TargetSpec::Symbol { .. });
            if !system && !matches!(raw_import.target, TargetSpec::Qualified(_)) {
                warnings.push(external_warning(raw_import));
            }
            continue;
        };
        builder.edge(
            node_of[&file.stripped],
            to,
            Ref {
                file: file.stripped.clone(),
                line: raw_import.line,
                raw: raw_import.raw.clone(),
            },
        )?;
    }
    Ok(())
}

/// Kap. 6 steps 8–10 over a complete graph: default view, analyses
/// (SCCs, cycles, cuts, layers, metrics) and the [`Report`]. Cheap
/// enough to rerun on every cached run (T23).
#[cfg(test)]
pub(crate) fn build_report(
    full: &Graph,
    config: &Config,
    level: Level,
) -> Result<Report, SveloError> {
    build_report_with_view(full, config, level, None)
}

/// Same as [`build_report`], reusing a precomputed `(view, sccs)` for `level`.
#[tracing::instrument(name = "build_report", skip_all)]
pub(crate) fn build_report_with_view(
    full: &Graph,
    config: &Config,
    level: Level,
    precomputed: Option<(&Graph, &[Scc])>,
) -> Result<Report, SveloError> {
    let owned_view;
    let owned_sccs;
    let (view, sccs): (&Graph, &[Scc]) = match precomputed {
        Some(pair) => pair,
        None => {
            let depth = if level == Level::File {
                usize::MAX
            } else {
                config.modules.depth as usize
            };
            owned_view = aggregate(full, &Cut::at_depth(full, depth));
            owned_sccs = find_sccs(&owned_view);
            (&owned_view, &owned_sccs)
        }
    };
    let severity = if report::deny_matches(config.rules.deny_cycles, level) {
        Severity::Error
    } else {
        Severity::Warning
    };
    let mut findings = report::cycle_findings(view, sccs, severity, "");
    let (extra_cycles, file_gate) = report::cross_level_cycle_findings(full, config, level);
    findings.extend(extra_cycles);
    findings.extend(check_layers(view, &config.layers)?);
    findings.extend(svelo_analysis::check_dependency_rules(
        full,
        &config.dependency_rules,
    )?);
    findings.extend(svelo_analysis::check_orphans(full, &config.review)?);
    findings.extend(crate::target_architecture::check_target_architecture(
        full, config,
    )?);
    let metrics = compute_metrics(view, sccs);
    let mut summary = summarize(view, sccs, &findings);
    let module_cache = (level == Level::Module).then_some(report::ModuleViewCache {
        view,
        sccs,
        metrics: &metrics,
        acd: summary.acd,
    });
    let file_cache = file_gate
        .as_ref()
        .map(|(g, s)| (g, s.as_slice()))
        .or_else(|| (level == Level::File).then_some((view, sccs)));
    let gates = report::metric_findings(full, config, module_cache, file_cache)?;
    report::add_gates(&mut findings, &mut summary, gates);
    findings.sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.id.cmp(&b.id)));
    Ok(Report {
        semantic: full.semantic.clone(),
        review_kpis: full.review_kpis.clone(),
        schema_version: REPORT_SCHEMA_VERSION,
        summary,
        config: PROVENANCE_KEYS
            .iter()
            .map(|key| ((*key).to_string(), ConfigSource::Default))
            .collect(),
        findings,
        metrics,
    })
}

/// The [`Lang`] id written to the `lang` field of file nodes; also the
/// derived `[project].languages` entry for that language (T46).
pub(crate) use svelo_extract::lang_name;

/// Lookup tables [`resolve_imports`] reads: import indexes per family, Go
/// package directories, Swift target directories, the file node per
/// stripped path and the C/C++ include directories.
type ImportContext<'a> = (
    &'a Indexes<'a>,
    &'a BTreeMap<String, BTreeSet<String>>,
    &'a BTreeMap<String, BTreeSet<String>>,
    &'a HashMap<String, NodeId>,
    &'a cpp_includes::Includes,
);

/// The import indexes of one run (ADR 0010): per family, and for
/// logical names also per project, so Java/Kotlin, C# and PHP imports
/// bind inside the importing project first.
pub(super) struct Indexes<'a> {
    /// Per family (`None`: whole repository) and per project prefix.
    by_scope: BTreeMap<(&'static str, Option<String>), ImportIndex>,
    /// Declared module → prefixes of the projects declaring it.
    declared_in: BTreeMap<&'a str, BTreeSet<&'a str>>,
}

impl<'a> Indexes<'a> {
    /// A Java import cannot bind a C# file merely because its namespace
    /// matches; JavaScript and TypeScript intentionally share one.
    fn new(scanned: &'a [ScannedFile], declarations: &[Declaration], roots: &[String]) -> Self {
        let mut by_scope = BTreeMap::new();
        let families: BTreeSet<&'static str> =
            scanned.iter().map(|f| import_family(f.lang)).collect();
        for family in families {
            let of_family: Vec<_> = scanned
                .iter()
                .filter(|file| import_family(file.lang) == family)
                .collect();
            let mut scopes = vec![None];
            if Self::logical(family) {
                let prefixes: BTreeSet<_> = of_family.iter().map(|f| f.prefix.as_str()).collect();
                scopes.extend(prefixes.into_iter().map(|p| Some(p.to_string())));
            }
            for scope in scopes {
                let paths: Vec<_> = of_family
                    .iter()
                    .filter(|file| scope.as_ref().is_none_or(|prefix| &file.prefix == prefix))
                    .map(|file| file.stripped.clone())
                    .collect();
                by_scope.insert(
                    (family, scope),
                    ImportIndex::new(&paths, declarations, roots),
                );
            }
        }
        let mut declared_in: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for file in scanned {
            for declaration in &file.extraction.declarations {
                declared_in
                    .entry(declaration.module_path.as_str())
                    .or_default()
                    .insert(file.prefix.as_str());
            }
        }
        Indexes {
            by_scope,
            declared_in,
        }
    }

    /// The whole-repository index of a family.
    fn global(&self, family: &'static str) -> &ImportIndex {
        &self.by_scope[&(family, None)]
    }

    /// Resolve an import of a logical family: own project first, then the
    /// whole repository.
    fn resolve(
        &self,
        raw_import: &RawImport,
        file: &ScannedFile,
        node_of: &HashMap<String, NodeId>,
        builder: &mut GraphBuilder,
    ) -> Option<NodeId> {
        let family = import_family(file.lang);
        let own = &self.by_scope[&(family, Some(file.prefix.clone()))];
        let global = self.global(family);
        let local = |m: &str| {
            Some(match own.declarations.is_declared(m) {
                true => Self::under(&file.prefix, m),
                false => m.to_string(),
            })
        };
        let anywhere = |m: &str| {
            if !global.declarations.is_declared(m) {
                return Some(m.to_string());
            }
            // Declared by several projects: no single module to point at.
            match self
                .declared_in
                .get(m)
                .map(|p| p.iter().collect::<Vec<_>>())
                .as_deref()
            {
                Some([prefix]) => Some(Self::under(prefix, m)),
                _ => None,
            }
        };
        resolve_target(raw_import, own, node_of, builder, file, &local)
            .or_else(|| resolve_target(raw_import, global, node_of, builder, file, &anywhere))
    }

    /// Families whose files are named after a declared package or namespace.
    fn logical(family: &str) -> bool {
        matches!(family, "java" | "cs" | "php")
    }

    /// `module` below a project prefix.
    fn under(prefix: &str, module: &str) -> String {
        match prefix {
            "" => module.to_string(),
            prefix => format!("{prefix}/{module}"),
        }
    }
}

struct ImportIndex {
    /// The source roots the indexed paths are stripped of.
    roots: Vec<String>,
    declarations: DeclMap,
    stems: BTreeMap<String, Vec<String>>,
    dirs: BTreeSet<String>,
}
impl ImportIndex {
    /// The index of one import family over its stripped `paths`, binding
    /// only the `declarations` made in those files.
    fn new(paths: &[String], declarations: &[Declaration], roots: &[String]) -> Self {
        let path_set: HashSet<&str> = paths.iter().map(String::as_str).collect();
        let local: Vec<_> = declarations
            .iter()
            .filter(|d| path_set.contains(d.file.as_str()))
            .cloned()
            .collect();
        let mut stems: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut dirs = BTreeSet::new();
        for path in paths {
            stems.entry(stem_path(path)).or_default().push(path.clone());
            let mut dir = parent_dir(path);
            loop {
                dirs.insert(dir.to_owned());
                if dir.is_empty() {
                    break;
                }
                dir = parent_dir(dir);
            }
        }
        ImportIndex {
            roots: roots.to_vec(),
            declarations: DeclMap::new(&local, paths),
            stems,
            dirs,
        }
    }
}
fn import_family(lang: &str) -> &str {
    match lang {
        "ts" => "js",
        // Kotlin, Scala and Java share the JVM package namespace and import each other.
        "kt" | "scala" => "java",
        _ => lang,
    }
}
fn resolve_python(
    raw: &RawImport,
    dirs: &BTreeSet<String>,
    nodes: &HashMap<String, NodeId>,
    builder: &mut GraphBuilder,
) -> Option<NodeId> {
    let module_file = |path: &str| {
        let prefix = if path.is_empty() {
            String::new()
        } else {
            format!("{path}/")
        };
        nodes
            .get(&format!("{path}.py"))
            .or_else(|| nodes.get(&format!("{prefix}__init__.py")))
            .copied()
    };
    let (target, fallback) = match &raw.target {
        TargetSpec::Qualified(_) => return None,
        TargetSpec::Path(path) => {
            let mut parts: Vec<_> = parent_dir(&raw.source)
                .split('/')
                .filter(|p| !p.is_empty())
                .collect();
            for part in path.split('/') {
                match part {
                    "." | "" => {}
                    ".." => {
                        parts.pop()?;
                    }
                    other => parts.push(other),
                }
            }
            let target = parts.join("/");
            let fallback = parent_dir(&target).to_owned();
            (target, Some(fallback))
        }
        TargetSpec::Symbol { path, stem } => {
            let target = stem
                .as_ref()
                .map_or_else(|| path.clone(), |stem| format!("{path}/{stem}"));
            let fallback =
                (raw.raw.split_whitespace().next() == Some("from")).then(|| path.clone());
            (target, fallback)
        }
    };
    module_file(&target)
        .or_else(|| fallback.as_deref().and_then(module_file))
        .or_else(|| {
            dirs.contains(&target)
                .then(|| builder.ensure_pseudo(&target))
        })
}

/// The stripped stem a `Path` spec names and its `index` stem. A `./` or
/// `../` spec climbs the real tree, so it may cross into another source root.
fn path_stems(spec: &str, file: &ScannedFile, roots: &[String]) -> Option<(String, String)> {
    if !matches!(spec.split('/').next(), Some("." | "..")) {
        let resolved = resolve_relative(&file.stripped, spec)?;
        let indexed = format!("{resolved}/index");
        return Some((resolved, indexed));
    }
    let real = resolve_relative(&file.rel_path, spec)?;
    Some((
        strip_root(&real, roots),
        strip_root(&format!("{real}/index"), roots),
    ))
}

/// Resolve one raw import to the graph node its edge ends at, `None`
/// when the target is external (the caller warns and drops the edge).
/// `module_node` names the pseudo node of a symbolic module target, `None`
/// to drop it.
fn resolve_target(
    raw_import: &RawImport,
    index: &ImportIndex,
    node_of: &HashMap<String, NodeId>,
    builder: &mut GraphBuilder,
    file: &ScannedFile,
    module_node: &dyn Fn(&str) -> Option<String>,
) -> Option<NodeId> {
    let lang = file.lang;
    let (decl_map, stem_files, known_dirs) = (&index.declarations, &index.stems, &index.dirs);
    match &raw_import.target {
        TargetSpec::Path(spec) => {
            let (resolved, indexed) = path_stems(spec, file, &index.roots)?;
            let found = stem_files.get(&resolved).or_else(|| {
                matches!(lang, "js" | "ts")
                    .then(|| stem_files.get(&indexed))
                    .flatten()
            });
            match found {
                Some(files) if files.len() == 1 => node_of.get(&files[0]).copied(),
                // The stem names several files: the containing module's
                // pseudo node stands in, mirroring DeclMap's ambiguity rule.
                Some(_) => Some(builder.ensure_pseudo(parent_dir(&resolved))),
                // A spec naming a directory becomes that module's
                // pseudo node; anything else is external.
                None if known_dirs.contains(&resolved) => Some(builder.ensure_pseudo(&resolved)),
                None => None,
            }
        }
        TargetSpec::Symbol { path, stem } => match decl_map.resolve_symbol(path, stem.as_deref()) {
            SymbolTarget::File(file) => node_of.get(&file).copied(),
            SymbolTarget::Module(module) => module_node(&module).map(|m| builder.ensure_pseudo(&m)),
            SymbolTarget::External
                if import_family(lang) == "java" || (lang == "cs" && stem.is_some()) =>
            {
                let mut scope = path.as_str();
                let mut found = None;
                while let Some((parent, outer)) = scope.rsplit_once('/') {
                    if let SymbolTarget::File(file) = decl_map.resolve_symbol(parent, Some(outer)) {
                        found = node_of.get(&file).copied();
                        break;
                    }
                    scope = parent;
                }
                found
            }
            SymbolTarget::External => None,
        },
        // Longest declared prefix first, so `a.b.Outer.Inner` reaches the
        // `Outer` file and `a.b.C.method()` the `C` file.
        TargetSpec::Qualified(segments) => (1..segments.len())
            .rev()
            .find_map(|split| {
                decl_map.declared_file(&segments[..split].join("/"), &segments[split])
            })
            .and_then(|file| node_of.get(&file).copied()),
    }
}

/// The warning text for one unresolved import (Kap. 6 step 5: extern,
/// Warnung, keine Kante).
fn external_warning(raw_import: &RawImport) -> String {
    let spec = match &raw_import.target {
        TargetSpec::Path(spec) => spec.clone(),
        TargetSpec::Symbol { path, stem } => match stem {
            Some(stem) => format!("{path}/{stem}"),
            None => path.clone(),
        },
        TargetSpec::Qualified(segments) => segments.join("."),
    };
    format!(
        "unresolved external import `{spec}` in {} (line {}): {}",
        raw_import.source,
        raw_import.line,
        raw_import.raw.trim()
    )
}

/// The synthetic [`Declaration`]s of the `composer.json` PSR-4 prefixes:
/// every scanned file under a prefix's source directory is additionally
/// declared under `<prefix>/<subdirectory>` (Kap. 6.1 PHP row). A
/// missing or unreadable `composer.json` simply declares nothing — the
/// parse itself is infallible (T43).
fn psr4_declarations(root: &Path, scanned: &[ScannedFile]) -> Result<Vec<Declaration>, SveloError> {
    let Ok(content) = fs::read_to_string(root.join("composer.json")) else {
        return Ok(Vec::new());
    };
    let mut declarations = Vec::new();
    for (prefix, dir) in parse_psr4(&content) {
        let dir_prefix = format!("{dir}/");
        for file in scanned.iter().filter(|file| file.lang == "php") {
            // PSR-4 directories are project-root-relative, like walked paths.
            let Some(rest) = file.rel_path.strip_prefix(&dir_prefix) else {
                continue;
            };
            declarations.push(Declaration {
                module_path: join_module(&prefix, parent_dir(rest)),
                file: file.stripped.clone(),
            });
        }
    }
    Ok(declarations)
}

#[cfg(test)]
mod tests {
    use super::report::deny_matches;
    use super::*;
    use svelo_core::DenyCycles;

    #[test]
    fn a_warning_escapes_repository_control_chars() {
        let line = warning_line("unresolved import `x\x1b]0;X\x07\x1b[31m\ny\u{9b}`");
        assert_eq!(
            line,
            "warning: unresolved import `x\\u{1b}]0;X\\u{7}\\u{1b}[31m\ny\\u{9b}`"
        );
    }

    #[test]
    fn cpp_include_warnings_flow_from_cpp_includes_to_warning_line() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("build")).unwrap();
        let file = fs::File::create(root.path().join("build/compile_commands.json")).unwrap();
        file.set_len(64 * 1024 * 1024 + 1).unwrap();
        let files = [SourceFile {
            path: root.path().join("src/a.cpp"),
            rel_path: "src/a.cpp".into(),
            lang: svelo_extract::Lang::Cpp,
            project: String::new(),
        }];

        let (dirs, warnings) = cpp_includes::cpp_include_dirs(root.path(), &files);
        assert!(dirs.is_empty(), "{dirs:?}");
        assert_eq!(
            warnings,
            ["build/compile_commands.json exceeds 64 MiB; not read"]
        );
        assert_eq!(
            warning_line(&warnings[0]),
            "warning: build/compile_commands.json exceeds 64 MiB; not read"
        );
        assert_eq!(
            warning_line(&format!("{}\x1b[31m\x07", warnings[0])),
            "warning: build/compile_commands.json exceeds 64 MiB; not read\\u{1b}[31m\\u{7}"
        );
        assert!(cpp_include_dirs(root.path(), &files).is_empty());
    }

    #[test]
    fn deny_matches_only_names_its_own_level() {
        assert!(deny_matches(DenyCycles::Module, Level::Module));
        assert!(deny_matches(DenyCycles::File, Level::File));
        assert!(!deny_matches(DenyCycles::Module, Level::File));
        assert!(!deny_matches(DenyCycles::File, Level::Module));
        assert!(!deny_matches(DenyCycles::Off, Level::Module));
        assert!(!deny_matches(DenyCycles::Off, Level::File));
    }

    fn source(rel_path: &str, project: &str) -> SourceFile {
        SourceFile {
            path: rel_path.into(),
            rel_path: rel_path.into(),
            lang: svelo_extract::Lang::Java,
            project: project.into(),
        }
    }

    #[test]
    fn file_node_name_uses_the_declaration_then_the_stripped_path() {
        let declaration = Declaration {
            module_path: "com/example".to_string(),
            file: "weird/place/Order.java".to_string(),
        };
        let order = source("src/weird/place/Order.java", "");
        let declared = std::slice::from_ref(&declaration);
        assert_eq!(
            file_node_name(&order, "weird/place/Order.java", declared),
            "com/example/Order.java"
        );
        // No declaration, or a root-namespace one: the stripped path wins.
        let invoice = source("src/app/billing/invoice.ts", "");
        assert_eq!(
            file_node_name(&invoice, "app/billing/invoice.ts", &[]),
            "app/billing/invoice.ts"
        );
        let root_module = Declaration {
            module_path: String::new(),
            file: "script.php".to_string(),
        };
        let script = source("script.php", "");
        assert_eq!(
            file_node_name(&script, "script.php", &[root_module]),
            "script.php"
        );
    }

    /// The project directory prefixes a declared module, spelled as the
    /// stripped path spells it; a project at or above the source root adds nothing.
    #[test]
    fn file_node_name_hangs_a_declared_module_under_its_project() {
        let declaration = Declaration {
            module_path: "com/example".to_string(),
            file: String::new(),
        };
        let declared = std::slice::from_ref(&declaration);
        let nested = source("src/shop/billing/Order.java", "src/shop");
        assert_eq!(
            file_node_name(&nested, "shop/billing/Order.java", declared),
            "shop/com/example/Order.java"
        );
        let at_root = source("src/Order.java", "src");
        assert_eq!(
            file_node_name(&at_root, "Order.java", declared),
            "com/example/Order.java"
        );
        let unstripped = source("svc/a/Order.java", "svc/a");
        assert_eq!(
            file_node_name(&unstripped, "svc/a/Order.java", declared),
            "svc/a/com/example/Order.java"
        );
    }
}

#[cfg(test)]
mod go_graph_tests {
    use super::*;
    #[test]
    fn imports_target_unique_local_packages_and_cache_tracks_modules() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("src/store")).unwrap();
        std::fs::write(d.path().join("go.mod"), "module example.org/shop\n").unwrap();
        std::fs::write(
            d.path().join("src/api.go"),
            "package api\nimport \"example.org/shop/src/store\"\n",
        )
        .unwrap();
        std::fs::write(d.path().join("src/store/db.go"), "package store\n").unwrap();
        let mut config = svelo_core::Config::default();
        config.project.source_roots = vec!["src".into()];
        let files = walk_files(d.path(), &config).unwrap();
        let (graph, warnings) = build_graph(d.path(), &files, &config).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(graph.edges.len(), 1);
        assert!(graph.nodes.iter().any(|n| n.name == "api.go"));
        assert!(graph.nodes.iter().any(|n| n.name == "store/*"));
        let before = svelo_semantic::go_sources::fingerprint(d.path(), &files);
        std::fs::write(d.path().join("go.mod"), "module example.org/other\n").unwrap();
        assert_ne!(
            before,
            svelo_semantic::go_sources::fingerprint(d.path(), &files)
        );
        let (graph, warnings) = build_graph(d.path(), &files, &config).unwrap();
        assert!(graph.edges.is_empty());
        assert_eq!(warnings.len(), 1);
    }
}

#[cfg(test)]
mod qualified_name_tests {
    use super::*;

    fn graph_of(files: &[(&str, &str)]) -> (Graph, Vec<String>) {
        let d = tempfile::tempdir().unwrap();
        for (rel, content) in files {
            let path = d.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let mut config = Config::default();
        config.project.source_roots = vec!["src".into()];
        let files = walk_files(d.path(), &config).unwrap();
        build_graph(d.path(), &files, &config).unwrap()
    }

    fn targets(graph: &Graph, from: &str) -> Vec<String> {
        let from = graph.nodes.iter().find(|n| n.name == from).unwrap().id;
        let mut names: Vec<_> = graph
            .out_edges(from)
            .map(|edge| graph.node_name(edge.to).unwrap().to_string())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn java_qualified_names_link_only_declared_package_types() {
        let (graph, warnings) = graph_of(&[
            (
                "src/a/User.java",
                "package a;\npublic class User {\n    b.Repo r = new b.Repo();\n    b.Outer.Inner i;\n    void f() { order.items(); repo.Items.size(); java.util.List.of(); }\n}\n",
            ),
            ("src/b/Repo.java", "package b;\npublic class Repo {}\n"),
            (
                "src/b/Outer.java",
                "package b;\npublic class Outer { public static class Inner {} }\n",
            ),
            // `repo` is only a directory, not a declared package.
            (
                "src/repo/Items.java",
                "package storage;\npublic class Items {}\n",
            ),
        ]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            targets(&graph, "a/User.java"),
            ["b/Outer.java", "b/Repo.java"]
        );
    }

    #[test]
    fn csharp_qualified_names_link_only_declared_namespace_types() {
        let (graph, warnings) = graph_of(&[
            (
                "src/A/User.cs",
                "namespace A;\npublic class User {\n    public B.Repo R = new B.Repo();\n    public void F() { Console.WriteLine(1); Repo.Items.Count(); }\n}\n",
            ),
            ("src/B/Repo.cs", "namespace B;\npublic class Repo {}\n"),
            // `Repo` is only a directory, not a declared namespace.
            (
                "src/Repo/Items.cs",
                "namespace Storage;\npublic class Items {}\n",
            ),
        ]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(targets(&graph, "A/User.cs"), ["B/Repo.cs"]);
    }
}

#[cfg(test)]
mod monorepo_name_tests {
    use super::*;

    fn graph_of(files: &[(&str, &str)]) -> (Graph, Vec<String>) {
        let d = tempfile::tempdir().unwrap();
        for (rel, content) in files {
            let path = d.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let config = Config::default();
        let files = walk_files(d.path(), &config).unwrap();
        build_graph(d.path(), &files, &config).unwrap()
    }

    fn edges(graph: &Graph) -> Vec<(String, String)> {
        let name = |id| graph.node_name(id).unwrap().to_string();
        let mut out: Vec<_> = graph
            .edges
            .iter()
            .map(|e| (name(e.from), name(e.to)))
            .collect();
        out.sort();
        out
    }

    const APP: &str = "package de.x;\nimport de.x.common.Log;\npublic class App { Log l; }\n";
    const LOG: &str = "package de.x.common;\npublic class Log {}\n";

    /// Two Maven projects sharing a package stay two trees; same-named
    /// classes stay two nodes and each import binds in its own project.
    #[test]
    fn projects_sharing_a_package_keep_their_own_nodes() {
        let (graph, warnings) = graph_of(&[
            ("functions/a/pom.xml", "<project/>"),
            ("functions/a/src/main/java/de/x/App.java", APP),
            ("functions/a/src/main/java/de/x/common/Log.java", LOG),
            ("functions/b/pom.xml", "<project/>"),
            ("functions/b/src/main/java/de/x/App.java", APP),
            ("functions/b/src/main/java/de/x/common/Log.java", LOG),
        ]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            edges(&graph),
            [
                (
                    "functions/a/de/x/App.java".into(),
                    "functions/a/de/x/common/Log.java".into()
                ),
                (
                    "functions/b/de/x/App.java".into(),
                    "functions/b/de/x/common/Log.java".into()
                ),
            ]
        );
        assert!(
            graph.nodes.iter().all(|n| !n.name.starts_with("de")),
            "no shared tree"
        );
    }

    /// A project imports another one by class and by package wildcard.
    #[test]
    fn imports_across_projects_bind_the_declaring_project() {
        let (graph, warnings) = graph_of(&[
            ("lib/pom.xml", "<project/>"),
            (
                "lib/src/main/java/de/lib/Util.java",
                "package de.lib;\npublic class Util {}\n",
            ),
            (
                "lib/src/main/java/de/lib/More.java",
                "package de.lib;\npublic class More {}\n",
            ),
            ("app/pom.xml", "<project/>"),
            (
                "app/src/main/java/de/app/Main.java",
                "package de.app;\nimport de.lib.Util;\npublic class Main {}\n",
            ),
            (
                "app/src/main/java/de/app/Star.java",
                "package de.app;\nimport de.lib.*;\npublic class Star {}\n",
            ),
        ]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            edges(&graph),
            [
                ("app/de/app/Main.java".into(), "lib/de/lib/Util.java".into()),
                ("app/de/app/Star.java".into(), "lib/de/lib/*".into()),
            ]
        );
    }

    /// C# projects are found by their `.csproj`, PHP ones by `composer.json`.
    #[test]
    fn csharp_and_php_projects_prefix_their_namespaces() {
        let (graph, _) = graph_of(&[
            ("svc/A/A.csproj", "<Project/>"),
            ("svc/A/Log.cs", "namespace Shared;\npublic class Log {}\n"),
            ("svc/B/B.csproj", "<Project/>"),
            ("svc/B/Log.cs", "namespace Shared;\npublic class Log {}\n"),
            ("web/composer.json", "{}"),
            (
                "web/src/Log.php",
                "<?php\nnamespace Shared;\nclass Log {}\n",
            ),
        ]);
        let mut files: Vec<_> = graph
            .nodes
            .iter()
            .filter(|n| n.kind == svelo_core::NodeKind::File)
            .map(|n| n.name.as_str())
            .collect();
        files.sort();
        assert_eq!(
            files,
            [
                "svc/A/Shared/Log.cs",
                "svc/B/Shared/Log.cs",
                "web/Shared/Log.php"
            ]
        );
    }

    /// A project at the repository root keeps today's names.
    #[test]
    fn a_root_project_keeps_package_names() {
        let (graph, warnings) = graph_of(&[
            ("pom.xml", "<project/>"),
            ("src/main/java/de/x/App.java", APP),
            ("src/main/java/de/x/common/Log.java", LOG),
        ]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            edges(&graph),
            [("de/x/App.java".into(), "de/x/common/Log.java".into())]
        );
    }
}

#[cfg(test)]
mod acd_gate_tests {
    use super::*;
    use svelo_core::Status;

    /// a/x.ts -> a/w.ts -> b/y.ts: ACD 2.0 over the files, 1.5 over modules a -> b.
    fn chain() -> Graph {
        let mut builder = GraphBuilder::new();
        let ids = ["a/x.ts", "a/w.ts", "b/y.ts"].map(|path| builder.ensure_path(path, Some("ts")));
        for pair in ids.windows(2) {
            let evidence = Ref {
                file: "a/x.ts".into(),
                line: 1,
                raw: "import".into(),
            };
            builder.edge(pair[0], pair[1], evidence).unwrap();
        }
        builder.build("/".into())
    }

    fn acd_gate(max_acd: f32, level: Level) -> (Option<Vec<String>>, Status) {
        let mut config = Config::default();
        config.modules.depth = 0;
        config.rules.max_acd = max_acd;
        let report = build_report(&chain(), &config, level).unwrap();
        let gate = report.findings.iter().find(|f| f.id == "metric-max-acd");
        (gate.map(|f| f.nodes.clone()), report.summary.status)
    }

    #[test]
    fn acd_gate_reads_the_module_view_at_every_level() {
        let modules = vec!["a".to_string(), "b".to_string()];
        for level in [Level::Module, Level::File] {
            assert_eq!(acd_gate(1.2, level), (Some(modules.clone()), Status::Fail));
            assert_eq!(acd_gate(1.7, level), (None, Status::Pass), "{level:?}");
            assert_eq!(acd_gate(0.0, level), (None, Status::Pass));
        }
        let mut config = Config::default();
        config.modules.depth = 0;
        let file_view = build_report(&chain(), &config, Level::File).unwrap();
        assert_eq!(
            file_view.summary.acd, 2.0,
            "the file view alone would trip 1.7"
        );
    }
}
