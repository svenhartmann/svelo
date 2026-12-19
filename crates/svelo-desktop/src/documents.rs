//! Open projects ("documents"), each with its own analysis and per-tab
//! state. Independent of Slint; `documents_ui.rs` shows them.
//!
//! # Per-document tab state
//!
//! A tab keeps its state in the active document instead of a
//! `thread_local!`. `show(ui, &Loaded)` runs whenever a document with an
//! analysis becomes active (after its analysis and on every switch), so a
//! tab builds its state lazily and only pushes it afterwards:
//!
//! ```ignore
//! pub fn show(ui: &AppWindow, data: &Loaded) {
//!     documents::with_active_state_or(|| build(data), |s: &mut XState| push(ui, s));
//! }
//! // In a callback:
//! documents::with_active_state(|s: &mut XState| { change(s); push(&ui, s) });
//! ```
//!
//! Work finished on another thread is stored with [`set_state`] for the
//! document that started it ([`active_id`] at start); it returns whether that
//! document is still the active one, i.e. whether to push.
//!
//! State is held per type in an `Rc<RefCell<T>>`; the store itself is not
//! borrowed while `f` runs, so `f` may trigger callbacks of other tabs.
//! Re-entering the same type panics, as a `RefCell` thread-local would.
//!
//! # Unsaved changes
//!
//! A view that edits a document (the configuration editor, the arc42
//! chapter editor) owns one part of it, marks that part dirty with a short
//! description and registers how to save it:
//!
//! ```ignore
//! documents::set_save_hook(doc, "config", move || write_config(&path, &text));
//! documents::mark_dirty(doc, "config", "Layer rules"); // after each edit
//! documents::mark_clean(doc, "config");                // after it saved itself
//! ```
//!
//! Closing the document, closing all or quitting then asks
//! "Save changes to <project>?" (`shell.rs`). Save runs the hook of every
//! dirty part through [`save`]; each part is marked clean on its success.

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use svelo_engine::core::CanonicalPath;

use svelo_engine::core::ServiceTopology;

use crate::context::Analysis;

pub type DocId = u64;

/// A project inside a monorepo that can be opened as its own document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubProject {
    pub name: String,
    /// `application`, `library`, … from the manifest, or `service` for a
    /// Compose build context.
    pub kind: String,
    /// Relative to the document root.
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Loading,
    Ready,
    Failed(String),
}

pub struct Document {
    pub id: DocId,
    pub root: PathBuf,
    pub name: String,
    pub status: Status,
    pub analysis: Option<Arc<Analysis>>,
    pub projects: Vec<SubProject>,
    /// The project set file when this document opens a set; `root` is then
    /// its primary project.
    pub set: Option<PathBuf>,
    states: HashMap<TypeId, Rc<dyn Any>>,
    /// Counts [`Document::forget_derived`]: a worker's result for an older
    /// analysis is dropped ([`generation`]).
    generation: u64,
    /// What is unsaved as (part, description), in the order it was first
    /// marked; empty: clean.
    unsaved: Vec<(&'static str, String)>,
    save_hooks: HashMap<&'static str, SaveHook>,
}

/// Saves one part's unsaved changes; `Err` is shown to the user.
pub type SaveHook = Box<dyn FnMut() -> Result<(), String>>;

impl Document {
    fn new(id: DocId, root: PathBuf) -> Self {
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.display().to_string());
        Document {
            id,
            root,
            name,
            status: Status::Loading,
            analysis: None,
            projects: Vec::new(),
            set: None,
            states: HashMap::new(),
            generation: 0,
            unsaved: Vec::new(),
            save_hooks: HashMap::new(),
        }
    }

    /// What opens this document again: the set file, else the folder.
    pub fn entry(&self) -> &Path {
        self.set.as_deref().unwrap_or(&self.root)
    }

    fn cell<T: 'static>(&self) -> Option<Rc<dyn Any>> {
        self.states.get(&TypeId::of::<T>()).cloned()
    }

    fn insert<T: 'static>(&mut self, state: T) -> Rc<dyn Any> {
        let cell: Rc<dyn Any> = Rc::new(RefCell::new(state));
        self.states.insert(TypeId::of::<T>(), cell.clone());
        cell
    }

    /// Drop the states built from the analysis ([`derived`]): a newer
    /// analysis arrived, and the views build them again when shown.
    pub fn forget_derived(&mut self) {
        DERIVED.with_borrow(|d| self.states.retain(|t, _| !d.contains(t)));
        self.generation += 1;
    }

    pub fn has_state<T: 'static>(&self) -> bool {
        self.states.contains_key(&TypeId::of::<T>())
    }

    pub fn is_dirty(&self) -> bool {
        !self.unsaved.is_empty()
    }

    /// What is unsaved, e.g. "Layer rules, Thresholds"; empty when clean.
    pub fn unsaved(&self) -> String {
        let what: Vec<&str> = self.unsaved.iter().map(|(_, w)| w.as_str()).collect();
        what.join(", ")
    }

    fn is_dirty_part(&self, part: &str) -> bool {
        self.unsaved.iter().any(|(p, _)| *p == part)
    }
}

/// The open documents in tab order and the active one.
#[derive(Default)]
pub struct Store {
    docs: Vec<Document>,
    active: Option<usize>,
    next: DocId,
}

impl Store {
    /// Open `root` as a new active document, or activate the document that
    /// already shows it. Returns its id and whether it is new.
    pub fn open(&mut self, root: &Path) -> (DocId, bool) {
        if let Some(i) = self
            .docs
            .iter()
            .position(|d| d.root == root && d.set.is_none())
        {
            self.active = Some(i);
            return (self.docs[i].id, false);
        }
        self.open_new(root)
    }

    fn open_new(&mut self, root: &Path) -> (DocId, bool) {
        self.next += 1;
        self.docs.push(Document::new(self.next, root.to_path_buf()));
        self.active = Some(self.docs.len() - 1);
        (self.next, true)
    }

    /// As [`Store::open`] for the project set in file `set` with primary
    /// project `primary`, shown as `name`.
    pub fn open_set(&mut self, set: &Path, primary: &Path, name: &str) -> (DocId, bool) {
        if let Some(i) = self.docs.iter().position(|d| d.set.as_deref() == Some(set)) {
            self.active = Some(i);
            return (self.docs[i].id, false);
        }
        let (id, _) = self.open_new(primary);
        let doc = &mut self.docs[self.active.expect("just opened")];
        doc.set = Some(set.to_path_buf());
        doc.name = name.to_string();
        (id, true)
    }

    /// Activate the document at tab `index`; false if there is none.
    pub fn activate(&mut self, index: usize) -> bool {
        if index >= self.docs.len() {
            return false;
        }
        self.active = Some(index);
        true
    }

    /// Close the document at tab `index` and drop its state. The tab to its
    /// right (else left) becomes active if the closed one was.
    pub fn close(&mut self, index: usize) -> Option<Document> {
        if index >= self.docs.len() {
            return None;
        }
        let doc = self.docs.remove(index);
        self.active = match self.active {
            _ if self.docs.is_empty() => None,
            Some(a) if a > index => Some(a - 1),
            Some(a) if a == index => Some(index.min(self.docs.len() - 1)),
            other => other,
        };
        Some(doc)
    }

    pub fn docs(&self) -> &[Document] {
        &self.docs
    }

    pub fn active_index(&self) -> Option<usize> {
        self.active
    }

    pub fn active(&self) -> Option<&Document> {
        self.active.map(|i| &self.docs[i])
    }

    pub fn get_mut(&mut self, id: DocId) -> Option<&mut Document> {
        self.docs.iter_mut().find(|d| d.id == id)
    }

    pub fn get(&self, id: DocId) -> Option<&Document> {
        self.docs.iter().find(|d| d.id == id)
    }

    pub fn index_of(&self, id: DocId) -> Option<usize> {
        self.docs.iter().position(|d| d.id == id)
    }

    /// Note that `what` of `part` of document `id` is unsaved; false if
    /// it is closed.
    pub fn mark_dirty(&mut self, id: DocId, part: &'static str, what: &str) -> bool {
        let Some(doc) = self.get_mut(id) else {
            return false;
        };
        if !doc.unsaved.iter().any(|(p, w)| *p == part && w == what) {
            doc.unsaved.push((part, what.to_string()));
        }
        true
    }

    /// `part` of document `id` has nothing unsaved; other parts keep
    /// theirs. False if nothing changed (already clean, or closed).
    pub fn mark_clean(&mut self, id: DocId, part: &str) -> bool {
        let Some(doc) = self.get_mut(id) else {
            return false;
        };
        let before = doc.unsaved.len();
        doc.unsaved.retain(|(p, _)| *p != part);
        doc.unsaved.len() != before
    }

    /// Snapshot hooks and tests; the window asks [`Document::is_dirty`].
    #[cfg(any(test, feature = "snapshot"))]
    pub fn is_dirty(&self, id: DocId) -> bool {
        self.get(id).is_some_and(Document::is_dirty)
    }

    /// Store `state` for document `id`; false if the document is closed.
    pub fn set_state<T: 'static>(&mut self, id: DocId, state: T) -> bool {
        self.get_mut(id).map(|d| d.insert(state)).is_some()
    }

    fn active_cell<T: 'static>(&self) -> Option<Rc<dyn Any>> {
        self.active()?.cell::<T>()
    }

    fn active_cell_or<T: 'static>(&mut self, build: impl FnOnce() -> T) -> Option<Rc<dyn Any>> {
        let doc = &mut self.docs[self.active?];
        Some(match doc.cell::<T>() {
            Some(cell) => cell,
            None => doc.insert(build()),
        })
    }
}

fn run<T: 'static, R>(cell: Rc<dyn Any>, f: impl FnOnce(&mut T) -> R) -> R {
    let cell = cell
        .downcast_ref::<RefCell<T>>()
        .expect("state is stored under its own type");
    f(&mut cell.borrow_mut())
}

/// The build units of a monorepo: directories below the opened folder that
/// are built on their own, i.e. manifest projects and local Compose build
/// contexts, one per path, without the root itself. Empty unless the
/// topology shows more than one project or a monorepo. The header chip,
/// its menu and the Services tab all count this list.
pub fn build_units(topology: &ServiceTopology) -> Vec<SubProject> {
    let mut out: Vec<SubProject> = Vec::new();
    let mut add = |name: &str, kind: &str, path: &str| {
        let path = path.trim_start_matches("./").trim_end_matches('/');
        if path.is_empty() || path == "." || out.iter().any(|p| p.path == path) {
            return;
        }
        out.push(SubProject {
            name: name.to_string(),
            kind: kind.to_string(),
            path: path.to_string(),
        });
    };
    for p in &topology.projects {
        add(&p.name, &p.kind, &p.path);
    }
    for s in &topology.services {
        if let Some(ctx) = &s.build_context {
            add(&s.name, "service", ctx);
        }
    }
    if topology.projects.len() > 1 || topology.monorepo {
        out
    } else {
        Vec::new()
    }
}

/// Where a sub-project lives on disk.
pub fn project_root(doc_root: &Path, project: &SubProject) -> PathBuf {
    let joined = doc_root.join(&project.path);
    joined.canonical().unwrap_or(joined)
}

thread_local! {
    static STORE: RefCell<Store> = RefCell::new(Store::default());
}

/// Read or change the store. Do not call other functions of this module
/// from `f`.
pub fn with_store<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    STORE.with_borrow_mut(f)
}

/// How often document `doc` dropped its derived state; 0 once closed.
/// Capture it when a worker starts and compare when its result arrives.
pub fn generation(doc: DocId) -> u64 {
    with_store(|s| s.get(doc).map_or(0, |d| d.generation))
}

/// The active document's id, if any.
pub fn active_id() -> Option<DocId> {
    with_store(|s| s.active().map(|d| d.id))
}

/// Run `f` on the active document's state of type `T`; `None` if there is
/// no active document or it has no such state yet.
pub fn with_active_state<T: 'static, R>(f: impl FnOnce(&mut T) -> R) -> Option<R> {
    let cell = with_store(|s| s.active_cell::<T>())?;
    Some(run(cell, f))
}

/// As [`with_active_state`], on document `doc` (active or not).
pub fn with_state<T: 'static, R>(doc: DocId, f: impl FnOnce(&mut T) -> R) -> Option<R> {
    let cell = with_store(|s| s.get(doc)?.cell::<T>())?;
    Some(run(cell, f))
}

/// Drop the active document's state of type `T`; the views build it again
/// when shown.
pub fn forget_active<T: 'static>() {
    with_store(|s| {
        if let Some(i) = s.active {
            s.docs[i].states.remove(&TypeId::of::<T>());
        }
    });
}

/// As [`with_active_state`], building the state with `build` first if the
/// active document has none. `None` only without an active document.
pub fn with_active_state_or<T: 'static, R>(
    build: impl FnOnce() -> T,
    f: impl FnOnce(&mut T) -> R,
) -> Option<R> {
    // Build outside the store borrow: `build` may be slow, never re-entrant.
    let missing = with_store(|s| s.active().is_some_and(|d| !d.has_state::<T>()));
    let built = missing.then(build);
    let cell = with_store(|s| match built {
        Some(state) => s.active_cell_or(|| state),
        None => s.active_cell::<T>(),
    })?;
    Some(run(cell, f))
}

thread_local! {
    static DERIVED: RefCell<HashSet<TypeId>> = RefCell::default();
}

/// Mark state type `T` as built from the document's analysis, so that
/// [`Document::forget_derived`] drops it (views, package tree, call slots;
/// not the layout or an editor with unsaved changes).
pub fn derived<T: 'static>() {
    DERIVED.with_borrow_mut(|d| d.insert(TypeId::of::<T>()));
}

thread_local! {
    static ON_DIRTY: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Called after a document became dirty or clean (the window redraws its
/// document tabs).
pub fn on_dirty_changed(f: impl Fn() + 'static) {
    ON_DIRTY.set(Some(Rc::new(f)));
}

fn dirty_changed() {
    if let Some(f) = ON_DIRTY.with_borrow(Clone::clone) {
        f();
    }
}

/// Note that `what` of `part` of document `doc` is unsaved (see the
/// module docs).
pub fn mark_dirty(doc: DocId, part: &'static str, what: &str) {
    if with_store(|s| s.mark_dirty(doc, part, what)) {
        dirty_changed();
    }
}

/// `part` of the document has no unsaved changes any more.
pub fn mark_clean(doc: DocId, part: &str) {
    // Every caret move marks a clean chapter clean: redraw only on a change.
    if with_store(|s| s.mark_clean(doc, part)) {
        dirty_changed();
    }
}

/// Snapshot hooks (`settings_view_ui`) and tests.
#[cfg(any(test, feature = "snapshot"))]
pub fn is_dirty(doc: DocId) -> bool {
    with_store(|s| s.is_dirty(doc))
}

/// How [`save`] saves `part` of document `doc`; replaces an earlier hook
/// of that part.
pub fn set_save_hook(
    doc: DocId,
    part: &'static str,
    hook: impl FnMut() -> Result<(), String> + 'static,
) {
    with_store(|s| {
        s.get_mut(doc)
            .map(|d| d.save_hooks.insert(part, Box::new(hook)))
    });
}

/// Save every dirty part of document `doc`; stops at the first error, so
/// the document stays dirty and open.
pub fn save(doc: DocId) -> Result<(), String> {
    let parts: Vec<&'static str> = with_store(|s| {
        s.get(doc)
            .map(|d| d.unsaved.iter().map(|(p, _)| *p).collect())
    })
    .unwrap_or_default();
    // A part saved already is clean, so a second entry of it does nothing.
    parts.into_iter().try_for_each(|part| save_part(doc, part))
}

/// Save `part` of document `doc` with its hook and mark it clean. A clean
/// part needs nothing; a dirty one without hook is an error.
pub fn save_part(doc: DocId, part: &'static str) -> Result<(), String> {
    let hook = with_store(|s| {
        let d = s.get_mut(doc)?;
        d.is_dirty_part(part).then(|| d.save_hooks.remove(part))
    });
    let Some(hook) = hook else {
        return Ok(());
    };
    let Some(mut hook) = hook else {
        return Err("nothing can save these changes yet".into());
    };
    // Run without the store borrowed: the hook may read documents.
    let result = hook();
    // Put it back unless the hook registered a new one.
    with_store(|s| {
        if let Some(d) = s.get_mut(doc) {
            d.save_hooks.entry(part).or_insert(hook);
        }
    });
    if result.is_ok() {
        mark_clean(doc, part);
    }
    result
}

/// Store `state` for document `doc` (e.g. from a worker thread's result).
/// Returns true if `doc` is the active document, so the caller pushes it.
pub fn set_state<T: 'static>(doc: DocId, state: T) -> bool {
    with_store(|s| s.set_state(doc, state) && s.active().is_some_and(|d| d.id == doc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_engine::core::{Service, ServiceProject};

    fn store(roots: &[&str]) -> Store {
        let mut s = Store::default();
        for r in roots {
            s.open(Path::new(r));
        }
        s
    }

    fn names(s: &Store) -> Vec<&str> {
        s.docs().iter().map(|d| d.name.as_str()).collect()
    }

    #[test]
    fn open_adds_an_active_loading_document_named_after_its_folder() {
        let s = store(&["/a/shop", "/b/api"]);
        assert_eq!(names(&s), ["shop", "api"]);
        assert_eq!(s.active_index(), Some(1));
        assert_eq!(s.active().map(|d| &d.status), Some(&Status::Loading));
    }

    #[test]
    fn opening_an_open_root_activates_it() {
        let mut s = store(&["/a/shop", "/b/api"]);
        let first = s.docs()[0].id;
        assert_eq!(s.open(Path::new("/a/shop")), (first, false));
        assert_eq!(s.docs().len(), 2);
        assert_eq!(s.active_index(), Some(0));
    }

    #[test]
    fn activate_switches_and_rejects_unknown_tabs() {
        let mut s = store(&["/a", "/b", "/c"]);
        assert!(s.activate(0));
        assert_eq!(s.active().map(|d| d.name.as_str()), Some("a"));
        assert!(!s.activate(3));
        assert_eq!(s.active_index(), Some(0));
    }

    #[test]
    fn close_keeps_a_neighbour_active_and_the_last_close_leaves_none() {
        let mut s = store(&["/x", "/a", "/b", "/c"]);
        s.close(0);
        assert_eq!(
            s.active().map(|d| d.name.as_str()),
            Some("c"),
            "left close keeps c"
        );
        s.activate(1);
        assert_eq!(s.close(1).map(|d| d.name), Some("b".into()));
        assert_eq!(s.active().map(|d| d.name.as_str()), Some("c"));
        s.close(1);
        assert_eq!(s.active().map(|d| d.name.as_str()), Some("a"));
        s.open(Path::new("/d"));
        s.activate(0);
        s.close(1);
        assert_eq!(s.active().map(|d| d.name.as_str()), Some("a"));
        s.close(0);
        assert!(s.active().is_none());
        assert!(s.close(0).is_none());
    }

    #[test]
    fn a_new_analysis_drops_only_derived_state() {
        let mut s = store(&["/a"]);
        let a = s.docs()[0].id;
        derived::<u32>();
        s.set_state(a, 1_u32);
        s.set_state(a, "layout");
        let doc = s.get_mut(a).unwrap();
        doc.forget_derived();
        assert!(!doc.has_state::<u32>(), "built from the analysis");
        assert!(doc.has_state::<&str>(), "not derived: kept");
        assert_eq!(doc.generation, 1, "results of older workers are dropped");
    }

    #[test]
    fn state_is_per_document_and_freed_on_close() {
        let mut s = store(&["/a", "/b"]);
        let (a, b) = (s.docs()[0].id, s.docs()[1].id);
        assert!(s.set_state(a, 1_u32));
        assert!(s.set_state(b, 2_u32));
        assert!(s.set_state(b, "b-only"));
        s.activate(0);
        assert_eq!(
            s.active_cell::<u32>().map(|c| run(c, |v: &mut u32| *v)),
            Some(1)
        );
        assert!(s.active_cell::<&str>().is_none());
        s.activate(1);
        let cell = s.active_cell::<u32>().expect("state of b");
        run(cell.clone(), |v: &mut u32| *v += 40);
        assert_eq!(run(cell.clone(), |v: &mut u32| *v), 42);
        s.close(1);
        assert_eq!(
            Rc::strong_count(&cell),
            1,
            "closing drops the store's handle"
        );
        assert!(!s.set_state(b, 3_u32));
    }

    #[test]
    fn thread_local_api_builds_lazily_once_per_document() {
        with_store(|s| *s = store(&["/a", "/b"]));
        let mut builds = 0;
        for _ in 0..2 {
            with_active_state_or(
                || {
                    builds += 1;
                    10_i64
                },
                |v: &mut i64| *v += 1,
            );
        }
        assert_eq!(builds, 1);
        assert_eq!(with_active_state(|v: &mut i64| *v), Some(12));
        with_store(|s| s.activate(0));
        assert_eq!(with_active_state(|v: &mut i64| *v), None);
        let b = with_store(|s| s.docs()[1].id);
        assert!(!set_state(b, 5_i64), "b is not active");
        with_store(|s| s.activate(1));
        assert_eq!(with_active_state(|v: &mut i64| *v), Some(5));
        // Another type's state may be used while one is borrowed.
        with_active_state_or(|| 1_u8, |_: &mut u8| ());
        let nested = with_active_state(|_: &mut i64| with_active_state(|v: &mut u8| *v));
        assert_eq!(nested, Some(Some(1)));
    }

    #[test]
    fn dirty_collects_what_is_unsaved_until_clean() {
        let mut s = store(&["/a", "/b"]);
        let (a, b) = (s.docs()[0].id, s.docs()[1].id);
        assert!(!s.is_dirty(a));
        assert!(s.mark_dirty(a, "config", "Layer rules"));
        assert!(s.mark_dirty(a, "config", "Thresholds"));
        assert!(s.mark_dirty(a, "config", "Layer rules"));
        assert!(s.is_dirty(a) && !s.is_dirty(b));
        assert_eq!(
            s.get(a).map(Document::unsaved).as_deref(),
            Some("Layer rules, Thresholds")
        );
        s.mark_clean(a, "config");
        assert!(!s.is_dirty(a));
        assert_eq!(s.index_of(b), Some(1));
        s.close(1);
        assert!(
            !s.mark_dirty(b, "config", "x"),
            "closed documents cannot be dirty"
        );
        assert!(!s.is_dirty(b));
    }

    #[test]
    fn save_runs_the_hook_and_marks_clean_only_on_success() {
        with_store(|s| *s = store(&["/a", "/b"]));
        let (a, b) = with_store(|s| (s.docs()[0].id, s.docs()[1].id));
        let calls = Rc::new(std::cell::Cell::new(0));
        let fail = Rc::new(std::cell::Cell::new(true));
        let (c, f) = (calls.clone(), fail.clone());
        set_save_hook(a, "config", move || {
            c.set(c.get() + 1);
            // The store is not borrowed while the hook runs.
            assert!(is_dirty(a));
            if f.get() {
                Err("disk full".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(save(a), Ok(()), "a clean document needs no save");
        assert_eq!(calls.get(), 0);
        mark_dirty(a, "config", "Layer rules");
        assert_eq!(save(a), Err("disk full".into()));
        assert!(is_dirty(a), "a failed save keeps the changes");
        fail.set(false);
        assert_eq!(save(a), Ok(()));
        assert!(!is_dirty(a));
        assert_eq!(calls.get(), 2);
        mark_dirty(b, "config", "Dashboard");
        assert!(save(b).is_err(), "no hook");
        assert!(is_dirty(b));
    }

    /// Settings and the arc42 editor each save and clean only their own
    /// part; Save in the close prompt saves both.
    #[test]
    fn each_part_saves_and_cleans_on_its_own() {
        with_store(|s| *s = store(&["/a"]));
        let a = with_store(|s| s.docs()[0].id);
        let saved = Rc::new(RefCell::new(Vec::new()));
        for part in ["config", "arc42"] {
            let log = saved.clone();
            set_save_hook(a, part, move || {
                log.borrow_mut().push(part);
                Ok(())
            });
        }
        mark_dirty(a, "config", "Layer rules");
        mark_dirty(a, "arc42", "arc42 chapter 5");
        mark_clean(a, "config");
        let unsaved = with_store(|s| s.get(a).map(Document::unsaved));
        assert_eq!(
            unsaved.as_deref(),
            Some("arc42 chapter 5"),
            "Settings' reload"
        );
        mark_dirty(a, "config", "Layer rules");
        assert_eq!(save_part(a, "config"), Ok(()));
        assert_eq!(*saved.borrow(), ["config"], "Settings' Save button");
        assert!(is_dirty(a));
        mark_dirty(a, "config", "Thresholds");
        assert_eq!(save(a), Ok(()));
        assert_eq!(
            *saved.borrow(),
            ["config", "arc42", "config"],
            "in marking order"
        );
        assert!(!is_dirty(a));
        set_save_hook(a, "arc42", || Err("disk full".into()));
        mark_dirty(a, "config", "Layer rules");
        mark_dirty(a, "arc42", "arc42 chapter 5");
        assert_eq!(save(a), Err("disk full".into()));
        let unsaved = with_store(|s| s.get(a).map(Document::unsaved));
        assert_eq!(
            unsaved.as_deref(),
            Some("arc42 chapter 5"),
            "the failed part stays"
        );
    }

    #[test]
    fn dirty_changes_notify_the_window() {
        with_store(|s| *s = store(&["/a"]));
        let a = with_store(|s| s.docs()[0].id);
        let seen = Rc::new(std::cell::Cell::new(0));
        let n = seen.clone();
        on_dirty_changed(move || n.set(n.get() + 1));
        mark_dirty(a, "config", "x");
        mark_clean(a, "config");
        mark_dirty(999, "config", "closed");
        assert_eq!(seen.get(), 2);
        // A caret move marks a clean chapter clean again: nothing to redraw.
        mark_clean(a, "config");
        mark_clean(999, "config");
        assert_eq!(seen.get(), 2, "already clean");
    }

    fn project(name: &str, path: &str, kind: &str) -> ServiceProject {
        ServiceProject {
            id: format!("project:{path}"),
            name: name.into(),
            path: path.into(),
            manifest: "Cargo.toml".into(),
            ecosystem: "rust".into(),
            kind: kind.into(),
            runtime: None,
            evidence: Vec::new(),
        }
    }

    fn service(name: &str, ctx: Option<&str>) -> Service {
        Service {
            id: name.into(),
            name: name.into(),
            compose_file: "compose.yaml".into(),
            build_context: ctx.map(Into::into),
            networks: Vec::new(),
            profiles: Vec::new(),
            project: None,
        }
    }

    fn topology(
        projects: Vec<ServiceProject>,
        services: Vec<Service>,
        mono: bool,
    ) -> ServiceTopology {
        ServiceTopology {
            schema_version: 1,
            root: "/r".into(),
            monorepo: mono,
            monorepo_reason: String::new(),
            compose_files: Vec::new(),
            services,
            projects,
            dependencies: Vec::new(),
            cycles: Vec::new(),
            diagnostics: Vec::new(),
            complete: true,
            ..Default::default()
        }
    }

    fn es_set(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/es-set")
            .join(name)
            .canonical()
            .expect("fixture")
    }

    #[test]
    fn a_set_opens_as_a_document_with_the_primary_as_root() {
        let (set, infra) = (es_set("search.svelo-set.toml"), es_set("infra"));
        let mut s = Store::default();
        let (id, new) = s.open_set(&set, &infra, "search");
        assert!(new);
        let d = s.get(id).expect("document");
        assert_eq!(
            (d.root.as_path(), d.name.as_str()),
            (infra.as_path(), "search")
        );
        assert_eq!(d.set.as_deref(), Some(set.as_path()));
        assert_eq!(d.entry(), set.as_path());
    }

    #[test]
    fn the_same_set_activates_and_the_folder_is_another_document() {
        let (set, infra) = (es_set("search.svelo-set.toml"), es_set("infra"));
        let mut s = Store::default();
        let (a, _) = s.open_set(&set, &infra, "search");
        let (folder, new) = s.open(&infra);
        assert!(new && folder != a, "primary as folder is its own document");
        assert_eq!(s.open_set(&set, &infra, "search"), (a, false));
        assert_eq!(s.active().map(|d| d.id), Some(a));
        assert_eq!(s.get(folder).expect("folder").entry(), infra.as_path());
    }

    #[test]
    fn build_units_are_projects_and_build_contexts_without_the_root() {
        let t = topology(
            vec![
                project("ws", ".", "workspace"),
                project("core", "crates/core", "library"),
            ],
            vec![
                service("orders", Some("services/orders/")),
                service("orders-worker", Some("./services/orders")),
                service("db", None),
                service("again", Some("crates/core")),
            ],
            true,
        );
        let subs = build_units(&t);
        let rows: Vec<(&str, &str, &str)> = subs
            .iter()
            .map(|p| (p.name.as_str(), p.kind.as_str(), p.path.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("core", "library", "crates/core"),
                ("orders", "service", "services/orders")
            ]
        );
    }

    #[test]
    fn a_single_project_has_no_build_units() {
        let t = topology(vec![project("one", ".", "application")], Vec::new(), false);
        assert!(build_units(&t).is_empty());
    }

    #[test]
    fn project_root_resolves_below_the_document_root() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonical()
            .expect("repository root");
        let p = SubProject {
            name: "orders".into(),
            kind: "service".into(),
            path: "examples/service-shop/services/orders".into(),
        };
        assert_eq!(
            project_root(&repo, &p),
            repo.join("examples/service-shop/services/orders")
        );
        assert!(project_root(&repo, &p).is_dir());
    }

    /// A compose project: every service with a build context is offered
    /// once, at a folder below the project, and image-only services are not.
    #[test]
    fn compose_project_offers_its_build_contexts() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/compose-services")
            .canonical()
            .expect("fixture");
        let t = svelo_engine::analyze_services(&root).expect("service topology");
        let subs = build_units(&t);
        let paths: Vec<&str> = subs.iter().map(|p| p.path.as_str()).collect();
        let mut contexts: Vec<String> = t
            .services
            .iter()
            .filter_map(|s| s.build_context.as_deref())
            .map(|c| c.trim_start_matches("./").trim_end_matches('/').to_string())
            .collect();
        contexts.sort();
        contexts.dedup();
        assert!(!contexts.is_empty(), "{:?}", t.services);
        for c in &contexts {
            assert_eq!(
                paths.iter().filter(|p| *p == c).count(),
                1,
                "{c} in {paths:?}"
            );
        }
        assert!(t.services.iter().any(|s| s.build_context.is_none()), "db");
        assert!(
            subs.iter().all(|p| project_root(&root, p).is_dir()),
            "{paths:?}"
        );
    }
}
