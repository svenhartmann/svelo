//! Node names of the extracted files (Kap. 6 step 4), kept with the graph.
//!
//! Graph nodes carry no source path, so every consumer that joins walked
//! files to file nodes needs the name each file was given. The build records
//! it once; the graph cache stores it next to the graph, and consumers that
//! hold the map no longer read and extract every file a second time.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use svelo_core::{Graph, SveloError};
use svelo_extract::{Extraction, Extractor, SourceFile, extractor_for};

/// Graph node name of every extracted file, keyed by its walked `rel_path`.
/// A `rel_path` the walk produced twice (lossy display paths) is left out,
/// so its files are named by extracting them again.
pub type SourceNames = BTreeMap<String, String>;

/// Compact symbol declaration index (`<module_path>/<stem>` -> `rel_path`)
/// stored in cache schema v10 for fast incremental resolution.
pub type DeclIndex = BTreeMap<String, String>;

/// A full graph, plus the [`SourceNames`] of the run that built it when the
/// caller has them. A bare `&Graph` converts too: its names are re-extracted.
#[derive(Debug, Clone, Copy)]
pub struct NamedGraph<'a> {
    pub graph: &'a Graph,
    pub names: Option<&'a SourceNames>,
}

impl<'a> From<&'a Graph> for NamedGraph<'a> {
    fn from(graph: &'a Graph) -> Self {
        NamedGraph { graph, names: None }
    }
}

impl<'a> From<(&'a Graph, &'a SourceNames)> for NamedGraph<'a> {
    fn from((graph, names): (&'a Graph, &'a SourceNames)) -> Self {
        NamedGraph {
            graph,
            names: Some(names),
        }
    }
}

/// The [`SourceNames`] of `(rel_path, node_name)` pairs.
pub(super) fn names<'a>(files: impl Iterator<Item = (&'a str, &'a str)>) -> SourceNames {
    let mut names = SourceNames::new();
    let mut twice = BTreeSet::new();
    for (rel_path, node_name) in files {
        if names.insert(rel_path.into(), node_name.into()).is_some() {
            twice.insert(rel_path);
        }
    }
    names.retain(|path, _| !twice.contains(path.as_str()));
    names
}

/// Build the compact declaration index (`<module>/<stem>` -> `rel_path`)
/// from extracted declarations and `(stripped, rel_path)` pairs.
pub(super) fn decl_index<'a>(
    declarations: &[svelo_extract::Declaration],
    rel_by_stripped: &BTreeMap<&'a str, &'a str>,
) -> DeclIndex {
    let mut index = DeclIndex::new();
    for decl in declarations {
        let base = decl.file.rsplit('/').next().unwrap_or(&decl.file);
        let stem = match base.rsplit_once('.') {
            Some((s, _)) if !s.is_empty() => s,
            _ => base,
        };
        let key = if decl.module_path.is_empty() {
            stem.to_string()
        } else {
            format!("{}/{stem}", decl.module_path)
        };
        let rel = rel_by_stripped
            .get(decl.file.as_str())
            .copied()
            .unwrap_or(decl.file.as_str());
        index.entry(key).or_insert_with(|| rel.to_string());
    }
    index
}

pub(crate) use svelo_extract::{file_node_name, project_prefix};

/// The graph node name of one walked file, `None` without a registered
/// extractor. Taken from `names` when the build recorded it; otherwise the
/// file is extracted again from `content`, or from disk when that is `None`.
pub(crate) fn source_node_name(
    file: &SourceFile,
    stripped: &str,
    names: Option<&SourceNames>,
    content: Option<&str>,
) -> Result<Option<String>, SveloError> {
    let Some(extractor) = extractor_for(file.lang) else {
        return Ok(None);
    };
    if let Some(name) = names.and_then(|names| names.get(&file.rel_path)) {
        return Ok(Some(name.clone()));
    }
    let read;
    let content = match content {
        Some(content) => content,
        None => {
            read = String::from_utf8_lossy(&fs::read(&file.path)?).into_owned();
            &read
        }
    };
    let extraction = extract(extractor.as_ref(), stripped, content);
    Ok(Some(file_node_name(
        file,
        stripped,
        &extraction.declarations,
    )))
}

/// One extractor pass; tests count the passes to prove the names are reused.
pub(super) fn extract(extractor: &dyn Extractor, stripped: &str, content: &str) -> Extraction {
    #[cfg(test)]
    extractions::bump();
    extractor.extract(stripped, content)
}

#[cfg(test)]
pub(crate) mod extractions {
    use std::cell::Cell;

    thread_local!(static PASSES: Cell<usize> = const { Cell::new(0) });

    pub(super) fn bump() {
        PASSES.with(|passes| passes.set(passes.get() + 1));
    }

    /// Extractor passes on this thread so far.
    pub(crate) fn count() -> usize {
        PASSES.with(Cell::get)
    }
}
