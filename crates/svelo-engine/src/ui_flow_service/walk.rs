//! Call-graph traversal (`World`) from Java/Kotlin endpoint handlers to service
//! checks, imperative checks, and repository data filters.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use svelo_core::{
    AccessState, CallAnalysis, CallClass, CallMethod, EndpointAccess, MethodCall, ServiceHow,
    ServiceKind, ServiceLayer,
};
use svelo_extract::strip_root;
use svelo_flow_backend::ui_flow_backend::{Index, Out, Project};
use svelo_flow_clike::decl::{Decl, class_header};
use svelo_flow_clike::source::Source;
use svelo_flow_common::extract_ctx::ExtractContext;
use svelo_flow_jvm::ui_flow_micronaut::head_at;

use super::apps::{self, AppConf, Gap};
use super::bean::{
    self, Bean, Site, arity_of, bean_of, carriers, decl_arity, join, near, none, simple,
};
use super::body::unconditional;
use super::ejb::Jars;

/// Imperative checks in a service body.
const IMPERATIVE: [&str; 9] = [
    "SecurityContextHolder",
    "isUserInRole(",
    "AccessDecisionManager",
    "PermissionEvaluator",
    "AuthorizationManager",
    "getUserPrincipal(",
    "SecurityIdentity",
    "hasPermission(",
    "checkPermission(",
];
const DEPTH: usize = 3;

pub(super) struct World<'a> {
    ctx: &'a ExtractContext<'a>,
    index: Index<'a>,
    sources: HashMap<String, &'a Source>,
    dir_of: HashMap<&'a str, &'a str>,
    /// By project dir: what each application that includes it reads (else its own).
    apps: HashMap<&'a str, Vec<AppConf<'a>>>,
    /// Classes that can carry a check (see [`bean::carriers`]).
    carriers: BTreeSet<&'a str>,
    /// Class names declared in more than one module (alternative implementations).
    twins: BTreeSet<&'a str>,
    /// The project dir of the endpoint being read.
    from_dir: &'a str,
    jars: Jars,
    analysis: &'a CallAnalysis,
    classes: HashMap<&'a str, &'a CallClass>,
    methods: HashMap<&'a str, &'a CallMethod>,
    by_class: HashMap<&'a str, Vec<&'a CallMethod>>,
    /// Calls by the id of the calling method.
    calls: HashMap<&'a str, Vec<&'a MethodCall>>,
    /// Direct subtypes by class id.
    subtypes: HashMap<&'a str, Vec<&'a str>>,
    pub(super) gaps: Vec<Gap>,
}

/// What one reached method says.
#[derive(Clone, PartialEq, Eq)]
struct Verdict {
    how: ServiceHow,
    kind: ServiceKind,
    state: AccessState,
    note: String,
    target: String,
    file: String,
    line: u32,
}

/// A reached method: its declared class and the implementing classes the call
/// may run, with their own methods (for the next hop).
struct Reached<'a> {
    declared: &'a CallClass,
    method: &'a CallMethod,
    impls: Vec<(&'a CallClass, &'a CallMethod)>,
}

type Hop<'a> = (&'a MethodCall, bool, usize, String);

struct CallMaps<'a> {
    classes: HashMap<&'a str, &'a CallClass>,
    methods: HashMap<&'a str, &'a CallMethod>,
    by_class: HashMap<&'a str, Vec<&'a CallMethod>>,
    calls: HashMap<&'a str, Vec<&'a MethodCall>>,
    subtypes: HashMap<&'a str, Vec<&'a str>>,
    twins: BTreeSet<&'a str>,
}

/// An enforced check stays so only on a direct, unconditional call.
fn settle(v: &mut Verdict, always: bool, depth: usize, via: &str) {
    if v.how != ServiceHow::Enforced || (depth == 0 && always) {
        return;
    }
    v.how = ServiceHow::PathOnly;
    let why = if depth > 0 {
        format!("reached indirectly via {via}")
    } else {
        "the handler calls it conditionally (inside an if, loop, try, lambda or expression)".into()
    };
    v.note = join(&v.note, &why);
}

fn layer_of(e: &EndpointAccess, v: Verdict) -> ServiceLayer {
    ServiceLayer {
        endpoint_file: e.file.clone(),
        endpoint_line: e.line,
        endpoint_method: e.method.clone(),
        endpoint_path: e.path.clone(),
        kind: v.kind,
        target: v.target,
        file: v.file,
        line: v.line,
        state: v.state,
        how: v.how,
        note: v.note,
    }
}

fn how_name(h: ServiceHow) -> &'static str {
    match h {
        ServiceHow::Enforced => "enforced",
        ServiceHow::PathOnly => "path only",
        ServiceHow::Hint => "hint",
        ServiceHow::DataFilter => "data filter",
    }
}

fn project_call(c: &MethodCall) -> bool {
    c.resolution == "project"
        && c.to_class.is_some()
        && c.to_method.is_some()
        && matches!(c.dispatch.as_str(), "instance" | "interface")
}

/// Maps source-root-relative paths to unique sources and tracks each source's project dir.
fn index_sources<'a>(
    projects: &'a BTreeMap<String, Project>,
    roots: &[String],
) -> (HashMap<String, &'a Source>, HashMap<&'a str, &'a str>) {
    let mut dir_of = HashMap::new();
    let mut sources: HashMap<String, &Source> = HashMap::new();
    let mut twice = BTreeSet::new();
    for (dir, (_, srcs, _)) in projects {
        for s in srcs {
            dir_of.insert(s.rel.as_str(), dir.as_str());
            let key = strip_root(&s.rel, roots);
            if sources.insert(key.clone(), s).is_some() {
                twice.insert(key);
            }
        }
    }
    for key in &twice {
        sources.remove(key);
    }
    (sources, dir_of)
}

/// Builds lookup maps over the compiler call model.
fn index_calls(analysis: &CallAnalysis) -> CallMaps<'_> {
    let classes: HashMap<&str, &CallClass> = (analysis.classes.iter())
        .map(|c| (c.id.as_str(), c))
        .collect();
    let methods: HashMap<&str, &CallMethod> = (analysis.methods.iter())
        .map(|m| (m.id.as_str(), m))
        .collect();
    let mut by_class: HashMap<&str, Vec<&CallMethod>> = HashMap::new();
    for m in &analysis.methods {
        by_class.entry(m.class_id.as_str()).or_default().push(m);
    }
    let mut calls: HashMap<&str, Vec<&MethodCall>> = HashMap::new();
    for c in &analysis.calls {
        if let Some(from) = c.from_method.as_deref() {
            calls.entry(from).or_default().push(c);
        }
    }
    let mut subtypes: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut seen = BTreeSet::new();
    let mut twins = BTreeSet::new();
    for c in &analysis.classes {
        for sup in &c.supertypes {
            subtypes
                .entry(sup.as_str())
                .or_default()
                .push(c.id.as_str());
        }
        if !seen.insert(c.name.as_str()) {
            twins.insert(c.name.as_str());
        }
    }
    CallMaps {
        classes,
        methods,
        by_class,
        calls,
        subtypes,
        twins,
    }
}

/// A gap when the method has annotations in the source but no declaration was
/// matched. Defensive: reachable only through the `decl_of` fallback.
fn unread_annotations(msrc: &Source, decl: &Decl, m: &CallMethod) -> Option<Gap> {
    let head = head_at(msrc, m.line, &m.name)?;
    let lost = decl.attrs.is_empty() && head.contains('@');
    let message = format!(
        "Check of `{}` not read: its annotations could not be matched to the call model, so a check there is unknown.",
        m.name
    );
    lost.then(|| (msrc.rel.clone(), m.line, message))
}

impl<'a> World<'a> {
    pub(super) fn new(
        ctx: &'a ExtractContext<'a>,
        projects: &'a BTreeMap<String, Project>,
        analysis: &'a CallAnalysis,
        (files, scratch): (&[String], &mut Out),
    ) -> Self {
        let index = Index::new(
            projects.values().flat_map(|p| &p.1),
            ctx.config.views.access.clone(),
        );
        let apps = apps::read_apps(ctx, projects, &index, scratch);
        // The call model names files relative to the source roots.
        let (sources, dir_of) = index_sources(projects, &ctx.config.project.source_roots);
        let dirs: Vec<&str> = projects.keys().map(String::as_str).collect();
        let jars = Jars::read(ctx.root, files, &dirs);
        let maps = index_calls(analysis);
        let carriers = carriers(&maps.classes, &sources, &index);
        World {
            ctx,
            index,
            sources,
            dir_of,
            apps,
            from_dir: "",
            carriers,
            twins: maps.twins,
            jars,
            classes: maps.classes,
            methods: maps.methods,
            by_class: maps.by_class,
            calls: maps.calls,
            subtypes: maps.subtypes,
            analysis,
            gaps: vec![],
        }
    }

    pub(super) fn endpoint(
        &mut self,
        e: &EndpointAccess,
        site: Option<(&str, u32)>,
    ) -> Vec<ServiceLayer> {
        let Some(handler) = self.handler(e, site) else {
            return vec![];
        };
        let Some(src) = self.sources.get(&handler.file).copied() else {
            return vec![];
        };
        self.from_dir = self
            .dir_of
            .get(src.rel.as_str())
            .copied()
            .unwrap_or_default();
        let mut found: Vec<Verdict> = Vec::new();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut queue = self.direct(handler, src, &mut seen);
        let gaps = apps::unresolved_gaps(&self.calls, &self.carriers, &[(src, handler)]);
        self.gaps.extend(gaps);
        while let Some((call, always, depth, via)) = queue.pop_front() {
            let Some(reached) = self.reach(call) else {
                // a library class: its checks are never read
                let message = format!(
                    "Check of `{}.{}` not read: the class is missing from the call model (a library class or one the analysis did not read), so a check there is unknown.",
                    call.to_class.as_deref().map_or("?", simple),
                    call.target_label
                );
                self.gaps.push((call.file.clone(), call.line, message));
                continue;
            };
            let twin = (reached.impls.iter().map(|(c, _)| *c))
                .chain([reached.declared])
                .find(|c| {
                    self.twins.contains(c.name.as_str())
                        && apps::crosses((&self.sources, &self.dir_of), call, c)
                });
            if let Some(c) = twin {
                let message = format!(
                    "Check of `{}.{}` not read: the class `{}` is declared in more than one module, so which one the call runs is unknown.",
                    simple(&c.name),
                    call.target_label,
                    c.name
                );
                self.gaps.push((call.file.clone(), call.line, message));
                continue;
            }
            let same = call.to_class.as_deref() == Some(handler.class_id.as_str());
            let mut verdicts = self.verdicts(&reached, same);
            for v in &mut verdicts {
                settle(v, always, depth, &via);
            }
            found.extend(verdicts);
            if depth + 1 < DEPTH {
                self.hops(&reached, depth, &mut seen, &mut queue);
                let run: Vec<_> = (reached.impls.iter())
                    .filter_map(|(c, m)| Some((self.source_of(c)?, *m)))
                    .collect();
                let gaps = apps::unresolved_gaps(&self.calls, &self.carriers, &run);
                self.gaps.extend(gaps);
            }
        }
        found.into_iter().map(|v| layer_of(e, v)).collect()
    }

    /// The calls of `handler` to project methods, each with whether the
    /// handler always runs it.
    fn direct(
        &self,
        handler: &'a CallMethod,
        src: &Source,
        seen: &mut BTreeSet<&'a str>,
    ) -> VecDeque<Hop<'a>> {
        let direct: Vec<&'a MethodCall> =
            (self.calls.get(handler.id.as_str()).into_iter().flatten())
                .copied()
                .filter(|c| project_call(c))
                .collect();
        let me = format!("{}.{}", self.class_name(&handler.class_id), handler.name);
        let mut queue = VecDeque::new();
        for c in &direct {
            let target = c.to_method.as_deref().unwrap_or_default();
            let always = (direct.iter())
                .filter(|o| o.to_method.as_deref() == Some(target))
                .any(|o| unconditional(src, handler, o));
            if seen.insert(target) {
                queue.push_back((*c, always, 0, me.clone()));
            }
        }
        queue
    }

    /// The calls the classes that run `reached` make to other project classes.
    fn hops(
        &self,
        reached: &Reached<'a>,
        depth: usize,
        seen: &mut BTreeSet<&'a str>,
        queue: &mut VecDeque<Hop<'a>>,
    ) {
        let here = format!("{}.{}", simple(&reached.declared.name), reached.method.name);
        for (cls, m) in &reached.impls {
            for next in (self.calls.get(m.id.as_str()).into_iter().flatten()).copied() {
                if project_call(next)
                    && next.to_class.as_deref() != Some(cls.id.as_str())
                    && seen.insert(next.to_method.as_deref().unwrap_or_default())
                {
                    queue.push_back((next, false, depth + 1, here.clone()));
                }
            }
        }
    }

    fn class_name<'b>(&self, id: &'b str) -> &'b str
    where
        'a: 'b,
    {
        simple(self.classes.get(id).map_or(id, |c| c.name.as_str()))
    }

    /// The method that implements endpoint `e`'s handler `Class.method`.
    fn handler(&self, e: &EndpointAccess, site: Option<(&str, u32)>) -> Option<&'a CallMethod> {
        let (class, name) = e.handler.as_deref()?.rsplit_once('.')?;
        let (file, line) = site.unwrap_or((e.file.as_str(), e.line));
        let file = strip_root(file, &self.ctx.config.project.source_roots);
        let analysis: &'a CallAnalysis = self.analysis;
        let mut found: Vec<&'a CallMethod> = (analysis.methods.iter())
            .filter(|m| m.file == file && m.name == name && self.class_name(&m.class_id) == class)
            .collect();
        found.sort_by_key(|m| m.line.abs_diff(line));
        match found.as_slice() {
            [one] => Some(one),
            [a, b, ..] if a.line.abs_diff(line) < b.line.abs_diff(line) => Some(a),
            _ => None,
        }
    }

    /// The target of `call` with the project classes that can run it: for an
    /// interface or abstract class its (transitive) concrete subtypes.
    fn reach(&self, call: &MethodCall) -> Option<Reached<'a>> {
        let declared = *self.classes.get(call.to_class.as_deref()?)?;
        let method = *self.methods.get(call.to_method.as_deref()?)?;
        let mut impls = Vec::new();
        let mut todo: Vec<&str> = vec![declared.id.as_str()];
        let mut seen = BTreeSet::new();
        while let Some(id) = todo.pop() {
            if !seen.insert(id) {
                continue;
            }
            let Some(class) = self.classes.get(id) else {
                continue;
            };
            if class.kind == "class" && class.is_abstract != Some(true) {
                // the class's own method of that signature, else the declared one
                let own = (self.by_class.get(id).into_iter().flatten())
                    .find(|m| m.signature == method.signature)
                    .copied();
                impls.push((*class, own.unwrap_or(method)));
            }
            todo.extend(self.subtypes.get(id).into_iter().flatten().copied());
        }
        if impls.is_empty() {
            impls.push((declared, method));
        }
        Some(Reached {
            declared,
            method,
            impls,
        })
    }

    fn verdicts(&mut self, r: &Reached<'a>, same_class: bool) -> Vec<Verdict> {
        let checks: Vec<Option<Verdict>> = (r.impls.iter())
            .map(|(cls, m)| self.check(cls, m, same_class))
            .collect();
        let mut out: Vec<Verdict> = Vec::new();
        let first = checks.first().cloned().flatten();
        if checks.iter().all(|c| *c == first) {
            out.extend(first);
        } else if let Some(mut v) = checks.iter().flatten().next().cloned() {
            let names: Vec<String> = (r.impls.iter().zip(&checks))
                .map(|((c, _), v)| {
                    let how = v.as_ref().map_or("no check", |v| how_name(v.how));
                    format!("{} ({how})", simple(&c.name))
                })
                .collect();
            v.how = ServiceHow::PathOnly;
            v.note = format!("the implementations differ: {}", names.join(", "));
            out.push(v);
        }
        for (cls, m) in &r.impls {
            out.extend(self.imperative(cls, m));
            out.extend(self.data(cls));
        }
        out
    }

    fn source_of(&self, c: &CallClass) -> Option<&'a Source> {
        self.sources.get(&c.file).copied()
    }

    /// What the annotations of method `m` of `cls` say.
    fn check(&mut self, cls: &CallClass, m: &CallMethod, same_class: bool) -> Option<Verdict> {
        let Some((src, class, msrc, mclass)) = self.resolve(cls, m) else {
            let message = format!(
                "Check of `{}.{}` not read: its source file or class declaration could not be resolved, so a check there is unknown.",
                simple(&cls.name),
                m.name
            );
            self.gaps.push((cls.file.clone(), m.line, message));
            return None;
        };
        let decl = self.decl_of(msrc, &mclass, m);
        self.gaps.extend(unread_annotations(msrc, &decl, m));
        let dir = self
            .dir_of
            .get(src.rel.as_str())
            .copied()
            .unwrap_or_default();
        let bean = bean_of(src, &class, &self.index);
        let site = Site {
            src,
            class: &class,
            msrc,
            mclass: &mclass,
            decl: &decl,
            m,
            dir,
        };
        let mut gaps = std::mem::take(&mut self.gaps);
        let shared = self.apps_of(dir);
        let read = match bean {
            Bean::Spring => {
                let own: Vec<_> = self.apps.get(dir).into_iter().flatten().collect();
                bean::spring(&site, (&shared, &own), &self.index, &mut gaps)
            }
            Bean::Ejb | Bean::Cdi => {
                bean::jakarta(&site, bean, &self.jars, self.ctx.root, &mut gaps)
            }
            Bean::None => none(&site),
        };
        let advice = (bean == Bean::Spring)
            .then(|| apps::advice_for(&shared))
            .flatten();
        self.gaps = gaps;
        let (state, soft, how) = read?;
        let mut verdict = Verdict {
            how,
            kind: ServiceKind::Service,
            state,
            note: soft.into_iter().fold(String::new(), |n, s| join(&n, &s)),
            target: format!("{}.{}", simple(&cls.name), m.name),
            file: msrc.rel.clone(),
            line: m.line,
        };
        bean::apply_advice(
            &site,
            same_class,
            advice,
            (&mut verdict.how, &mut verdict.note, &mut self.gaps),
        );
        Some(verdict)
    }

    /// The sources and class declarations of `cls` and of the class that declares `m`.
    fn resolve(
        &self,
        cls: &CallClass,
        m: &CallMethod,
    ) -> Option<(&'a Source, Decl, &'a Source, Decl)> {
        let src = self.source_of(cls)?;
        let class = self.index.type_in(src, simple(&cls.name))?.clone();
        if m.class_id == cls.id {
            return Some((src, class.clone(), src, class));
        }
        let dc = self.classes.get(m.class_id.as_str())?;
        let ds = self.source_of(dc)?;
        Some((
            src,
            class,
            ds,
            self.index.type_in(ds, simple(&dc.name))?.clone(),
        ))
    }

    /// The annotated declaration of `m` in `mclass`, else an empty one.
    fn decl_of(&self, msrc: &Source, mclass: &Decl, m: &CallMethod) -> Decl {
        (self.index.methods_in(msrc, &mclass.name).into_iter())
            .find(|d| {
                d.name == m.name
                    && decl_arity(msrc, d) == arity_of(&m.signature)
                    && near(msrc, d, m)
            })
            .cloned()
            .unwrap_or_else(|| Decl {
                class: false,
                name: m.name.clone(),
                attrs: vec![],
                open: mclass.open,
                end: 0,
                bases: vec![],
                flag: false,
            })
    }

    /// What the applications of `dir` read that also include the module of the
    /// endpoint being read; empty when there is none.
    fn apps_of(&self, dir: &str) -> Vec<&AppConf<'a>> {
        (self.apps.get(dir).into_iter().flatten())
            .filter(|a| a.modules.contains(&self.from_dir))
            .collect()
    }

    /// An imperative check in the body of `m`: a hint, never a protection.
    fn imperative(&self, cls: &CallClass, m: &CallMethod) -> Option<Verdict> {
        let src = self.source_of(cls)?;
        let end = m.end_line.unwrap_or(m.line) as usize;
        let body: String = (src.text.lines())
            .skip((m.line as usize).saturating_sub(1))
            .take((end + 1).saturating_sub(m.line as usize))
            .collect::<Vec<_>>()
            .join("\n");
        let hit = IMPERATIVE.iter().find(|w| body.contains(**w))?;
        Some(Verdict {
            how: ServiceHow::Hint,
            kind: ServiceKind::Service,
            state: AccessState::Undeclared,
            note: format!(
                "imperative check `{}` in the body: its outcome is not read, so it is no protection",
                hit.trim_end_matches('(')
            ),
            target: format!("{}.{}", simple(&cls.name), m.name),
            file: src.rel.clone(),
            line: m.line,
        })
    }

    /// Row filters on the entity of a Spring Data repository that `cls` uses (or is).
    fn data(&self, cls: &CallClass) -> Vec<Verdict> {
        let mut repos: Vec<&CallClass> = vec![cls];
        if let Some(d) = &self.analysis.details {
            repos.extend(
                (d.type_uses.iter().filter(|t| t.from_class == cls.id))
                    .filter_map(|t| self.classes.get(t.to_class.as_deref()?).copied()),
            );
        }
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for repo in repos {
            if !seen.insert(repo.id.as_str()) {
                continue;
            }
            let Some(src) = self.source_of(repo) else {
                continue;
            };
            let Some(decl) = self.index.type_in(src, simple(&repo.name)) else {
                continue;
            };
            let header = class_header(src, decl);
            let Some(at) = header.find("Repository<") else {
                continue;
            };
            let entity: String = header[at + "Repository<".len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            for (note, line, file) in self.row_filters(src, simple(&repo.name), &entity) {
                out.push(Verdict {
                    how: ServiceHow::DataFilter,
                    kind: ServiceKind::Data,
                    state: AccessState::Undeclared,
                    note,
                    target: simple(&repo.name).to_string(),
                    file,
                    line,
                });
            }
        }
        out
    }

    /// `(note, line, file)` of the row filters of `entity` and `repo`.
    fn row_filters(
        &self,
        repo_src: &Source,
        repo: &str,
        entity: &str,
    ) -> Vec<(String, u32, String)> {
        let mut out = Vec::new();
        let named: Vec<&CallClass> = (self.analysis.classes.iter())
            .filter(|c| simple(&c.name) == entity)
            .collect();
        if let [one] = named.as_slice()
            && let Some(es) = self.source_of(one)
            && let Some(ed) = self.index.type_in(es, entity)
        {
            for a in &ed.attrs {
                let what = match a.name.as_str() {
                    "SQLRestriction" | "Where" => "always applied to queries of the entity",
                    "Filter" | "FilterDef" => {
                        "applies only while the filter is enabled (`session.enableFilter` or `autoEnabled`), which is not read"
                    }
                    _ => continue,
                };
                let note = format!(
                    "`@{}` on {entity}: {what}; it filters rows, it does not deny",
                    a.name
                );
                out.push((note, es.line(a.at), es.rel.clone()));
            }
        }
        for d in self.index.methods_in(repo_src, repo) {
            for a in (d.attrs.iter()).filter(|a| a.name == "Query" && a.args.contains("?#{")) {
                let note = format!(
                    "`@Query` of {repo}.{} filters by the principal; it filters rows, it does not deny",
                    d.name
                );
                out.push((note, repo_src.line(a.at), repo_src.rel.clone()));
            }
        }
        out
    }
}
