//! The doctor lists which external packages the current OS needs for full features.
use serde_json::Value;
use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(assert_cmd::cargo::cargo_bin!("svelo"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn doctor_json_reports_every_required_tool_with_status_and_hint() {
    let out = run(&["doctor", "--format", "json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["os"], std::env::consts::OS);
    let tools = value["tools"].as_array().expect("tools array");
    let names: Vec<_> = tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    for required in ["git", "java", "dotnet", "node", "python3", "rust-analyzer"] {
        assert!(names.contains(&required), "{required} must be reported");
    }
    for tool in tools {
        let status = tool["status"].as_str().expect("status");
        assert!(matches!(status, "available" | "missing"), "{tool:?}");
        assert!(!tool["feature"].as_str().expect("feature").is_empty());
        if status == "available" {
            let version = tool["version"].as_str().expect("version");
            assert!(
                !version.is_empty(),
                "an available tool reports its version: {tool:?}"
            );
            assert!(
                !version.starts_with("Picked up "),
                "launcher noise must not masquerade as the version: {tool:?}"
            );
        } else {
            let hint = tool["hint"].as_str().expect("missing tool needs a hint");
            assert!(!hint.is_empty(), "{tool:?}");
        }
    }
    // The test hosts all provide git; a missing git would mask real regressions.
    let git = tools.iter().find(|t| t["name"] == "git").unwrap();
    assert_eq!(git["status"], "available");
}

#[test]
fn doctor_text_exits_zero_even_with_missing_optional_tools() {
    let out = run(&["doctor"]);
    assert!(
        out.status.success(),
        "doctor must never fail the shell: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    for required in ["git", "java", "dotnet", "node", "python3", "rust-analyzer"] {
        assert!(text.contains(required), "{required} missing from: {text}");
    }
}

// SPEC: R5
#[cfg(unix)]
#[test]
fn doctor_dotnet_probe_opts_out_of_telemetry_and_leaves_cwd_clean() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let marker = dir.path().join("dotnet-env.txt");
    let stub = bin.join("dotnet");
    let script = "#!/bin/sh\n\
cat <<EOF > \"$SVELO_TEST_DOTNET_MARKER\"\n\
DOTNET_CLI_TELEMETRY_OPTOUT=${DOTNET_CLI_TELEMETRY_OPTOUT:-<unset>}\n\
DOTNET_SKIP_FIRST_TIME_EXPERIENCE=${DOTNET_SKIP_FIRST_TIME_EXPERIENCE:-<unset>}\n\
DOTNET_NOLOGO=${DOTNET_NOLOGO:-<unset>}\n\
EOF\n\
echo \"9.0.100-stub\"\n";
    std::fs::write(&stub, script).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut paths = vec![bin];
    if let Some(existing) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&existing));
    }
    let path_env = std::env::join_paths(paths).unwrap();

    let out = Command::new(assert_cmd::cargo::cargo_bin!("svelo"))
        .args(["doctor", "--format", "json"])
        .current_dir(dir.path())
        .env("PATH", path_env)
        .env("SVELO_TEST_DOTNET_MARKER", &marker)
        .env_remove("DOTNET_CLI_TELEMETRY_OPTOUT")
        .env_remove("DOTNET_SKIP_FIRST_TIME_EXPERIENCE")
        .env_remove("DOTNET_NOLOGO")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    let dotnet = value["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .find(|t| t["name"] == "dotnet")
        .expect("dotnet entry");
    assert_eq!(dotnet["status"], "available");
    assert_eq!(dotnet["version"], "9.0.100-stub");
    assert!(
        !dir.path().join("Library").exists(),
        "doctor must not create Library/ in working directory"
    );

    let recorded = std::fs::read_to_string(&marker).expect("stub wrote marker");
    let lines: Vec<&str> = recorded.lines().collect();
    assert_eq!(
        lines,
        vec![
            "DOTNET_CLI_TELEMETRY_OPTOUT=1",
            "DOTNET_SKIP_FIRST_TIME_EXPERIENCE=1",
            "DOTNET_NOLOGO=1",
        ],
        "dotnet probe must set all telemetry opt-out env vars"
    );
}
