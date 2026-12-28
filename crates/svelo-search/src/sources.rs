//! The source table: one row per input format. A new format is one module and one row here.
use crate::context::SearchContext;
pub(crate) use crate::context::SourceOutput;

pub(crate) mod code;
pub(crate) mod constants;
pub(crate) mod devtools;
pub(crate) mod fos;
pub(crate) mod http;
pub(crate) mod http_parse;
#[cfg(test)]
mod http_parse_tests;
pub(crate) mod json;
pub(crate) mod json_extra;
pub(crate) mod json_files;
pub(crate) mod pydsl;
pub(crate) mod pydsl_eval;
pub(crate) mod pydsl_module;
#[cfg(test)]
mod pydsl_module_tests;
pub(crate) mod pydsl_project;
pub(crate) mod query_parse;
pub(crate) mod search_templates;
pub(crate) mod spring;
pub(crate) mod spring_embedded;
pub(crate) mod spring_syntax;
pub(crate) mod string_bodies;
pub(crate) mod string_bodies_calls;
pub(crate) mod string_bodies_lex;
pub(crate) mod terraform;
pub(crate) mod terraform_cloud;
pub(crate) mod terraform_detail;
#[cfg(test)]
mod terraform_detail_tests;
pub(crate) mod terraform_eval;
#[cfg(test)]
mod terraform_eval_tests;
pub(crate) mod terraform_links;
pub(crate) mod terraform_locals;
pub(crate) mod terraform_other;
pub(crate) mod terraform_scope;
pub(crate) mod ts_bodies;
pub(crate) mod yaml_safe;

/// Order matters only for equal sort keys of the merged artifacts: terraform before templates.
pub(crate) const SOURCES: &[fn(&SearchContext) -> SourceOutput] = &[
    terraform::extract_with,
    terraform_cloud::extract_with,
    terraform_other::extract_with,
    search_templates::extract_with,
    json_files::extract_with,
    pydsl::extract_with,
    code::extract_with,
    spring::extract_with,
    fos::extract_with,
    string_bodies::extract_with,
    http::extract_with,
    devtools::extract_with,
    ts_bodies::extract_with,
];
