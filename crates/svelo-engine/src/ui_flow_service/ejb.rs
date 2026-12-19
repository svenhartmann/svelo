//! The `method-permission` and `exclude-list` entries of `ejb-jar.xml`.
use std::path::Path;

use svelo_core::{AccessState, Condition};

enum Rule {
    Roles(Vec<String>),
    Unchecked,
    Excluded,
    /// `method-params`, `method-intf`, or a part that is missing.
    Unreadable(String),
}

#[derive(Default)]
pub(super) struct Jars {
    /// `(module dir, ejb-name, method-name, rule)`.
    rules: Vec<(String, String, String, Rule)>,
    /// `(module dir, ejb-name, simple name of ejb-class)`.
    classes: Vec<(String, String, String)>,
    /// `(module dir, why)`: a descriptor could not be parsed, or `metadata-complete` is not `false`.
    broken: Vec<(String, String)>,
    /// Module dirs that have a descriptor.
    modules: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decision {
    NoEntry,
    State(AccessState),
    Unreadable(String),
}

fn text(n: roxmltree::Node, name: &str) -> Option<String> {
    let child = n.children().find(|c| c.has_tag_name(name))?;
    Some(child.text().unwrap_or("").trim().to_string())
}

impl Jars {
    /// A descriptor belongs to the module (project dir) that holds its path.
    pub(super) fn read(root: &Path, files: &[String], dirs: &[&str]) -> Jars {
        let mut jars = Jars::default();
        for f in files.iter().filter(|f| f.ends_with("ejb-jar.xml")) {
            let dir = (dirs.iter())
                .filter(|d| d.is_empty() || f.starts_with(&format!("{d}/")))
                .max_by_key(|d| d.len())
                .map_or("", |d| *d)
                .to_string();
            jars.modules.push(dir.clone());
            let parsed = std::fs::read_to_string(root.join(f))
                .map_err(|e| e.to_string())
                .and_then(|s| {
                    let doc = roxmltree::Document::parse(&s).map_err(|e| e.to_string())?;
                    jars.add(&dir, &doc);
                    Ok(())
                });
            if let Err(e) = parsed {
                jars.broken
                    .push((dir, format!("{f} is not readable ({e})")));
            }
        }
        jars
    }

    pub(super) fn has(&self, dir: &str) -> bool {
        self.modules.iter().any(|m| m == dir)
    }

    fn add(&mut self, dir: &str, doc: &roxmltree::Document) {
        let root = doc.root_element();
        if root
            .attribute("metadata-complete")
            .is_some_and(|v| v != "false")
        {
            let why = "`metadata-complete` is set, so the annotations are ignored";
            self.broken.push((dir.to_string(), why.into()));
        }
        for n in doc.descendants().filter(|n| n.is_element()) {
            match n.tag_name().name() {
                "session" | "message-driven" => {
                    if let (Some(name), Some(class)) = (text(n, "ejb-name"), text(n, "ejb-class")) {
                        let simple = class.rsplit('.').next().unwrap_or("").to_string();
                        self.classes.push((dir.to_string(), name, simple));
                    }
                }
                kind @ ("method-permission" | "exclude-list") => {
                    self.permission(dir, n, kind == "exclude-list")
                }
                _ => {}
            }
        }
    }

    fn permission(&mut self, dir: &str, n: roxmltree::Node, exclude: bool) {
        let roles: Vec<String> = (n.children().filter(|c| c.has_tag_name("role-name")))
            .map(|c| c.text().unwrap_or("").trim().to_string())
            .collect();
        let unchecked = n.children().any(|c| c.has_tag_name("unchecked"));
        let methods = n.children().filter(|c| c.has_tag_name("method"));
        for m in methods {
            let (Some(ejb), Some(name)) = (text(m, "ejb-name"), text(m, "method-name")) else {
                let why = "a `method` entry lacks `ejb-name` or `method-name`";
                self.broken.push((dir.to_string(), why.into()));
                continue;
            };
            let rule = if m
                .children()
                .any(|c| c.has_tag_name("method-params") || c.has_tag_name("method-intf"))
            {
                Rule::Unreadable(format!(
                    "the entry for `{ejb}.{name}` names method parameters or an interface"
                ))
            } else if exclude {
                Rule::Excluded
            } else if unchecked {
                Rule::Unchecked
            } else if !roles.is_empty() && roles.iter().all(|r| !r.is_empty()) {
                Rule::Roles(roles.clone())
            } else {
                Rule::Unreadable(format!(
                    "the `method-permission` for `{ejb}.{name}` has no readable role"
                ))
            };
            self.rules.push((dir.to_string(), ejb, name, rule));
        }
    }

    /// What the descriptor of module `dir` says about `method` of the bean that may be called `names`.
    pub(super) fn decide(&self, dir: &str, names: &[String], method: &str) -> Decision {
        if let Some((_, why)) = self.broken.iter().find(|(d, _)| d == dir) {
            return Decision::Unreadable(why.clone());
        }
        let mut names = names.to_vec();
        for (d, name, class) in &self.classes {
            if d == dir && names.contains(class) {
                names.push(name.clone());
            }
        }
        let hit: Vec<&Rule> = (self.rules.iter())
            .filter(|(d, e, m, _)| d == dir && names.contains(e) && (m == method || m == "*"))
            .map(|r| &r.3)
            .collect();
        if let Some(Rule::Unreadable(why)) = hit.iter().find(|r| matches!(r, Rule::Unreadable(_))) {
            return Decision::Unreadable(why.clone());
        }
        if hit.iter().any(|r| matches!(r, Rule::Excluded)) {
            return Decision::State(AccessState::Protected(Condition::Never));
        }
        if hit.is_empty() {
            return Decision::NoEntry;
        }
        Decision::State(state_of(hit.into_iter()))
    }
}

/// The state of the rules that apply: `unchecked` opens, otherwise the roles are unioned.
fn state_of<'r>(rules: impl Iterator<Item = &'r Rule> + Clone) -> AccessState {
    if rules.clone().any(|r| matches!(r, Rule::Unchecked)) {
        return AccessState::Open;
    }
    let mut roles: Vec<Condition> = Vec::new();
    for x in rules
        .filter_map(|r| {
            if let Rule::Roles(rs) = r {
                Some(rs)
            } else {
                None
            }
        })
        .flatten()
    {
        let c = Condition::Role(x.clone());
        if !roles.contains(&c) {
            roles.push(c);
        }
    }
    AccessState::Protected(if roles.len() == 1 {
        roles.remove(0)
    } else {
        Condition::Any(roles)
    })
}
