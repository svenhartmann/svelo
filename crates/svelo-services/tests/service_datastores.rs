use std::{fs, path::Path};
use svelo_core::{ServiceTopology, SharedDatastoreScope};
use svelo_services::analyze_services;

fn put(root: &Path, path: &str, text: &str) {
    let p = root.join(path);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn compose(text: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "compose.yaml", text);
    dir
}

fn shared(
    report: &ServiceTopology,
    scope: SharedDatastoreScope,
) -> Vec<(String, Option<String>, Vec<String>)> {
    report
        .datastores
        .shared
        .iter()
        .filter(|s| s.scope == scope)
        .map(|s| (s.datastore.clone(), s.database.clone(), s.services.clone()))
        .collect()
}

fn ids(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn compose_services_with_the_same_database_share_it_and_credentials_stay_out() {
    let dir = compose(
        r#"
services:
  orders:
    image: demo/orders
    environment:
      DATABASE_URL: postgres://orders_user:hunter2@db:5432/shop?sslmode=disable
  billing:
    image: demo/billing
    environment: [DB_HOST=db, DB_PORT=5432, DB_NAME=shop, DB_USER=billing_user, DB_PASSWORD=hunter3]
  reporting:
    image: demo/reporting
    environment:
      SPRING_DATASOURCE_URL: jdbc:postgresql://db:5432/analytics
  db:
    image: postgres:16-alpine
    environment: {POSTGRES_DB: shop, POSTGRES_PASSWORD: hunter4}
"#,
    );
    let report = analyze_services(dir.path()).unwrap();
    let node = report
        .datastores
        .nodes
        .iter()
        .find(|n| n.id == "compose.yaml::db")
        .expect("postgres image is a datastore node");
    assert_eq!(node.engine.as_deref(), Some("postgresql"));
    assert_eq!(node.service.as_deref(), Some("compose.yaml::db"));
    assert_eq!(
        shared(&report, SharedDatastoreScope::Database),
        vec![(
            "compose.yaml::db".to_owned(),
            Some("shop".to_owned()),
            ids(&["compose.yaml::billing", "compose.yaml::orders"])
        )]
    );
    assert_eq!(
        shared(&report, SharedDatastoreScope::Server),
        vec![(
            "compose.yaml::db".to_owned(),
            None,
            ids(&[
                "compose.yaml::billing",
                "compose.yaml::orders",
                "compose.yaml::reporting"
            ])
        )]
    );
    assert!(
        report
            .datastores
            .usages
            .iter()
            .all(|u| !u.evidence.is_empty())
    );
    assert!(!report.datastores.note.is_empty());
    let json = serde_json::to_string(&report).unwrap();
    for leaked in [
        "hunter2",
        "hunter3",
        "hunter4",
        "orders_user",
        "billing_user",
        "sslmode",
    ] {
        assert!(!json.contains(leaked), "{leaked} leaked into the topology");
    }
    assert_eq!(report, analyze_services(dir.path()).unwrap());
}

#[test]
fn same_server_with_different_databases_is_only_a_shared_server() {
    let dir = compose(
        r#"
services:
  orders:
    environment: {MYSQL_HOST: mysql, MYSQL_DATABASE: orders}
  billing:
    environment: {MYSQL_HOST: mysql, MYSQL_DATABASE: billing}
  mysql:
    image: docker.io/library/mysql:8
  audit:
    environment: {AUDIT_DB_URL: 'mysql://audit:pw@db.example.com/audit'}
  ledger:
    environment: {LEDGER_DB_URL: 'jdbc:mysql://db.example.com:3306/audit'}
  local:
    environment: {DATABASE_URL: 'postgres://localhost:5432/scratch'}
  other:
    environment: {DATABASE_URL: 'postgres://127.0.0.1:5432/scratch'}
"#,
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        shared(&report, SharedDatastoreScope::Server),
        vec![(
            "compose.yaml::mysql".to_owned(),
            None,
            ids(&["compose.yaml::billing", "compose.yaml::orders"])
        )]
    );
    // An external host with the same database name and default port is one database.
    assert_eq!(
        shared(&report, SharedDatastoreScope::Database),
        vec![(
            "external:db.example.com:3306".to_owned(),
            Some("audit".to_owned()),
            ids(&["compose.yaml::audit", "compose.yaml::ledger"])
        )]
    );
    let external = report
        .datastores
        .nodes
        .iter()
        .find(|n| n.id == "external:db.example.com:3306")
        .unwrap();
    assert_eq!(external.service, None);
    assert_eq!(external.host.as_deref(), Some("db.example.com"));
    assert_eq!(external.port, Some(3306));
    assert_eq!(external.engine.as_deref(), Some("mysql"));
    // Loopback hosts name each container itself, never a shared server.
    assert!(
        report
            .datastores
            .usages
            .iter()
            .all(|u| !u.datastore.contains("localhost") && !u.datastore.contains("127.0.0.1"))
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.message.contains("loopback"))
    );
    assert!(!serde_json::to_string(&report).unwrap().contains("audit:pw"));
}

#[test]
fn kubernetes_datastore_references_resolve_and_secrets_stay_unknown() {
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        "deploy/shop.yaml",
        r#"apiVersion: apps/v1
kind: StatefulSet
metadata: {name: postgres, namespace: shop}
spec:
  template:
    metadata: {labels: {app: postgres}}
    spec:
      containers: [{name: db, image: "bitnami/postgresql:16"}]
---
apiVersion: v1
kind: Service
metadata: {name: postgres, namespace: shop}
spec: {selector: {app: postgres}}
---
apiVersion: v1
kind: ConfigMap
metadata: {name: orders-db, namespace: shop}
data: {DB_HOST: postgres, DB_NAME: shop}
---
apiVersion: apps/v1
kind: Deployment
metadata: {name: orders, namespace: shop}
spec:
  template:
    spec:
      containers:
        - name: orders
          image: demo/orders
          envFrom: [{configMapRef: {name: orders-db}}]
---
apiVersion: apps/v1
kind: Deployment
metadata: {name: catalog, namespace: shop}
spec:
  template:
    spec:
      containers:
        - name: catalog
          image: demo/catalog
          env:
            - {name: DATABASE_URL, value: "postgresql://cat:s3cr3t@postgres.shop.svc.cluster.local:5432/shop"}
---
apiVersion: apps/v1
kind: Deployment
metadata: {name: billing, namespace: shop}
spec:
  template:
    spec:
      containers:
        - name: billing
          image: demo/billing
          env:
            - name: DATABASE_URL
              valueFrom: {secretKeyRef: {name: billing-db, key: url}}
"#,
    );
    let report = analyze_services(dir.path()).unwrap();
    let postgres = "kubernetes:deploy:shop:StatefulSet:postgres";
    assert!(
        report
            .datastores
            .nodes
            .iter()
            .any(|n| n.id == postgres && n.engine.as_deref() == Some("postgresql"))
    );
    assert_eq!(
        shared(&report, SharedDatastoreScope::Database),
        vec![(
            postgres.to_owned(),
            Some("shop".to_owned()),
            ids(&[
                "kubernetes:deploy:shop:Deployment:catalog",
                "kubernetes:deploy:shop:Deployment:orders"
            ])
        )]
    );
    assert!(
        report
            .datastores
            .usages
            .iter()
            .all(|u| !u.service.ends_with(":billing"))
    );
    assert!(report.diagnostics.iter().any(|d| {
        d.service.as_deref() == Some("billing")
            && d.message.contains("DATABASE_URL")
            && d.message.contains("Secret")
    }));
    let orders = report
        .datastores
        .usages
        .iter()
        .find(|u| u.service.ends_with(":orders"))
        .unwrap();
    assert!(orders.evidence.iter().any(|e| e.pointer == "/data/DB_HOST"));
    assert!(!serde_json::to_string(&report).unwrap().contains("s3cr3t"));
}

#[test]
fn spring_datasource_urls_count_as_datastore_references() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["orders", "billing"] {
        put(
            dir.path(),
            &format!("{name}/pom.xml"),
            &format!("<project><artifactId>{name}</artifactId></project>"),
        );
        put(
            dir.path(),
            &format!("{name}/src/main/resources/application.yml"),
            &format!(
                "spring:\n  application:\n    name: {name}\n  datasource:\n    url: jdbc:postgresql://db:5432/shop\n    password: hunter5\n"
            ),
        );
    }
    put(
        dir.path(),
        "compose.yml",
        "services:\n  orders:\n    image: demo/orders\n  billing:\n    image: demo/billing\n  db:\n    image: postgres\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        shared(&report, SharedDatastoreScope::Database),
        vec![(
            "compose.yml::db".to_owned(),
            Some("shop".to_owned()),
            ids(&["compose.yml::billing", "compose.yml::orders"])
        )]
    );
    assert!(!serde_json::to_string(&report).unwrap().contains("hunter5"));
}

fn fixture(name: &str) -> tempfile::TempDir {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/04");
    compose(&fs::read_to_string(path.join(name)).unwrap())
}

#[test]
fn sqlite_and_h2_are_embedded_datastores_of_one_service() {
    let report = analyze_services(fixture("embedded.yaml").path()).unwrap();
    let node = |id: &str| report.datastores.nodes.iter().find(|n| n.id.ends_with(id));
    for (id, engine) in [
        ("orders:data/app.db", "sqlite"),
        ("billing:data/app.db", "sqlite"),
        ("reports:memory", "h2"),
    ] {
        let n = node(id).unwrap_or_else(|| panic!("{id}"));
        assert!(n.id.starts_with("embedded:"), "{}", n.id);
        assert_eq!(n.engine.as_deref(), Some(engine));
        assert!(n.host.is_none() && n.port.is_none());
    }
    assert!(
        report.datastores.shared.is_empty(),
        "{:?}",
        report.datastores.shared
    );
    let tcp = node("h2host:9092").unwrap();
    assert_eq!(tcp.engine.as_deref(), Some("h2"));
    assert_eq!(tcp.host.as_deref(), Some("h2host"));
}

#[test]
fn unreadable_embedded_paths_yield_a_diagnostic() {
    for name in ["unread/nonliteral-path.yaml", "unread/empty-path.yaml"] {
        let report = analyze_services(fixture(name).path()).unwrap();
        assert!(report.datastores.nodes.is_empty(), "{name}");
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.message.contains("Embedded datastore")),
            "{name}"
        );
    }
}

fn project(dir: &str) -> tempfile::TempDir {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/05");
    let out = tempfile::tempdir().unwrap();
    for e in fs::read_dir(from.join(dir)).unwrap() {
        let e = e.unwrap();
        fs::copy(e.path(), out.path().join(e.file_name())).unwrap();
    }
    out
}

#[test]
fn oracle_descriptors_and_tnsnames_aliases_name_host_port_and_service() {
    let report = analyze_services(project("main").path()).unwrap();
    let usage = |service: &str| {
        let u = report
            .datastores
            .usages
            .iter()
            .find(|u| u.service.ends_with(service))
            .unwrap_or_else(|| panic!("{service}: {:?}", report.diagnostics));
        (u.datastore.clone(), u.database.clone())
    };
    let some = |s: &str| Some(s.to_owned());
    assert_eq!(usage("full"), ("external:dbhost:1521".into(), some("svca")));
    assert_eq!(
        usage("aliased"),
        ("external:aliashost:1530".into(), some("prod"))
    );
    assert_eq!(usage("sid"), ("external:sidhost:1522".into(), some("orcl")));
    assert_eq!(
        usage("plain"),
        ("external:plainhost:1521".into(), some("PLAINSID"))
    );
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("tiger") && !json.contains("scott"));
}

fn node_ids(report: &svelo_core::ServiceTopology) -> Vec<String> {
    report
        .datastores
        .nodes
        .iter()
        .map(|n| n.id.clone())
        .collect()
}

fn messages(report: &svelo_core::ServiceTopology) -> String {
    report
        .diagnostics
        .iter()
        .map(|d| format!("{} {}\n", d.file, d.message))
        .collect()
}

#[test]
fn unreadable_oracle_references_yield_a_diagnostic() {
    for (name, message) in [
        ("broken-parens", "descriptor"),
        ("too-deep", "descriptor"),
        ("address-list", "multi-host"),
        ("no-host", "descriptor"),
        ("trailing-text", "descriptor"),
    ] {
        let report = analyze_services(project(&format!("unread/{name}")).path()).unwrap();
        assert!(report.datastores.nodes.is_empty(), "{name}");
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.message.contains(message)),
            "{name}: {:?}",
            report.diagnostics
        );
    }
    let prose = analyze_services(project("unread/prose").path()).unwrap();
    assert!(prose.datastores.nodes.is_empty() && prose.diagnostics.is_empty());
}

#[test]
fn bare_oracle_name_is_a_host_unless_a_tnsnames_ora_defines_it() {
    let report = analyze_services(project("unread/unknown-alias").path()).unwrap();
    assert_eq!(node_ids(&report), ["external:missing:1521"]);
    assert_eq!(report.datastores.usages.len(), 1);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    let report = analyze_services(project("unread/unknown-alias-tns").path()).unwrap();
    assert_eq!(node_ids(&report), ["external:missing:1521"]);
    assert_eq!(report.datastores.usages.len(), 1);
    assert!(
        messages(&report).contains("alias is not defined"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn unreadable_tnsnames_files_and_entries_yield_a_diagnostic() {
    let report = analyze_services(project("unread/oversize-tns").path()).unwrap();
    assert_eq!(node_ids(&report), ["external:big:1521"]);
    let text = messages(&report);
    assert!(
        text.contains("tnsnames.ora") && text.contains("64 KiB"),
        "{text}"
    );

    let report = analyze_services(project("unread/broken-entry").path()).unwrap();
    assert_eq!(node_ids(&report), ["external:goodhost:1"]);
    let text = messages(&report);
    assert!(
        text.contains("tnsnames.ora") && text.contains("line 2"),
        "{text}"
    );
    assert!(
        !text.contains("secret") && !text.contains("DESCRIPTION"),
        "{text}"
    );

    let dir = project("unread/non-utf8");
    fs::write(dir.path().join("tnsnames.ora"), [0xff, 0xfe, b'=', 0x80]).unwrap();
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(node_ids(&report), ["external:bin:1521"]);
    let text = messages(&report);
    assert!(
        text.contains("tnsnames.ora") && text.contains("UTF-8"),
        "{text}"
    );
}

#[test]
fn images_of_db2_clickhouse_cosmosdb_and_dynamodb_name_the_engine() {
    let report = analyze_services(
        compose(
            "services:\n  ch:\n    image: clickhouse/clickhouse-server:24\n  dy:\n    image: amazon/dynamodb-local:latest\n  co:\n    image: mcr.microsoft.com/cosmosdb/linux/azure-cosmos-emulator:vnext-latest\n  app:\n    image: demo/app\n    environment:\n      SPRING_DATASOURCE_URL: jdbc:snowflake://acme.snowflakecomputing.com/?user=u&password=DUMMYSECRET\n      CLICKHOUSE_URL: jdbc:clickhouse://olap/logs\n      DYNAMODB_HOST: dyn\n  mon:\n    image: clickhouse-exporter\n  adm:\n    image: aaronshaf/dynamodb-admin\n",
        )
        .path(),
    )
    .unwrap();
    let mut engines: Vec<_> = report
        .datastores
        .nodes
        .iter()
        .map(|n| (n.id.clone(), n.engine.clone().unwrap_or_default(), n.port))
        .collect();
    engines.sort();
    let expect = |id: &str, engine: &str, port| (id.to_owned(), engine.to_owned(), port);
    assert_eq!(
        engines,
        [
            expect("compose.yaml::ch", "clickhouse", None),
            expect("compose.yaml::co", "cosmosdb", None),
            expect("compose.yaml::dy", "dynamodb", None),
            expect("external:acme.snowflakecomputing.com", "snowflake", None),
            expect("external:dyn:8000", "dynamodb", Some(8000)),
            expect("external:olap:8123", "clickhouse", Some(8123)),
        ]
    );
    assert!(
        !serde_json::to_string(&report)
            .unwrap()
            .contains("DUMMYSECRET")
    );
}

#[test]
fn sql_datastores_06_compose_fixture_names_engines_and_ignores_lookalikes() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/06");
    let report =
        analyze_services(compose(&fs::read_to_string(path.join("compose.yaml")).unwrap()).path())
            .unwrap();
    let mut nodes: Vec<_> = report
        .datastores
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.engine.as_deref().unwrap_or(""), n.port))
        .collect();
    nodes.sort();
    assert_eq!(
        nodes,
        [
            ("compose.yaml::ch", "clickhouse", None),
            ("compose.yaml::co", "cosmosdb", None),
            ("compose.yaml::db2", "db2", None),
            ("compose.yaml::dy", "dynamodb", None),
            ("external:acme.snowflakecomputing.com", "snowflake", None),
            ("external:dyn:8000", "dynamodb", Some(8000)),
            ("external:olap:8123", "clickhouse", Some(8123)),
        ]
    );
    let mut usages: Vec<_> = report
        .datastores
        .usages
        .iter()
        .map(|u| (u.service.as_str(), u.datastore.as_str()))
        .collect();
    usages.sort();
    assert_eq!(
        usages,
        [
            ("compose.yaml::app", "external:acme.snowflakecomputing.com"),
            ("compose.yaml::app", "external:dyn:8000"),
            ("compose.yaml::app", "external:olap:8123"),
        ]
    );
    assert!(
        !serde_json::to_string(&report)
            .unwrap()
            .contains("DUMMYSECRET")
    );
}

fn unread_fixture(name: &str) -> ServiceTopology {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-followups/17");
    analyze_services(compose(&fs::read_to_string(path.join(name)).unwrap()).path()).unwrap()
}

fn diag_texts(report: &ServiceTopology) -> Vec<&str> {
    report
        .diagnostics
        .iter()
        .map(|d| d.message.as_str())
        .collect()
}

#[test]
fn unknown_datastore_urls_yield_a_diagnostic_with_the_key_and_never_the_value() {
    let forms = [
        ("jdbc-db2x", "JDBC_URL"),
        ("jdbc-foodb", "JDBC_URL"),
        ("jdbc-clickhouse-https", "JDBC_URL"),
        ("clickhouse-url", "DATABASE_URL"),
        ("cosmosdb-url", "DATABASE_URL"),
        ("r2dbc-h2-mem", "DB_URL"),
        ("r2dbc-h2-file", "DB_URL"),
        ("foodb-driver", "DATABASE_URL"),
        ("prefix-under-other-key", "APP_SETTING"),
    ];
    for (name, key) in forms {
        let report = unread_fixture(&format!("unread/{name}.yaml"));
        let found: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.message.starts_with("datastore URL not read"))
            .collect();
        assert_eq!(found.len(), 1, "{name}: {:?}", diag_texts(&report));
        assert!(
            found[0].message.contains(key),
            "{name}: {}",
            found[0].message
        );
        assert_eq!(found[0].file, "compose.yaml", "{name}");
        let json = serde_json::to_string(&report).unwrap();
        for secret in ["secrethost", "secretdb", "hunter9"] {
            assert!(!json.contains(secret), "{name}: {secret}");
        }
    }
}

#[test]
fn a_datastore_value_over_2048_bytes_yields_a_diagnostic_with_the_key() {
    let report = unread_fixture("unread/long-value.yaml");
    assert!(
        diag_texts(&report)
            .iter()
            .any(|m| m.contains("DB_HOST") && m.contains("2048")),
        "{:?}",
        diag_texts(&report)
    );
    assert!(!serde_json::to_string(&report).unwrap().contains("hhhhhhhh"));
}

#[test]
fn a_spring_datasource_url_that_is_not_read_yields_a_diagnostic() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-followups/17/unread/spring");
    let report = analyze_services(&path).unwrap();
    let found: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.message.starts_with("datastore URL not read"))
        .collect();
    assert_eq!(found.len(), 1, "{:?}", diag_texts(&report));
    assert!(found[0].message.contains("spring.datasource.url"));
    assert!(
        found[0].file.ends_with("application.yml"),
        "{}",
        found[0].file
    );
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("secrethost") && !json.contains("hunter5"));
}

#[test]
fn lookalikes_of_unread_datastore_urls_stay_silent() {
    for name in [
        "homepage",
        "log-level",
        "long-other-key",
        "api-url",
        "sentry",
        "broker",
        "elasticsearch-http",
        "interpolated",
        "redis",
        "https-under-url-key",
        "dollar-under-url-key",
    ] {
        let report = unread_fixture(&format!("lookalike/{name}.yaml"));
        assert!(
            !diag_texts(&report).iter().any(|m| m.contains("not read")),
            "{name}: {:?}",
            diag_texts(&report)
        );
    }
}

#[test]
fn sqlalchemy_urls_of_known_engines_are_read_without_a_diagnostic() {
    for (name, engine, host) in [
        ("oracle", "oracle", Some("dbhost")),
        ("postgres-psycopg2", "postgresql", Some("dbhost")),
        ("sqlite-pysqlite", "sqlite", None),
    ] {
        let report = unread_fixture(&format!("sqlalchemy/{name}.yaml"));
        let node = report
            .datastores
            .nodes
            .iter()
            .find(|n| n.engine.as_deref() == Some(engine) && n.host.as_deref() == host)
            .unwrap_or_else(|| panic!("{name}: {:?}", report.datastores.nodes));
        assert!(!node.id.contains("hunter9"));
        assert!(
            !diag_texts(&report).iter().any(|m| m.contains("not read")),
            "{name}: {:?}",
            diag_texts(&report)
        );
        assert!(!serde_json::to_string(&report).unwrap().contains("hunter9"));
    }
}

#[test]
fn a_sqlalchemy_spring_url_is_read_without_a_diagnostic() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/sql-followups/17/spring-sqlalchemy");
    let report = analyze_services(&path).unwrap();
    assert!(
        report
            .datastores
            .nodes
            .iter()
            .any(|n| n.host.as_deref() == Some("dbhost")),
        "{:?}",
        report.datastores.nodes
    );
    assert!(!diag_texts(&report).iter().any(|m| m.contains("not read")));
}

#[test]
fn tnsnames_scanner_respects_project_exclude_for_broken_and_oversize_files() {
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        ".svelo/svelo.toml",
        "[project]\nexclude = [\"**/fixtures/**\", \"**/ignored_tns/**\"]\n",
    );
    put(
        dir.path(),
        "compose.yaml",
        "services:\n  app_cfg:\n    image: demo/app\n    environment:\n      ORA_URL: jdbc:oracle:thin:@CFG_DB\n  app_lookalike:\n    image: demo/app\n    environment:\n      ORA_URL: jdbc:oracle:thin:@LOOKALIKE_DB\n",
    );
    put(
        dir.path(),
        "config/tnsnames.ora",
        "CFG_DB = (DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=cfghost)(PORT=1531))(CONNECT_DATA=(SERVICE_NAME=cfgsvc)))\n",
    );
    put(
        dir.path(),
        "my_fixtures_cfg/tnsnames.ora",
        "LOOKALIKE_DB = (DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=lookalikehost)(PORT=1532))(CONNECT_DATA=(SERVICE_NAME=looksvc)))\n",
    );
    put(
        dir.path(),
        "fixtures/sub/tnsnames.ora",
        "BROKEN_FIXTURE = not-a-descriptor\n",
    );
    put(
        dir.path(),
        "fixtures/oversize/tnsnames.ora",
        &"# padding\n".repeat(7000),
    );
    put(
        dir.path(),
        "ignored_tns/sub/tnsnames.ora",
        &"# padding\n".repeat(7000),
    );

    let report = analyze_services(dir.path()).unwrap();
    assert!(
        report.diagnostics.is_empty(),
        "excluded tnsnames.ora files must not yield diagnostics: {:?}",
        report.diagnostics
    );
    let usage = |service: &str| {
        let u = report
            .datastores
            .usages
            .iter()
            .find(|u| u.service.ends_with(service))
            .unwrap_or_else(|| panic!("{service}: {:?}", report.datastores.usages));
        (u.datastore.clone(), u.database.clone())
    };
    assert_eq!(
        usage("app_cfg"),
        ("external:cfghost:1531".into(), Some("cfgsvc".into()))
    );
    assert_eq!(
        usage("app_lookalike"),
        ("external:lookalikehost:1532".into(), Some("looksvc".into()))
    );
}

#[test]
fn tnsnames_scanner_does_not_load_aliases_from_excluded_files() {
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        ".svelo/svelo.toml",
        "[project]\nexclude = [\"**/fixtures/**\", \"**/ignored_tns/**\"]\n",
    );
    put(
        dir.path(),
        "compose.yaml",
        "services:\n  from_fixture:\n    image: demo/from_fixture\n    environment:\n      ORA_URL: jdbc:oracle:thin:@FIXTURE_ONLY\n  from_ignored:\n    image: demo/from_ignored\n    environment:\n      ORA_URL: jdbc:oracle:thin:@IGNORED_ONLY\n",
    );
    put(
        dir.path(),
        "fixtures/sub/tnsnames.ora",
        "FIXTURE_ONLY = (DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=fixturehost)(PORT=1599))(CONNECT_DATA=(SERVICE_NAME=fixdb)))\nBROKEN_LINE = not-a-descriptor\n",
    );
    put(
        dir.path(),
        "ignored_tns/sub/tnsnames.ora",
        "IGNORED_ONLY = (DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=ignoredhost)(PORT=1598))(CONNECT_DATA=(SERVICE_NAME=igndb)))\n",
    );

    let report = analyze_services(dir.path()).unwrap();
    assert!(
        report.diagnostics.is_empty(),
        "excluded tnsnames.ora files must not be counted or yield diagnostics: {:?}",
        report.diagnostics
    );
    assert_eq!(
        node_ids(&report),
        ["external:fixture_only:1521", "external:ignored_only:1521"]
    );
}
