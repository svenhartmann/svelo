//! Opaque Rust module detection (external glob re-exports and module-generating macros).
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::time::Instant;

use syn::{UseTree, Visibility};

const DEADLINE_MASK: usize = 0xfff;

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

fn expired(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|d| Instant::now() >= d)
}

fn mark_opaque(
    opaque_modules: &mut BTreeSet<Vec<String>>,
    queue: &mut VecDeque<Vec<String>>,
    module: &[String],
) {
    if opaque_modules.insert(module.to_vec()) {
        queue.push_back(module.to_vec());
    }
}

/// Mark modules opaque when they re-export a non-local glob or glob-re-export an opaque module.
/// Returns `None` if `deadline` passes before propagation finishes.
pub(super) fn propagate_opaque<F>(
    pub_globs: &[PubGlob],
    opaque_modules: &mut BTreeSet<Vec<String>>,
    deadline: Option<Instant>,
    mut is_local_segment: F,
) -> Option<()>
where
    F: FnMut(&[String], &str) -> bool,
{
    if pub_globs.is_empty() {
        return Some(());
    }
    let mut seen: HashSet<(&[String], &[String], bool)> = HashSet::new();
    let mut local_cache: HashMap<(&[String], &str), bool> = HashMap::new();
    let mut dependents: HashMap<Vec<String>, Vec<Vec<String>>> = HashMap::new();
    let mut queue: VecDeque<Vec<String>> = opaque_modules.iter().cloned().collect();
    for (step, glob) in pub_globs.iter().enumerate() {
        if step & DEADLINE_MASK == 0 && expired(deadline) {
            return None;
        }
        if !seen.insert((&glob.module, &glob.prefix, glob.leading_colon))
            || opaque_modules.contains(&glob.module)
        {
            continue;
        }
        if is_external_glob(glob, &mut local_cache, &mut is_local_segment) {
            mark_opaque(opaque_modules, &mut queue, &glob.module);
            continue;
        }
        let Some(target) = local_glob_target(glob) else {
            continue;
        };
        if opaque_modules.contains(&target) {
            mark_opaque(opaque_modules, &mut queue, &glob.module);
        } else {
            dependents
                .entry(target)
                .or_default()
                .push(glob.module.clone());
        }
    }
    propagate_bfs(&mut dependents, opaque_modules, &mut queue, deadline)
}

fn propagate_bfs(
    dependents: &mut HashMap<Vec<String>, Vec<Vec<String>>>,
    opaque_modules: &mut BTreeSet<Vec<String>>,
    queue: &mut VecDeque<Vec<String>>,
    deadline: Option<Instant>,
) -> Option<()> {
    let mut steps = 0usize;
    while let Some(module) = queue.pop_front() {
        let Some(parents) = dependents.remove(&module) else {
            continue;
        };
        for parent in parents {
            steps += 1;
            if steps & DEADLINE_MASK == 0 && expired(deadline) {
                return None;
            }
            if opaque_modules.insert(parent.clone()) {
                queue.push_back(parent);
            }
        }
    }
    Some(())
}

fn is_external_glob<'a, F>(
    glob: &'a PubGlob,
    local_cache: &mut HashMap<(&'a [String], &'a str), bool>,
    is_local_segment: &mut F,
) -> bool
where
    F: FnMut(&[String], &str) -> bool,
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
    let key = (glob.module.as_slice(), first.as_str());
    let local = *local_cache
        .entry(key)
        .or_insert_with(|| is_local_segment(key.0, key.1));
    !local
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn propagate_opaque_honors_expired_deadline() {
        let globs = vec![PubGlob {
            module: vec!["m".into()],
            prefix: vec!["ext".into()],
            leading_colon: false,
        }];
        let mut opaque = BTreeSet::new();
        assert!(
            propagate_opaque(&globs, &mut opaque, Some(Instant::now()), |_, _| false).is_none()
        );
        assert!(opaque.is_empty());
        assert!(propagate_opaque(&globs, &mut opaque, None, |_, _| false).is_some());
        assert!(opaque.contains(&vec!["m".to_string()]));
    }
}
