//! C# extractor for domain-model/v1 (ADR 0022, phase 2): a text-level scanner
//! (comments, preprocessor lines and string contents blanked, brackets
//! matched), no Roslyn. Every entry has `source: "csharp"`.
//!
//! Recognized:
//! - Files: `*.cs` below the root, skipping `bin`, `obj`, the directories the
//!   service scan excludes and test paths; files over 1 MiB, unreadable files
//!   and files past the first 5 000 are diagnostics.
//! - Entities: a class or record whose base list (also over several lines)
//!   names `IAggregateRoot`/`AggregateRoot` → `aggregate_root`, `Entity` →
//!   `entity`, `ValueObject` → `value_object`; a `record` in the folder of an
//!   aggregate root → `value_object`; the `T` of an EF `DbSet<T>` not
//!   classified otherwise → `unknown` (the class with the longest common
//!   namespace prefix; a tie is a diagnostic). Classes named like a marker are
//!   the markers and skipped. `id` is the class name, namespace-qualified when
//!   two entities share a name (with a diagnostic).
//! - Fields: properties and fields of an entity class plus positional record
//!   parameters; `List`, `IList`, `ICollection`, `IReadOnlyCollection`,
//!   `IReadOnlyList`, `IEnumerable`, `HashSet` and arrays are `collection`
//!   with the element type.
//! - Relations: a field whose type is a found entity → `has_one`, a collection
//!   of one → `has_many`; a `_field` exposed by a public property of the same
//!   name and element type gets the property name as `via`. An `int`/`Guid`
//!   (nullable too) `XId` with `X` an aggregate root in another namespace
//!   (folder without one) → `references`.
//! - State machines: an enum-typed field assigned inside a method of its entity
//!   (`Field = Enum.Value;`, also `this.Field`). From states come from the
//!   nearest enclosing `if` comparing the field with enum literals (`==` joined
//!   by `||`, `!=` joined by `&&`, one `==`/`!=`), from the `else` of such an
//!   `if` (negated), or from the nearest preceding `if` on the field whose
//!   block throws, returns or calls an entity method that only throws
//!   (negated). The guard text is the allowed condition: a negated guard is
//!   the literal `!(source condition)`, never simplified. Without such an
//!   `if`, from = [] (any). A constructor
//!   assignment is `initial`. A non-literal value, a `switch` on the field or a
//!   guard of another shape is a diagnostic and makes the model incomplete.
//! - Events: `AddDomainEvent(new X(…))`, or of a variable assigned `new X(…)`
//!   earlier in the method → `X` on that method's transitions and `raised_by:
//!   "Entity.Method"`; handlers: classes implementing `INotificationHandler<X>`.
//! - Use cases: classes implementing `IRequestHandler<TReq, …>` (request
//!   `TReq`) or named `*CommandHandler`, `*QueryHandler`, `*UseCase`; kind
//!   `command`/`query` when the name contains `Command`/`Query`, else
//!   `handler`. `calls`: `.M(` in the class where `M` is a public method of
//!   exactly one entity. This unique-name rule stands in for the
//!   compiler-backed call model of ADR 0022 decision 2; a name on several
//!   entities is a diagnostic and not recorded.
//! - Message handlers (chain starts without an endpoint): classes implementing
//!   `IIntegrationEventHandler<T>` (eShop), MassTransit `IConsumer<T>` or
//!   NServiceBus `IHandleMessages<T>`, one entry per `T`; `sends` by the
//!   backend extractor's send rule over the class body (`mediator.Send(…)`
//!   and the like; `context.Send`/`Publish` are not read).
//! - Rules, validations, integration events and plain models: see `rich`.
//!
//! Not recognized: partial classes across files, nested-type qualification,
//! state changes outside the entity's own methods, `switch`/`is`/pattern
//! guards, `else if` chains as negations, guards on other fields, the State
//! pattern or Stateless, and constructor events as part of `initial`. The
//! marker names are the constants below with the ADR 0022 defaults; reading
//! them from the configuration comes later.
use members::{field, generic_args, members};
use states::{assignments, new_type, raise_calls, rules};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use svelo_core::domain_model::{
    ApiModel, DomainEvent, DomainModel, Entity, EntityKind, EventHandlerSite, Field,
    MessageHandler, Relation, RelationKind, StateMachine, StateTransition, UseCase, UseCaseKind,
};
use svelo_flow_clike::handlers::sends_in;
use svelo_flow_common::domain_finish::{self as finish, finish_model, push_diag};
use svelo_flow_common::domain_states::{Dialect, Head, Rules, Step};
use svelo_flow_common::extract_ctx::{ExtractContext, domain_sources, with_root_config};
use svelo_flow_common::lang_guard::{calls_in, created};
use text::*;

const SOURCE: &str = "csharp";
const AGGREGATE_MARKERS: [&str; 2] = ["IAggregateRoot", "AggregateRoot"];
const ENTITY_BASE: &str = "Entity";
const VALUE_OBJECT_BASE: &str = "ValueObject";
const RAISE_FUNCTION: &str = "AddDomainEvent";
const EVENT_HANDLER: &str = "INotificationHandler";
const REQUEST_HANDLER: &str = "IRequestHandler";
const USE_CASE_SUFFIXES: [&str; 3] = ["CommandHandler", "QueryHandler", "UseCase"];
const MESSAGE_HANDLERS: [&str; 3] = ["IIntegrationEventHandler", "IConsumer", "IHandleMessages"];
const COLLECTIONS: [&str; 7] = [
    "List",
    "IList",
    "ICollection",
    "IReadOnlyCollection",
    "IReadOnlyList",
    "IEnumerable",
    "HashSet",
];
const ID_TYPES: [&str; 2] = ["int", "Guid"];
const MODIFIERS: [&str; 16] = [
    "public",
    "private",
    "protected",
    "internal",
    "static",
    "readonly",
    "const",
    "virtual",
    "override",
    "abstract",
    "sealed",
    "new",
    "required",
    "volatile",
    "unsafe",
    "partial",
];

/// Byte range in a file's text.
pub(crate) type Span = (usize, usize);
/// Diagnostics found on the way: file index, offset, message, drops an element.
type Pending = Vec<(usize, usize, String, bool)>;
/// Declaration index and entity kind, and API models with their reason.
type Classified = (Vec<(usize, EntityKind)>, Vec<(usize, String)>);

/// The domain model of the C# sources below `root`.
pub fn extract(root: &Path) -> DomainModel {
    with_root_config(root, extract_with)
}

/// [`extract`] for one run.
pub fn extract_with(ctx: &ExtractContext) -> DomainModel {
    let root = ctx.root;
    let mut x = Extractor::default();
    x.read(root);
    for f in 0..x.files.len() {
        x.declarations(f);
    }
    x.entities();
    x.relations();
    x.machines_and_events();
    x.use_cases();
    x.message_handlers();
    x.model.rules = rich::rules(&x);
    x.model.validations = rich::validations(&x);
    x.model.integration_events = rich::integration_events(&x);
    x.finish()
}

struct Src {
    rel: String,
    /// Source with comments and string contents blanked; offsets unchanged.
    text: String,
    /// The source as read, for messages and rule text.
    raw: String,
    /// The folder of the nearest `*.csproj`, the service of a publish site.
    project: String,
}

struct Decl {
    file: usize,
    kw: String,
    name: String,
    ns: String,
    dir: String,
    pos: usize,
    bases: Vec<String>,
    params: Option<Span>,
    body: Option<Span>,
}

enum Kind {
    Data {
        ty: String,
        name: String,
    },
    Method {
        name: String,
        body: Span,
        ctor: bool,
    },
}

struct Member {
    kind: Kind,
    public: bool,
    /// Declaration text after the attributes, up to the body.
    head: Span,
    /// `const` or `static readonly`: a constant or singleton, never state.
    fixed: bool,
    /// An instance field declared `readonly`: state, unless it is an injected
    /// dependency (see [`rich::carries_state`]).
    readonly_field: bool,
}

struct Ent {
    id: String,
    name: String,
    kind: EntityKind,
    file: usize,
    pos: usize,
    ns: String,
    dir: String,
    members: Vec<Member>,
    fields: Vec<Field>,
}
impl Ent {
    /// An entity known only from `DbSet<T>`, without a class.
    fn bare(file: usize, pos: usize, name: &str) -> Self {
        Self {
            id: name.into(),
            name: name.into(),
            kind: EntityKind::Unknown,
            file,
            pos,
            ns: String::new(),
            dir: String::new(),
            members: vec![],
            fields: vec![],
        }
    }
    fn scope(&self) -> &str {
        if self.ns.is_empty() {
            &self.dir
        } else {
            &self.ns
        }
    }
    fn methods(&self) -> impl Iterator<Item = (&str, Span, bool, bool)> {
        self.members.iter().filter_map(|m| match &m.kind {
            Kind::Method { name, body, ctor } => Some((name.as_str(), *body, *ctor, m.public)),
            Kind::Data { .. } => None,
        })
    }
    /// The relation name of `f`: a `_field` exposed by a public property of
    /// the same name and type is named after the property.
    fn via(&self, f: &Field) -> String {
        let public = |name: &str| {
            self.members
                .iter()
                .any(|m| m.public && matches!(&m.kind, Kind::Data { name: n, .. } if n == name))
        };
        f.name
            .strip_prefix('_')
            .and_then(|bare| {
                self.fields.iter().find(|p| {
                    p.name.eq_ignore_ascii_case(bare)
                        && p.collection == f.collection
                        && p.type_name == f.type_name
                        && public(&p.name)
                })
            })
            .map_or_else(|| f.name.clone(), |p| p.name.clone())
    }
    /// Methods whose body only throws, so calling them exits like `throw`.
    fn throwing<'a>(&'a self, s: &str) -> BTreeSet<&'a str> {
        self.methods()
            .filter(|(_, body, ..)| s[body.0..body.1].trim_start().starts_with("throw"))
            .map(|(n, ..)| n)
            .collect()
    }
}

#[derive(Default)]
struct Extractor {
    model: DomainModel,
    files: Vec<Src>,
    decls: Vec<Decl>,
    /// `DbSet<T>`: file, offset, `T`.
    sets: Vec<(usize, usize, String)>,
    ents: Vec<Ent>,
    pending: Pending,
}

impl Extractor {
    fn read(&mut self, root: &Path) {
        let (sources, gaps) =
            domain_sources(root, &["bin", "obj"], |rel| rel.ends_with(".cs"), "C#");
        for (file, message) in gaps {
            self.push_diag(&file, message);
        }
        let mut projects = BTreeMap::new();
        for (rel, raw) in sources {
            let text = svelo_flow_common::lang_csharp::mask(&raw);
            let project =
                svelo_flow_common::lang_code::project_of(root, &rel, &[".csproj"], &mut projects);
            self.files.push(Src {
                rel,
                text,
                raw,
                project,
            });
        }
    }

    fn push_diag(&mut self, file: &str, message: String) {
        push_diag(&mut self.model, file, message);
    }

    /// Type declarations and `DbSet<T>` mentions of one file.
    fn declarations(&mut self, f: usize) {
        let src = &self.files[f];
        let dir = src.rel.rsplit_once('/').map_or("", |(d, _)| d).to_string();
        let (found, sets) = decls::parse(&src.text);
        self.sets
            .extend(sets.into_iter().map(|(pos, t)| (f, pos, t)));
        self.decls.extend(found.into_iter().map(|d| Decl {
            file: f,
            dir: dir.clone(),
            ..d
        }));
    }

    fn entities(&mut self) {
        let (kinds, api) = self.classify();
        self.model.api_models = api
            .into_iter()
            .map(|(d, reason)| {
                let (decl, src) = (&self.decls[d], &self.files[self.decls[d].file]);
                ApiModel {
                    name: decl.name.clone(),
                    file: src.rel.clone(),
                    line: line(&src.text, decl.pos),
                    reason,
                }
            })
            .collect();
        self.model.api_models.sort();
        let unknown = self.dbset_targets(&kinds);
        let mut ents: Vec<Ent> = kinds.into_iter().map(|(d, k)| self.ent(d, k)).collect();
        ents.extend(unknown.into_iter().map(|(d, f, pos, t)| match d {
            Some(d) => self.ent(d, EntityKind::Unknown),
            None => Ent::bare(f, pos, &t),
        }));
        self.pending.extend(qualify(&mut ents));
        self.model.entities = ents
            .iter()
            .map(|e| Entity {
                id: e.id.clone(),
                name: e.name.clone(),
                kind: e.kind,
                fields: e.fields.clone(),
                file: self.files[e.file].rel.clone(),
                line: line(&self.files[e.file].text, e.pos),
                source: SOURCE.into(),
                module: match e.scope() {
                    "" => self.files[e.file]
                        .rel
                        .rsplit_once('/')
                        .map_or("", |d| d.0)
                        .into(),
                    s => s.into(),
                },
            })
            .collect();
        self.ents = ents;
    }

    /// Declarations with a marker, then records in an aggregate root's folder.
    fn classify(&self) -> Classified {
        let mut kinds: Vec<(usize, EntityKind)> = self
            .decls
            .iter()
            .enumerate()
            .filter_map(|(d, decl)| marker_kind(decl).map(|k| (d, k)))
            .collect();
        let roots: BTreeSet<&str> = kinds
            .iter()
            .filter(|(_, k)| *k == EntityKind::AggregateRoot)
            .map(|&(d, _)| self.decls[d].dir.as_str())
            .collect();
        let records: Vec<(usize, EntityKind)> = self
            .decls
            .iter()
            .enumerate()
            .filter(|(d, decl)| {
                decl.kw == "record"
                    && !kinds.iter().any(|k| k.0 == *d)
                    && roots.contains(decl.dir.as_str())
            })
            .map(|(d, _)| (d, EntityKind::ValueObject))
            .collect();
        kinds.extend(records);
        let (plain, api) = rich::plain_models(self, &kinds);
        kinds.extend(plain);
        (kinds, api)
    }

    /// `DbSet<T>` targets not classified otherwise: (class, file, offset, `T`).
    fn dbset_targets(
        &mut self,
        kinds: &[(usize, EntityKind)],
    ) -> Vec<(Option<usize>, usize, usize, String)> {
        let mut out: Vec<(Option<usize>, usize, usize, String)> = vec![];
        for (f, pos, t) in std::mem::take(&mut self.sets) {
            if kinds.iter().any(|&(d, _)| self.decls[d].name == t) || out.iter().any(|u| u.3 == t) {
                continue;
            }
            match self.resolve_set(f, &t) {
                Some(d) => out.push((d, f, pos, t)),
                None => self.pending.push((
                    f,
                    pos,
                    format!(
                        "DbSet<{t}> matches several classes named {t}; the entity is not read."
                    ),
                    true,
                )),
            }
        }
        out
    }

    /// The class `T` of a `DbSet<T>` in file `f` means, by the longest common
    /// namespace prefix: `Some(None)` without a class, `None` on a tie.
    fn resolve_set(&self, f: usize, t: &str) -> Option<Option<usize>> {
        let ns = self
            .decls
            .iter()
            .find(|d| d.file == f)
            .map_or("", |d| d.ns.as_str());
        let candidates: Vec<usize> = (0..self.decls.len())
            .filter(|&d| {
                self.decls[d].name == t && matches!(self.decls[d].kw.as_str(), "class" | "record")
            })
            .collect();
        let score = |d: usize| common_prefix(&self.decls[d].ns, ns);
        let best = candidates.iter().map(|&d| score(d)).max();
        let top: Vec<usize> = candidates
            .into_iter()
            .filter(|&d| Some(score(d)) == best)
            .collect();
        match top.as_slice() {
            [] => Some(None),
            [d] => Some(Some(*d)),
            _ => None,
        }
    }

    fn ent(&self, d: usize, kind: EntityKind) -> Ent {
        let decl = &self.decls[d];
        let s = &self.files[decl.file].text;
        let members = decl
            .body
            .map_or(vec![], |body| members(s, body, &decl.name));
        let params = decl.params.filter(|_| decl.kw == "record");
        let mut fields: Vec<Field> = params
            .map_or(vec![], |(a, z)| split_top(&s[a..z], ","))
            .into_iter()
            .filter_map(|p| members::data(skip_attributes(p).split('=').next().unwrap_or("")))
            .map(|(ty, n)| field(&ty, &n))
            .collect();
        fields.extend(members.iter().filter_map(|m| match &m.kind {
            Kind::Data { ty, name } => Some(field(ty, name)),
            Kind::Method { .. } => None,
        }));
        Ent {
            id: decl.name.clone(),
            name: decl.name.clone(),
            kind,
            file: decl.file,
            pos: decl.pos,
            ns: decl.ns.clone(),
            dir: decl.dir.clone(),
            members,
            fields,
        }
    }

    /// The entity a type name means as seen from entity `from`; `None` when no
    /// entity or several outside `from`'s namespace have that name.
    fn resolve(&self, name: &str, from: usize) -> Option<usize> {
        let all: Vec<usize> = (0..self.ents.len())
            .filter(|&e| self.ents[e].name == name)
            .collect();
        match all.as_slice() {
            [one] => Some(*one),
            _ => all
                .into_iter()
                .find(|&e| self.ents[e].ns == self.ents[from].ns),
        }
    }

    fn relations(&mut self) {
        let mut found = vec![];
        for (e, ent) in self.ents.iter().enumerate() {
            for f in &ent.fields {
                if let Some((to, kind, via)) = self.relation_of(e, f) {
                    found.push(Relation {
                        from: ent.id.clone(),
                        to: self.ents[to].id.clone(),
                        kind,
                        via,
                        source: SOURCE.into(),
                        external: false,
                    });
                }
            }
        }
        self.model.relations = found;
    }

    fn relation_of(&self, e: usize, f: &Field) -> Option<(usize, RelationKind, String)> {
        let ent = &self.ents[e];
        if let Some(to) = self.resolve(&simple(&f.type_name), e) {
            let kind = if f.collection {
                RelationKind::HasMany
            } else {
                RelationKind::HasOne
            };
            return Some((to, kind, ent.via(f)));
        }
        let x = f
            .name
            .strip_suffix("Id")
            .filter(|_| !f.collection && ID_TYPES.contains(&f.type_name.as_str()))?;
        let to = self.resolve(x, e).filter(|&to| {
            self.ents[to].kind == EntityKind::AggregateRoot && self.ents[to].scope() != ent.scope()
        })?;
        Some((to, RelationKind::References, f.name.clone()))
    }

    /// The members of the enum `name` as seen from entity `e`.
    fn enum_states(&self, name: &str, e: usize) -> Option<Vec<String>> {
        let all: Vec<&Decl> = self
            .decls
            .iter()
            .filter(|d| d.kw == "enum" && d.name == name)
            .collect();
        let decl = match all.as_slice() {
            [one] => *one,
            _ => *all.iter().find(|d| d.ns == self.ents[e].ns)?,
        };
        let s = &self.files[decl.file].text;
        let (a, z) = decl.body?;
        Some(
            split_top(&s[a + 1..z], ",")
                .into_iter()
                .filter_map(|m| {
                    let m = skip_attributes(m);
                    idents(m, 0, m.len()).first().map(|x| x.1.to_string())
                })
                .collect(),
        )
    }

    fn machines_and_events(&mut self) {
        let mut raised: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut pending = Pending::new();
        let mut machines = vec![];
        for e in 0..self.ents.len() {
            let events = self.raised_events(e, &mut raised, &mut pending);
            for m in &self.ents[e].members {
                if let Kind::Data { ty, name } = &m.kind
                    && let Some(machine) =
                        self.machine_of(e, (ty.as_str(), name.as_str()), &events, &mut pending)
                {
                    machines.push(machine);
                }
            }
        }
        self.model.state_machines = machines;
        (self.model.events, self.model.event_handler_sites) =
            domain_events(&self.decls, &self.files, raised);
        self.pending.extend(pending);
    }

    /// Event types raised per method of entity `e`; adds the raisers to `raised`.
    fn raised_events(
        &self,
        e: usize,
        raised: &mut BTreeMap<String, BTreeSet<String>>,
        pending: &mut Pending,
    ) -> BTreeMap<String, Vec<String>> {
        let ent = &self.ents[e];
        let s = &self.files[ent.file].text;
        let mut events: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, body, ..) in ent.methods() {
            for (pos, arg) in raise_calls(s, body) {
                let Some(t) = created(s, (body.0, pos), arg, new_type) else {
                    let message = format!(
                        "{}.{name}: {RAISE_FUNCTION} argument is neither `new X(…)` nor a variable assigned one; the event is not read.",
                        ent.id
                    );
                    pending.push((ent.file, pos, message, true));
                    continue;
                };
                raised
                    .entry(t.clone())
                    .or_default()
                    .insert(format!("{}.{name}", ent.id));
                events.entry(name.to_string()).or_default().push(t);
            }
        }
        events
    }

    /// The state machine of field `(type, name)` of entity `e`, when the type is
    /// an enum and some method of the entity assigns it a literal member.
    fn machine_of(
        &self,
        e: usize,
        (ty, field_name): (&str, &str),
        events: &BTreeMap<String, Vec<String>>,
        pending: &mut Pending,
    ) -> Option<StateMachine> {
        let ent = &self.ents[e];
        let enum_type = simple(ty);
        if field(ty, "").collection {
            return None;
        }
        let states = self.enum_states(&enum_type, e)?;
        let s = &self.files[ent.file].text;
        let helpers = ent.throwing(s);
        let rules = rules(s, (field_name, &enum_type), &states, &helpers);
        let mut machine = StateMachine {
            entity: ent.id.clone(),
            field: field_name.into(),
            enum_type: enum_type.clone(),
            states: states.clone(),
            initial: None,
            transitions: vec![],
        };
        let mut literal = false;
        let mut gaps = Pending::new();
        for (method, body, ctor, _) in ent.methods() {
            for (stmt, rhs) in assignments(s, body, field_name) {
                let at = format!("{}.{method}", ent.id);
                match rules.step(body, stmt, rhs, ctor) {
                    Step::NonLiteral(v) => {
                        // Only a constructor mapping is no transition.
                        literal |= !ctor;
                        gaps.push((ent.file, stmt, format!("{at} assigns {field_name} the non-literal `{v}`; the transition is not read."), true))
                    }
                    Step::Initial(to) => {
                        literal = true;
                        machine.initial.get_or_insert(to);
                    }
                    Step::Transition {
                        from,
                        to,
                        guard,
                        unread,
                    } => {
                        literal = true;
                        if let Some(why) = unread {
                            pending.push((ent.file, stmt, format!("{at}: guard of {field_name} not read ({why}); from states unknown."), true));
                        }
                        machine.transitions.push(StateTransition {
                            from,
                            to,
                            method: at,
                            guard,
                            events: events.get(method).cloned().unwrap_or_default(),
                            file: self.files[ent.file].rel.clone(),
                            line: line(s, stmt),
                        });
                    }
                }
            }
        }
        machine.transitions.sort();
        // A machine needs a literal state or a non-constructor assignment; constructor mappings alone are no machine, no gap.
        pending.extend(gaps.into_iter().filter(|_| literal));
        literal.then_some(machine)
    }

    fn use_cases(&mut self) {
        let mut owners: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for e in &self.ents {
            for (name, _, ctor, public) in e.methods() {
                if public && !ctor {
                    owners.entry(name).or_default().insert(&e.id);
                }
            }
        }
        let mut pending = Pending::new();
        let cases = self
            .decls
            .iter()
            .filter_map(|d| self.use_case_of(d, &owners, &mut pending))
            .collect();
        self.model.use_cases = cases;
        self.pending.extend(pending);
    }

    fn use_case_of(
        &self,
        d: &Decl,
        owners: &BTreeMap<&str, BTreeSet<&str>>,
        pending: &mut Pending,
    ) -> Option<UseCase> {
        let request = d
            .bases
            .iter()
            .find_map(|x| generic_args(x, REQUEST_HANDLER))
            .map(|a| a[0].clone());
        let named = USE_CASE_SUFFIXES.iter().any(|x| d.name.ends_with(x));
        if d.kw != "class" || (request.is_none() && !named) {
            return None;
        }
        let s = &self.files[d.file].text;
        let (calls, ambiguous) = d
            .body
            .map_or_else(Default::default, |body| calls_in(s, body, owners));
        for (pos, message) in ambiguous {
            pending.push((d.file, pos, format!("{}: {message}", d.name), true));
        }
        Some(UseCase {
            id: d.name.clone(),
            name: d.name.clone(),
            kind: use_case_kind(&d.name),
            request,
            calls,
            file: self.files[d.file].rel.clone(),
            line: line(s, d.pos),
            source: SOURCE.into(),
        })
    }

    /// One entry per class and handled message type, sorted.
    fn message_handlers(&mut self) {
        let mut found = vec![];
        for d in self.decls.iter().filter(|d| d.kw == "class") {
            let src = &self.files[d.file];
            let messages = (d.bases.iter())
                .filter_map(|b| MESSAGE_HANDLERS.iter().find_map(|h| generic_args(b, h)));
            for args in messages {
                found.push(MessageHandler {
                    id: d.name.clone(),
                    message: simple(&args[0]),
                    sends: d
                        .body
                        .map_or_else(Vec::new, |body| sends_in(&src.text, body)),
                    file: src.rel.clone(),
                    line: line(&src.text, d.pos),
                    source: SOURCE.into(),
                    service: src.project.clone(),
                });
            }
        }
        found.sort();
        self.model.message_handlers = found;
    }

    fn finish(self) -> DomainModel {
        let files = self.files;
        let file = |f: usize| (files[f].rel.as_str(), files[f].text.as_str());
        finish_model(self.model, self.pending, file)
    }
}

fn marker_kind(decl: &Decl) -> Option<EntityKind> {
    let name = decl.name.as_str();
    if !matches!(decl.kw.as_str(), "class" | "record" | "struct")
        || AGGREGATE_MARKERS.contains(&name)
        || [ENTITY_BASE, VALUE_OBJECT_BASE].contains(&name)
    {
        return None;
    }
    let bases: Vec<String> = decl.bases.iter().map(|x| simple(x)).collect();
    let has = |n: &str| bases.iter().any(|b| b == n);
    if AGGREGATE_MARKERS.iter().any(|m| has(m)) {
        Some(EntityKind::AggregateRoot)
    } else if has(ENTITY_BASE) {
        Some(EntityKind::Entity)
    } else if has(VALUE_OBJECT_BASE) {
        Some(EntityKind::ValueObject)
    } else {
        None
    }
}

/// Qualifies the ids of entities sharing a name; one diagnostic each.
fn qualify(ents: &mut [Ent]) -> Pending {
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    for e in ents.iter() {
        *count.entry(e.name.clone()).or_default() += 1;
    }
    let mut out = Pending::new();
    for e in ents.iter_mut().filter(|e| count[&e.name] > 1) {
        e.id = if e.ns.is_empty() {
            format!("{}/{}", e.dir, e.name)
        } else {
            format!("{}.{}", e.ns, e.name)
        };
        let message = format!(
            "Several entities are named {}; ids are namespace-qualified ({}).",
            e.name, e.id
        );
        out.push((e.file, e.pos, message, false));
    }
    out
}

/// The events, and where each handler class is declared (sorted).
fn domain_events(
    decls: &[Decl],
    files: &[Src],
    raised: BTreeMap<String, BTreeSet<String>>,
) -> (Vec<DomainEvent>, Vec<EventHandlerSite>) {
    let mut handled: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut sites = vec![];
    for d in decls {
        for arg in d
            .bases
            .iter()
            .filter_map(|b| generic_args(b, EVENT_HANDLER))
        {
            let event = simple(&arg[0]);
            let src = &files[d.file];
            sites.push(EventHandlerSite {
                event: event.clone(),
                handler: d.name.clone(),
                file: src.rel.clone(),
                line: line(&src.text, d.pos),
            });
            handled.entry(event).or_default().insert(d.name.clone());
        }
    }
    sites.sort();
    let types: BTreeSet<&String> = raised.keys().chain(handled.keys()).collect();
    let events = types
        .into_iter()
        .map(|t| DomainEvent {
            type_name: t.clone(),
            raised_by: raised
                .get(t)
                .map_or(vec![], |x| x.iter().cloned().collect()),
            handled_by: handled
                .get(t)
                .map_or(vec![], |x| x.iter().cloned().collect()),
            source: SOURCE.into(),
        })
        .collect();
    (events, sites)
}

fn use_case_kind(name: &str) -> UseCaseKind {
    if name.contains("Command") {
        UseCaseKind::Command
    } else if name.contains("Query") {
        UseCaseKind::Query
    } else {
        UseCaseKind::Handler
    }
}

/// Type declarations.
mod decls {
    use super::*;

    const TYPE_KEYWORDS: [&str; 5] = ["class", "record", "struct", "interface", "enum"];

    /// Declarations (file and folder left empty) and `DbSet<T>`: (offset, `T`).
    pub(super) fn parse(s: &str) -> (Vec<Decl>, Vec<(usize, String)>) {
        let toks = idents(s, 0, s.len());
        let mut out = vec![];
        let mut sets = vec![];
        for t in 0..toks.len() {
            if let Some(ty) = dbset(s, toks[t]) {
                sets.push((toks[t].0, ty));
            }
            out.extend(decl_at(s, &toks, t));
        }
        (out, sets)
    }

    fn dbset(s: &str, (pos, word): (usize, &str)) -> Option<String> {
        let b = s.as_bytes();
        if word != "DbSet" {
            return None;
        }
        let lt = next_nonws(b, pos + word.len()).filter(|&k| b[k] == b'<')?;
        Some(simple(&s[lt + 1..matching(b, lt)?]))
    }

    fn decl_at(s: &str, toks: &[(usize, &str)], t: usize) -> Option<Decl> {
        let (pos, word) = toks[t];
        let after_record = t > 0 && toks[t - 1].1 == "record" && gap(s, toks[t - 1], pos);
        if !TYPE_KEYWORDS.contains(&word) || after_record {
            return None;
        }
        let record_kind = toks
            .get(t + 1)
            .is_some_and(|x| matches!(x.1, "class" | "struct"));
        let k = if word == "record" && record_kind {
            t + 2
        } else {
            t + 1
        };
        let &(npos, name) = toks.get(k).filter(|x| gap(s, toks[k - 1], x.0))?;
        let (params, bases, body) = header(s, npos + name.len());
        Some(Decl {
            file: 0,
            kw: word.into(),
            name: name.into(),
            ns: namespace(s, &toks[..t]),
            dir: String::new(),
            pos,
            bases,
            params,
            body,
        })
    }

    /// Generic parameters, record parameters, base list and body after a type name.
    fn header(s: &str, mut i: usize) -> (Option<Span>, Vec<String>, Option<Span>) {
        let b = s.as_bytes();
        if let Some(k) = next_nonws(b, i).filter(|&k| b[k] == b'<') {
            i = matching(b, k).map_or(i, |e| e + 1);
        }
        let mut params = None;
        if let Some(k) = next_nonws(b, i).filter(|&k| b[k] == b'(')
            && let Some(e) = matching(b, k)
        {
            params = Some((k + 1, e));
            i = e + 1;
        }
        let (bases, i) = base_list(s, i);
        let body = (i..s.len())
            .find(|&j| matches!(b[j], b'{' | b';'))
            .filter(|&o| b[o] == b'{')
            .and_then(|o| matching(b, o).map(|c| (o, c)));
        (params, bases, body)
    }

    fn base_list(s: &str, i: usize) -> (Vec<String>, usize) {
        let b = s.as_bytes();
        let Some(k) = next_nonws(b, i).filter(|&k| b[k] == b':') else {
            return (vec![], i);
        };
        let stop = (k + 1..s.len())
            .find(|&j| matches!(b[j], b'{' | b';') || is_where(b, j))
            .unwrap_or(s.len());
        let bases = split_top(&s[k + 1..stop], ",")
            .into_iter()
            .map(|x| x.trim().to_string())
            .collect();
        (bases, stop)
    }

    fn is_where(b: &[u8], j: usize) -> bool {
        b[j..].starts_with(b"where") && !is_id(b[j - 1]) && !b.get(j + 5).is_some_and(|&c| is_id(c))
    }

    /// The last `namespace` declared before the type.
    fn namespace(s: &str, before: &[(usize, &str)]) -> String {
        before
            .iter()
            .rev()
            .find(|x| x.1 == "namespace")
            .map(|&(p, w)| {
                let rest = &s[p + w.len()..];
                rest[..rest.find([';', '{']).unwrap_or(rest.len())]
                    .trim()
                    .to_string()
            })
            .unwrap_or_default()
    }
}

/// Members of a type body.
mod members {
    use super::*;

    const NOT_MEMBERS: [&str; 8] = [
        "class",
        "struct",
        "interface",
        "enum",
        "record",
        "delegate",
        "event",
        "operator",
    ];

    /// Fields/properties and methods/constructors of the body `{…}` at `open..close`.
    pub(super) fn members(s: &str, (open, close): Span, class: &str) -> Vec<Member> {
        let b = s.as_bytes();
        let mut out = vec![];
        let mut start = open + 1;
        let mut depth = 0i32;
        let mut i = start;
        while i < close {
            match b[i] {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                b'{' if depth == 0 => {
                    let end = matching(b, i).unwrap_or(close);
                    out.extend(member(s, (start, i), Some((i, end)), class));
                    start = after_block(s, end, close);
                    i = start;
                    continue;
                }
                b';' if depth == 0 => {
                    out.extend(member(s, (start, i), None, class));
                    start = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
        out
    }

    /// Where the next member starts after the block ending at `end`; a property
    /// initializer `{ get; } = …;` belongs to the block's member.
    fn after_block(s: &str, end: usize, close: usize) -> usize {
        let b = s.as_bytes();
        match next_nonws(b, end + 1).filter(|&k| k < close && b[k] == b'=') {
            Some(k) => s[k..close].find(';').map_or(close, |e| k + e + 1),
            None => end + 1,
        }
    }

    fn member(s: &str, (a, z): Span, block: Option<Span>, class: &str) -> Option<Member> {
        let header = skip_attributes(&s[a..z]);
        let p = z - header.len();
        let arrow = find_top(header, "=>");
        let decl_end = arrow.unwrap_or(header.len());
        let decl = &header[..first_assign(&header[..decl_end]).unwrap_or(decl_end)];
        // `@event` is a verbatim identifier, not the keyword.
        let words: Vec<&str> = idents(decl, 0, decl.len())
            .into_iter()
            .filter(|x| x.0 == 0 || decl.as_bytes()[x.0 - 1] != b'@')
            .map(|x| x.1)
            .collect();
        if words.is_empty() || words.iter().any(|w| NOT_MEMBERS.contains(w)) {
            return None;
        }
        let kind = match find_top(decl, "(") {
            Some(paren) => {
                let body = match (block, arrow) {
                    (Some((o, c)), _) => (o + 1, c),
                    (None, Some(ar)) => (p + ar + 2, z),
                    _ => return None,
                };
                method(&decl[..paren], &words, class, body)?
            }
            None => data(decl).map(|(ty, name)| Kind::Data { ty, name })?,
        };
        let data = matches!(kind, Kind::Data { .. });
        let public = words.contains(&"public");
        let readonly_field =
            data && block.is_none() && arrow.is_none() && words.contains(&"readonly");
        Some(Member {
            kind,
            public,
            head: (p, z),
            fixed: words.contains(&"const")
                || (words.contains(&"static") && words.contains(&"readonly")),
            readonly_field,
        })
    }

    /// A method from the declaration text before its `(`.
    fn method(before_paren: &str, words: &[&str], class: &str, body: Span) -> Option<Kind> {
        let mut name_end = before_paren.trim_end();
        if name_end.ends_with('>')
            && let Some(lt) = matching_back(name_end.as_bytes(), name_end.len() - 1)
        {
            name_end = name_end[..lt].trim_end();
        }
        let name = idents(name_end, 0, name_end.len()).last()?.1.to_string();
        if name == class && words.contains(&"static") {
            return None;
        }
        Some(Kind::Method {
            ctor: name == class,
            name,
            body,
        })
    }

    /// `[modifiers] Type Name` → (type without whitespace, name).
    pub(super) fn data(decl: &str) -> Option<(String, String)> {
        let decl = decl.trim();
        let name_start = decl
            .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(0, |k| k + 1);
        let name = &decl[name_start..];
        let mut ty = decl[..name_start].trim();
        while let Some((first, rest)) = ty.split_once(char::is_whitespace)
            && MODIFIERS.contains(&first)
        {
            ty = rest.trim_start();
        }
        let ty: String = ty.chars().filter(|c| !c.is_whitespace()).collect();
        let valid =
            !name.is_empty() && !ty.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit());
        valid.then(|| (ty, name.to_string()))
    }

    pub(super) fn field(ty: &str, name: &str) -> Field {
        let t = ty.trim_end_matches('?');
        let inner = t
            .find('<')
            .filter(|&lt| t.ends_with('>') && COLLECTIONS.contains(&simple(&t[..lt]).as_str()))
            .map(|lt| &t[lt + 1..t.len() - 1])
            .filter(|inner| !inner.contains(','))
            .or_else(|| t.strip_suffix("[]"));
        Field {
            name: name.into(),
            type_name: inner.unwrap_or(t).trim_end_matches('?').to_string(),
            collection: inner.is_some(),
        }
    }

    /// `IRequestHandler<A, B>` → `[A, B]` when `base`'s simple name is `name`.
    pub(super) fn generic_args(base: &str, name: &str) -> Option<Vec<String>> {
        let lt = base.find('<')?;
        if simple(&base[..lt]) != name || !base.ends_with('>') {
            return None;
        }
        Some(
            split_top(&base[lt + 1..base.len() - 1], ",")
                .into_iter()
                .map(|x| x.trim().to_string())
                .collect(),
        )
    }
}

/// State assignments, their guards and raised events inside method bodies.
mod states {
    use super::*;

    pub(super) fn rules<'a>(
        s: &'a str,
        field_enum: (&'a str, &'a str),
        states: &'a [String],
        helpers: &'a BTreeSet<&'a str>,
    ) -> Rules<'a> {
        let dialect = Dialect {
            head,
            if_at,
            switch_label: "switch",
        };
        Rules::new(s, field_enum, states, helpers, &|_| false, dialect)
    }

    /// What precedes the block or statement starting at `at`.
    fn head(s: &str, at: usize) -> Head {
        let b = s.as_bytes();
        let Some(k) = prev_nonws(b, at) else {
            return Head::Other;
        };
        if b[k] == b')'
            && let Some(open) = matching_back(b, k)
        {
            let c = (open + 1, k);
            return match prev_word(s, open) {
                "if" => Head::If(c),
                "switch" => Head::Switch(Some(c)),
                _ => Head::Other,
            };
        }
        if prev_word(s, at) == "else" {
            return Head::Else(else_cond(s, k.saturating_sub(3)));
        }
        Head::Other
    }

    /// The condition of the braced `if` an `else` at `else_start` belongs to.
    fn else_cond(s: &str, else_start: usize) -> Option<Span> {
        let b = s.as_bytes();
        let close = prev_nonws(b, else_start).filter(|&c| b[c] == b'}')?;
        match head(s, matching_back(b, close)?) {
            Head::If(c) => Some(c),
            _ => None,
        }
    }

    /// An `if` keyword at `k`: (condition, block or single statement).
    fn if_at(s: &str, k: usize) -> Option<(Span, Span)> {
        let b = s.as_bytes();
        let keyword = b[k..].starts_with(b"if")
            && (k == 0 || !is_id(b[k - 1]))
            && !b.get(k + 2).is_some_and(|&c| is_id(c));
        if !keyword {
            return None;
        }
        let open = next_nonws(b, k + 2).filter(|&o| b[o] == b'(')?;
        let close = matching(b, open)?;
        let first = next_nonws(b, close + 1)?;
        let end = if b[first] == b'{' {
            matching(b, first)?
        } else {
            first + s[first..].find(';')?
        };
        Some(((open + 1, close), (first, end)))
    }

    /// Assignments `field = …` / `this.field = …` at statement start in `body`:
    /// (statement start, value).
    pub(super) fn assignments(s: &str, body: Span, field: &str) -> Vec<(usize, Span)> {
        idents(s, body.0, body.1)
            .into_iter()
            .filter(|x| x.1 == field)
            .filter_map(|(pos, _)| assignment_at(s, body, pos, field))
            .collect()
    }

    fn assignment_at(s: &str, body: Span, pos: usize, field: &str) -> Option<(usize, Span)> {
        let b = s.as_bytes();
        let stmt = statement_start(s, body, pos)?;
        let eq = next_nonws(b, pos + field.len())
            .filter(|&e| b[e] == b'=' && !matches!(b.get(e + 1), Some(b'=' | b'>')))?;
        Some((stmt, (eq + 1, value_end(b, eq + 1, body.1))))
    }

    /// Start of the statement when the identifier at `pos` (or `this.` before
    /// it) begins one.
    fn statement_start(s: &str, body: Span, pos: usize) -> Option<usize> {
        let b = s.as_bytes();
        let mut stmt = pos;
        if let Some(dot) = prev_nonws(b, pos).filter(|&k| b[k] == b'.') {
            if prev_word(s, dot) != "this" {
                return None;
            }
            stmt = prev_nonws(b, dot)? - 3;
        }
        let starts = match prev_nonws(b, stmt) {
            None => true,
            Some(k) => {
                k < body.0
                    || matches!(b[k], b';' | b'{' | b'}' | b')')
                    || (b[k] == b'>' && k > 0 && b[k - 1] == b'=')
                    || prev_word(s, stmt) == "else"
            }
        };
        starts.then_some(stmt)
    }

    /// End of an assigned value: `;`, `,` or a closing bracket at depth 0.
    fn value_end(b: &[u8], from: usize, to: usize) -> usize {
        let mut depth = 0i32;
        for (k, &c) in b.iter().enumerate().take(to).skip(from) {
            match c {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' if depth == 0 => return k,
                b')' | b']' | b'}' => depth -= 1,
                b';' | b',' if depth == 0 => return k,
                _ => {}
            }
        }
        to
    }

    /// Raise calls in `body`: (offset, argument text).
    pub(super) fn raise_calls(s: &str, body: Span) -> Vec<(usize, &str)> {
        let b = s.as_bytes();
        idents(s, body.0, body.1)
            .into_iter()
            .filter(|x| x.1 == RAISE_FUNCTION)
            .filter_map(|(pos, w)| {
                let open = next_nonws(b, pos + w.len()).filter(|&k| b[k] == b'(')?;
                let close = matching(b, open).unwrap_or(body.1);
                Some((pos, s[open + 1..close].trim()))
            })
            .collect()
    }

    pub(super) fn new_type(x: &str) -> Option<String> {
        let rest = x.trim_start().strip_prefix("new")?;
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let rest = rest.trim_start();
        let end = rest
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
            .unwrap_or(rest.len());
        (end > 0).then(|| simple(&rest[..end]))
    }

    #[cfg(test)]
    mod statement_end_tests {
        use super::*;

        /// Pins today's semantics: C# has no line-break rule, the statement runs to `;`.
        #[test]
        fn line_break_does_not_end_an_unbraced_if_statement() {
            let s = "if (x) a = 1\n b = 2;";
            let (_, body) = if_at(s, 0).unwrap();
            assert_eq!(&s[body.0..body.1], "a = 1\n b = 2");
        }
    }
}

/// Navigation in blanked source text, plus what only C# needs.
pub(crate) mod text {
    pub(crate) use svelo_flow_common::lang_text::*;

    pub(super) fn skip_attributes(s: &str) -> &str {
        let mut s = s.trim_start();
        while s.starts_with('[') {
            let Some(e) = matching(s.as_bytes(), 0) else {
                break;
            };
            s = s[e + 1..].trim_start();
        }
        s
    }

    pub(super) fn common_prefix(a: &str, b: &str) -> usize {
        a.split('.')
            .zip(b.split('.'))
            .take_while(|(x, y)| x == y)
            .count()
    }
}

/// Which plain models are domain models (ADR 0022, Verlauf 2026-11-20).
///
/// 1. State: the class carries state ([`rich::carries_state`]; `const` and `static readonly` never). A stateless
///    class stays when a kept model names it as property type or base class.
/// 2. API model: a controller is a class carrying `[ApiController]` or `[Route]`,
///    or whose base is ASP.NET `Controller`/`ControllerBase` (`Microsoft.AspNetCore.Mvc`
///    in the file or the base name), or a scanned class that is one; not a name
///    suffix. A plain model that is the return type or a body-bound parameter
///    (`[FromBody]`, or any parameter of an `[ApiController]` without
///    `[FromQuery]`/`[FromRoute]`/`[FromServices]`/`[FromHeader]`) of a public
///    action is the wire contract, not a domain model, and is listed in
///    `api_models` with the reason instead of among the entities; so is a plain model only
///    reachable through the properties of such a DTO. Never DTOs: a type in a
///    folder segment ending in `Domain`/`Entities`, a type with
///    behaviour (a public method besides `ToString`/`Equals`/`GetHashCode`/
///    `Validate`), a type persistence names (`DbSet<T>`,
///    `IEntityTypeConfiguration<T>`, `.Entity<T>()`, Dapper `Query*<T>`, Mongo
///    `IMongoCollection<T>`/`GetCollection<T>`, a `[Table]`, `[BsonId]` or
///    `[BsonElement]` member), a marker entity, and every type a kept model has as
///    property type, base class or public method signature type.
mod api {
    use super::rich::{carries_state, unique};
    use super::*;

    /// The models among `cands`, and the API models set aside with their reason.
    pub(super) fn select(
        x: &Extractor,
        cands: Vec<usize>,
        kinds: &[(usize, EntityKind)],
    ) -> (Vec<usize>, Vec<(usize, String)>) {
        let (stateful, stateless): (Vec<usize>, Vec<usize>) =
            (cands.into_iter()).partition(|&d| carries_state(x, d, &mut vec![]));
        let mapped = mapped_types(x);
        let free: Vec<usize> = (stateful.iter().copied())
            .filter(|&d| {
                !mapped.contains(&x.decls[d].name)
                    && !behaves(x, d)
                    && !domain_folder(&x.decls[d].dir)
            })
            .collect();
        let seeds = action_types(x);
        let dto = reach(
            (free.iter().copied())
                .filter(|&d| seeds.contains_key(&x.decls[d].name))
                .collect(),
            &|d| next(x, &free, d, false),
        );
        let mut kept: Vec<usize> = kinds.iter().map(|k| k.0).collect();
        kept.extend(stateful.iter().copied().filter(|d| !dto.contains_key(d)));
        // A class persistence names counts as kept in every namespace (a twin
        // of the mapped EF class is still the domain class).
        kept.extend(
            (0..x.decls.len())
                .filter(|&d| mapped.contains(&x.decls[d].name) && x.decls[d].kw == "class"),
        );
        let rescued = reach(kept.clone(), &|d| next(x, &free, d, true));
        let mut out: Vec<usize> = (stateful.iter().copied())
            .filter(|d| !dto.contains_key(d) || rescued.contains_key(d))
            .collect();
        // Only a name that means one class: partial parts and namesakes are not guessed.
        let single: Vec<usize> = (stateless.iter().copied())
            .filter(|&d| unique(x, &x.decls[d].name).is_some())
            .collect();
        let named = reach(out.iter().copied().chain(kept).collect(), &|d| {
            next(x, &single, d, true)
        });
        out.extend(single.iter().copied().filter(|d| named.contains_key(d)));
        out.sort();
        out.dedup();
        let api = (dto.iter().filter(|(d, _)| !rescued.contains_key(d)))
            .map(|(&d, parent)| {
                let reason = match parent {
                    Some(p) => format!("only reachable through api model {}", x.decls[*p].name),
                    None => seeds[&x.decls[d].name].clone(),
                };
                (d, reason)
            })
            .collect();
        (out, api)
    }

    /// The classes of `universe` that `d` names as property type or base class,
    /// and with `sigs` in the signature of a public method.
    fn next(x: &Extractor, universe: &[usize], d: usize, sigs: bool) -> Vec<usize> {
        let (decl, s) = (&x.decls[d], &x.files[x.decls[d].file].text);
        let bases = decl.bases.iter().map(|b| b.split('<').next().unwrap_or(b));
        let fields = x.ent(d, EntityKind::Entity).fields;
        let mut names: Vec<String> = (fields.iter().map(|f| f.type_name.as_str()))
            .chain(bases)
            .map(simple)
            .collect();
        if sigs {
            for m in (decl.body.into_iter())
                .flat_map(|body| members(s, body, &decl.name))
                .filter(|m| m.public)
            {
                if let Kind::Method { name, .. } = &m.kind {
                    let head = idents(s, m.head.0, m.head.1);
                    names.extend(
                        head.into_iter()
                            .map(|w| w.1)
                            .filter(|w| w != name)
                            .map(String::from),
                    );
                }
            }
        }
        (universe.iter().copied())
            .filter(|&n| names.contains(&x.decls[n].name))
            .collect()
    }

    /// `from` and every declaration reachable from it through `next`, each with
    /// the declaration it was first reached from.
    fn reach(
        from: Vec<usize>,
        next: &dyn Fn(usize) -> Vec<usize>,
    ) -> BTreeMap<usize, Option<usize>> {
        let mut seen: BTreeMap<usize, Option<usize>> = from.iter().map(|&d| (d, None)).collect();
        let mut todo = from;
        while let Some(d) = todo.pop() {
            for n in next(d) {
                if let std::collections::btree_map::Entry::Vacant(v) = seen.entry(n) {
                    v.insert(Some(d));
                    todo.push(n);
                }
            }
        }
        seen
    }

    /// A path segment ending in `Domain` or `Entities` declares its classes
    /// domain types, whatever an action returns.
    fn domain_folder(dir: &str) -> bool {
        dir.split('/')
            .any(|seg| seg.ends_with("Domain") || seg.ends_with("Entities"))
    }

    /// A public method besides the object and validation plumbing.
    fn behaves(x: &Extractor, d: usize) -> bool {
        const PLUMBING: [&str; 4] = ["ToString", "Equals", "GetHashCode", "Validate"];
        let (decl, s) = (&x.decls[d], &x.files[x.decls[d].file].text);
        (decl.body.into_iter())
            .flat_map(|body| members(s, body, &decl.name))
            .any(|m| {
                m.public
                    && matches!(&m.kind, Kind::Method { name, ctor: false, .. } if !PLUMBING.contains(&name.as_str()))
            })
    }

    /// The attribute text in front of the declaration at `pos`.
    fn attrs(s: &str, pos: usize) -> &str {
        let before = &s[..pos];
        &before[before.rfind(['{', '}', ';']).map_or(0, |k| k + 1)..]
    }

    fn is_controller(x: &Extractor, d: usize, depth: usize) -> bool {
        let (decl, s) = (&x.decls[d], &x.files[x.decls[d].file].text);
        let a = attrs(s, decl.pos);
        if decl.kw != "class" || depth > 8 {
            return false;
        }
        if a.contains("ApiController") || a.contains("Route(") || a.contains("[Route]") {
            return true;
        }
        let mvc = s.contains("Microsoft.AspNetCore.Mvc");
        decl.bases.iter().any(|b| {
            let n = simple(b);
            if ["Controller", "ControllerBase"].contains(&n.as_str()) {
                return mvc || b.contains("Microsoft.AspNetCore.Mvc");
            }
            unique(x, &n).is_some_and(|c| is_controller(x, c, depth + 1))
        })
    }

    /// Simple names in the return type of public actions of controllers and in
    /// their body-bound parameters (`[FromBody]`, or any parameter of an
    /// `[ApiController]` without another binding source), each with the reason
    /// of its first action; an MVC form model bound without either is not read.
    fn action_types(x: &Extractor) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for d in (0..x.decls.len()).filter(|&d| is_controller(x, d, 0)) {
            let (decl, s) = (&x.decls[d], &x.files[x.decls[d].file].text);
            let Some(body) = decl.body else { continue };
            let api_controller = attrs(s, decl.pos).contains("ApiController");
            for m in members(s, body, &decl.name).iter().filter(|m| m.public) {
                let Kind::Method {
                    name, ctor: false, ..
                } = &m.kind
                else {
                    continue;
                };
                for (ty, bound) in head_types(&s[m.head.0..m.head.1], name, api_controller) {
                    let how = if bound {
                        "action body of"
                    } else {
                        "returned by"
                    };
                    out.entry(ty)
                        .or_insert_with(|| format!("{how} {}.{name}", decl.name));
                }
            }
        }
        out
    }

    /// Identifiers of an action head `Ret Name(params)`: the return type and the
    /// body-bound parameters (flagged), without the action's own name.
    fn head_types(head: &str, name: &str, api_controller: bool) -> Vec<(String, bool)> {
        const OTHER: [&str; 4] = ["FromQuery", "FromRoute", "FromServices", "FromHeader"];
        let Some(open) = head.find('(') else {
            return vec![];
        };
        let close = head.rfind(')').unwrap_or(head.len()).max(open + 1);
        let params = split_top(&head[open + 1..close], ",");
        let bound = (params.iter().copied()).filter(|p| {
            p.contains("FromBody") || (api_controller && !OTHER.iter().any(|o| p.contains(o)))
        });
        (std::iter::once((&head[..open], false)).chain(bound.map(|p| (p, true))))
            .flat_map(|(text, b)| {
                idents(text, 0, text.len())
                    .into_iter()
                    .map(move |w| (w.1, b))
            })
            .filter(|(w, _)| *w != name)
            .map(|(w, b)| (w.to_string(), b))
            .collect()
    }

    /// Types the persistence mapping names.
    fn mapped_types(x: &Extractor) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = x.sets.iter().map(|s| s.2.clone()).collect();
        for decl in &x.decls {
            for b in &decl.bases {
                out.extend(
                    generic_args(b, "IEntityTypeConfiguration")
                        .into_iter()
                        .flatten(),
                );
            }
            let text = &x.files[decl.file].text;
            let in_body = decl.body.map_or("", |(a, z)| &text[a..z]);
            if attrs(text, decl.pos).contains("[Table")
                || in_body.contains("[BsonId")
                || in_body.contains("[BsonElement")
            {
                out.insert(decl.name.clone());
            }
        }
        for f in &x.files {
            generics_after(&f.text, ".Entity", false, &mut out);
            generics_after(&f.text, "Query", true, &mut out);
            generics_after(&f.text, "IMongoCollection", false, &mut out);
            generics_after(&f.text, "GetCollection", false, &mut out);
        }
        out
    }

    /// The type arguments of `<…>` right after `word` plus an identifier tail
    /// (`.Entity<T>`, `QueryAsync<T>`, `QueryFirstOrDefault<T>`).
    fn generics_after(text: &str, word: &str, tail_ok: bool, out: &mut BTreeSet<String>) {
        for (at, _) in text.match_indices(word) {
            let word_start = word.starts_with('.')
                || !text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
            let rest = &text[at + word.len()..];
            let tail = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .filter(|&t| tail_ok || t == 0);
            let Some(rest) = tail.map(|t| &rest[t..]).filter(|r| r.starts_with('<')) else {
                continue;
            };
            if word_start && let Some(end) = rest.find('>') {
                out.extend(
                    split_top(&rest[1..end], ",")
                        .into_iter()
                        .map(|t| simple(t.trim())),
                );
            }
        }
    }
}

mod rich {
    //! Rules, validators, integration events and plain models of the C#
    //! extractor (ADR 0022, Verlauf 2026-11-20); text-level like the parent.
    //!
    //! - Plain models: a `class` (→ `entity`) or `record`/`struct` (→
    //!   `value_object`) without a marker in a folder with a path segment ending
    //!   in one of [`MODEL_FOLDERS`], when it has a field or property, is neither
    //!   `abstract` nor `static`, its name does not end in one of
    //!   [`NOT_MODELS`], it carries state ([`carries_state`]: repositories,
    //!   services and visitors hold only injected dependencies) and it is no API
    //!   DTO (see [`api`]).
    //! - Rules: in methods of found entities, `throw new X(…)` where `X` ends in
    //!   `DomainException`, is an `ArgumentException` family type or an
    //!   `*Exception` class declared in a model folder; `new ValidationResult(…)`
    //!   (`IValidatableObject`); a call of a method of the entity whose body only
    //!   throws (the rule sits at the call, the helper itself is skipped);
    //!   `XException.ThrowIf…(…)` and `Guard.Against.…(…)`. The condition is the
    //!   enclosing `if` (single statement or block; an `else` block gives the
    //!   literal `!(…)`), `!(c)` for `c ? v : throw`, `v == null` for `v ??
    //!   throw`, the helper call for `ThrowIf…`/`Guard`; else none. Throws outside
    //!   entity classes (pipeline behaviours, repositories) are no domain rules.
    //! - Validations: per `RuleFor(x => x.P)` / `RuleForEach` in a class deriving
    //!   from `AbstractValidator<T>`, every chained call as source text.
    //! - Integration events: classes and records deriving from `IntegrationEvent`,
    //!   and publish sites `r.PublishAsync(…)`, `r.Publish(…)`/`Publish<X>(…)`,
    //!   `r.AddAndSaveEventAsync(…)` and `r.SaveEventAnd…Async(…)` with `new X(…)`
    //!   or a local variable assigned `new X(…)` (every top-level `new` of each
    //!   assignment, so a ternary or if/else yields both types). A receiver whose
    //!   name contains `mediator` publishes in-process notifications and is
    //!   skipped; a parameter or member argument (the generic forwarding
    //!   wrappers) adds nothing. `Send` is not read.
    use super::*;
    use svelo_core::domain_model::{DomainRule, IntegrationEvent, Publisher, Validation};
    use svelo_flow_common::lang_code::{
        Code, assigned_news, call_text, condition, created_at, message, raw, top_news,
    };

    pub(super) const MODEL_FOLDERS: [&str; 4] = ["Domain", "Model", "Models", "Entities"];
    pub(super) const NOT_MODELS: [&str; 9] = [
        "Dto",
        "DTO",
        "Request",
        "Response",
        "Command",
        "Query",
        "ViewModel",
        "Event",
        "Exception",
    ];
    const ARGUMENT_EXCEPTIONS: [&str; 3] = [
        "ArgumentException",
        "ArgumentNullException",
        "ArgumentOutOfRangeException",
    ];
    const VALIDATION_RESULT: &str = "ValidationResult";
    const GUARD: &str = "Guard";
    const VALIDATOR_BASE: &str = "AbstractValidator";
    const INTEGRATION_EVENT_BASE: &str = "IntegrationEvent";
    const PUBLISH_FUNCTIONS: [&str; 3] = ["PublishAsync", "Publish", "AddAndSaveEventAsync"];

    fn code(src: &Src) -> Code<'_> {
        Code {
            text: &src.text,
            raw: &src.raw,
        }
    }

    fn in_model_folder(dir: &str) -> bool {
        (dir.split('/')).any(|seg| MODEL_FOLDERS.iter().any(|f| seg.ends_with(f)))
    }

    /// Plain models among the declarations not in `kinds`. A name an entity in
    /// `kinds` has, or a `DbSet<T>` resolving to another class, keeps the plain
    /// class out (client copies of a model must not qualify the domain's ids).
    pub(super) fn plain_models(x: &Extractor, kinds: &[(usize, EntityKind)]) -> Classified {
        let marker = |n: &str| {
            AGGREGATE_MARKERS.contains(&n) || [ENTITY_BASE, VALUE_OBJECT_BASE].contains(&n)
        };
        let taken: BTreeSet<&str> = kinds.iter().map(|k| x.decls[k.0].name.as_str()).collect();
        let set_owner = |d: usize, name: &str| {
            let sets: Vec<_> = x.sets.iter().filter(|s| s.2 == name).collect();
            sets.is_empty()
                || sets
                    .iter()
                    .any(|s| x.resolve_set(s.0, name) == Some(Some(d)))
        };
        let cands: Vec<usize> = (x.decls.iter().enumerate())
            .filter(|(d, decl)| {
                matches!(decl.kw.as_str(), "class" | "record" | "struct")
                    && !kinds.iter().any(|k| k.0 == *d)
                    && !taken.contains(decl.name.as_str())
                    && set_owner(*d, &decl.name)
                    && in_model_folder(&decl.dir)
                    && !NOT_MODELS.iter().any(|n| decl.name.ends_with(n))
                    && !marker(&decl.name)
                    && !modified(&x.files[decl.file].text, decl.pos, &["abstract", "static"])
            })
            .map(|(d, _)| d)
            .collect();
        let (models, api) = api::select(x, cands, kinds);
        let kinds = (models.into_iter())
            .map(|d| match x.decls[d].kw.as_str() {
                "class" => (d, EntityKind::Entity),
                _ => (d, EntityKind::ValueObject),
            })
            .collect();
        (kinds, api)
    }

    /// One of `words` among the modifiers before the type keyword at `pos`.
    fn modified(s: &str, pos: usize, words: &[&str]) -> bool {
        let start = s[..pos].rfind(['\n', ';', '{', '}']).map_or(0, |k| k + 1);
        idents(s, start, pos).iter().any(|w| words.contains(&w.1))
    }

    /// Whether instances of `d` carry state: a record parameter, an instance
    /// field or property (any visibility), or state inherited from a base class.
    /// Not `static`/`const` members, nor a `readonly` field holding an injected
    /// dependency (a scanned interface, or a scanned class without state).
    /// Conservative for fields: an unresolvable field type counts as state, and
    /// so does a readonly field whose class has a base outside the scan
    /// (unknown). A base class outside the scan adds no state to its own
    /// subclass (collections, framework bases): the kept model naming the type
    /// rescues those.
    pub(super) fn carries_state(x: &Extractor, d: usize, path: &mut Vec<usize>) -> bool {
        if path.contains(&d) {
            return false;
        }
        path.push(d);
        let (decl, s) = (&x.decls[d], &x.files[x.decls[d].file].text);
        let record_params = (decl.params.filter(|_| decl.kw == "record"))
            .is_some_and(|(a, z)| !s[a..z].trim().is_empty());
        let found = record_params
            || (decl.body.into_iter())
                .flat_map(|body| members(s, body, &decl.name))
                .any(|m| match &m.kind {
                    Kind::Data { ty, .. } if !m.fixed => {
                        !m.readonly_field || !injected(x, &field(ty, "").type_name, path)
                    }
                    _ => false,
                })
            || decl.bases.iter().any(|b| base_state(x, b, path));
        path.pop();
        found
    }

    /// The only scanned declaration named `name`.
    pub(super) fn unique(x: &Extractor, name: &str) -> Option<usize> {
        let mut it = (0..x.decls.len()).filter(|&d| x.decls[d].name == name);
        it.next().filter(|_| it.next().is_none())
    }

    fn injected(x: &Extractor, ty: &str, path: &mut Vec<usize>) -> bool {
        unique(x, &simple(ty)).is_some_and(|d| {
            x.decls[d].kw == "interface"
                || (matches!(x.decls[d].kw.as_str(), "class" | "record" | "struct")
                    && (x.decls[d].bases.iter()).all(|b| scanned(x, b))
                    && !carries_state(x, d, path))
        })
    }

    /// A declaration of that type name is in the scan.
    fn scanned(x: &Extractor, base: &str) -> bool {
        let name = simple(base.split('<').next().unwrap_or(base));
        x.decls.iter().any(|d| d.name == name)
    }

    /// A base class counts when it is the one scanned non-static class of that
    /// name and carries state; an interface or a base outside the scan does not.
    fn base_state(x: &Extractor, base: &str, path: &mut Vec<usize>) -> bool {
        let name = simple(base.split('<').next().unwrap_or(base));
        let mut it = (0..x.decls.len()).filter(|&d| {
            let decl = &x.decls[d];
            decl.name == name
                && decl.kw != "interface"
                && !modified(&x.files[decl.file].text, decl.pos, &["static"])
        });
        let one = it.next().filter(|_| it.next().is_none());
        one.is_some_and(|d| carries_state(x, d, path))
    }

    /// One rule site: offset, exception, condition, message.
    type Site = (usize, String, Option<String>, Option<String>);

    pub(super) fn rules(x: &Extractor) -> Vec<DomainRule> {
        let declared: BTreeSet<&str> = (x.decls.iter())
            .filter(|d| d.kw == "class" && d.name.ends_with("Exception") && in_model_folder(&d.dir))
            .map(|d| d.name.as_str())
            .collect();
        let family = |t: &str| {
            t.ends_with("DomainException")
                || ARGUMENT_EXCEPTIONS.contains(&t)
                || declared.contains(t)
                || [VALIDATION_RESULT, GUARD].contains(&t)
        };
        let mut out = vec![];
        for ent in &x.ents {
            let src = &x.files[ent.file];
            let helpers = helper_throws(src, ent);
            for (name, body, ..) in ent.methods() {
                if helpers.contains_key(name) {
                    continue;
                }
                for (pos, exception, condition, message) in sites(src, body, &helpers) {
                    if family(&exception) {
                        out.push(DomainRule {
                            entity: ent.id.clone(),
                            method: format!("{}.{name}", ent.id),
                            condition,
                            message,
                            exception,
                            file: src.rel.clone(),
                            line: line(&src.text, pos),
                            source: SOURCE.into(),
                        });
                    }
                }
            }
        }
        out
    }

    /// Exception and message of each entity method whose body only throws.
    fn helper_throws<'a>(src: &Src, ent: &'a Ent) -> BTreeMap<&'a str, (String, Option<String>)> {
        let names = ent.throwing(&src.text);
        (ent.methods())
            .filter(|m| names.contains(m.0))
            .filter_map(|(name, body, ..)| {
                let at = body.0 + src.text[body.0..body.1].find("throw")?;
                let (ex, args) = created_at(&src.text, at + "throw".len())?;
                Some((name, (ex, message(code(src), args))))
            })
            .collect()
    }

    fn sites(
        src: &Src,
        body: Span,
        helpers: &BTreeMap<&str, (String, Option<String>)>,
    ) -> Vec<Site> {
        let (s, b) = (&src.text, src.text.as_bytes());
        let mut out = vec![];
        for (pos, w) in idents(s, body.0, body.1) {
            let dotted = prev_nonws(b, pos).is_some_and(|k| b[k] == b'.');
            let called = next_nonws(b, pos + w.len()).filter(|&k| b[k] == b'(');
            match w {
                "throw" => {
                    if let Some((ex, args)) = created_at(s, pos + w.len()) {
                        out.push((
                            pos,
                            ex,
                            condition(code(src), body, pos),
                            message(code(src), args),
                        ));
                    }
                }
                "new" => {
                    if let Some((ex, args)) =
                        created_at(s, pos).filter(|c| c.0 == VALIDATION_RESULT)
                    {
                        out.push((
                            pos,
                            ex,
                            condition(code(src), body, pos),
                            message(code(src), args),
                        ));
                    }
                }
                _ if !dotted && called.is_some() && helpers.contains_key(w) => {
                    let (ex, msg) = helpers[w].clone();
                    out.push((pos, ex, condition(code(src), body, pos), msg));
                }
                _ if dotted => out.extend(guard_helper(src, pos, w)),
                _ => {}
            }
        }
        out
    }

    /// `XException.ThrowIf…(…)` or `Guard.Against.…(…)` at the dotted `w`.
    fn guard_helper(src: &Src, pos: usize, w: &str) -> Option<Site> {
        let (s, b) = (&src.text, src.text.as_bytes());
        let dot = prev_nonws(b, pos)?;
        let receiver = prev_word(s, dot);
        let start = dot - receiver.len();
        let open = if w.starts_with("ThrowIf") && receiver.ends_with("Exception") {
            next_nonws(b, pos + w.len())
        } else if w == "Against" && receiver == GUARD {
            let k = next_nonws(b, pos + w.len()).filter(|&k| b[k] == b'.')?;
            let name_end = (k + 1..b.len()).find(|&j| !is_id(b[j]))?;
            next_nonws(b, name_end)
        } else {
            None
        };
        let open = open.filter(|&o| b[o] == b'(')?;
        Some((
            pos,
            receiver.into(),
            call_text(code(src), start, open),
            None,
        ))
    }

    pub(super) fn validations(x: &Extractor) -> Vec<Validation> {
        let mut out = vec![];
        for d in x.decls.iter().filter(|d| d.kw == "class") {
            let Some(target) = (d.bases.iter()).find_map(|b| generic_args(b, VALIDATOR_BASE))
            else {
                continue;
            };
            let (src, Some(body)) = (&x.files[d.file], d.body) else {
                continue;
            };
            let (s, b) = (&src.text, src.text.as_bytes());
            for (pos, w) in idents(s, body.0, body.1) {
                let open = next_nonws(b, pos + w.len()).filter(|&k| b[k] == b'(');
                let (true, Some(open)) = (matches!(w, "RuleFor" | "RuleForEach"), open) else {
                    continue;
                };
                let Some(close) = matching(b, open) else {
                    continue;
                };
                let lambda = &s[open + 1..close];
                let Some((_, path)) = lambda.split_once("=>") else {
                    continue;
                };
                let path = path.trim();
                let property = path.split_once('.').map_or(path, |(_, p)| p).trim();
                out.push(Validation {
                    target_type: simple(&target[0]),
                    property: property.to_string(),
                    rules: chained(src, close + 1),
                    file: src.rel.clone(),
                    line: line(s, pos),
                    source: SOURCE.into(),
                });
            }
        }
        out
    }

    /// The calls chained with `.` after `from`, each as written.
    fn chained(src: &Src, mut from: usize) -> Vec<String> {
        let b = src.text.as_bytes();
        let mut out = vec![];
        while let Some(dot) = next_nonws(b, from).filter(|&k| b[k] == b'.') {
            let Some(start) = next_nonws(b, dot + 1) else {
                break;
            };
            let end = (start..b.len()).find(|&j| !is_id(b[j])).unwrap_or(b.len());
            let mut open = next_nonws(b, end);
            if let Some(lt) = open.filter(|&k| b[k] == b'<') {
                open = matching(b, lt).and_then(|g| next_nonws(b, g + 1));
            }
            let Some(close) = open.filter(|&o| b[o] == b'(').and_then(|o| matching(b, o)) else {
                break;
            };
            out.push(raw(code(src), (start, close + 1)));
            from = close + 1;
        }
        out
    }

    pub(super) fn integration_events(x: &Extractor) -> Vec<IntegrationEvent> {
        let mut found: BTreeMap<String, BTreeSet<Publisher>> = BTreeMap::new();
        for d in &x.decls {
            if matches!(d.kw.as_str(), "class" | "record")
                && d.bases.iter().any(|b| simple(b) == INTEGRATION_EVENT_BASE)
            {
                found.entry(d.name.clone()).or_default();
            }
            let (src, Some(body)) = (&x.files[d.file], d.body.filter(|_| d.kw == "class")) else {
                continue;
            };
            for m in members(&src.text, body, &d.name) {
                let Kind::Method { name, body, .. } = m.kind else {
                    continue;
                };
                for (t, pos) in publishes(&src.text, body) {
                    found.entry(t).or_default().insert(Publisher {
                        by: format!("{}.{name}", d.name),
                        service: src.project.clone(),
                        file: src.rel.clone(),
                        line: line(&src.text, pos),
                    });
                }
            }
        }
        finish::integration_events(found, SOURCE)
    }

    /// Published types in `body`: (type, offset of the call).
    fn publishes(s: &str, body: Span) -> Vec<(String, usize)> {
        let b = s.as_bytes();
        let mut out = vec![];
        for (pos, w) in idents(s, body.0, body.1) {
            let named = PUBLISH_FUNCTIONS.contains(&w)
                || (w.starts_with("SaveEventAnd") && w.ends_with("Async"));
            let Some(dot) = prev_nonws(b, pos).filter(|&k| named && b[k] == b'.') else {
                continue;
            };
            if prev_word(s, dot).to_lowercase().contains("mediator") {
                continue;
            }
            out.extend(
                payload(s, body, pos + w.len())
                    .into_iter()
                    .map(|t| (t, pos)),
            );
        }
        out
    }

    /// The published types of the call whose name ends at `after`: a generic
    /// argument, or the first argument's `new` types (directly or through a
    /// local variable assigned before the call).
    fn payload(s: &str, body: Span, after: usize) -> Vec<String> {
        let b = s.as_bytes();
        let Some(k) = next_nonws(b, after) else {
            return vec![];
        };
        if b[k] == b'<' {
            return matching(b, k).map_or(vec![], |close| vec![simple(&s[k + 1..close])]);
        }
        let Some(close) = (b[k] == b'(').then(|| matching(b, k)).flatten() else {
            return vec![];
        };
        let arg = split_top(&s[k + 1..close], ",")[0];
        let at = k + 1 + (arg.len() - arg.trim_start().len());
        let arg = arg.trim();
        if !arg.is_empty() && arg.bytes().all(is_id) {
            assigned_news(s, (body.0, after), arg)
        } else {
            top_news(s, (at, at + arg.len()))
        }
    }

    #[cfg(test)]
    mod tests {
        //! Fixtures shaped like eShop (Ordering, Catalog, Basket, PaymentProcessor)
        //! and CleanArchitecture.
        use super::super::extract;
        use svelo_core::domain_model::{DomainModel, EntityKind};

        const SEED: &str = "namespace Shop.Domain.SeedWork;
public abstract class Entity { public void AddDomainEvent(object e) { } }
public interface IAggregateRoot { }
";

        const ORDER_ITEM: &str = r#"namespace Shop.Domain.AggregatesModel.OrderAggregate;
public class OrderItem : Entity
{
    public decimal Discount { get; private set; }
    public int Units { get; private set; }
    public OrderItem(decimal unitPrice, decimal discount, int units = 1)
    {
        if (units <= 0)
        {
            throw new OrderingDomainException("Invalid number of units");
        }
        if ((unitPrice * units) < discount)
            throw new OrderingDomainException("The total, of order item is lower than applied discount");
        Units = units;
    }
    public void SetNewDiscount(decimal discount)
    {
        if (discount < 0) { throw new OrderingDomainException("Discount is not valid"); }
        Discount = discount;
    }
    public void Log() { throw new InvalidOperationException("not a domain rule"); }
}
"#;

        const PAYMENT: &str = r#"namespace Shop.Domain.AggregatesModel.BuyerAggregate;
public class PaymentMethod : Entity
{
    private string _cardNumber;
    private string _alias;
    public PaymentMethod(string cardNumber, string alias, DateTime expiration)
    {
        _cardNumber = !string.IsNullOrWhiteSpace(cardNumber) ? cardNumber : throw new OrderingDomainException(nameof(cardNumber));
        _alias = alias ?? throw new ArgumentNullException(nameof(alias));
        ArgumentOutOfRangeException.ThrowIfNegative(expiration.Year);
        Guard.Against.NullOrEmpty(alias, message: "Alias, please");
        if (expiration < DateTime.UtcNow)
        {
            throw new OrderingDomainException(nameof(expiration));
        }
        else
        {
            throw new ArgumentException($"never {alias}");
        }
    }
}
"#;

        const ORDER: &str = r#"namespace Shop.Domain.AggregatesModel.OrderAggregate;
public class Order : Entity, IAggregateRoot
{
    public OrderStatus OrderStatus { get; private set; }
    public void SetShippedStatus()
    {
        if (OrderStatus != OrderStatus.Paid)
        {
            StatusChangeException(OrderStatus.Shipped);
        }
        OrderStatus = OrderStatus.Shipped;
    }
    private void StatusChangeException(OrderStatus orderStatusToChange)
    {
        throw new OrderingDomainException($"Is not possible to change the order status from {OrderStatus} to {orderStatusToChange}.");
    }
}
public enum OrderStatus { Submitted, Paid, Shipped }
"#;

        const CATALOG_ITEM: &str = r#"namespace Shop.Catalog.API.Model;
public class CatalogItem
{
    public string Name { get; set; }
    public int AvailableStock { get; set; }
    public CatalogItem(string name) { Name = name; }
    public int RemoveStock(int quantityDesired)
    {
        if (AvailableStock == 0)
        {
            throw new CatalogDomainException($"Empty stock, product item {Name} is sold out");
        }
        this.AvailableStock -= quantityDesired;
        return quantityDesired;
    }
}
public record CatalogItemDto(string Name);
public abstract class ModelBase { public int Id { get; set; } }
public static class ModelExtensions { public static int Count = 0; }
public class Empty { }
"#;

        const BASKET: &str = r#"namespace Shop.Basket.API.Model;
public class CustomerBasket
{
    public string BuyerId { get; set; }
    public List<BasketItem> Items { get; set; } = [];
}
public class BasketItem : IValidatableObject
{
    public int Quantity { get; set; }
    public IEnumerable<ValidationResult> Validate(ValidationContext validationContext)
    {
        var results = new List<ValidationResult>();
        if (Quantity < 1)
        {
            results.Add(new ValidationResult("Invalid number of units", new[] { "Quantity" }));
        }
        return results;
    }
}
"#;

        const BEHAVIOR: &str = r#"namespace Shop.Ordering.API.Behaviors;
public class ValidatorBehavior
{
    public async Task Handle()
    {
        if (failures.Any())
        {
            throw new OrderingDomainException("Command Validation Errors");
        }
    }
}
"#;

        const VALIDATOR: &str = r#"namespace Shop.Ordering.API.Validations;
public class CreateOrderCommandValidator : AbstractValidator<CreateOrderCommand>
{
    public CreateOrderCommandValidator()
    {
        RuleFor(command => command.City).NotEmpty();
        RuleFor(command => command.CardNumber).NotEmpty().Length(12, 19);
        RuleFor(command => command.CardExpiration).NotEmpty().Must(BeValidExpirationDate).WithMessage("Please specify a valid, card expiration date");
        RuleForEach(v => v.Items)
            .MaximumLength(200)
            .MustAsync(BeUnique)
                .WithMessage("'{PropertyName}' must be unique.");
    }
}
"#;

        const EVENTS: &str = r#"namespace Shop.Ordering.API.IntegrationEvents;
public record OrderStatusChangedToPaidIntegrationEvent(int OrderId) : IntegrationEvent;
public record OrderStartedIntegrationEvent(string UserId) : IntegrationEvent;
public record UnusedIntegrationEvent : IntegrationEvent;
public class OrderStatusChangedToPaidDomainEventHandler
{
    public async Task Handle(OrderStatusChangedToPaidDomainEvent domainEvent, CancellationToken cancellationToken)
    {
        var integrationEvent = new OrderStatusChangedToPaidIntegrationEvent(
            domainEvent.OrderId);
        await _orderingIntegrationEventService.AddAndSaveEventAsync(integrationEvent);
        await _mediator.Publish(new LocalNotification());
    }
}
public class CreateOrderCommandHandler
{
    public async Task<bool> Handle(CreateOrderCommand message, CancellationToken cancellationToken)
    {
        await _orderingIntegrationEventService.AddAndSaveEventAsync(new OrderStartedIntegrationEvent(message.UserId));
        return true;
    }
}
public class OrderingIntegrationEventService
{
    public async Task PublishEventsThroughEventBusAsync(Guid transactionId)
    {
        foreach (var logEvt in pending) { await _eventBus.PublishAsync(logEvt.IntegrationEvent); }
    }
    public async Task AddAndSaveEventAsync(IntegrationEvent evt) { await _eventBus.PublishAsync(evt); }
}
"#;

        const PAYMENT_HANDLER: &str = r#"namespace Shop.PaymentProcessor;
public class OrderStatusChangedToStockConfirmedIntegrationEventHandler : IIntegrationEventHandler<OrderStatusChangedToStockConfirmedIntegrationEvent>
{
    public async Task Handle(OrderStatusChangedToStockConfirmedIntegrationEvent @event)
    {
        IntegrationEvent orderPaymentIntegrationEvent;
        if (options.CurrentValue.PaymentSucceeded)
        {
            orderPaymentIntegrationEvent = new OrderPaymentSucceededIntegrationEvent(@event.OrderId);
        }
        else
        {
            orderPaymentIntegrationEvent = new OrderPaymentFailedIntegrationEvent(@event.OrderId);
        }
        await eventBus.PublishAsync(orderPaymentIntegrationEvent);
    }
}
public class CatalogPaidHandler : IIntegrationEventHandler<OrderStatusChangedToPaidIntegrationEvent>
{
    public async Task Handle(OrderStatusChangedToPaidIntegrationEvent @event)
    {
        var confirmed = rejected
            ? (IntegrationEvent)new OrderStockRejectedIntegrationEvent(@event.OrderId, items)
            : new OrderStockConfirmedIntegrationEvent(@event.OrderId);
        await catalogIntegrationEventService.SaveEventAndCatalogContextChangesAsync(confirmed);
        await bus.Publish<StockChecked>(new { Id = 1 });
    }
}
"#;

        const COLOUR: &str = r#"namespace Clean.Domain.ValueObjects;
public class Colour(string code) : ValueObject
{
    public static Colour From(string code)
    {
        var colour = new Colour(code);
        if (!SupportedColours.Contains(colour))
        {
            throw new UnsupportedColourException(code);
        }
        return colour;
    }
}
"#;

        fn run() -> DomainModel {
            let files: &[(&str, &str)] = &[
                ("Ordering.Domain/Ordering.Domain.csproj", "<Project />"),
                ("Ordering.Domain/SeedWork/Entity.cs", SEED),
                (
                    "Ordering.Domain/AggregatesModel/OrderAggregate/OrderItem.cs",
                    ORDER_ITEM,
                ),
                (
                    "Ordering.Domain/AggregatesModel/OrderAggregate/Order.cs",
                    ORDER,
                ),
                (
                    "Ordering.Domain/AggregatesModel/BuyerAggregate/PaymentMethod.cs",
                    PAYMENT,
                ),
                (
                    "Ordering.Domain/Exceptions/OrderingDomainException.cs",
                    "namespace Shop.Domain.Exceptions;\npublic class OrderingDomainException : Exception { public OrderingDomainException(string m) : base(m) { } }\n",
                ),
                (
                    "Ordering.Domain/Events/OrderStartedDomainEvent.cs",
                    "namespace Shop.Domain.Events;\npublic record OrderStartedDomainEvent(string UserId);\n",
                ),
                ("Catalog.API/Catalog.API.csproj", "<Project />"),
                ("Catalog.API/Model/CatalogItem.cs", CATALOG_ITEM),
                ("Basket.API/Model/Basket.cs", BASKET),
                ("Ordering.API/Ordering.API.csproj", "<Project />"),
                ("Ordering.API/Behaviors/ValidatorBehavior.cs", BEHAVIOR),
                (
                    "Ordering.API/Validations/CreateOrderCommandValidator.cs",
                    VALIDATOR,
                ),
                ("Ordering.API/IntegrationEvents/Events.cs", EVENTS),
                ("PaymentProcessor/PaymentProcessor.csproj", "<Project />"),
                ("PaymentProcessor/Handlers.cs", PAYMENT_HANDLER),
                ("Clean/Domain/ValueObjects/Colour.cs", COLOUR),
                (
                    "Clean/Domain/Exceptions/UnsupportedColourException.cs",
                    "namespace Clean.Domain.Exceptions;\npublic class UnsupportedColourException(string code) : Exception($\"Colour {code} is unsupported.\") { }\n",
                ),
                (
                    "Clean/Domain/Common/ValueObject.cs",
                    "namespace Clean.Domain.Common;\npublic abstract class ValueObject { }\n",
                ),
                // Client copies of domain models: they must not qualify the domain's ids.
                (
                    "ClientApp/Models/Order.cs",
                    "namespace Shop.ClientApp.Models;\npublic class Order { public int Id { get; set; } }\n",
                ),
                (
                    "ClientApp/Models/CatalogItem.cs",
                    "namespace Shop.ClientApp.Models;\npublic class CatalogItem { public int Id { get; set; } }\n",
                ),
                (
                    "Catalog.API/CatalogContext.cs",
                    "namespace Shop.Catalog.API;\npublic class CatalogContext : DbContext { public DbSet<CatalogItem> CatalogItems { get; set; } }\n",
                ),
            ];
            let dir = tempfile::tempdir().unwrap();
            for (path, text) in files {
                let path = dir.path().join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            extract(dir.path())
        }

        type Row<'a> = (&'a str, Option<&'a str>, Option<&'a str>, &'a str, u32);

        /// The rules of `entity` in source order.
        fn rules_of<'a>(model: &'a DomainModel, entity: &str) -> Vec<Row<'a>> {
            let mut rows: Vec<Row> = (model.rules.iter())
                .filter(|r| r.entity == entity)
                .map(|r| {
                    let method = r.method.split_once('.').unwrap().1;
                    (
                        method,
                        r.condition.as_deref(),
                        r.message.as_deref(),
                        r.exception.as_str(),
                        r.line,
                    )
                })
                .collect();
            rows.sort_by_key(|r| r.4);
            rows
        }

        #[test]
        fn guarding_throws_in_entity_methods_are_rules_with_condition_and_message() {
            let model = run();
            assert_eq!(
                rules_of(&model, "OrderItem"),
                [
                    (
                        "OrderItem",
                        Some("units <= 0"),
                        Some("Invalid number of units"),
                        "OrderingDomainException",
                        10
                    ),
                    (
                        "OrderItem",
                        Some("(unitPrice * units) < discount"),
                        Some("The total, of order item is lower than applied discount"),
                        "OrderingDomainException",
                        13
                    ),
                    (
                        "SetNewDiscount",
                        Some("discount < 0"),
                        Some("Discount is not valid"),
                        "OrderingDomainException",
                        18
                    ),
                ]
            );
            let item = model.rules.iter().find(|r| r.line == 18).unwrap();
            assert_eq!(item.method, "OrderItem.SetNewDiscount");
            assert_eq!(
                item.file,
                "Ordering.Domain/AggregatesModel/OrderAggregate/OrderItem.cs"
            );
        }

        #[test]
        fn ternary_coalesce_guard_helpers_and_else_give_the_throwing_condition() {
            let model = run();
            assert_eq!(
                rules_of(&model, "PaymentMethod"),
                [
                    (
                        "PaymentMethod",
                        Some("!(!string.IsNullOrWhiteSpace(cardNumber))"),
                        Some("nameof(cardNumber)"),
                        "OrderingDomainException",
                        8
                    ),
                    (
                        "PaymentMethod",
                        Some("alias == null"),
                        Some("nameof(alias)"),
                        "ArgumentNullException",
                        9
                    ),
                    (
                        "PaymentMethod",
                        Some("ArgumentOutOfRangeException.ThrowIfNegative(expiration.Year)"),
                        None,
                        "ArgumentOutOfRangeException",
                        10
                    ),
                    (
                        "PaymentMethod",
                        Some(r#"Guard.Against.NullOrEmpty(alias, message: "Alias, please")"#),
                        None,
                        "Guard",
                        11
                    ),
                    (
                        "PaymentMethod",
                        Some("expiration < DateTime.UtcNow"),
                        Some("nameof(expiration)"),
                        "OrderingDomainException",
                        14
                    ),
                    (
                        "PaymentMethod",
                        Some("!(expiration < DateTime.UtcNow)"),
                        Some("never {alias}"),
                        "ArgumentException",
                        18
                    ),
                ]
            );
        }

        #[test]
        fn a_throwing_helper_puts_the_rule_at_its_guarded_call() {
            let model = run();
            assert_eq!(
                rules_of(&model, "Order"),
                [(
                    "SetShippedStatus",
                    Some("OrderStatus != OrderStatus.Paid"),
                    Some(
                        "Is not possible to change the order status from {OrderStatus} to {orderStatusToChange}."
                    ),
                    "OrderingDomainException",
                    9
                )]
            );
        }

        #[test]
        fn throws_outside_entities_and_other_exceptions_are_no_rules() {
            let model = run();
            assert!(model.rules.iter().all(|r| !r.file.contains("Behaviors")));
            assert!(
                (model.rules.iter()).all(|r| r.exception != "InvalidOperationException"),
                "{:#?}",
                model.rules
            );
            // An exception class declared in a domain folder counts.
            assert_eq!(
                rules_of(&model, "Colour"),
                [(
                    "From",
                    Some("!SupportedColours.Contains(colour)"),
                    Some("code"),
                    "UnsupportedColourException",
                    9
                )]
            );
        }

        #[test]
        fn plain_models_in_model_folders_become_entities_with_their_rules() {
            let model = run();
            let kind =
                |name: &str| (model.entities.iter().find(|e| e.name == name)).map(|e| e.kind);
            assert_eq!(kind("CatalogItem"), Some(EntityKind::Entity));
            let files = |name: &str| -> Vec<(&str, &str)> {
                (model.entities.iter().filter(|e| e.name == name))
                    .map(|e| (e.id.as_str(), e.file.as_str()))
                    .collect()
            };
            assert_eq!(
                files("Order"),
                [(
                    "Order",
                    "Ordering.Domain/AggregatesModel/OrderAggregate/Order.cs"
                )]
            );
            assert_eq!(
                files("CatalogItem"),
                [("CatalogItem", "Catalog.API/Model/CatalogItem.cs")]
            );
            assert_eq!(kind("CustomerBasket"), Some(EntityKind::Entity));
            assert_eq!(kind("BasketItem"), Some(EntityKind::Entity));
            for skipped in [
                "CatalogItemDto",
                "ModelBase",
                "ModelExtensions",
                "Empty",
                "OrderingDomainException",
                "OrderStartedDomainEvent",
                "ValidatorBehavior",
            ] {
                assert_eq!(kind(skipped), None, "{skipped}");
            }
            assert_eq!(
                rules_of(&model, "CatalogItem"),
                [(
                    "RemoveStock",
                    Some("AvailableStock == 0"),
                    Some("Empty stock, product item {Name} is sold out"),
                    "CatalogDomainException",
                    11
                )]
            );
            assert_eq!(
                rules_of(&model, "BasketItem"),
                [(
                    "Validate",
                    Some("Quantity < 1"),
                    Some("Invalid number of units"),
                    "ValidationResult",
                    15
                )]
            );
            assert!(
                (model.relations.iter())
                    .any(|r| r.from == "CustomerBasket" && r.to == "BasketItem"),
                "{:#?}",
                model.relations
            );
        }

        #[test]
        fn fluent_validation_rules_per_property() {
            let model = run();
            let rows: Vec<(&str, &str, Vec<&str>, u32)> = (model.validations.iter())
                .map(|v| {
                    let rules = v.rules.iter().map(String::as_str).collect();
                    (v.target_type.as_str(), v.property.as_str(), rules, v.line)
                })
                .collect();
            assert_eq!(
                rows,
                [
                    (
                        "CreateOrderCommand",
                        "CardExpiration",
                        vec![
                            "NotEmpty()",
                            "Must(BeValidExpirationDate)",
                            r#"WithMessage("Please specify a valid, card expiration date")"#
                        ],
                        8
                    ),
                    (
                        "CreateOrderCommand",
                        "CardNumber",
                        vec!["NotEmpty()", "Length(12, 19)"],
                        7
                    ),
                    ("CreateOrderCommand", "City", vec!["NotEmpty()"], 6),
                    (
                        "CreateOrderCommand",
                        "Items",
                        vec![
                            "MaximumLength(200)",
                            "MustAsync(BeUnique)",
                            r#"WithMessage("'{PropertyName}' must be unique.")"#
                        ],
                        9
                    ),
                ]
            );
        }

        #[test]
        fn integration_events_with_publish_sites_services_and_handlers() {
            let model = run();
            let rows: Vec<(&str, Vec<String>, Vec<&str>)> = (model.integration_events.iter())
                .map(|e| {
                    let by = (e.published_by.iter())
                        .map(|p| format!("{} [{}] :{}", p.by, p.service, p.line))
                        .collect();
                    let handled = e.handled_by.iter().map(String::as_str).collect();
                    (e.type_name.as_str(), by, handled)
                })
                .collect();
            let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
            assert_eq!(
                rows,
                [
                    (
                        "OrderPaymentFailedIntegrationEvent",
                        s(&[
                            "OrderStatusChangedToStockConfirmedIntegrationEventHandler.Handle [PaymentProcessor] :15"
                        ]),
                        vec![]
                    ),
                    (
                        "OrderPaymentSucceededIntegrationEvent",
                        s(&[
                            "OrderStatusChangedToStockConfirmedIntegrationEventHandler.Handle [PaymentProcessor] :15"
                        ]),
                        vec![]
                    ),
                    (
                        "OrderStartedIntegrationEvent",
                        s(&["CreateOrderCommandHandler.Handle [Ordering.API] :19"]),
                        vec![]
                    ),
                    (
                        "OrderStatusChangedToPaidIntegrationEvent",
                        s(&[
                            "OrderStatusChangedToPaidDomainEventHandler.Handle [Ordering.API] :11"
                        ]),
                        vec!["CatalogPaidHandler"]
                    ),
                    (
                        "OrderStockConfirmedIntegrationEvent",
                        s(&["CatalogPaidHandler.Handle [PaymentProcessor] :25"]),
                        vec![]
                    ),
                    (
                        "OrderStockRejectedIntegrationEvent",
                        s(&["CatalogPaidHandler.Handle [PaymentProcessor] :25"]),
                        vec![]
                    ),
                    (
                        "StockChecked",
                        s(&["CatalogPaidHandler.Handle [PaymentProcessor] :26"]),
                        vec![]
                    ),
                    ("UnusedIntegrationEvent", vec![], vec![]),
                ]
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: &str = "namespace Shop.Seed;
public abstract class Entity { public void AddDomainEvent(object e) { } }
public interface IAggregateRoot { }
public abstract class AggregateRoot<T> : Entity, IAggregateRoot { }
public abstract class ValueObject { }
";

    const ORDER: &str = r#"using System;
namespace Shop.Domain.Sales;

/* An order. */
public class Order
    : Entity, IAggregateRoot
{
    private readonly List<OrderLine> _lines;
    private readonly List<OrderLine> _archive;
    public IReadOnlyCollection<OrderLine> Lines => _lines.AsReadOnly();
    [Required]
    public Money Total { get; private set; }
    public int? CustomerId { get; private set; }
    public OrderState State { get; private set; }

    public Order()
    {
        _lines = new List<OrderLine>();
        State = OrderState.New;
    }

    public void Submit()
    {
        if (State == OrderState.New)
        {
            AddDomainEvent(new OrderSubmitted(this, "}"));
            State = OrderState.Submitted;
        }
    }

    public void Approve()
    {
        if (State == OrderState.Submitted ||
            State == OrderState.OnHold)
        {
            State = OrderState.Approved;
        }
    }

    public void Ship()
    {
        if (State != OrderState.Approved)
        {
            Fail(OrderState.Shipped);
        }

        var shipped = new OrderShipped(Id);
        this.AddDomainEvent(shipped);
        State = OrderState.Shipped;
    }

    public void Cancel()
    {
        if (State == OrderState.Shipped || State == OrderState.Cancelled)
        {
            throw new InvalidOperationException("not { possible");
        }
        State = OrderState.Cancelled;
    }

    public void Hold() { State = OrderState.OnHold; }

    public void Reopen()
    {
        if (State == OrderState.Cancelled) { return; }
        else { State = OrderState.Submitted; }
    }

    public void Restore(OrderState previous) { State = previous; }

    public void Close() { }

    private void Fail(OrderState to)
    {
        throw new InvalidOperationException($"cannot go to {to}");
    }
}
"#;

    fn files() -> Vec<(&'static str, &'static str)> {
        vec![
            ("Domain/Seed/Entity.cs", SEED),
            ("Domain/Sales/Order.cs", ORDER),
            (
                "Domain/Sales/OrderState.cs",
                "namespace Shop.Domain.Sales;\n[Flags]\npublic enum OrderState\n{\n    New = 1,\n    Submitted,\n    OnHold,\n    Approved,\n    Shipped,\n    Cancelled\n}\n",
            ),
            (
                "Domain/Sales/OrderLine.cs",
                "namespace Shop.Domain.Sales;\npublic class OrderLine : Entity\n{\n    public string Sku { get; set; }\n    public int Units { get; private set; }\n}\n",
            ),
            (
                "Domain/Sales/Money.cs",
                "namespace Shop.Domain.Sales;\npublic record Money(decimal Amount, string Currency);\n",
            ),
            (
                "Domain/Customers/Customer.cs",
                "namespace Shop.Domain.Customers;\npublic class Customer : AggregateRoot<Guid>\n{\n    public Address Address { get; set; }\n    public void Close() { }\n    public void Rename(string name) { }\n}\n",
            ),
            (
                "Domain/Customers/Address.cs",
                "namespace Shop.Domain.Customers;\npublic class Address : ValueObject\n{\n    public string Street { get; set; }\n}\n",
            ),
            (
                "Data/ShopContext.cs",
                "namespace Shop.Data;\npublic class ShopContext : DbContext\n{\n    public DbSet<Order> Orders { get; set; }\n    public required DbSet<AuditEntry> Audit { get; set; }\n}\n",
            ),
            (
                "Data/AuditEntry.cs",
                "namespace Shop.Data;\npublic class AuditEntry\n{\n    public string Text { get; set; }\n}\n",
            ),
            (
                "App/SubmitOrderCommandHandler.cs",
                "namespace Shop.App;\npublic class SubmitOrderCommandHandler\n    : IRequestHandler<SubmitOrderCommand, bool>\n{\n    public async Task<bool> Handle(SubmitOrderCommand c, CancellationToken t)\n    {\n        var order = await _repo.GetAsync(c.Id);\n        order.Submit();\n        order.Close();\n        _customer.Rename(\"x\");\n        return true;\n    }\n}\n",
            ),
            (
                "App/GetOrderQueryHandler.cs",
                "namespace Shop.App;\npublic class GetOrderQueryHandler : IRequestHandler<GetOrderQuery>\n{\n}\n",
            ),
            (
                "App/ImportUseCase.cs",
                "namespace Shop.App;\npublic class ImportUseCase\n{\n    public void Run() { _order.Approve(); }\n}\n",
            ),
            (
                "App/OrderSubmittedHandler.cs",
                "namespace Shop.App;\npublic class OrderSubmittedHandler : INotificationHandler<OrderSubmitted>\n{\n}\n",
            ),
            (
                "Domain/bin/Debug/Ghost.cs",
                "public class Ghost : Entity, IAggregateRoot { }\n",
            ),
            ("Domain/obj/Gen.cs", "public class Gen : Entity { }\n"),
            (
                "Shop.Tests/FakeOrder.cs",
                "public class FakeOrder : Entity, IAggregateRoot { }\n",
            ),
        ]
    }

    fn run(files: &[(&str, &str)]) -> DomainModel {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        extract(dir.path())
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn has_diag(model: &DomainModel, needle: &str) -> bool {
        model.diagnostics.iter().any(|d| d.message.contains(needle))
    }

    #[test]
    fn entities_by_marker_record_folder_and_dbset() {
        let model = run(&files());
        let kinds: Vec<(&str, EntityKind)> = model
            .entities
            .iter()
            .map(|e| (e.id.as_str(), e.kind))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("Address", EntityKind::ValueObject),
                ("AuditEntry", EntityKind::Unknown),
                ("Customer", EntityKind::AggregateRoot),
                ("Money", EntityKind::ValueObject),
                ("Order", EntityKind::AggregateRoot),
                ("OrderLine", EntityKind::Entity),
            ]
        );
        assert!(model.entities.iter().all(|e| e.source == "csharp"));
        let order = model.entities.iter().find(|e| e.id == "Order").unwrap();
        assert_eq!(
            (order.file.as_str(), order.line),
            ("Domain/Sales/Order.cs", 5)
        );
        let field = |name: &str| order.fields.iter().find(|f| f.name == name).unwrap();
        assert_eq!(
            (
                field("_lines").type_name.as_str(),
                field("_lines").collection
            ),
            ("OrderLine", true)
        );
        assert!(field("Lines").collection);
        assert_eq!(field("CustomerId").type_name, "int");
        assert!(!field("State").collection);
        let money = model.entities.iter().find(|e| e.id == "Money").unwrap();
        assert_eq!(
            money
                .fields
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>(),
            ["Amount", "Currency"]
        );
    }

    #[test]
    fn relations_has_one_has_many_references() {
        let model = run(&files());
        let rels: Vec<(&str, &str, RelationKind, &str)> = model
            .relations
            .iter()
            .map(|r| (r.from.as_str(), r.to.as_str(), r.kind, r.via.as_str()))
            .collect();
        assert_eq!(
            rels,
            vec![
                ("Customer", "Address", RelationKind::HasOne, "Address"),
                ("Order", "Customer", RelationKind::References, "CustomerId"),
                ("Order", "Money", RelationKind::HasOne, "Total"),
                ("Order", "OrderLine", RelationKind::HasMany, "Lines"),
                ("Order", "OrderLine", RelationKind::HasMany, "_archive"),
            ]
        );
    }

    #[test]
    fn state_machine_guards_initial_and_events() {
        let model = run(&files());
        assert_eq!(model.state_machines.len(), 1);
        let m = &model.state_machines[0];
        assert_eq!((m.entity.as_str(), m.field.as_str()), ("Order", "State"));
        assert_eq!(m.enum_type, "OrderState");
        assert_eq!(
            m.states,
            s(&[
                "New",
                "Submitted",
                "OnHold",
                "Approved",
                "Shipped",
                "Cancelled"
            ])
        );
        assert_eq!(m.initial.as_deref(), Some("New"));
        let t = |method: &str| {
            m.transitions
                .iter()
                .find(|t| t.method == format!("Order.{method}"))
                .unwrap_or_else(|| panic!("no transition in {method}"))
        };
        let submit = t("Submit");
        assert_eq!(
            (submit.from.clone(), submit.to.as_str()),
            (s(&["New"]), "Submitted")
        );
        assert_eq!(submit.guard.as_deref(), Some("State == OrderState.New"));
        assert_eq!(submit.events, s(&["OrderSubmitted"]));
        assert_eq!(submit.file, "Domain/Sales/Order.cs");
        assert_eq!(t("Approve").from, s(&["Submitted", "OnHold"]));
        assert_eq!(
            t("Approve").guard.as_deref(),
            Some("State == OrderState.Submitted || State == OrderState.OnHold")
        );
        let ship = t("Ship");
        assert_eq!(ship.from, s(&["Approved"]));
        // An exit guard (throw, return, throwing helper) reads as the allowed
        // condition: the literal negation of the source text.
        assert_eq!(
            ship.guard.as_deref(),
            Some("!(State != OrderState.Approved)")
        );
        assert_eq!(ship.events, s(&["OrderShipped"]));
        assert_eq!(
            t("Cancel").from,
            s(&["New", "Submitted", "OnHold", "Approved"])
        );
        assert_eq!(
            t("Cancel").guard.as_deref(),
            Some("!(State == OrderState.Shipped || State == OrderState.Cancelled)")
        );
        assert_eq!(
            (t("Hold").from.clone(), t("Hold").guard.clone()),
            (vec![], None)
        );
        assert_eq!(
            t("Reopen").from,
            s(&["New", "Submitted", "OnHold", "Approved", "Shipped"])
        );
        assert_eq!(
            t("Reopen").guard.as_deref(),
            Some("!(State == OrderState.Cancelled)")
        );
        assert!(m.transitions.iter().all(|t| t.method != "Order.Restore"));
        assert!(has_diag(&model, "previous"));
        assert!(!model.complete);
    }

    #[test]
    fn events_with_raisers_and_handlers() {
        let model = run(&files());
        let events: Vec<(&str, Vec<String>, Vec<String>)> = model
            .events
            .iter()
            .map(|e| {
                assert_eq!(e.source, "csharp");
                (
                    e.type_name.as_str(),
                    e.raised_by.clone(),
                    e.handled_by.clone(),
                )
            })
            .collect();
        assert_eq!(
            events,
            vec![
                ("OrderShipped", s(&["Order.Ship"]), vec![]),
                (
                    "OrderSubmitted",
                    s(&["Order.Submit"]),
                    s(&["OrderSubmittedHandler"])
                ),
            ]
        );
        let sites: Vec<_> = (model.event_handler_sites("OrderSubmitted"))
            .map(|x| (x.handler.as_str(), x.file.as_str(), x.line))
            .collect();
        assert_eq!(
            sites,
            [("OrderSubmittedHandler", "App/OrderSubmittedHandler.cs", 2)]
        );
    }

    #[test]
    fn use_cases_with_request_and_unique_calls() {
        let model = run(&files());
        let cases: Vec<(&str, UseCaseKind, Option<&str>, Vec<String>)> = model
            .use_cases
            .iter()
            .map(|u| (u.id.as_str(), u.kind, u.request.as_deref(), u.calls.clone()))
            .collect();
        assert_eq!(
            cases,
            vec![
                (
                    "GetOrderQueryHandler",
                    UseCaseKind::Query,
                    Some("GetOrderQuery"),
                    vec![]
                ),
                (
                    "ImportUseCase",
                    UseCaseKind::Handler,
                    None,
                    s(&["Order.Approve"])
                ),
                (
                    "SubmitOrderCommandHandler",
                    UseCaseKind::Command,
                    Some("SubmitOrderCommand"),
                    s(&["Customer.Rename", "Order.Submit"])
                ),
            ]
        );
        let ambiguous = model
            .diagnostics
            .iter()
            .find(|d| d.message.contains("Close"))
            .expect("ambiguous Close");
        assert_eq!(ambiguous.file, "App/SubmitOrderCommandHandler.cs");
        assert_eq!(ambiguous.line, 9);
    }

    #[test]
    fn message_handlers_with_the_requests_they_send() {
        let model = run(&[
            (
                "Ordering/OrderPaymentSucceededIntegrationEventHandler.cs",
                r#"namespace Ordering;
public class OrderPaymentSucceededIntegrationEventHandler(
    IMediator mediator,
    ILogger<OrderPaymentSucceededIntegrationEventHandler> logger) :
    IIntegrationEventHandler<OrderPaymentSucceededIntegrationEvent>
{
    public async Task Handle(OrderPaymentSucceededIntegrationEvent @event)
    {
        var command = new SetPaidOrderStatusCommand(@event.OrderId);
        logger.LogInformation("Sending {Name}", "mediator.Send(new Fake())");
        await mediator.Send(command);
    }
}
"#,
            ),
            (
                "Billing/Consumers.cs",
                r#"public class InvoiceConsumer : IConsumer<Bus.OrderShipped>, IConsumer<OrderCancelled>
{
    public Task Consume(ConsumeContext<OrderShipped> context) => _sender.Send(new CreateInvoiceCommand());
}
public class AuditHandler : IHandleMessages<AuditMessage> { }
public class NotAHandler : INotificationHandler<OrderShipped> { }
"#,
            ),
        ]);
        let found: Vec<(&str, &str, Vec<String>, &str, u32)> = (model.message_handlers.iter())
            .map(|h| {
                assert_eq!(h.source, "csharp");
                (
                    h.id.as_str(),
                    h.message.as_str(),
                    h.sends.clone(),
                    h.file.as_str(),
                    h.line,
                )
            })
            .collect();
        let consumers = "Billing/Consumers.cs";
        assert_eq!(
            found,
            [
                ("AuditHandler", "AuditMessage", vec![], consumers, 5),
                (
                    "InvoiceConsumer",
                    "OrderCancelled",
                    s(&["CreateInvoiceCommand"]),
                    consumers,
                    1
                ),
                (
                    "InvoiceConsumer",
                    "OrderShipped",
                    s(&["CreateInvoiceCommand"]),
                    consumers,
                    1
                ),
                (
                    "OrderPaymentSucceededIntegrationEventHandler",
                    "OrderPaymentSucceededIntegrationEvent",
                    s(&["SetPaidOrderStatusCommand"]),
                    "Ordering/OrderPaymentSucceededIntegrationEventHandler.cs",
                    2
                ),
            ]
        );
    }

    const STATUS: &str = "namespace S;\npublic enum Status { New, Paid }\n";

    fn order(body: &str) -> Vec<(&'static str, String)> {
        let src = format!(
            "namespace S;\npublic class Order : Entity\n{{\n    public Status Status {{ get; private set; }}\n{body}}}\n"
        );
        vec![
            ("Domain/Status.cs", STATUS.into()),
            ("Domain/Order.cs", src),
        ]
    }

    fn run_owned(files: &[(&str, String)]) -> DomainModel {
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        run(&files)
    }

    #[test]
    fn a_mapping_assignment_creates_no_machine_and_no_gap() {
        let model = run_owned(&order("    public Order(Dto m) { Status = m.Status; }\n"));
        assert!(
            model.state_machines.is_empty(),
            "{:#?}",
            model.state_machines
        );
        assert!(!has_diag(&model, "non-literal"), "{:#?}", model.diagnostics);
    }

    #[test]
    fn one_literal_assignment_creates_the_machine_and_keeps_the_gap() {
        let model = run_owned(&order(
            "    public Order(Dto m) { Status = m.Status; }\n    public void Pay() { Status = Status.Paid; }\n",
        ));
        let [m] = model.state_machines.as_slice() else {
            panic!("{:#?}", model.state_machines)
        };
        assert_eq!(m.transitions.len(), 1);
        assert_eq!(m.transitions[0].to, "Paid");
        assert!(has_diag(&model, "non-literal"));
    }

    fn api(extra: &[(&'static str, &'static str)]) -> DomainModel {
        let mut files = vec![
            (
                "Api/ThingsController.cs",
                "using Microsoft.AspNetCore.Mvc;\nnamespace S;\npublic class ThingsController : Controller\n{\n    public ThingView Get([FromBody] CreateThing c) { return null; }\n    private Hidden Own() { return null; }\n}\n",
            ),
            (
                "Models/CreateThing.cs",
                "namespace S;\npublic class CreateThing { public string Name { get; set; } }\n",
            ),
            (
                "Models/ThingView.cs",
                "namespace S;\npublic class ThingView { public List<Line> Lines { get; set; } }\n",
            ),
            (
                "Models/Line.cs",
                "namespace S;\npublic class Line { public int Units { get; set; } }\n",
            ),
            (
                "Models/Hidden.cs",
                "namespace S;\npublic class Hidden { public int Units { get; set; } }\n",
            ),
            (
                "Models/Cart.cs",
                "namespace S;\npublic class Cart { public Line Top { get; set; } }\n",
            ),
        ];
        files.extend_from_slice(extra);
        run(&files)
    }

    fn names(model: &DomainModel) -> Vec<&str> {
        let mut n: Vec<&str> = model.entities.iter().map(|e| e.name.as_str()).collect();
        n.sort();
        n
    }

    #[test]
    fn a_class_only_used_by_controller_actions_is_an_api_dto_not_a_model() {
        // CreateThing/ThingView are action parameter/return; Line is reached
        // through ThingView but also a property of the kept Cart, so it stays.
        // Hidden is only in a private method: no action.
        assert_eq!(names(&api(&[])), ["Cart", "Hidden", "Line"]);
    }

    #[test]
    fn a_dbset_class_stays_a_model_though_an_action_returns_it() {
        let model = api(&[(
            "Data/Ctx.cs",
            "namespace S;\npublic class Ctx : DbContext { public DbSet<ThingView> Views { get; set; } }\n",
        )]);
        assert_eq!(names(&model), ["Cart", "Hidden", "Line", "ThingView"]);
    }

    #[test]
    fn a_class_with_only_injected_fields_is_no_model() {
        let model = run(&[(
            "Domain/Repo.cs",
            "namespace S;\npublic interface IDb { }\npublic class Repo { private readonly IDb _db; private static readonly Repo Instance = new(); }\n",
        )]);
        assert!(model.entities.is_empty(), "{:#?}", model.entities);
    }

    fn one(path: &str, text: &str) -> DomainModel {
        run(&[(path, text)])
    }

    #[test]
    fn private_mutable_fields_are_state() {
        let m = one(
            "Domain/Account.cs",
            "public class Account { private decimal _balance; public void Deposit(decimal x) { _balance += x; } public decimal Balance() { return _balance; } }",
        );
        assert_eq!(names(&m), ["Account"]);
        let weight = one(
            "Domain/Weight.cs",
            "public class Weight { private readonly decimal _kg; public decimal Kg() { return _kg; } }",
        );
        assert_eq!(names(&weight), ["Weight"]);
    }

    #[test]
    fn a_private_enum_field_keeps_entity_and_machine() {
        let m = run(&[
            (
                "Domain/DoorState.cs",
                "public enum DoorState { Open, Shut }",
            ),
            (
                "Domain/Door.cs",
                "public class Door { private DoorState _state; public void Shut() { _state = DoorState.Shut; } }",
            ),
        ]);
        assert_eq!(names(&m), ["Door"]);
        assert_eq!(m.state_machines.len(), 1);
    }

    #[test]
    fn readonly_fields_of_scanned_interfaces_and_stateless_classes_are_injected() {
        let m = run(&[
            ("Domain/IStore.cs", "public interface IStore { }"),
            (
                "Domain/Helper.cs",
                "public class Helper { public void Run() { } }",
            ),
            (
                "Domain/Repo.cs",
                "public class Repo { private readonly IStore _a; private readonly Helper _b; }",
            ),
            (
                "Domain/Odd.cs",
                "public class Odd { private readonly Unknown _u; }",
            ),
        ]);
        // An unresolvable type counts as state.
        assert_eq!(names(&m), ["Odd"]);
    }

    #[test]
    fn state_in_a_base_class_counts_and_a_property_type_of_a_kept_model_rescues() {
        let m = run(&[
            (
                "Domain/Contributors.cs",
                "public sealed class Contributors : ReadonlyDictionary<string, string> { public static readonly Contributors Empty = new(); }",
            ),
            (
                "Domain/Plain.cs",
                "public sealed class Plain { public static readonly Plain Empty = new(); }",
            ),
            (
                "Domain/App.cs",
                "public class App : Entity { public Contributors Contributors { get; set; } public Plain Plain { get; set; } }",
            ),
            ("Domain/Seed.cs", "public class Entity { }"),
        ]);
        let n = names(&m);
        assert!(n.contains(&"Contributors") && n.contains(&"Plain"), "{n:?}");
    }

    #[test]
    fn scanned_base_state_and_mutable_statics_count_but_not_singletons() {
        let m = run(&[
            (
                "Domain/Base.cs",
                "public abstract class Base { public int X { get; set; } }",
            ),
            ("Domain/Child.cs", "public class Child : Base { }"),
            (
                "Domain/Options.cs",
                "public class Options { public static bool On = true; }",
            ),
            (
                "Domain/Visitor.cs",
                "public class Visitor : Framework { private static readonly Visitor Instance = new(); }",
            ),
        ]);
        assert_eq!(names(&m), ["Child", "Options"]);
    }

    fn api_names(m: &DomainModel) -> Vec<(&str, &str)> {
        let mut v: Vec<_> = (m.api_models.iter())
            .map(|a| (a.name.as_str(), a.reason.as_str()))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn api_models_list_what_the_dto_rule_sets_aside_with_the_reason() {
        let m = api(&[]);
        assert_eq!(
            api_names(&m),
            [
                ("CreateThing", "action body of ThingsController.Get"),
                ("ThingView", "returned by ThingsController.Get"),
            ]
        );
        assert!(m.api_models[0].file.ends_with(".cs"));
    }

    #[test]
    fn a_reachable_only_model_names_the_api_model_it_hangs_on() {
        let m = run_owned(&[
            (
                "Models/Inner.cs",
                "public class Inner { public int Id { get; set; } }".into(),
            ),
            (
                "Models/Outer.cs",
                "public class Outer { public Inner Inner { get; set; } }".into(),
            ),
            (
                "Api/OrdersController.cs",
                controller(
                    "[ApiController]\n",
                    "ControllerBase",
                    "public Outer Get() { return null; }",
                ),
            ),
        ]);
        assert_eq!(
            api_names(&m),
            [
                ("Inner", "only reachable through api model Outer"),
                ("Outer", "returned by OrdersController.Get"),
            ]
        );
        assert!(m.entities.is_empty());
    }

    #[test]
    fn mongo_collections_and_bson_attributes_keep_a_type() {
        let ctl = controller(
            "[ApiController]\n",
            "ControllerBase",
            "public Task<List<Book>> Get() { return null; }\npublic Task<List<Shelf>> Shelves() { return null; }\npublic Task<List<Note>> Notes() { return null; }",
        );
        let m = run_owned(&[
            ("Models/Book.cs", "public class Book { [BsonId] public string Id { get; set; } }".into()),
            ("Models/Shelf.cs", "public class Shelf { public string Id { get; set; } }".into()),
            ("Models/Note.cs", "public class Note { public string Id { get; set; } }".into()),
            (
                "Services/S.cs",
                "public class S { public S(IMongoDatabase d) { _a = d.GetCollection<Shelf>(\"s\"); IMongoCollection<Note> n; } }".into(),
            ),
            ("Api/BooksController.cs", ctl),
        ]);
        assert_eq!(names(&m), ["Book", "Note", "Shelf"]);
    }

    #[test]
    fn an_injected_readonly_needs_a_scanned_interface_or_a_scanned_stateless_class() {
        let m = run(&[
            (
                "Domain/Street.cs",
                "public class Street : ValueOf<string, Street> { }",
            ),
            (
                "Domain/City.cs",
                "public class City : ValueOf<string, City> { }",
            ),
            (
                "Domain/Address.cs",
                "public class Address { private readonly Street _street; private readonly City _city; }",
            ),
            (
                "Domain/Priority.cs",
                "public class Priority : SmartEnum<Priority> { }",
            ),
            (
                "Domain/Ticket.cs",
                "public class Ticket { private readonly Priority _priority; }",
            ),
        ]);
        assert_eq!(
            names(&m),
            ["Address", "City", "Priority", "Street", "Ticket"]
        );
    }

    #[test]
    fn a_type_in_a_method_signature_of_a_kept_model_is_rescued() {
        let m = run_owned(&[
            (
                "Models/ReportFile.cs",
                "public class ReportFile { public string Name { get; set; } }".into(),
            ),
            (
                "Models/ReportOut.cs",
                "public class ReportOut { public ReportFile File { get; set; } }".into(),
            ),
            (
                "Domain/Report.cs",
                "public class Report : Entity { public int Id { get; set; } public void SetFile(ReportFile f) { } public ReportFile GetFile() { return null; } }".into(),
            ),
            ("Domain/Seed.cs", "public class Entity { }".into()),
            (
                "Api/ReportsController.cs",
                controller("[ApiController]\n", "ControllerBase", "public ReportOut Get() { return null; }"),
            ),
        ]);
        assert!(names(&m).contains(&"ReportFile"), "{:?}", names(&m));
        assert_eq!(
            api_names(&m),
            [("ReportOut", "returned by OrdersController.Get")]
        );
    }

    #[test]
    fn a_non_literal_assignment_in_a_method_keeps_machine_and_gap() {
        let m = run(&[
            ("Domain/JobState.cs", "public enum JobState { New, Done }"),
            (
                "Domain/Job.cs",
                "public class Job : Entity { public JobState State { get; private set; } public void Move(JobState next) { State = next; } }",
            ),
        ]);
        assert_eq!(m.state_machines.len(), 1, "{:#?}", m.state_machines);
        assert!(has_diag(&m, "non-literal"));
    }

    const MVC: &str = "using Microsoft.AspNetCore.Mvc;\n";

    fn controller(attrs: &str, base: &str, body: &str) -> String {
        format!("{MVC}{attrs}public class OrdersController : {base}\n{{\n{body}\n}}\n")
    }

    #[test]
    fn a_controller_returned_entity_without_ef_stays_a_model() {
        let m = run_owned(&[
            (
                "Entities/Order.cs",
                "public class Order { public int Id { get; set; } }".into(),
            ),
            (
                "Api/OrdersController.cs",
                controller(
                    "[ApiController]\n",
                    "ControllerBase",
                    "public Task<IEnumerable<Order>> Get() { return null; }",
                ),
            ),
        ]);
        assert_eq!(names(&m), ["Order"]);
    }

    #[test]
    fn a_type_with_behaviour_is_never_an_api_dto() {
        let m = run_owned(&[
            (
                "Models/License.cs",
                "public class License { public int Id { get; set; } public bool CanUse() { return true; } }".into(),
            ),
            (
                "Api/OrdersController.cs",
                controller("", "ControllerBase", "public License Get() { return null; }"),
            ),
        ]);
        assert_eq!(names(&m), ["License"]);
    }

    #[test]
    fn dapper_generics_and_table_attributes_keep_a_type() {
        let m = run_owned(&[
            (
                "Models/A.cs",
                "public class A { public int Id { get; set; } }".into(),
            ),
            (
                "Models/B.cs",
                "[Table(\"b\")]\npublic class B { public int Id { get; set; } }".into(),
            ),
            (
                "Models/C.cs",
                "public class C { public int Id { get; set; } }".into(),
            ),
            (
                "Data/Repo.cs",
                "public class Repo { public async Task Go() { await c.QueryAsync<A>(\"x\"); } }"
                    .into(),
            ),
            (
                "Api/OrdersController.cs",
                controller(
                    "[ApiController]\n",
                    "ControllerBase",
                    "public A GetA() { return null; }\npublic B GetB() { return null; }\npublic C GetC() { return null; }",
                ),
            ),
        ]);
        assert_eq!(names(&m), ["A", "B"]);
    }

    #[test]
    fn only_aspnet_controllers_count_and_non_body_parameters_do_not_bind() {
        let m = run_owned(&[
            ("Models/Thing.cs", "public class Thing { public int Id { get; set; } }".into()),
            ("Models/Filter.cs", "public class Filter { public int Id { get; set; } }".into()),
            ("Models/Body.cs", "public class Body { public int Id { get; set; } }".into()),
            (
                "Ui/GuiController.cs",
                "public class GuiController : UIViewController { public Thing Get() { return null; } }".into(),
            ),
            (
                "Api/OrdersController.cs",
                controller(
                    "[ApiController]\n",
                    "ControllerBase",
                    "public void Put([FromQuery] Filter f, Body b) { }",
                ),
            ),
        ]);
        assert_eq!(names(&m), ["Filter", "Thing"]);
    }

    #[test]
    fn bin_obj_and_tests_are_skipped() {
        let model = run(&files());
        assert!(model.entities.iter().any(|e| e.name == "Order"));
        for name in ["Ghost", "Gen", "FakeOrder"] {
            assert!(model.entities.iter().all(|e| e.name != name), "{name}");
        }
    }

    #[test]
    fn module_is_the_namespace() {
        let model = run(&[
            (
                "A/Item.cs",
                "namespace Shop.A;\npublic class Item : Entity { }\n",
            ),
            (
                "B/Thing.cs",
                "namespace Shop.B;\npublic class Thing : Entity { }\n",
            ),
        ]);
        let m = |n: &str| {
            model
                .entities
                .iter()
                .find(|e| e.name == n)
                .unwrap()
                .module
                .clone()
        };
        assert_eq!((m("Item"), m("Thing")), ("Shop.A".into(), "Shop.B".into()));
    }

    #[test]
    fn duplicate_names_are_qualified_and_reported() {
        let model = run(&[
            (
                "A/Item.cs",
                "\u{FEFF}namespace Shop.A;\npublic class Item : Entity { }\n",
            ),
            (
                "B/Item.cs",
                "namespace Shop.B;\npublic class Item : Entity { }\n",
            ),
        ]);
        let ids: Vec<&str> = model.entities.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["Shop.A.Item", "Shop.B.Item"]);
        assert!(has_diag(&model, "Item"));
        assert!(model.complete);
    }

    #[test]
    fn unreadable_file_is_a_diagnostic() {
        let big = format!("public class Big : Entity {{ }}\n{}", " ".repeat(1 << 20));
        let model = run(&[("Big.cs", big.as_str())]);
        assert!(model.entities.is_empty());
        assert_eq!(model.diagnostics[0].file, "Big.cs");
        assert!(!model.complete);
    }
}
