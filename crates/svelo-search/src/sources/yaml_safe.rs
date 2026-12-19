//! Safe YAML parsing for Elasticsearch definition sources (rejects YAML aliases and excessive flow brackets).

/// Advance past a single- or double-quoted YAML scalar starting at `i` (the opening quote).
fn skip_yaml_quoted(b: &[u8], i: usize) -> usize {
    let quote = b[i];
    let mut k = i + 1;
    while k < b.len() {
        let c = b[k];
        if (quote == b'"' && c == b'\\')
            || (quote == b'\'' && c == b'\'' && b.get(k + 1) == Some(&b'\''))
        {
            k += 2;
        } else if c == quote {
            return k + 1;
        } else {
            k += 1;
        }
    }
    b.len()
}

/// True when `text` contains a YAML alias token (`*name`) outside quoted strings and `#` comments.
pub(crate) fn has_yaml_alias(text: &str) -> bool {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let prev = i.checked_sub(1).map(|k| b[k]);
        let at_boundary =
            prev.is_none_or(|p| p.is_ascii_whitespace() || matches!(p, b'[' | b'{' | b',' | b':'));
        if c == b'#' && prev.is_none_or(|p| p.is_ascii_whitespace()) {
            i = b[i..]
                .iter()
                .position(|&x| x == b'\n')
                .map_or(b.len(), |n| i + n + 1);
        } else if (c == b'\'' || c == b'"') && at_boundary {
            i = skip_yaml_quoted(b, i);
        } else if c == b'*' && at_boundary && is_alias_char(b.get(i + 1).copied()) {
            return true;
        } else {
            i += 1;
        }
    }
    false
}

fn is_alias_char(next: Option<u8>) -> bool {
    next.is_some_and(|n| !n.is_ascii_whitespace() && !matches!(n, b',' | b'[' | b']' | b'{' | b'}'))
}

/// Parse YAML into JSON `Value` after rejecting YAML aliases and excessive flow brackets.
pub(crate) fn parse_yaml_safe(text: &str) -> Option<serde_json::Value> {
    if has_yaml_alias(text) || svelo_core::yaml_limit::too_many_flow_bytes(text) {
        return None;
    }
    serde_yaml_ng::from_str(text).ok()
}

#[cfg(test)]
mod tests {
    use super::has_yaml_alias;

    #[test]
    fn catches_flow_anchored_tagged_tab_and_nested_yaml_aliases() {
        for bad in [
            "a: &a [1]\nb: [*a, *a]\n",
            "a: &a 1\nb: {k: *a}\n",
            "a: &a 1\nb: &b *a\n",
            "a: &a [1]\nb: !!seq *a\n",
            "a: &a 1\nb:\t*a\n",
            "a: &a 1\n- - *a\n",
        ] {
            assert!(has_yaml_alias(bad), "expected alias detection for: {bad}");
        }
        for safe in [
            "index_patterns: logs-*\n",
            "index_patterns: [\"*\", 'logs-*']\n",
            "# *not_an_alias\nkey: value\n",
        ] {
            assert!(!has_yaml_alias(safe), "false positive on: {safe}");
        }
    }
}
