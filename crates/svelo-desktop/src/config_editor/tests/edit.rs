use std::cell::RefCell;
use std::rc::Rc;

use super::super::{ConfigEditor, FieldValue};
use super::{editor_with, fixture};

const COMMENTED: &str = "\
# Team policy, keep this header.
derive_layers = true   # measured

[rules]
deny_cycles = \"module\"   # intent
max_scc_size = 1         # intent (Default)
house_rule = \"keep me\"   # not an Svelo key

[custom]
owner = \"someone\"
";

#[test]
fn set_keeps_comments_formatting_and_unknown_keys() {
    let dir = fixture("");
    let mut editor = editor_with(dir.path(), COMMENTED);
    editor
        .set("rules.max_scc_size", FieldValue::Int(3))
        .unwrap();
    editor
        .set("rules.deny_cycles", FieldValue::Text("file".into()))
        .unwrap();
    assert_eq!(
        editor.text(),
        COMMENTED
            .replace("max_scc_size = 1 ", "max_scc_size = 3 ")
            .replace("\"module\"", "\"file\"")
    );
}

#[test]
fn set_creates_missing_sections_without_empty_headers() {
    let dir = fixture("");
    let mut editor = ConfigEditor::load(dir.path()).unwrap();
    editor
        .set("semantic.java.release", FieldValue::Int(21))
        .unwrap();
    editor.set("rules.max_acd", FieldValue::Float(2.5)).unwrap();
    editor
        .set("derive_layers", FieldValue::Bool(false))
        .unwrap();
    assert_eq!(
        editor.text(),
        "derive_layers = false\n\n[semantic.java]\nrelease = 21\n\n[rules]\nmax_acd = 2.5\n"
    );
}

#[test]
fn unset_removes_only_that_key() {
    let dir = fixture("");
    let mut editor = editor_with(dir.path(), COMMENTED);
    editor.unset("rules.max_scc_size").unwrap();
    editor.unset("store.db").unwrap(); // not written: nothing to do
    let expected: String = COMMENTED
        .lines()
        .filter(|l| !l.starts_with("max_scc_size"))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_eq!(editor.text(), expected);
}

#[test]
fn set_rejects_values_of_the_wrong_kind() {
    let dir = fixture("");
    let mut editor = ConfigEditor::load(dir.path()).unwrap();
    let err = editor
        .set("rules.deny_cycles", FieldValue::Text("sometimes".into()))
        .unwrap_err();
    assert_eq!(err.path, "rules.deny_cycles");
    assert!(err.message.contains("module, file, off"), "{err}");
    let err = editor
        .set("modules.depth", FieldValue::Text("two".into()))
        .unwrap_err();
    assert_eq!(err.path, "modules.depth");
    assert!(editor.set("rules.nonsense", FieldValue::Int(1)).is_err());
    assert_eq!(editor.text(), "", "nothing written");
}

#[test]
fn parse_reads_form_input() {
    use super::super::Kind;
    assert_eq!(FieldValue::parse(Kind::Int, " 4 "), Ok(FieldValue::Int(4)));
    assert!(FieldValue::parse(Kind::Int, "-1").is_err());
    assert_eq!(
        FieldValue::parse(Kind::List, "src/**\n\n lib/{a,b}/** "),
        Ok(FieldValue::List(vec![
            "src/**".into(),
            "lib/{a,b}/**".into()
        ]))
    );
    let map = FieldValue::Map(vec![("hubs".into(), 2.0), ("sdp".into(), 0.5)]);
    assert_eq!(FieldValue::parse(Kind::Map, &map.to_string()), Ok(map));
}

const LAYERS: &str = "\
derive_layers = false

# bottom
[[layers]]
name = \"domain\"

# middle
[[layers]]
name = \"app\"

[rules]
max_scc_size = 1

# top
[[layers]]
name = \"api\"
";

fn names(editor: &ConfigEditor) -> Vec<String> {
    editor
        .entries("layers", None)
        .into_iter()
        .map(|e| e.fields[0].text.clone())
        .collect()
}

#[test]
fn table_array_entries_move_with_their_comments() {
    let dir = fixture("");
    let mut editor = editor_with(dir.path(), LAYERS);
    editor.move_entry("layers", 2, 0).unwrap();
    assert_eq!(names(&editor), ["api", "domain", "app"]);
    let text = editor.text();
    assert!(
        text.starts_with(
            "derive_layers = false\n\n# top\n[[layers]]\nname = \"api\"\n\n# bottom\n"
        ),
        "{text}"
    );
    assert!(text.contains("[rules]\nmax_scc_size = 1\n"), "{text}");
    editor.move_entry("layers", 0, 2).unwrap();
    assert_eq!(editor.text(), LAYERS, "moving back restores the file");
}

#[test]
fn table_array_entries_add_and_remove() {
    let dir = fixture("");
    let mut editor = editor_with(dir.path(), LAYERS);
    editor.remove_entry("layers", 1).unwrap();
    assert_eq!(names(&editor), ["domain", "api"]);
    assert!(
        !editor.text().contains("# middle"),
        "comment leaves with its entry"
    );
    let index = editor.add_entry("layers").unwrap();
    assert_eq!(index, 2);
    editor
        .set("layers[2].name", FieldValue::Text("infra".into()))
        .unwrap();
    editor
        .set(
            "layers[2].may_depend_on",
            FieldValue::List(vec!["domain".into()]),
        )
        .unwrap();
    assert_eq!(names(&editor), ["domain", "api", "infra"]);
    assert!(
        editor.text().ends_with(
            "name = \"api\"\n\n[[layers]]\nname = \"infra\"\nmay_depend_on = [\"domain\"]\n"
        ),
        "{}",
        editor.text()
    );
    assert!(editor.remove_entry("layers", 9).is_err());
    assert!(editor.move_entry("layers", 0, 9).is_err());
}

#[test]
fn edits_report_dirty_until_the_text_is_back() {
    let dir = fixture("");
    let mut editor = editor_with(dir.path(), COMMENTED);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&seen);
    editor.on_change(move |dirty, what| log.borrow_mut().push((dirty, what.to_string())));
    assert!(!editor.is_dirty());
    editor
        .set("rules.max_scc_size", FieldValue::Int(2))
        .unwrap();
    editor
        .set("rules.max_scc_size", FieldValue::Int(1))
        .unwrap();
    assert_eq!(
        *seen.borrow(),
        [
            (true, "Rules and thresholds".to_string()),
            (false, "Rules and thresholds".to_string())
        ]
    );
    assert!(!editor.is_dirty());
}

const LISTED: &str = "\
[arc42]
shown_diagrams = [
    # the main map
    \"building-blocks@x\",
    \"runtime-y\", # hot path
]
";

fn list(items: &[&str]) -> FieldValue {
    FieldValue::List(items.iter().map(|s| s.to_string()).collect())
}

#[test]
fn list_edits_keep_the_comments_of_items_that_stay() {
    let dir = fixture("");
    let mut editor = editor_with(dir.path(), LISTED);
    editor
        .set(
            "arc42.shown_diagrams",
            list(&["building-blocks@x", "runtime-y", "deployment-z"]),
        )
        .unwrap();
    assert_eq!(
        editor.text(),
        "[arc42]\nshown_diagrams = [\n    # the main map\n    \"building-blocks@x\",\n    \
         \"runtime-y\", # hot path\n    \"deployment-z\",\n]\n"
    );
    editor
        .set("arc42.shown_diagrams", list(&["runtime-y", "deployment-z"]))
        .unwrap();
    assert_eq!(
        editor.text(),
        "[arc42]\nshown_diagrams = [\n    \"runtime-y\", # hot path\n    \"deployment-z\",\n]\n"
    );
}

#[test]
fn map_edits_keep_the_table_its_comments_and_integers() {
    let dir = fixture("");
    let text = "\
[review.health_weights]
# hubs weigh most
hubs = 3   # integer stays
sdp = 0.5
legacy = 1 # dropped
";
    let mut editor = editor_with(dir.path(), text);
    let weights = vec![
        ("hubs".to_string(), 4.0),
        ("sdp".to_string(), 0.25),
        ("cycles".to_string(), 1.5),
    ];
    editor
        .set("review.health_weights", FieldValue::Map(weights))
        .unwrap();
    assert_eq!(
        editor.text(),
        "\
[review.health_weights]
# hubs weigh most
hubs = 4   # integer stays
sdp = 0.25
cycles = 1.5
"
    );
}

#[test]
fn one_line_lists_stay_spaced_as_written() {
    let dir = fixture("");
    let mut editor = editor_with(
        dir.path(),
        "[arc42]\nhidden_diagrams = [\"a\", \"b\", \"c\"]\n",
    );
    editor
        .set("arc42.hidden_diagrams", list(&["b", "c"]))
        .unwrap();
    assert_eq!(editor.text(), "[arc42]\nhidden_diagrams = [\"b\", \"c\"]\n");
    editor
        .set("arc42.hidden_diagrams", list(&["c", "b", "d"]))
        .unwrap();
    assert_eq!(
        editor.text(),
        "[arc42]\nhidden_diagrams = [\"c\", \"b\", \"d\"]\n"
    );
}

#[test]
fn edits_keep_arrays_without_trailing_comma_and_inline_tables() {
    let dir = fixture("");
    let text = "\
[arc42]
hidden_diagrams = [
  \"a\", # first
  \"b\"
]

[review]
health_weights = { hubs = 2, sdp = 0.5 } # inline
";
    let mut editor = editor_with(dir.path(), text);
    editor
        .set("arc42.hidden_diagrams", list(&["b", "a", "c"]))
        .unwrap();
    let weights = vec![("hubs".to_string(), 1.0), ("sdp".to_string(), 0.5)];
    editor
        .set("review.health_weights", FieldValue::Map(weights))
        .unwrap();
    assert_eq!(
        editor.text(),
        "\
[arc42]
hidden_diagrams = [
  \"b\",
  \"a\", # first
  \"c\"
]

[review]
health_weights = { hubs = 1, sdp = 0.5 } # inline
"
    );
}

#[test]
fn unchanged_value_writes_nothing() {
    let dir = fixture("");
    let text = format!("{LISTED}\n[rules]\nmax_acd = 3 # whole\n");
    let mut editor = editor_with(dir.path(), &text);
    let calls = Rc::new(RefCell::new(0));
    let count = Rc::clone(&calls);
    editor.on_change(move |_, _| *count.borrow_mut() += 1);
    editor
        .set(
            "arc42.shown_diagrams",
            list(&["building-blocks@x", "runtime-y"]),
        )
        .unwrap();
    editor.set("rules.max_acd", FieldValue::Float(3.0)).unwrap();
    assert_eq!(editor.text(), text);
    assert_eq!(*calls.borrow(), 0);
}

#[test]
fn deep_analysis_config_fields_round_trip() {
    let dir = fixture("");
    let mut editor = ConfigEditor::load(dir.path()).unwrap();
    editor
        .set("store.rich_sync", FieldValue::Bool(true))
        .unwrap();
    editor
        .set(
            "review.hotspot_thresholds.critical",
            FieldValue::Float(85.0),
        )
        .unwrap();
    editor
        .set("review.hotspot_thresholds.min_lines", FieldValue::Int(400))
        .unwrap();
    editor
        .set(
            "services.shared_libraries",
            FieldValue::List(vec!["core-sdk".into(), "libs/common/**".into()]),
        )
        .unwrap();
    editor
        .set(
            "services.module_mappings",
            FieldValue::StringMap(vec![("*.Shared".into(), "platform".into())]),
        )
        .unwrap();
    let idx = editor.add_entry("rules.cypher").unwrap();
    assert_eq!(idx, 0);
    editor
        .set("rules.cypher[0].id", FieldValue::Text("no-ui-to-db".into()))
        .unwrap();
    editor
        .set(
            "rules.cypher[0].query",
            FieldValue::Text("MATCH (a:Module) RETURN a.name".into()),
        )
        .unwrap();
    editor
        .set("rules.cypher[0].rich_graph", FieldValue::Bool(true))
        .unwrap();

    let loaded = editor.validate().expect("valid deep-analysis config");
    assert!(loaded.config.store.rich_sync);
    let thresholds = loaded
        .config
        .review
        .hotspot_thresholds
        .expect("hotspot thresholds");
    assert_eq!(thresholds.critical, 85.0);
    assert_eq!(thresholds.min_lines, 400);
    assert_eq!(
        loaded.config.services.shared_libraries,
        vec!["core-sdk", "libs/common/**"]
    );
    assert_eq!(
        loaded
            .config
            .services
            .module_mappings
            .get("*.Shared")
            .map(String::as_str),
        Some("platform")
    );
    assert_eq!(loaded.config.rules.cypher.len(), 1);
    assert_eq!(loaded.config.rules.cypher[0].id, "no-ui-to-db");
    assert!(loaded.config.rules.cypher[0].rich_graph);
}

// SPEC: R8
#[test]
fn quality_goal_sub_attribute_enforce_and_thresholds_round_trip() {
    use super::super::Provenance;
    use svelo_engine::core::QualitySubAttribute;

    let dir = fixture("");
    let mut editor = ConfigEditor::load(dir.path()).unwrap();
    assert_eq!(editor.add_entry("architecture.goals").unwrap(), 0);

    let entries = editor.entries("architecture.goals", None);
    let fields = &entries[0].fields;
    let enforce = fields
        .iter()
        .find(|f| f.path == "architecture.goals[0].enforce")
        .expect("enforce row in goal entry");
    assert_eq!(enforce.provenance, Provenance::Default);
    assert_eq!(enforce.value, Some(FieldValue::Bool(false)));
    assert!(
        fields
            .iter()
            .any(|f| f.path == "architecture.goals[0].thresholds.max_unpinned_images"),
        "entry_fields must recurse into thresholds table"
    );
    assert!(
        fields
            .iter()
            .any(|f| f.path == "architecture.goals[0].thresholds.max_propagation_cost")
    );

    editor
        .set(
            "architecture.goals[0].name",
            FieldValue::Text("Core".into()),
        )
        .unwrap();
    editor
        .set(
            "architecture.goals[0].attribute",
            FieldValue::Text("maintainability".into()),
        )
        .unwrap();
    editor
        .set(
            "architecture.goals[0].sub_attribute",
            FieldValue::Text("analysability".into()),
        )
        .unwrap();
    editor
        .set("architecture.goals[0].enforce", FieldValue::Bool(true))
        .unwrap();
    editor
        .set(
            "architecture.goals[0].thresholds.max_unpinned_images",
            FieldValue::Int(0),
        )
        .unwrap();
    editor
        .set(
            "architecture.goals[0].thresholds.max_propagation_cost",
            FieldValue::Float(0.25),
        )
        .unwrap();
    editor
        .set(
            "architecture.goals[0].thresholds.min_coverage_percent",
            FieldValue::Float(80.0),
        )
        .unwrap();

    let loaded = editor.validate().expect("valid quality goal config");
    let goal = &loaded.config.architecture.goals[0];
    assert_eq!(goal.sub_attribute, Some(QualitySubAttribute::Analysability));
    assert!(goal.enforce);
    assert_eq!(goal.thresholds.max_unpinned_images, Some(0));
    assert_eq!(goal.thresholds.max_propagation_cost, Some(0.25));
    assert_eq!(goal.thresholds.min_coverage_percent, Some(80.0));

    editor
        .set("architecture.goals[0].enforce", FieldValue::Bool(false))
        .unwrap();
    assert!(!editor.validate().unwrap().config.architecture.goals[0].enforce);

    for path in [
        "architecture.goals[0].sub_attribute",
        "architecture.goals[0].enforce",
        "architecture.goals[0].thresholds.max_unpinned_images",
        "architecture.goals[0].thresholds.max_propagation_cost",
        "architecture.goals[0].thresholds.min_coverage_percent",
    ] {
        editor.unset(path).unwrap();
    }
    let cleared = &editor.validate().unwrap().config.architecture.goals[0];
    assert_eq!(cleared.sub_attribute, None);
    assert!(!cleared.enforce);
    assert!(cleared.thresholds.is_empty());
}

// SPEC: R8
#[test]
fn quality_goal_fields_are_exposed_and_removed_from_file_only() {
    use super::super::{Kind, catalogue, defaults};

    for moved in [
        "architecture.goals[].sub_attribute",
        "architecture.goals[].enforce",
        "architecture.goals[].thresholds",
    ] {
        assert!(
            !catalogue::FILE_ONLY.contains(&moved),
            "{moved} must no longer be FILE_ONLY"
        );
    }

    let sub =
        catalogue::field("architecture.goals[].sub_attribute").expect("sub_attribute in catalogue");
    assert!(sub.optional);
    let Kind::Enum(variants) = sub.kind else {
        panic!("expected Enum kind for sub_attribute, got {:?}", sub.kind);
    };
    assert_eq!(variants.len(), 26);
    assert!(variants.contains(&"analysability"));
    assert!(variants.contains(&"fault_tolerance"));
    assert!(variants.contains(&"fail_safe"));

    let enforce = catalogue::field("architecture.goals[].enforce").expect("enforce in catalogue");
    assert_eq!(enforce.kind, Kind::Bool);
    assert_eq!(defaults::of(enforce), Some(FieldValue::Bool(false)));

    let table =
        catalogue::field("architecture.goals[].thresholds").expect("thresholds in catalogue");
    assert_eq!(table.kind, Kind::Table);

    for (metric, expected_kind) in [
        ("max_findings", Kind::Int),
        ("max_failed_tests", Kind::Int),
        ("max_flaky_test_percent", Kind::Float),
        ("min_coverage_percent", Kind::Float),
        ("min_mutation_killed_percent", Kind::Float),
        ("max_p95_latency_ms", Kind::Float),
        ("max_n_plus_one", Kind::Int),
        ("max_breaking_changes", Kind::Int),
        ("max_propagation_cost", Kind::Float),
        ("max_tangledness", Kind::Float),
        ("max_bus_factor_1_hotspots", Kind::Int),
        ("max_unpinned_images", Kind::Int),
    ] {
        let path = format!("architecture.goals[].thresholds.{metric}");
        let field = catalogue::field(&path).unwrap_or_else(|| panic!("missing {path}"));
        assert_eq!(field.kind, expected_kind, "{path}");
        assert!(field.optional, "{path} must be optional");
    }

    let dir = fixture("");
    let mut editor = ConfigEditor::load(dir.path()).unwrap();
    editor.add_entry("architecture.goals").unwrap();
    let err = editor
        .set(
            "architecture.goals[0].sub_attribute",
            FieldValue::Text("not_a_sub_attr".into()),
        )
        .unwrap_err();
    assert_eq!(err.path, "architecture.goals[0].sub_attribute");
}

// SPEC: R6
#[test]
fn architecture_adr_dir_and_decision_guards_exposed_in_catalogue() {
    use super::super::{Group, Kind, catalogue, defaults};

    for moved in ["architecture.adr_dir", "architecture.decisions[].guards"] {
        assert!(
            !catalogue::FILE_ONLY.contains(&moved),
            "{moved} must no longer be FILE_ONLY"
        );
    }
    for kept in ["views.access", "views.run", "search_quality", "security"] {
        assert!(
            catalogue::FILE_ONLY.contains(&kept),
            "{kept} must remain FILE_ONLY"
        );
    }

    let adr_dir = catalogue::field("architecture.adr_dir").expect("adr_dir in catalogue");
    assert_eq!(adr_dir.kind, Kind::Text);
    assert!(adr_dir.optional);
    assert_eq!(adr_dir.group, Group::Architecture);
    assert!(!adr_dir.description.is_empty());
    assert_eq!(defaults::of(adr_dir), None);

    let guards = catalogue::field("architecture.decisions[].guards")
        .expect("decisions[].guards in catalogue");
    assert_eq!(guards.kind, Kind::List);
    assert!(!guards.optional);
    assert_eq!(guards.group, Group::Architecture);
    assert!(!guards.description.is_empty());
    assert_eq!(
        catalogue::resolve("architecture.decisions[0].guards[0]")
            .expect("resolve concrete guard index")
            .path,
        "architecture.decisions[].guards"
    );
}

// SPEC: R6
#[test]
fn architecture_adr_dir_and_decision_guards_round_trip() {
    let dir = fixture("");
    let mut editor = ConfigEditor::load(dir.path()).unwrap();
    assert_eq!(editor.add_entry("architecture.decisions").unwrap(), 0);
    let (adr, guards_path) = ("architecture.adr_dir", "architecture.decisions[0].guards");
    let text = |s: &str| FieldValue::Text(s.into());

    let err = editor.set(adr, FieldValue::Int(1)).unwrap_err();
    assert_eq!(err.path, adr);
    assert!(err.message.contains("expected text"), "{err}");

    let err = editor.set(guards_path, text("layer:domain")).unwrap_err();
    assert_eq!(err.path, guards_path);
    assert!(err.message.contains("expected a list of strings"), "{err}");

    let guards = vec![
        "layer:domain".into(),
        "dep:no-ui-to-db".into(),
        "rule:clean-core".into(),
        "cypher:no-god-module".into(),
    ];
    editor.set(adr, text("docs/adr")).unwrap();
    editor
        .set("architecture.decisions[0].id", text("ADR-0001"))
        .unwrap();
    editor
        .set("architecture.decisions[0].title", text("Keep domain pure"))
        .unwrap();
    editor
        .set(guards_path, FieldValue::List(guards.clone()))
        .unwrap();

    let path = editor.save().expect("valid ADR config saves to TOML");
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(
        saved.contains("adr_dir = \"docs/adr\"") && saved.contains("guards = ["),
        "{saved}"
    );
    let loaded = ConfigEditor::load(dir.path()).unwrap().validate().unwrap();
    assert_eq!(
        loaded.config.architecture.adr_dir.as_deref(),
        Some("docs/adr")
    );
    assert_eq!(loaded.config.architecture.decisions[0].guards, guards);

    editor.unset(adr).unwrap();
    editor.unset(guards_path).unwrap();
    editor.save().expect("reset ADR config saves cleanly");
    let cleared = std::fs::read_to_string(&path).unwrap();
    assert!(
        !cleared.contains("adr_dir") && !cleared.contains("guards"),
        "{cleared}"
    );
    let reloaded = ConfigEditor::load(dir.path()).unwrap().validate().unwrap();
    assert_eq!(reloaded.config.architecture.adr_dir, None);
    assert!(reloaded.config.architecture.decisions[0].guards.is_empty());
}
