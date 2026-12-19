//! State-field rules shared by the C# and Java/Kotlin domain readers
//! (ADR 0022): what an assignment to a state field means, from the guards
//! (`if`, `else`, `switch`/`when`, a preceding exit) around it. What differs
//! per language is data in [`Dialect`] (how a block head reads, where an `if`
//! statement ends, the `switch` label) and the bare constants in [`Rules`].
use crate::lang_guard::{exits, open_blocks};
use crate::lang_text::{collapse, mentions, simple, split_top, unparen};
use std::collections::BTreeSet;

type Span = (usize, usize);

/// What an assignment to the state field means.
pub enum Step {
    Initial(String),
    NonLiteral(String),
    Transition {
        from: Vec<String>,
        to: String,
        guard: Option<String>,
        unread: Option<&'static str>,
    },
}

enum Guard {
    Any,
    /// States for which the transition may start, and the condition text.
    From(BTreeSet<String>, String),
    Unread(Option<String>, &'static str),
}

/// What precedes a block or statement.
pub enum Head {
    If(Span),
    /// `switch (…)`/`when (…)`, or a `when` without subject.
    Switch(Option<Span>),
    /// `else`, with the condition of its braced `if` when found.
    Else(Option<Span>),
    Other,
}

/// The per-language parts of the guard reading.
#[derive(Clone, Copy)]
pub struct Dialect {
    /// What precedes the block or statement starting at the offset.
    pub head: fn(&str, usize) -> Head,
    /// An `if` keyword at the offset: (condition, block or single statement).
    pub if_at: fn(&str, usize) -> Option<(Span, Span)>,
    /// Reason of the unread guard of a `switch` on the field.
    pub switch_label: &'static str,
}

/// One state field of one entity.
pub struct Rules<'a> {
    s: &'a str,
    field: &'a str,
    enum_type: &'a str,
    states: &'a [String],
    all: BTreeSet<String>,
    /// Constants usable without qualifier through an import.
    bare: BTreeSet<String>,
    helpers: &'a BTreeSet<&'a str>,
    dialect: Dialect,
}

impl<'a> Rules<'a> {
    pub fn new(
        s: &'a str,
        (field, enum_type): (&'a str, &'a str),
        states: &'a [String],
        helpers: &'a BTreeSet<&'a str>,
        bare: &dyn Fn(&str) -> bool,
        dialect: Dialect,
    ) -> Self {
        let all: BTreeSet<String> = states.iter().cloned().collect();
        let bare = all.iter().filter(|c| bare(c)).cloned().collect();
        Self {
            s,
            field,
            enum_type,
            states,
            all,
            bare,
            helpers,
            dialect,
        }
    }

    /// What the assignment at `stmt` with value `rhs` means.
    pub fn step(&self, body: Span, stmt: usize, rhs: Span, ctor: bool) -> Step {
        let value = collapse(&self.s[rhs.0..rhs.1]);
        let Some(to) = self.literal(&value) else {
            return Step::NonLiteral(value);
        };
        if ctor {
            return Step::Initial(to);
        }
        let (from, guard, unread) = match self.guard(body, stmt) {
            Guard::Any => (vec![], None, None),
            Guard::From(set, text) => (self.ordered(&set), Some(text), None),
            Guard::Unread(text, why) => (vec![], text, Some(why)),
        };
        Step::Transition {
            from,
            to,
            guard,
            unread,
        }
    }

    /// `E.V` or an imported bare `V`.
    pub fn literal(&self, value: &str) -> Option<String> {
        match value.rsplit_once('.') {
            Some((t, v)) => {
                (simple(t) == self.enum_type && self.all.contains(v)).then(|| v.to_string())
            }
            None => self.bare.contains(value).then(|| value.to_string()),
        }
    }

    fn ordered(&self, set: &BTreeSet<String>) -> Vec<String> {
        (self.states.iter())
            .filter(|x| set.contains(*x))
            .cloned()
            .collect()
    }

    fn guard(&self, body: Span, stmt: usize) -> Guard {
        let stack = open_blocks(self.s.as_bytes(), body.0, stmt);
        if let Some(g) = self.enclosing(stmt, &stack) {
            return g;
        }
        let start = stack.last().map_or(body.0, |&k| k + 1);
        self.preceding_exit(start, stmt)
            .map_or(Guard::Any, |c| self.read(c, true))
    }

    /// The guard from the nearest enclosing `if`, `else` or `switch`/`when`
    /// on the field.
    fn enclosing(&self, stmt: usize, stack: &[usize]) -> Option<Guard> {
        let on_field = |c: Span| mentions(&self.s[c.0..c.1], self.field);
        for h in std::iter::once(stmt).chain(stack.iter().rev().copied()) {
            match (self.dialect.head)(self.s, h) {
                Head::If(c) if on_field(c) => return Some(self.read(c, false)),
                Head::Else(Some(c)) if on_field(c) => return Some(self.read(c, true)),
                Head::Switch(Some(c)) if on_field(c) => {
                    let text = collapse(&self.s[c.0..c.1]);
                    return Some(Guard::Unread(Some(text), self.dialect.switch_label));
                }
                Head::Switch(None) => return Some(Guard::Unread(None, "when")),
                Head::Else(None) => {
                    return Some(Guard::Unread(None, "else without a braced if"));
                }
                _ => {}
            }
        }
        None
    }

    /// The condition of the nearest preceding sibling `if` on the field
    /// whose block exits.
    fn preceding_exit(&self, start: usize, stmt: usize) -> Option<Span> {
        let b = self.s.as_bytes();
        let mut found = None;
        let mut depth = 0;
        let mut k = start;
        while k < stmt {
            if depth == 0
                && let Some((cond, block)) =
                    (self.dialect.if_at)(self.s, k).filter(|x| x.1.1 < stmt)
            {
                if mentions(&self.s[cond.0..cond.1], self.field)
                    && exits(self.s, block, self.helpers)
                {
                    found = Some(cond);
                }
                k = block.1 + 1;
                continue;
            }
            match b[k] {
                b'{' | b'(' => depth += 1,
                b'}' | b')' => depth -= 1,
                _ => {}
            }
            k += 1;
        }
        found
    }

    /// `negate` for an exit or `else` guard: the text then reads as the
    /// allowed condition, the literal `!(…)` of the source, never simplified.
    fn read(&self, cond: Span, negate: bool) -> Guard {
        let text = &self.s[cond.0..cond.1];
        let shown = if negate {
            format!("!({})", collapse(text))
        } else {
            collapse(text)
        };
        match self.cond_set(text) {
            Some(set) if negate => Guard::From(self.all.difference(&set).cloned().collect(), shown),
            Some(set) => Guard::From(set, shown),
            None => Guard::Unread(Some(shown), "condition shape"),
        }
    }

    /// The states for which `cond` holds, when it is one of the read shapes.
    fn cond_set(&self, cond: &str) -> Option<BTreeSet<String>> {
        let c = unparen(cond);
        let ors = split_top(c, "||");
        if ors.len() > 1 {
            return ors
                .into_iter()
                .map(|p| self.cmp(p).filter(|x| x.0).map(|x| x.1))
                .collect();
        }
        let ands = split_top(c, "&&");
        if ands.len() > 1 {
            let removed: BTreeSet<String> = ands
                .into_iter()
                .map(|p| self.cmp(p).filter(|x| !x.0).map(|x| x.1))
                .collect::<Option<_>>()?;
            return Some(self.all.difference(&removed).cloned().collect());
        }
        let (eq, v) = self.cmp(c)?;
        let one = BTreeSet::from([v]);
        Some(if eq {
            one
        } else {
            self.all.difference(&one).cloned().collect()
        })
    }

    /// `field == E.A` → (true, A); `field != E.A` → (false, A).
    fn cmp(&self, part: &str) -> Option<(bool, String)> {
        let part = unparen(part);
        let (op, eq) = if part.contains("==") {
            ("==", true)
        } else {
            ("!=", false)
        };
        let (l, r) = part.split_once(op)?;
        let (l, r) = (l.trim(), r.trim());
        let lit = if self.is_field(l) {
            r
        } else if self.is_field(r) {
            l
        } else {
            return None;
        };
        self.literal(lit).map(|v| (eq, v))
    }

    fn is_field(&self, x: &str) -> bool {
        x == self.field || x.strip_prefix("this.") == Some(self.field)
    }
}
