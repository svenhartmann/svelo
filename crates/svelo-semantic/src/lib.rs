//! `svelo-semantic` — L2: compiler-backed call and type analysis, SCIP
//! indexing, compiler confinement (ADR 0007), code metrics, class cohesion,
//! structural performance analysis, and source fingerprinting (ADR 0026).

mod binary_stamp;
mod call_skips;
pub(crate) mod call_support;
pub mod class_cohesion;
#[cfg(test)]
mod class_cohesion_tests;
pub mod code_metrics;
mod compiler_sandbox;
pub mod compiler_trust;
pub mod confine;
pub mod csharp_calls;
mod csharp_context;
pub mod dead_code;
#[cfg(test)]
mod dead_code_tests;
mod go_calls;
pub mod go_sources;
pub mod java_calls;
pub mod loop_depth;
#[cfg(test)]
mod loop_depth_tests;
#[cfg(test)]
mod loop_extract_tests;
mod loop_normalize;
pub mod performance;
mod php_calls;
mod python_calls;
mod rust_calls;
pub mod rust_imports;
mod rust_parse;
#[cfg(test)]
mod rust_parse_chain_tests;
#[cfg(test)]
mod rust_parse_tests;
pub mod rust_scip;
mod rust_types;
#[cfg(test)]
mod rust_types_tests;
pub mod scanned_file;
pub mod semantic_calls;
pub mod source_fingerprint;
pub mod swift_sources;
pub mod typescript_calls;

pub use class_cohesion::class_cohesion;
pub use code_metrics::{
    ClassMetrics, CodeMetricsReport, CountMetric, HalsteadMetrics, MethodMetrics, code_metrics,
};
pub use compiler_trust::trust_project_compiler;
pub use csharp_calls::analyze_csharp_calls;
pub use dead_code::{DeadCodeEntryPoints, analyze_dead_code};
pub use java_calls::{analyze_java_calls, analyze_java_workspace_calls};
pub use loop_depth::analyze_loop_depth;
pub use performance::{analyze_performance, review_zones};
pub use rust_scip::background::index_rust_in_background;
pub use semantic_calls::{
    analyze_calls, analyze_calls_with_files, backend_report, language_name, semantic_fingerprints,
};
pub use source_fingerprint::{
    fingerprint, source_content_fingerprint, source_fingerprint, source_fingerprint_for,
    source_stamp,
};
pub use typescript_calls::analyze_typescript_calls;
