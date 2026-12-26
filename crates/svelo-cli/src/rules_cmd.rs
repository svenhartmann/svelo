//! `svelo rules list|explain` and fitness baseline helpers (ADR 0032).

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Value, json};
use svelo_engine::analysis::Baseline;
use svelo_engine::core::{
    Config, CustomRule, Graph, PackDef, PackRuleTemplate, Report, builtin_packs, resolve_pack,
};
use svelo_engine::{
    LoadedConfig, baseline_fitness_ids, effective_rules, effective_slot_globs,
    evaluate_fitness_rules, load_config,
};

use crate::args::{Cli, Command, Format, RulesAction};
use crate::output::{EXIT_FOUND, EXIT_OK, analysis_error, emit, to_pretty_json, usage};

pub(crate) fn standalone(cli: &Cli, root: &Path) -> Option<i32> {
    let Command::Rules { action } = &cli.command else {
        return None;
    };
    Some(run(cli, root, action))
}

pub(crate) fn run(cli: &Cli, root: &Path, action: &RulesAction) -> i32 {
    if !matches!(cli.format, Format::Text | Format::Json) {
        return usage(format!(
            "invalid value '{}' for '--format': rules supports text and json",
            cli.format_name()
        ));
    }
    let config = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded.config,
        Err(err) => return analysis_error(err),
    };
    match action {
        RulesAction::List { .. } => run_list(cli, &config),
        RulesAction::Explain { target, .. } => run_explain(cli, &config, target),
    }
}

fn run_list(cli: &Cli, config: &Config) -> i32 {
    let active_rules = match effective_rules(&config.rules) {
        Ok(rules) => rules,
        Err(err) => return analysis_error(err),
    };
    let enabled: BTreeSet<&str> = config
        .rules
        .packs
        .iter()
        .filter_map(|spec| resolve_pack(spec).ok().map(|p| p.name))
        .collect();
    if cli.format == Format::Json {
        emit(&render_list_json(&enabled, &active_rules));
    } else if !cli.quiet {
        emit(&render_list_text(&enabled, &active_rules));
    }
    EXIT_OK
}

pub(crate) fn render_list_json(enabled: &BTreeSet<&str>, active_rules: &[CustomRule]) -> String {
    let mut sorted: Vec<_> = builtin_packs().iter().collect();
    sorted.sort_by_key(|pack| pack.name);
    let packs: Vec<Value> = sorted
        .into_iter()
        .map(|pack| {
            json!({
                "name": pack.name,
                "version": pack.version,
                "spec": format!("{}@{}", pack.name, pack.version),
                "enabled": enabled.contains(pack.name),
                "rule_count": pack.rules.len(),
                "slots": pack.slots.iter().map(|s| s.name).collect::<Vec<_>>(),
                "summary": pack.summary,
            })
        })
        .collect();
    let active: Vec<Value> = active_rules.iter().map(rule_summary_json).collect();
    to_pretty_json(&json!({ "packs": packs, "active_rules": active }))
}

pub(crate) fn render_list_text(enabled: &BTreeSet<&str>, active_rules: &[CustomRule]) -> String {
    let mut sorted: Vec<_> = builtin_packs().iter().collect();
    sorted.sort_by_key(|pack| pack.name);
    let mut out = String::from("Built-in rule packs:\n");
    for pack in sorted {
        let mark = if enabled.contains(pack.name) {
            " [enabled]"
        } else {
            ""
        };
        let slots: Vec<&str> = pack.slots.iter().map(|s| s.name).collect();
        out.push_str(&format!(
            "  {}@{} ({} rules, slots: {}){} — {}\n",
            pack.name,
            pack.version,
            pack.rules.len(),
            slots.join(", "),
            mark,
            pack.summary
        ));
    }
    if !active_rules.is_empty() {
        out.push_str("\nActive rules:\n");
        for rule in active_rules {
            let kind = rule.kind.map_or("unknown", |k| k.as_str());
            let sev = format!("{:?}", rule.severity).to_ascii_lowercase();
            out.push_str(&format!("  {} [{} | {}]\n", rule.id, sev, kind));
        }
    }
    out
}

fn run_explain(cli: &Cli, config: &Config, target: &str) -> i32 {
    if let Ok(pack) = resolve_pack(target) {
        return explain_pack(cli, config, pack);
    }
    for pack in builtin_packs() {
        if let Some(template) = pack.rule(target) {
            return explain_pack_rule(cli, config, pack, template);
        }
    }
    if let Some(custom) = config.rules.custom.iter().find(|r| r.id == target) {
        return explain_custom_rule(cli, custom);
    }
    let valid_packs: Vec<&str> = builtin_packs().iter().map(|p| p.name).collect();
    let valid_rules: Vec<&str> = builtin_packs()
        .iter()
        .flat_map(|p| p.rules.iter().map(|r| r.id))
        .collect();
    usage(format!(
        "unknown pack or rule {target:?}\nvalid packs: {}\nvalid pack rules: {}",
        valid_packs.join(", "),
        valid_rules.join(", ")
    ))
}

fn explain_pack(cli: &Cli, config: &Config, pack: &PackDef) -> i32 {
    let first_slot = pack.slots.first().map_or("slot", |s| s.name);
    let example = format!(
        "[rules]\npacks = [\"{}@{}\"]\n\n[rules.pack_mapping.{}]\n{first_slot} = [\"src/{first_slot}/**\"]\n",
        pack.name, pack.version, pack.name,
    );
    if cli.format == Format::Json {
        emit(&render_explain_pack_json(config, pack, &example));
    } else if !cli.quiet {
        emit(&render_explain_pack_text(config, pack, &example));
    }
    EXIT_OK
}

fn render_explain_pack_json(config: &Config, pack: &PackDef, example: &str) -> String {
    let mapping = &config.rules.pack_mapping;
    let overrides = &config.rules.pack_overrides;
    let slots: Vec<Value> = pack
        .slots
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "description": s.description,
                "default_globs": s.default_globs,
                "effective_globs": effective_slot_globs(pack, s.name, mapping),
            })
        })
        .collect();
    let rules: Vec<Value> = pack
        .rules
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "kind": r.kind.as_str(),
                "default_severity": format!("{:?}", r.severity).to_ascii_lowercase(),
                "effective_severity": effective_rule_severity(r, overrides),
                "disabled": overrides.disabled.iter().any(|id| id == r.id),
                "message": r.message,
            })
        })
        .collect();
    to_pretty_json(&json!({
        "kind": "pack",
        "name": pack.name,
        "version": pack.version,
        "summary": pack.summary,
        "rationale": pack.rationale,
        "slots": slots,
        "rules": rules,
        "example_toml": example,
    }))
}

fn render_explain_pack_text(config: &Config, pack: &PackDef, example: &str) -> String {
    let mapping = &config.rules.pack_mapping;
    let overrides = &config.rules.pack_overrides;
    let mut out = format!(
        "{}@{}\n{}\n\nRationale:\n  {}\n\nSlots:\n",
        pack.name, pack.version, pack.summary, pack.rationale
    );
    for slot in pack.slots {
        let eff = effective_slot_globs(pack, slot.name, mapping);
        out.push_str(&format!(
            "  {} — {}\n    default:   {:?}\n    effective: {:?}\n",
            slot.name, slot.description, slot.default_globs, eff
        ));
    }
    out.push_str("\nRules:\n");
    for r in pack.rules {
        let status = if overrides.disabled.iter().any(|id| id == r.id) {
            "disabled"
        } else {
            effective_rule_severity(r, overrides)
        };
        out.push_str(&format!(
            "  {} [{} | {}] — {}\n",
            r.id,
            status,
            r.kind.as_str(),
            r.message
        ));
    }
    out.push_str(&format!("\nExample svelo.toml:\n{example}"));
    out
}

fn explain_pack_rule(
    cli: &Cli,
    config: &Config,
    pack: &PackDef,
    template: &PackRuleTemplate,
) -> i32 {
    let eff = effective_rule_severity(template, &config.rules.pack_overrides);
    let disabled = config
        .rules
        .pack_overrides
        .disabled
        .iter()
        .any(|id| id == template.id);
    if cli.format == Format::Json {
        emit(&to_pretty_json(&json!({
            "kind": "pack_rule",
            "pack": format!("{}@{}", pack.name, pack.version),
            "id": template.id,
            "rule_kind": template.kind.as_str(),
            "default_severity": format!("{:?}", template.severity).to_ascii_lowercase(),
            "effective_severity": eff,
            "disabled": disabled,
            "message": template.message,
        })));
        return EXIT_OK;
    }
    if !cli.quiet {
        emit(&format!(
            "{} (pack {}@{})\n  kind: {}\n  severity: {}{}\n  message: {}\n",
            template.id,
            pack.name,
            pack.version,
            template.kind.as_str(),
            eff,
            if disabled { " (disabled)" } else { "" },
            template.message
        ));
    }
    EXIT_OK
}

fn explain_custom_rule(cli: &Cli, rule: &CustomRule) -> i32 {
    if cli.format == Format::Json {
        emit(&to_pretty_json(&json!({
            "kind": "custom_rule",
            "rule": rule,
        })));
        return EXIT_OK;
    }
    if !cli.quiet {
        let kind = rule.kind.map_or("unknown", |k| k.as_str());
        let sev = format!("{:?}", rule.severity).to_ascii_lowercase();
        emit(&format!(
            "{} (custom)\n  kind: {kind}\n  severity: {sev}\n  message: {}\n",
            rule.id, rule.message
        ));
    }
    EXIT_OK
}

fn rule_summary_json(rule: &CustomRule) -> Value {
    let source = if rule.id.contains('/') {
        "pack"
    } else {
        "custom"
    };
    json!({
        "id": rule.id,
        "kind": rule.kind.map_or("unknown", |k| k.as_str()),
        "severity": format!("{:?}", rule.severity).to_ascii_lowercase(),
        "source": source,
        "message": rule.message,
    })
}

fn effective_rule_severity(
    template: &PackRuleTemplate,
    overrides: &svelo_engine::core::PackOverridesConfig,
) -> &'static str {
    if overrides.warn.iter().any(|id| id == template.id) {
        "warn"
    } else if overrides.error.iter().any(|id| id == template.id) {
        "error"
    } else {
        match template.severity {
            svelo_engine::core::FitnessSeverity::Error => "error",
            svelo_engine::core::FitnessSeverity::Warn => "warn",
        }
    }
}

pub(crate) struct BaselineContext<'a> {
    pub(crate) cli: &'a Cli,
    pub(crate) root: &'a Path,
    pub(crate) loaded: &'a LoadedConfig,
    pub(crate) graph: &'a Graph,
    pub(crate) report: &'a Report,
    pub(crate) cycle_hashes: &'a std::collections::BTreeMap<String, String>,
}

/// `svelo baseline write` with cycle, convention, and fitness rule ids.
pub(crate) fn run_baseline_write(ctx: &BaselineContext<'_>, file: Option<&Path>) -> i32 {
    let hashes: BTreeSet<String> = ctx.cycle_hashes.values().cloned().collect();
    let conventions = svelo_engine::baseline_convention_ids(
        &svelo_engine::view_conventions::convention_findings(ctx.root, &ctx.loaded.config),
    );
    let fitness_rules = match collect_fitness_ids(ctx.root, ctx.loaded, ctx.graph, ctx.report) {
        Ok(ids) => ids,
        Err(err) => return analysis_error(err),
    };
    let quality_goals = svelo_engine::baseline_goal_ids(&svelo_engine::goal_gate_findings(
        ctx.root,
        &ctx.loaded.config,
        ctx.graph,
        ctx.report,
        false,
    ));
    let baseline = Baseline {
        schema_version: 1,
        hashes,
        conventions,
        fitness_rules,
        quality_goals,
    };
    let written = match crate::check_cmd::write_baseline(ctx.root, ctx.loaded, file, &baseline) {
        Ok(path) => path,
        Err(err) => return analysis_error(err),
    };
    if !ctx.cli.quiet {
        if baseline.fitness_rules.is_empty() {
            outln!(
                "wrote {} cycle hashes and {} convention ids to {}",
                baseline.hashes.len(),
                baseline.conventions.len(),
                written.display()
            );
        } else {
            outln!(
                "wrote {} cycle hashes, {} convention ids, and {} fitness rule ids to {}",
                baseline.hashes.len(),
                baseline.conventions.len(),
                baseline.fitness_rules.len(),
                written.display()
            );
        }
    }
    EXIT_OK
}

/// `svelo baseline diff` comparing cycles and (when present) fitness rule ids.
pub(crate) fn run_baseline_diff(ctx: &BaselineContext<'_>, file: Option<&Path>) -> i32 {
    let baseline = match crate::check_cmd::load_baseline(ctx.root, ctx.loaded, file) {
        Ok(b) => b,
        Err(err) => return analysis_error(err),
    };
    let current_hashes: BTreeSet<String> = ctx.cycle_hashes.values().cloned().collect();
    let added: Vec<(&String, &String)> = ctx
        .cycle_hashes
        .iter()
        .filter(|(_, h)| !baseline.hashes.contains(*h))
        .collect();
    let removed: Vec<&String> = baseline
        .hashes
        .iter()
        .filter(|h| !current_hashes.contains(*h))
        .collect();
    let (fit_added, fit_removed) =
        match diff_fitness_ids(ctx.root, ctx.loaded, ctx.graph, ctx.report, &baseline) {
            Ok(delta) => delta,
            Err(err) => return analysis_error(err),
        };
    if !ctx.cli.quiet {
        print_baseline_diff(
            &added,
            &removed,
            &fit_added,
            &fit_removed,
            ctx.cycle_hashes.len(),
        );
    }
    if added.is_empty() && fit_added.is_empty() {
        EXIT_OK
    } else {
        EXIT_FOUND
    }
}

fn print_baseline_diff(
    added: &[(&String, &String)],
    removed: &[&String],
    fit_added: &[String],
    fit_removed: &[String],
    accepted_cycles: usize,
) {
    for (id, hash) in added {
        outln!("ADDED {id} {hash}");
    }
    for hash in removed {
        outln!("REMOVED {hash}");
    }
    for id in fit_added {
        outln!("ADDED fitness {id}");
    }
    for id in fit_removed {
        outln!("REMOVED fitness {id}");
    }
    if added.is_empty() && removed.is_empty() && fit_added.is_empty() && fit_removed.is_empty() {
        outln!("baseline matches: {accepted_cycles} cycles accepted");
    }
}

fn collect_fitness_ids(
    root: &Path,
    loaded: &LoadedConfig,
    graph: &Graph,
    report: &Report,
) -> Result<BTreeSet<String>, String> {
    if !loaded.config.rules.has_fitness_rules() {
        return Ok(BTreeSet::new());
    }
    let findings = evaluate_fitness_rules(root, &loaded.config, graph, report)
        .map_err(|err| err.to_string())?;
    Ok(baseline_fitness_ids(&findings))
}

fn diff_fitness_ids(
    root: &Path,
    loaded: &LoadedConfig,
    graph: &Graph,
    report: &Report,
    baseline: &Baseline,
) -> Result<(Vec<String>, Vec<String>), String> {
    if !loaded.config.rules.has_fitness_rules() && baseline.fitness_rules.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let current = collect_fitness_ids(root, loaded, graph, report)?;
    let added = current
        .difference(&baseline.fitness_rules)
        .cloned()
        .collect();
    let removed = baseline
        .fitness_rules
        .difference(&current)
        .cloned()
        .collect();
    Ok((added, removed))
}
