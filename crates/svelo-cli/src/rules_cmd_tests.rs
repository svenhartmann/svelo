use std::fs;

use clap::Parser;

use crate::args::Cli;
use crate::output::{EXIT_OK, EXIT_USAGE};

#[test]
fn rules_list_and_explain_parse_and_return_expected_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("svelo.toml"),
        "[rules]\npacks = [\"microservice-autonomy@1\"]\n",
    )
    .unwrap();

    let list_cli = Cli::try_parse_from([
        "svelo",
        "--format",
        "json",
        "rules",
        "list",
        dir.path().to_str().unwrap(),
    ])
    .unwrap();
    assert_eq!(
        crate::rules_cmd::standalone(&list_cli, dir.path()),
        Some(EXIT_OK)
    );

    let explain_pack = Cli::try_parse_from([
        "svelo",
        "rules",
        "explain",
        "microservice-autonomy",
        dir.path().to_str().unwrap(),
    ])
    .unwrap();
    assert_eq!(
        crate::rules_cmd::standalone(&explain_pack, dir.path()),
        Some(EXIT_OK)
    );

    let explain_rule = Cli::try_parse_from([
        "svelo",
        "--format",
        "json",
        "rules",
        "explain",
        "microservice-autonomy/no-shared-table",
        dir.path().to_str().unwrap(),
    ])
    .unwrap();
    assert_eq!(
        crate::rules_cmd::standalone(&explain_rule, dir.path()),
        Some(EXIT_OK)
    );

    let unknown = Cli::try_parse_from([
        "svelo",
        "rules",
        "explain",
        "does-not-exist",
        dir.path().to_str().unwrap(),
    ])
    .unwrap();
    assert_eq!(
        crate::rules_cmd::standalone(&unknown, dir.path()),
        Some(EXIT_USAGE)
    );
}

#[test]
fn rules_list_renders_builtin_packs_in_alphabetical_order() {
    let enabled = std::collections::BTreeSet::new();
    let json_text = crate::rules_cmd::render_list_json(&enabled, &[]);
    let parsed: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    let names: Vec<&str> = parsed["packs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "clean-architecture",
            "ddd-boundaries",
            "hexagonal",
            "microservice-autonomy",
            "modular-monolith"
        ]
    );

    let text = crate::rules_cmd::render_list_text(&enabled, &[]);
    let positions: Vec<usize> = names
        .iter()
        .map(|name| text.find(name).unwrap_or_else(|| panic!("missing {name}")))
        .collect();
    assert!(positions.windows(2).all(|w| w[0] < w[1]), "{text}");
}

#[test]
fn cli_parsing_fits_within_one_mib_thread_stack() {
    // Linux debug test threads default to 2 MiB; parsing must stay well below 1 MiB
    // so debug builds on x86_64/arm64 never overflow the stack in clap's Command builder.
    let handle = std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            Cli::try_parse_from(["svelo", "--format", "json", "rules", "list"])
                .expect("parse rules list");
        })
        .expect("spawn bounded-stack thread");
    handle.join().expect("parse must not overflow 1 MiB stack");
}
