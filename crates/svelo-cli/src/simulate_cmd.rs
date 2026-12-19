//! `svelo simulate` (T40, Kap. 9; ADR 0031 `--brief`): virtual refactorings
//! on the module view — the CLI twin of the analysis crate's `simulate` and of
//! the MCP `simulate` tool (Kap. 10.2).

use std::path::Path;

use svelo_engine::LoadedConfig;
use svelo_engine::analysis::{SimNodeKind, SimOp, simulate};
use svelo_engine::build_project_brief;
use svelo_engine::core::Graph;

use crate::args::{Cli, Command, Format, SimOpArgs, format_label};
use crate::brief_cmd;
use crate::output::{EXIT_OK, analysis_error, emit, usage};
use crate::view_util::{effective_layers, module_cut};

/// Handler for `Command::Simulate`.
pub(crate) fn run(cli: &Cli, root: &Path, loaded: &LoadedConfig, graph: &Graph) -> i32 {
    let Command::Simulate(args) = &cli.command else {
        unreachable!("dispatched for simulate only");
    };
    let crate::args::SimulateArgs {
        sim_ops,
        format,
        brief,
        out,
        ..
    } = args.as_ref();
    if !*brief && !matches!(format, Format::Text | Format::Json) {
        return usage(format!(
            "invalid value '{}' for '--format': simulate supports text and json",
            format_label(*format)
        ));
    }
    if *brief && let Err(code) = brief_cmd::resolve_brief_format(cli, *format) {
        return code;
    }
    let ops = match parse_ops(sim_ops) {
        Ok(ops) => ops,
        Err(code) => return code,
    };
    if *brief {
        return match build_project_brief(root, loaded, graph, &ops, None) {
            Ok(doc) => brief_cmd::emit_brief(cli, &doc, *format, out.as_deref()),
            Err(err) => analysis_error(err),
        };
    }
    emit_delta(cli, *format, loaded, graph, &ops)
}

/// Parse CLI operation flags and an optional `--ops` JSON file into [`SimOp`]s.
///
/// Order: `--add-node`, `--add-edge`, `--cut`, `--move`, `--merge`, then `--ops`.
pub(crate) fn parse_ops(args: &SimOpArgs) -> Result<Vec<SimOp>, i32> {
    let mut ops = Vec::new();
    for spec in &args.add_node {
        ops.push(parse_add_node(spec)?);
    }
    push_pair_ops(
        &args.add_edge,
        ',',
        ("--add-edge", "FROM,TO"),
        |from, to| SimOp::AddEdge { from, to },
        &mut ops,
    )?;
    push_pair_ops(
        &args.cut,
        ',',
        ("--cut", "FROM,TO"),
        |from, to| SimOp::CutEdge { from, to },
        &mut ops,
    )?;
    push_pair_ops(
        &args.move_node,
        ':',
        ("--move", "NODE:PARENT"),
        |node, new_parent| SimOp::MoveNode { node, new_parent },
        &mut ops,
    )?;
    push_pair_ops(
        &args.merge,
        ',',
        ("--merge", "SURVIVOR,ABSORBED"),
        |survivor, absorbed| SimOp::Merge { survivor, absorbed },
        &mut ops,
    )?;
    if let Some(path) = args.ops.as_deref() {
        match read_ops(path) {
            Ok(file_ops) => ops.extend(file_ops),
            Err(err) => return Err(analysis_error(err)),
        }
    }
    if ops.is_empty() {
        return Err(usage(
            "no ops: use --add-node, --add-edge, --cut, --move, --merge or --ops DATEI",
        ));
    }
    Ok(ops)
}

fn parse_add_node(spec: &str) -> Result<SimOp, i32> {
    let (node, kind) = match spec.split_once(':') {
        Some((node, "file")) => (node, Some(SimNodeKind::File)),
        Some((node, "module")) => (node, Some(SimNodeKind::Module)),
        Some(_) => {
            return Err(usage(format!(
                "invalid --add-node '{spec}': expected NODE[:file|:module]"
            )));
        }
        None => (spec, None),
    };
    if node.is_empty() {
        return Err(usage(format!(
            "invalid --add-node '{spec}': expected NODE[:file|:module]"
        )));
    }
    Ok(SimOp::AddNode {
        node: node.to_string(),
        kind,
    })
}

fn push_pair_ops(
    specs: &[String],
    sep: char,
    label: (&str, &str),
    build: impl Fn(String, String) -> SimOp,
    ops: &mut Vec<SimOp>,
) -> Result<(), i32> {
    let (flag, expected) = label;
    for spec in specs {
        let Some((first, second)) = split_pair(spec, sep) else {
            return Err(usage(format!(
                "invalid {flag} '{spec}': expected {expected}"
            )));
        };
        ops.push(build(first, second));
    }
    Ok(())
}

fn emit_delta(
    cli: &Cli,
    format: Format,
    loaded: &LoadedConfig,
    graph: &Graph,
    ops: &[SimOp],
) -> i32 {
    let cut = module_cut(graph, loaded);
    let view = svelo_engine::core::aggregate(graph, &cut);
    let layers = effective_layers(&view, loaded);
    let delta = match simulate(graph, &cut, ops, &layers) {
        Ok(delta) => delta,
        Err(err) => return analysis_error(err),
    };
    if cli.quiet {
        return EXIT_OK;
    }
    match format {
        Format::Json => emit(
            &serde_json::to_string_pretty(&delta)
                .expect("SimDelta is plain data and always serializable"),
        ),
        _ => {
            outln!("resolved:   {}", join_ids(&delta.resolved_findings));
            outln!("introduced: {}", join_ids(&delta.introduced_findings));
            outln!("ACD: {:.3} -> {:.3}", delta.acd_before, delta.acd_after);
            outln!(
                "SCCs: {} -> {}",
                delta.scc_count_before,
                delta.scc_count_after
            );
        }
    }
    EXIT_OK
}

/// Split a `a<sep>b` flag value into two non-empty owned parts.
fn split_pair(spec: &str, sep: char) -> Option<(String, String)> {
    let mut parts = spec.splitn(2, sep);
    let (Some(first), Some(second)) = (parts.next(), parts.next()) else {
        return None;
    };
    if first.is_empty() || second.is_empty() {
        return None;
    }
    Some((first.to_string(), second.to_string()))
}

/// Read and parse the `--ops` JSON array (frozen T37 shape).
fn read_ops(path: &Path) -> Result<Vec<SimOp>, std::io::Error> {
    let text = std::fs::read_to_string(path)
        .map_err(|err| std::io::Error::other(format!("ops {}: {err}", path.display())))?;
    serde_json::from_str(&text).map_err(|err| {
        std::io::Error::other(format!(
            "ops {}: invalid SimOps JSON (expected the T37 array shape, e.g. \
             [{{\"cut_edge\":{{\"from\":\"a\",\"to\":\"b\"}}}}]): {err}",
            path.display()
        ))
    })
}

/// Finding-id list as one readable field.
fn join_ids(ids: &[String]) -> String {
    if ids.is_empty() {
        "-".to_string()
    } else {
        ids.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_add_node, parse_ops};
    use crate::args::SimOpArgs;
    use crate::output::EXIT_USAGE;
    use svelo_engine::analysis::{SimNodeKind, SimOp};

    fn empty_args() -> SimOpArgs {
        SimOpArgs {
            add_node: Vec::new(),
            add_edge: Vec::new(),
            cut: Vec::new(),
            move_node: Vec::new(),
            merge: Vec::new(),
            ops: None,
        }
    }

    #[test]
    fn parse_add_node_handles_suffixes_and_rejects_typos() {
        assert_eq!(
            parse_add_node("app/a.ts").unwrap(),
            SimOp::AddNode {
                node: "app/a.ts".into(),
                kind: None,
            }
        );
        assert_eq!(
            parse_add_node("app/a.ts:file").unwrap(),
            SimOp::AddNode {
                node: "app/a.ts".into(),
                kind: Some(SimNodeKind::File),
            }
        );
        assert_eq!(
            parse_add_node("app/v1.2:module").unwrap(),
            SimOp::AddNode {
                node: "app/v1.2".into(),
                kind: Some(SimNodeKind::Module),
            }
        );
        for bad in ["", ":file", ":module", "app/a.ts:", "app/a.ts:bar"] {
            assert_eq!(parse_add_node(bad).unwrap_err(), EXIT_USAGE, "{bad}");
        }
    }

    #[test]
    fn parse_ops_orders_add_before_edge_and_rejects_bad_edge() {
        let mut args = empty_args();
        args.add_node.push("app/new.ts".into());
        args.add_edge.push("app/new.ts,domain/m.ts".into());
        let ops = parse_ops(&args).unwrap();
        assert_eq!(
            ops,
            vec![
                SimOp::AddNode {
                    node: "app/new.ts".into(),
                    kind: None,
                },
                SimOp::AddEdge {
                    from: "app/new.ts".into(),
                    to: "domain/m.ts".into(),
                },
            ]
        );

        let mut bad = empty_args();
        bad.add_edge.push("no_comma".into());
        assert_eq!(parse_ops(&bad).unwrap_err(), EXIT_USAGE);
        assert_eq!(parse_ops(&empty_args()).unwrap_err(), EXIT_USAGE);
    }
}
