//! The "Credentials in configuration" section: the report's static
//! findings, one line each. Never a value or user name (the engine keeps
//! none). Shown with or without a Trivy scan.

use svelo_engine::SecurityReport;
use svelo_engine::core::display::one_line;

use crate::ui::SecurityLine;

/// `file:line · rule · key[ · engine]`.
pub(super) fn lines(r: &SecurityReport) -> Vec<SecurityLine> {
    r.configuration
        .iter()
        .map(|c| {
            let mut text = format!(
                "{}:{} · {} · {}",
                one_line(&c.file),
                c.line,
                c.rule,
                one_line(&c.key)
            );
            if let Some(engine) = &c.engine {
                text.push_str(" · ");
                text.push_str(&one_line(engine));
            }
            SecurityLine {
                text: text.into(),
                packages: -1,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_ui::snapshot::tests::report;
    use svelo_engine::ConfigurationFinding;

    fn with_findings(status: &str) -> SecurityReport {
        let item = |file: &str, line, key: &str, engine: Option<&str>| ConfigurationFinding {
            rule: "hardcoded-connection-credentials".into(),
            severity: "high".into(),
            file: file.into(),
            line,
            key: key.into(),
            engine: engine.map(Into::into),
        };
        let mut r = report(status, Vec::new());
        r.configuration = vec![
            item("appsettings.json", 7, "Password", Some("sqlserver")),
            item("db.py", 3, "userinfo", None),
        ];
        r
    }

    fn texts(r: &SecurityReport) -> Vec<String> {
        lines(r).iter().map(|l| l.text.to_string()).collect()
    }

    #[test]
    fn lists_file_line_rule_key_and_engine() {
        assert_eq!(
            texts(&with_findings("ready")),
            [
                "appsettings.json:7 · hardcoded-connection-credentials · Password · sqlserver",
                "db.py:3 · hardcoded-connection-credentials · userinfo",
            ]
        );
    }

    #[test]
    fn is_empty_without_findings() {
        assert!(lines(&report("ready", Vec::new())).is_empty());
    }

    /// The list does not depend on the scan status.
    #[test]
    fn is_listed_under_not_scanned() {
        assert_eq!(lines(&with_findings("not_scanned")).len(), 2);
    }

    #[test]
    fn a_file_name_with_a_newline_stays_on_one_line() {
        let mut r = with_findings("ready");
        r.configuration[0].file = "a\nb.json".into();
        assert_eq!(
            texts(&r)[0],
            "a\\u{a}b.json:7 · hardcoded-connection-credentials · Password · sqlserver"
        );
    }
}
