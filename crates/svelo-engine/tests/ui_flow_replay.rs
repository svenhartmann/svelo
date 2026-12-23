//! Jump to the running application and path replay (ADR 0021, decision 7).
use std::collections::BTreeMap;

use svelo_core::{
    Assignment, Condition, Config, Origin, Screen, ScreenKind, Target, Transition, UiFlow,
};
use svelo_engine::ui_flow_replay::{find_screens, path_to, playwright_script, url_for};

const CONFIG: &str = r#"
[views.run.Web]
base_url = "https://localhost:7298/"
login_path = "/login"
[views.run.Web.users.Admin]
login = "admin@example.org"
password_env = "SVELO_PW_ADMIN"
[views.run.Web.users.Clerk]
login = "clerk@example.org"
password_keychain = "svelo-web-clerk"
"#;

fn config() -> Config {
    toml::from_str(CONFIG).unwrap()
}

fn screen(id: &str, route: &str, access: Option<Condition>) -> Screen {
    Screen {
        weak: false,
        id: id.into(),
        name: id.into(),
        kind: ScreenKind::Page,
        route: Some(route.into()),
        application: Some("Web".into()),
        file: format!("Web/{id}.razor"),
        line: 1,
        access: svelo_core::AccessState::from_parts(access, false),
        source: "test".into(),
    }
}

fn link(from: Origin, to: &str, trigger: Option<&str>, condition: Option<Condition>) -> Transition {
    Transition {
        weak: false,
        from,
        target: Target::Screen(to.into()),
        trigger: trigger.map(Into::into),
        file: "Web/x.razor".into(),
        line: 3,
        condition: svelo_core::AccessState::from_parts(condition, false),
        source: "test".into(),
    }
}

fn on(id: &str) -> Origin {
    Origin::Screen(id.into())
}

/// Home → Orders → Detail, a long way Home → Admin → Detail guarded by a
/// role, a menu link to Help, and Lost without any link.
fn flow() -> UiFlow {
    let admin = Some(Condition::Role("Admin".into()));
    UiFlow {
        screens: vec![
            screen("Home", "/", None),
            screen("Orders", "/orders", Some(Condition::Authenticated)),
            screen("Detail", "/orders/{id:int}", None),
            screen("Admin", "/admin", admin.clone()),
            screen("Help", "/help", None),
            screen("Lost", "/lost", None),
        ],
        transitions: vec![
            link(on("Home"), "Admin", Some("admin-link"), None),
            link(on("Admin"), "Detail", Some("Open"), admin),
            link(on("Home"), "Orders", Some("orders-link"), None),
            link(on("Orders"), "Detail", None, None),
            link(
                Origin::AnyScreen {
                    application: "Web".into(),
                },
                "Help",
                Some("Help"),
                None,
            ),
            Transition {
                target: Target::Unresolved("@Url()".into()),
                ..link(on("Home"), "x", None, None)
            },
        ],
        ..UiFlow::default()
    }
}

fn signed_in(roles: &[&str]) -> Assignment {
    Assignment {
        authenticated: true,
        roles: roles.iter().map(|r| r.to_string()).collect(),
        ..Assignment::default()
    }
}

fn params(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn run_config_parses_users_with_env_or_keychain_password() {
    let run = &config().views.run["Web"];
    assert_eq!(run.base_url.as_deref(), Some("https://localhost:7298/"));
    assert_eq!(
        run.users["Admin"].password_env.as_deref(),
        Some("SVELO_PW_ADMIN")
    );
    assert_eq!(
        run.users["Clerk"].password_keychain.as_deref(),
        Some("svelo-web-clerk")
    );
}

#[test]
fn a_literal_password_is_a_config_error() {
    let text = "[views.run.Web.users.Admin]\nlogin = \"a\"\npassword = \"secret\"\n";
    let error = toml::from_str::<Config>(text).unwrap_err().to_string();
    assert!(
        error.contains("a password must not be written into the configuration"),
        "{error}"
    );
    assert!(!error.contains("secret\""), "{error}");
    let neither = "[views.run.Web.users.Admin]\nlogin = \"a\"\n";
    let error = toml::from_str::<Config>(neither).unwrap_err().to_string();
    assert!(error.contains("exactly one of password_env"), "{error}");
}

#[test]
fn a_literal_password_fails_load_config() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("svelo.toml");
    std::fs::write(
        &file,
        "[views.run.Web.users.Admin]\nlogin = \"a\"\npassword = \"x\"\n",
    )
    .unwrap();
    let error = svelo_engine::load_config(Some(&file), dir.path()).unwrap_err();
    assert!(error.to_string().contains("password must not be written"));
}

#[test]
fn url_for_joins_base_url_and_route_with_parameters() {
    let (flow, config) = (flow(), config());
    assert_eq!(
        url_for(&flow, "Orders", &config, &params(&[])).unwrap(),
        "https://localhost:7298/orders"
    );
    assert_eq!(
        url_for(&flow, "Detail", &config, &params(&[("id", "4711")])).unwrap(),
        "https://localhost:7298/orders/4711"
    );
    let missing = url_for(&flow, "Detail", &config, &params(&[])).unwrap_err();
    assert!(missing.contains("--param id="), "{missing}");
    let none = url_for(&flow, "Orders", &Config::default(), &params(&[])).unwrap_err();
    assert!(none.contains("[views.run.Web] base_url"), "{none}");
    let unknown = url_for(&flow, "Nope", &config, &params(&[])).unwrap_err();
    assert!(unknown.contains("Nope"), "{unknown}");
}

#[test]
fn path_to_takes_the_shortest_allowed_path() {
    let flow = flow();
    let ids = |path: Vec<&Transition>| -> Vec<String> {
        path.iter()
            .map(|t| match &t.target {
                Target::Screen(id) => id.clone(),
                Target::Unresolved(text) => text.clone(),
            })
            .collect()
    };
    // Signed in without the Admin role: the guarded way is denied.
    let clerk = path_to(&flow, "Detail", &signed_in(&["Clerk"])).unwrap();
    assert_eq!(ids(clerk), ["Orders", "Detail"]);
    // Anonymous: Orders is denied, the Admin way too.
    assert!(path_to(&flow, "Detail", &Assignment::default()).is_none());
    assert!(path_to(&flow, "Lost", &signed_in(&["Admin"])).is_none());
    assert!(path_to(&flow, "Orders", &Assignment::default()).is_none());
    assert_eq!(
        ids(path_to(&flow, "Help", &Assignment::default()).unwrap()),
        ["Help"]
    );
    assert!(
        path_to(&flow, "Home", &Assignment::default())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn find_screens_matches_id_name_or_route() {
    let flow = flow();
    let ids = |q| -> Vec<&str> {
        find_screens(&flow, q)
            .iter()
            .map(|s| s.id.as_str())
            .collect()
    };
    assert_eq!(ids("Orders"), ["Orders"]);
    assert_eq!(ids("/orders/{id}"), ["Detail"]);
    assert_eq!(ids("/ORDERS"), ["Orders"]);
    assert!(ids("nope").is_empty());
}

#[test]
fn playwright_script_signs_in_from_env_and_clicks_by_test_id() {
    let (flow, config) = (flow(), config());
    // The Orders way; the role only picks the test user.
    let path = path_to(&flow, "Detail", &signed_in(&["Clerk"])).unwrap();
    let script = playwright_script(&flow, "Detail", &path, &config, Some("Admin")).unwrap();
    for line in [
        "import { test, expect, type Page } from '@playwright/test';",
        "const BASE = \"https://localhost:7298\";",
        "process.env[\"SVELO_PW_ADMIN\"]",
        "await signIn(page, \"admin@example.org\", password, \"/login\");",
        "await clickTrigger(page, \"orders-link\");",
        "page.getByTestId(trigger)",
        "await expect(page).toHaveURL(new RegExp(\"^\" + escape(BASE) + \"/orders(?:[?#].*)?$\", 'i'));",
        "// no trigger read: direct navigation",
        "/orders/[^/?#]+(?:[?#].*)?$",
    ] {
        assert!(script.contains(line), "{line} in:\n{script}");
    }
    // The direct step to a parameterized route cannot guess the value.
    assert!(script.contains("throw new Error("), "{script}");
    assert!(!script.contains("secret"));
}

#[test]
fn playwright_script_reads_keychain_passwords_from_an_env_var_the_cli_fills() {
    let (flow, config) = (flow(), config());
    let path = path_to(&flow, "Help", &signed_in(&["Clerk"])).unwrap();
    let script = playwright_script(&flow, "Help", &path, &config, Some("Clerk")).unwrap();
    assert!(
        script.contains("process.env[\"SVELO_REPLAY_PASSWORD\"]"),
        "{script}"
    );
    assert!(script.contains("await clickTrigger(page, \"Help\");"));
    let anonymous = playwright_script(&flow, "Help", &path, &config, None).unwrap();
    assert!(!anonymous.contains("await signIn("), "{anonymous}");
    let error = playwright_script(&flow, "Help", &path, &config, Some("Guest")).unwrap_err();
    assert!(error.contains("[views.run.Web.users.Guest]"), "{error}");
}

/// A desktop/MAUI app has no `/` route; its start comes from `start_screens`.
#[test]
fn path_to_starts_at_a_marked_start_screen_without_a_root_route() {
    let mut login = screen("Login", "//Login", None);
    login.route = None;
    let flow = UiFlow {
        screens: vec![login, screen("Basket", "Basket", None)],
        transitions: vec![link(on("Login"), "Basket", Some("Login"), None)],
        start_screens: vec!["Login".into()],
        ..UiFlow::default()
    };
    let path =
        path_to(&flow, "Basket", &Assignment::default()).expect("path from the marked start");
    assert_eq!(path.len(), 1);
}

/// The script for `Home` signed in as `Admin`, with the given login path and
/// start route.
fn sign_in_script(
    login_path: Option<&str>,
    start_route: &str,
    role: Option<&str>,
) -> Result<String, String> {
    let mut config = config();
    config.views.run.get_mut("Web").unwrap().login_path = login_path.map(Into::into);
    let flow = UiFlow {
        screens: vec![screen("Home", start_route, None)],
        ..UiFlow::default()
    };
    playwright_script(&flow, "Home", &[], &config, role)
}

#[test]
fn sign_in_refuses_a_login_path_that_is_not_one_slash_on_the_base_url() {
    let mut accepted = Vec::new();
    for path in [
        ".attacker.example",
        "@attacker.example",
        ":80@attacker.example",
        "//attacker.example",
        "/\\attacker.example",
        "\\\\attacker.example",
        "https://attacker.example",
        "login",
        "",
        "/\t/attacker.example",
        "/\n/attacker.example",
        "/login\0",
    ] {
        // Configured, and taken from the start screen's route.
        for (login_path, route) in [(Some(path), "/"), (None, path)] {
            match sign_in_script(login_path, route, Some("Admin")) {
                Err(why) if why.to_lowercase().contains("login") => {}
                other => accepted.push(format!(
                    "{path:?} (login_path {}): {}",
                    login_path.is_some(),
                    other.err().unwrap_or_else(|| "script written".into())
                )),
            }
        }
    }
    assert!(accepted.is_empty(), "not refused:\n{}", accepted.join("\n"));
}

#[test]
fn sign_in_keeps_a_login_path_with_a_query() {
    let script = sign_in_script(Some("/login?x=1"), "/", Some("Admin")).unwrap();
    assert!(script.contains("password, \"/login?x=1\");"), "{script}");
    let script = sign_in_script(None, "/", Some("Admin")).unwrap();
    assert!(script.contains("password, \"/\");"), "{script}");
}

#[test]
fn a_script_without_a_role_ignores_the_login_path() {
    let script = sign_in_script(Some("//attacker.example"), "/", None).unwrap();
    assert!(!script.contains("attacker.example"), "{script}");
}

#[test]
fn a_signed_in_script_refuses_a_start_route_that_leaves_the_base_url() {
    for route in ["@attacker.example", ".attacker.example"] {
        let result = sign_in_script(Some("/login"), route, Some("Admin"));
        assert!(result.is_err(), "not refused: {route:?}");
    }
}

#[test]
fn repo_text_never_leaves_a_comment_in_the_script() {
    for terminator in ['\n', '\r', '\u{2028}', '\u{2029}'] {
        let evil = |what: &str| format!("{what}{terminator}MARKER();");
        // No route: the screen id is written into a comment too.
        let mut target = screen("Home", "/", None);
        target.id = evil("id");
        target.name = evil("name");
        target.file = evil("file");
        target.route = None;
        let id = target.id.clone();
        let flow = UiFlow {
            screens: vec![target],
            ..UiFlow::default()
        };
        let script = playwright_script(&flow, &id, &[], &config(), None).unwrap();
        let injected = script
            .split(['\n', '\r', '\u{2028}', '\u{2029}'])
            .find(|line| line.trim_start().starts_with("MARKER"));
        assert_eq!(injected, None, "{terminator:?} ends a line:\n{script}");
    }
}

/// Two screens with the id `Home`, in the given applications and order.
fn twins(first: Option<&str>, second: Option<&str>) -> UiFlow {
    let twin = |name: &str, app: Option<&str>| {
        let mut twin = screen("Home", "/", None);
        twin.name = name.into();
        twin.application = app.map(Into::into);
        twin
    };
    UiFlow {
        screens: vec![twin("First", first), twin("Second", second)],
        ..UiFlow::default()
    }
}

#[test]
fn a_screen_id_shared_by_two_applications_is_refused() {
    for (first, second) in [
        (Some("Web"), Some("Evil")),
        (Some("Evil"), Some("Web")),
        (Some("Web"), None),
        (None, Some("Web")),
    ] {
        let flow = twins(first, second);
        let url = url_for(&flow, "Home", &config(), &Default::default());
        let script = playwright_script(&flow, "Home", &[], &config(), Some("Admin"));
        for (what, result) in [("url_for", url), ("playwright_script", script)] {
            let named = [first, second].into_iter().flatten();
            assert!(
                result.as_ref().is_err_and(|why| why.contains("Home")
                    && why.contains("not unique")
                    && named.clone().all(|app| why.contains(app))),
                "{what} {first:?} {second:?}: {result:?}"
            );
        }
    }
}

#[test]
fn a_screen_id_shared_within_one_application_works() {
    let flow = twins(Some("Web"), Some("Web"));
    url_for(&flow, "Home", &config(), &Default::default()).unwrap();
    playwright_script(&flow, "Home", &[], &config(), Some("Admin")).unwrap();
}
