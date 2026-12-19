use std::path::PathBuf;

use svelo_core::{
    CallAnalysis, CallAnalyzer, CallClass, CallMethod, Config, SveloError, SymbolExposure,
};

use crate::dead_code::{analyze_dead_code, analyze_dead_code_with_calls};

fn fixture_root(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

#[test]
fn fixture_dead_code_screens_python_app_with_routes_events_overrides_and_entry_points() {
    let root = fixture_root("fixtures/deep-analysis/dead-code/python-app");
    let mut config = Config::default();
    config.review.entry_points.push("cli_entry.py".into());

    let report = analyze_dead_code(&root, &config).expect("dead-code report");

    let internal_names: Vec<&str> = report
        .internal_unreferenced
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    let exported_names: Vec<&str> = report
        .exported_unreferenced
        .iter()
        .map(|s| s.name.as_str())
        .collect();

    // Unreferenced internal helpers and internal class are reported.
    for expected in [
        "_orphan_format",
        "_UnusedInternalCache",
        "_purge",
        "_dead_route_helper",
        "_dead_event_helper",
    ] {
        assert!(
            internal_names.contains(&expected),
            "expected internal unreferenced {expected:?}, got {internal_names:?}"
        );
    }

    // Referenced helpers, constructors, overrides, routes, events, main, entry points, tests excluded.
    for excluded in [
        "_used_format",
        "_active_helper",
        "ConsoleGreeter",
        "Greeter",
        "greet",
        "__init__",
        "list_orders",
        "OrderPaidHandler",
        "handle",
        "main",
        "configured_entry_fn",
        "test_greeter",
    ] {
        assert!(
            !internal_names.contains(&excluded),
            "{excluded:?} should not be in internal_unreferenced: {internal_names:?}"
        );
    }

    // Unreferenced public/exported symbols are separated into exported_unreferenced.
    for expected in ["ExportedUtility", "public_api", "exported_standalone"] {
        assert!(
            exported_names.contains(&expected),
            "expected exported unreferenced {expected:?}, got {exported_names:?}"
        );
    }
    for excluded in [
        "list_orders",
        "OrderPaidHandler",
        "handle",
        "ConsoleGreeter",
        "Greeter",
        "main",
        "configured_entry_fn",
    ] {
        assert!(
            !exported_names.contains(&excluded),
            "{excluded:?} should not be in exported_unreferenced: {exported_names:?}"
        );
    }

    assert!(
        report
            .internal_unreferenced
            .iter()
            .all(|s| s.exposure == SymbolExposure::Internal && s.line > 0 && !s.file.is_empty())
    );
    assert!(
        report
            .exported_unreferenced
            .iter()
            .all(|s| s.exposure == SymbolExposure::Exported && s.line > 0 && !s.file.is_empty())
    );
    assert!(
        report.excluded_entry_points >= 5,
        "expected excluded entry points, got {}",
        report.excluded_entry_points
    );

    let py = report
        .language_coverage
        .iter()
        .find(|c| c.language == "python")
        .expect("python language coverage");
    assert_eq!(py.status, "partial");
    assert!(py.measured);
    assert!(py.total_symbols >= 10);

    let disclaimer = report.limitations.join(" ").to_ascii_lowercase();
    assert!(disclaimer.contains("reflection"), "{disclaimer}");
    assert!(disclaimer.contains("dynamic dispatch"), "{disclaimer}");
}

#[test]
fn analyze_dead_code_with_calls_reuses_calls_and_collects_http_and_event_handlers() {
    let dir = tempfile::tempdir().unwrap();
    let api_dir = dir.path().join("src/Api");
    std::fs::create_dir_all(&api_dir).unwrap();
    std::fs::write(api_dir.join("Api.csproj"), "<Project />").unwrap();
    std::fs::write(
        api_dir.join("OrdersController.cs"),
        "[ApiController]\n[Route(\"api/orders\")]\npublic class OrdersController : ControllerBase\n{\n    [HttpGet]\n    public IActionResult List() => Ok();\n\n    private void DeadHelper() {}\n}\n",
    )
    .unwrap();
    std::fs::write(
        api_dir.join("OrderPaidHandler.cs"),
        "public class OrderPaidEvent : INotification {}\npublic class OrderPaidHandler : INotificationHandler<OrderPaidEvent>\n{\n    public Task Handle(OrderPaidEvent e, CancellationToken ct) => Task.CompletedTask;\n}\n",
    )
    .unwrap();

    let mut config = Config::default();
    config.project.source_roots = vec!["src".into()];

    let calls = CallAnalysis {
        status: "ready".into(),
        analyzers: vec![CallAnalyzer {
            language: "csharp".into(),
            backend: "roslyn".into(),
            status: "ready".into(),
            files: 2,
            version: None,
            project: None,
            diagnostics: vec![],
        }],
        files: 2,
        classes: vec![
            CallClass {
                language: Some("csharp".into()),
                id: "csharp:Api/OrdersController.cs::OrdersController".into(),
                name: "OrdersController".into(),
                package: "Api".into(),
                file: "Api/OrdersController.cs".into(),
                graph_node: "Api/OrdersController.cs".into(),
                line: 3,
                kind: "class".into(),
                is_abstract: Some(false),
                visibility: Some("internal".into()),
                supertypes: vec![],
                supertype_sites: None,
                declaration_files: None,
            },
            CallClass {
                language: Some("csharp".into()),
                id: "csharp:Api/OrderPaidHandler.cs::OrderPaidHandler".into(),
                name: "OrderPaidHandler".into(),
                package: "Api".into(),
                file: "Api/OrderPaidHandler.cs".into(),
                graph_node: "Api/OrderPaidHandler.cs".into(),
                line: 2,
                kind: "class".into(),
                is_abstract: Some(false),
                visibility: Some("internal".into()),
                supertypes: vec![],
                supertype_sites: None,
                declaration_files: None,
            },
        ],
        methods: vec![
            CallMethod {
                id: "csharp:OrdersController#List()".into(),
                class_id: "csharp:Api/OrdersController.cs::OrdersController".into(),
                name: "List".into(),
                signature: "List()".into(),
                file: "Api/OrdersController.cs".into(),
                line: 6,
                end_line: Some(6),
                is_static: false,
                complexity: None,
            },
            CallMethod {
                id: "csharp:OrdersController#DeadHelper()".into(),
                class_id: "csharp:Api/OrdersController.cs::OrdersController".into(),
                name: "DeadHelper".into(),
                signature: "DeadHelper()".into(),
                file: "Api/OrdersController.cs".into(),
                line: 8,
                end_line: Some(8),
                is_static: false,
                complexity: None,
            },
            CallMethod {
                id: "csharp:OrderPaidHandler#Handle()".into(),
                class_id: "csharp:Api/OrderPaidHandler.cs::OrderPaidHandler".into(),
                name: "Handle".into(),
                signature: "Handle()".into(),
                file: "Api/OrderPaidHandler.cs".into(),
                line: 4,
                end_line: Some(4),
                is_static: false,
                complexity: None,
            },
        ],
        calls: vec![],
        ..Default::default()
    };

    let report = analyze_dead_code_with_calls(dir.path(), &config, &calls).expect("report");
    let internal_ids: Vec<&str> = report
        .internal_unreferenced
        .iter()
        .map(|s| s.symbol_id.as_str())
        .collect();

    assert!(
        !internal_ids.contains(&"csharp:OrdersController#List()"),
        "HTTP route handler must be excluded: {internal_ids:?}"
    );
    assert!(
        !internal_ids.contains(&"csharp:Api/OrdersController.cs::OrdersController"),
        "HTTP controller class must be excluded: {internal_ids:?}"
    );
    assert!(
        !internal_ids.contains(&"csharp:Api/OrderPaidHandler.cs::OrderPaidHandler"),
        "Domain event handler class must be excluded: {internal_ids:?}"
    );
    assert!(
        !internal_ids.contains(&"csharp:OrderPaidHandler#Handle()"),
        "Domain event handler method must be excluded: {internal_ids:?}"
    );
    assert!(
        internal_ids.contains(&"csharp:OrdersController#DeadHelper()"),
        "Dead private helper inside controller must still be flagged: {internal_ids:?}"
    );
}

#[test]
fn invalid_entry_point_glob_returns_config_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.review.entry_points = vec!["[broken".into()];

    let err =
        analyze_dead_code_with_calls(dir.path(), &config, &CallAnalysis::default()).unwrap_err();
    assert!(matches!(err, SveloError::Config(_)), "{err:?}");
}

fn write_files(root: &std::path::Path, files: &[(&str, &str)]) {
    for (rel, content) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
}

fn rust_calls_with_active_resolver(root: &std::path::Path, config: &Config) -> CallAnalysis {
    let mut calls = svelo_semantic::analyze_calls(root, config);
    for analyzer in &mut calls.analyzers {
        if analyzer.language == "rust" && analyzer.backend == "syn" {
            analyzer.backend = "syn + rust-analyzer scip".into();
        }
    }
    calls
}

#[test]
fn rust_dead_code_excludes_trait_impls_serde_hooks_cfg_and_tests_but_keeps_truly_dead() {
    let dir = tempfile::tempdir().unwrap();
    write_files(
        dir.path(),
        &[
            (
                "src/lib.rs",
                r#"
mod worker;
mod other;
mod wire;
mod inner_cfg;
mod compare;
mod incremental_check;

#[cfg(feature = "db")]
mod db;

#[cfg(target_os = "linux")]
#[path = "sandbox_linux.rs"]
mod linux;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod app_check;
"#,
            ),
            (
                "src/worker.rs",
                r#"
use crate::wire;

// Unrelated project struct with the same short name as external `syn::visit::Visit`.
struct Visit;

struct OnlyVisit;

impl syn::visit::Visit for OnlyVisit {
    fn visit_expr(&mut self, _n: u32) {}
}

struct MyMeasure;

impl syn::visit::Visit for MyMeasure {
    fn visit_item(&mut self, _n: u32) {}
}

impl Default for MyMeasure {
    fn default() -> Self {
        Self
    }
}

trait LocalPort {
    fn default_op(&self) {}
    fn required_op(&self);
}

impl LocalPort for MyMeasure {
    fn required_op(&self) {}
}

impl<T> ExternalMarker for T {
    fn blanket_op(&self) {}
}

impl MyMeasure {
    fn truly_dead_inherent(&self) {}
}

#[derive(serde::Deserialize, serde::Serialize)]
struct Settings {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    count: usize,
    #[serde(serialize_with = "ser_val", deserialize_with = "de_val")]
    token: String,
    #[serde(with = "wire_fmt")]
    raw: u32,
    #[serde(default, skip_serializing_if = "NestedCfg::is_empty")]
    nested: NestedCfg,
    #[serde(default, skip_serializing_if = "wire::is_false")]
    flag: bool,
}

struct NestedCfg;
impl NestedCfg {
    fn is_empty(&self) -> bool {
        true
    }
}

mod wire_fmt {
    pub fn serialize() {}
    pub fn deserialize() {}
}

fn default_true() -> bool {
    true
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn ser_val() {}
fn de_val() {}

#[cfg(feature = "db")]
fn feature_gated_fn() {}

#[cfg(target_os = "linux")]
fn linux_gated_fn() {}

#[cfg(windows)]
mod windows_impl {
    pub fn win_launch() {}
}

#[cfg(all(test, unix))]
mod unix_tests {
    fn unix_test_helper() {}
}

fn truly_dead_helper() {}
struct UnusedInternal;
"#,
            ),
            ("src/wire.rs", "pub fn is_false(v: &bool) -> bool { !*v }\n"),
            (
                "src/other.rs",
                "// Lookalike: NOT referenced by any serde attribute in this file.\nfn default_true() -> bool { false }\n",
            ),
            (
                "src/db.rs",
                "mod db_child;\npub struct DbStore;\npub fn sync_db() {}\nfn db_internal_helper() {}\n",
            ),
            ("src/db/db_child.rs", "fn transitive_db_child_fn() {}\n"),
            (
                "src/sandbox_linux.rs",
                "pub fn landlock_setup() {}\nfn linux_internal_helper() {}\n",
            ),
            (
                "src/inner_cfg.rs",
                "#![cfg(target_family = \"unix\")]\nfn unix_only_fn() {}\n",
            ),
            ("src/tests.rs", "fn fixture_builder() {}\n"),
            (
                "src/compare.rs",
                "#[cfg(test)]\nmod tests;\nfn compare_dead_prod() {}\n",
            ),
            ("src/compare/tests.rs", "fn compare_test_helper() {}\n"),
            ("src/app_check.rs", "fn check_helper() {}\n"),
            (
                "src/incremental_check.rs",
                "// Production module whose name ends with `_check`: must NOT be treated as test.\nfn dead_in_prod_check() {}\n",
            ),
        ],
    );

    let config = Config::default();
    let calls = rust_calls_with_active_resolver(dir.path(), &config);
    let report =
        analyze_dead_code_with_calls(dir.path(), &config, &calls).expect("dead-code report");
    let internal: Vec<(&str, &str)> = report
        .internal_unreferenced
        .iter()
        .map(|s| (s.file.as_str(), s.name.as_str()))
        .collect();
    let all_unreferenced: Vec<(&str, &str)> = report
        .internal_unreferenced
        .iter()
        .chain(report.exported_unreferenced.iter())
        .map(|s| (s.file.as_str(), s.name.as_str()))
        .collect();

    // (a) Trait impl methods (external, colliding short name Visit, static Default, local required, blanket) excluded.
    for excluded in [
        ("worker.rs", "visit_expr"),
        ("worker.rs", "visit_item"),
        ("worker.rs", "default"),
        ("worker.rs", "required_op"),
        ("worker.rs", "blanket_op"),
    ] {
        assert!(
            !all_unreferenced.contains(&excluded),
            "trait impl method {excluded:?} must be excluded: {all_unreferenced:?}"
        );
    }

    // (b) Serde hooks (bare, skip_serializing_if, serialize_with, deserialize_with, with, type-qualified, module-qualified) excluded.
    for excluded in [
        ("worker.rs", "default_true"),
        ("worker.rs", "is_zero"),
        ("worker.rs", "ser_val"),
        ("worker.rs", "de_val"),
        ("worker.rs", "serialize"),
        ("worker.rs", "deserialize"),
        ("worker.rs", "is_empty"),
        ("wire.rs", "is_false"),
    ] {
        assert!(
            !all_unreferenced.contains(&excluded),
            "serde helper {excluded:?} must be excluded: {all_unreferenced:?}"
        );
    }

    // (c) #[cfg(test)] modules/files and #[cfg(feature/target_os/windows/target_family)] items/modules/files excluded.
    for excluded in [
        ("worker.rs", "feature_gated_fn"),
        ("worker.rs", "linux_gated_fn"),
        ("worker.rs", "win_launch"),
        ("worker.rs", "unix_test_helper"),
        ("db.rs", "DbStore"),
        ("db.rs", "sync_db"),
        ("db.rs", "db_internal_helper"),
        ("db/db_child.rs", "transitive_db_child_fn"),
        ("sandbox_linux.rs", "landlock_setup"),
        ("sandbox_linux.rs", "linux_internal_helper"),
        ("inner_cfg.rs", "unix_only_fn"),
        ("tests.rs", "fixture_builder"),
        ("compare/tests.rs", "compare_test_helper"),
        ("app_check.rs", "check_helper"),
    ] {
        assert!(
            !all_unreferenced.contains(&excluded),
            "cfg/test-gated symbol {excluded:?} must be excluded: {all_unreferenced:?}"
        );
    }

    // (d) Control & lookalike cases: unconditional dead code MUST still be reported in internal_unreferenced.
    for expected in [
        ("worker.rs", "truly_dead_helper"),
        ("worker.rs", "truly_dead_inherent"),
        ("worker.rs", "UnusedInternal"),
        ("other.rs", "default_true"),
        ("compare.rs", "compare_dead_prod"),
        ("incremental_check.rs", "dead_in_prod_check"),
    ] {
        assert!(
            internal.contains(&expected),
            "expected dead internal symbol {expected:?} to be reported, got {internal:?}"
        );
    }
}

#[test]
fn rust_dead_code_distinguishes_exported_pub_from_internal_and_restricted_items() {
    let dir = tempfile::tempdir().unwrap();
    write_files(
        dir.path(),
        &[
            (
                "src/lib.rs",
                r#"
pub mod api;
mod split_impl;
"#,
            ),
            (
                "src/api.rs",
                r#"
pub fn exported_api() {}
pub async fn exported_async_api() {}
pub(crate) fn crate_only() {}
pub(super) fn super_only() {}
fn private_dead() {}

pub struct ExportedStruct;
impl ExportedStruct {
    pub fn exported_method(&self) {}
    pub(crate) fn crate_method(&self) {}
    fn private_method(&self) {}
}

pub(crate) struct CrateStruct;
impl CrateStruct {
    pub fn pub_on_crate_struct(&self) {}
}

struct PrivateStruct;
impl PrivateStruct {
    pub fn pub_on_private_struct(&self) {}
}

pub enum ExportedEnum { A }
pub(crate) enum CrateEnum { A }
enum PrivateEnum { A }

pub trait ExportedTrait {
    fn default_exported(&self) {}
}
trait PrivateTrait {
    fn default_private(&self) {}
}
"#,
            ),
            (
                "src/split_impl.rs",
                r#"
use crate::api::ExportedStruct;

impl ExportedStruct {
    pub fn split_exported_method(&self) {}
    pub(crate) fn split_crate_method(&self) {}
    fn split_private_method(&self) {}
}
"#,
            ),
        ],
    );

    let config = Config::default();
    let calls = rust_calls_with_active_resolver(dir.path(), &config);
    let report =
        analyze_dead_code_with_calls(dir.path(), &config, &calls).expect("dead-code report");
    let internal: Vec<(&str, &str)> = report
        .internal_unreferenced
        .iter()
        .map(|s| (s.file.as_str(), s.name.as_str()))
        .collect();
    let exported: Vec<(&str, &str)> = report
        .exported_unreferenced
        .iter()
        .map(|s| (s.file.as_str(), s.name.as_str()))
        .collect();

    // Unrestricted `pub` items (free functions, async fns, methods on pub types,
    // split-file pub impl methods, pub types/traits/default methods) are Exported.
    for sym in [
        ("api.rs", "exported_api"),
        ("api.rs", "exported_async_api"),
        ("api.rs", "ExportedStruct"),
        ("api.rs", "exported_method"),
        ("api.rs", "ExportedEnum"),
        ("api.rs", "ExportedTrait"),
        ("api.rs", "default_exported"),
        ("split_impl.rs", "split_exported_method"),
    ] {
        assert!(
            exported.contains(&sym),
            "expected exported symbol {sym:?} in exported_unreferenced, got exported={exported:?}"
        );
        assert!(
            !internal.contains(&sym),
            "exported symbol {sym:?} must NOT appear in internal_unreferenced, got internal={internal:?}"
        );
    }

    // Private, pub(crate), pub(super), and methods on private/restricted types are Internal.
    for sym in [
        ("api.rs", "crate_only"),
        ("api.rs", "super_only"),
        ("api.rs", "private_dead"),
        ("api.rs", "crate_method"),
        ("api.rs", "private_method"),
        ("api.rs", "CrateStruct"),
        ("api.rs", "pub_on_crate_struct"),
        ("api.rs", "PrivateStruct"),
        ("api.rs", "pub_on_private_struct"),
        ("api.rs", "CrateEnum"),
        ("api.rs", "PrivateEnum"),
        ("api.rs", "PrivateTrait"),
        ("api.rs", "default_private"),
        ("split_impl.rs", "split_crate_method"),
        ("split_impl.rs", "split_private_method"),
    ] {
        assert!(
            internal.contains(&sym),
            "expected internal symbol {sym:?} in internal_unreferenced, got internal={internal:?}"
        );
        assert!(
            !exported.contains(&sym),
            "internal symbol {sym:?} must NOT appear in exported_unreferenced, got exported={exported:?}"
        );
    }
}

#[test]
fn rust_analyze_dead_code_without_call_resolver_reports_unmeasured_with_zero_candidates() {
    let dir = tempfile::tempdir().unwrap();
    write_files(
        dir.path(),
        &[(
            "src/lib.rs",
            "pub struct ExportedApi;\nstruct InternalHelper;\npub fn public_fn() {}\nfn private_fn() {}\n",
        )],
    );

    let report = analyze_dead_code(dir.path(), &Config::default()).expect("dead-code report");
    let rust = report
        .language_coverage
        .iter()
        .find(|c| c.language == "rust")
        .expect("rust language coverage");

    assert_eq!(rust.status, "unmeasured");
    assert!(!rust.measured);
    assert!(rust.total_symbols >= 4, "got {}", rust.total_symbols);
    assert_eq!(rust.unreferenced_internal, 0);
    assert_eq!(rust.unreferenced_exported, 0);
    assert!(
        rust.reason.contains("SVELO_TRUST_PROJECT_COMPILER=1"),
        "reason must hint SVELO_TRUST_PROJECT_COMPILER=1, got: {:?}",
        rust.reason
    );
    assert!(report.internal_unreferenced.is_empty());
    assert!(report.exported_unreferenced.is_empty());
    assert!(
        report
            .limitations
            .iter()
            .any(|l| l.to_ascii_lowercase().contains("rust")),
        "limitations should mention unmeasured rust: {:?}",
        report.limitations
    );
}
