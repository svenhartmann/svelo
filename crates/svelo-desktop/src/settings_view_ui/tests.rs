//! Tests of the Settings view's state and data. Each test writes its
//! own configuration into a temp dir; no fixture is edited.

use std::fs;
use std::path::Path;

use slint::Model;
use svelo_engine::core::{Config, Finding, FindingKind, LayerConfig, LayerOrigin, Severity};

use super::form::{ARRAY, ENTRY, FIELD, HEADING, NOTE};
use super::preview_panel::{self, LISTED, PreviewStatus};
use super::session::SettingsState;
use crate::config_editor::FIELDS;
use crate::config_editor::{CheckSummary, Group, Preview};
use crate::documents::{self, DocId, with_store};
use crate::tab_support::Texts;
use crate::ui::SettingsItem;

/// A project with `text` as `.svelo/svelo.toml`, open as a
/// document, and its Settings state.
fn project(text: &str) -> (tempfile::TempDir, DocId, SettingsState) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".svelo")).unwrap();
    fs::write(config_file(dir.path()), text).unwrap();
    let (doc, _) = with_store(|s| s.open(dir.path()));
    let state = SettingsState::open(doc, dir.path().to_path_buf(), None);
    (dir, doc, state)
}

fn config_file(root: &Path) -> std::path::PathBuf {
    root.join(".svelo/svelo.toml")
}

fn in_group(s: &mut SettingsState, group: Group) -> Vec<SettingsItem> {
    s.group = group;
    s.items().0
}

fn item<'a>(items: &'a [SettingsItem], path: &str) -> &'a SettingsItem {
    items
        .iter()
        .find(|i| i.kind == FIELD && i.path == path)
        .unwrap_or_else(|| panic!("no row {path}"))
}

fn kinds(items: &[SettingsItem]) -> Vec<i32> {
    items.iter().map(|i| i.kind).collect()
}

/// A group's rows come from `fields()`: label, widget by kind,
/// provenance and Reset only for values written in the file.
#[test]
fn a_group_lists_its_fields_with_provenance() {
    let (_dir, _, mut s) = project("[rules]\nmax_acd = 3.5\n");
    let items = in_group(&mut s, Group::Rules);
    // nested tables [rules.pack_overrides] and [views.access_layers] have headings,
    // and [[rules.custom]] has its table-array header + empty note
    let headings: Vec<_> = (items.iter().filter(|i| i.kind == HEADING))
        .map(|i| i.label.to_string())
        .collect();
    assert_eq!(headings, ["rules.pack_overrides", "views.access_layers"]);
    let paths: Vec<_> = (items.iter().filter(|i| i.kind == FIELD))
        .map(|i| i.path.to_string())
        .collect();
    assert_eq!(
        paths,
        [
            "rules.deny_cycles",
            "rules.max_scc_size",
            "rules.baseline",
            "rules.max_acd",
            "rules.max_instability_core",
            "rules.packs",
            "rules.pack_mapping",
            "rules.pack_overrides.disabled",
            "rules.pack_overrides.warn",
            "rules.pack_overrides.error",
            "licenses.allow",
            "licenses.deny",
            "licenses.unknown",
            "views.conventions",
            "views.backends",
            "views.access_layers.show_unguarded"
        ]
    );
    let acd = item(&items, "rules.max_acd");
    assert_eq!((acd.label.as_str(), acd.text.as_str()), ("max_acd", "3.5"));
    assert_eq!((acd.widget, acd.provenance, acd.can_reset), (2, 1, true));
    let cycles = item(&items, "rules.deny_cycles");
    assert_eq!(
        (cycles.widget, cycles.provenance, cycles.can_reset),
        (3, 2, false)
    );
    let options: Vec<_> = cycles.options.iter().map(|o| o.to_string()).collect();
    assert_eq!(options, ["module", "file", "off"]);
    assert_eq!(cycles.option, 0);
    assert!(!cycles.description.is_empty());
    let semantic = in_group(&mut s, Group::Semantic);
    let headings: Vec<_> = semantic
        .iter()
        .filter(|i| i.kind == HEADING)
        .map(|i| i.label.to_string())
        .collect();
    assert_eq!(
        headings,
        ["semantic.java", "semantic.csharp", "semantic.typescript"]
    );
}

/// Derived fields are read-only; without an analysis they have no value.
#[test]
fn derived_fields_are_read_only() {
    let (_dir, _, mut s) = project("");
    let items = in_group(&mut s, Group::Project);
    let roots = item(&items, "project.source_roots");
    assert_eq!((roots.provenance, roots.read_only), (3, true));
    assert!(!item(&items, "project.exclude").read_only);
}

/// An edit marks the document dirty with its group; editing back to the
/// file's value makes it clean again.
#[test]
fn an_edit_marks_the_document_and_its_group() {
    let (dir, doc, mut s) = project("[rules]\nmax_acd = 3.5\n");
    assert!(!documents::is_dirty(doc));
    s.edit("rules.max_acd", "2");
    assert!(documents::is_dirty(doc));
    assert_eq!(
        with_store(|st| st.get(doc).map(|d| d.unsaved())),
        Some("Rules and thresholds".into())
    );
    assert_eq!(s.edited(), [Group::Rules]);
    let groups = s.groups();
    let rules = &groups[5];
    assert!(rules.edited && !rules.failed && !groups[0].edited);
    assert_eq!(rules.matches, -1);
    s.edit("rules.max_acd", "3.5");
    assert!(!documents::is_dirty(doc));
    assert!(s.edited().is_empty());
    assert_eq!(
        fs::read_to_string(config_file(dir.path())).unwrap(),
        "[rules]\nmax_acd = 3.5\n"
    );
}

/// Input that is no value of the field stays as typed with its error;
/// the file keeps its value and Save is blocked.
#[test]
fn invalid_input_stays_on_its_row() {
    let (_dir, doc, mut s) = project("[rules]\nmax_acd = 3.5\n");
    s.edit("rules.max_acd", "abc");
    let items = in_group(&mut s, Group::Rules);
    let acd = item(&items, "rules.max_acd");
    assert_eq!(
        (acd.text.as_str(), acd.error.as_str()),
        ("abc", "expected a number")
    );
    assert_eq!(s.errors(), 1);
    assert!(
        documents::is_dirty(doc),
        "unsaved input, asked about on quit"
    );
    assert!(s.groups()[5].failed);
    s.save();
    assert!(
        s.save_error.is_empty() && !s.changed_on_disk,
        "nothing tried"
    );
    s.reset("rules.max_acd");
    assert_eq!(s.errors(), 0);
}

/// The engine's validation problem shows on the row it names, else as
/// the view's general error.
#[test]
fn a_validation_error_lands_on_its_row() {
    let (_dir, _, mut s) = project("");
    s.edit("performance.min_barrel_ratio", "2");
    let (items, placed) = {
        s.group = Group::Performance;
        s.items()
    };
    assert!(placed);
    let ratio = item(&items, "performance.min_barrel_ratio");
    assert!(!ratio.error.is_empty(), "{ratio:?}");
    assert_eq!(s.errors(), 1);
    assert!(s.groups()[7].failed);
    let (_, placed) = {
        s.group = Group::Rules;
        s.items()
    };
    assert!(!placed, "another group: the general error");
}

/// Table arrays: add, move and remove entries as cards; an empty array
/// shows a note.
#[test]
fn table_array_entries_are_cards() {
    let (_dir, doc, mut s) = project("");
    let items = in_group(&mut s, Group::DependencyRules);
    assert_eq!(kinds(&items), [ARRAY, NOTE]);
    s.add_entry("dependency_rules");
    s.add_entry("dependency_rules");
    s.edit("dependency_rules[0].name", "first");
    s.edit("dependency_rules[1].name", "second");
    assert!(documents::is_dirty(doc));
    let items = in_group(&mut s, Group::DependencyRules);
    let entries: Vec<_> = items.iter().filter(|i| i.kind == ENTRY).collect();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        (
            entries[0].text.as_str(),
            entries[0].can_up,
            entries[0].can_down
        ),
        ("first", false, true)
    );
    assert_eq!(
        (entries[1].index, entries[1].can_up, entries[1].can_down),
        (1, true, false)
    );
    assert!(item(&items, "dependency_rules[1].name").nested);
    s.move_entry("dependency_rules", 1, 0);
    let items = in_group(&mut s, Group::DependencyRules);
    assert_eq!(item(&items, "dependency_rules[0].name").text, "second");
    s.remove_entry("dependency_rules", 0);
    let items = in_group(&mut s, Group::DependencyRules);
    assert_eq!(item(&items, "dependency_rules[0].name").text, "first");
    assert_eq!(items.iter().filter(|i| i.kind == ENTRY).count(), 1);
}

/// Derived layers follow the declared ones, read-only.
#[test]
fn derived_layers_follow_the_file_entries() {
    let (_dir, _, mut s) = project("[[layers]]\nname = \"api\"\ncontains = [\"api/**\"]\n");
    let mut config = Config::default();
    config.layers.push(LayerConfig {
        name: "domain".into(),
        contains: vec!["domain/**".into()],
        may_depend_on: Vec::new(),
        origin: LayerOrigin::Derived,
    });
    s.effective = Some(config);
    let items = in_group(&mut s, Group::Layers);
    let entries: Vec<_> = items.iter().filter(|i| i.kind == ENTRY).collect();
    assert_eq!(entries.len(), 2, "{items:?}");
    assert_eq!(
        (entries[0].text.as_str(), entries[0].read_only),
        ("api", false)
    );
    assert_eq!(
        (
            entries[1].text.as_str(),
            entries[1].index,
            entries[1].read_only
        ),
        ("domain", -1, true)
    );
    assert!(
        !entries[0].can_down,
        "a derived layer is no place to move to"
    );
    let derived_rows = items
        .iter()
        .filter(|i| i.kind == FIELD && i.read_only)
        .count();
    assert_eq!(derived_rows, 3, "name, contains, may_depend_on");
}

/// A search lists matching fields of every group under its heading.
#[test]
fn a_search_spans_the_groups() {
    let (_dir, _, mut s) = project("");
    s.query = "SINCE".into();
    let items = s.items().0;
    assert_eq!(kinds(&items), [HEADING, FIELD]);
    assert_eq!(
        (items[0].label.as_str(), items[1].path.as_str()),
        ("Review", "review.git_since")
    );
    let groups = s.groups();
    assert_eq!(groups[6].matches, 1);
    assert_eq!(groups[0].matches, 0);
    s.query = "may_depend".into();
    let items = s.items().0;
    assert_eq!(kinds(&items), [HEADING, ARRAY, NOTE], "the whole array");
}

/// Descriptions moved into tooltips stay searchable and reach the row.
#[test]
fn a_search_finds_a_field_by_its_description() {
    let (_dir, _, mut s) = project("");
    s.query = "history window".into();
    let items = s.items().0;
    let row = item(&items, "review.git_since");
    assert!(
        row.description
            .starts_with("History window for change counts")
    );
}

/// Every group name and field description of the catalogue has a
/// German template, so a new field cannot stay English.
#[test]
fn every_catalogue_text_has_german() {
    let de = Texts::german();
    let texts = Group::ALL.iter().map(|g| g.label());
    let texts = texts.chain(FIELDS.iter().map(|f| f.description));
    let missing: Vec<_> = texts.filter(|t| de.t(t) == *t).collect();
    assert!(missing.is_empty(), "no German for {missing:?}");
}

/// In German, groups, headings and descriptions read German, and the
/// search finds a field by its German or English description.
#[test]
fn german_texts_are_searchable_in_both_languages() {
    let (_dir, _, mut s) = project("");
    s.texts = Texts::german();
    assert_eq!(s.groups()[2].label, "Schichten");
    for query in ["zeitfenster", "history window"] {
        s.query = query.into();
        let items = s.items().0;
        assert_eq!(items[0].label, "Prüfung", "heading for {query}");
        let row = item(&items, "review.git_since");
        assert!(row.description.starts_with("Zeitfenster"), "{query}");
    }
}

/// Save writes the file and makes the document clean; a file changed
/// on disk is reported, and Overwrite writes over it.
#[test]
fn save_and_a_file_changed_on_disk() {
    let (dir, doc, mut s) = project("[rules]\nmax_acd = 3.5\n");
    s.edit("rules.max_acd", "2.5");
    s.save();
    assert!(!documents::is_dirty(doc));
    assert!(s.edited().is_empty());
    let file = config_file(dir.path());
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "[rules]\nmax_acd = 2.5\n"
    );
    s.edit("rules.max_acd", "4");
    fs::write(&file, "# changed elsewhere\n[rules]\nmax_acd = 9.0\n").unwrap();
    s.save();
    assert!(s.changed_on_disk, "{}", s.save_error);
    assert!(documents::is_dirty(doc));
    s.overwrite();
    assert!(!s.changed_on_disk && s.save_error.is_empty());
    assert!(!documents::is_dirty(doc));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "[rules]\nmax_acd = 4.0\n"
    );
}

/// Overwrite over a file that no longer parses (conflict markers from a
/// rebase) keeps the form and its edits and names the problem; once the
/// file parses again, Overwrite writes the edits.
#[test]
fn overwrite_keeps_the_edits_when_the_file_does_not_parse() {
    let (dir, doc, mut s) = project("[rules]\nmax_acd = 3.5\n");
    s.edit("rules.max_acd", "4");
    let file = config_file(dir.path());
    let conflict = "<<<<<<< HEAD\n[rules]\nmax_acd = 1.0\n=======\n>>>>>>> theirs\n";
    fs::write(&file, conflict).unwrap();
    s.save();
    assert!(s.changed_on_disk, "{}", s.save_error);
    s.overwrite();
    assert!(s.editor.is_ok(), "the form stays");
    assert!(s.save_error.contains("svelo.toml"), "{}", s.save_error);
    assert!(documents::is_dirty(doc));
    assert_eq!(s.edited(), [Group::Rules]);
    let items = in_group(&mut s, Group::Rules);
    assert_eq!(item(&items, "rules.max_acd").text, "4");
    assert_eq!(fs::read_to_string(&file).unwrap(), conflict);
    fs::write(&file, "[rules]\nmax_acd = 1.0\n").unwrap();
    s.overwrite();
    assert!(!s.changed_on_disk && s.save_error.is_empty());
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "[rules]\nmax_acd = 4.0\n"
    );
}

/// Revert reads the file again and drops drafts and edits.
#[test]
fn revert_drops_every_edit() {
    let (_dir, doc, mut s) = project("[rules]\nmax_acd = 3.5\n");
    s.edit("rules.max_acd", "2");
    s.edit("rules.max_scc_size", "x");
    s.reload();
    assert!(!documents::is_dirty(doc));
    assert_eq!(s.errors(), 0);
    let items = in_group(&mut s, Group::Rules);
    assert_eq!(item(&items, "rules.max_acd").text, "3.5");
}

/// The text pane keeps text that does not parse with its error and line;
/// valid text replaces the configuration.
#[test]
fn the_text_pane_reports_the_parse_error() {
    let (_dir, doc, mut s) = project("[rules]\nmax_acd = 3.5\n");
    s.edit_text("[rules]\nmax_acd = \n");
    let draft = s.text_draft.clone().expect("kept");
    assert!(
        draft.error.as_deref().is_some_and(|e| e.contains("line 2")),
        "{draft:?}"
    );
    assert_eq!(s.errors(), 1);
    assert!(
        documents::is_dirty(doc),
        "unsaved input, asked about on quit"
    );
    s.edit_text("[rules]\nmax_acd = 1.5\n");
    assert!(s.text_draft.is_none());
    assert!(documents::is_dirty(doc));
    let items = in_group(&mut s, Group::Rules);
    assert_eq!(item(&items, "rules.max_acd").text, "1.5");
}

/// A new layer without a name is invalid; the error shows in its card.
#[test]
fn an_entry_error_lands_in_its_card() {
    let (_dir, _, mut s) = project("derive_layers = false\n");
    s.add_entry("layers");
    let invalid = s.invalid.clone().expect("a layer needs a name");
    let (items, placed) = {
        s.group = Group::Layers;
        s.items()
    };
    assert!(placed, "{invalid:?}");
    let shown: Vec<_> = items.iter().filter(|i| !i.error.is_empty()).collect();
    assert_eq!(shown.len(), 1);
    assert!(
        shown[0].kind == ENTRY || shown[0].path.starts_with("layers[0]"),
        "{shown:?}"
    );
    assert!(s.groups()[2].failed);
}

/// The engine names some paths only at the start of its message
/// (`dependency_rules[0].to must contain …`); the error still lands on
/// that row.
#[test]
fn a_path_at_the_start_of_the_message_finds_its_row() {
    let (_dir, _, mut s) = project("");
    s.add_entry("dependency_rules");
    s.edit("dependency_rules[0].name", "r");
    s.edit("dependency_rules[0].from", "web/**");
    let invalid = s.invalid.clone().expect("`to` is empty");
    let (items, placed) = {
        s.group = Group::DependencyRules;
        s.items()
    };
    assert!(placed, "{invalid:?}");
    let to = item(&items, "dependency_rules[0].to");
    assert!(to.error.contains("at least one pattern"), "{to:?}");
}

/// A file that is no TOML does not load; the view says why.
#[test]
fn an_unreadable_file_is_a_load_error() {
    let (_dir, _, s) = project("[rules\n");
    assert!(s.editor.as_ref().is_err());
    assert!(s.items().0.is_empty());
    assert_eq!(s.file(), "");
}

fn finding(id: &str, severity: Severity) -> Finding {
    Finding {
        kind: FindingKind::MetricThreshold,
        id: id.into(),
        severity,
        message: Some(format!("{id} message")),
        evidence: Vec::new(),
        nodes: vec!["a".into()],
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    }
}

fn summary(pass: bool, findings: Vec<Finding>) -> CheckSummary {
    let count = |s: Severity| findings.iter().filter(|f| f.severity == s).count();
    CheckSummary {
        pass,
        errors: count(Severity::Error),
        warnings: count(Severity::Warning),
        infos: count(Severity::Info),
        findings,
    }
}

/// The preview's result as the panel shows it: before and after, counts,
/// added and removed findings with the rest counted.
#[test]
fn a_preview_result_maps_to_the_panel() {
    let added: Vec<_> = (0..LISTED + 2)
        .map(|i| finding(&format!("m-{i}"), Severity::Error))
        .collect();
    let removed = vec![finding("c-1", Severity::Warning)];
    let preview = Preview {
        before: Ok(summary(true, removed.clone())),
        after: summary(false, added.clone()),
        added,
        removed,
    };
    let v = preview_panel::view(&PreviewStatus::Done(Box::new(preview.clone())));
    assert_eq!(v.state, 2);
    assert!(v.before_pass && !v.after_pass && v.changed);
    assert_eq!((v.before_errors, v.before_warnings), (0, 1));
    assert_eq!(v.after_errors, LISTED as i32 + 2);
    assert_eq!((v.added.row_count(), v.added_more), (LISTED, 2));
    let first = v.added.row_data(0).unwrap();
    assert_eq!(
        (
            first.severity.as_str(),
            first.id.as_str(),
            first.text.as_str()
        ),
        ("error", "m-0", "m-0 message")
    );
    assert_eq!(v.removed.row_data(0).unwrap().severity, "warning");
    let failed_before = Preview {
        before: Err("bad saved config".into()),
        ..preview
    };
    let v = preview_panel::view(&PreviewStatus::Done(Box::new(failed_before)));
    assert_eq!(v.before_error, "bad saved config");
    assert_eq!(preview_panel::view(&PreviewStatus::Running(1)).state, 1);
    let v = preview_panel::view(&PreviewStatus::Failed("rules.x: bad".into()));
    assert_eq!((v.state, v.error.as_str()), (3, "rules.x: bad"));
    assert_eq!(preview_panel::view(&PreviewStatus::Idle).state, 0);
}

/// Every key the form shows as a label (`max_acd`, `semantic.java`) has a
/// readable label in `FieldLabels` (settings_parts.slint) with a German
/// translation in settings_view.po.
#[test]
fn every_shown_key_has_a_readable_german_label() {
    use crate::config_editor::Kind;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../svelo-desktop-ui");
    let slint = fs::read_to_string(dir.join("ui/settings_parts.slint")).unwrap();
    let po = fs::read_to_string(dir.join("lang/de/settings_view.po")).unwrap();
    let labels: std::collections::HashMap<&str, &str> = slint
        .lines()
        .filter_map(|l| {
            let (_, rest) = l.split_once("if key == \"")?;
            let (key, rest) = rest.split_once('"')?;
            let (_, rest) = rest.split_once("@tr(\"Settings\" => \"")?;
            Some((key, rest.split_once('"')?.0))
        })
        .collect();
    let keys = FIELDS.iter().filter_map(|f| match f.kind {
        Kind::Table if f.path.contains('.') => Some(f.path),
        Kind::Table => None,
        _ => f.path.rsplit('.').next(),
    });
    let mut missing = Vec::new();
    for key in keys {
        match labels.get(key) {
            None => missing.push(format!("{key}: no label")),
            Some(label) => {
                let entry = format!("msgctxt \"Settings\"\nmsgid \"{label}\"\nmsgstr \"");
                if !po.contains(&entry) {
                    missing.push(format!("{key}: no German for {label:?}"));
                }
            }
        }
    }
    assert!(missing.is_empty(), "{missing:#?}");
}

/// A list or map value's text area is as high as its lines, one at least.
#[test]
fn list_rows_carry_their_line_count() {
    let (_dir, _, mut s) =
        project("[project]\nexclude = [\"a\", \"b\", \"c\"]\nlanguages = [\"auto\"]\n");
    let items = in_group(&mut s, Group::Project);
    assert_eq!(item(&items, "project.exclude").lines, 3);
    assert_eq!(item(&items, "project.languages").lines, 1);
    let items = in_group(&mut s, Group::Architecture);
    let empty = item(&items, "architecture.asyncapi");
    assert_eq!((empty.text.as_str(), empty.lines), ("", 1));
    s.edit("project.languages", "auto\n");
    let items = in_group(&mut s, Group::Project);
    assert_eq!(
        item(&items, "project.languages").lines,
        2,
        "Enter adds a line"
    );
}

/// The search finds a field by the readable label its row shows
/// (`FieldLabels` in settings_parts.slint, in the window language).
#[test]
fn a_search_finds_a_field_by_its_label() {
    let (_dir, _, mut s) = project("");
    s.labels = [
        ("source_roots", "Quellverzeichnisse"),
        ("exclude", "Excluded paths"),
        ("dependency_rules", "Verbotene Abhängigkeiten"),
    ]
    .into_iter()
    .map(|(k, l)| (k, l.to_string()))
    .collect();
    for (query, path) in [
        ("quellverz", "project.source_roots"),
        ("Excluded paths", "project.exclude"),
    ] {
        s.query = query.into();
        let items = s.items().0;
        item(&items, path);
        assert_eq!(s.groups()[0].matches, 1, "{query}");
    }
    s.query = "verbotene".into();
    let items = s.items().0;
    assert!(
        items
            .iter()
            .any(|i| i.kind == ARRAY && i.path == "dependency_rules")
    );
}

/// Invalid input marks the document dirty, so quitting asks; the
/// prompt's Save refuses like the Save button and writes nothing.
#[test]
fn invalid_input_is_unsaved_and_blocks_the_prompt_save() {
    let text = "[rules]\nmax_acd = 3.5\n";
    let (dir, doc, mut s) = project(text);
    s.edit("rules.max_acd", "2,5");
    assert!(documents::is_dirty(doc));
    s.edit("rules.max_acd", "3.5");
    assert!(!documents::is_dirty(doc), "back to the file");
    s.edit("rules.max_scc_size", "4");
    s.edit("rules.max_acd", "2,5");
    let error = documents::save(doc).expect_err("invalid input");
    assert!(error.contains("rules.max_acd"), "{error}");
    assert!(documents::is_dirty(doc));
    assert_eq!(fs::read_to_string(config_file(dir.path())).unwrap(), text);
    s.edit("rules.max_acd", "3.5");
    s.edit_text("[rules]\nmax_acd = \n");
    assert!(documents::save(doc).is_err(), "text that does not parse");
    assert_eq!(fs::read_to_string(config_file(dir.path())).unwrap(), text);
}

/// Clearing a list writes an empty list: for `public`, absent means
/// "all" and empty means "none". Reset still removes it.
#[test]
fn clearing_a_list_writes_an_empty_list() {
    let text = "[architecture.model]\nname = \"m\"\n\n[[architecture.model.components]]\nname = \"core\"\ninclude = [\"core/**\"]\npublic = [\"core/api/**\"]\n";
    let (dir, _, mut s) = project(text);
    s.edit("architecture.model.components[0].public", "");
    s.save();
    let saved = fs::read_to_string(config_file(dir.path())).unwrap();
    assert!(saved.contains("public = []"), "{saved}{}", s.save_error);
    s.reset("architecture.model.components[0].public");
    s.save();
    let saved = fs::read_to_string(config_file(dir.path())).unwrap();
    assert!(!saved.contains("public"), "{saved}{}", s.save_error);
}

/// The Architecture tab writes `[arc42]` (a diagram tick) while Settings
/// is open: clean Settings take the file over, so a later Save neither
/// reports "changed on disk" nor writes the old lists back.
#[test]
fn clean_settings_take_over_a_file_written_elsewhere() {
    let (dir, doc, s) = project("[rules]\nmax_acd = 3.5\n");
    documents::set_state(doc, s);
    let file = config_file(dir.path());
    let ticked = "[rules]\nmax_acd = 3.5\n\n[arc42]\nhidden_diagrams = [\"cycles\"]\n";
    fs::write(&file, ticked).unwrap();
    super::session::file_written(dir.path());
    documents::with_state(doc, |s: &mut SettingsState| {
        let text = s.editor.as_ref().map(|e| e.borrow().text());
        assert_eq!(text.as_deref(), Ok(ticked), "the form shows the file");
        s.edit("rules.max_acd", "2.5");
        s.save();
        assert!(
            !s.changed_on_disk && s.save_error.is_empty(),
            "{}",
            s.save_error
        );
    })
    .expect("state");
    let saved = fs::read_to_string(&file).unwrap();
    assert!(saved.contains("hidden_diagrams = [\"cycles\"]"), "{saved}");
    assert!(saved.contains("max_acd = 2.5"), "{saved}");
}

/// Unsaved edits are never dropped by a file written elsewhere: Save
/// reports it, and Reload or Overwrite resolve it.
#[test]
fn edited_settings_keep_their_edits_when_the_file_changes() {
    let (dir, doc, mut s) = project("[rules]\nmax_acd = 3.5\n");
    s.edit("rules.max_acd", "4");
    let file = config_file(dir.path());
    fs::write(
        &file,
        "[rules]\nmax_acd = 3.5\n\n[arc42]\nhidden_diagrams = []\n",
    )
    .unwrap();
    s.refresh();
    assert_eq!(
        item(&in_group(&mut s, Group::Rules), "rules.max_acd").text,
        "4"
    );
    assert!(documents::is_dirty(doc));
    s.save();
    assert!(s.changed_on_disk, "{}", s.save_error);
    s.reload();
    assert!(!documents::is_dirty(doc));
    assert_eq!(
        item(&in_group(&mut s, Group::Rules), "rules.max_acd").text,
        "3.5"
    );
}

#[test]
fn fitness_packs_toggle_pack_mapping_and_custom_rules_validate_per_field() {
    let (_dir, _, mut s) = project("");
    s.toggle_pack("clean-architecture");
    s.toggle_pack("hexagonal");
    let items = in_group(&mut s, Group::Rules);
    let packs = item(&items, "rules.packs");
    assert_eq!(packs.widget, 7);
    assert_eq!(packs.packs.row_count(), 5);
    assert!(packs.packs.row_data(0).unwrap().active);
    assert!(packs.packs.row_data(1).unwrap().active);
    assert!(!packs.packs.row_data(2).unwrap().active);

    s.toggle_pack("hexagonal");
    let items = in_group(&mut s, Group::Rules);
    let packs = item(&items, "rules.packs");
    assert!(!packs.packs.row_data(1).unwrap().active);

    s.edit(
        "rules.pack_mapping",
        "domain = src/domain/**, core/**\nclean-architecture.adapters = src/infra/**",
    );
    assert_eq!(s.errors(), 0, "{:?}", s.invalid);

    s.add_entry("rules.custom");
    s.edit("rules.custom[0].id", "no-ui-to-db");
    s.choose("rules.custom[0].kind", 0);
    s.edit("rules.custom[0].from", "unknown:foo");
    let (items, placed) = {
        s.group = Group::Rules;
        s.items()
    };
    assert!(placed, "error should attach to rules.custom[0].from");
    assert!(!item(&items, "rules.custom[0].from").error.is_empty());

    s.edit("rules.custom[0].from", "src/ui/**");
    s.edit("rules.custom[0].to", "src/db/**");
    assert_eq!(s.errors(), 0, "{:?}", s.invalid);
}

#[test]
fn deep_analysis_settings_validate_preview_and_save() {
    let (dir, _, mut s) = project("");

    // 1. [store] rich_sync toggle
    s.set(
        "store.rich_sync",
        crate::config_editor::FieldValue::Bool(true),
    );
    let store_items = in_group(&mut s, Group::Store);
    assert!(item(&store_items, "store.rich_sync").checked);

    // 2. [review.hotspot_thresholds] non-monotonic rejected inline, then fixed
    s.edit("review.hotspot_thresholds.critical", "50");
    let (review_items, placed) = {
        s.group = Group::Review;
        s.items()
    };
    assert!(placed, "non-monotonic error should attach to critical row");
    assert!(
        item(&review_items, "review.hotspot_thresholds.critical")
            .error
            .contains("critical must be >= high")
    );
    s.save();
    assert!(
        fs::read_to_string(config_file(dir.path()))
            .unwrap()
            .is_empty(),
        "invalid hotspot thresholds must block save"
    );
    s.edit("review.hotspot_thresholds.critical", "85");
    assert_eq!(s.errors(), 0, "{:?}", s.invalid);

    // 3. [services] shared_libraries + module_mappings validation & round-trip
    s.edit("services.module_mappings", "[unclosed = platform");
    let (svc_items, placed) = {
        s.group = Group::Services;
        s.items()
    };
    assert!(placed, "bad glob error should attach to module_mappings");
    assert!(
        !item(&svc_items, "services.module_mappings")
            .error
            .is_empty()
    );
    s.edit("services.shared_libraries", "core-sdk\nlibs/common/**");
    s.edit("services.module_mappings", "*.Shared = platform");
    assert_eq!(s.errors(), 0, "{:?}", s.invalid);

    // 4. [[rules.cypher]] add, reject mutation query, pass valid query, preview & save
    s.add_entry("rules.cypher");
    s.edit("rules.cypher[0].id", "no-ui-to-db");
    s.edit("rules.cypher[0].query", "DELETE (n)");
    let (rules_items, placed) = {
        s.group = Group::Rules;
        s.items()
    };
    assert!(placed, "write Cypher error should attach to query field");
    assert!(!item(&rules_items, "rules.cypher[0].query").error.is_empty());
    let req = s.editor.as_ref().unwrap().borrow().preview_request();
    assert!(
        crate::config_editor::preview::run(&req).is_err(),
        "live preview must reject invalid Cypher query"
    );

    s.edit(
        "rules.cypher[0].query",
        "MATCH (m:Module) WHERE m.name = 'missing' RETURN m.name",
    );
    s.set(
        "rules.cypher[0].rich_graph",
        crate::config_editor::FieldValue::Bool(true),
    );
    assert_eq!(s.errors(), 0, "{:?}", s.invalid);

    s.save();
    assert!(s.save_error.is_empty() && !s.changed_on_disk);
    let saved = fs::read_to_string(config_file(dir.path())).unwrap();
    assert!(saved.contains("rich_sync = true"), "{saved}");
    assert!(saved.contains("critical = 85"), "{saved}");
    assert!(saved.contains("shared_libraries"), "{saved}");
    assert!(saved.contains("module_mappings"), "{saved}");
    assert!(saved.contains("[[rules.cypher]]"), "{saved}");
    assert!(saved.contains("no-ui-to-db"), "{saved}");
}

// SPEC: R8
#[test]
fn quality_goal_form_renders_sub_attribute_enforce_and_thresholds_without_stray_heading() {
    let (_dir, _, mut s) = project("");

    let empty_items = in_group(&mut s, Group::Architecture);
    assert!(
        !empty_items
            .iter()
            .any(|i| i.kind == HEADING && i.label.contains("thresholds")),
        "must not emit a stray top-level thresholds heading outside goal entries"
    );

    s.add_entry("architecture.goals");
    let items = in_group(&mut s, Group::Architecture);
    assert!(
        !items
            .iter()
            .any(|i| i.kind == HEADING && i.label.contains("thresholds")),
        "thresholds inside goal entries must not emit a top-level heading"
    );

    let sub = item(&items, "architecture.goals[0].sub_attribute");
    assert!(sub.nested);
    assert_eq!(sub.widget, 3);
    assert_eq!(sub.options.row_count(), 26);

    let enforce = item(&items, "architecture.goals[0].enforce");
    assert!(enforce.nested);
    assert_eq!(enforce.widget, 0);
    assert!(!enforce.checked);
    assert_eq!((enforce.provenance, enforce.can_reset), (2, false));

    for (metric, expected_widget) in [
        ("max_findings", 1),
        ("max_failed_tests", 1),
        ("max_flaky_test_percent", 2),
        ("min_coverage_percent", 2),
        ("min_mutation_killed_percent", 2),
        ("max_p95_latency_ms", 2),
        ("max_n_plus_one", 1),
        ("max_breaking_changes", 1),
        ("max_propagation_cost", 2),
        ("max_tangledness", 2),
        ("max_bus_factor_1_hotspots", 1),
        ("max_unpinned_images", 1),
    ] {
        let path = format!("architecture.goals[0].thresholds.{metric}");
        let row = item(&items, &path);
        assert!(row.nested, "{path} must be nested inside goal card");
        assert_eq!(row.widget, expected_widget, "{path}");
    }
}

// SPEC: R8
#[test]
fn quality_goal_validation_errors_bind_to_their_rows_and_save_round_trips() {
    use crate::config_editor::FieldValue;

    let (dir, _, mut s) = project("");
    let arch_idx = Group::ALL
        .iter()
        .position(|g| *g == Group::Architecture)
        .unwrap();

    s.add_entry("architecture.goals");
    s.edit("architecture.goals[0].name", "Modularity goal");
    s.set(
        "architecture.goals[0].attribute",
        FieldValue::Text("maintainability".into()),
    );
    s.set(
        "architecture.goals[0].sub_attribute",
        FieldValue::Text("fault_tolerance".into()),
    );
    let (items, placed) = {
        s.group = Group::Architecture;
        s.items()
    };
    assert!(placed, "sub_attribute mismatch must attach to its row");
    let sub_err = &item(&items, "architecture.goals[0].sub_attribute").error;
    assert!(
        sub_err.contains("reliability") && sub_err.contains("maintainability"),
        "unexpected sub_attribute error: {sub_err}"
    );
    assert!(s.groups()[arch_idx].failed);
    s.save();
    assert!(
        fs::read_to_string(config_file(dir.path()))
            .unwrap()
            .is_empty(),
        "mismatched sub_attribute must block save"
    );

    s.set(
        "architecture.goals[0].sub_attribute",
        FieldValue::Text("analysability".into()),
    );
    assert_eq!(s.errors(), 0, "{:?}", s.invalid);

    // Negative float threshold fails engine validation and binds to that threshold row.
    s.edit("architecture.goals[0].thresholds.max_p95_latency_ms", "-5");
    let (items, placed) = {
        s.group = Group::Architecture;
        s.items()
    };
    assert!(placed, "negative float threshold must attach to its row");
    let lat_err = &item(
        &items,
        "architecture.goals[0].thresholds.max_p95_latency_ms",
    )
    .error;
    assert!(
        lat_err.contains("not negative"),
        "unexpected latency error: {lat_err}"
    );
    assert!(s.groups()[arch_idx].failed);

    // Non-finite float and negative int stay as field errors and block save.
    s.edit(
        "architecture.goals[0].thresholds.max_propagation_cost",
        "NaN",
    );
    s.edit("architecture.goals[0].thresholds.max_unpinned_images", "-1");
    let items = in_group(&mut s, Group::Architecture);
    assert!(
        !item(
            &items,
            "architecture.goals[0].thresholds.max_propagation_cost"
        )
        .error
        .is_empty()
    );
    assert!(
        !item(
            &items,
            "architecture.goals[0].thresholds.max_unpinned_images"
        )
        .error
        .is_empty()
    );
    s.save();
    assert!(
        fs::read_to_string(config_file(dir.path()))
            .unwrap()
            .is_empty(),
        "invalid thresholds must block save"
    );

    // Fix thresholds, toggle enforce, save and verify persisted TOML.
    s.edit("architecture.goals[0].thresholds.max_p95_latency_ms", "250");
    s.edit(
        "architecture.goals[0].thresholds.max_propagation_cost",
        "0.2",
    );
    s.edit("architecture.goals[0].thresholds.max_unpinned_images", "0");
    s.set("architecture.goals[0].enforce", FieldValue::Bool(true));
    assert_eq!(s.errors(), 0, "{:?}", s.invalid);

    s.save();
    assert!(s.save_error.is_empty() && !s.changed_on_disk);
    let saved = fs::read_to_string(config_file(dir.path())).unwrap();
    assert!(
        saved.contains("sub_attribute = \"analysability\""),
        "{saved}"
    );
    assert!(saved.contains("enforce = true"), "{saved}");
    assert!(saved.contains("max_p95_latency_ms = 250"), "{saved}");
    assert!(saved.contains("max_propagation_cost = 0.2"), "{saved}");
    assert!(saved.contains("max_unpinned_images = 0"), "{saved}");

    // Resetting optional fields removes them from the saved file.
    s.reset("architecture.goals[0].sub_attribute");
    s.reset("architecture.goals[0].thresholds.max_p95_latency_ms");
    s.save();
    assert!(s.save_error.is_empty() && !s.changed_on_disk);
    let saved = fs::read_to_string(config_file(dir.path())).unwrap();
    assert!(!saved.contains("sub_attribute"), "{saved}");
    assert!(!saved.contains("max_p95_latency_ms"), "{saved}");
}

// SPEC: R6
#[test]
fn architecture_adr_dir_and_decision_guards_render_with_german_labels_and_descriptions() {
    use crate::config_editor::catalogue;

    let ui_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../svelo-desktop-ui");
    let slint = fs::read_to_string(ui_dir.join("ui/settings_parts.slint")).unwrap();
    let po = fs::read_to_string(ui_dir.join("lang/de/settings_view.po")).unwrap();
    for key in ["adr_dir", "guards"] {
        let needle = format!("if key == \"{key}\"");
        let line = slint
            .lines()
            .find(|l| l.contains(&needle))
            .unwrap_or_else(|| panic!("FieldLabels missing {key}"));
        let label = line
            .split_once("@tr(\"Settings\" => \"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(l, _)| l)
            .unwrap_or_else(|| panic!("FieldLabels {key} missing @tr(\"Settings\" => ...)"));
        assert!(!label.is_empty(), "empty FieldLabels label for {key}");
        let entry = format!("msgctxt \"Settings\"\nmsgid \"{label}\"\nmsgstr \"");
        let (_, after) = po.split_once(&entry).unwrap_or_else(|| {
            panic!("settings_view.po missing German Settings label for {label:?}")
        });
        let german = after.split_once('"').map(|(t, _)| t).unwrap_or("");
        assert!(!german.is_empty(), "empty German label for {label:?}");
    }

    let (_dir, _, mut s) = project("");
    s.texts = Texts::german();
    s.add_entry("architecture.decisions");
    let items = in_group(&mut s, Group::Architecture);

    let adr = item(&items, "architecture.adr_dir");
    let adr_eng = catalogue::field("architecture.adr_dir")
        .expect("adr_dir in catalogue")
        .description;
    assert!(!adr.nested);
    assert_eq!((adr.widget, adr.provenance, adr.can_reset), (4, 2, false));
    assert_eq!(adr.label.as_str(), "adr_dir");
    assert!(!adr.description.is_empty() && adr.description.as_str() != adr_eng);

    let guards = item(&items, "architecture.decisions[0].guards");
    let guards_eng = catalogue::field("architecture.decisions[].guards")
        .expect("decisions[].guards in catalogue")
        .description;
    assert!(guards.nested);
    assert_eq!(
        (guards.widget, guards.provenance, guards.can_reset),
        (5, 2, false)
    );
    assert_eq!(guards.label.as_str(), "guards");
    assert!(!guards.description.is_empty() && guards.description.as_str() != guards_eng);
}

// SPEC: R6
#[test]
fn architecture_adr_dir_and_decision_guards_save_and_reset_in_form() {
    let (dir, _, mut s) = project("");
    let (adr, guards_path) = ("architecture.adr_dir", "architecture.decisions[0].guards");
    let read_toml = || fs::read_to_string(config_file(dir.path())).unwrap();
    s.edit(adr, "docs/adr");
    s.add_entry("architecture.decisions");
    s.edit(guards_path, "layer:domain\ndep:no-ui-to-db");
    s.save();
    assert!(read_toml().is_empty(), "incomplete decision blocks save");

    s.edit("architecture.decisions[0].id", "ADR-0001");
    s.edit("architecture.decisions[0].title", "Keep domain pure");
    assert_eq!(s.errors(), 0, "{:?}", s.invalid);
    let items = in_group(&mut s, Group::Architecture);
    let a = item(&items, adr);
    assert_eq!(
        (a.text.as_str(), a.provenance, a.can_reset),
        ("docs/adr", 1, true)
    );
    let g = item(&items, guards_path);
    assert_eq!((g.lines, g.provenance, g.can_reset), (2, 1, true));

    s.save();
    assert!(s.save_error.is_empty() && !s.changed_on_disk);
    let cfg: Config = toml::from_str(&read_toml()).expect("saved ADR TOML parses");
    assert_eq!(cfg.architecture.adr_dir.as_deref(), Some("docs/adr"));
    assert_eq!(
        cfg.architecture.decisions[0].guards,
        ["layer:domain", "dep:no-ui-to-db"]
    );

    s.reset(adr);
    s.reset(guards_path);
    s.save();
    assert!(s.save_error.is_empty() && !s.changed_on_disk);
    let cleared = read_toml();
    assert!(
        !cleared.contains("adr_dir") && !cleared.contains("guards"),
        "{cleared}"
    );
    let cfg: Config = toml::from_str(&cleared).expect("reset ADR TOML parses");
    assert_eq!(cfg.architecture.adr_dir, None);
    assert!(cfg.architecture.decisions[0].guards.is_empty());

    let items = in_group(&mut s, Group::Architecture);
    let a = item(&items, adr);
    assert_eq!((a.text.as_str(), a.provenance, a.can_reset), ("", 2, false));
    let g = item(&items, guards_path);
    assert_eq!(
        (g.text.as_str(), g.lines, g.provenance, g.can_reset),
        ("", 1, 2, false)
    );
}

// SPEC: R6
#[test]
fn view_tab_chip_export_menu_offers_interactive_html_report() {
    let ui_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../svelo-desktop-ui");
    let panes = fs::read_to_string(ui_dir.join("ui/panes.slint")).unwrap();
    let (_, after_chip) = panes
        .split_once("component ViewTabChip")
        .expect("ViewTabChip component in panes.slint");
    let (chip_block, _) = after_chip
        .split_once("\ncomponent ")
        .expect("end of ViewTabChip component");
    let (_, after_export) = chip_block
        .split_once("title: @tr(\"Export\");")
        .expect("Export submenu in ViewTabChip");
    let (export_menu, _) = after_export
        .split_once("touch := TouchArea")
        .expect("end of ViewTabChip export menu");

    let items: Vec<&str> = export_menu.split("MenuItem {").skip(1).collect();
    let report_idx = items
        .iter()
        .position(|block| block.contains("title: @tr(\"Report…\");"))
        .expect("Report… item in ViewTabChip export menu");
    let html_item = items
        .get(report_idx + 1)
        .expect("item directly under Report… in ViewTabChip export menu");
    assert!(
        html_item.contains("title: @tr(\"Interactive HTML report…\");"),
        "expected @tr(\"Interactive HTML report…\") directly under Report… in ViewTabChip, got:\n{html_item}"
    );
    assert!(
        html_item.contains("activated =>") && html_item.contains("root.export(\"report-html\")"),
        "expected root.export(\"report-html\") handler in ViewTabChip, got:\n{html_item}"
    );

    let export_po = fs::read_to_string(ui_dir.join("lang/de/export.po")).unwrap();
    assert!(
        export_po.contains("msgid \"Interactive HTML report…\"\nmsgstr \"Interaktiver"),
        "expected German translation for Interactive HTML report… in export.po"
    );
}
