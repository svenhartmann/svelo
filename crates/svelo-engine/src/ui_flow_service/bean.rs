//! Bean classification, security annotation evaluation (Spring, EJB, CDI),
//! and proxy/AspectJ advisability checks for Java/Kotlin service methods.
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use svelo_core::{AccessState, CallClass, CallMethod, Condition, ServiceHow};
use svelo_flow_backend::ui_flow_backend::spring::family;
use svelo_flow_backend::ui_flow_backend::{Index, Out};
use svelo_flow_clike::decl::{Attr, Decl, class_header};
use svelo_flow_clike::lex::{literals, named, positional, split_top};
use svelo_flow_clike::quarkus_build::quarkus_build;
use svelo_flow_clike::source::Source;
use svelo_flow_jvm::ui_flow_micronaut::head_at;

use super::apps::{self, Advice, AppConf, Gap};
use super::ejb::{Decision, Jars};

/// Words that make a source file worth a call analysis.
pub(super) const SIGNS: [&str; 14] = [
    "PreAuthorize",
    "PostAuthorize",
    "Secured",
    "RolesAllowed",
    "PermitAll",
    "DenyAll",
    "Authenticated",
    "PermissionsAllowed",
    "SQLRestriction",
    "@Filter",
    "@Where",
    "SecurityContextHolder",
    "isUserInRole",
    "?#{",
];

const SPRING_BEANS: [&str; 8] = [
    "Service",
    "Component",
    "Repository",
    "Controller",
    "RestController",
    "Configuration",
    "ControllerAdvice",
    "RestControllerAdvice",
];
const CDI_SCOPES: [&str; 6] = [
    "ApplicationScoped",
    "RequestScoped",
    "SessionScoped",
    "ConversationScoped",
    "Dependent",
    "Singleton",
];
const PLAIN: [&str; 4] = ["RolesAllowed", "PermitAll", "DenyAll", "Authenticated"];
/// Spring annotations whose effect is not a check before the call.
const DEFERRED: [&str; 4] = [
    "PostFilter",
    "PreFilter",
    "HandleAuthorizationDenied",
    "AuthorizeReturnObject",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Bean {
    Ejb,
    Spring,
    Cdi,
    None,
}

/// The element `check` reads: where it is declared and its project.
pub(super) struct Site<'s> {
    pub(super) src: &'s Source,
    pub(super) class: &'s Decl,
    pub(super) msrc: &'s Source,
    pub(super) mclass: &'s Decl,
    pub(super) decl: &'s Decl,
    pub(super) m: &'s CallMethod,
    pub(super) dir: &'s str,
}

/// State, notes and the starting `how` of one element.
pub(super) type Read = (AccessState, Vec<String>, ServiceHow);

/// The simple name of a class id (`proj::pkg.Outer$Inner` is `Inner`).
pub(super) fn simple(id: &str) -> &str {
    let tail = id.rsplit("::").next().unwrap_or(id);
    tail.rsplit(['.', '$']).next().unwrap_or(tail)
}

pub(super) fn join(note: &str, more: &str) -> String {
    if note.is_empty() {
        more.to_string()
    } else {
        format!("{note}; {more}")
    }
}

/// Parameter count of a call-model signature `name(a,b)`.
pub(super) fn arity_of(signature: &str) -> usize {
    let inner = signature
        .split_once('(')
        .map_or("", |(_, r)| r.strip_suffix(')').unwrap_or(r));
    if inner.is_empty() {
        0
    } else {
        inner.split(',').count()
    }
}

pub(super) fn decl_arity(src: &Source, d: &Decl) -> usize {
    src.pair(d.open)
        .map_or(0, |c| split_top(&src.text[d.open + 1..c]).len())
}

/// Whether declaration `d` is the one the call model puts at `m`.
pub(super) fn near(src: &Source, d: &Decl, m: &CallMethod) -> bool {
    (m.line..=m.end_line.unwrap_or(m.line)).contains(&src.line(d.open))
}

/// A security annotation on a class that is no bean: it may not be applied.
pub(super) fn none(site: &Site) -> Option<Read> {
    let annotated = (site.decl.attrs.iter().chain(&site.class.attrs))
        .any(|a| PLAIN.contains(&a.name.as_str()) || family(&a.name).is_some());
    let why = "the class is not read as a bean (no stereotype or scope annotation), so the annotation may not be applied";
    annotated.then(|| (AccessState::Undeclared, vec![why.into()], ServiceHow::Hint))
}

/// `@RolesAllowed`/`@PermitAll`/`@DenyAll`/`@Authenticated` (method replaces
/// class), `@PermissionsAllowed`/`@AuthorizationPolicy` as unknown.
pub(super) fn plain(
    gaps: &mut Vec<Gap>,
    src: &Source,
    class: &Decl,
    decl: &Decl,
) -> Option<AccessState> {
    let pick = |attrs: &[Attr]| -> Vec<Attr> {
        (attrs.iter())
            .filter(|a| {
                PLAIN.contains(&a.name.as_str())
                    || matches!(
                        a.name.as_str(),
                        "PermissionsAllowed" | "AuthorizationPolicy"
                    )
            })
            .cloned()
            .collect()
    };
    let own = pick(&decl.attrs);
    let used = if own.is_empty() {
        pick(&class.attrs)
    } else {
        own
    };
    if used.is_empty() {
        return None;
    }
    let mut state = AccessState::Undeclared;
    for a in &used {
        let line = src.line(a.at);
        let one = match a.name.as_str() {
            "PermitAll" => AccessState::Open,
            "DenyAll" => AccessState::Protected(Condition::Never),
            "Authenticated" => AccessState::Protected(Condition::Authenticated),
            "RolesAllowed" => {
                let raw = (named(&a.args, "value").or_else(|| positional(&a.args))).unwrap_or("");
                let roles =
                    literals(raw).filter(|r| !r.is_empty() && !r.iter().any(|x| x.contains("${")));
                match roles {
                    Some(roles) => {
                        let mut items: Vec<Condition> =
                            roles.into_iter().map(Condition::Role).collect();
                        AccessState::Protected(if items.len() == 1 {
                            items.remove(0)
                        } else {
                            Condition::Any(items)
                        })
                    }
                    None => unknown(gaps, src, line, &a.args),
                }
            }
            _ => unknown(gaps, src, line, &a.args),
        };
        state = state.and(one);
    }
    Some(state)
}

fn unknown(gaps: &mut Vec<Gap>, src: &Source, line: u32, text: &str) -> AccessState {
    let message = format!("Access condition not readable: {text}");
    gaps.push((src.rel.clone(), line, message));
    AccessState::Protected(Condition::Unknown(text.into()))
}

pub(super) fn bean_of(src: &Source, class: &Decl, index: &Index) -> Bean {
    let has = |names: &[&str]| class.attrs.iter().any(|a| names.contains(&a.name.as_str()));
    let ejb_singleton =
        has(&["Singleton"]) && (src.text.contains("ejb.Singleton") || src.text.contains("ejb.*"));
    if has(&["Stateless", "Stateful", "MessageDriven"]) || ejb_singleton {
        return Bean::Ejb;
    }
    fn stereotype(attrs: &[Attr], depth: usize, index: &Index) -> bool {
        attrs.iter().any(|a| {
            SPRING_BEANS.contains(&a.name.as_str())
                || (depth < 3
                    && (index.meta(&a.name))
                        .is_some_and(|(_, d)| stereotype(&d.attrs, depth + 1, index)))
        })
    }
    if src.text.contains("org.springframework")
        && (stereotype(&class.attrs, 0, index) || class_header(src, class).contains("Repository<"))
    {
        return Bean::Spring;
    }
    if has(&CDI_SCOPES) {
        return Bean::Cdi;
    }
    Bean::None
}

/// Why `mode = ASPECTJ` does not weave the check on the method of `site`: the
/// aspects of spring-security-aspects match a method-level `@PreAuthorize` or
/// `@Secured` of the implementing class, and a class-level `@Secured` on a
/// public method; interface annotations are never woven.
pub(super) fn not_woven(site: &Site, msrc: &Source, gaps: &mut Vec<Gap>) -> Option<&'static str> {
    let on =
        |attrs: &[Attr], names: &[&str]| attrs.iter().any(|a| names.contains(&a.name.as_str()));
    // an interface method (also a default one) may not be woven
    if site.mclass.flag {
        let why = "`mode = ASPECTJ` is not known to weave a method declared on an interface; this check may not run";
        gaps.push((msrc.rel.clone(), site.m.line, why.to_string()));
        return Some(why);
    }
    if on(&site.decl.attrs, &["PreAuthorize", "Secured"]) {
        return None;
    }
    let before = &head_at(msrc, site.m.line, &site.m.name)?;
    let public = if msrc.rel.ends_with(".kt") {
        !before
            .split_whitespace()
            .any(|w| matches!(w, "private" | "protected" | "internal"))
    } else {
        before.split_whitespace().any(|w| w == "public")
    };
    if public && on(&site.mclass.attrs, &["Secured"]) {
        return None;
    }
    Some(
        "`mode = ASPECTJ` weaves only a method-level `@PreAuthorize`/`@Secured` of the implementing class or a class-level `@Secured` on a public method; this check is not woven",
    )
}

/// Why a proxy cannot advise method `m` (`private`, `final`).
pub(super) fn unadvisable(src: &Source, class: &Decl, m: &CallMethod) -> Option<&'static str> {
    if src.rel.ends_with(".kt") {
        return None;
    }
    let before = &head_at(src, m.line, &m.name)?;
    let has = |text: &str, w: &str| text.split_whitespace().any(|x| x == w);
    if has(before, "private") {
        return Some("the method is private, so the proxy cannot advise it");
    }
    if has(before, "final") || has(class_header(src, class), "final") {
        return Some("the method or class is final, so the proxy cannot advise it");
    }
    None
}

/// Classes that can carry a check: a bean, or one whose source names a security annotation.
pub(super) fn carriers<'a>(
    classes: &HashMap<&'a str, &'a CallClass>,
    sources: &HashMap<String, &'a Source>,
    index: &Index<'a>,
) -> BTreeSet<&'a str> {
    let carries = |c: &CallClass| {
        let Some(src) = sources.get(&c.file).copied() else {
            return false;
        };
        let bean = (index.type_in(src, simple(&c.name)))
            .is_some_and(|d| bean_of(src, d, index) != Bean::None);
        bean || SIGNS.iter().any(|w| src.text.contains(w))
    };
    (classes.values())
        .filter(|c| carries(c))
        .map(|c| simple(&c.name))
        .collect()
}

/// Spring method security through the reader of the controllers.
pub(super) fn spring(
    site: &Site,
    (shared, own): (&[&AppConf], &[&AppConf]),
    index: &Index,
    gaps: &mut Vec<Gap>,
) -> Option<Read> {
    let mut scratch = Out::scratch();
    let arity = arity_of(&site.m.signature);
    let at = (site.msrc, site.mclass, site.decl);
    let (state, ignored, differ) =
        apps::read_state((shared, own), (index, &mut scratch), at, arity)?;
    let mut soft = Vec::new();
    for d in scratch.diagnostics() {
        if d.message.contains("not readable") {
            gaps.push((d.file.clone(), d.line, d.message.clone()));
        } else if d.message.contains("is not applied") {
            soft.push(d.message.clone());
        }
    }
    let mut how = ServiceHow::Enforced;
    if let Some(why) = differ {
        gaps.push((site.msrc.rel.clone(), site.m.line, why.into()));
        soft.push(why.into());
    }
    let deferred: Vec<&str> = (site.decl.attrs.iter().chain(&site.class.attrs))
        .map(|a| a.name.as_str())
        .filter(|n| DEFERRED.contains(n))
        .collect();
    if !deferred.is_empty() {
        let names: Vec<String> = deferred.iter().map(|n| format!("`@{n}`")).collect();
        soft.push(format!(
            "{} does not deny the call before it runs (an after-call filter, a replacement value or a deferred check)",
            names.join(", ")
        ));
        if deferred.contains(&"HandleAuthorizationDenied") {
            how = ServiceHow::Hint;
        }
    }
    if state == AccessState::Undeclared {
        if soft.is_empty() {
            return None;
        }
        how = ServiceHow::Hint;
        if ignored {
            soft.insert(0, "ineffective".into());
        }
    }
    Some((state, soft, how))
}

/// EJB beans (enforced by the container) and CDI beans (enforced by Quarkus only).
pub(super) fn jakarta(
    site: &Site,
    bean: Bean,
    jars: &Jars,
    root: &Path,
    gaps: &mut Vec<Gap>,
) -> Option<Read> {
    let mut soft = Vec::new();
    let mut how = ServiceHow::Enforced;
    let mut forced = None;
    if bean == Bean::Ejb && jars.has(site.dir) {
        let mut names = vec![simple(&site.class.name).to_string()];
        let bean_name = (site.class.attrs.iter())
            .filter(|a| {
                matches!(
                    a.name.as_str(),
                    "Stateless" | "Stateful" | "Singleton" | "MessageDriven"
                )
            })
            .find_map(|a| named(&a.args, "name"));
        names.extend(
            bean_name
                .and_then(literals)
                .and_then(|v| v.into_iter().next()),
        );
        match jars.decide(site.dir, &names, &site.m.name) {
            Decision::State(s) => {
                let note = "permission read from ejb-jar.xml (it overrides the annotations)";
                return Some((s, vec![note.into()], how));
            }
            Decision::Unreadable(why) => {
                let message = format!(
                    "ejb-jar.xml: {why}; the descriptor overrides the annotations and is not read there"
                );
                gaps.push((site.msrc.rel.clone(), site.m.line, message.clone()));
                forced = Some(message);
            }
            Decision::NoEntry => {}
        }
    }
    let state = match plain(gaps, site.src, site.class, site.decl) {
        Some(s) => s,
        None if forced.is_some() => AccessState::Undeclared,
        None => return None,
    };
    if let Some(message) = forced {
        how = ServiceHow::Hint;
        soft.push(message);
    } else if bean == Bean::Cdi
        && !quarkus_build(root, site.dir, &mut |f, m| gaps.push((f.into(), 0, m)))
    {
        how = ServiceHow::Hint;
        soft.push(
            "`@RolesAllowed` on a plain CDI bean is not specified outside EJB and Quarkus".into(),
        );
    }
    Some((state, soft, how))
}

/// Applies proxy/AspectJ advisability downgrades to an `Enforced` verdict.
pub(super) fn apply_advice(
    site: &Site,
    same_class: bool,
    advice: Option<Advice>,
    (how, note, gaps): (&mut ServiceHow, &mut String, &mut Vec<Gap>),
) {
    if *how != ServiceHow::Enforced {
        return;
    }
    let why = if same_class {
        Some("self-invocation: a call inside the same bean does not pass the proxy")
    } else {
        unadvisable(site.src, site.class, site.m)
    };
    match (why, advice) {
        (why, Some(Advice::Aspectj)) => {
            if let Some(not) = not_woven(site, site.msrc, gaps) {
                *how = ServiceHow::Hint;
                *note = join(note, not);
            } else if let Some(why) = why {
                let msg = format!(
                    "{why}, but `mode = ASPECTJ` weaves the advice into the bytecode (the weaving setup is not read)"
                );
                *note = join(note, &msg);
            }
        }
        (None, _) => {}
        (Some(why), other) => {
            if let Some(Advice::Unreadable(gap)) = other {
                gaps.push(gap);
            }
            *how = ServiceHow::Hint;
            *note = join(note, why);
        }
    }
}
