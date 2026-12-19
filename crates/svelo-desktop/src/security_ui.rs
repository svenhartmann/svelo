//! Security tab: the dependency scan view. It reads the saved
//! `.svelo/security.json` through `svelo_engine::read_security`, as
//! `svelo security --cached` does; it never starts Trivy or network work.
//!
//! All tab state is one [`SecurityState`], built by [`build_from`] and shown by
//! [`push`] as one `SecurityModel` value.

mod boundaries;
mod config;
pub(crate) mod snapshot;

use std::path::Path;

use slint::{ComponentHandle, Model, ModelRc, SharedString};
use svelo_engine::core::Config;
use svelo_engine::core::display::one_line;
use svelo_engine::{SecurityFinding, SecurityReport};

use crate::context::Loaded;
use crate::deferred::{Coalesce, TYPING};
use crate::documents;
use crate::format::UNKNOWN;
use crate::kpi;
use crate::model_sync::{sync_rows, sync_rows_with};
use crate::status::Status;
use crate::tab_support::{self, Actions, TabState, Texts, index, model as rows};
use crate::ui::{AppWindow, SecurityData, SecurityFindingItem, SecurityLine, SecurityModel};
use snapshot::{SEVERITIES, safe_url};

/// Findings per page (`securityUi.limit`).
const PAGE: usize = 100;

/// The saved scan, the scan command for this root and the list filters.
pub struct SecurityState {
    report: SecurityReport,
    command: String,
    query: String,
    /// 0 all, else 1 + position in [`SEVERITIES`].
    severity: usize,
    limit: usize,
}

/// Read the saved scan. `data.run.graph.root` is the root the web viewer
/// reads and puts into its scan command.
fn build_from(root: &Path, config: &Config) -> SecurityState {
    SecurityState {
        report: svelo_engine::read_security(root, config),
        command: snapshot::scan_command(&root.to_string_lossy()),
        query: String::new(),
        severity: 0,
        limit: PAGE,
    }
}

/// Register the tab's callbacks once at start-up.
pub fn wire(ui: &AppWindow) {
    let d = ui.global::<SecurityData>();
    let a = Actions::<SecurityState>::new(ui);
    let query = a.on(|s, _, q: SharedString| {
        s.query = q.into();
        s.limit = PAGE;
    });
    d.on_set_query(Coalesce::debounce(TYPING, query).callback());
    d.on_set_severity(a.on(|s, _, i: i32| {
        s.severity = index(i).unwrap_or(0).min(SEVERITIES.len());
        s.limit = PAGE;
    }));
    d.on_load_more(a.on0(|s, _| s.limit += PAGE));
    d.on_open_url(|url| {
        if let Some(url) = safe_url(Some(url.as_str())) {
            let url = url.to_string();
            std::thread::spawn(move || crate::web::open_in_browser(&url));
        }
    });
}

/// The active document's saved scan and the list filters (search, the
/// web's severity value), for the export.
pub fn export_state() -> Option<(SecurityReport, String, &'static str)> {
    documents::with_active_state(|s: &mut SecurityState| {
        let severity = s
            .severity
            .checked_sub(1)
            .and_then(|i| SEVERITIES.get(i).copied())
            .unwrap_or("all");
        (s.report.clone(), s.query.clone(), severity)
    })
}

impl TabState for SecurityState {
    fn push(&mut self, ui: &AppWindow) {
        push(ui, self);
    }

    fn pending(ui: &AppWindow, error: Option<&str>) {
        let model = match error {
            None => SecurityModel::default(),
            Some(e) => SecurityModel {
                loaded: true,
                status: "error".into(),
                diagnostics: rows([line(e.to_string(), -1)]),
                ..Default::default()
            },
        };
        ui.global::<SecurityData>().set_model(model);
    }
}

/// Show the active document's tab. The dependency files are hashed once
/// per document, on a worker thread.
pub fn show(ui: &AppWindow, data: &Loaded) {
    tab_support::show_async(ui, || {
        let (root, config) = (
            std::path::PathBuf::from(&data.run.graph.root),
            data.run.config.clone(),
        );
        move || build_from(&root, &config)
    });
}

/// Show the state in the window, in the models the view already shows.
pub fn push(ui: &AppWindow, s: &SecurityState) {
    let d = ui.global::<SecurityData>();
    let mut m = model(s, &Texts::of(ui));
    keep(&d.get_model(), &mut m);
    d.set_model(m);
}

fn model(s: &SecurityState, texts: &Texts) -> SecurityModel {
    let r = &s.report;
    let counts = snapshot::counts(r);
    let available = snapshot::available(r, &counts);
    // Without a scan nothing is known, not even zero packages.
    let scanned = r.status != "not_scanned";
    let known = |ok: bool, n: usize| ok.then_some(n);
    let metrics = [
        kpi::SECURITY_SCANNED.item(texts, known(scanned, counts.packages_scanned)),
        kpi::SECURITY_AFFECTED.item(texts, known(available, counts.affected_packages)),
        kpi::SECURITY_FINDINGS.item(texts, known(available, counts.findings)),
        kpi::SECURITY_TARGETS.item(texts, known(scanned, counts.targets)),
    ];
    let shown_if = |ok: bool, n: usize| {
        if ok {
            texts.locale().count(n)
        } else {
            UNKNOWN.into()
        }
    };
    let status = Status::of(&r.status);
    let findings = snapshot::filtered(r, &s.query, s.severity);
    let page: Vec<_> = findings.iter().take(s.limit).map(|f| finding(f)).collect();
    SecurityModel {
        loaded: true,
        status: r.status.as_str().into(),
        status_slot: status.slot(),
        status_label: status.line(texts, "Scan").into(),
        metrics: rows(metrics),
        severities: strings(counts.by_severity.map(|n| shown_if(available, n))),
        scanner: match &r.scanner_version {
            Some(v) => format!("{} {}", one_line(&r.scanner), one_line(v)),
            None => one_line(&r.scanner).into_owned(),
        }
        .into(),
        scanned_at: r
            .scanned_at
            .as_deref()
            .map(one_line)
            .unwrap_or_default()
            .as_ref()
            .into(),
        database_updated_at: r
            .database_updated_at
            .as_deref()
            .map(one_line)
            .unwrap_or_default()
            .as_ref()
            .into(),
        command: s.command.as_str().into(),
        targets: rows(
            r.targets
                .iter()
                .map(|t| line(format!("{} · {}", t.path, t.ecosystem), t.packages as i32)),
        ),
        diagnostics: rows(r.diagnostics.iter().map(|d| line(d.clone(), -1))),
        configuration: rows(config::lines(r)),
        trust_summary: boundaries::summary(r).into(),
        boundary_findings: rows(boundaries::items(r)),
        query: s.query.as_str().into(),
        severity: s.severity as i32,
        shown: page.len() as i32,
        matching: findings.len() as i32,
        total: counts.findings as i32,
        more: findings.len() > s.limit,
        empty: snapshot::empty(r, &counts, findings.len()) as i32,
        findings: rows(page),
    }
}

/// `new` takes over the list models of `old`, synced to its contents, so
/// a filter change redraws only the finding cards that changed.
fn keep(old: &SecurityModel, new: &mut SecurityModel) {
    new.metrics = sync_rows(&old.metrics, new.metrics.iter());
    new.severities = sync_rows(&old.severities, new.severities.iter());
    new.targets = sync_rows(&old.targets, new.targets.iter());
    new.diagnostics = sync_rows(&old.diagnostics, new.diagnostics.iter());
    new.configuration = sync_rows(&old.configuration, new.configuration.iter());
    new.boundary_findings = sync_rows(&old.boundary_findings, new.boundary_findings.iter());
    new.findings = sync_rows_with(&old.findings, new.findings.iter(), |o, n| {
        n.targets = sync_rows(&o.targets, n.targets.iter());
    });
}

fn finding(f: &SecurityFinding) -> SecurityFindingItem {
    SecurityFindingItem {
        severity: SEVERITIES[snapshot::severity_rank(&f.severity)].into(),
        package: one_line(&f.package).as_ref().into(),
        id: one_line(&f.id).as_ref().into(),
        title: one_line(&f.title).as_ref().into(),
        ecosystem: one_line(&f.ecosystem).as_ref().into(),
        installed: one_line(&f.installed_version).as_ref().into(),
        fixed: f
            .fixed_version
            .as_deref()
            .map(one_line)
            .unwrap_or_default()
            .as_ref()
            .into(),
        url: safe_url(f.url.as_deref()).unwrap_or_default().into(),
        targets: rows(f.targets.iter().map(|t| line(t.clone(), -1))),
    }
}

fn line(text: String, packages: i32) -> SecurityLine {
    SecurityLine {
        text: one_line(&text).as_ref().into(),
        packages,
    }
}

fn strings<const N: usize>(items: [String; N]) -> ModelRc<SharedString> {
    rows(items.into_iter().map(SharedString::from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapshot::tests::{finding as row, report};

    fn temp_project(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "svelo-desktop-security-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp project");
        std::fs::write(
            dir.join("Cargo.lock"),
            "version = 4\n[[package]]\nname = 'demo-dep'\nversion = '1.0.0'\n",
        )
        .expect("lockfile");
        dir
    }

    fn config(root: &Path) -> Config {
        svelo_engine::load_config(None, root)
            .expect("default config")
            .config
    }

    fn state(report: SecurityReport) -> SecurityState {
        SecurityState {
            report,
            command: snapshot::scan_command("/p"),
            query: String::new(),
            severity: 0,
            limit: PAGE,
        }
    }

    /// Without a saved scan the tab shows the web's empty state.
    #[test]
    fn missing_snapshot_is_not_scanned() {
        let root = temp_project("missing");
        let m = model(&build_from(&root, &config(&root)), &Texts::default());
        assert_eq!(m.status, "not_scanned");
        let metrics: Vec<_> = m.metrics.iter().map(|k| k.value.to_string()).collect();
        assert_eq!(metrics, ["—", "—", "—", "—"], "unknown, not 0");
        assert_eq!(m.status_label, "Scan: not imported");
        assert!(m.severities.iter().all(|s| s == "—"));
        assert_eq!((m.shown, m.matching, m.total), (0, 0, 0));
        assert_eq!(m.empty, snapshot::Empty::NotScanned as i32);
        assert_eq!(m.scanner, "trivy");
        assert_eq!(m.diagnostics.row_count(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    /// A saved scan whose fingerprint matches the dependency files is
    /// "ready" and shows its findings, read through the engine.
    #[test]
    fn saved_snapshot_is_read_through_the_engine() {
        let root = temp_project("saved");
        let config = config(&root);
        let fingerprint = svelo_engine::security_fingerprint(&root, &config).expect("hash");
        std::fs::create_dir_all(root.join(".svelo")).expect("dir");
        std::fs::write(
            root.join(".svelo/security.json"),
            format!(
                r#"{{"schema_version":1,"status":"ready","scanner":"trivy","scanner_version":"0.76.0","scanned_at":"2026-10-27T09:00:00Z","database_updated_at":null,"fingerprint":"{fingerprint}","packages_scanned":1,"targets":[{{"path":"Cargo.lock","ecosystem":"cargo","packages":1}}],"findings":[{{"id":"CVE-2026-11111","package":"demo-dep","installed_version":"1.0.0","fixed_version":"1.0.1","ecosystem":"cargo","severity":"high","title":"Synthetic test advisory","url":"https://example.invalid/a","targets":["Cargo.lock"]}}],"diagnostics":[]}}"#
            ),
        )
        .expect("snapshot");
        let s = build_from(&root, &config);
        let m = model(&s, &Texts::default());
        assert_eq!(m.status, "ready");
        let metrics: Vec<_> = m.metrics.iter().map(|k| k.value.to_string()).collect();
        assert_eq!(metrics, ["1", "1", "1", "1"]);
        assert_eq!(
            m.metrics.row_data(0).expect("kpi").label,
            "Packages scanned"
        );
        assert_eq!((m.status_slot, m.status_label.as_str()), (0, "Scan: ready"));
        let sev: Vec<_> = m.severities.iter().map(|s| s.to_string()).collect();
        assert_eq!(sev, ["0", "1", "0", "0", "0"]);
        assert_eq!(m.scanner, "trivy 0.76.0");
        assert_eq!(m.database_updated_at, "");
        assert_eq!(
            m.targets.row_data(0).expect("target").text,
            "Cargo.lock · cargo"
        );
        let f = m.findings.row_data(0).expect("finding");
        assert_eq!(
            (f.id.as_str(), f.fixed.as_str()),
            ("CVE-2026-11111", "1.0.1")
        );
        assert_eq!(m.empty, 0);
        assert!(s.command.starts_with("svelo security -- '"));
        let _ = std::fs::remove_dir_all(root);
    }

    /// A filter change keeps the shown models and leaves them equal to a
    /// fresh build of the new state.
    #[test]
    fn a_push_keeps_the_shown_models() {
        let findings = (0..30)
            .map(|i| {
                let severity = ["high", "low"][i % 2];
                row(&format!("CVE-{i:03}"), "pkg", "1.0.0", severity)
            })
            .collect();
        let mut s = state(report("stale", findings));
        let old = model(&s, &Texts::default());
        s.severity = 2;
        let mut new = model(&s, &Texts::default());
        let fresh = model(&s, &Texts::default());
        keep(&old, &mut new);
        assert_eq!(new.findings, old.findings, "the same findings model");
        assert_eq!(new.metrics, old.metrics);
        assert_eq!(new.severities, old.severities);
        assert_eq!(new.targets, old.targets);
        assert_eq!(new.diagnostics, old.diagnostics);
        let ids = |m: &SecurityModel| m.findings.iter().map(|f| f.id).collect::<Vec<_>>();
        assert_eq!(ids(&new), ids(&fresh));
        assert_eq!(new.findings.row_count(), 15);
        let first = new.findings.row_data(0).expect("finding");
        assert_eq!(
            first.targets,
            old.findings.row_data(0).expect("old").targets
        );
    }

    /// 250 findings page by 100, as "Load more findings"; filters reset paging
    /// in `wire`, and a filter without matches says so.
    #[test]
    fn findings_page_and_filter() {
        let findings = (0..250)
            .map(|i| row(&format!("CVE-{i:03}"), "pkg", "1.0.0", "medium"))
            .collect();
        let mut s = state(report("stale", findings));
        let m = model(&s, &Texts::default());
        assert_eq!(
            (m.shown, m.matching, m.total, m.more),
            (100, 250, 250, true)
        );
        s.limit += PAGE * 2;
        let m = model(&s, &Texts::default());
        assert_eq!((m.shown, m.more), (250, false));
        s.severity = 2;
        let m = model(&s, &Texts::default());
        assert_eq!((m.shown, m.matching, m.total), (0, 0, 250));
        assert_eq!(m.empty, snapshot::Empty::Filtered as i32);
        s.severity = 3;
        s.query = "cve-24".into();
        assert_eq!(model(&s, &Texts::default()).matching, 10);
    }

    /// The whole model carries the configuration section, also without a scan.
    #[test]
    fn configuration_section_follows_the_list() {
        let item = serde_json::from_value(serde_json::json!({"rule":"hardcoded-connection-credentials","severity":"high","file":"db.py","line":2,"key":"userinfo","engine":null})).expect("finding");
        let mut r = report("not_scanned", Vec::new());
        r.configuration = vec![item];
        let m = model(&state(r), &Texts::default());
        assert_eq!(m.status, "not_scanned");
        assert_eq!(m.configuration.row_count(), 1);
        let m = model(&state(report("not_scanned", Vec::new())), &Texts::default());
        assert_eq!(m.configuration.row_count(), 0);
        assert_eq!(m.boundary_findings.row_count(), 0);
        assert_eq!(m.trust_summary, "");
    }

    #[test]
    fn boundary_section_is_populated_even_without_dependency_scan() {
        use svelo_engine::core::{
            BoundaryFinding, ClassificationEvidenceLevel, TrustBoundarySummary,
        };
        let mut r = report("not_scanned", Vec::new());
        r.trust_summary = Some(TrustBoundarySummary {
            public_datastores: 1,
            ..Default::default()
        });
        r.boundary_findings = vec![BoundaryFinding {
            id: "trust-boundary:public_datastore_exposure:db".into(),
            rule: "public_datastore_exposure".into(),
            severity: "high".into(),
            evidence_level: ClassificationEvidenceLevel::Declared,
            subject: "db".into(),
            message: "Datastore exposed".into(),
            caveat: None,
            services: vec!["db".into()],
            lineage: Vec::new(),
            evidence: Vec::new(),
        }];
        let m = model(&state(r), &Texts::default());
        assert_eq!(m.status, "not_scanned");
        assert_eq!(m.boundary_findings.row_count(), 1);
        assert!(m.trust_summary.contains("public datastores=1"));
    }

    #[test]
    fn hostile_scan_strings_stay_on_one_line() {
        let mut f = row("CVE-1\n2", "pkg\u{202e}rev", "1.0\n0", "high");
        f.title = "line1\nline2".into();
        f.ecosystem = "npm\r\nx".into();
        f.fixed_version = Some("2.0\u{1b}[31m".into());
        f.targets = vec!["a\nb/package-lock.json".into()];
        let mut r = report("stale", vec![f]);
        r.scanner = "trivy\nx".into();
        r.scanner_version = Some("0.50\u{202e}1".into());
        r.scanned_at = Some("2026-01-01\nT00:00".into());
        r.database_updated_at = Some("2026-01-01\rT00:00".into());
        r.diagnostics = vec!["warn\nforged".into()];
        r.targets = vec![
            serde_json::from_value(
                serde_json::json!({"path":"a\nb.lock","ecosystem":"npm\rc","packages":1}),
            )
            .expect("target"),
        ];
        let m = model(&state(r), &Texts::default());
        let item = m.findings.row_data(0).expect("finding");
        for s in [
            m.scanner.as_str(),
            m.scanned_at.as_str(),
            m.database_updated_at.as_str(),
            item.package.as_str(),
            item.id.as_str(),
            item.title.as_str(),
            item.ecosystem.as_str(),
            item.installed.as_str(),
            item.fixed.as_str(),
        ] {
            assert!(
                !s.contains(['\n', '\r', '\u{1b}', '\u{202e}']),
                "raw: {s:?}"
            );
        }
        assert_eq!(m.diagnostics.row_data(0).unwrap().text, r"warn\u{a}forged");
        assert_eq!(
            m.targets.row_data(0).unwrap().text,
            r"a\u{a}b.lock · npm\u{d}c"
        );
        assert_eq!(
            item.targets.row_data(0).unwrap().text,
            r"a\u{a}b/package-lock.json"
        );
    }
}
