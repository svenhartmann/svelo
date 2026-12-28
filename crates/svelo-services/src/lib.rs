//! `svelo-services` — L2: static service topology, datastores, SQL/DDL
//! table schemas and access readers, Kubernetes/Helm/Terraform deployments,
//! trace correlation, and GraphQL contracts (ADR 0026).

mod graphql;
mod graphql_changes;
pub mod graphql_contracts;
pub mod graphql_model;
mod graphql_scan;
#[cfg(test)]
mod manifest_render_tests;
pub mod odcs_changes;
pub(crate) mod odcs_correlate;
pub(crate) mod odcs_lines;
mod odcs_parse;
#[cfg(test)]
mod odcs_parse_tests;
pub(crate) mod odcs_scan;
#[cfg(test)]
mod odcs_tests;
pub(crate) mod ossie_correlate;
mod ossie_parse;
pub(crate) mod ossie_scan;
#[cfg(test)]
mod ossie_tests;
pub mod service_coupling;
#[cfg(test)]
mod service_coupling_tests;
pub mod service_data_classification;
#[cfg(test)]
mod service_data_classification_tests;
mod service_flows;
pub mod service_observability;
mod service_observability_scan;
#[cfg(test)]
mod service_observability_tests;
pub mod service_portability;
mod service_portability_scan;
#[cfg(test)]
mod service_portability_tests;
mod service_projects;
pub mod service_resilience;
#[cfg(test)]
#[allow(clippy::assertions_on_constants, clippy::field_reassign_with_default)]
mod service_resilience_tests;
#[cfg(test)]
mod service_trust_boundaries_tests;
pub mod services;
pub mod yaml_guarded;

pub use graphql_contracts::save_graphql_baseline;
pub use graphql_model::{
    GraphqlArgument, GraphqlChange, GraphqlContract, GraphqlField, GraphqlLink, GraphqlReport,
    GraphqlType, GraphqlUnresolved,
};
pub use odcs_changes::{compare_odcs_baseline, save_odcs_baseline};
pub use service_data_classification::{finalize_classifications, scan_custom_annotations};
pub use service_observability::analyze_observability;
pub use service_portability::analyze_portability;
pub use service_resilience::analyze_resilience;
pub use services::{analyze_service_set, analyze_services, analyze_services_with_config};
