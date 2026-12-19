//! `svelo report`: the shareable single-file report, the same file
//! the desktop writes with File → Export → Report… (`svelo_engine::share_report`)
//! and File → Export → Interactive HTML report… (`svelo_engine::share_report_html`).
use std::path::Path;

use crate::args::{Cli, Format};
use crate::output::{EXIT_OK, analysis_error, emit, usage};

pub(crate) fn run(cli: &Cli, root: &Path, out: Option<&Path>) -> i32 {
    if !matches!(cli.format, Format::Text | Format::Html) {
        return usage("report supports --format text (Markdown) or --format html");
    }
    let made = svelo_engine::load_config(cli.config.as_deref(), root).and_then(|loaded| {
        let run = svelo_engine::analyze_run_quiet(root, &loaded, svelo_engine::Level::Module)?;
        match cli.format {
            Format::Text => svelo_engine::share_report(root, &run),
            Format::Html => svelo_engine::share_report_html(root, &run, run.config.arc42.lang),
            _ => unreachable!("checked above"),
        }
    });
    let text = match made {
        Ok(text) => text,
        Err(error) => return analysis_error(error),
    };
    match out {
        Some(path) => {
            if let Err(error) = crate::insights_cmd::write_document(path, &text) {
                return analysis_error(error);
            }
            if !cli.quiet {
                outln!("Wrote {}", path.display());
            }
        }
        None if !cli.quiet => emit(&text),
        None => {}
    }
    EXIT_OK
}
