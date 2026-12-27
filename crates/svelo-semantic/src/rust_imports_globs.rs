//! Bounded glob-import expansion and compact alias storage for Rust units.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

/// Maximum newly inserted glob-expanded aliases per crate unit (>2x web-sys).
pub(crate) const MAX_GLOB_ALIASES: usize = 6_000_000;

/// Maximum inner-loop glob propagation steps per crate unit (bounds `Many` re-visits).
pub(crate) const MAX_GLOB_STEPS: usize = 24_000_000;

/// Limits bounding glob expansion for one crate unit.
#[derive(Clone, Copy)]
pub(crate) struct GlobLimits {
    pub(crate) aliases: usize,
    pub(crate) steps: usize,
}

impl From<usize> for GlobLimits {
    fn from(aliases: usize) -> Self {
        Self {
            aliases,
            steps: MAX_GLOB_STEPS,
        }
    }
}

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
        insert_into(bucket, &name, file) != InsertEffect::Unchanged
    }

    pub(super) fn contains(&self, module: &[String], name: &str) -> bool {
        self.0.get(module).is_some_and(|m| m.contains_key(name))
    }

    pub(super) fn other_file(
        &self,
        path: &[String],
        exclude_file: &str,
        exclude_module: &[String],
    ) -> Option<String> {
        let (name, parent) = path.split_last()?;
        match self.0.get(parent)?.get(name.as_str())? {
            AliasTarget::One(file) if &**file != exclude_file || parent != exclude_module => {
                Some(file.to_string())
            }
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

/// Details of a glob expansion cap cutoff.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct GlobLimitHit {
    pub(super) file: Arc<str>,
    pub(super) limit: usize,
    pub(super) kind: &'static str,
}

/// Outcome of expanding glob imports for one crate unit.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum GlobOutcome {
    Done,
    LimitReached(GlobLimitHit),
    BudgetExceeded,
}

/// Format the visible warning emitted when glob expansion hits a limit.
pub(super) fn limit_warning(names: &BTreeMap<String, String>, hit: &GlobLimitHit) -> String {
    let display = names.get(&*hit.file).map_or(&*hit.file, String::as_str);
    format!(
        "Rust import analysis stopped expanding glob imports in {display}: exceeded {} {}",
        hit.limit, hit.kind
    )
}

struct GlobTracker {
    inserted: usize,
    steps: usize,
    limits: GlobLimits,
    deadline: Option<Instant>,
}

impl GlobTracker {
    fn step(&mut self, changed: bool, file: &Arc<str>) -> Option<GlobOutcome> {
        self.steps += 1;
        if self.steps & DEADLINE_MASK == 0 && expired(self.deadline) {
            return Some(GlobOutcome::BudgetExceeded);
        }
        if self.steps > self.limits.steps {
            return Some(GlobOutcome::LimitReached(GlobLimitHit {
                file: file.clone(),
                limit: self.limits.steps,
                kind: "steps",
            }));
        }
        if changed {
            self.inserted += 1;
            if self.inserted > self.limits.aliases {
                return Some(GlobOutcome::LimitReached(GlobLimitHit {
                    file: file.clone(),
                    limit: self.limits.aliases,
                    kind: "aliases",
                }));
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum InsertEffect {
    Unchanged,
    Upgraded,
    InsertedNew,
}

struct PassState<'a> {
    base: &'a HashMap<Vec<String>, Vec<Arc<str>>>,
    frontier: HashMap<Vec<String>, Vec<Arc<str>>>,
    next_frontier: HashMap<Vec<String>, Vec<Arc<str>>>,
    scratch: Vec<Arc<str>>,
    tracker: GlobTracker,
}

fn expired(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|d| Instant::now() >= d)
}

fn insert_into(
    bucket: &mut HashMap<Arc<str>, AliasTarget>,
    name: &Arc<str>,
    file: &Arc<str>,
) -> InsertEffect {
    match bucket.get_mut(name.as_ref()) {
        Some(target @ AliasTarget::One(_)) => {
            if matches!(target, AliasTarget::One(existing) if **existing != **file) {
                *target = AliasTarget::Many;
                return InsertEffect::Upgraded;
            }
            InsertEffect::Unchanged
        }
        Some(AliasTarget::Many) => InsertEffect::Unchanged,
        None => {
            bucket.insert(name.clone(), AliasTarget::One(file.clone()));
            InsertEffect::InsertedNew
        }
    }
}

fn apply_names(
    bucket: &mut HashMap<Arc<str>, AliasTarget>,
    names: &[Arc<str>],
    file: &Arc<str>,
    tracker: &mut GlobTracker,
    new_names: &mut Vec<Arc<str>>,
) -> Result<(), GlobOutcome> {
    if bucket.is_empty() {
        let room = tracker
            .limits
            .aliases
            .saturating_sub(tracker.inserted)
            .saturating_add(1);
        bucket.reserve(names.len().min(room));
    }
    for name in names {
        let effect = insert_into(bucket, name, file);
        if effect == InsertEffect::InsertedNew {
            new_names.push(name.clone());
        }
        if let Some(stop) = tracker.step(effect != InsertEffect::Unchanged, file) {
            return Err(stop);
        }
    }
    Ok(())
}

fn mark_self_aliases(
    bucket: &mut HashMap<Arc<str>, AliasTarget>,
    file: &Arc<str>,
    tracker: &mut GlobTracker,
) -> Result<(), GlobOutcome> {
    for target in bucket.values_mut() {
        let hit = matches!(target, AliasTarget::One(existing) if **existing != **file);
        if hit {
            *target = AliasTarget::Many;
        }
        if let Some(stop) = tracker.step(hit, file) {
            return Err(stop);
        }
    }
    Ok(())
}

fn apply_triple(
    aliases: &mut AliasMap,
    triple: &PassTriple,
    state: &mut PassState<'_>,
) -> Result<(), GlobOutcome> {
    let self_glob = triple.target.as_slice() == &*triple.dst;
    if !triple.is_new {
        let Some(delta) = state.frontier.get(&triple.target) else {
            return Ok(());
        };
        if delta.is_empty() {
            return Ok(());
        }
        let bucket = aliases.0.entry(triple.dst.clone()).or_default();
        let new_names = state.next_frontier.entry(triple.dst.to_vec()).or_default();
        return apply_names(bucket, delta, &triple.file, &mut state.tracker, new_names);
    }
    if !self_glob {
        aliases.copy_names(&triple.target, &mut state.scratch);
    }
    let base_names = state.base.get(&triple.target);
    let has_aliases = if self_glob {
        aliases.0.contains_key(triple.dst.as_ref())
    } else {
        !state.scratch.is_empty()
    };
    if base_names.is_none() && !has_aliases {
        return Ok(());
    }
    let bucket = aliases.0.entry(triple.dst.clone()).or_default();
    let new_names = state.next_frontier.entry(triple.dst.to_vec()).or_default();
    if self_glob {
        mark_self_aliases(bucket, &triple.file, &mut state.tracker)?;
    }
    if let Some(names) = base_names {
        apply_names(bucket, names, &triple.file, &mut state.tracker, new_names)?;
    }
    if !self_glob && !state.scratch.is_empty() {
        apply_names(
            bucket,
            &state.scratch,
            &triple.file,
            &mut state.tracker,
            new_names,
        )?;
    }
    Ok(())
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
    frontier: &HashMap<Vec<String>, Vec<Arc<str>>>,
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
        if is_new || frontier.contains_key(&key.0) {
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

/// Bind glob imports until nothing changes, bounded by `limits` and `deadline`.
pub(super) fn propagate_globs<'a>(
    ctx: GlobContext<'_>,
    globs: impl IntoIterator<Item = (&'a Arc<[String]>, &'a [String], &'a Arc<str>)>,
    deadline: Option<Instant>,
    limits: GlobLimits,
) -> GlobOutcome {
    let globs = unique_globs(globs);
    if globs.is_empty() {
        return GlobOutcome::Done;
    }
    let base = build_base_children(&ctx);
    let mut applied = HashSet::new();
    let mut state = PassState {
        base: &base,
        frontier: HashMap::new(),
        next_frontier: HashMap::new(),
        scratch: Vec::new(),
        tracker: GlobTracker {
            inserted: 0,
            steps: 0,
            limits,
            deadline,
        },
    };
    for _ in 0..64 {
        let triples = match collect_pass_triples(&ctx, &globs, &applied, &state.frontier, deadline)
        {
            Ok(t) if t.is_empty() => break,
            Ok(t) => t,
            Err(stop) => return stop,
        };
        state.next_frontier.clear();
        for triple in triples {
            if expired(deadline) {
                return GlobOutcome::BudgetExceeded;
            }
            if let Err(stop) = apply_triple(ctx.aliases, &triple, &mut state) {
                return stop;
            }
            if triple.is_new {
                applied.insert((triple.target, triple.dst, triple.file));
            }
        }
        state.next_frontier.retain(|_, names| !names.is_empty());
        if state.next_frontier.is_empty() {
            break;
        }
        std::mem::swap(&mut state.frontier, &mut state.next_frontier);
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
                10.into()
            ),
            GlobOutcome::BudgetExceeded
        );
        let ctx = GlobContext {
            names: &names,
            modules: &modules,
            aliases: &mut aliases,
        };
        assert_eq!(
            propagate_globs(ctx, [(&root, path.as_slice(), &file)], None, 10.into()),
            GlobOutcome::Done
        );
        assert!(aliases.contains(&[], "f"));
    }
}
