//! Language names, language-filtered file walks, and canonical file node names
//! shared by the core pipeline and semantic analyzers (ADR 0026).

use std::path::Path;

use svelo_core::{Config, SveloError};

use crate::extract::Declaration;
use crate::walk::{Lang, SourceFile, walk};

/// Canonical short name for a [`Lang`] (matches `svelo.toml` `[project].languages`).
pub fn lang_name(lang: Lang) -> &'static str {
    match lang {
        Lang::Rust => "rs",
        Lang::Ts => "ts",
        Lang::Js => "js",
        Lang::Py => "py",
        Lang::Java => "java",
        Lang::CSharp => "cs",
        Lang::Php => "php",
        Lang::Go => "go",
        Lang::Kotlin => "kt",
        Lang::Cpp => "cpp",
        Lang::Swift => "swift",
        Lang::Ruby => "rb",
        Lang::Scala => "scala",
    }
}

/// Filter `files` in place to `[project].languages` unless empty or `"auto"`.
pub fn filter_languages(files: &mut Vec<SourceFile>, config: &Config) {
    let languages = &config.project.languages;
    if !languages.is_empty() && !languages.iter().any(|language| language == "auto") {
        files.retain(|file| languages.iter().any(|l| l == lang_name(file.lang)));
    }
}

/// Walk `root` with `config.project.exclude` and retain only configured languages.
pub fn walk_files(root: &Path, config: &Config) -> Result<Vec<SourceFile>, SveloError> {
    let mut files = walk(root, &config.project.exclude)?;
    filter_languages(&mut files, config);
    Ok(files)
}

/// The file's project directory as the stripped paths spell it: without
/// the source root `strip_root` cut off, `""` at or above that root.
pub fn project_prefix<'a>(file: &'a SourceFile, stripped: &str) -> &'a str {
    let cut = file.rel_path.len().saturating_sub(stripped.len());
    let root = &file.rel_path[..cut];
    file.project.strip_prefix(root).unwrap_or("")
}

/// The graph node name of a scanned file: its declared module path plus
/// the file name when the file declares a module, else its stripped
/// path (Kap. 6.1). A declared module hangs under the file's project
/// directory (ADR 0010), so projects of a monorepo that share a package
/// stay apart.
pub fn file_node_name(file: &SourceFile, stripped: &str, declarations: &[Declaration]) -> String {
    let file_name = stripped.rsplit('/').next().unwrap_or(stripped);
    match declarations
        .first()
        .map(|declaration| declaration.module_path.as_str())
        .filter(|module| !module.is_empty())
    {
        Some(module) => match project_prefix(file, stripped) {
            "" => format!("{module}/{file_name}"),
            prefix => format!("{prefix}/{module}/{file_name}"),
        },
        None => stripped.to_string(),
    }
}
