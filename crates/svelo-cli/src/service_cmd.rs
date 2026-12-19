//! Project and service inventory remains separate from source-import analysis.

use std::collections::BTreeMap;
use std::path::Path;

use svelo_engine::core::display::one_line;
use svelo_engine::core::{
    AccessMode, DbObject, DbObjectKind, ServiceDatastores, ServiceDependencyKind, ServiceTable,
    ServiceTopology, SharedDatastore, SharedDatastoreScope, SveloError, TableAccess,
    TableForeignKey,
};

use crate::args::{Cli, Command, Format};
use crate::output::{EXIT_FOUND, EXIT_OK, analysis_error, emit_json, usage};

/// One path or none: the classic analysis; several paths or `--set`: the merged project set.
/// A line of text output; the whole line, repository share included, passes `one_line`.
macro_rules! line {
    ($($arg:tt)*) => {
        outln!("{}", one_line(&format!($($arg)*)))
    };
}

fn load(cli: &Cli, root: &Path) -> Result<ServiceTopology, SveloError> {
    match &cli.command {
        Command::Services(args) if args.set.is_some() => {
            svelo_engine::read_project_set(args.set.as_deref().expect("checked"))
                .and_then(|set| svelo_engine::analyze_service_set(&set.projects))
        }
        Command::Services(args) if args.paths.len() > 1 => {
            svelo_engine::analyze_service_set(&args.paths)
        }
        _ => {
            let config = if cli.config.is_some() {
                svelo_engine::load_config(cli.config.as_deref(), root)?.config
            } else {
                svelo_engine::load_config(None, root)
                    .map(|l| l.config)
                    .unwrap_or_default()
            };
            svelo_engine::analyze_services_with_trust(root, &config)
        }
    }
}

pub(crate) fn run(cli: &Cli, root: &Path, fail_on_found: bool, coupling: bool) -> i32 {
    if coupling {
        return crate::deep_analysis_cmd::service_coupling(cli, root);
    }
    if !matches!(cli.format, Format::Text | Format::Json) {
        return usage("services supports --format text|json");
    }
    let topology = match load(cli, root) {
        Ok(topology) => topology,
        Err(error) => return analysis_error(error),
    };
    let http_cycles = topology
        .cycles
        .iter()
        .filter(|cycle| cycle.kind == ServiceDependencyKind::ConfiguredHttp)
        .count();
    if !cli.quiet {
        if cli.format == Format::Json {
            emit_json(|out| serde_json::to_writer_pretty(out, &topology));
        } else {
            print_text(&topology, http_cycles);
        }
    }
    if fail_on_found && http_cycles > 0 {
        EXIT_FOUND
    } else {
        EXIT_OK
    }
}

fn print_text(topology: &ServiceTopology, http_cycles: usize) {
    line!(
        "Services: {} · Compose files: {}",
        topology.services.len(),
        topology.compose_files.len()
    );
    line!(
        "Monorepo: {} — {}",
        topology.monorepo,
        topology.monorepo_reason
    );
    print_projects(topology);
    line!("Configured HTTP cycle groups: {http_cycles}");
    line!(
        "Startup cycle groups: {}",
        topology
            .cycles
            .iter()
            .filter(|cycle| cycle.kind == ServiceDependencyKind::Startup)
            .count()
    );
    line!(
        "HTTP edges are configured endpoints, not observed runtime calls. Startup edges are depends_on declarations."
    );
    line!(
        "Supported static input coverage complete: {}",
        topology.complete
    );
    for service in &topology.services {
        line!(
            "service {}{}",
            one_line(&service.id),
            service
                .build_context
                .as_ref()
                .map(|context| format!(" (local context: {})", one_line(context)))
                .unwrap_or_default()
        );
    }
    for edge in &topology.dependencies {
        let kind = kind_label(edge.kind);
        line!("{kind}: {} -> {}", one_line(&edge.from), one_line(&edge.to));
        for evidence in &edge.evidence {
            line!(
                "  {}{} {}: {}",
                one_line(&evidence.file),
                evidence
                    .line
                    .map(|line| format!(":{line}"))
                    .unwrap_or_default(),
                one_line(&evidence.pointer),
                evidence.description
            );
        }
    }
    for cycle in &topology.cycles {
        // These are SCC members, not a fabricated ordered cycle path.
        let kind = kind_label(cycle.kind);
        line!("{kind} cyclic group: {}", joined(&cycle.nodes));
    }
    print_datastores_and_search(topology);
    for diagnostic in &topology.diagnostics {
        line!(
            "coverage: {}{}: {}",
            one_line(&diagnostic.file),
            diagnostic
                .service
                .as_ref()
                .map(|service| format!(" [{}]", one_line(service)))
                .unwrap_or_default(),
            diagnostic.message
        );
    }
}

fn kind_label(kind: ServiceDependencyKind) -> &'static str {
    match kind {
        ServiceDependencyKind::ConfiguredHttp => "configured HTTP",
        ServiceDependencyKind::Startup => "startup",
        ServiceDependencyKind::HttpCall => "HTTP client",
        ServiceDependencyKind::GrpcCall => "gRPC client",
        ServiceDependencyKind::Event => "event flow (inferred)",
        ServiceDependencyKind::ConfiguredReference => "configured reference",
    }
}

/// Datastores, then Elasticsearch and ODCS data-contract lines; informational, never a gate.
fn print_datastores_and_search(topology: &svelo_engine::core::ServiceTopology) {
    print_datastores(&topology.datastores);
    for line in elasticsearch_lines(&topology.elasticsearch) {
        line!("{line}");
    }
    for line in data_contract_lines(&topology.data_contracts) {
        line!("{line}");
    }
    for line in semantic_model_lines(&topology.semantic_models) {
        line!("{line}");
    }
    for line in trust_boundary_lines(&topology.trust_boundaries) {
        line!("{line}");
    }
}

/// Datastore usages and shared datastores; informational, never a gate.
fn print_datastores(datastores: &ServiceDatastores) {
    if datastores.nodes.is_empty() {
        return;
    }
    line!(
        "Datastores: {} · usages: {}",
        datastores.nodes.len(),
        datastores.usages.len()
    );
    for node in &datastores.nodes {
        line!(
            "datastore [{}] {}",
            one_line(node.engine.as_deref().unwrap_or("unknown")),
            one_line(&node.id)
        );
    }
    for usage in &datastores.usages {
        line!(
            "datastore usage: {} -> {}{}",
            one_line(&usage.service),
            one_line(&usage.datastore),
            usage
                .database
                .as_ref()
                .map(|name| format!(" (database {})", one_line(name)))
                .unwrap_or_default()
        );
        for evidence in &usage.evidence {
            line!(
                "  {} {}: {}",
                one_line(&evidence.file),
                one_line(&evidence.pointer),
                evidence.description
            );
        }
    }
    for line in table_lines(datastores) {
        line!("{line}");
    }
    for shared in &datastores.shared {
        match shared.scope {
            SharedDatastoreScope::Database => line!(
                "shared database{}: {} database {}: {}",
                if shared.disjoint_tables {
                    " (disjoint tables)"
                } else {
                    ""
                },
                one_line(&shared.datastore),
                one_line(shared.database.as_deref().unwrap_or("?")),
                joined(&shared.services)
            ),
            SharedDatastoreScope::Table => line!(
                "shared table: {} database {}, tables {}: {}{}",
                one_line(&shared.datastore),
                one_line(shared.database.as_deref().unwrap_or("?")),
                joined(&shared.tables),
                joined(&shared.services),
                writers_suffix(shared)
            ),
            SharedDatastoreScope::Server => line!(
                "shared server only (database names differ or are unknown): {}: {}",
                one_line(&shared.datastore),
                joined(&shared.services)
            ),
        }
    }
    line!("{}", datastores.note);
}

/// ` (writers: orders by a, b; items by c)`; empty when nobody writes a shared table.
fn writers_suffix(shared: &SharedDatastore) -> String {
    if shared.writers.is_empty() {
        return String::new();
    }
    let list: Vec<String> = shared
        .writers
        .iter()
        .map(|w| format!("{} by {}", one_line(&w.table), joined(&w.services)))
        .collect();
    format!(" (writers: {})", list.join("; "))
}

/// Object names listed per service before "… and N more".
const OBJECT_NAMES_SHOWN: usize = 20;

fn qualified(schema: Option<&str>, name: &str) -> String {
    let name = one_line(name);
    schema.map_or_else(|| name.to_string(), |s| format!("{}.{name}", one_line(s)))
}

/// Repository strings joined with `, `, each on one line.
fn joined(items: &[String]) -> String {
    items
        .iter()
        .map(|i| one_line(i))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `a.b → c.d`; composite keys as `t(a, b) → u(c, d)`.
fn foreign_key_line(table: &ServiceTable, fk: &TableForeignKey) -> String {
    let from = qualified(table.schema.as_deref(), &table.name);
    let to = qualified(fk.referred_schema.as_deref(), &fk.referred_table);
    if let ([a], [b]) = (fk.columns.as_slice(), fk.referred_columns.as_slice()) {
        format!("{from}.{} → {to}.{}", one_line(a), one_line(b))
    } else {
        format!(
            "{from}({}) → {to}({})",
            joined(&fk.columns),
            joined(&fk.referred_columns)
        )
    }
}

fn kind_name(kind: DbObjectKind, n: usize) -> &'static str {
    match (kind, n == 1) {
        (DbObjectKind::View, true) => "view",
        (DbObjectKind::View, false) => "views",
        (DbObjectKind::Index, true) => "index",
        (DbObjectKind::Index, false) => "indexes",
        (DbObjectKind::Procedure, true) => "procedure",
        (DbObjectKind::Procedure, false) => "procedures",
        (DbObjectKind::Function, true) => "function",
        (DbObjectKind::Function, false) => "functions",
        (DbObjectKind::Trigger, true) => "trigger",
        (DbObjectKind::Trigger, false) => "triggers",
    }
}

/// Object counts per service by kind, then the first names with their tables.
fn object_lines(datastores: &ServiceDatastores) -> Vec<String> {
    let mut lines = Vec::new();
    let mut objects: BTreeMap<&str, Vec<&DbObject>> = BTreeMap::new();
    for object in &datastores.objects {
        objects.entry(&object.service).or_default().push(object);
    }
    for (service, list) in objects {
        let mut counts: BTreeMap<DbObjectKind, usize> = BTreeMap::new();
        for o in &list {
            *counts.entry(o.kind).or_default() += 1;
        }
        let counts: Vec<String> = counts
            .iter()
            .map(|(k, n)| format!("{n} {}", kind_name(*k, *n)))
            .collect();
        lines.push(format!(
            "objects of {}: {}",
            one_line(service),
            counts.join(", ")
        ));
        for o in list.iter().take(OBJECT_NAMES_SHOWN) {
            let tables = if o.tables.is_empty() {
                String::new()
            } else {
                format!(" (tables: {})", joined(&o.tables))
            };
            let kind = kind_name(o.kind, 1);
            lines.push(format!(
                "  {kind} {}{tables}",
                qualified(o.schema.as_deref(), &o.name)
            ));
        }
        if list.len() > OBJECT_NAMES_SHOWN {
            lines.push(format!("  … and {} more", list.len() - OBJECT_NAMES_SHOWN));
        }
    }
    lines
}

/// Tables, foreign keys and SQL objects per service. Names come from
/// repository files; `outln!` neutralises control characters on a terminal.
fn table_lines(datastores: &ServiceDatastores) -> Vec<String> {
    let mut lines = Vec::new();
    let mut tables: BTreeMap<&str, Vec<&ServiceTable>> = BTreeMap::new();
    for table in &datastores.tables {
        tables.entry(&table.service).or_default().push(table);
    }
    for (service, list) in &tables {
        let names: Vec<String> = list
            .iter()
            .map(|t| {
                let name = qualified(t.schema.as_deref(), &t.name);
                match t.columns.len() {
                    0 => name,
                    1 => format!("{name} (1 column)"),
                    n => format!("{name} ({n} columns)"),
                }
            })
            .collect();
        let service = one_line(service);
        lines.push(format!("tables of {service}: {}", names.join(", ")));
        for t in list {
            for fk in &t.foreign_keys {
                lines.push(format!(
                    "foreign key of {service}: {}",
                    foreign_key_line(t, fk)
                ));
            }
        }
    }
    lines.extend(object_lines(datastores));
    lines.extend(access_lines(datastores));
    lines
}

/// `accesses of <service>: <schema.>table (read|write), …`, the first names only.
fn access_lines(datastores: &ServiceDatastores) -> Vec<String> {
    let mut by_service: BTreeMap<&str, Vec<&TableAccess>> = BTreeMap::new();
    for access in &datastores.accesses {
        by_service.entry(&access.service).or_default().push(access);
    }
    let mut lines = Vec::new();
    for (service, list) in by_service {
        let names: Vec<String> = list
            .iter()
            .take(OBJECT_NAMES_SHOWN)
            .map(|a| {
                let mode = if a.mode == AccessMode::Write {
                    "write"
                } else {
                    "read"
                };
                format!("{} ({mode})", qualified(a.schema.as_deref(), &a.table))
            })
            .collect();
        lines.push(format!(
            "accesses of {}: {}",
            one_line(service),
            names.join(", ")
        ));
        if list.len() > OBJECT_NAMES_SHOWN {
            lines.push(format!("  … and {} more", list.len() - OBJECT_NAMES_SHOWN));
        }
    }
    lines
}

fn print_projects(topology: &svelo_engine::core::ServiceTopology) {
    line!("Projects: {}", topology.projects.len());
    for project in &topology.projects {
        line!(
            "project [{}] {} · {} · {}{}",
            one_line(&project.kind),
            one_line(&project.name),
            one_line(&project.path),
            one_line(&project.manifest),
            project
                .runtime
                .as_ref()
                .map(|runtime| format!(" · {}", one_line(runtime)))
                .unwrap_or_default()
        );
    }
}

/// Elasticsearch artifacts, index usages and findings; nothing for an empty model.
fn semantic_model_lines(report: &svelo_engine::core::SemanticModelReport) -> Vec<String> {
    if report.is_empty() {
        return Vec::new();
    }
    let mut out = vec![format!(
        "Semantic models (Apache Ossie): {} · findings: {}",
        report.models.len(),
        report.findings.len()
    )];
    for m in &report.models {
        out.push(format!(
            "semantic_model {} ({}) · datasets: {} · relationships: {} · metrics: {} ({}:{})",
            one_line(&m.name),
            one_line(&m.version),
            m.datasets.len(),
            m.relationships.len(),
            m.metrics.len(),
            one_line(&m.file),
            m.line
        ));
    }
    for f in &report.findings {
        out.push(format!(
            "semantic_model finding {}: {} — {}",
            one_line(&f.kind),
            one_line(&f.subject),
            one_line(&f.message)
        ));
    }
    out
}

fn data_contract_lines(report: &svelo_engine::core::DataContractReport) -> Vec<String> {
    if report.is_empty() {
        return Vec::new();
    }
    let mut out = vec![format!(
        "Data contracts (ODCS): {} · findings: {}",
        report.contracts.len(),
        report.findings.len()
    )];
    for c in &report.contracts {
        let status = if c.status.is_empty() {
            "active"
        } else {
            &c.status
        };
        let owner = c
            .team
            .as_ref()
            .and_then(|t| t.name.as_deref())
            .or(c.service.as_deref())
            .unwrap_or("unowned");
        out.push(format!(
            "data_contract [{}] {} ({}) · owner: {} · objects: {} ({}:{})",
            one_line(status),
            one_line(&c.name),
            one_line(&c.api_version),
            one_line(owner),
            c.objects.len(),
            one_line(&c.file),
            c.line
        ));
    }
    for f in &report.findings {
        out.push(format!(
            "data_contract finding {}: {} — {}",
            one_line(&f.kind),
            one_line(&f.subject),
            one_line(&f.message)
        ));
    }
    out
}

fn elasticsearch_lines(model: &svelo_engine::core::ElasticsearchModel) -> Vec<String> {
    let header =
        (!model.projects.is_empty()).then(|| format!("project set: {}", joined(&model.projects)));
    let artifacts = model.artifacts.iter().map(|a| {
        let origin = if a.origins.is_empty() {
            String::new()
        } else {
            format!(" [from {}]", joined(&a.origins))
        };
        let flavor = if a.flavor.is_empty() {
            String::new()
        } else {
            format!(" ({})", one_line(&a.flavor))
        };
        format!(
            "elasticsearch {}: {} ({}){flavor}{origin}",
            one_line(&a.kind),
            one_line(a.name.as_deref().unwrap_or("-")),
            one_line(&a.address)
        )
    });
    let usages = model.usages.iter().map(|u| {
        format!(
            "index use of {}: {} ({})",
            one_line(&u.service),
            one_line(&u.index),
            one_line(&u.access)
        )
    });
    let findings = model.findings.iter().map(|f| {
        format!(
            "elasticsearch finding {}: {} [{}]",
            one_line(&f.kind),
            one_line(&f.subject),
            joined(&f.services)
        )
    });
    header
        .into_iter()
        .chain(artifacts)
        .chain(usages)
        .chain(findings)
        .collect()
}

fn trust_boundary_lines(model: &svelo_engine::core::TrustBoundaryModel) -> Vec<String> {
    if model.is_empty() {
        return Vec::new();
    }
    let s = &model.summary;
    let zone_parts: Vec<String> = s
        .zone_counts
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    let mut lines = vec![format!(
        "Trust boundaries: zones={} ({}) · public_datastores={} · classifications: declared={}, heuristic_candidate={} · lineage_paths={} · findings: declared={}, heuristic_candidate={}",
        model.zones.len(),
        zone_parts.join(", "),
        s.public_datastores,
        s.declared_classifications,
        s.heuristic_classifications,
        s.lineage_paths,
        s.declared_findings,
        s.heuristic_findings
    )];
    for z in &model.zones {
        let exp = z
            .datastore_exposure
            .map(|e| format!(" [exposure: {}]", e.as_str()))
            .unwrap_or_default();
        lines.push(format!(
            "trust zone [{}]{exp}: {}",
            z.zone.as_str(),
            one_line(&z.service)
        ));
    }
    for f in &model.findings {
        lines.push(format!(
            "trust boundary finding [{} / {}] {}: {} — {}",
            f.severity,
            f.evidence_level.as_str(),
            one_line(&f.rule),
            one_line(&f.subject),
            one_line(&f.message)
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_engine::core::{ElasticsearchModel, SearchArtifact, SearchFinding, SearchIndexUsage};

    #[test]
    fn table_lines_survive_terminal_escaping_of_repository_names() {
        let table = serde_json::from_value(serde_json::json!({"service":"s","name":"t\u{1b}[2J",
            "columns":[{"name":"a","data_type":"int","nullable":true}],"evidence":[]}))
        .unwrap();
        let object = serde_json::from_value(serde_json::json!({"service":"s","kind":"view",
            "name":"v\u{1b}]0;x","evidence":[]}))
        .unwrap();
        let mut d: ServiceDatastores = serde_json::from_value(serde_json::json!(
            {"nodes":[],"usages":[],"shared":[],"note":""}))
        .unwrap();
        d.tables.push(table);
        d.objects.push(object);
        let text = crate::output::terminal_safe(&table_lines(&d).join("\n"));
        assert!(!text.contains('\u{1b}'), "{text}");
        assert!(
            text.contains("t\\u{1b}[2J (1 column)") && text.contains("v\\u{1b}]0;x"),
            "{text}"
        );
    }

    #[test]
    fn access_lines_survive_terminal_escaping_of_repository_names() {
        let access = serde_json::from_value(serde_json::json!({"service":"s","table":"t\u{1b}[2J",
            "schema":"x\u{1b}]0;y","mode":"write","evidence":[]}))
        .unwrap();
        let mut d: ServiceDatastores = serde_json::from_value(serde_json::json!(
            {"nodes":[],"usages":[],"shared":[],"note":""}))
        .unwrap();
        d.accesses.push(access);
        let text = crate::output::terminal_safe(&access_lines(&d).join("\n"));
        assert!(!text.contains('\u{1b}'), "{text}");
        assert!(text.contains("x\\u{1b}]0;y.t\\u{1b}[2J (write)"), "{text}");
    }

    #[test]
    fn elasticsearch_lines_cover_artifacts_usages_findings() {
        assert!(elasticsearch_lines(&ElasticsearchModel::default()).is_empty());
        let model = ElasticsearchModel {
            artifacts: vec![SearchArtifact {
                flavor: String::new(),
                kind: "index_template".into(),
                name: Some("t1".into()),
                address: "es_index_template.t1".into(),
                scope: "infra".into(),
                patterns: vec![],
                references: vec![],
                evidence: vec![],
                origins: vec![],
                detail: None,
            }],
            usages: vec![SearchIndexUsage {
                service: "api".into(),
                index: "logs-a".into(),
                access: "write".into(),
                evidence: vec![],
            }],
            findings: vec![SearchFinding {
                kind: "undeclared_index".into(),
                subject: "logs-a".into(),
                services: vec!["api".into(), "web".into()],
                evidence: vec![],
            }],
            projects: vec![],
        };
        assert_eq!(
            elasticsearch_lines(&model),
            [
                "elasticsearch index_template: t1 (es_index_template.t1)",
                "index use of api: logs-a (write)",
                "elasticsearch finding undeclared_index: logs-a [api, web]",
            ]
        );
    }

    #[test]
    fn trust_boundary_lines_empty_when_absent_and_sanitized_when_present() {
        use svelo_engine::core::{
            BoundaryFinding, ClassificationEvidenceLevel, DatastoreExposure, ServiceTrustZone,
            TrustBoundaryModel, TrustZone,
        };
        assert!(trust_boundary_lines(&TrustBoundaryModel::default()).is_empty());
        let mut model = TrustBoundaryModel {
            zones: vec![ServiceTrustZone {
                service: "db\nprod".into(),
                zone: TrustZone::Datastore,
                datastore_exposure: Some(DatastoreExposure::Public),
                ..Default::default()
            }],
            findings: vec![BoundaryFinding {
                id: "trust-boundary:public_datastore_exposure:db".into(),
                rule: "public_datastore_exposure".into(),
                severity: "critical".into(),
                evidence_level: ClassificationEvidenceLevel::Declared,
                subject: "db".into(),
                message: "exposed".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        model.recompute_summary();
        let lines = trust_boundary_lines(&model);
        assert!(lines[0].starts_with("Trust boundaries:"));
        assert!(lines.iter().all(|l| !l.contains('\n')));
        assert!(
            lines
                .iter()
                .any(|l| l.contains("public_datastore_exposure"))
        );
    }
}
