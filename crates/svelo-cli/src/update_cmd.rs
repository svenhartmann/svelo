//! `svelo update`: arguments and output. The lookup, checks and install
//! live in `svelo_update::binary`.
use std::process::Command;

use serde_json::json;
use svelo_update::binary::Outcome;
use svelo_update::{release, sync};

use crate::args::{Cli, Format};
use crate::output::{EXIT_OK, analysis_error, emit, usage};

const TARGET: &str = release::TARGET;
const CURRENT: &str = env!("CARGO_PKG_VERSION");

pub(crate) fn run(cli: &Cli, check: bool) -> i32 {
    if !matches!(cli.format, Format::Text | Format::Json) {
        return usage("update supports text and json");
    }
    match sync::update_cli(&release::api_base(), TARGET, CURRENT, check) {
        Ok(outcome) => {
            if let Some((program, args)) = &outcome.desktop_installer
                && let Err(error) = Command::new(program).args(args).spawn()
            {
                return analysis_error(format!(
                    "update failed: cannot start desktop installer {}: {error}",
                    program.to_string_lossy()
                ));
            }
            report(cli.format, &outcome);
            EXIT_OK
        }
        Err(error) => analysis_error(format!("update failed: {error}")),
    }
}

fn report(format: Format, outcome: &Outcome) {
    if format == Format::Json {
        let value = json!({
            "current": CURRENT,
            "latest": outcome.latest,
            "target": TARGET,
            "update_available": outcome.update_available,
            "updated": outcome.updated,
            "desktop_updated": outcome.desktop_updated,
        });
        emit(&serde_json::to_string_pretty(&value).expect("update report serializes"));
    } else if outcome.updated && outcome.desktop_installer.is_some() {
        outln!(
            "Updated svelo {CURRENT} → {} and started the desktop installer.",
            outcome.latest
        );
    } else if outcome.updated && outcome.desktop_updated {
        outln!(
            "Updated svelo {CURRENT} → {} (including desktop app).",
            outcome.latest
        );
    } else if outcome.updated {
        outln!("Updated svelo {CURRENT} → {}.", outcome.latest);
    } else if outcome.update_available {
        outln!(
            "svelo {} is available (installed: {CURRENT}). Run `svelo update` to install it.",
            outcome.latest
        );
    } else {
        outln!(
            "svelo {CURRENT} is up to date (latest release: {}).",
            outcome.latest
        );
    }
}
