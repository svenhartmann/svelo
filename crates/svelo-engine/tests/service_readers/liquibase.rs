// Tests of the liquibase reader (ticket 10): fixtures in fixtures/sql-datastores/10.
use super::support::*;
use svelo_engine::{analyze_services, core::ServiceTopology};

/// `name pointer@line` per evidence of the tables of service `a`, sorted.
fn evidence(report: &ServiceTopology) -> Vec<String> {
    let mut out: Vec<String> = report
        .datastores
        .tables
        .iter()
        .filter(|t| t.service == "compose.yaml::a")
        .flat_map(|t| {
            t.evidence
                .iter()
                .map(move |e| format!("{} {}@{}", t.name, e.pointer, e.line.unwrap_or(0)))
        })
        .collect();
    out.sort();
    out
}

fn read(ext: &str, fixture: &str) -> ServiceTopology {
    let dir = pg_site(&[(&format!("db/x.{ext}"), &format!("../10/{fixture}"))]);
    analyze_services(dir.path()).unwrap()
}

fn diagnostics_of(report: &ServiceTopology, file: &str) -> Vec<String> {
    report
        .diagnostics
        .iter()
        .filter(|d| d.file == file)
        .map(|d| d.message.clone())
        .collect()
}

#[test]
fn xml_changelog_names_created_and_renamed_tables_and_not_views_or_raw_sql() {
    let report = read("xml", "changelog.xml");
    assert_eq!(
        evidence(&report),
        [
            "clients renameTable@20",
            "customers createTable@10",
            "customers renameTable@20",
            "legacy dropTable@21"
        ]
    );
    // ticket 11: the raw `sql` change is one diagnostic with its line
    let got: Vec<&str> = report
        .diagnostics
        .iter()
        .map(|d| d.message.as_str())
        .collect();
    assert!(
        got.len() == 1 && got[0].starts_with("line 22:") && got[0].contains("`sql` change"),
        "{got:?}"
    );
}

#[test]
fn xml_without_namespace_keeps_a_line_per_duplicate() {
    let report = read("xml", "changelog-plain.xml");
    assert_eq!(
        evidence(&report),
        ["orders createTable@3", "orders createTable@4"]
    );
}

#[test]
fn yaml_changelog_lines_follow_the_declaring_key() {
    let report = read("yaml", "changelog.yaml");
    assert_eq!(
        evidence(&report),
        [
            "clients renameTable@28",
            "customers createTable@10",
            "customers renameTable@27",
            "flow_table createTable@21",
            "invoices createTable@18",
            "legacy dropTable@30"
        ]
    );
    // ticket 11: the raw `sql` change is one diagnostic with its line
    let got: Vec<&str> = report
        .diagnostics
        .iter()
        .map(|d| d.message.as_str())
        .collect();
    assert!(
        got.len() == 1 && got[0].starts_with("line 31:") && got[0].contains("`sql` change"),
        "{got:?}"
    );
}

#[test]
fn json_changelog_lines_follow_the_declaring_key() {
    let report = read("json", "changelog.json");
    assert_eq!(
        evidence(&report),
        [
            "clients renameTable@18",
            "customers createTable@12",
            "customers renameTable@18",
            "invoices createTable@17",
            "legacy dropTable@19"
        ]
    );
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn the_yml_extension_is_read_like_yaml() {
    let report = read("yml", "changelog.yaml");
    assert_eq!(evidence(&report).len(), 6, "{:?}", evidence(&report));
}

#[test]
fn files_of_another_vocabulary_give_nothing_and_no_diagnostic() {
    for (ext, name) in [
        ("yaml", "k8s.yaml"),
        ("yaml", "openapi.yaml"),
        ("json", "package.json"),
        ("xml", "other.xml"),
        ("xml", "mapper.xml"),
    ] {
        let report = read(ext, &format!("lookalike/{name}"));
        assert!(
            evidence(&report).is_empty(),
            "{name}: {:?}",
            evidence(&report)
        );
        assert!(
            report.diagnostics.is_empty(),
            "{name}: {:?}",
            report.diagnostics
        );
    }
}

#[test]
fn a_changelog_that_only_includes_others_gives_nothing_and_no_diagnostic() {
    let report = read("xml", "includes-only.xml");
    assert!(evidence(&report).is_empty());
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn unreadable_changelogs_and_names_are_a_diagnostic_naming_the_file_and_line() {
    for (file, ext, line) in [
        ("malformed.xml", "xml", "line 4"),
        ("malformed.yaml", "yaml", "line 5"),
        ("malformed.json", "json", "line 4"),
        ("doctype.xml", "xml", "DTD"),
        ("placeholder.yaml", "yaml", "not a literal"),
        ("placeholder.xml", "xml", "not a literal"),
        ("nameless.yaml", "yaml", "not a literal"),
        ("nameless.xml", "xml", "not a literal"),
        ("nonscalar.json", "json", "not a literal"),
    ] {
        let report = read(ext, &format!("unread/{file}"));
        let got = diagnostics_of(&report, &format!("a/db/x.{ext}"));
        assert!(
            got.iter().any(|m| m.contains(line)),
            "{file}: {got:?} {:?}",
            report.diagnostics
        );
        assert!(
            evidence(&report).is_empty(),
            "{file}: {:?}",
            evidence(&report)
        );
    }
}

#[test]
fn a_changelog_over_the_limit_is_a_diagnostic_and_other_big_files_are_silent() {
    let dir = pg_site(&[]);
    let pad = "# x\n".repeat(300_000);
    put(
        dir.path(),
        "a/db/big.yaml",
        &format!("databaseChangeLog:\n{pad}"),
    );
    put(
        dir.path(),
        "a/db/big.json",
        &format!("{{\"databaseChangeLog\": []}}{}", " ".repeat(1 << 21)),
    );
    put(
        dir.path(),
        "a/db/big.xml",
        &format!("<databaseChangeLog>{pad}</databaseChangeLog>"),
    );
    put(dir.path(), "a/db/other.yaml", &format!("kind: x\n{pad}"));
    put(
        dir.path(),
        "a/db/other.json",
        &format!("{{\"name\": 1}}{}", " ".repeat(1 << 21)),
    );
    put(
        dir.path(),
        "a/db/other.xml",
        &format!("<project>{pad}</project>"),
    );
    let report = analyze_services(dir.path()).unwrap();
    for ext in ["yaml", "json", "xml"] {
        let got = diagnostics_of(&report, &format!("a/db/big.{ext}"));
        assert!(
            got.iter().any(|m| m.contains("larger than 1 MiB")),
            "{ext}: {got:?}"
        );
        let other = diagnostics_of(&report, &format!("a/db/other.{ext}"));
        // The deployment reader of yaml files reports an oversize yaml itself; not ours.
        let ours = other
            .iter()
            .filter(|m| m.contains("Liquibase") || m.contains("1 MiB"));
        assert_eq!(ours.count(), 0, "{ext}: {other:?}");
    }
}

/// `name=schema` (`-` without one) per table of service `a`, sorted.
fn schemas(report: &ServiceTopology) -> Vec<String> {
    let mut out: Vec<String> = report
        .datastores
        .tables
        .iter()
        .filter(|t| t.service == "compose.yaml::a")
        .map(|t| format!("{}={}", t.name, t.schema.as_deref().unwrap_or("-")))
        .collect();
    out.sort();
    out
}

#[test]
fn schema_name_is_the_schema_of_create_rename_and_drop_and_catalog_name_is_not() {
    for ext in ["xml", "yaml", "json"] {
        let report = read(ext, &format!("schema.{ext}"));
        assert_eq!(
            schemas(&report),
            ["a=public", "b=-", "c=-", "d=sales", "e=sales", "f=sales"],
            "{ext}"
        );
        // A `${property}` schema leaves the schema unknown, not the table.
        assert!(
            report.diagnostics.is_empty(),
            "{ext}: {:?}",
            report.diagnostics
        );
    }
}

#[test]
fn a_sql_definition_decides_the_schema_of_a_changelog_table() {
    let dir = pg_site(&[("db/x.xml", "../10/changelog.xml")]);
    put(
        dir.path(),
        "a/db/orders.sql",
        "create table shop.customers (id int);\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    let got = schemas(&report);
    assert!(got.contains(&"customers=shop".to_owned()), "{got:?}");
    assert_eq!(
        got.iter().filter(|s| s.starts_with("customers=")).count(),
        1,
        "{got:?}"
    );
}

#[test]
fn a_changelog_in_the_second_yaml_document_is_a_diagnostic_and_names_no_table() {
    let report = read("yaml", "lookalike/stream.yaml");
    assert!(evidence(&report).is_empty(), "{:?}", evidence(&report));
    let got = diagnostics_of(&report, "a/db/x.yaml");
    assert!(
        got.len() == 1 && got[0].starts_with("line 4:") && got[0].contains("later YAML document"),
        "{got:?}"
    );
}
