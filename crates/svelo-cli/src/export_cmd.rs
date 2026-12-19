//! Exports for other tools (ADR 0013): the Structurizr DSL of
//! `graph --format structurizr` and the arc42 document as AsciiDoc or
//! Word (`doc --arc42 --format asciidoc|docx`).
use crate::args::{Cli, Command, Format};
use crate::output::{EXIT_FOUND, EXIT_OK, analysis_error, emit, usage};
use std::path::{Path, PathBuf};
use svelo_engine::LoadedConfig;
use svelo_engine::arc42_file::{Arc42Files, Target};
use svelo_engine::core::{Graph, Report};
use svelo_engine::report::{markdown_to_asciidoc, markdown_to_docx};

const COMPACT_FORMAT_USAGE: &str =
    "invalid value 'compact' for '--format': compact is an `mcp` format";

/// Reject `--format compact` on every command other than `mcp`.
pub(crate) fn reject_compact_outside_mcp(cli: &Cli) -> Option<i32> {
    (cli.format == Format::Compact && !matches!(cli.command, Command::Mcp { .. }))
        .then(|| usage(COMPACT_FORMAT_USAGE))
}

/// The exports that run outside the shared analysis: usage errors for an
/// export format outside its command (`structurizr` belongs to `graph`,
/// `asciidoc` and `docx` to `doc --arc42`), and `graph --format structurizr`.
pub(crate) fn standalone(cli: &Cli, root: &Path) -> Option<i32> {
    let home = match (&cli.command, cli.format) {
        (Command::Graph(args), _) if args.format == Format::Structurizr => {
            return Some(graph(cli, root));
        }
        (Command::Graph(args), _) if args.service.is_some() => {
            return Some(usage("--service applies to --format structurizr only"));
        }
        (
            Command::UiFlow {
                action: Some(crate::ui_flow_run_cmd::UiFlowAction::Matrix { .. }),
                ..
            },
            Format::Csv,
        ) => return None,
        (_, Format::Csv) => {
            return Some(usage(
                "invalid value 'csv' for '--format': csv is a `ui-flow matrix` format",
            ));
        }
        (command, Format::Structurizr) => matches!(command, Command::Graph(_)),
        (command, Format::Asciidoc | Format::Docx) => matches!(command, Command::Doc(_)),
        (command, Format::Html) => matches!(command, Command::Report { .. }),
        _ => return None,
    };
    (!home).then(|| {
        usage(format!(
            "invalid value '{}' for '--format': structurizr is a graph format, asciidoc and docx are doc --arc42 formats, html is a report format",
            cli.format_name()
        ))
    })
}

/// `graph --format structurizr`: the whole topology, no graph cut.
fn graph(cli: &Cli, root: &Path) -> i32 {
    let Command::Graph(args) = &cli.command else {
        unreachable!("dispatched for graph only")
    };
    let crate::args::GraphArgs {
        focus,
        depth,
        expand,
        service,
        ..
    } = args.as_ref();
    if focus.is_some() || depth.is_some() || !expand.is_empty() {
        return usage(
            "structurizr exports the whole service topology; --focus, --depth and --expand do not apply",
        );
    }
    let analysed = svelo_engine::load_config(cli.config.as_deref(), root)
        .and_then(|loaded| svelo_engine::analyze_run(root, &loaded, cli.command.level()));
    match analysed {
        Ok(run) => structurizr(
            cli,
            root,
            service.as_deref(),
            &run.effective_config(),
            &run.graph,
        ),
        Err(e) => analysis_error(e),
    }
}

/// `doc`: the arc42 exports here, Markdown in `insights_cmd::doc`.
pub(crate) fn doc(
    cli: &Cli,
    root: &Path,
    loaded: &LoadedConfig,
    graph: &Graph,
    report: &Report,
) -> i32 {
    if let Some(code) = crate::diagram_cmd::dispatch(cli, root, loaded, graph, report) {
        return code;
    }
    let Command::Doc(args) = &cli.command else {
        unreachable!("dispatched for doc only")
    };
    let crate::args::DocArgs {
        out,
        check,
        arc42,
        chapter,
        stdout,
        ..
    } = args.as_ref();
    if !matches!(cli.format, Format::Asciidoc | Format::Docx) {
        let options = crate::insights_cmd::DocOptions {
            out: out.as_deref(),
            check: *check,
            arc42: *arc42,
            chapter: *chapter,
            stdout: *stdout,
        };
        return crate::insights_cmd::doc(cli, root, loaded, graph, report, options);
    }
    if !*arc42 {
        return usage("asciidoc and docx export the arc42 document; add --arc42");
    }
    let options = Arc42Export {
        out: out.as_deref(),
        chapter: *chapter,
        stdout: *stdout,
        check: *check,
    };
    arc42_export(cli, root, loaded, graph, report, options)
}

/// `graph --format structurizr [--service ID]`, saved as
/// `.svelo/reports/graph.dsl` like the other graph formats.
fn structurizr(
    cli: &Cli,
    root: &Path,
    service: Option<&str>,
    loaded: &LoadedConfig,
    graph: &Graph,
) -> i32 {
    let topology = match svelo_engine::analyze_services(root) {
        Ok(t) => t,
        Err(e) => return analysis_error(e),
    };
    let selected = match service.map(|s| svelo_engine::c4_service(&topology, s)) {
        Some(Err(message)) => return usage(message),
        Some(Ok(s)) => Some(s),
        None => None,
    };
    let dsl =
        match svelo_engine::structurizr_workspace(root, &loaded.config, graph, &topology, selected)
        {
            Ok(dsl) => dsl,
            Err(e) => return usage(e.to_string()),
        };
    if let Err(e) = crate::project_files::write_report(root, "graph.dsl", &dsl) {
        return analysis_error(e);
    }
    if !cli.quiet {
        emit(&dsl);
    }
    EXIT_OK
}

struct Arc42Export<'a> {
    out: Option<&'a Path>,
    chapter: Option<u8>,
    stdout: bool,
    check: bool,
}

/// `doc --arc42 --format asciidoc|docx`: the project's arc42 text, found
/// as `doc --arc42` finds it, with current generated blocks and diagrams,
/// converted; that text itself is only read.
fn arc42_export(
    cli: &Cli,
    root: &Path,
    loaded: &LoadedConfig,
    graph: &Graph,
    report: &Report,
    options: Arc42Export<'_>,
) -> i32 {
    let docx = cli.format == Format::Docx;
    if docx && options.stdout {
        return usage("docx is a binary file; write it with --out instead of --stdout");
    }
    let markdown = match markdown(root, loaded, graph, report, options.chapter) {
        Ok(m) => m,
        Err(code) => return code,
    };
    let bytes = if docx {
        markdown_to_docx(&markdown)
    } else {
        markdown_to_asciidoc(&markdown).into_bytes()
    };
    if options.stdout {
        if !cli.quiet {
            emit(&String::from_utf8_lossy(&bytes));
        }
        return EXIT_OK;
    }
    let target = match target(root, &options, docx) {
        Ok(t) => t,
        Err(code) => return code,
    };
    if options.check {
        return check(cli, &target, &bytes);
    }
    if let Err(code) = create_parent(root, &target) {
        return code;
    }
    match write_file(&target, &bytes) {
        Ok(()) => {
            if !cli.quiet {
                outln!("arc42 export written: {}", target.display());
            }
            EXIT_OK
        }
        Err(e) => analysis_error(e),
    }
}

/// The Markdown to convert, the project's arc42 text as the desktop
/// exports it (`Arc42Files::markdown`); `Err` is the exit code.
fn markdown(
    root: &Path,
    loaded: &LoadedConfig,
    graph: &Graph,
    report: &Report,
    chapter: Option<u8>,
) -> Result<String, i32> {
    let document = svelo_engine::arc42_document(root, &loaded.config, graph, report)
        .map_err(analysis_error)?;
    Arc42Files::open(root, loaded.config.arc42.diagram_format)
        .and_then(|files| files.markdown(&document, chapter))
        .map_err(usage)
}

/// The arc42 Markdown the export reads and must never overwrite.
fn source(root: &Path) -> PathBuf {
    match svelo_engine::arc42_file::find(root) {
        Some(Target::File(path)) => path,
        _ => root.join("arc42.md"),
    }
}

/// `--check`: exit 0 if `target` holds exactly `bytes`, else 1.
fn check(cli: &Cli, target: &Path, bytes: &[u8]) -> i32 {
    let current = std::fs::read(target).is_ok_and(|saved| saved == bytes);
    if !cli.quiet {
        let state = if current {
            "is current"
        } else {
            "is missing or outdated"
        };
        outln!("arc42 export {state}: {}", target.display());
    }
    if current { EXIT_OK } else { EXIT_FOUND }
}

/// The file to write: `--out`, else the name the desktop uses
/// (`export::arc42_file_name`); `Err` (exit code) for `arc42.md` itself,
/// which the export only reads.
fn target(root: &Path, options: &Arc42Export<'_>, docx: bool) -> Result<PathBuf, i32> {
    let ext = if docx { "docx" } else { "adoc" };
    let name = match options.chapter {
        Some(n) => format!("arc42-{n:02}.{ext}"),
        None => format!("arc42.{ext}"),
    };
    let target = root.join(options.out.unwrap_or(Path::new(&name)));
    if same_file(&target, &source(root)) {
        return Err(usage(OVERWRITES_ARC42));
    }
    Ok(target)
}

const OVERWRITES_ARC42: &str =
    "the export would overwrite the arc42.md it only reads; choose another --out";

/// Creates the folder of `target`, then refuses `arc42.md` once more: a
/// `..` after a new folder (`new/../arc42.md`) resolves only now. Folders
/// created for a refused target are removed again.
fn create_parent(root: &Path, target: &Path) -> Result<(), i32> {
    let parent = target.parent().unwrap_or(root);
    let created: Vec<&Path> = parent.ancestors().take_while(|p| !p.exists()).collect();
    std::fs::create_dir_all(parent).map_err(analysis_error)?;
    if same_file(target, &source(root)) {
        for dir in created {
            // Only empty folders go; `new/..` itself is never removed.
            let _ = std::fs::remove_dir(dir);
        }
        return Err(usage(OVERWRITES_ARC42));
    }
    Ok(())
}

/// Whether `a` and `b` are the same existing file, also through another
/// spelling on a case-insensitive file system or a hard link.
fn same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        matches!((std::fs::metadata(a), std::fs::metadata(b)),
            (Ok(x), Ok(y)) if (x.dev(), x.ino()) == (y.dev(), y.ino()))
    }
    #[cfg(not(unix))]
    {
        use svelo_engine::core::CanonicalPath;
        matches!((a.canonical(), b.canonical()), (Ok(x), Ok(y)) if x == y)
    }
}

/// Replace `target` (its folder exists) as a whole through a new temporary
/// file; a final symlink or other non-regular entry is refused, as `doc` does.
fn write_file(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Write};
    match std::fs::symlink_metadata(target) {
        Ok(m) if !m.is_file() => {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                format!("{} must be a regular file, not a symlink", target.display()),
            ));
        }
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let temp = target.with_file_name(format!(".svelo-export-{}.tmp", std::process::id()));
    let result = (|| {
        // create_new: the temporary name can never be a planted symlink.
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&temp, target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}
