//! Global Cmd+K / Ctrl+K command palette quick jump (R2): deterministic,
//! bounded linear search over all 13 views, active project modules/crates,
//! and quick actions, plus Slint overlay wiring and action dispatch.
//!
//! Standalone module with no `shell_ui` dependency (`deny_cycles = "file"`).

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::rc::Rc;

use slint::{ComponentHandle, SharedString};
use svelo_engine::core::NodeKind;

use crate::documents::{self, Status as DocStatus};
use crate::panes::VIEWS;
use crate::tab_support::{self, Texts};
use crate::tree::Tree;
use crate::ui::{AppWindow, CommandPaletteData, HelpData, PaletteItem, Theme};

/// Maximum number of entries shown in the command palette list.
pub const MAX_RESULTS: usize = 30;

/// Result category shown as a badge and used for deterministic tie-breaking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    View,
    Action,
    Module,
}

/// Built-in quick actions available in the command palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    ToggleDarkLight,
    ToggleSidebar,
    ThemeCockpit,
    ThemeGraphite,
    ThemeStandard,
    ThemeSolarized,
    SplitRight,
    OpenProject,
    MetricsHelp,
}

/// Dispatch target of a command palette entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    View(&'static str),
    Module(usize),
    Action(Action),
}

/// Project module/crate candidate indexed from the active graph tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleEntry {
    pub node: usize,
    pub label: String,
    pub path: String,
}

/// One ranked search hit returned by [`search`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub category: Category,
    pub target: Target,
    pub label: String,
    pub detail: String,
}

const VIEW_KEYS: [(&str, &str); 13] = [
    ("start", "Start"),
    ("architecture", "Architecture"),
    ("graph", "Graph"),
    ("dsm", "Matrix"),
    ("calls", "Calls"),
    ("services", "Services"),
    ("database", "Data"),
    ("runtime", "Runtime"),
    ("screens", "Screens"),
    ("access", "Access layers"),
    ("domain", "Domain"),
    ("quality", "Quality"),
    ("security", "Security"),
];

const ACTION_KEYS: [(Action, &str); 9] = [
    (Action::ToggleDarkLight, "Toggle dark/light"),
    (Action::ToggleSidebar, "Toggle sidebar"),
    (Action::ThemeCockpit, "Theme: Cockpit"),
    (Action::ThemeGraphite, "Theme: Graphite"),
    (Action::ThemeStandard, "Theme: Standard"),
    (Action::ThemeSolarized, "Theme: Solarized"),
    (Action::SplitRight, "Split right"),
    (Action::OpenProject, "Open project"),
    (Action::MetricsHelp, "Metrics & help"),
];

#[derive(Default)]
struct PaletteState {
    modules: Vec<ModuleEntry>,
    entries: Vec<Entry>,
}

thread_local! {
    static STATE: RefCell<PaletteState> = RefCell::new(PaletteState::default());
}

struct Ranked {
    rank: u8,
    category: Category,
    seq: usize,
    entry: Entry,
}

impl PartialEq for Ranked {
    fn eq(&self, other: &Self) -> bool {
        (self.rank, self.category, self.seq) == (other.rank, other.category, other.seq)
    }
}

impl Eq for Ranked {}

impl Ord for Ranked {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.rank, self.category, self.seq).cmp(&(other.rank, other.category, other.seq))
    }
}

impl PartialOrd for Ranked {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Localized badge label for a palette category.
pub fn category_label(category: Category, texts: &Texts) -> &str {
    match category {
        Category::View => texts.t("View"),
        Category::Module => texts.t("Module"),
        Category::Action => texts.t("Action"),
    }
}

fn category_kind(category: Category) -> &'static str {
    match category {
        Category::View => "view",
        Category::Module => "module",
        Category::Action => "action",
    }
}

fn view_label<'a>(view: &'a str, texts: &'a Texts) -> &'a str {
    let key = VIEW_KEYS
        .iter()
        .find(|&&(id, _)| id == view)
        .map_or(view, |&(_, k)| k);
    texts.t(key)
}

/// Extract all module/package nodes from `tree`, excluding individual files.
pub fn modules_from_tree(tree: &Tree) -> Vec<ModuleEntry> {
    tree.nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| !n.file)
        .map(|(node, n)| ModuleEntry {
            node,
            label: n.label.clone(),
            path: n.name.clone(),
        })
        .collect()
}

/// Clamp `index` into `0..len` (returning `0` for an empty list).
pub fn clamp_selection(index: i32, len: usize) -> i32 {
    if len == 0 || index <= 0 {
        return 0;
    }
    let last = i32::try_from(len - 1).unwrap_or(i32::MAX);
    index.min(last)
}

/// Advance `current` by `delta` and clamp safely without i32 overflow.
pub fn step_selection(current: i32, delta: i32, len: usize) -> i32 {
    if len == 0 {
        return 0;
    }
    clamp_selection(clamp_selection(current, len).saturating_add(delta), len)
}

fn field_rank(needle: &str, text: &str) -> Option<u8> {
    if text.is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    if lower == needle {
        Some(0)
    } else if lower.starts_with(needle) {
        Some(1)
    } else if lower.contains(needle) {
        Some(2)
    } else {
        None
    }
}

fn candidate_rank(needle: &str, primary: &str, secondary: &str) -> Option<u8> {
    let p = field_rank(needle, primary).map(|r| match r {
        0 => 0,
        1 => 2,
        _ => 3,
    });
    let s = field_rank(needle, secondary).map(|r| match r {
        0 => 1,
        1 => 4,
        _ => 5,
    });
    match (p, s) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn push_ranked(
    heap: &mut BinaryHeap<Ranked>,
    limit: usize,
    key: (u8, Category, usize),
    build: impl FnOnce() -> Entry,
) {
    if heap.len() == limit
        && let Some(worst) = heap.peek()
        && key >= (worst.rank, worst.category, worst.seq)
    {
        return;
    }
    let (rank, category, seq) = key;
    if heap.len() == limit {
        heap.pop();
    }
    heap.push(Ranked {
        rank,
        category,
        seq,
        entry: build(),
    });
}

fn default_entries(modules: &[ModuleEntry], texts: &Texts, limit: usize) -> Vec<Entry> {
    let mut out = Vec::with_capacity(limit.min(VIEWS.len() + ACTION_KEYS.len() + modules.len()));
    for &view in &VIEWS {
        if out.len() >= limit {
            return out;
        }
        let label = view_label(view, texts);
        let detail = if label.eq_ignore_ascii_case(view) {
            String::new()
        } else {
            view.to_string()
        };
        out.push(Entry {
            category: Category::View,
            target: Target::View(view),
            label: label.to_string(),
            detail,
        });
    }
    for &(action, key) in &ACTION_KEYS {
        if out.len() >= limit {
            return out;
        }
        out.push(Entry {
            category: Category::Action,
            target: Target::Action(action),
            label: texts.t(key).to_string(),
            detail: String::new(),
        });
    }
    for m in modules {
        if out.len() >= limit {
            break;
        }
        out.push(Entry {
            category: Category::Module,
            target: Target::Module(m.node),
            label: m.label.clone(),
            detail: if m.path == m.label {
                String::new()
            } else {
                m.path.clone()
            },
        });
    }
    out
}

/// Deterministic, case-insensitive, bounded O(N) search across views, actions,
/// and project modules. Exact matches outrank prefixes, which outrank substrings.
pub fn search(query: &str, modules: &[ModuleEntry], texts: &Texts, limit: usize) -> Vec<Entry> {
    if limit == 0 {
        return Vec::new();
    }
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return default_entries(modules, texts, limit);
    }
    let mut heap = BinaryHeap::with_capacity(limit);
    for (seq, &view) in VIEWS.iter().enumerate() {
        let label = view_label(view, texts);
        if let Some(rank) = candidate_rank(&needle, label, view) {
            let detail = if label.eq_ignore_ascii_case(view) {
                String::new()
            } else {
                view.to_string()
            };
            push_ranked(&mut heap, limit, (rank, Category::View, seq), || Entry {
                category: Category::View,
                target: Target::View(view),
                label: label.to_string(),
                detail,
            });
        }
    }
    for (seq, &(action, key)) in ACTION_KEYS.iter().enumerate() {
        let label = texts.t(key);
        if let Some(rank) = candidate_rank(&needle, label, key) {
            push_ranked(&mut heap, limit, (rank, Category::Action, seq), || Entry {
                category: Category::Action,
                target: Target::Action(action),
                label: label.to_string(),
                detail: String::new(),
            });
        }
    }
    for (seq, m) in modules.iter().enumerate() {
        if let Some(rank) = candidate_rank(&needle, &m.label, &m.path) {
            push_ranked(&mut heap, limit, (rank, Category::Module, seq), || Entry {
                category: Category::Module,
                target: Target::Module(m.node),
                label: m.label.clone(),
                detail: if m.path == m.label {
                    String::new()
                } else {
                    m.path.clone()
                },
            });
        }
    }
    heap.into_sorted_vec()
        .into_iter()
        .map(|r| r.entry)
        .collect()
}

fn active_modules() -> Vec<ModuleEntry> {
    if let Some(mods) = documents::with_active_state(|tree: &mut Rc<Tree>| modules_from_tree(tree))
    {
        return mods;
    }
    let analysis = documents::with_store(|s| {
        s.active()
            .filter(|d| d.status == DocStatus::Ready)
            .and_then(|d| d.analysis.clone())
    });
    let Some(analysis) = analysis else {
        return Vec::new();
    };
    analysis
        .run
        .graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.kind != NodeKind::File)
        .map(|(node, n)| ModuleEntry {
            node,
            label: n
                .name
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(&n.name)
                .to_string(),
            path: n.name.clone(),
        })
        .collect()
}

fn refresh(ui: &AppWindow, query: &str) {
    let texts = Texts::of(ui);
    let items: Vec<PaletteItem> = STATE.with_borrow_mut(|state| {
        state.entries = search(query, &state.modules, &texts, MAX_RESULTS);
        state
            .entries
            .iter()
            .map(|e| PaletteItem {
                label: e.label.clone().into(),
                detail: e.detail.clone().into(),
                kind: category_kind(e.category).into(),
                badge: category_label(e.category, &texts).into(),
            })
            .collect()
    });
    let pal = ui.global::<CommandPaletteData>();
    pal.set_items(tab_support::model(items));
    pal.set_selected(0);
}

/// Open the command palette, refreshing the module index from the active document.
pub fn open(ui: &AppWindow) {
    let modules = active_modules();
    STATE.with_borrow_mut(|state| state.modules = modules);
    let pal = ui.global::<CommandPaletteData>();
    pal.set_query(SharedString::new());
    refresh(ui, "");
    pal.set_open(true);
}

/// Close the command palette and reset transient query and selection state.
pub fn close(ui: &AppWindow) {
    let pal = ui.global::<CommandPaletteData>();
    pal.set_open(false);
    pal.set_query(SharedString::new());
    pal.set_selected(0);
}

fn apply_theme(ui: &AppWindow, family: i32, dark: bool) {
    ui.invoke_set_look(family, dark);
    ui.invoke_choose_theme(family, dark);
}

/// Execute a selected palette target and close the overlay cleanly.
pub fn dispatch(ui: &AppWindow, target: &Target) {
    close(ui);
    match *target {
        Target::View(view) => ui.invoke_navigate(view.into()),
        Target::Module(node) => ui.invoke_reveal_hit(node as i32),
        Target::Action(Action::ToggleDarkLight) => {
            let theme = ui.global::<Theme>();
            apply_theme(ui, theme.get_family(), !theme.get_dark());
        }
        Target::Action(Action::ToggleSidebar) => ui.invoke_toggle_rail(),
        Target::Action(Action::ThemeCockpit) => apply_theme(ui, 3, ui.global::<Theme>().get_dark()),
        Target::Action(Action::ThemeGraphite) => {
            apply_theme(ui, 2, ui.global::<Theme>().get_dark());
        }
        Target::Action(Action::ThemeStandard) => {
            apply_theme(ui, 0, ui.global::<Theme>().get_dark());
        }
        Target::Action(Action::ThemeSolarized) => {
            apply_theme(ui, 1, ui.global::<Theme>().get_dark());
        }
        Target::Action(Action::SplitRight) => ui.invoke_split_right(),
        Target::Action(Action::OpenProject) => ui.invoke_add_doc(),
        Target::Action(Action::MetricsHelp) => ui.global::<HelpData>().invoke_show(),
    }
}

/// Wire all `AppWindow` and `CommandPaletteData` callbacks.
pub fn wire(ui: &AppWindow) {
    let on_open = tab_support::with_ui(ui, |ui, ()| open(ui));
    ui.on_open_command_palette(move || on_open(()));
    let pal = ui.global::<CommandPaletteData>();
    let on_close = tab_support::with_ui(ui, |ui, ()| close(ui));
    pal.on_close(move || on_close(()));
    pal.on_query_changed(tab_support::with_ui(ui, |ui, q: SharedString| {
        let pal = ui.global::<CommandPaletteData>();
        if pal.get_query() != q {
            pal.set_query(q.clone());
        }
        refresh(ui, q.as_str());
    }));
    pal.on_move_selection(tab_support::with_ui(ui, |ui, delta: i32| {
        let len = STATE.with_borrow(|s| s.entries.len());
        let pal = ui.global::<CommandPaletteData>();
        pal.set_selected(step_selection(pal.get_selected(), delta, len));
    }));
    pal.on_execute(tab_support::with_ui(ui, |ui, index: i32| {
        let target = tab_support::index(index)
            .and_then(|i| STATE.with_borrow(|s| s.entries.get(i).map(|e| e.target.clone())));
        if let Some(target) = target {
            dispatch(ui, &target);
        }
    }));
}
