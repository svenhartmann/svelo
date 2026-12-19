//! Opaque Rust module detection (external glob re-exports and module-generating macros).
use std::collections::{BTreeMap, BTreeSet};

use syn::{UseTree, Visibility};

pub(super) struct PubGlob {
    pub(super) module: Vec<String>,
    pub(super) prefix: Vec<String>,
    pub(super) leading_colon: bool,
}

/// Whether a `use` item's visibility re-exports its targets outside the defining module.
pub(super) fn is_reexport_vis(vis: &Visibility) -> bool {
    match vis {
        Visibility::Public(_) => true,
        Visibility::Restricted(r) => !r.path.is_ident("self"),
        Visibility::Inherited => false,
    }
}

/// Whether a macro path names a module-generating macro (`include_modules!`, `include!`, `include_proto!`).
pub(super) fn is_opaque_macro(path: &syn::Path) -> bool {
    path.segments.last().is_some_and(|seg| {
        seg.ident == "include_modules" || seg.ident == "include" || seg.ident == "include_proto"
    })
}

/// Record every glob branch inside a re-exporting `use` tree.
pub(super) fn collect_pub_globs(
    tree: &UseTree,
    leading_colon: bool,
    module: &[String],
    out: &mut Vec<PubGlob>,
) {
    collect_globs_inner(tree, Vec::new(), leading_colon, module, out);
}

fn collect_globs_inner(
    tree: &UseTree,
    mut prefix: Vec<String>,
    leading_colon: bool,
    module: &[String],
    out: &mut Vec<PubGlob>,
) {
    match tree {
        UseTree::Path(path) => {
            prefix.push(path.ident.to_string());
            collect_globs_inner(&path.tree, prefix, leading_colon, module, out);
        }
        UseTree::Group(group) => {
            for item in &group.items {
                collect_globs_inner(item, prefix.clone(), leading_colon, module, out);
            }
        }
        UseTree::Glob(_) => {
            out.push(PubGlob {
                module: module.to_vec(),
                prefix,
                leading_colon,
            });
        }
        UseTree::Name(_) | UseTree::Rename(_) => {}
    }
}

/// Mark modules opaque when they re-export a non-local glob or glob-re-export an opaque module.
pub(super) fn propagate_opaque<F>(
    pub_globs: &[PubGlob],
    opaque_modules: &mut BTreeSet<Vec<String>>,
    is_local_segment: F,
) where
    F: Fn(&[String], &str) -> bool,
{
    for _ in 0..64 {
        let mut changed = false;
        for glob in pub_globs {
            if opaque_modules.contains(&glob.module) {
                continue;
            }
            if is_external_glob(glob, &is_local_segment)
                || local_glob_target(glob).is_some_and(|t| opaque_modules.contains(&t))
            {
                changed |= opaque_modules.insert(glob.module.clone());
            }
        }
        if !changed {
            break;
        }
    }
}

fn is_external_glob<F>(glob: &PubGlob, is_local_segment: &F) -> bool
where
    F: Fn(&[String], &str) -> bool,
{
    if glob.leading_colon {
        return true;
    }
    let Some(first) = glob.prefix.first() else {
        return false;
    };
    if matches!(first.as_str(), "crate" | "self" | "super") {
        return false;
    }
    !is_local_segment(&glob.module, first)
}

fn local_glob_target(glob: &PubGlob) -> Option<Vec<String>> {
    let first = glob.prefix.first()?;
    match first.as_str() {
        "crate" => Some(glob.prefix[1..].to_vec()),
        "self" => {
            let mut target = glob.module.clone();
            target.extend_from_slice(&glob.prefix[1..]);
            Some(target)
        }
        "super" => {
            let mut target = glob.module.clone();
            let mut rest = glob.prefix.as_slice();
            while let Some((head, tail)) = rest.split_first() {
                if head != "super" {
                    break;
                }
                target.pop()?;
                rest = tail;
            }
            target.extend_from_slice(rest);
            Some(target)
        }
        _ => {
            let mut target = glob.module.clone();
            target.extend_from_slice(&glob.prefix);
            Some(target)
        }
    }
}

/// Resolve an unresolved local import against the deepest enclosing opaque module.
/// Stops at any known non-opaque module so normal modules keep reporting missing symbols.
pub(super) fn resolve_opaque(
    modules: &BTreeMap<Vec<String>, BTreeSet<String>>,
    opaque_modules: &BTreeSet<Vec<String>>,
    base: &[String],
    scope: usize,
) -> Option<String> {
    if opaque_modules.is_empty() || base.len() <= scope {
        return None;
    }
    for len in (scope..base.len()).rev() {
        let prefix = &base[..len];
        if opaque_modules.contains(prefix) {
            let files = modules.get(prefix)?;
            return (files.len() == 1).then(|| files.first().unwrap().clone());
        }
        if modules.contains_key(prefix) {
            return None;
        }
    }
    None
}
