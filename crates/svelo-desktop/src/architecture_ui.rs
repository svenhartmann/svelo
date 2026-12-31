//! Architecture tab: the web viewer's arc42 reader (renderArc42Documentation
//! and the derived package maps in viewer_architecture.js). The document
//! comes from `svelo_engine::arc42_document`, as in the CLI's report.
//!
//! All tab state is one [`ArchitectureState`] per document (in
//! [`documents`]), built by [`state::build_from`] and shown by [`push`]
//! as one `ArchitectureModel` value.

mod adr_drift;
mod blocks;
mod catalogue;
#[cfg(test)]
mod check;
mod cursor;
mod diagram;
mod edit;
mod figure;
mod fitness;
mod follow;
mod goals;
mod goals_cockpit;
#[cfg(test)]
mod goals_cockpit_tests;
mod markdown;
mod mermaid;
mod rich;
mod sequence;
mod state;
mod sync;
mod target;
mod target_view;
mod view;
mod visual;
mod window;

use std::path::Path;

use slint::{ComponentHandle, SharedString};

use crate::context::Loaded;
use crate::documents;
use crate::tab_support::{self, Actions, Calls, TabState, Texts, index};
use crate::ui::{AppWindow, ArchitectureData, ArchitectureModel, RichData};
use follow::navigation;
use rich::view::{Key, Rich};
pub use state::ArchitectureState;
use state::{build_from, current, derived, follow_language, labels, open_scope, toggle_diagram};
use svelo_engine::report::package_map::Group;
use visual::{Action, Kind, RELATIONS_PAGE};

/// Register the tab's callbacks once at start-up.
pub fn wire(ui: &AppWindow) {
    let d = ui.global::<ArchitectureData>();
    let a = Actions::<ArchitectureState>::new(ui);
    d.on_select_chapter(a.on(select_chapter));
    d.on_open_catalogue(a.on0(|s, _| {
        s.catalogue = true;
        s.target_open = false;
        s.fitness_open = false;
        s.goals_open = false;
        s.adr_open = false;
    }));
    let toggle =
        a.on(|s, ui, (id, show): (SharedString, bool)| follow_tick(s, Some(ui), &id, show));
    d.on_toggle_diagram(move |id, show| toggle((id, show)));
    let toggle =
        a.on(|s, ui, (id, show): (SharedString, bool)| follow_tick(s, Some(ui), &id, show));
    ui.global::<RichData>()
        .on_toggle(move |id, show| toggle((id, show)));
    d.on_insert_diagram(a.on(|s, _, id: SharedString| insert_diagram(s, &id)));
    d.on_draft_changed(tab_support::with_ui(ui, |ui, text: SharedString| {
        crate::documents::with_active_state(|s: &mut ArchitectureState| {
            s.editor.edit(&text);
            show_editor(s, ui);
        });
    }));
    d.on_visual_changed(tab_support::with_ui(ui, |ui, _: bool| {
        crate::documents::with_active_state(|s: &mut ArchitectureState| show_editor(s, ui));
    }));
    wire_rich(ui);
    // Errors show in the editor itself.
    // Saved or discarded, the chapter is read again.
    d.on_save_edit(a.on0(|s, ui| {
        let what = s.editor.label(s.chapter);
        if save_draft(s).is_ok() {
            tab_support::saved_notice(ui, &what);
            ui.global::<RichData>().set_reading(true);
        }
    }));
    // The push opens the chapter again as it is saved.
    d.on_cancel_edit(a.on0(|s, ui| {
        s.editor.cancel();
        ui.global::<RichData>().set_reading(true);
    }));
    d.on_choose_location(tab_support::with_ui(ui, choose_location));
    d.on_navigate(navigation(
        ui,
        a.on(|s, _, scope: i32| {
            open_scope(s, Kind::Dependencies, index(scope));
        }),
    ));
    d.on_scope_selected(navigation(
        ui,
        a.on(|s, ui, i: i32| {
            let Some((kind, map)) = current(s, &labels(ui)) else {
                return;
            };
            let scope = index(i).and_then(|i| map.scopes.get(i).copied().flatten());
            open_scope(s, kind, scope);
        }),
    ));
    d.on_select_card(navigation(ui, a.on(select_card)));
    d.on_more_relations(a.on0(|s, _| {
        if let Some(kind) = derived(s, s.chapter) {
            let state = &mut s.maps[kind as usize];
            state.relations = state.relations.max(RELATIONS_PAGE) + RELATIONS_PAGE;
        }
    }));
    let action = navigation(ui, tab_support::with_ui(ui, |ui, ()| card_action(ui)));
    d.on_card_action(move || action(()));
    d.on_download(tab_support::with_ui(ui, download));
    d.on_plantuml(tab_support::with_ui(ui, |ui, unit: SharedString| {
        plantuml(ui, &unit)
    }));
    follow::wire();
    wire_target(ui);
}

/// The target architecture page's callbacks ([`target`]).
fn wire_target(ui: &AppWindow) {
    use target::PAGE;
    let d = ui.global::<ArchitectureData>();
    let a = Actions::<ArchitectureState>::new(ui);
    d.on_open_target(a.on0(|s, _| {
        s.target_open = true;
        s.catalogue = false;
        s.fitness_open = false;
        s.goals_open = false;
        s.adr_open = false;
    }));
    d.on_open_fitness(a.on0(|s, _| {
        s.fitness_open = true;
        s.catalogue = false;
        s.target_open = false;
        s.goals_open = false;
        s.adr_open = false;
    }));
    d.on_open_goals(a.on0(|s, _| {
        s.goals_open = true;
        s.catalogue = false;
        s.target_open = false;
        s.fitness_open = false;
        s.adr_open = false;
    }));
    d.on_open_adr(a.on0(|s, _| {
        s.adr_open = true;
        s.catalogue = false;
        s.target_open = false;
        s.fitness_open = false;
        s.goals_open = false;
    }));
    let open_settings = tab_support::with_ui(ui, |ui, ()| {
        crate::panes_ui::change(ui, |l| l.navigate("settings"));
    });
    d.on_fitness_open_settings(move || open_settings(()));
    let open_src = tab_support::with_ui(ui, |_, (file, line): (SharedString, i32)| {
        if let Some(root) = crate::documents::with_store(|s| s.active().map(|d| d.root.clone())) {
            let _ = crate::editor::open(&root, &file, line.max(1) as u32);
        }
    });
    d.on_fitness_open_source(move |file, line| open_src((file, line)));
    d.on_target_violations(a.on(|s, _, on: bool| {
        s.target.only_violations = on;
        s.target.limit = PAGE;
    }));
    d.on_target_query(a.on(|s, _, q: SharedString| {
        s.target.query = q.to_string();
        s.target.limit = PAGE;
    }));
    d.on_target_more(a.on0(|s, _| s.target.limit += PAGE));
    d.on_target_select(a.on(|s, _, i: i32| {
        if let Ok(i) = usize::try_from(i) {
            target::select(&mut s.target, i);
        }
    }));
    d.on_target_component(a.on(|s, _, i: i32| {
        if let Ok(i) = usize::try_from(i) {
            target::toggle_component(&mut s.target, i);
        }
    }));
    // Graph-tab nodes are the graph's nodes; release the state before revealing.
    d.on_target_reveal(tab_support::with_ui(ui, |ui, name: SharedString| {
        let node = crate::documents::with_active_state(|s: &mut ArchitectureState| {
            s.graph.nodes.iter().position(|n| n.name == name.as_str())
        })
        .flatten();
        if let Some(n) = node {
            crate::panes_ui::reveal(ui, n);
        }
    }));
}

impl TabState for ArchitectureState {
    fn push(&mut self, ui: &AppWindow) {
        follow_language(self, ui, Texts::of(ui).doc_lang());
        push(ui, self);
    }

    fn arrive(&mut self, _: &AppWindow) {
        if let Ok(doc) = &self.doc
            && let Some(path) = self.editor.snapshot(doc, self.chapter)
        {
            self.saved = path;
        }
    }

    fn pending(ui: &AppWindow, error: Option<&str>) {
        let mut m = ArchitectureModel::default();
        if let Some(e) = error {
            m.state = 2;
            m.error = e.into();
        }
        ui.global::<ArchitectureData>().set_model(m);
    }
}

/// Show the active document's tab. Its state is built once per document,
/// on a worker thread.
pub fn show(ui: &AppWindow, data: &Loaded) {
    let lang = Texts::of(ui).doc_lang();
    tab_support::show_async(ui, || {
        let id = crate::documents::active_id().unwrap_or_default();
        let calls = Calls::of(data);
        let (root, config, graph, report) = (
            data.root.to_path_buf(),
            data.run.config.clone(),
            data.run.graph.clone(),
            data.run.report.clone(),
        );
        move || {
            let mut state = build_from(&root, &config, graph, &report, &calls.get(), lang);
            state.editor.doc = id;
            state
        }
    });
}

/// The chapter is always open in the editor; unsaved changes keep their
/// chapter open. File → Save and Save in the close and quit prompt save
/// its draft as the Save button does, on the document's tab state as it
/// is then.
fn open_editor(s: &mut ArchitectureState) {
    let Ok(doc) = &s.doc else { return };
    if s.editor.is_dirty()
        && let Some(c) = s.editor.open_chapter()
    {
        s.chapter = c;
    }
    s.editor.ensure_open(doc, s.chapter);
    let id = s.editor.doc;
    documents::set_save_hook(id, edit::PART, move || {
        documents::with_state(id, save_draft)
            .unwrap_or_else(|| Err("The Architecture tab is still loading; save again.".into()))
    });
}

/// Another chapter, unless this one has unsaved changes: they are never
/// dropped, the save bar asks to save or discard them first.
fn select_chapter(s: &mut ArchitectureState, ui: &AppWindow, n: i32) {
    let n = u8::try_from(n).unwrap_or(5);
    if s.editor.is_dirty() && n != s.chapter {
        let texts = Texts::of(ui);
        let why = texts.t("Save or discard the changes to this chapter first.");
        s.editor.set_error(why.to_string());
    } else {
        // Another chapter opens to read.
        if n != s.chapter {
            ui.global::<RichData>().set_reading(true);
        }
        s.chapter = n;
    }
    s.catalogue = false;
    s.target_open = false;
    s.fitness_open = false;
    s.goals_open = false;
    s.adr_open = false;
}

/// Tick diagram `id` on or off; the open chapter's file follows at once
/// (its diagram blocks in or out) when the diagram is the chapter's or in
/// its text, the file holds the chapter and it has no unsaved changes.
fn follow_tick(s: &mut ArchitectureState, ui: Option<&AppWindow>, id: &str, show: bool) {
    toggle_diagram(s, ui, id, show);
    if !s.figure_error.is_empty() || s.editor.is_dirty() {
        return;
    }
    // A package map level is written off the UI thread; its doc is late.
    let level = svelo_engine::core::Arc42Config::level_of(id).is_some();
    // Off takes its block out too: own text keeps a block that is not hidden.
    if !show
        && !level
        && let Ok(doc) = &s.doc
    {
        let text = s.editor.chapter(doc, s.chapter);
        let without = svelo_engine::report::arc42_file::without_diagram(&text, id);
        if without != text {
            s.editor.edit(&without);
        }
    }
    let ours = s.doc.as_ref().is_ok_and(|doc| {
        doc.diagrams
            .iter()
            .any(|d| d.id == id && d.chapter == s.chapter)
            || svelo_engine::report::arc42_file::diagram_ranges(&s.editor.chapter(doc, s.chapter))
                .iter()
                .any(|(_, i)| i == id)
    });
    if !level
        && ours
        && s.editor.in_file(s.chapter)
        && let Err(e) = save_draft(s)
    {
        s.figure_error = e;
    }
    s.editor.redraw();
}

/// Show the editor with the chapter's diagrams drawn in place: inserted
/// diagram blocks and the diagram sections of generated text.
fn show_editor(s: &mut ArchitectureState, ui: &AppWindow) {
    let Ok(doc) = &s.doc else { return };
    let texts = Texts::of(ui);
    let figure = |id: &str| {
        let d = doc.diagrams.iter().find(|d| d.id == id)?;
        Some(figure::figure(d, s.format, String::new(), &texts))
    };
    let own = |source: &str| Some(figure::own(&mermaid::diagram(source)?, &texts));
    let drawn: Vec<(String, String)> = doc
        .diagrams
        .iter()
        .filter(|d| d.chapter == s.chapter && d.shown)
        .map(|d| {
            let section = svelo_engine::report::diagram_section(d, s.format);
            (d.id.clone(), section)
        })
        .collect();
    s.editor.show(ui, &figure, &own, &drawn);
    // Keys change only the editor; the save bar follows the draft.
    let d = ui.global::<ArchitectureData>();
    let mut m = d.get_model();
    if follow_draft(s, &mut m) {
        d.set_model(m);
    }
}

/// The save bar of the draft: unsaved after its first change, a refused
/// save's error until the text changes, and no "Saved …" once it changed
/// again (exports report there too, so the line stays). True if `m` changed.
fn follow_draft(s: &mut ArchitectureState, m: &mut ArchitectureModel) -> bool {
    let mut now = ArchitectureModel::default();
    s.editor.fill(&mut now);
    if now.dirty {
        s.saved.clear();
    }
    let shown = (m.dirty, &m.edit_error, m.saved.as_str());
    if shown == (now.dirty, &now.edit_error, s.saved.as_str()) {
        return false;
    }
    m.dirty = now.dirty;
    m.edit_error = now.edit_error;
    m.saved = s.saved.as_str().into();
    true
}

/// The Save button: write the open draft and remember the path. `Err`
/// keeps the editor open (its error, or the question where to save).
fn save_draft(s: &mut ArchitectureState) -> Result<(), String> {
    if !s.editor.is_open() {
        return Ok(());
    }
    let doc = s.doc.as_ref().map_err(Clone::clone)?;
    match s.editor.save(doc) {
        Some(path) => {
            s.saved = path;
            hide_dropped(s);
            Ok(())
        }
        None => Err(s.editor.unsaved_reason()),
    }
}

/// A shown diagram the save took out of its chapter (removed, or taken
/// over as own text) leaves the documentation, as its tick would.
fn hide_dropped(s: &mut ArchitectureState) {
    for id in s.editor.take_dropped() {
        toggle_diagram(s, None, &id, false);
    }
}

fn select_card(s: &mut ArchitectureState, ui: &AppWindow, i: i32) {
    let Some((kind, map)) = current(s, &labels(ui)) else {
        return;
    };
    let Some(node) = index(i).and_then(|i| map.shown.nodes.get(i)) else {
        return;
    };
    let state = &mut s.maps[kind as usize];
    state.scope = map.scope;
    state.selected = (state.selected != Some(node.group)).then_some(node.group);
    state.relations = RELATIONS_PAGE;
}

fn card_action(ui: &AppWindow) {
    let mut reveal = None;
    tab_support::update(ui, |s: &mut ArchitectureState, ui| {
        let Some((kind, map)) = current(s, &labels(ui)) else {
            return;
        };
        match map.action {
            Action::None => {}
            Action::OpenLevel(n) | Action::OpenPackage(n) => open_scope(s, kind, Some(n)),
            // Graph-tab nodes are the graph's nodes; reveal after releasing the state borrow.
            Action::OpenInGraph(n) => reveal = Some(n),
        }
    });
    if let Some(n) = reveal {
        crate::panes_ui::reveal(ui, n);
    }
}

/// The formatted editor's callbacks: each edits the active document's
/// draft and shows only the editor again.
fn wire_rich(ui: &AppWindow) {
    let r = ui.global::<RichData>();
    // Run `f` on the open editor and show it; `None` without one.
    fn on_rich<R>(ui: &AppWindow, f: impl FnOnce(&mut Rich) -> R) -> Option<R> {
        crate::documents::with_active_state(|s: &mut ArchitectureState| {
            let out = s.editor.rich(f);
            show_editor(s, ui);
            out
        })
        .flatten()
    }
    let weak = ui.as_weak();
    r.on_key(move |name, shift, alt, control| {
        let Some(ui) = weak.upgrade() else {
            return false;
        };
        match on_rich(&ui, |r| r.key(&name, shift, alt, control)) {
            Some(Key::Done) => true,
            Some(Key::Link) => {
                ui.global::<RichData>().set_linking(true);
                true
            }
            Some(Key::Ignored) | None => false,
        }
    });
    let weak = ui.as_weak();
    r.on_type(move |text| {
        if let Some(ui) = weak.upgrade() {
            on_rich(&ui, |r| r.type_text(&text));
        }
    });
    let weak = ui.as_weak();
    r.on_press(move |piece, block, x, y, shift| {
        if let Some(ui) = weak.upgrade() {
            on_rich(&ui, |r| {
                r.press(piece as usize, usize::try_from(block).ok(), x, y, shift)
            });
        }
    });
    let weak = ui.as_weak();
    r.on_drag(move |piece, block, x, y| {
        if let Some(ui) = weak.upgrade() {
            on_rich(&ui, |r| r.drag(piece as usize, block as usize, x, y));
        }
    });
    let weak = ui.as_weak();
    r.on_word(move |piece, block, x, y| {
        if let Some(ui) = weak.upgrade() {
            on_rich(&ui, |r| r.word(piece as usize, block as usize, x, y));
        }
    });
    let weak = ui.as_weak();
    r.on_width(move |w| {
        if let Some(ui) = weak.upgrade() {
            on_rich(&ui, |r| r.set_width(w));
        }
    });
    let weak = ui.as_weak();
    r.on_tool(move |name| {
        if let Some(ui) = weak.upgrade() {
            on_rich(&ui, |r| r.tool(&name));
        }
    });
    let weak = ui.as_weak();
    r.on_take_over(move |piece| {
        if let (Some(ui), Ok(piece)) = (weak.upgrade(), usize::try_from(piece)) {
            on_rich(&ui, |r| r.take_over(piece));
        }
    });
    let weak = ui.as_weak();
    r.on_link(move |target| {
        if let Some(ui) = weak.upgrade() {
            on_rich(&ui, |r| r.link(&target));
        }
    });
}

/// "Insert into chapter": the diagram as a diagram block at the caret of
/// the open chapter (a chapter without generated block never gets it on
/// its own). Every save draws it again from the analysis.
fn insert_diagram(s: &mut ArchitectureState, id: &str) {
    open_editor(s);
    let Ok(doc) = &s.doc else { return };
    let Some(d) = doc.diagrams.iter().find(|d| d.id == id) else {
        return;
    };
    let section = svelo_engine::report::diagram_section(d, s.format);
    s.editor.insert_diagram(id, &section);
}

/// Show the state in the window, keeping the list models it shows.
fn push(ui: &AppWindow, s: &mut ArchitectureState) {
    let _span = svelo_engine::self_trace::tracing::info_span!("push").entered();
    open_editor(s);
    let mut m = window::model(s, &Texts::of(ui));
    let d = ui.global::<ArchitectureData>();
    sync::keep(&d.get_model(), &mut m);
    d.set_model(m);
    show_editor(s, ui);
}

fn choose_location(ui: &AppWindow, choice: i32) {
    let doc_root = crate::documents::with_active_state(|s: &mut ArchitectureState| {
        (s.editor.doc, s.root.clone())
    });
    let Some((doc_id, root)) = doc_root else {
        return;
    };
    let path = match choice {
        0 => Some(root.join("arc42.md")),
        1 => edit::ask_path(ui, &root),
        _ => None,
    };
    crate::documents::with_state(doc_id, |s: &mut ArchitectureState| {
        if let Ok(doc) = &s.doc
            && let Some(saved) = s.editor.choose(ui, doc, path)
        {
            let what = s.editor.label(s.chapter);
            tab_support::saved_notice(ui, &what);
            s.saved = saved;
            hide_dropped(s);
        }
        if crate::documents::active_id() == Some(doc_id) {
            s.push(ui);
        }
    });
}

fn download(ui: &AppWindow, all: bool) {
    let prepared = crate::documents::with_active_state(|s: &mut ArchitectureState| {
        let doc = s.doc.as_ref().ok()?;
        let (name, content) = if all {
            ("arc42.md".to_string(), doc.markdown(None))
        } else {
            (
                format!("arc42-{:02}.md", s.chapter),
                doc.markdown(Some(s.chapter)),
            )
        };
        Some((s.editor.doc, name, content))
    })
    .flatten();
    let Some((doc_id, name, content)) = prepared else {
        return;
    };
    if let Some(saved) = save(ui, &name, &content) {
        crate::documents::with_state(doc_id, |s: &mut ArchitectureState| {
            s.saved = saved;
            if crate::documents::active_id() == Some(doc_id) {
                s.push(ui);
            }
        });
    }
}

fn plantuml(ui: &AppWindow, unit: &str) {
    let prepared = crate::documents::with_active_state(|s: &mut ArchitectureState| {
        let (kind, map) = current(s, &labels(ui))?;
        let nodes: Vec<diagram::UmlNode<'_>> = map
            .shown
            .nodes
            .iter()
            .map(|n| diagram::UmlNode {
                name: &n.name,
                shape: match n.group {
                    Group::Package(_) => diagram::Shape::Package,
                    _ => diagram::Shape::Rectangle,
                },
                cycle: n.cycle,
            })
            .collect();
        let edges: Vec<diagram::UmlEdge> = map
            .shown
            .edges
            .iter()
            .map(|e| diagram::UmlEdge {
                from: e.from,
                to: e.to,
                count: e.count,
                cycle: e.cycle,
            })
            .collect();
        let name = if kind == Kind::Calls {
            "arc42-calls.puml"
        } else {
            "arc42-dependencies.puml"
        };
        Some((s.editor.doc, name, diagram::plantuml(&nodes, &edges, unit)))
    })
    .flatten();
    let Some((doc_id, name, content)) = prepared else {
        return;
    };
    if let Some(saved) = save(ui, name, &content) {
        crate::documents::with_state(doc_id, |s: &mut ArchitectureState| {
            s.saved = saved;
            if crate::documents::active_id() == Some(doc_id) {
                s.push(ui);
            }
        });
    }
}

/// Write an export where the save dialog points (never in headless
/// runs); the path written, `None` when cancelled or failed (the notice
/// bar shows the error).
fn save(ui: &AppWindow, name: &str, content: &str) -> Option<String> {
    if crate::context::headless_run() {
        return None;
    }
    let mut dialog = rfd::FileDialog::new()
        .set_title(ui.get_export_title().as_str())
        .set_file_name(name);
    if let Some(dir) = crate::export_ui::start_dir(std::env::home_dir().as_deref()) {
        dialog = dialog.set_directory(dir);
    }
    let path = dialog.save_file()?;
    write(&path, content)
        .map_err(|e| crate::export_ui::failed(ui, &e))
        .ok()
}

/// Write `content` in one step; the path written, or the error.
fn write(path: &Path, content: &str) -> Result<String, String> {
    crate::export::write(path, content.as_bytes())
        .map(|()| path.display().to_string())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tab state for a small layered fixture: twelve chapters, the
    /// package map on chapter 5 and the cycle map on chapter 11, as the web
    /// viewer.
    #[test]
    fn build_writes_the_document_and_derives_maps() {
        let state = state::fixture_state(None);
        let doc = state.doc.as_ref().expect("arc42 document");
        assert_eq!(doc.chapters.len(), 12);
        assert_eq!(state.chapter, 5);
        assert_eq!(derived(&state, 5), Some(Kind::Dependencies));
        assert_eq!(derived(&state, 11), Some(Kind::Cycles));
        assert_eq!(derived(&state, 1), None);
        assert_eq!(state.deps.len(), state.graph.edges.len());
    }

    /// Save in the close or quit prompt with Settings also unsaved writes
    /// the open arc42 draft too, instead of dropping it.
    #[test]
    fn saving_from_the_prompt_writes_the_arc42_draft_too() {
        let dir = tempfile::tempdir().expect("temp dir");
        let old = edit::tests::doc("Old");
        std::fs::write(dir.path().join("arc42.md"), old.markdown(None)).unwrap();
        let (a, _) = documents::with_store(|s| s.open(dir.path()));
        // The fixture's analysis, but the arc42 text of the temporary project.
        let mut state = state::fixture_state(Some(dir.path()));
        state.doc = Ok(old);
        state.editor.doc = a;
        documents::set_state(a, state);
        documents::with_state(a, |s: &mut ArchitectureState| {
            open_editor(s);
            let text = s.editor.chapter(s.doc.as_ref().unwrap(), 5) + "Neu.\n";
            s.editor.edit(&text);
        });
        // Settings is open with unsaved edits and its own save hook.
        documents::set_save_hook(a, crate::config_editor::PART, || Ok(()));
        documents::mark_dirty(a, crate::config_editor::PART, "Layer rules");
        assert_eq!(documents::save(a), Ok(()));
        let text = std::fs::read_to_string(dir.path().join("arc42.md")).unwrap();
        assert!(text.contains("Neu.\n"), "the draft is written");
        assert!(!documents::is_dirty(a));
    }

    /// The fixture's analysis with the arc42 text of the temporary
    /// project `dir`, open as document `a`; a shown diagram and its block.
    fn ticking_state(
        dir: &Path,
    ) -> (
        crate::documents::DocId,
        ArchitectureState,
        svelo_engine::core::Diagram,
        String,
    ) {
        let (a, _) = documents::with_store(|s| s.open(dir));
        let state = state::fixture_state(Some(dir));
        let doc = state.doc.as_ref().expect("document");
        let d = doc
            .diagrams
            .iter()
            .find(|d| d.shown && svelo_engine::core::Arc42Config::level_of(&d.id).is_none())
            .expect("a shown diagram")
            .clone();
        let section = svelo_engine::report::diagram_section(&d, state.format);
        let block = svelo_engine::report::arc42_file::diagram_block(&d.id, &section);
        (a, state, d, block)
    }

    /// A tick saves only the chapter of the ticked diagram, keeps the
    /// hidden list for the next rewrite of the document (a language
    /// switch) and says when the save fails.
    #[test]
    fn a_tick_saves_only_its_chapter_keeps_the_list_and_reports_a_failed_save() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (a, mut state, d, block) = ticking_state(dir.path());
        let doc = state.doc.as_ref().unwrap();
        let other = doc
            .diagrams
            .iter()
            .find(|o| {
                o.shown
                    && o.chapter != d.chapter
                    && svelo_engine::core::Arc42Config::level_of(&o.id).is_none()
            })
            .expect("a diagram of another chapter")
            .id
            .clone();
        let n = d.chapter;
        let path = dir.path().join("arc42.md");
        let text = format!("## {n}. Kapitel\n\nText.\n\n{block}\n");
        std::fs::write(&path, &text).unwrap();
        state.editor = edit::Editor::new(a, dir.path()).with_format(state.format);
        state.chapter = n;
        documents::set_state(a, state);
        documents::with_state(a, |s: &mut ArchitectureState| {
            open_editor(s);
            follow_tick(s, None, &other, false);
            assert!(s.config.arc42.hidden_diagrams.contains(&other));
        });
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            text,
            "another chapter's tick"
        );
        std::fs::write(&path, format!("{text}\nDraußen geändert.\n")).unwrap();
        documents::with_state(a, |s: &mut ArchitectureState| {
            follow_tick(s, None, &d.id, false);
            assert!(!s.figure_error.is_empty(), "the failed save is shown");
        });
    }

    /// A diagram chosen for a chapter of own text and removed from it
    /// leaves the documentation on save: `shown_diagrams` no longer lists
    /// it, so the next save does not put it back in.
    #[test]
    fn a_diagram_removed_from_its_chapter_is_unchosen_on_save() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (a, _) = documents::with_store(|s| s.open(dir.path()));
        let mut state = state::fixture_state(Some(dir.path()));
        let doc = state.doc.as_ref().expect("document");
        let d = doc
            .diagrams
            .iter()
            .find(|d| d.shown && svelo_engine::core::Arc42Config::level_of(&d.id).is_none())
            .expect("a shown diagram")
            .clone();
        let section = svelo_engine::report::diagram_section(&d, state.format);
        let block = svelo_engine::report::arc42_file::diagram_block(&d.id, &section);
        let n = d.chapter;
        std::fs::write(
            dir.path().join("arc42.md"),
            format!("## {n}. Kapitel\n\nText.\n\n{block}\n"),
        )
        .unwrap();
        state.editor = edit::Editor::new(a, dir.path()).with_format(state.format);
        state.chapter = n;
        state.shown = vec![d.id.clone()];
        state.config.arc42.shown_diagrams = state.shown.clone();
        if let Ok(doc) = &mut state.doc {
            catalogue::place(doc, &state.config.arc42);
        }
        documents::set_state(a, state);
        documents::with_state(a, |s: &mut ArchitectureState| {
            open_editor(s);
            s.editor.edit(&format!("## {n}. Kapitel\n\nText.\n"));
        });
        assert_eq!(documents::save(a), Ok(()));
        let text = std::fs::read_to_string(dir.path().join("arc42.md")).unwrap();
        assert_eq!(text, format!("## {n}. Kapitel\n\nText.\n"));
        let config = std::fs::read_to_string(dir.path().join(".svelo/svelo.toml")).unwrap();
        let config: svelo_engine::core::Config = toml::from_str(&config).unwrap();
        assert!(config.arc42.shown_diagrams.is_empty(), "{config:?}");
        assert!(config.arc42.hidden_diagrams.is_empty(), "{config:?}");
        documents::with_state(a, |s: &mut ArchitectureState| {
            assert!(s.shown.is_empty() && s.hidden.is_empty());
        });
    }

    /// After a save the bar says "Saved …"; typing again drops that line,
    /// and a refused save's error goes once the text changes.
    #[test]
    fn the_save_bar_follows_the_draft_after_a_save_or_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (a, mut state, _, _) = ticking_state(dir.path());
        std::fs::write(dir.path().join("arc42.md"), "## 5. Bausteine\n\nAlt.\n").unwrap();
        state.editor = edit::Editor::new(a, dir.path()).with_format(state.format);
        state.chapter = 5;
        documents::set_state(a, state);
        documents::with_state(a, |s: &mut ArchitectureState| {
            open_editor(s);
            s.editor.edit("## 5. Bausteine\n\nNeu.\n");
            assert_eq!(save_draft(s), Ok(()));
            // The save puts the chapter's shown diagrams in.
            let saved = s.editor.chapter(s.doc.as_ref().unwrap(), 5);
            let mut m = window::model(s, &Texts::default());
            assert!(!m.saved.is_empty() && !m.dirty);
            assert!(!follow_draft(s, &mut m), "nothing changed");
            s.editor.edit("## 5. Bausteine\n\nNeuer.\n");
            assert!(follow_draft(s, &mut m));
            assert!(m.dirty && m.saved.is_empty(), "no stale \"Saved\"");
            s.editor.edit("Ohne Kopf.\n");
            assert!(save_draft(s).is_err());
            m = window::model(s, &Texts::default());
            assert!(!m.edit_error.is_empty());
            s.editor.edit(&saved);
            assert!(follow_draft(s, &mut m));
            assert!(m.edit_error.is_empty() && !m.dirty, "the bar closes");
        });
    }

    /// Ticking a diagram off while reading takes its block out of the
    /// chapter's file at once, as the tick says.
    #[test]
    fn a_tick_off_takes_the_diagram_out_of_the_chapter_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (a, _) = documents::with_store(|s| s.open(dir.path()));
        let mut state = state::fixture_state(Some(dir.path()));
        let doc = state.doc.as_ref().expect("document");
        let d = doc
            .diagrams
            .iter()
            .find(|d| d.shown && svelo_engine::core::Arc42Config::level_of(&d.id).is_none())
            .expect("a shown diagram")
            .clone();
        let section = svelo_engine::report::diagram_section(&d, state.format);
        let block = svelo_engine::report::arc42_file::diagram_block(&d.id, &section);
        let n = d.chapter;
        let path = dir.path().join("arc42.md");
        std::fs::write(&path, format!("## {n}. Kapitel\n\nText.\n\n{block}\n")).unwrap();
        state.editor = edit::Editor::new(a, dir.path()).with_format(state.format);
        state.chapter = n;
        documents::set_state(a, state);
        documents::with_state(a, |s: &mut ArchitectureState| {
            open_editor(s);
            follow_tick(s, None, &d.id, false);
        });
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, format!("## {n}. Kapitel\n\nText.\n"));
    }

    /// In a chapter of own text the switch is the choice by name: on
    /// lists the diagram in `shown_diagrams` and puts it in, off takes it
    /// out of both; `hidden_diagrams` stays untouched.
    #[test]
    fn the_switch_in_own_text_writes_shown_diagrams() {
        use slint::Model as _;
        let dir = tempfile::tempdir().expect("temp dir");
        let (a, mut state, d, block) = ticking_state(dir.path());
        let n = d.chapter;
        let path = dir.path().join("arc42.md");
        let own = format!("## {n}. Kapitel\n\nText.\n");
        std::fs::write(&path, &own).unwrap();
        state.editor = edit::Editor::new(a, dir.path()).with_format(state.format);
        state.chapter = n;
        documents::set_state(a, state);
        let config = || {
            let text =
                std::fs::read_to_string(dir.path().join(".svelo/svelo.toml")).unwrap_or_default();
            toml::from_str::<svelo_engine::core::Config>(&text)
                .unwrap()
                .arc42
        };
        let switch = |s: &ArchitectureState| {
            let m = window::model(s, &Texts::default());
            m.figures
                .iter()
                .find(|f| f.id == d.id)
                .expect("listed")
                .shown
        };
        documents::with_state(a, |s: &mut ArchitectureState| {
            open_editor(s);
            s.catalogue = true;
            assert!(!switch(s), "default-shown is not chosen for own text");
            follow_tick(s, None, &d.id, true);
            assert_eq!(s.figure_error, "");
            assert!(switch(s));
        });
        assert_eq!(config().shown_diagrams, std::slice::from_ref(&d.id));
        assert!(config().hidden_diagrams.is_empty());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{own}\n{block}\n")
        );
        documents::with_state(a, |s: &mut ArchitectureState| {
            follow_tick(s, None, &d.id, false);
            assert_eq!(s.figure_error, "");
            assert!(!switch(s));
        });
        assert!(config().shown_diagrams.is_empty() && config().hidden_diagrams.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), own);
    }

    /// A download goes only where the save dialog points, in one step;
    /// a missing folder is an error, never a fallback into the project.
    #[test]
    fn a_download_writes_only_the_chosen_file() {
        let d = tempfile::tempdir().expect("temp dir");
        let chosen = d.path().join("arc42.md");
        assert_eq!(
            write(&chosen, "# arc42\n"),
            Ok(chosen.display().to_string())
        );
        assert_eq!(std::fs::read_to_string(&chosen).unwrap(), "# arc42\n");
        let missing = d.path().join("gone/arc42.md");
        assert!(
            write(&missing, "x")
                .unwrap_err()
                .starts_with("Could not write")
        );
        assert!(!d.path().join("gone").exists());
    }

    /// A failed download is an error, never a path shown as "Saved".
    #[cfg(unix)]
    #[test]
    fn a_download_into_a_read_only_folder_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().expect("temp dir");
        let set = |mode| {
            std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(mode)).unwrap()
        };
        set(0o555);
        let result = write(&d.path().join("a.puml"), "@startuml\n");
        set(0o755);
        let error = result.expect_err("a read-only folder is not written");
        assert!(error.starts_with("Could not write"), "{error}");
        assert!(!d.path().join("a.puml").exists());
    }
}
