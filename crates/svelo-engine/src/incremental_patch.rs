//! Single-file in-memory graph patching for fast incremental checks (ADR 0031 T06).
//!
//! Re-extracts only the changed source files, resolves their outgoing imports
//! against the cached graph's node table and `decl_index`, and patches an
//! in-memory copy of the cached [`Graph`] without re-walking the repository.
//! Rust is the exception to re-reading: [`crate::incremental_rust`] runs the full
//! check's resolver over the affected crates.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Instant;

use svelo_core::{Edge, Graph, Node, NodeId, NodeKind, Ref, SveloError};
use svelo_extract::{
    DeclMap, Declaration, Lang, RawImport, SourceFile, SymbolTarget, TargetSpec, extractor_for,
    file_node_name, lang_name, resolve_relative, strip_root,
};
use svelo_flow_common::text_decode::{Decoded, decode_text};

use crate::cache::CacheEntry;
use crate::incremental_rust::{ChangedRust, PatchDiagnostic, RustPatch, is_walked, patch_rust};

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
    /// Source of a Rust file, empty otherwise.
    text: String,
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
    deadline: Option<Instant>,
) -> Result<Option<PatchOutcome>, SveloError> {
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
    let Some(rust) = patch_rust_files(root, entry, &tables, &extracted, deadline)? else {
        return Ok(None);
    };
    let replaced: HashSet<NodeId> = extracted
        .iter()
        .map(|f| f.node_id)
        .filter(|id| !rust.unparsed.contains(id))
        .chain(deleted_ids.iter().copied())
        .collect();
    graph
        .edges
        // A file that does not parse cannot be resolved into; keep what was.
        .retain(|e| {
            (!replaced.contains(&e.from) || rust.unparsed.contains(&e.to))
                && !deleted_ids.contains(&e.to)
        });

    graph.edges.extend(rust.edges);
    let mut diagnostics = rust.diagnostics;
    for file in &extracted {
        patch_file_edges(file, &decl_map, &mut tables, &mut graph, &mut diagnostics);
    }
    graph.edges.sort_by_key(|e| (e.from, e.to));

    Ok(Some(PatchOutcome {
        graph,
        touched_nodes,
        diagnostics,
    }))
}

fn patch_rust_files(
    root: &Path,
    entry: &CacheEntry,
    tables: &ResolveTables,
    extracted: &[ChangedFile],
    deadline: Option<Instant>,
) -> Result<Option<RustPatch>, SveloError> {
    let changed: Vec<ChangedRust> = extracted
        .iter()
        .filter(|f| f.lang == Lang::Rust)
        .map(|f| ChangedRust {
            node_id: f.node_id,
            rel_path: &f.rel_path,
            stripped: &f.stripped,
            text: &f.text,
        })
        .collect();
    patch_rust(
        root,
        entry,
        &changed,
        &tables.source_roots,
        &tables.stripped_to_node,
        deadline,
    )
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

    if !is_walked(root, rel_path) {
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
        text: if lang == Lang::Rust {
            content
        } else {
            String::new()
        },
    });
    Ok(())
}

fn extract_one(lang: Lang, stripped: &str, content: &str) -> (Vec<RawImport>, Vec<Declaration>) {
    if lang == Lang::Rust {
        return (Vec::new(), Vec::new());
    }
    match extractor_for(lang) {
        Some(ex) => {
            let ext = ex.extract(stripped, content);
            (ext.imports, ext.declarations)
        }
        None => (Vec::new(), Vec::new()),
    }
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
