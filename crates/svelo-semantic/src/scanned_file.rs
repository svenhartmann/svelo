//! The per-file record the pipeline and its Rust resolver share.
use svelo_extract::Extraction;

/// One scanned file with everything the pipeline derived from it.
pub struct ScannedFile {
    /// Project-root-relative walked path (matches PSR-4 directories).
    pub rel_path: String,
    /// Source-root-relative path (node naming, refs, DeclMap keys).
    pub stripped: String,
    /// Project directory in stripped terms (`project_prefix`), `""` for none.
    pub prefix: String,
    /// Name of the graph node representing this file.
    pub node_name: String,
    /// Language id recorded on the file node.
    pub lang: &'static str,
    /// What the scanner found in it.
    pub extraction: Extraction,
}
