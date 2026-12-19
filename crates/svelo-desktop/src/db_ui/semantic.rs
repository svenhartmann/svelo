//! Dynamic `Semantic models` sub-tab in the Data view for Apache Ossie (ADR 0027):
//! renders semantic models, datasets/fields, join relationships, SQL metrics,
//! AI context and correlation findings as `DbRel` lines.
use std::collections::HashSet;

use svelo_engine::core::{SemanticDataset, SemanticModel, ServiceTopology};

use super::objects::{Line, line};

/// Sub-item identifier in `DbModel.engines`.
pub const SUB_ITEM: &str = "semantic_models";

/// Build flat `DbRel` lines for the `Semantic models` sub-tab.
pub fn lines(t: &ServiceTopology, open: &HashSet<String>) -> Vec<Line> {
    let mut out = Vec::new();
    for m in &t.semantic_models.models {
        model_block(m, open, &mut out);
    }
    for f in &t.semantic_models.findings {
        out.push(line(
            3,
            &format!("{} · {}.{}", f.kind, f.model, f.subject),
            &f.message,
        ));
    }
    out
}

/// Inline Apache Ossie badge lines for a relational table, if backed by a dataset.
pub fn table_badges(t: &ServiceTopology, table_name: &str, out: &mut Vec<Line>) {
    for m in &t.semantic_models.models {
        for ds in &m.datasets {
            if ds.table.eq_ignore_ascii_case(table_name) {
                out.push(Line {
                    file: m.file.clone(),
                    line: ds.line as i32,
                    clickable: !m.file.is_empty() && !m.file.contains(':'),
                    ..line(10, &format!("Ossie {}.{}", m.name, ds.name), &ds.source)
                });
            }
        }
    }
}

fn model_block(m: &SemanticModel, open: &HashSet<String>, out: &mut Vec<Line>) {
    out.push(line(0, &format!("{} (Ossie {})", m.name, m.version), ""));
    if let Some(d) = &m.description {
        out.push(line(1, "description", d));
    }
    if let Some(ai) = &m.ai_context {
        out.push(line(1, "ai_context", ai));
    }
    for ds in &m.datasets {
        dataset_rows(m, ds, open, out);
    }
    for rel in &m.relationships {
        let keys: Vec<String> = rel
            .keys
            .iter()
            .map(|k| format!("{}={}", k.left_field, k.right_field))
            .collect();
        let card = rel.cardinality.as_deref().unwrap_or("join");
        let detail = if keys.is_empty() {
            format!("{} -> {} ({card})", rel.left_dataset, rel.right_dataset)
        } else {
            format!(
                "{} -> {} ({card} · {})",
                rel.left_dataset,
                rel.right_dataset,
                keys.join(", ")
            )
        };
        out.push(line(1, &format!("rel {}", rel.name), &detail));
    }
    for metric in &m.metrics {
        let sql = metric.expression_sql.as_deref().unwrap_or("");
        let detail = match (&metric.datatype, sql.is_empty()) {
            (Some(dt), false) => format!("{dt} · {sql}"),
            (Some(dt), true) => dt.clone(),
            (None, false) => sql.to_string(),
            (None, true) => metric.description.clone().unwrap_or_default(),
        };
        out.push(line(1, &format!("metric {}", metric.name), &detail));
    }
}

fn dataset_rows(
    m: &SemanticModel,
    ds: &SemanticDataset,
    open: &HashSet<String>,
    out: &mut Vec<Line>,
) {
    let key = format!("ossie\u{1}{}\u{1}{}", m.name, ds.name);
    let expandable = !ds.fields.is_empty();
    let is_open = expandable && open.contains(&key);
    let mut label = format!("{} ← {}", ds.name, ds.source);
    if !ds.matched_contracts.is_empty() {
        label.push_str(&format!(" [ODCS: {}]", ds.matched_contracts.join(", ")));
    }
    out.push(Line {
        file: m.file.clone(),
        line: ds.line as i32,
        clickable: !m.file.is_empty() && !m.file.contains(':'),
        expandable,
        open: is_open,
        key,
        ..line(2, &label, "")
    });
    if !is_open {
        return;
    }
    for f in &ds.fields {
        let mut detail = f.datatype.clone().unwrap_or_else(|| "field".into());
        if f.is_time_dimension {
            detail.push_str(" · time dimension");
        }
        if let Some(sql) = &f.expression_sql {
            detail.push_str(&format!(" · {sql}"));
        }
        let pk = ds
            .primary_key
            .iter()
            .any(|k| k.eq_ignore_ascii_case(&f.name));
        out.push(Line {
            flags: i32::from(pk),
            ..line(7, &f.name, &detail)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_engine::core::{
        SemanticField, SemanticJoinKey, SemanticMetric, SemanticModelFinding, SemanticRelationship,
    };

    #[test]
    fn renders_semantic_models_datasets_relationships_metrics_and_findings() {
        let mut t = ServiceTopology::default();
        t.semantic_models.models.push(SemanticModel {
            name: "sales".into(),
            version: "0.3.0.dev0".into(),
            file: "osi/sales.yaml".into(),
            line: 2,
            datasets: vec![SemanticDataset {
                name: "orders".into(),
                source: "public.orders".into(),
                table: "orders".into(),
                primary_key: vec!["order_id".into()],
                line: 5,
                fields: vec![SemanticField {
                    name: "order_id".into(),
                    datatype: Some("Integer".into()),
                    line: 8,
                    ..Default::default()
                }],
                ..Default::default()
            }],
            relationships: vec![SemanticRelationship {
                name: "orders_to_customers".into(),
                left_dataset: "orders".into(),
                right_dataset: "customers".into(),
                keys: vec![SemanticJoinKey {
                    left_field: "customer_id".into(),
                    right_field: "customer_id".into(),
                }],
                cardinality: Some("many_to_one".into()),
                line: 15,
            }],
            metrics: vec![SemanticMetric {
                name: "revenue".into(),
                scope: "model".into(),
                datatype: Some("Decimal".into()),
                expression_sql: Some("SUM(orders.amount)".into()),
                line: 20,
                ..Default::default()
            }],
            ..Default::default()
        });
        t.semantic_models.findings.push(SemanticModelFinding {
            kind: "semantic_unresolved_source".into(),
            model: "sales".into(),
            subject: "customers".into(),
            message: "not found".into(),
            evidence: vec![],
        });
        let mut open = HashSet::new();
        open.insert("ossie\u{1}sales\u{1}orders".into());
        let rows = lines(&t, &open);
        assert!(
            rows.iter()
                .any(|r| r.kind == 0 && r.text.contains("sales (Ossie 0.3.0.dev0)"))
        );
        assert!(
            rows.iter()
                .any(|r| r.kind == 2 && r.clickable && r.line == 5)
        );
        assert!(
            rows.iter()
                .any(|r| r.kind == 7 && r.text == "order_id" && r.flags == 1)
        );
        assert!(
            rows.iter()
                .any(|r| r.kind == 1 && r.text == "metric revenue")
        );
        assert!(
            rows.iter()
                .any(|r| r.kind == 3 && r.text.contains("semantic_unresolved_source"))
        );
    }
}
