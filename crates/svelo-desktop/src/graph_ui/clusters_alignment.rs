//! View-model projection for [`ModularityAlignment`] in Explorer → Clusters (R2).

use svelo_engine::analysis::ModularityAlignment;

use crate::ui::ClustersData;

/// Populate the modularity-alignment fields on `out` from `alignment`.
/// When `None`, leaves `alignment_available` false and all formatted fields
/// empty so the UI never displays fabricated `0.0%` or `0.000` metrics.
pub(crate) fn apply(out: &mut ClustersData, alignment: Option<&ModularityAlignment>) {
    let Some(a) = alignment else {
        clear(out);
        return;
    };
    out.alignment_available = true;
    out.alignment_mojofm = format_percent(a.mojofm).into();
    out.alignment_declared_q = format_q(a.declared_modularity_q).into();
    out.alignment_optimal_q = format_q(a.optimal_modularity_q).into();
    out.alignment_gap = format_signed_q(a.modularity_gap).into();
    out.alignment_source = a.partition_source.as_str().into();
    out.alignment_counts = format_counts(a).into();
}

fn clear(out: &mut ClustersData) {
    out.alignment_available = false;
    out.alignment_mojofm = "".into();
    out.alignment_declared_q = "".into();
    out.alignment_optimal_q = "".into();
    out.alignment_gap = "".into();
    out.alignment_source = "".into();
    out.alignment_counts = "".into();
}

fn format_percent(value: f64) -> String {
    format!("{:.1}%", normalize_zero(value, 0.05))
}

fn format_q(value: f64) -> String {
    format!("{:.3}", normalize_zero(value, 0.0005))
}

fn format_signed_q(value: f64) -> String {
    format!("{:+.3}", normalize_zero(value, 0.0005))
}

fn format_counts(alignment: &ModularityAlignment) -> String {
    format!(
        "{} → {} ({})",
        alignment.declared_clusters, alignment.optimal_clusters, alignment.assigned_nodes
    )
}

fn normalize_zero(value: f64, eps: f64) -> f64 {
    if value.abs() < eps { 0.0 } else { value }
}
