//! Single-file in-memory graph patching for fast incremental checks (ADR 0031 T06).
//!
//! Re-extracts only the changed source files, resolves their outgoing imports
//! against the cached graph's node table and `decl_index`, and patches an
//! in-memory copy of the cached [`Graph`] without re-walking or re-reading
//! unchanged repository files.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use svelo_core::{Edge, Graph, Node, NodeId, NodeKind, Ref, SveloError};
use svelo_extract::{
    DeclMap, Declaration, Lang, RawImport, SourceFile, SymbolTarget, TargetSpec, extractor_for,
    file_node_name, lang_name, resolve_relative, strip_root,
};
use svelo_flow_common::text_decode::{Decoded, decode_text};

use crate::cache::CacheEntry;

/// One unresolved import encountered during incremental resolution.
#[derive(Debug, Clone)]
pub(crate) struct PatchDiagnostic {
    pub(crate) file: String,
    pub(crate) line: Option<u32>,
    pub(crate) message: String,
}

/// Output of patching a cached graph for one set of changed files.
pub(crate) struct PatchOutcome {
    pub(crate) graph: Graph,
    pub(crate) touched_nodes: BTreeSet<String>,
    pub(crate) diagnostics: Vec<PatchDiagnostic>,
}

struct ChangedFile {
    node_id: NodeId,
    rel_path: String,
    stripped: String,
    lang: Lang,
    imports: Vec<RawImport>,
}

struct ResolveTables {
    source_roots: Vec<String>,
    node_by_name: HashMap<String, NodeId>,
    module_by_name: HashMap<String, NodeId>,
    stripped_to_node: HashMap<String, NodeId>,
    stem_to_files: BTreeMap<String, Vec<String>>,
    dirs: BTreeSet<String>,
    declarations: Vec<Declaration>,
    all_stripped: Vec<String>,
}

/// Patch an in-memory clone of `entry.graph` for `rel_paths` only.
pub(crate) fn patch_cached_graph(
    root: &Path,
    entry: &CacheEntry,
    source_roots: &[String],
    rel_paths: &[String],
) -> Result<PatchOutcome, SveloError> {
    let mut graph = entry.graph.clone();
    let mut tables = ResolveTables::build(&graph, entry, source_roots);
    let mut extracted = Vec::new();
    let mut deleted_ids = HashSet::new();
    let mut touched_nodes = BTreeSet::new();

    for rel_path in rel_paths {
        extract_changed(
            root,
            entry,
            rel_path,
            &mut graph,
            &mut tables,
            (&mut extracted, &mut deleted_ids, &mut touched_nodes),
        )?;
    }

    let decl_map = DeclMap::new(&tables.declarations, &tables.all_stripped);
    let replaced: HashSet<NodeId> = extracted
        .iter()
        .map(|f| f.node_id)
        .chain(deleted_ids.iter().copied())
        .collect();
    graph
        .edges
        .retain(|e| !replaced.contains(&e.from) && !deleted_ids.contains(&e.to));

    let mut diagnostics = Vec::new();
    for file in &extracted {
        patch_file_edges(file, &decl_map, &mut tables, &mut graph, &mut diagnostics);
    }
    graph.edges.sort_by_key(|e| (e.from, e.to));

    Ok(PatchOutcome {
        graph,
        touched_nodes,
        diagnostics,
    })
}

impl ResolveTables {
    fn build(graph: &Graph, entry: &CacheEntry, source_roots: &[String]) -> Self {
        let mut node_by_name = HashMap::new();
        let mut module_by_name = HashMap::new();
        for node in &graph.nodes {
            match node.kind {
                NodeKind::File => {
                    node_by_name.insert(node.name.clone(), node.id);
                }
                NodeKind::Module => {
                    module_by_name.insert(node.name.clone(), node.id);
                }
            }
        }
        let declarations = entry
            .decl_index
            .iter()
            .map(|(sym, rel)| Declaration {
                module_path: parent_dir(sym).to_string(),
                file: strip_root(rel, source_roots),
            })
            .collect();
        let mut tables = Self {
            source_roots: source_roots.to_vec(),
            node_by_name,
            module_by_name,
            stripped_to_node: HashMap::new(),
            stem_to_files: BTreeMap::new(),
            dirs: BTreeSet::new(),
            declarations,
            all_stripped: Vec::new(),
        };
        for (rel, node_name) in &entry.source_names {
            if let Some(&id) = tables.node_by_name.get(node_name) {
                let stripped = strip_root(rel, source_roots);
                tables.record_path(&stripped, id);
            }
        }
        for node in &graph.nodes {
            if node.kind == NodeKind::File && !tables.stripped_to_node.contains_key(&node.name) {
                tables.record_path(&node.name, node.id);
            }
        }
        tables
    }

    fn record_path(&mut self, stripped: &str, id: NodeId) {
        if self
            .stripped_to_node
            .insert(stripped.to_string(), id)
            .is_some()
        {
            return;
        }
        self.all_stripped.push(stripped.to_string());
        let entry = self.stem_to_files.entry(stem_path(stripped)).or_default();
        if !entry.iter().any(|p| p == stripped) {
            entry.push(stripped.to_string());
        }
        let mut dir = parent_dir(stripped);
        loop {
            self.dirs.insert(dir.to_string());
            if dir.is_empty() {
                break;
            }
            dir = parent_dir(dir);
        }
    }

    fn ensure_file_node(&mut self, graph: &mut Graph, name: &str, lang: &str) -> NodeId {
        if let Some(&id) = self.node_by_name.get(name) {
            return id;
        }
        let parent = self.ensure_module_chain(graph, parent_dir(name));
        let id = NodeId(graph.nodes.len() as u32);
        graph.nodes.push(Node {
            id,
            name: name.to_string(),
            kind: NodeKind::File,
            parent,
            lang: Some(lang.to_string()),
        });
        self.node_by_name.insert(name.to_string(), id);
        id
    }

    fn ensure_pseudo_node(&mut self, graph: &mut Graph, module: &str) -> NodeId {
        let pseudo = if module.is_empty() {
            "*".to_string()
        } else {
            format!("{module}/*")
        };
        if let Some(&id) = self.node_by_name.get(&pseudo) {
            return id;
        }
        let parent = self.ensure_module_chain(graph, module);
        let id = NodeId(graph.nodes.len() as u32);
        graph.nodes.push(Node {
            id,
            name: pseudo.clone(),
            kind: NodeKind::File,
            parent,
            lang: None,
        });
        self.node_by_name.insert(pseudo, id);
        id
    }

    fn ensure_module_chain(&mut self, graph: &mut Graph, dir: &str) -> Option<NodeId> {
        if dir.is_empty() {
            return None;
        }
        if let Some(&id) = self.module_by_name.get(dir) {
            return Some(id);
        }
        let parent = self.ensure_module_chain(graph, parent_dir(dir));
        let id = NodeId(graph.nodes.len() as u32);
        graph.nodes.push(Node {
            id,
            name: dir.to_string(),
            kind: NodeKind::Module,
            parent,
            lang: None,
        });
        self.module_by_name.insert(dir.to_string(), id);
        Some(id)
    }
}

fn extract_changed(
    root: &Path,
    entry: &CacheEntry,
    rel_path: &str,
    graph: &mut Graph,
    tables: &mut ResolveTables,
    out: (
        &mut Vec<ChangedFile>,
        &mut HashSet<NodeId>,
        &mut BTreeSet<String>,
    ),
) -> Result<(), SveloError> {
    let (extracted, deleted_ids, touched_nodes) = out;
    let abs = root.join(rel_path);
    let stripped = strip_root(rel_path, &tables.source_roots);
    let existing = entry
        .source_names
        .get(rel_path)
        .and_then(|name| tables.node_by_name.get(name))
        .or_else(|| tables.stripped_to_node.get(&stripped))
        .copied();

    if !abs.exists() {
        if let Some(id) = existing {
            deleted_ids.insert(id);
            if let Some(name) = graph.node_name(id) {
                touched_nodes.insert(name.to_string());
            }
        }
        return Ok(());
    }

    let Some(lang) = Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .and_then(Lang::from_extension)
    else {
        return Ok(());
    };
    let bytes = fs::read(&abs)?;
    let content = match decode_text(&bytes) {
        Decoded::Clean(text) | Decoded::Lossy(text) => text,
        Decoded::Unreadable => String::from_utf8_lossy(&bytes).into_owned(),
    };
    let (imports, declarations) = extract_one(lang, &stripped, &content);
    let sf = SourceFile {
        path: abs,
        rel_path: rel_path.to_string(),
        lang,
        project: String::new(),
    };
    let node_name = file_node_name(&sf, &stripped, &declarations);
    let node_id = match existing {
        Some(id) if graph.node_name(id) == Some(node_name.as_str()) => id,
        Some(old_id) => {
            deleted_ids.insert(old_id);
            tables.ensure_file_node(graph, &node_name, lang_name(lang))
        }
        None => tables.ensure_file_node(graph, &node_name, lang_name(lang)),
    };
    touched_nodes.insert(node_name);
    tables.declarations.extend(declarations);
    tables.record_path(&stripped, node_id);
    extracted.push(ChangedFile {
        node_id,
        rel_path: rel_path.to_string(),
        stripped,
        lang,
        imports,
    });
    Ok(())
}

fn extract_one(lang: Lang, stripped: &str, content: &str) -> (Vec<RawImport>, Vec<Declaration>) {
    if lang == Lang::Rust {
        return (extract_rust_local_imports(stripped, content), Vec::new());
    }
    match extractor_for(lang) {
        Some(ex) => {
            let ext = ex.extract(stripped, content);
            (ext.imports, ext.declarations)
        }
        None => (Vec::new(), Vec::new()),
    }
}

/// Lightweight single-file Rust `use`/`mod` scanner for fast incremental checks.
fn extract_rust_local_imports(stripped: &str, content: &str) -> Vec<RawImport> {
    let mut out = Vec::new();
    for (idx, raw_line) in content.lines().enumerate() {
        let trimmed = raw_line.trim();
        let line = (idx + 1) as u32;
        if let Some(rest) = strip_rust_prefix(trimmed, "use ") {
            let path_part = rest.split(';').next().unwrap_or(rest).trim();
            if path_part.starts_with("crate::")
                || path_part.starts_with("super::")
                || path_part.starts_with("self::")
            {
                let norm = path_part
                    .split('{')
                    .next()
                    .unwrap_or(path_part)
                    .trim_end_matches("::")
                    .replace("::", "/");
                out.push(RawImport {
                    source: stripped.to_string(),
                    target: TargetSpec::Symbol {
                        path: norm,
                        stem: None,
                    },
                    line,
                    raw: raw_line.to_string(),
                });
            }
        } else if let Some(rest) = strip_rust_prefix(trimmed, "mod ")
            && let Some(name) = rest.strip_suffix(';')
        {
            let name = name.trim();
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                out.push(RawImport {
                    source: stripped.to_string(),
                    target: TargetSpec::Path(format!("./{name}")),
                    line,
                    raw: raw_line.to_string(),
                });
            }
        }
    }
    out
}

fn strip_rust_prefix<'a>(line: &'a str, kw: &str) -> Option<&'a str> {
    let line = line
        .strip_prefix("pub(crate) ")
        .or_else(|| line.strip_prefix("pub(super) "))
        .or_else(|| line.strip_prefix("pub "))
        .unwrap_or(line);
    line.strip_prefix(kw)
}

fn patch_file_edges(
    file: &ChangedFile,
    decl_map: &DeclMap,
    tables: &mut ResolveTables,
    graph: &mut Graph,
    diagnostics: &mut Vec<PatchDiagnostic>,
) {
    let mut grouped: BTreeMap<NodeId, Vec<Ref>> = BTreeMap::new();
    for raw in &file.imports {
        let target = resolve_import(raw, file, decl_map, tables, graph);
        match target {
            Some(to) if to != file.node_id => {
                grouped.entry(to).or_default().push(Ref {
                    file: file.stripped.clone(),
                    line: raw.line,
                    raw: raw.raw.clone(),
                });
            }
            Some(_) => {}
            None => record_unresolved(raw, file, diagnostics),
        }
    }
    for (to, mut refs) in grouped {
        refs.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.line.cmp(&b.line)));
        let count = refs.len() as u64;
        graph.edges.push(Edge {
            from: file.node_id,
            to,
            count: Some(count),
            refs,
        });
    }
}

fn record_unresolved(raw: &RawImport, file: &ChangedFile, diagnostics: &mut Vec<PatchDiagnostic>) {
    let system_cpp = file.lang == Lang::Cpp && matches!(raw.target, TargetSpec::Symbol { .. });
    if system_cpp || matches!(raw.target, TargetSpec::Qualified(_)) {
        return;
    }
    let spec = match &raw.target {
        TargetSpec::Path(p) => p.clone(),
        TargetSpec::Symbol { path, stem } => stem
            .as_ref()
            .map_or_else(|| path.clone(), |s| format!("{path}/{s}")),
        TargetSpec::Qualified(segs) => segs.join("."),
    };
    diagnostics.push(PatchDiagnostic {
        file: file.rel_path.clone(),
        line: Some(raw.line),
        message: format!("unresolved import `{spec}` during incremental check"),
    });
}

fn resolve_import(
    raw: &RawImport,
    file: &ChangedFile,
    decl_map: &DeclMap,
    tables: &mut ResolveTables,
    graph: &mut Graph,
) -> Option<NodeId> {
    if file.lang == Lang::Py {
        return resolve_python(raw, tables, graph);
    }
    if file.lang == Lang::Rust {
        return resolve_rust(raw, file, tables);
    }
    match &raw.target {
        TargetSpec::Path(spec) => resolve_path_spec(spec, file, tables, graph),
        TargetSpec::Symbol { path, stem } => {
            resolve_symbol_spec(path, stem.as_deref(), file.lang, decl_map, tables, graph)
        }
        TargetSpec::Qualified(segments) => (1..segments.len())
            .rev()
            .find_map(|split| {
                decl_map.declared_file(&segments[..split].join("/"), &segments[split])
            })
            .and_then(|f| tables.stripped_to_node.get(&f).copied()),
    }
}

fn resolve_path_spec(
    spec: &str,
    file: &ChangedFile,
    tables: &mut ResolveTables,
    graph: &mut Graph,
) -> Option<NodeId> {
    let resolved = if matches!(spec.split('/').next(), Some("." | "..")) {
        let real = resolve_relative(&file.rel_path, spec)?;
        strip_root(&real, &tables.source_roots)
    } else {
        resolve_relative(&file.stripped, spec)?
    };
    let indexed = format!("{resolved}/index");
    let found = tables.stem_to_files.get(&resolved).or_else(|| {
        matches!(file.lang, Lang::Js | Lang::Ts)
            .then(|| tables.stem_to_files.get(&indexed))
            .flatten()
    });
    match found {
        Some(files) if files.len() == 1 => tables.stripped_to_node.get(&files[0]).copied(),
        Some(_) => Some(tables.ensure_pseudo_node(graph, parent_dir(&resolved))),
        None if tables.dirs.contains(&resolved) => {
            Some(tables.ensure_pseudo_node(graph, &resolved))
        }
        None => None,
    }
}

fn resolve_symbol_spec(
    path: &str,
    stem: Option<&str>,
    lang: Lang,
    decl_map: &DeclMap,
    tables: &mut ResolveTables,
    graph: &mut Graph,
) -> Option<NodeId> {
    match decl_map.resolve_symbol(path, stem) {
        SymbolTarget::File(f) => tables.stripped_to_node.get(&f).copied(),
        SymbolTarget::Module(m) => Some(tables.ensure_pseudo_node(graph, &m)),
        SymbolTarget::External
            if matches!(lang, Lang::Java | Lang::Kotlin | Lang::Scala)
                || (lang == Lang::CSharp && stem.is_some()) =>
        {
            let mut scope = path;
            while let Some((parent, outer)) = scope.rsplit_once('/') {
                if let SymbolTarget::File(f) = decl_map.resolve_symbol(parent, Some(outer)) {
                    return tables.stripped_to_node.get(&f).copied();
                }
                scope = parent;
            }
            None
        }
        SymbolTarget::External => None,
    }
}

fn resolve_python(
    raw: &RawImport,
    tables: &mut ResolveTables,
    graph: &mut Graph,
) -> Option<NodeId> {
    let module_file = |path: &str, map: &HashMap<String, NodeId>| {
        let prefix = if path.is_empty() {
            String::new()
        } else {
            format!("{path}/")
        };
        map.get(&format!("{path}.py"))
            .or_else(|| map.get(&format!("{prefix}__init__.py")))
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
            let fallback = parent_dir(&target).to_string();
            (target, Some(fallback))
        }
        TargetSpec::Symbol { path, stem } => {
            let target = stem
                .as_ref()
                .map_or_else(|| path.clone(), |s| format!("{path}/{s}"));
            let fallback =
                (raw.raw.split_whitespace().next() == Some("from")).then(|| path.clone());
            (target, fallback)
        }
    };
    module_file(&target, &tables.stripped_to_node)
        .or_else(|| {
            fallback
                .as_deref()
                .and_then(|p| module_file(p, &tables.stripped_to_node))
        })
        .or_else(|| {
            tables
                .dirs
                .contains(&target)
                .then(|| tables.ensure_pseudo_node(graph, &target))
        })
}

fn resolve_rust(raw: &RawImport, file: &ChangedFile, tables: &ResolveTables) -> Option<NodeId> {
    let crate_src = rust_crate_src_dir(&file.stripped);
    let candidate = match &raw.target {
        TargetSpec::Path(spec) => resolve_relative(&file.stripped, spec)?,
        TargetSpec::Symbol { path, .. } => {
            if let Some(rest) = path.strip_prefix("crate/") {
                join_non_empty(crate_src, rest)
            } else if let Some(rest) = path.strip_prefix("self/") {
                join_non_empty(parent_dir(&file.stripped), rest)
            } else {
                let rest = path.strip_prefix("super/")?;
                join_non_empty(parent_dir(parent_dir(&file.stripped)), rest)
            }
        }
        TargetSpec::Qualified(_) => return None,
    };
    let mut cur = candidate.as_str();
    loop {
        if let Some(id) = tables
            .stripped_to_node
            .get(&format!("{cur}.rs"))
            .or_else(|| tables.stripped_to_node.get(&format!("{cur}/mod.rs")))
        {
            return Some(*id);
        }
        match cur.rsplit_once('/') {
            Some((parent, _)) if !parent.is_empty() => cur = parent,
            _ => return None,
        }
    }
}

fn rust_crate_src_dir(stripped: &str) -> &str {
    if let Some(idx) = stripped.find("/src/") {
        &stripped[..idx + 4]
    } else if stripped.starts_with("src/") {
        "src"
    } else {
        ""
    }
}

fn join_non_empty(base: &str, rest: &str) -> String {
    if base.is_empty() {
        rest.to_string()
    } else {
        format!("{base}/{rest}")
    }
}

fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn stem_path(path: &str) -> String {
    let (dir, base) = match path.rsplit_once('/') {
        Some((d, b)) => (d, b),
        None => ("", path),
    };
    let stem = match base.rsplit_once('.') {
        Some((s, ext)) if !s.is_empty() && Lang::from_extension(ext).is_some() => s,
        _ => base,
    };
    join_non_empty(dir, stem)
}
