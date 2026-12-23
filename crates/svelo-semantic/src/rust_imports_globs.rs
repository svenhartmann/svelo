//! Bounded glob-import expansion and compact alias storage for Rust units.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

/// Maximum newly inserted glob-expanded aliases per crate unit (>2x web-sys).
pub(crate) const MAX_GLOB_ALIASES: usize = 6_000_000;

/// Check deadline every 4,096 inner-loop steps during glob expansion.
const DEADLINE_MASK: usize = 0xfff;

/// Whether a module-scoped alias comes from one file or multiple files.
#[derive(Clone)]
pub(super) enum AliasTarget {
    One(Arc<str>),
    Many,
}

/// Module path -> (alias name -> declaring file(s)), supporting zero-alloc lookups.
#[derive(Default)]
pub(super) struct AliasMap(HashMap<Arc<[String]>, HashMap<Arc<str>, AliasTarget>>);

impl AliasMap {
    pub(super) fn insert(
        &mut self,
        module: &Arc<[String]>,
        name: Arc<str>,
        file: &Arc<str>,
    ) -> bool {
        let bucket = match self.0.get_mut(module.as_ref()) {
            Some(bucket) => bucket,
            None => self.0.entry(module.clone()).or_default(),
        };
        insert_into(bucket, &name, file)
    }

    pub(super) fn contains(&self, module: &[String], name: &str) -> bool {
        self.0.get(module).is_some_and(|m| m.contains_key(name))
    }

    pub(super) fn other_file(&self, path: &[String], exclude_file: &str) -> Option<String> {
        let (name, parent) = path.split_last()?;
        match self.0.get(parent)?.get(name.as_str())? {
            AliasTarget::One(file) if &**file != exclude_file => Some(file.to_string()),
            AliasTarget::One(_) | AliasTarget::Many => None,
        }
    }

    fn copy_names(&self, module: &[String], out: &mut Vec<Arc<str>>) {
        out.clear();
        if let Some(bucket) = self.0.get(module) {
            out.extend(bucket.keys().cloned());
        }
    }
}

/// Unit symbol tables needed to expand glob imports without coupling back to `Unit`.
pub(super) struct GlobContext<'a> {
    pub(super) names: &'a BTreeMap<Vec<String>, BTreeSet<String>>,
    pub(super) modules: &'a BTreeMap<Vec<String>, BTreeSet<String>>,
    pub(super) aliases: &'a mut AliasMap,
}

/// Outcome of expanding glob imports for one crate unit.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum GlobOutcome {
    Done,
    LimitReached(Arc<str>),
    BudgetExceeded,
}

/// Format the visible warning emitted when glob expansion hits `limit`.
pub(super) fn limit_warning(names: &BTreeMap<String, String>, file: &str, limit: usize) -> String {
    let display = names.get(file).map_or(file, String::as_str);
    format!(
        "Rust import analysis stopped expanding glob imports in {display}: exceeded {limit} aliases"
    )
}

struct GlobTracker {
    inserted: usize,
    steps: usize,
    limit: usize,
    deadline: Option<Instant>,
}

impl GlobTracker {
    fn step(&mut self, changed: bool, file: &Arc<str>) -> Option<GlobOutcome> {
        self.steps += 1;
        if self.steps & DEADLINE_MASK == 0 && expired(self.deadline) {
            return Some(GlobOutcome::BudgetExceeded);
        }
        if changed {
            self.inserted += 1;
            if self.inserted > self.limit {
                return Some(GlobOutcome::LimitReached(file.clone()));
            }
        }
        None
    }
}

type GlobTriple = (Vec<String>, Arc<[String]>, Arc<str>);

struct GlobEntry<'a> {
    module: &'a Arc<[String]>,
    path: &'a [String],
    file: &'a Arc<str>,
}

struct PassTriple {
    target: Vec<String>,
    dst: Arc<[String]>,
    file: Arc<str>,
    is_new: bool,
}

fn expired(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|d| Instant::now() >= d)
}

fn insert_into(
    bucket: &mut HashMap<Arc<str>, AliasTarget>,
    name: &Arc<str>,
    file: &Arc<str>,
) -> bool {
    match bucket.get_mut(name.as_ref()) {
        Some(target @ AliasTarget::One(_)) => {
            if matches!(target, AliasTarget::One(existing) if **existing != **file) {
                *target = AliasTarget::Many;
                return true;
            }
            false
        }
        Some(AliasTarget::Many) => false,
        None => {
            bucket.insert(name.clone(), AliasTarget::One(file.clone()));
            true
        }
    }
}

fn apply_names(
    bucket: &mut HashMap<Arc<str>, AliasTarget>,
    names: &[Arc<str>],
    file: &Arc<str>,
    tracker: &mut GlobTracker,
) -> Result<bool, GlobOutcome> {
    if bucket.is_empty() {
        let room = tracker
            .limit
            .saturating_sub(tracker.inserted)
            .saturating_add(1);
        bucket.reserve(names.len().min(room));
    }
    let mut changed = false;
    for name in names {
        let hit = insert_into(bucket, name, file);
        changed |= hit;
        if let Some(stop) = tracker.step(hit, file) {
            return Err(stop);
        }
    }
    Ok(changed)
}

fn mark_self_aliases(
    bucket: &mut HashMap<Arc<str>, AliasTarget>,
    file: &Arc<str>,
    tracker: &mut GlobTracker,
) -> Result<bool, GlobOutcome> {
    let mut changed = false;
    for target in bucket.values_mut() {
        let hit = matches!(target, AliasTarget::One(existing) if **existing != **file);
        if hit {
            *target = AliasTarget::Many;
            changed = true;
        }
        if let Some(stop) = tracker.step(hit, file) {
            return Err(stop);
        }
    }
    Ok(changed)
}

fn apply_triple(
    aliases: &mut AliasMap,
    base: &HashMap<Vec<String>, Vec<Arc<str>>>,
    triple: &PassTriple,
    scratch: &mut Vec<Arc<str>>,
    tracker: &mut GlobTracker,
) -> Result<bool, GlobOutcome> {
    let self_glob = triple.target.as_slice() == &*triple.dst;
    if !self_glob {
        aliases.copy_names(&triple.target, scratch);
    }
    let base_names = triple.is_new.then(|| base.get(&triple.target)).flatten();
    let has_aliases = if self_glob {
        aliases.0.contains_key(triple.dst.as_ref())
    } else {
        !scratch.is_empty()
    };
    if base_names.is_none() && !has_aliases {
        return Ok(false);
    }
    let bucket = match aliases.0.get_mut(triple.dst.as_ref()) {
        Some(bucket) => bucket,
        None => aliases.0.entry(triple.dst.clone()).or_default(),
    };
    let mut changed = false;
    if let Some(names) = base_names {
        changed |= apply_names(bucket, names, &triple.file, tracker)?;
    }
    if self_glob {
        changed |= mark_self_aliases(bucket, &triple.file, tracker)?;
    } else if !scratch.is_empty() {
        changed |= apply_names(bucket, scratch, &triple.file, tracker)?;
    }
    Ok(changed)
}

fn unique_globs<'a>(
    globs: impl IntoIterator<Item = (&'a Arc<[String]>, &'a [String], &'a Arc<str>)>,
) -> Vec<GlobEntry<'a>> {
    let mut seen: HashSet<(&[String], &[String], &str)> = HashSet::new();
    let mut out = Vec::new();
    for (module, path, file) in globs {
        if path.last().is_some_and(|p| p == "*")
            && seen.insert((module.as_ref(), path, file.as_ref()))
        {
            out.push(GlobEntry { module, path, file });
        }
    }
    out
}

fn build_base_children(ctx: &GlobContext<'_>) -> HashMap<Vec<String>, Vec<Arc<str>>> {
    let mut children: HashMap<Vec<String>, Vec<Arc<str>>> = HashMap::new();
    for path in ctx.names.keys().chain(ctx.modules.keys()) {
        if let Some((last, parent)) = path.split_last() {
            let name: Arc<str> = Arc::from(last.as_str());
            match children.get_mut(parent) {
                Some(list) => list.push(name),
                None => {
                    children.insert(parent.to_vec(), vec![name]);
                }
            }
        }
    }
    for list in children.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    children
}

fn glob_target(ctx: &GlobContext<'_>, module: &[String], path: &[String]) -> Option<Vec<String>> {
    let mut base = Vec::new();
    let rest = match path.first().map(String::as_str) {
        Some("crate") => &path[1..],
        Some("self") => {
            base.extend_from_slice(module);
            &path[1..]
        }
        Some("super") => {
            base.extend_from_slice(module);
            let supers = path.iter().take_while(|p| *p == "super").count();
            if supers > base.len() {
                return None;
            }
            base.truncate(base.len() - supers);
            &path[supers..]
        }
        Some(first) => {
            let mut scoped = module.to_vec();
            scoped.push(first.to_owned());
            if !(ctx.names.contains_key(&scoped)
                || ctx.modules.contains_key(&scoped)
                || ctx.aliases.contains(module, first))
            {
                return None;
            }
            base.extend_from_slice(module);
            path
        }
        None => &[],
    };
    base.extend_from_slice(rest);
    if base.last().is_some_and(|p| p == "*") {
        base.pop();
    }
    ctx.modules.contains_key(&base).then_some(base)
}

fn collect_pass_triples(
    ctx: &GlobContext<'_>,
    globs: &[GlobEntry<'_>],
    applied: &HashSet<GlobTriple>,
    dirty: &HashSet<Vec<String>>,
    deadline: Option<Instant>,
) -> Result<Vec<PassTriple>, GlobOutcome> {
    let mut seen = HashSet::new();
    let mut triples = Vec::new();
    for (step, entry) in globs.iter().enumerate() {
        if step & DEADLINE_MASK == 0 && expired(deadline) {
            return Err(GlobOutcome::BudgetExceeded);
        }
        let Some(target) = glob_target(ctx, entry.module, entry.path) else {
            continue;
        };
        let key = (target, entry.module.clone(), entry.file.clone());
        if !seen.insert(key.clone()) {
            continue;
        }
        let is_new = !applied.contains(&key);
        if is_new || dirty.contains(&key.0) {
            triples.push(PassTriple {
                target: key.0,
                dst: key.1,
                file: key.2,
                is_new,
            });
        }
    }
    Ok(triples)
}

/// Bind glob imports until nothing changes, bounded by `limit` new aliases and `deadline`.
pub(super) fn propagate_globs<'a>(
    ctx: GlobContext<'_>,
    globs: impl IntoIterator<Item = (&'a Arc<[String]>, &'a [String], &'a Arc<str>)>,
    deadline: Option<Instant>,
    limit: usize,
) -> GlobOutcome {
    let globs = unique_globs(globs);
    if globs.is_empty() {
        return GlobOutcome::Done;
    }
    let base = build_base_children(&ctx);
    let mut applied = HashSet::new();
    let mut dirty = HashSet::new();
    let mut scratch = Vec::new();
    let mut tracker = GlobTracker {
        inserted: 0,
        steps: 0,
        limit,
        deadline,
    };
    for _ in 0..64 {
        let triples = match collect_pass_triples(&ctx, &globs, &applied, &dirty, deadline) {
            Ok(t) if t.is_empty() => break,
            Ok(t) => t,
            Err(stop) => return stop,
        };
        let mut next_dirty = HashSet::new();
        let mut changed = false;
        for triple in triples {
            if expired(deadline) {
                return GlobOutcome::BudgetExceeded;
            }
            let hit = match apply_triple(ctx.aliases, &base, &triple, &mut scratch, &mut tracker) {
                Ok(hit) => hit,
                Err(stop) => return stop,
            };
            if hit {
                changed = true;
                next_dirty.insert(triple.dst.to_vec());
            }
            if triple.is_new {
                applied.insert((triple.target, triple.dst, triple.file));
            }
        }
        if !changed {
            break;
        }
        dirty = next_dirty;
    }
    GlobOutcome::Done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn propagate_globs_honors_expired_deadline() {
        let file: Arc<str> = Arc::from("src/lib.rs");
        let root: Arc<[String]> = Arc::from([]);
        let names = BTreeMap::from([(
            vec!["m".into(), "f".into()],
            BTreeSet::from(["src/lib.rs".into()]),
        )]);
        let modules = BTreeMap::from([(vec!["m".into()], BTreeSet::from(["src/lib.rs".into()]))]);
        let path = vec!["m".into(), "*".into()];
        let mut aliases = AliasMap::default();
        let ctx = GlobContext {
            names: &names,
            modules: &modules,
            aliases: &mut aliases,
        };
        assert_eq!(
            propagate_globs(
                ctx,
                [(&root, path.as_slice(), &file)],
                Some(Instant::now()),
                10
            ),
            GlobOutcome::BudgetExceeded
        );
        let ctx = GlobContext {
            names: &names,
            modules: &modules,
            aliases: &mut aliases,
        };
        assert_eq!(
            propagate_globs(ctx, [(&root, path.as_slice(), &file)], None, 10),
            GlobOutcome::Done
        );
        assert!(aliases.contains(&[], "f"));
    }
}
