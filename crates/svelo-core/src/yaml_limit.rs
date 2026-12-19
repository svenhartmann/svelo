//! One count limit for YAML read by libyaml, shared by every reader that parses YAML.

/// libyaml reads nested flow collections in quadratic time (32 000 levels 3.7 s, 100 000 levels
/// 14 s) and nothing short of its own lexer tells real nesting from quoted text: a YAML file
/// with more `[`/`{` bytes than this, wherever they stand, is not read.
pub const FLOW_BYTES: usize = 10_000;

/// True when `text` has more `[`/`{` bytes than `FLOW_BYTES`.
pub fn too_many_flow_bytes(text: &str) -> bool {
    too_many_flow_bytes_in(text.as_bytes())
}

/// The same check for bytes read from a file.
pub fn too_many_flow_bytes_in(bytes: &[u8]) -> bool {
    bytes.iter().filter(|b| matches!(b, b'[' | b'{')).count() > FLOW_BYTES
}
