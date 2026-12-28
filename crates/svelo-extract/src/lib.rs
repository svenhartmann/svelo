//! `svelo-extract` — L1: file discovery and import extraction.
//!
//! [`walk`] discovers the source files of a project tree (T05); the
//! [`Extractor`] trait plus [`registry`] / [`extractor_for`] form the scanner
//! interface the language scanners (T08–T12) plug into, and [`TargetSpec`] /
//! [`RawImport`] / [`Declaration`] are what those scanners report before
//! resolution. [`resolve`] is that resolution (T07): the pure two-stage
//! mechanisms — path specs against the file tree, symbol specs against the
//! [`DeclMap`] of known modules.

pub mod clones;
#[cfg(test)]
mod clones_tests;
pub mod cpp;
pub mod cs;
pub mod debt;
pub mod extract;
pub mod go;
mod ident;
pub mod java;
pub mod kotlin;
mod lex;
pub mod names;
pub mod painless;
pub mod php;
pub mod php_structure;
pub mod py;
pub mod registry;
pub mod resolve;
pub mod ruby;
pub mod rust;
#[cfg(test)]
mod rust_visibility_tests;
pub mod scala;
pub mod swift;
mod tok;
pub mod ts;
pub mod visibility;
pub mod walk;

pub use clones::{CloneGroup, CloneLocation, CloneOptions, CloneScan, find_clones};
pub use cpp::{CppExtractor, CppStructure, scan_cpp_structure};
pub use cs::CsExtractor;
pub use debt::{DebtMarker, MarkerKind, scan_debt};
pub use extract::{Declaration, Extraction, Extractor, RawImport, TargetSpec};
pub use go::GoExtractor;
pub use java::JavaExtractor;
pub use kotlin::KotlinExtractor;
pub use names::{file_node_name, filter_languages, lang_name, project_prefix, walk_files};
pub use php::{PhpExtractor, parse_psr4};
pub use php_structure::{
    PhpCallSite, PhpClassFacts, PhpClassRef, PhpFunctionFacts, PhpStructure, PhpSymbols, PhpTarget,
    scan_php_structure,
};
pub use py::PyExtractor;
pub use registry::{extractor_for, registry};
pub use resolve::{DeclMap, SymbolTarget, resolve_relative, strip_root};
pub use ruby::RubyExtractor;
pub use rust::RustExtractor;
pub use scala::ScalaExtractor;
pub use swift::SwiftExtractor;
pub use ts::TsExtractor;
pub use visibility::{Visibility, scan_visibility};
pub use walk::{Lang, SourceFile, walk};
