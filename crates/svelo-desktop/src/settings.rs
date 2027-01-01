//! Personal desktop settings (`desktop.toml`, ADR 0002 decision 7).
//! Independent of Slint; `settings_file.rs` keeps the loaded file.
//!
//! ```toml
//! theme = "dark"            # "dark" | "light"; absent: follow the system
//! language = "de"           # "de" | "en"; absent: follow the system
//! recent = ["/work/shop"]   # most recent first, at most 10
//!
//! [window]
//! width = 1480              # logical pixels
//! height = 920
//!
//! [graph]                   # shared by every Graph of the window
//! explorer_width = 250      # logical pixels, dragged at the panel edge
//! details_width = 320
//! priorities = true         # highlight P1/P2 review priorities
//!
//! [screens]                 # the Screens view's route tree and details panel
//! tree_width = 330          # likewise [domain] for the Domain view
//! details_width = 360
//!
//! [session]                 # the documents open at the last quit
//! documents = ["/work/shop", "/work/api"]
//! active = 1
//!
//! [projects."/work/shop"]   # per project, keyed by its canonical path
//! tab = "graph"
//! display = 0
//! explorer_tab = 0
//! panes = [["graph"], ["dsm"]]  # optional: the pane layout (pane_store.rs)
//! ```
//!
//! The last view of a project lives under `[projects]` only; the session
//! lists paths. Writing keeps unknown keys and comments (`toml_edit`).
//! Values of the wrong type read as absent instead of failing the file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use svelo_engine::core::strip_verbatim;
use toml_edit::{Array, DocumentMut, Item, Table, value};

use crate::panes::Layout;

/// How many projects "Open recent" lists.
pub const RECENT_MAX: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    #[default]
    System,
    Dark,
    Light,
    SolarizedLight,
    SolarizedDark,
    GraphiteLight,
    GraphiteDark,
    CockpitLight,
    CockpitDark,
}

impl Theme {
    const NAMED: [(Theme, &'static str, i32, bool); 8] = [
        (Theme::Dark, "dark", 0, true),
        (Theme::Light, "light", 0, false),
        (Theme::SolarizedLight, "solarized-light", 1, false),
        (Theme::SolarizedDark, "solarized-dark", 1, true),
        (Theme::GraphiteLight, "graphite-light", 2, false),
        (Theme::GraphiteDark, "graphite-dark", 2, true),
        (Theme::CockpitLight, "cockpit-light", 3, false),
        (Theme::CockpitDark, "cockpit-dark", 3, true),
    ];

    /// The name in the settings file and `SVELO_DESKTOP_THEME`.
    pub fn parse(name: &str) -> Option<Theme> {
        Self::NAMED.iter().find(|n| n.1 == name).map(|n| n.0)
    }

    fn name(self) -> Option<&'static str> {
        Self::NAMED.iter().find(|n| n.0 == self).map(|n| n.1)
    }

    /// `Theme.family` and `Theme.dark` in Slint; `None` follows the system.
    pub fn look(self) -> Option<(i32, bool)> {
        Self::NAMED.iter().find(|n| n.0 == self).map(|n| (n.2, n.3))
    }

    pub fn from_look(family: i32, dark: bool) -> Theme {
        Self::NAMED
            .iter()
            .find(|n| n.2 == family && n.3 == dark)
            .map_or(if dark { Theme::Dark } else { Theme::Light }, |n| n.0)
    }
}

/// The Graph panels' widths in logical pixels (`ui/graph_panels.slint`
/// clamps them to the same ranges) and the priority highlight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphPanels {
    pub explorer_width: u32,
    pub details_width: u32,
    pub priorities: bool,
}

impl Default for GraphPanels {
    fn default() -> Self {
        GraphPanels {
            explorer_width: 250,
            details_width: 320,
            priorities: true,
        }
    }
}

impl GraphPanels {
    const EXPLORER: (u32, u32) = (180, 520);
    const DETAILS: (u32, u32) = (240, 560);

    fn read(item: Option<&Item>) -> Self {
        let d = Self::default();
        let width = |k: &str, (lo, hi): (u32, u32), or: u32| {
            item.and_then(|t| t.get(k)?.as_integer())
                .map_or(or, |v| v.clamp(i64::from(lo), i64::from(hi)) as u32)
        };
        GraphPanels {
            explorer_width: width("explorer_width", Self::EXPLORER, d.explorer_width),
            details_width: width("details_width", Self::DETAILS, d.details_width),
            priorities: item
                .and_then(|t| t.get("priorities")?.as_bool())
                .unwrap_or(d.priorities),
        }
    }
}

/// The tree's and the details panel's width of the Screens or the Domain
/// view, in logical pixels: dragged at the panel edges, a double click
/// resets one (`ui/graph_panels.slint`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidePanels {
    pub tree_width: u32,
    pub details_width: u32,
}

impl Default for SidePanels {
    fn default() -> Self {
        SidePanels {
            tree_width: 330,
            details_width: 360,
        }
    }
}

impl SidePanels {
    pub const TREE: (u32, u32) = (220, 640);
    pub const DETAILS: (u32, u32) = (280, 720);

    /// `w` dragged on the tree (`details` false) or details edge, kept in
    /// its range.
    pub fn set(&mut self, details: bool, w: f32) {
        let (lo, hi) = if details { Self::DETAILS } else { Self::TREE };
        let w = (w.round().max(0.0) as u32).clamp(lo, hi);
        if details {
            self.details_width = w;
        } else {
            self.tree_width = w;
        }
    }

    /// The default width of one side again.
    pub fn reset(&mut self, details: bool) {
        let d = Self::default();
        if details {
            self.details_width = d.details_width;
        } else {
            self.tree_width = d.tree_width;
        }
    }

    fn read(item: Option<&Item>) -> Self {
        let mut p = Self::default();
        let get = |k: &str| item.and_then(|t| t.get(k)?.as_integer());
        if let Some(w) = get("tree_width") {
            p.set(false, w as f32);
        }
        if let Some(w) = get("details_width") {
            p.set(true, w as f32);
        }
        p
    }

    fn render(&self, doc: &mut DocumentMut, key: &str) {
        // Written once changed, so a fresh file stays short.
        if *self != Self::default() || doc.get(key).is_some() {
            let t = table(doc, key);
            set(t, "tree_width", value(i64::from(self.tree_width)));
            set(t, "details_width", value(i64::from(self.details_width)));
        }
    }
}

/// The last view of one project.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProjectView {
    /// The focused pane's view.
    pub tab: String,
    pub display: i32,
    pub explorer_tab: i32,
    /// Panes and view tabs; `None` in files written before panes existed.
    pub layout: Option<Layout>,
}

/// The documents open at the last quit, in tab order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Session {
    pub documents: Vec<PathBuf>,
    pub active: usize,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Settings {
    pub theme: Theme,
    /// Empty: follow the system.
    pub language: String,
    /// Logical width and height.
    pub window: Option<(u32, u32)>,
    pub graph: GraphPanels,
    pub screens: SidePanels,
    pub domain: SidePanels,
    pub recent: Vec<PathBuf>,
    /// `None` until a session was recorded once.
    pub session: Option<Session>,
    pub projects: BTreeMap<String, ProjectView>,
    /// `trust_project_compiler = false`: never run a project's own compiler
    /// tooling (rust-analyzer, its TypeScript compiler). The app trusts it
    /// by default where it runs confined (ADR 0007); the key is only read,
    /// never written.
    pub distrust_project_compiler: bool,
    /// `rail_expanded = false` collapses the left sidebar to 66px icons-only;
    /// default `false` means the sidebar starts expanded (`224px` with labels).
    pub rail_collapsed: bool,
}

impl Settings {
    /// Put `root` first in the recent list, without duplicates.
    pub fn add_recent(&mut self, root: &Path) {
        self.recent.retain(|p| p != root);
        self.recent.insert(0, root.to_path_buf());
        self.recent.truncate(RECENT_MAX);
    }

    pub fn project(&self, root: &Path) -> Option<&ProjectView> {
        self.projects.get(&key(root))
    }

    pub fn set_project(&mut self, root: &Path, view: ProjectView) {
        self.projects.insert(key(root), view);
    }
}

/// How "Open recent" shows `root`: its folder name and the folder that
/// holds it, with the home directory as `~`.
pub fn recent_label(root: &Path, home: Option<&Path>) -> (String, String) {
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.display().to_string());
    let parent = root.parent().unwrap_or(root);
    let place = match home.and_then(|h| parent.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => parent.display().to_string(),
    };
    (name, place)
}

fn key(root: &Path) -> String {
    root.to_string_lossy().into_owned()
}

/// The documents to open at start and the tab to activate. Arguments win;
/// without them the last session's projects that still exist; without a
/// session the current directory, unless it is the file system root (an
/// app started from the Finder or a desktop launcher).
pub fn startup_roots(
    args: Vec<PathBuf>,
    settings: &Settings,
    cwd: Option<PathBuf>,
    exists: impl Fn(&Path) -> bool,
) -> (Vec<PathBuf>, usize) {
    if !args.is_empty() {
        return (args, 0);
    }
    let Some(session) = &settings.session else {
        let cwd = cwd.filter(|d| d.parent().is_some());
        return (cwd.into_iter().collect(), 0);
    };
    let mut active = 0;
    let mut roots = Vec::new();
    for (i, root) in session.documents.iter().enumerate() {
        if !exists(root) {
            continue;
        }
        if i <= session.active {
            active = roots.len();
        }
        roots.push(root.clone());
    }
    (roots, active)
}

/// Read `text`; an error names the first problem.
pub fn parse(text: &str) -> Result<(DocumentMut, Settings), String> {
    let doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| e.to_string())?;
    let settings = read(&doc);
    Ok((doc, settings))
}

fn read(doc: &DocumentMut) -> Settings {
    let theme = doc
        .get("theme")
        .and_then(Item::as_str)
        .and_then(Theme::parse)
        .unwrap_or_default();
    let window = doc.get("window").and_then(|w| {
        let side = |k: &str| u32::try_from(w.get(k)?.as_integer()?).ok();
        Some((side("width")?, side("height")?))
    });
    Settings {
        theme,
        language: doc
            .get("language")
            .and_then(Item::as_str)
            .unwrap_or("")
            .to_string(),
        window,
        graph: GraphPanels::read(doc.get("graph")),
        screens: SidePanels::read(doc.get("screens")),
        domain: SidePanels::read(doc.get("domain")),
        recent: paths(doc.get("recent")),
        session: doc.get("session").map(|s| Session {
            documents: paths(s.get("documents")),
            active: s
                .get("active")
                .and_then(Item::as_integer)
                .and_then(|a| usize::try_from(a).ok())
                .unwrap_or(0),
        }),
        projects: read_projects(doc.get("projects")),
        distrust_project_compiler: doc.get("trust_project_compiler").and_then(Item::as_bool)
            == Some(false),
        rail_collapsed: doc.get("rail_expanded").and_then(Item::as_bool) == Some(false),
    }
}

fn paths(item: Option<&Item>) -> Vec<PathBuf> {
    let Some(array) = item.and_then(Item::as_array) else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|v| v.as_str())
        .map(|p| strip_verbatim(p.into()))
        .collect()
}

fn read_projects(item: Option<&Item>) -> BTreeMap<String, ProjectView> {
    let Some(table) = item.and_then(Item::as_table_like) else {
        return BTreeMap::new();
    };
    let int = |t: &dyn toml_edit::TableLike, k: &str| {
        t.get(k)
            .and_then(Item::as_integer)
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0)
    };
    table
        .iter()
        .filter_map(|(path, item)| {
            let t = item.as_table_like()?;
            let view = ProjectView {
                tab: t
                    .get("tab")
                    .and_then(Item::as_str)
                    .unwrap_or("")
                    .to_string(),
                display: int(t, "display"),
                explorer_tab: int(t, "explorer_tab"),
                layout: crate::pane_store::read(t),
            };
            // Written as `\\?\C:\…` before 0.3.15.
            let path = strip_verbatim(path.into()).to_string_lossy().into_owned();
            Some((path, view))
        })
        .collect()
}

/// Write `settings` into `doc` and return the file text. Keys and
/// comments Svelo does not know stay as they were.
pub fn render(doc: &mut DocumentMut, settings: &Settings) -> String {
    match settings.theme.name() {
        None => remove(doc.as_table_mut(), "theme"),
        Some(name) => set(doc.as_table_mut(), "theme", value(name)),
    }
    if settings.language.is_empty() {
        remove(doc.as_table_mut(), "language");
    } else {
        set(
            doc.as_table_mut(),
            "language",
            value(settings.language.as_str()),
        );
    }
    if settings.rail_collapsed || doc.get("rail_expanded").is_some() {
        set(
            doc.as_table_mut(),
            "rail_expanded",
            value(!settings.rail_collapsed),
        );
    }
    set(
        doc.as_table_mut(),
        "recent",
        value(path_array(&settings.recent)),
    );
    if let Some((w, h)) = settings.window {
        let window = table(doc, "window");
        set(window, "width", value(i64::from(w)));
        set(window, "height", value(i64::from(h)));
    }
    // Written once changed, so a fresh file stays short.
    if settings.graph != GraphPanels::default() || doc.get("graph").is_some() {
        let g = &settings.graph;
        let t = table(doc, "graph");
        set(t, "explorer_width", value(i64::from(g.explorer_width)));
        set(t, "details_width", value(i64::from(g.details_width)));
        set(t, "priorities", value(g.priorities));
    }
    settings.screens.render(doc, "screens");
    settings.domain.render(doc, "domain");
    if let Some(session) = &settings.session {
        let t = table(doc, "session");
        set(t, "documents", value(path_array(&session.documents)));
        set(t, "active", value(session.active as i64));
    }
    render_projects(doc, &settings.projects);
    doc.to_string()
}

fn render_projects(doc: &mut DocumentMut, projects: &BTreeMap<String, ProjectView>) {
    if projects.is_empty() && doc.get("projects").is_none() {
        return;
    }
    let all = table(doc, "projects");
    all.set_implicit(true);
    // Removed in another app instance (`settings_file::merge_others`).
    all.retain(|path, item| projects.contains_key(path) || !item.is_table_like());
    for (path, view) in projects {
        let entry = all.entry(path).or_insert_with(|| Item::Table(Table::new()));
        if !entry.is_table() {
            *entry = Item::Table(Table::new());
        }
        let t = entry.as_table_mut().expect("just made a table");
        set(t, "tab", value(view.tab.as_str()));
        set(t, "display", value(i64::from(view.display)));
        set(t, "explorer_tab", value(i64::from(view.explorer_tab)));
        for (k, item) in view.layout.iter().flat_map(crate::pane_store::items) {
            set(t, k, item);
        }
    }
}

/// The table `name` at the top level; a value of another type there is
/// replaced.
fn table<'a>(doc: &'a mut DocumentMut, name: &str) -> &'a mut Table {
    let item = doc.entry(name).or_insert_with(|| Item::Table(Table::new()));
    if !item.is_table() {
        *item = Item::Table(Table::new());
    }
    item.as_table_mut().expect("just made a table")
}

/// Replace a value but keep the comments around it.
fn set(t: &mut Table, k: &str, mut new: Item) {
    let Some(old) = t.get_mut(k) else {
        t.insert(k, new);
        return;
    };
    if let (Some(o), Some(v)) = (old.as_value(), new.as_value_mut()) {
        *v.decor_mut() = o.decor().clone();
    }
    // Replacing the item in place keeps the key and the comment above it.
    *old = new;
}

fn remove(t: &mut Table, k: &str) {
    t.remove(k);
}

fn path_array(paths: &[PathBuf]) -> Array {
    paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Settings {
        let mut s = Settings {
            theme: Theme::Light,
            language: "de".into(),
            window: Some((1200, 800)),
            session: Some(Session {
                documents: vec!["/w/shop".into(), "/w/api".into()],
                active: 1,
            }),
            ..Settings::default()
        };
        s.add_recent(Path::new("/w/api"));
        s.add_recent(Path::new("/w/shop"));
        s.set_project(
            Path::new("/w/shop"),
            ProjectView {
                tab: "dsm".into(),
                display: 1,
                explorer_tab: 2,
                layout: Some(split_layout()),
            },
        );
        s
    }

    fn split_layout() -> Layout {
        let mut l = Layout::single("graph");
        l.open_tab("quality", None);
        l.split_right(Some("dsm"), None);
        l.set_ratio(0.62);
        l.focus(1);
        l
    }

    #[test]
    fn project_compilers_are_trusted_unless_turned_off() {
        assert!(!parse("").unwrap().1.distrust_project_compiler);
        let (_, off) = parse("trust_project_compiler = false\n").unwrap();
        assert!(off.distrust_project_compiler);
        let (mut doc, settings) = parse("trust_project_compiler = false\n").unwrap();
        assert!(render(&mut doc, &settings).contains("trust_project_compiler = false"));
    }

    #[test]
    fn the_pane_layout_is_stored_per_project_and_keeps_comments() {
        let text = "[projects.\"/w/shop\"]\ntab = \"graph\"\n# my split\npanes = [[\"graph\"]]\nnote = \"mine\"\n";
        let (mut doc, mut s) = parse(text).expect("valid");
        assert_eq!(
            s.projects["/w/shop"].layout,
            Some(Layout::single("graph")),
            "read"
        );
        s.projects.get_mut("/w/shop").expect("project").layout = Some(split_layout());
        let out = render(&mut doc, &s);
        for kept in ["# my split", "note = \"mine\""] {
            assert!(out.contains(kept), "{kept} lost:\n{out}");
        }
        assert!(
            out.contains("panes = [[\"graph\", \"quality\"], [\"dsm\"]]"),
            "{out}"
        );
        let (_, back) = parse(&out).expect("own output parses");
        assert_eq!(back.projects["/w/shop"].layout, Some(split_layout()));
    }

    /// Two Graphs on different packages, one at another display, and a
    /// File view are stored with their nodes and read back as they were.
    #[test]
    fn view_instances_are_stored_with_their_nodes() {
        let mut l = Layout::single("graph");
        let left = l.open_tab("graph", Some("crates/a")).expect("tab");
        l.tab_mut(left).expect("tab").display = 1;
        l.split_right(Some("file"), Some("crates/b/src/lib.rs"));
        let mut s = Settings::default();
        s.set_project(
            Path::new("/w/shop"),
            ProjectView {
                tab: "file".into(),
                layout: Some(l.clone()),
                ..ProjectView::default()
            },
        );
        let text = render(&mut DocumentMut::new(), &s);
        assert!(
            text.contains(
                "panes = [[\"graph\", { view = \"graph\", node = \"crates/a\", display = 1 }], \
                 [{ view = \"file\", node = \"crates/b/src/lib.rs\" }]]"
            ),
            "{text}"
        );
        let (_, back) = parse(&text).expect("own output parses");
        assert_eq!(back.projects["/w/shop"].layout, Some(l));
    }

    #[test]
    fn a_project_without_panes_has_no_layout() {
        let (_, s) = parse("[projects.\"/w/shop\"]\ntab = \"dsm\"\n").expect("valid");
        assert_eq!(s.projects["/w/shop"].layout, None);
    }

    /// "Follow left" is stored with the split layout and read back; a
    /// layout without the key does not follow.
    #[test]
    fn follow_is_stored_with_the_pane_layout() {
        let mut l = split_layout();
        l.follow_left = true;
        let mut s = Settings::default();
        s.set_project(
            Path::new("/w/shop"),
            ProjectView {
                layout: Some(l.clone()),
                ..ProjectView::default()
            },
        );
        let text = render(&mut DocumentMut::new(), &s);
        assert!(text.contains("pane_follow = true"), "{text}");
        let (_, back) = parse(&text).expect("own output parses");
        assert_eq!(back.projects["/w/shop"].layout, Some(l));
        let (_, old) =
            parse("[projects.\"/w/shop\"]\npanes = [[\"graph\"], [\"dsm\"]]\n").expect("valid");
        assert!(
            !old.projects["/w/shop"]
                .layout
                .as_ref()
                .expect("layout")
                .follow_left
        );
    }

    #[test]
    fn an_empty_file_is_the_default() {
        let (_, s) = parse("").expect("empty toml");
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn rendered_settings_read_back_equal() {
        let s = sample();
        let mut doc = DocumentMut::new();
        let text = render(&mut doc, &s);
        let (_, back) = parse(&text).expect("own output parses");
        assert_eq!(back, s, "{text}");
        assert!(text.contains("[projects.\"/w/shop\"]"), "{text}");
    }

    #[test]
    fn writing_keeps_unknown_keys_and_comments() {
        let text = "# my settings\ntheme = \"dark\" # chosen in the menu\nfuture = 1\n\n[window]\nwidth = 10\nheight = 10\nmaximized = true\n\n[projects.\"/w/shop\"]\ntab = \"start\"\npinned = [\"a\"]\n";
        let (mut doc, mut s) = parse(text).expect("valid");
        assert_eq!(s.theme, Theme::Dark);
        s.theme = Theme::Light;
        s.window = Some((1300, 900));
        s.projects.get_mut("/w/shop").expect("project").tab = "graph".into();
        let out = render(&mut doc, &s);
        for kept in [
            "# my settings",
            "# chosen in the menu",
            "future = 1",
            "maximized = true",
            "pinned = [\"a\"]",
        ] {
            assert!(out.contains(kept), "{kept} lost:\n{out}");
        }
        assert!(out.contains("theme = \"light\""), "{out}");
        assert!(out.contains("width = 1300"), "{out}");
        assert!(out.contains("tab = \"graph\""), "{out}");
    }

    #[test]
    fn every_theme_survives_writing_and_reading() {
        for theme in [
            Theme::Dark,
            Theme::Light,
            Theme::SolarizedLight,
            Theme::SolarizedDark,
        ] {
            let (mut doc, mut s) = parse("").expect("valid");
            s.theme = theme;
            let out = render(&mut doc, &s);
            assert_eq!(parse(&out).expect("valid").1.theme, theme, "{out}");
        }
        assert_eq!(Theme::parse("solarized-dark"), Some(Theme::SolarizedDark));
        assert_eq!(Theme::SolarizedLight.look(), Some((1, false)));
        assert_eq!(Theme::from_look(1, true), Theme::SolarizedDark);
        assert_eq!(Theme::from_look(0, false), Theme::Light);
        assert_eq!(Theme::System.look(), None);
    }

    #[test]
    fn system_theme_and_language_remove_their_keys() {
        let (mut doc, mut s) = parse("theme = \"dark\"\nlanguage = \"de\"\n").expect("valid");
        s.theme = Theme::System;
        s.language.clear();
        let out = render(&mut doc, &s);
        assert!(!out.contains("theme") && !out.contains("language"), "{out}");
    }

    #[test]
    fn values_of_the_wrong_type_read_as_absent() {
        let text = "theme = 3\nrecent = \"no list\"\n[window]\nwidth = -5\nheight = 7\n[session]\ndocuments = [\"/a\", 4]\nactive = \"x\"\n[projects]\n\"/a\" = 1\n\"/b\" = { tab = 2, display = 1 }\n";
        let (mut doc, s) = parse(text).expect("valid toml");
        assert_eq!(s.theme, Theme::System);
        assert!(s.recent.is_empty());
        assert_eq!(s.window, None);
        assert_eq!(
            s.session,
            Some(Session {
                documents: vec!["/a".into()],
                active: 0
            })
        );
        assert_eq!(s.projects.len(), 1);
        assert_eq!(s.projects["/b"].display, 1);
        // Writing over wrong types does not panic and repairs them.
        let mut s = s;
        s.set_project(Path::new("/a"), ProjectView::default());
        let (_, back) = parse(&render(&mut doc, &s)).expect("repaired");
        assert_eq!(back.projects.len(), 2);
    }

    #[test]
    fn graph_panel_widths_round_trip_and_are_clamped() {
        let (mut doc, mut s) = parse("").expect("valid");
        assert_eq!(s.graph, GraphPanels::default());
        assert!(
            !render(&mut doc, &s).contains("[graph]"),
            "default not written"
        );
        s.graph.explorer_width = 300;
        s.graph.priorities = false;
        let out = render(&mut doc, &s);
        assert_eq!(parse(&out).expect("valid").1.graph, s.graph);
        let (_, s) = parse("[graph]\nexplorer_width = 5\ndetails_width = 9000\n").expect("valid");
        assert_eq!((s.graph.explorer_width, s.graph.details_width), (180, 560));
    }

    #[test]
    fn side_panel_widths_are_clamped_reset_and_round_trip() {
        let (mut doc, mut s) = parse("").expect("valid");
        assert_eq!(s.domain, SidePanels::default());
        assert!(
            !render(&mut doc, &s).contains("[domain]"),
            "default not written"
        );
        s.domain.set(false, 10.0);
        assert_eq!(s.domain.tree_width, SidePanels::TREE.0, "too narrow");
        s.domain.set(true, 5000.0);
        assert_eq!(s.domain.details_width, SidePanels::DETAILS.1, "too wide");
        s.domain.set(false, 455.4);
        assert_eq!(s.domain.tree_width, 455);
        let out = render(&mut doc, &s);
        let back = parse(&out).expect("valid").1;
        assert_eq!(
            (back.domain, back.screens),
            (s.domain, SidePanels::default())
        );
        s.domain.reset(true);
        assert_eq!(s.domain.details_width, 360, "double click");
        assert_eq!(s.domain.tree_width, 455, "the other side stays");
        let (_, s) = parse("[screens]\ntree_width = 1\ndetails_width = 99999\n").expect("valid");
        assert_eq!((s.screens.tree_width, s.screens.details_width), (220, 720));
    }

    #[test]
    fn a_syntax_error_is_reported() {
        assert!(parse("theme = \n[[").is_err());
    }

    #[test]
    fn verbatim_windows_paths_load_without_prefix() {
        let text = r#"recent = ['\\?\C:\w\shop', '/w/api']
[session]
documents = ['\\?\C:\w\shop']
[projects.'\\?\C:\w\shop']
tab = "start"
"#;
        let (_, s) = parse(text).unwrap();
        assert_eq!(
            s.recent,
            [PathBuf::from(r"C:\w\shop"), PathBuf::from("/w/api")]
        );
        assert_eq!(s.session.unwrap().documents, [PathBuf::from(r"C:\w\shop")]);
        assert!(s.projects.contains_key(r"C:\w\shop"));
    }

    #[test]
    fn recent_is_most_recent_first_unique_and_capped() {
        let mut s = Settings::default();
        for i in 0..12 {
            s.add_recent(Path::new(&format!("/p{i}")));
        }
        s.add_recent(Path::new("/p5"));
        assert_eq!(s.recent.len(), RECENT_MAX);
        assert_eq!(s.recent[0], Path::new("/p5"));
        assert_eq!(s.recent[1], Path::new("/p11"));
        assert_eq!(
            s.recent.iter().filter(|p| *p == Path::new("/p5")).count(),
            1
        );
        assert!(!s.recent.contains(&PathBuf::from("/p0")));
    }

    #[test]
    fn recent_labels_shorten_the_home_directory() {
        let home = Some(Path::new("/Users/me"));
        let label = |p: &str| recent_label(Path::new(p), home);
        assert_eq!(label("/Users/me/w/shop"), ("shop".into(), "~/w".into()));
        assert_eq!(label("/Users/me/shop"), ("shop".into(), "~".into()));
        assert_eq!(label("/srv/api"), ("api".into(), "/srv".into()));
        assert_eq!(recent_label(Path::new("/srv/api"), None).1, "/srv");
    }

    #[test]
    fn arguments_win_over_the_session() {
        let s = sample();
        let (roots, active) = startup_roots(vec!["/x".into()], &s, None, |_| true);
        assert_eq!((roots, active), (vec![PathBuf::from("/x")], 0));
    }

    #[test]
    fn the_session_reopens_existing_projects_and_its_active_one() {
        let mut s = sample();
        s.session = Some(Session {
            documents: vec!["/gone".into(), "/a".into(), "/b".into(), "/c".into()],
            active: 2,
        });
        let (roots, active) = startup_roots(Vec::new(), &s, None, |p| p != Path::new("/gone"));
        assert_eq!(roots, [Path::new("/a"), Path::new("/b"), Path::new("/c")]);
        assert_eq!(active, 1, "/b stays active");
        // The active one is gone: its left neighbour becomes active.
        let (_, active) = startup_roots(Vec::new(), &s, None, |p| p != Path::new("/b"));
        assert_eq!(active, 1, "/a");
    }

    #[test]
    fn an_empty_session_opens_nothing() {
        let s = Settings {
            session: Some(Session::default()),
            ..Settings::default()
        };
        let (roots, _) = startup_roots(Vec::new(), &s, Some("/w".into()), |_| true);
        assert!(roots.is_empty());
    }

    #[test]
    fn without_a_session_the_current_directory_opens_unless_it_is_the_root() {
        let s = Settings::default();
        let (roots, _) = startup_roots(Vec::new(), &s, Some("/w/shop".into()), |_| true);
        assert_eq!(roots, [Path::new("/w/shop")]);
        let (roots, _) = startup_roots(Vec::new(), &s, Some("/".into()), |_| true);
        assert!(roots.is_empty());
    }

    // SPEC: R1
    #[test]
    fn graphite_themes_round_trip_through_parse_look_and_toml() {
        for (theme, expected_name, expected_look) in [
            (Theme::GraphiteLight, "graphite-light", (2, false)),
            (Theme::GraphiteDark, "graphite-dark", (2, true)),
        ] {
            assert_eq!(Theme::parse(expected_name), Some(theme));
            assert_eq!(theme.name(), Some(expected_name));
            assert_eq!(theme.look(), Some(expected_look));
            assert_eq!(Theme::from_look(expected_look.0, expected_look.1), theme);

            let (mut doc, mut s) = parse("").expect("valid");
            s.theme = theme;
            let out = render(&mut doc, &s);
            assert!(
                out.contains(&format!("theme = \"{expected_name}\"")),
                "expected theme = \"{expected_name}\" in:\n{out}"
            );
            assert_eq!(parse(&out).expect("valid").1.theme, theme, "{out}");
        }
    }
}
