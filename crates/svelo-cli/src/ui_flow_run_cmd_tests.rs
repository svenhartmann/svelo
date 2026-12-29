//! Unit tests for `ui_flow_run_cmd` (`svelo ui-flow open|replay`).
// SPEC: R7

use std::path::{Path, PathBuf};

use serde_json::json;
use svelo_engine::core::{
    AccessState, Condition, Config, Origin, Screen, ScreenKind, Target, Transition, UiFlow,
};

use crate::output::{EXIT_ERROR, EXIT_FOUND, EXIT_OK, EXIT_USAGE};
use crate::ui_flow_run_cmd::{
    MatrixKindArg, UiFlowAction, default_file, open, pick, print_result, print_steps, replay, run,
    run_as, validate_http_url, write_script,
};

fn screen(id: &str, name: &str, route: Option<&str>, app: Option<&str>) -> Screen {
    Screen {
        id: id.into(),
        name: name.into(),
        kind: ScreenKind::Page,
        route: route.map(String::from),
        application: app.map(String::from),
        file: format!("src/{id}.tsx"),
        line: 10,
        access: AccessState::Open,
        weak: false,
        source: "react".into(),
    }
}

fn config_with_base(app: &str, base_url: &str) -> Config {
    serde_json::from_value(json!({
        "views": {
            "run": {
                app: {
                    "base_url": base_url
                }
            }
        }
    }))
    .expect("valid test config")
}

fn sample_flow() -> UiFlow {
    let home = screen("home", "Home", Some("/"), Some("web"));
    let order = screen(
        "order-detail",
        "Order Detail",
        Some("/orders/:id"),
        Some("web"),
    );
    UiFlow {
        screens: vec![home, order],
        transitions: vec![Transition {
            from: Origin::Screen("home".into()),
            target: Target::Screen("order-detail".into()),
            trigger: Some("Open order".into()),
            file: "src/home.tsx".into(),
            line: 20,
            condition: AccessState::Open,
            weak: false,
            source: "react".into(),
        }],
        ..UiFlow::default()
    }
}

// SPEC: R7
#[test]
fn ui_flow_action_path_returns_configured_path_for_every_variant() {
    let p = PathBuf::from("/tmp/demo");
    let cases = [
        UiFlowAction::Open {
            screen: "home".into(),
            path: Some(p.clone()),
            params: vec![],
            print: true,
        },
        UiFlowAction::Replay {
            screen: "home".into(),
            path: Some(p.clone()),
            role: None,
            anonymous: false,
            out: None,
            run: false,
        },
        UiFlowAction::Roles {
            path: Some(p.clone()),
        },
        UiFlowAction::Matrix {
            path: Some(p.clone()),
            kind: MatrixKindArg::Both,
        },
    ];
    for action in &cases {
        assert_eq!(action.path(), Some(p.as_path()));
    }
    let none_path = UiFlowAction::Roles { path: None };
    assert_eq!(none_path.path(), None);
}

// SPEC: R7
#[test]
fn pick_resolves_unique_screen_and_rejects_missing_or_ambiguous_queries() {
    let mut flow = sample_flow();
    assert_eq!(pick(&flow, "order-detail").unwrap().id, "order-detail");
    assert_eq!(pick(&flow, "Order Detail").unwrap().id, "order-detail");
    assert_eq!(pick(&flow, "/orders/:id").unwrap().id, "order-detail");
    assert_eq!(pick(&flow, "does-not-exist").unwrap_err(), EXIT_USAGE);

    // Two screens with the same name make name lookup ambiguous.
    flow.screens.push(screen(
        "order-detail-v2",
        "Order Detail",
        Some("/v2/orders/:id"),
        Some("web"),
    ));
    assert_eq!(pick(&flow, "Order Detail").unwrap_err(), EXIT_USAGE);
    // Exact id still resolves unambiguously.
    assert_eq!(
        pick(&flow, "order-detail-v2").unwrap().id,
        "order-detail-v2"
    );
}

// SPEC: R7
#[test]
fn validate_http_url_accepts_clean_http_and_rejects_unsafe_schemes_or_chars() {
    assert!(validate_http_url("http://localhost:3000/orders/42?tab=1#top").is_ok());
    assert!(validate_http_url("https://127.0.0.1:8443/app").is_ok());
    assert!(validate_http_url("http://[::1]:8080/").is_ok());

    for bad in [
        "",
        "http://localhost/has space",
        "http://localhost/line\nbreak",
        "http://localhost/\x1b[31m",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "ftp://localhost/file",
        "http://",
        "https:///missing-host",
        "http://:8080/no-host",
        "http://user@localhost/auth",
    ] {
        assert!(
            validate_http_url(bad).is_err(),
            "URL `{bad:?}` must be rejected"
        );
    }
}

// SPEC: R7
#[test]
fn open_validates_params_base_url_and_prints_clean_url() {
    let flow = sample_flow();
    let order = &flow.screens[1];
    let cfg = config_with_base("web", "http://localhost:3000");

    assert_eq!(
        open(&flow, order, &cfg, &["missing-equals".into()], true),
        EXIT_USAGE
    );
    // Missing required `:id` route param fails in `url_for`.
    assert_eq!(open(&flow, order, &cfg, &[], true), EXIT_USAGE);
    // Non-HTTP base URL is rejected by `validate_http_url`.
    let bad_cfg = config_with_base("web", "javascript:alert(1)");
    assert_eq!(
        open(&flow, order, &bad_cfg, &["id=42".into()], true),
        EXIT_USAGE
    );
    // Valid param + print-only succeeds without launching a browser.
    assert_eq!(open(&flow, order, &cfg, &["id=42".into()], true), EXIT_OK);
}

// SPEC: R7
#[test]
fn write_script_handles_overwrite_and_create_new_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("nested/replay.spec.ts");

    write_script(&file, "first", true).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "first");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let err = write_script(&file, "second", true).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);

    write_script(&file, "overwritten", false).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "overwritten");
}

// SPEC: R7
#[test]
fn default_file_sanitizes_screen_name_and_sets_private_dir_permissions() {
    let s = screen("s1", "Order Details / #42", Some("/orders/42"), Some("web"));
    let path = default_file(&s).unwrap();
    let parent = path.parent().expect("temp parent dir");
    assert_eq!(
        path.file_name().and_then(|n| n.to_str()),
        Some("Order-Details----42.spec.ts")
    );
    assert!(parent.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(parent).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
    let _ = std::fs::remove_dir_all(parent);
}

// SPEC: R7
#[test]
fn replay_writes_deterministic_script_and_handles_unreachable_and_missing_config() {
    let flow = sample_flow();
    let home = &flow.screens[0];
    let dir = tempfile::tempdir().unwrap();
    let out_a = dir.path().join("a.spec.ts");
    let out_b = dir.path().join("b.spec.ts");
    let cfg = config_with_base("web", "http://localhost:3000");

    assert_eq!(
        replay(&flow, home, &cfg, None, Some(&out_a), false),
        EXIT_OK
    );
    assert_eq!(
        replay(&flow, home, &cfg, None, Some(&out_b), false),
        EXIT_OK
    );
    let script_a = std::fs::read_to_string(&out_a).unwrap();
    let script_b = std::fs::read_to_string(&out_b).unwrap();
    assert_eq!(
        script_a, script_b,
        "generated replay script must be deterministic"
    );
    assert!(script_a.contains("const BASE = \"http://localhost:3000\";"));
    assert!(script_a.contains("replay Home"));

    // Multi-step replay to `order-detail` includes the click trigger step.
    let out_step = dir.path().join("step.spec.ts");
    assert_eq!(
        replay(&flow, &flow.screens[1], &cfg, None, Some(&out_step), false),
        EXIT_OK
    );
    let step_script = std::fs::read_to_string(&out_step).unwrap();
    assert!(step_script.contains("Open order"));

    // Missing base_url yields EXIT_USAGE.
    let empty_cfg = Config::default();
    assert_eq!(
        replay(&flow, home, &empty_cfg, None, Some(&out_a), false),
        EXIT_USAGE
    );

    // Role-protected screen unreachable for anonymous yields EXIT_FOUND.
    let mut locked = sample_flow();
    locked.screens[1].access = AccessState::Protected(Condition::Role("admin".into()));
    assert_eq!(
        replay(&locked, &locked.screens[1], &cfg, None, Some(&out_a), false),
        EXIT_FOUND
    );
}

// SPEC: R7
#[test]
fn run_as_rejects_authenticated_replay_against_non_loopback_base_url() {
    let home = screen("home", "Home", Some("/"), Some("web"));
    let remote = config_with_base("web", "https://prod.example.com");
    let dummy = Path::new("/tmp/nonexistent.spec.ts");
    assert_eq!(run_as(dummy, &remote, &home, Some("admin")), EXIT_USAGE);
}

// SPEC: R7
#[test]
fn print_steps_and_print_result_detect_nested_failures_and_status_mismatch() {
    let passing = json!({
        "suites": [{
            "suites": [{
                "specs": [{
                    "tests": [{
                        "results": [{
                            "status": "passed",
                            "steps": [
                                {"title": "open /", "error": null},
                                {"title": "click order", "error": null}
                            ]
                        }]
                    }]
                }]
            }]
        }]
    });
    assert!(!print_steps(&passing));

    let step_failed = json!({
        "suites": [{
            "specs": [{
                "tests": [{
                    "results": [{
                        "status": "failed",
                        "steps": [
                            {"title": "open /", "error": null},
                            {"title": "click order", "error": {"message": "Timeout\nstack"}}
                        ]
                    }]
                }]
            }]
        }]
    });
    assert!(print_steps(&step_failed));

    let failed_before_steps = json!({
        "status": "timedOut",
        "steps": [],
        "error": {"message": "beforeEach failed"}
    });
    assert!(print_result(&failed_before_steps));

    assert!(!print_steps(&json!({})));
}

// SPEC: R7
#[test]
fn run_returns_error_on_bad_config_and_usage_on_unknown_screen() {
    let dir = tempfile::tempdir().unwrap();
    let bad_cfg = dir.path().join("broken.toml");
    std::fs::write(&bad_cfg, "not = [valid toml").unwrap();
    let open_missing = UiFlowAction::Open {
        screen: "missing".into(),
        path: None,
        params: vec![],
        print: true,
    };
    assert_eq!(run(Some(&bad_cfg), dir.path(), &open_missing), EXIT_ERROR);

    let ok_cfg = dir.path().join("svelo.toml");
    std::fs::write(&ok_cfg, "").unwrap();
    assert_eq!(run(Some(&ok_cfg), dir.path(), &open_missing), EXIT_USAGE);
}
