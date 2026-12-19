//! Environment variable lookup with transitional `ARCHGUARD_*` fallback.
//!
//! Reads `SVELO_<SUFFIX>` first; when unset, falls back to `ARCHGUARD_<SUFFIX>`
//! and prints a one-time deprecation notice to stderr.

use std::collections::HashSet;
use std::ffi::OsString;
use std::sync::{Mutex, OnceLock};

static WARNED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn warn_once(legacy: &str, canonical: &str) {
    let set = WARNED.get_or_init(|| Mutex::new(HashSet::new()));
    let should_warn = set
        .lock()
        .map(|mut guard| guard.insert(legacy.to_string()))
        .unwrap_or(false);
    if should_warn {
        eprintln!("svelo: `{legacy}` is deprecated; use `{canonical}` instead");
    }
}

/// Look up `SVELO_<suffix>`, falling back to `ARCHGUARD_<suffix>` if unset.
pub fn var_os(suffix: &str) -> Option<OsString> {
    let canonical = format!("SVELO_{suffix}");
    if let Some(value) = std::env::var_os(&canonical) {
        return Some(value);
    }
    let legacy = format!("ARCHGUARD_{suffix}");
    let value = std::env::var_os(&legacy)?;
    warn_once(&legacy, &canonical);
    Some(value)
}

/// Look up UTF-8 `SVELO_<suffix>`, falling back to `ARCHGUARD_<suffix>` if unset.
pub fn var(suffix: &str) -> Result<String, std::env::VarError> {
    let canonical = format!("SVELO_{suffix}");
    match std::env::var(&canonical) {
        Ok(value) => Ok(value),
        Err(std::env::VarError::NotUnicode(raw)) => Err(std::env::VarError::NotUnicode(raw)),
        Err(std::env::VarError::NotPresent) => {
            let legacy = format!("ARCHGUARD_{suffix}");
            let value = std::env::var(&legacy)?;
            warn_once(&legacy, &canonical);
            Ok(value)
        }
    }
}

/// Pure resolver for testing precedence without mutating process env.
#[cfg(test)]
fn resolve_with<'a>(
    suffix: &str,
    lookup: impl Fn(&str) -> Option<&'a str>,
) -> Option<(&'a str, bool)> {
    if let Some(v) = lookup(&format!("SVELO_{suffix}")) {
        return Some((v, false));
    }
    lookup(&format!("ARCHGUARD_{suffix}")).map(|v| (v, true))
}

#[cfg(test)]
mod tests {
    use super::resolve_with;

    #[test]
    fn canonical_svelo_var_wins_over_legacy_archguard_var() {
        let got = resolve_with("GO", |k| match k {
            "SVELO_GO" => Some("/usr/local/bin/go"),
            "ARCHGUARD_GO" => Some("/old/go"),
            _ => None,
        });
        assert_eq!(got, Some(("/usr/local/bin/go", false)));
    }

    #[test]
    fn falls_back_to_legacy_archguard_var_when_svelo_is_unset() {
        let got = resolve_with("TRUST_PROJECT_COMPILER", |k| match k {
            "ARCHGUARD_TRUST_PROJECT_COMPILER" => Some("1"),
            _ => None,
        });
        assert_eq!(got, Some(("1", true)));
    }

    #[test]
    fn returns_none_when_neither_is_set() {
        let got = resolve_with("HELM", |_| None);
        assert_eq!(got, None);
    }
}
