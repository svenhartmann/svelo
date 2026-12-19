//! Synonym rules, Synonyms API sets (`_synonyms/<id>`) and local `synonyms_path` files.
//! Trust boundary: local files are read only below `ctx.root` through `ctx.read` (no symlinks,
//! no absolute paths, no `..` escaping); escaping paths become an explicit gap.
use crate::analysis::search_analysis_parts;
use crate::context::{SearchContext, SourceOutput};
use crate::findings::{EsGap, es_gap};
use serde_json::Value;
use svelo_core::{SearchArtifact, SearchIndexDetail, SearchReference, ServiceTopology};

const MAX_STORED_RULES: usize = 50;
const MAX_SAMPLE_RULES: usize = 20;

/// One parsed Solr/WordNet synonym rule line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynonymRule {
    pub id: Option<String>,
    pub text: String,
    /// True when the rule uses explicit mapping syntax (`a, b => c`).
    pub explicit: bool,
    /// True when any term contains whitespace (multi-word synonym; needs `synonym_graph`).
    pub multi_word: bool,
}

/// Summary of one `synonym` or `synonym_graph` token filter on an index or template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynonymFilterInfo {
    pub name: String,
    pub kind_type: String,
    pub synonyms_set: Option<String>,
    pub synonyms_path: Option<String>,
    pub inline_rules: Vec<SynonymRule>,
    pub file_path: Option<String>,
    pub file_rules: Vec<SynonymRule>,
    pub updateable: bool,
    /// True when a legacy `synonym` filter carries multi-word rules (ES recommends `synonym_graph`).
    pub multi_word_with_legacy: bool,
}

/// Parses synonym lines (Solr `a, b => c` or `a, b, c`), skipping comments (`#`) and blanks.
pub fn parse_synonym_rules(lines: &[&str]) -> Vec<SynonymRule> {
    lines
        .iter()
        .filter_map(|line| parse_rule(None, line))
        .collect()
}

pub(crate) fn parse_rule(id: Option<String>, line: &str) -> Option<SynonymRule> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let explicit = trimmed.contains("=>");
    let multi_word = trimmed
        .split("=>")
        .flat_map(|side| side.split(','))
        .map(str::trim)
        .any(|term| term.contains(char::is_whitespace));
    Some(SynonymRule {
        id,
        text: trimmed.to_owned(),
        explicit,
        multi_word,
    })
}

/// Returns parsed synonym filter details for every `synonym` / `synonym_graph` filter in `detail`.
pub fn synonym_filters(detail: &SearchIndexDetail) -> Vec<SynonymFilterInfo> {
    search_analysis_parts(detail)
        .into_iter()
        .filter(|p| p.kind == "filter")
        .filter_map(|p| filter_info(&p.name, p.kind_type.as_deref(), &p.definition, detail))
        .collect()
}

fn filter_info(
    name: &str,
    kind_type: Option<&str>,
    definition: &str,
    detail: &SearchIndexDetail,
) -> Option<SynonymFilterInfo> {
    let obj = serde_json::from_str::<Value>(definition)
        .ok()
        .and_then(|v| v.as_object().cloned())?;
    let ty = kind_type.unwrap_or_default();
    let is_syn = matches!(ty, "synonym" | "synonym_graph")
        || ["synonyms", "synonyms_path", "synonyms_set"]
            .iter()
            .any(|k| obj.contains_key(*k));
    if !is_syn {
        return None;
    }
    let synonyms_set = obj
        .get("synonyms_set")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let synonyms_path = obj
        .get("synonyms_path")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let inline_rules = inline_rules_of(obj.get("synonyms"));
    let file_path = detail
        .declared
        .get(&format!("synonyms_file.{name}"))
        .cloned();
    let file_rules = detail
        .declared
        .get(&format!("synonyms_file_sample.{name}"))
        .map(|s| parse_synonym_rules(&s.lines().collect::<Vec<_>>()))
        .unwrap_or_default();
    let updateable = obj
        .get("updateable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let has_multi = inline_rules.iter().chain(&file_rules).any(|r| r.multi_word);
    Some(SynonymFilterInfo {
        name: name.to_owned(),
        kind_type: ty.to_owned(),
        synonyms_set,
        synonyms_path,
        inline_rules,
        file_path,
        file_rules,
        updateable,
        multi_word_with_legacy: ty == "synonym" && has_multi,
    })
}

fn inline_rules_of(val: Option<&Value>) -> Vec<SynonymRule> {
    match val {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|s| parse_rule(None, s))
            .collect(),
        Some(Value::String(s)) => parse_rule(None, s).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Builds the detail of a `synonyms_set` body (`{ "synonyms_set": [{ "id", "synonyms" }] }`).
pub(crate) fn set_detail(o: &serde_json::Map<String, Value>) -> SearchIndexDetail {
    let mut d = SearchIndexDetail::default();
    let items = o
        .get("synonyms_set")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut total = 0usize;
    let mut multi = 0usize;
    for (idx, item) in items.iter().enumerate() {
        let Some(m) = item.as_object() else { continue };
        let Some(raw) = m.get("synonyms").and_then(Value::as_str) else {
            continue;
        };
        let id = m.get("id").and_then(Value::as_str).map(str::to_owned);
        let Some(rule) = parse_rule(id, raw) else {
            continue;
        };
        total += 1;
        multi += usize::from(rule.multi_word);
        if total <= MAX_STORED_RULES {
            let key = rule
                .id
                .as_deref()
                .map(|id| format!("rule.{id}"))
                .unwrap_or_else(|| format!("rule.{idx}"));
            d.declared.insert(key, rule.text);
        }
    }
    d.settings.insert("rule_count".into(), total.to_string());
    if multi > 0 {
        d.settings
            .insert("multi_word_rules".into(), multi.to_string());
    }
    d
}

/// Adds `synonyms_set` references and reads local `synonyms_path` files below `ctx.root`.
pub(crate) fn enrich_outputs(ctx: &SearchContext, outputs: &mut [SourceOutput]) -> SourceOutput {
    let mut gaps = ServiceTopology {
        complete: true,
        ..Default::default()
    };
    for out in outputs.iter_mut() {
        for a in &mut out.artifacts {
            enrich_artifact(ctx, a, &mut gaps);
        }
    }
    SourceOutput::from_scratch(gaps)
}

fn enrich_artifact(ctx: &SearchContext, a: &mut SearchArtifact, gaps: &mut ServiceTopology) {
    let folder = a
        .evidence
        .first()
        .and_then(|e| e.file.rsplit_once('/').map(|(d, _)| d))
        .unwrap_or("");
    let file = a
        .evidence
        .first()
        .map(|e| e.file.clone())
        .unwrap_or_default();
    let Some(detail) = a.detail.as_mut() else {
        return;
    };
    let filters: Vec<(String, Option<String>, Option<String>)> = detail
        .analysis
        .iter()
        .filter(|an| an.kind == "filter")
        .filter_map(|an| {
            let v: Value = serde_json::from_str(&an.definition).ok()?;
            let set = v
                .get("synonyms_set")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let path = v
                .get("synonyms_path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            (set.is_some() || path.is_some()).then(|| (an.name.clone(), set, path))
        })
        .collect();
    for (name, set, path) in filters {
        if let Some(set_id) = set {
            let r = SearchReference {
                kind: "synonyms_set".into(),
                name: set_id,
            };
            if !a.references.contains(&r) {
                a.references.push(r);
            }
        }
        if let Some(raw_path) = path {
            let loc = (folder, file.as_str());
            load_synonym_file(ctx, detail, &name, &raw_path, loc, gaps);
        }
    }
}

fn load_synonym_file(
    ctx: &SearchContext,
    detail: &mut SearchIndexDetail,
    filter_name: &str,
    raw_path: &str,
    (folder, evidence_file): (&str, &str),
    gaps: &mut ServiceTopology,
) {
    if is_unsafe_path(raw_path) {
        es_gap(gaps, EsGap::DefinitionUnread, evidence_file, None, &[]);
        return;
    }
    let candidates = [
        resolve_below(folder, raw_path),
        resolve_below("", raw_path),
        resolve_below("config", raw_path),
    ];
    if candidates.iter().all(Option::is_none) {
        es_gap(gaps, EsGap::DefinitionUnread, evidence_file, None, &[]);
        return;
    }
    let found = candidates.into_iter().flatten().find_map(|rel| {
        let text = (ctx.read)(ctx.root, &ctx.root.join(&rel))?;
        Some((rel, text))
    });
    let Some((rel, text)) = found else {
        return;
    };
    let lines: Vec<&str> = text.lines().collect();
    let rules = parse_synonym_rules(&lines);
    let multi = rules.iter().filter(|r| r.multi_word).count();
    detail
        .declared
        .insert(format!("synonyms_file.{filter_name}"), rel);
    detail.declared.insert(
        format!("synonyms_file_rules.{filter_name}"),
        rules.len().to_string(),
    );
    if multi > 0 {
        detail.declared.insert(
            format!("synonyms_file_multi_word.{filter_name}"),
            multi.to_string(),
        );
    }
    let sample: Vec<&str> = rules
        .iter()
        .take(MAX_SAMPLE_RULES)
        .map(|r| r.text.as_str())
        .collect();
    if !sample.is_empty() {
        detail.declared.insert(
            format!("synonyms_file_sample.{filter_name}"),
            sample.join("\n"),
        );
    }
}

fn is_unsafe_path(path: &str) -> bool {
    path.starts_with(['/', '~']) || path.contains(['\\', '$', ':'])
}

fn resolve_below(dir: &str, path: &str) -> Option<String> {
    if is_unsafe_path(path) {
        return None;
    }
    let mut parts: Vec<&str> = dir
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(seg),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_solr_rules_and_detects_multi_word_and_explicit() {
        let rules = parse_synonym_rules(&[
            "# comment",
            "",
            "laptop, notebook",
            "ny, new york => new york city",
        ]);
        assert_eq!(rules.len(), 2);
        assert!(!rules[0].explicit && !rules[0].multi_word);
        assert!(rules[1].explicit && rules[1].multi_word);
    }
}
