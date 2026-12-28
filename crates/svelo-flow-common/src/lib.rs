//! `svelo-flow-common` — L2: what the UI-flow and domain readers
//! (ADR 0021, 0022) share: the extract context, file discovery, no-follow
//! reads and the text lexers over masked sources.

pub mod domain_finish;
pub mod domain_states;
pub mod extract_ctx;
#[cfg(test)]
mod extract_ctx_tests;
pub mod lang_blank;
pub mod lang_code;
#[cfg(test)]
mod lang_code_tests;
pub mod lang_csharp;
pub mod lang_guard;
pub mod lang_java;
pub mod lang_markup;
pub mod lang_php;
pub mod lang_pyscan;
pub mod lang_python;
pub mod lang_rust;
#[cfg(test)]
mod lang_tests;
pub mod lang_text;
pub mod lang_ts;
pub mod lang_ts_decl;
pub mod lang_ts_http;
pub mod lang_ts_imports;
#[cfg(test)]
mod lang_ts_tests;
pub mod match_util;
pub mod parallel;
pub mod process;
pub mod project_files;
pub mod repo_file;
pub mod support;
pub mod text_decode;
pub mod walk_session;
