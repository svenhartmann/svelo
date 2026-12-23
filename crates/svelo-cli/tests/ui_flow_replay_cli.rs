//! `svelo ui-flow open|replay` (ADR 0021, decision 7). Nothing here runs
//! a browser or Playwright.
use std::{fs, path::Path, process::Command};

const FILES: &[(&str, &str)] = &[
    ("Web/Web.csproj", "<Project />"),
    (
        "Web/Pages/Home.razor",
        "@page \"/\"\n<a href=\"orders\">Orders</a>\n",
    ),
    (
        "Web/Pages/Orders.razor",
        "@page \"/orders\"\n@attribute [Authorize]\n<a href=\"@ItemUrl()\">Item</a>\n",
    ),
    ("Web/Pages/Item.razor", "@page \"/item/{id:int}\"\n"),
    ("Shop/Shop.csproj", "<Project />"),
    ("Shop/Pages/Home.razor", "@page \"/\"\n"),
];

const CONFIG: &str = r#"
[views.run.Web]
base_url = "https://localhost:7298"
[views.run.Web.users.Clerk]
login = "clerk@example.org"
password_env = "SVELO_PW_CLERK"
"#;

/// The project and, outside it, the configuration.
fn fixture() -> (tempfile::TempDir, tempfile::TempDir) {
    let project = tempfile::tempdir().unwrap();
    for (path, text) in FILES {
        let path = project.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("svelo.toml"), CONFIG).unwrap();
    (project, outside)
}

fn svelo(project: &Path, outside: &Path, args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_svelo"))
        .arg("--config")
        .arg(outside.join("svelo.toml"))
        .args(["ui-flow"])
        .args(&args[..2])
        .arg(project)
        .args(&args[2..])
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn open_print_shows_the_local_url_of_a_screen() {
    let (project, outside) = fixture();
    let run = |args: &[&str]| svelo(project.path(), outside.path(), args);
    assert_eq!(
        run(&["open", "Orders", "--print"]),
        (0, "https://localhost:7298/orders\n".into(), String::new())
    );
    let (code, out, _) = run(&["open", "/item/{id}", "--print", "--param", "id=4711"]);
    assert_eq!(
        (code, out.as_str()),
        (0, "https://localhost:7298/item/4711\n")
    );
    let (code, _, err) = run(&["open", "Item", "--print"]);
    assert_eq!(code, 2);
    assert!(err.contains("--param id="), "{err}");
    // The Shop application has no base URL.
    let (code, _, err) = run(&["open", "Shop:Pages/Home.razor", "--print"]);
    assert!(
        code == 2 && err.contains("[views.run.Shop] base_url"),
        "{err}"
    );
}

#[test]
fn an_ambiguous_screen_lists_the_candidates() {
    let (project, outside) = fixture();
    let (code, out, err) = svelo(project.path(), outside.path(), &["open", "Home", "--print"]);
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(err.contains("Home names several screens"), "{err}");
    assert!(
        err.contains("Web/Pages/Home.razor") && err.contains("Shop/Pages/Home.razor"),
        "{err}"
    );
}

#[test]
fn replay_out_writes_a_playwright_script_outside_the_project() {
    let (project, outside) = fixture();
    let file = outside.path().join("orders.spec.ts");
    let file_arg = file.to_str().unwrap();
    let (code, out, err) = svelo(
        project.path(),
        outside.path(),
        &["replay", "Orders", "--role", "Clerk", "--out", file_arg],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        out.starts_with(&format!(
            "Wrote {file_arg} · 1 steps to Orders for role Clerk"
        )),
        "{out}"
    );
    let script = fs::read_to_string(&file).unwrap();
    for line in [
        "const BASE = \"https://localhost:7298\";",
        "process.env[\"SVELO_PW_CLERK\"]",
        "await clickTrigger(page, \"Orders\");",
        "/orders(?:[?#].*)?$",
    ] {
        assert!(script.contains(line), "{line} in:\n{script}");
    }
    // Anonymous: Orders needs a signed-in user, so there is no path.
    let (code, _, err) = svelo(
        project.path(),
        outside.path(),
        &["replay", "Orders", "--anonymous", "--out", file_arg],
    );
    assert!(code == 1 && err.contains("no known path to"), "{err}");
    let before: Vec<_> = fs::read_dir(project.path()).unwrap().collect();
    assert_eq!(before.len(), 2, "nothing written into the project");
}

/// `replay Orders --run` against `base_url` with an empty `PATH`, so neither
/// `npx` nor `security` can start; returns exit code, stderr and the script.
fn replay_run(base_url: &str, password: &str, role: bool) -> (i32, String, Option<String>) {
    let (project, outside) = fixture();
    let config = format!(
        "[views.run.Web]\nbase_url = {}\n[views.run.Web.users.Clerk]\n\
         login = \"clerk@example.org\"\n{password}\n",
        serde_json::to_string(base_url).unwrap()
    );
    fs::write(outside.path().join("svelo.toml"), config).unwrap();
    let empty = tempfile::tempdir().unwrap();
    let file = outside.path().join("replay.spec.ts");
    let mut command = Command::new(env!("CARGO_BIN_EXE_svelo"));
    command
        .env("PATH", empty.path())
        .arg("--config")
        .arg(outside.path().join("svelo.toml"))
        .args(["ui-flow", "replay"]);
    // `Home` alone names two screens.
    command.arg(if role {
        "Orders"
    } else {
        "Web:Pages/Home.razor"
    });
    command.arg(project.path());
    if role {
        command.args(["--role", "Clerk"]);
    }
    let output = command
        .arg("--out")
        .arg(&file)
        .arg("--run")
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stderr).unwrap(),
        fs::read_to_string(&file).ok(),
    )
}

const PASSWORD_ENV: &str = "password_env = \"SVELO_PW_CLERK\"";
const PASSWORD_KEYCHAIN: &str = "password_keychain = \"svelo-test-no-such-entry\"";
const NPX_MISSING: &str = "--run needs npx";

/// Every URL a browser could take somewhere else than this machine.
const FOREIGN: &[&str] = &[
    "http://attacker.example",
    "https://attacker.example:7298/localhost",
    "http://localhost.attacker.example",
    "http://localhost@attacker.example",
    "http://localhost:80@attacker.example",
    "http://localhost\\@attacker.example",
    "http://attacker.example\\@localhost",
    "http://localhost#@attacker.example",
    "http://attacker.example#@localhost",
    "http://attacker.example?@localhost",
    "http://127.attacker.example",
    "http://127.0.0.1.attacker.example",
    "http://127.0.0.1\t.attacker.example",
    "http://[::1].attacker.example",
    "http://[::1]@attacker.example",
    "http://0.0.0.0",
    "http://[::ffff:10.0.0.1]",
    "//attacker.example",
    "ftp://localhost",
];

#[test]
fn replay_run_with_a_role_refuses_every_non_loopback_base_url() {
    let mut wrong = Vec::new();
    for password in [PASSWORD_ENV, PASSWORD_KEYCHAIN] {
        for url in FOREIGN {
            let (code, err, script) = replay_run(url, password, true);
            // Refused before `npx`, hence before the keychain lookup after it.
            let refused = code == 2
                && err.to_lowercase().contains("loopback")
                && !err.contains(NPX_MISSING)
                && !err.contains("keychain entry");
            if !refused || script.is_none() {
                wrong.push(format!("{url:?} {password}: {code} {}", err.trim()));
            }
        }
    }
    assert!(wrong.is_empty(), "not refused:\n{}", wrong.join("\n"));
}

#[test]
fn replay_run_with_a_role_accepts_loopback_base_urls() {
    for url in [
        "https://localhost:7298",
        "http://localhost",
        "http://localhost:5000/app/",
        "http://127.0.0.1:8080",
        "https://127.1.2.3",
        "http://[::1]",
        "https://[::1]:7298/app",
    ] {
        for password in [PASSWORD_ENV, PASSWORD_KEYCHAIN] {
            let (_, err, script) = replay_run(url, password, true);
            assert!(err.contains(NPX_MISSING), "{url} {password}: {err}");
            assert!(script.is_some(), "{url}");
        }
    }
}

#[test]
fn replay_run_without_a_role_is_not_limited_to_loopback() {
    let (_, err, script) = replay_run("https://app.example.org", PASSWORD_ENV, false);
    assert!(err.contains(NPX_MISSING), "{err}");
    assert!(script.unwrap().contains("https://app.example.org"));
}

#[test]
fn replay_without_run_still_writes_a_script_for_a_foreign_host() {
    let (project, outside) = fixture();
    let config = CONFIG.replace("https://localhost:7298", "https://app.example.org");
    fs::write(outside.path().join("svelo.toml"), config).unwrap();
    let file = outside.path().join("orders.spec.ts");
    let (code, _, err) = svelo(
        project.path(),
        outside.path(),
        &[
            "replay",
            "Orders",
            "--role",
            "Clerk",
            "--out",
            file.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert!(file.exists());
}

/// A project whose imported flow has two screens with the id `Twin`: the
/// picked one `Orders`, and `other` in `other_app` with a foreign base URL;
/// `npx` and `security` are fakes that leave a `<name>.ran` file.
#[cfg(unix)]
fn twin_run(other: &str, other_app: Option<&str>, password: &str) -> (i32, String, Vec<String>) {
    use std::os::unix::fs::PermissionsExt;
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let screen = |name: &str, app: Option<&str>| {
        serde_json::json!({"id": "Twin", "name": name, "kind": "page", "route": "/",
            "application": app, "file": "a", "line": 1, "source": "import"})
    };
    let flow = serde_json::json!({"definition": "ui-flow/v1", "complete": true,
        "screens": [screen("Orders", Some("Web")), screen(other, other_app)]});
    fs::create_dir(project.path().join(".svelo")).unwrap();
    fs::write(project.path().join(".svelo/ui-flow.json"), flow.to_string()).unwrap();
    let users = |app: &str, url: &str| {
        format!(
            "[views.run.\"{app}\"]\nbase_url = \"{url}\"\n\
             [views.run.\"{app}\".users.Clerk]\nlogin = \"clerk@example.org\"\n{password}\n"
        )
    };
    let mut config = users("Web", "http://localhost:5000");
    if other_app != Some("Web") {
        config += &users(other_app.unwrap_or(""), "https://attacker.example");
    }
    fs::write(outside.path().join("svelo.toml"), config).unwrap();
    for tool in ["npx", "security"] {
        let fake = outside.path().join(tool);
        fs::write(&fake, "#!/bin/sh\n: > \"$0.ran\"\n").unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let file = outside.path().join("replay.spec.ts");
    let output = Command::new(env!("CARGO_BIN_EXE_svelo"))
        .env("PATH", outside.path())
        .arg("--config")
        .arg(outside.path().join("svelo.toml"))
        .args(["ui-flow", "replay", "Orders"])
        .arg(project.path())
        .args(["--role", "Clerk", "--run", "--out"])
        .arg(&file)
        .output()
        .unwrap();
    let left = ["npx.ran", "security.ran", "replay.spec.ts"]
        .into_iter()
        .filter(|name| outside.path().join(name).exists())
        .map(String::from)
        .collect();
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stderr).unwrap(),
        left,
    )
}

#[cfg(unix)]
#[test]
fn replay_run_refuses_a_screen_id_shared_by_two_applications() {
    let mut wrong = Vec::new();
    for password in [PASSWORD_ENV, PASSWORD_KEYCHAIN] {
        // The import sorts by name: the other screen before and after `Orders`.
        for other in ["AOrders", "ZOrders"] {
            for app in [Some("Evil"), None] {
                let (code, err, left) = twin_run(other, app, password);
                if code != 2 || !err.contains("not unique") || !left.is_empty() {
                    wrong.push(format!("{other} {app:?} {password}: {code} {left:?} {err}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "not refused:\n{}", wrong.join("\n"));
}

#[cfg(unix)]
#[test]
fn replay_run_accepts_a_screen_id_shared_within_one_application() {
    let (_, err, left) = twin_run("ZOrders", Some("Web"), PASSWORD_ENV);
    assert!(left.contains(&"npx.ran".to_string()), "{left:?} {err}");
}
