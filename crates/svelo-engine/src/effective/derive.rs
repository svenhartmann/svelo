//! Effective config derivation and `svelo init` TOML rendering
//! (ARCHITECTURE.md Kap. 6 steps 2 and 7, Kap. 11).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

pub(super) use svelo_analysis::suggest_depth;
use svelo_analysis::{DerivedLayers, Scc, infer_layers};
use svelo_core::{
    Config, ConfigSource, DenyCycles, Graph, LayerConfig, LayerOrigin, ProjectConfig, Report,
    SveloError,
};
pub(super) use svelo_extract::strip_root;
use svelo_extract::{SourceFile, parse_psr4, walk};

use crate::pipeline;

/// Share of the source files the derived roots must cover together.
const ROOT_COVERAGE_PERCENT: usize = 80;
/// Cap on simultaneously derived source roots.
const MAX_DERIVED_ROOTS: usize = 3;
/// Root of a project whose walk names no dominant directory.
const FALLBACK_ROOT: &str = "src";
/// Language list of a project without scannable files.
const AUTO_LANGUAGE: &str = "auto";
/// Target band for the number of visible view nodes (Kap. 11).
pub(super) const VIEW_MIN: usize = 10;
/// Upper end of the [`VIEW_MIN`] band.
pub(super) const VIEW_MAX: usize = 100;

type ProjectHints = (Vec<String>, Vec<String>, Vec<SourceFile>);

/// Kap. 6 step 2: derive `[project]` hints when not declared and return the
/// walked file list when the default exclude globs apply.
pub(super) fn derive_project(
    root: &Path,
    config: &mut Config,
    sources: &mut BTreeMap<String, ConfigSource>,
) -> Result<Option<Vec<SourceFile>>, SveloError> {
    if sources.get("project") == Some(&ConfigSource::Declared) {
        return Ok(None);
    }
    let (roots, languages, walked) = derive_project_hints_with_files(root)?;
    let prewalked = (config.project.exclude == ProjectConfig::default().exclude).then_some(walked);
    config.project.source_roots = roots;
    config.project.languages = languages;
    sources.insert("project".to_string(), ConfigSource::Derived);
    Ok(prewalked)
}

/// Kap. 6 step 7a: derive the module view depth on the finished graph when
/// `[modules]` was not declared.
pub(super) fn apply_modules_depth(
    graph: &Graph,
    config: &mut Config,
    sources: &mut BTreeMap<String, ConfigSource>,
) {
    if sources.get("modules") != Some(&ConfigSource::Declared) {
        config.modules.depth = suggest_depth(graph, VIEW_MIN, VIEW_MAX);
        sources.insert("modules".to_string(), ConfigSource::Derived);
    }
}

/// Kap. 6 step 7b: derive layers from the view/SCCs and merge per name with
/// declared layers, recording the resulting provenance.
pub(super) fn apply_layers(
    view: &Graph,
    sccs: &[Scc],
    config: &mut Config,
    sources: &mut BTreeMap<String, ConfigSource>,
) -> Option<DerivedLayers> {
    let derived = config.derive_layers.then(|| infer_layers(view, sccs));
    config.layers = merge_layers(
        &config.layers,
        derived.as_ref().map_or_else(Vec::new, |d| d.layers.clone()),
    );
    let has_declared = config
        .layers
        .iter()
        .any(|l| l.origin == LayerOrigin::Declared);
    let has_derived = config
        .layers
        .iter()
        .any(|l| l.origin == LayerOrigin::Derived);
    let source = match (has_declared, has_derived) {
        (true, true) => ConfigSource::Mixed,
        (true, false) => ConfigSource::Declared,
        (false, true) => ConfigSource::Derived,
        (false, false) => ConfigSource::Default,
    };
    sources.insert("layers".to_string(), source);
    derived
}

/// Kap. 6 step 2: source roots and languages from the project itself.
#[tracing::instrument(skip_all)]
pub(super) fn derive_project_hints(root: &Path) -> Result<(Vec<String>, Vec<String>), SveloError> {
    let (roots, languages, _) = derive_project_hints_with_files(root)?;
    Ok((roots, languages))
}

#[tracing::instrument(skip_all)]
fn derive_project_hints_with_files(root: &Path) -> Result<ProjectHints, SveloError> {
    let files = walk(root, &ProjectConfig::default().exclude)?;

    let mut per_dir: BTreeMap<&str, usize> = BTreeMap::new();
    for file in &files {
        if let Some((dir, _)) = file.rel_path.split_once('/') {
            *per_dir.entry(dir).or_default() += 1;
        }
    }
    let mut roots = ranked_roots(&per_dir, files.len());

    // A directory with `__init__.py` is a Python package, not a source root:
    // the root is the parent of its outermost package (flat layout `mypkg/`
    // → `.`), so `import mypkg.b` keeps its package name and resolves.
    roots = roots
        .into_iter()
        .map(|dir| python_package_parent(root, dir))
        .collect();
    roots.sort();
    roots.dedup();

    // A composer.json's PSR-4 directories are the authoritative roots.
    if let Ok(content) = fs::read_to_string(root.join("composer.json")) {
        let mut psr4: Vec<String> = parse_psr4(&content)
            .into_iter()
            .map(|(_, dir)| dir.trim_matches('/').to_string())
            .filter(|dir| !dir.is_empty())
            .collect();
        psr4.sort();
        psr4.dedup();
        if !psr4.is_empty() {
            roots = psr4;
        }
    }

    // A Go module's directories are package identities, not disposable source
    // roots. Preserve them even when one package holds most source files.
    if files
        .iter()
        .any(|file| file.lang == svelo_extract::Lang::Go)
        && svelo_flow_common::project_files::read_manifest(root, Path::new("go.mod"))
            .ok()
            .and_then(|source| svelo_extract::go::module_path(&source))
            .is_some()
    {
        roots = vec![".".into()];
    }

    // Stripping must never give two files of different directories one name,
    // as `cli/src/lib.rs` and `core/src/lib.rs` would under `["cli", "core"]`.
    let mut stripped = BTreeSet::new();
    if !files
        .iter()
        .all(|file| stripped.insert(strip_root(&file.rel_path, &roots)))
    {
        roots = vec![".".into()];
    }

    let mut languages: Vec<String> = files
        .iter()
        .map(|file| pipeline::lang_name(file.lang).to_string())
        .collect();
    languages.sort();
    languages.dedup();
    if languages.is_empty() {
        languages.push(AUTO_LANGUAGE.to_string());
    }
    Ok((roots, languages, files))
}

/// Kap. 6 step 7b "Korrektur pro Name": every declared entry is kept
/// (its origin forced to [`LayerOrigin::Declared`], which drives the
/// severity of [`svelo_analysis::check_layers`]); a derived entry
/// whose name no declared entry claims appends untouched.
pub(super) fn merge_layers(
    declared: &[LayerConfig],
    derived: Vec<LayerConfig>,
) -> Vec<LayerConfig> {
    let mut merged: Vec<LayerConfig> = declared
        .iter()
        .map(|entry| LayerConfig {
            origin: LayerOrigin::Declared,
            ..entry.clone()
        })
        .collect();
    let names: BTreeSet<String> = merged.iter().map(|entry| entry.name.clone()).collect();
    let appended: Vec<LayerConfig> = derived
        .into_iter()
        .filter(|entry| !names.contains(&entry.name))
        .collect();
    merged.extend(appended);
    merged
}

/// `dir` itself, or — when it holds `__init__.py` — the parent of the
/// outermost enclosing Python package (`.` for a top-level package).
fn python_package_parent(root: &Path, mut dir: String) -> String {
    while dir != "." && root.join(&dir).join("__init__.py").is_file() {
        dir = match dir.rsplit_once('/') {
            Some((parent, _)) => parent.to_string(),
            None => ".".to_string(),
        };
    }
    dir
}

/// The top-level directories by descending file count until
/// [`ROOT_COVERAGE_PERCENT`] % of `total` files are covered, capped at
/// [`MAX_DERIVED_ROOTS`], name-sorted; [`FALLBACK_ROOT`] when none
/// qualifies (empty walk or files only at the root itself).
fn ranked_roots(per_dir: &BTreeMap<&str, usize>, total: usize) -> Vec<String> {
    let mut ranked: Vec<(usize, &str)> =
        per_dir.iter().map(|(dir, count)| (*count, *dir)).collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));

    let mut chosen: Vec<&str> = Vec::new();
    let mut covered = 0usize;
    for (count, dir) in ranked {
        if chosen.len() >= MAX_DERIVED_ROOTS || covered * 100 >= total * ROOT_COVERAGE_PERCENT {
            break;
        }
        chosen.push(dir);
        covered += count;
    }
    if chosen.is_empty() {
        return vec![FALLBACK_ROOT.to_string()];
    }
    let mut roots: Vec<String> = chosen.into_iter().map(str::to_string).collect();
    roots.sort();
    roots
}

/// The measured core instability: the largest `instability` among the
/// metrics entries the bottom layer's `contains` globs name directly
/// (derived entries are `<node>/**`, which maps back one-to-one);
/// `0.0` without layers or matching metrics. Commented-out proposal
/// only, like the Lakos ACD proposal.
pub(super) fn measured_core_instability(config: &Config, report: &Report) -> f32 {
    let Some(bottom) = config
        .layers
        .iter()
        .find(|layer| layer.may_depend_on.is_empty())
    else {
        return 0.0;
    };
    let mut best = 0.0f32;
    for entry in &bottom.contains {
        let name = entry.strip_suffix("/**").unwrap_or(entry);
        if let Some(metrics) = report.metrics.get(name) {
            best = best.max(metrics.instability);
        }
    }
    best
}

/// Render the effective config as the Kap. 11 `svelo.toml` example:
/// values from `config`, provenance comments per section, the two
/// gate proposals commented out with their measured values.
pub(super) fn render_effective_toml(
    config: &Config,
    max_acd: f32,
    max_instability_core: f32,
) -> String {
    let mut out = String::new();
    render_project_and_modules(&mut out, config);
    render_layers_section(&mut out, &config.layers);
    render_rules_and_store(&mut out, config, max_acd, max_instability_core);
    render_optional_sections(&mut out, config);
    out
}

fn render_project_and_modules(out: &mut String, config: &Config) {
    let _ = writeln!(
        out,
        "# svelo.toml — abgeleitet von `svelo init` (ARCHITECTURE.md, Kap. 11)."
    );
    let _ = writeln!(
        out,
        "# Deklarierte Einträge überschreiben abgeleitete pro Name."
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "derive_layers = {}", config.derive_layers);
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "[project]                   # abgeleitet (Manifest-Sniffing + Endungs-Statistik)"
    );
    let _ = writeln!(
        out,
        "source_roots = {}",
        toml_list(&config.project.source_roots)
    );
    let _ = writeln!(
        out,
        "exclude = {}   # Default",
        toml_list(&config.project.exclude)
    );
    let _ = writeln!(
        out,
        "languages = {}          # abgeleitet",
        toml_list(&config.project.languages)
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "[modules]");
    let _ = writeln!(
        out,
        "depth = {}                   # abgeleitet (Ziel: 10–100 Sicht-Knoten)",
        config.modules.depth
    );
    let _ = writeln!(out);
}

fn render_layers_section(out: &mut String, layers: &[LayerConfig]) {
    for (index, layer) in layers.iter().enumerate() {
        if index == 0 {
            let _ = writeln!(
                out,
                "[[layers]]                  # abgeleitet: Dependency-Ranking + Namensaffinität"
            );
        } else {
            let _ = writeln!(out, "[[layers]]");
        }
        let _ = writeln!(out, "name = {}", toml_str(&layer.name));
        let _ = writeln!(out, "contains = {}", toml_list(&layer.contains));
        if layer.may_depend_on.is_empty() {
            let _ = writeln!(
                out,
                "may_depend_on = []          # unterste Schicht (keine ausgehenden Kanten)"
            );
        } else {
            let _ = writeln!(out, "may_depend_on = {}", toml_list(&layer.may_depend_on));
        }
        let _ = writeln!(out);
    }
}

fn render_rules_and_store(
    out: &mut String,
    config: &Config,
    max_acd: f32,
    max_instability_core: f32,
) {
    let deny_cycles = match config.rules.deny_cycles {
        DenyCycles::Module => "module",
        DenyCycles::File => "file",
        DenyCycles::Off => "off",
    };
    let acd = format!("{max_acd:.2}");
    let instability = format!("{max_instability_core:.2}");

    let _ = writeln!(out, "[rules]");
    let _ = writeln!(
        out,
        "deny_cycles = \"{deny_cycles}\"      # Intent (Default)"
    );
    let _ = writeln!(
        out,
        "max_scc_size = {}            # Intent (Default)",
        config.rules.max_scc_size
    );
    let _ = writeln!(out, "baseline = {}", toml_str(&config.rules.baseline));
    let _ = writeln!(
        out,
        "# max_acd = {acd:<4}                  # gemessen: {acd} — Gate-Vorschlag von init (0 = aus)"
    );
    let _ = writeln!(
        out,
        "# max_instability_core = {instability:<4}     # gemessene Core-Instabilität — Gate-Vorschlag (0 = aus)"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "[store]                     # Default");
    let _ = writeln!(out, "db = {}", toml_str(&config.store.db));
    let _ = writeln!(out, "sync_on_check = {}", config.store.sync_on_check);
}

fn render_optional_sections(out: &mut String, config: &Config) {
    let _ = writeln!(
        out,
        "\n[review]\n{}",
        toml::to_string(&config.review).expect("review settings are TOML values")
    );
    let _ = writeln!(
        out,
        "[performance]\n{}",
        toml::to_string(&config.performance).expect("performance settings are TOML values")
    );
    for rule in &config.dependency_rules {
        let _ = writeln!(
            out,
            "[[dependency_rules]]\n{}",
            toml::to_string(rule).expect("dependency rule is a TOML value")
        );
    }
    for rule in &config.ownership_rules {
        let _ = writeln!(
            out,
            "[[ownership_rules]]\n{}",
            toml::to_string(rule).expect("ownership rule is a TOML value")
        );
    }
    let mut architecture = toml::Table::new();
    architecture.insert(
        "architecture".into(),
        toml::Value::try_from(&config.architecture).expect("architecture context is a TOML value"),
    );
    let _ = writeln!(
        out,
        "{}",
        toml::to_string(&architecture).expect("architecture settings are TOML values")
    );
}

/// A TOML basic string with `\` and `"` escaped.
pub(super) fn toml_str(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A TOML inline array of strings.
pub(super) fn toml_list(values: &[String]) -> String {
    let items: Vec<String> = values.iter().map(|value| toml_str(value)).collect();
    format!("[{}]", items.join(", "))
}
