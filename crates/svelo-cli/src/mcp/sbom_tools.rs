//! `sbom`: third-party components from the lockfiles with licence states (ADR 0016).
use crate::mcp::server::SveloTools;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{ErrorData, schemars, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};
use svelo_engine::Sbom;
use svelo_engine::core::LicensesConfig;

const STATES: [&str; 5] = ["denied", "not_allowed", "unlisted", "allowed", "unknown"];

#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct SbomParams {
    /// Project directory inside the server root.
    pub path: Option<String>,
    /// Exact licence state: denied, not_allowed, unlisted, allowed or unknown.
    pub license_state: Option<String>,
    /// Only components that fail the [licenses] policy.
    pub violations_only: bool,
    /// Case-insensitive substring of the package name or purl.
    pub query: Option<String>,
    /// First matching component. Follow next_offset from the response.
    pub offset: Option<usize>,
    /// Requested components, 1..=200; the 4 KiB response budget may reduce the page.
    pub limit: Option<usize>,
}

pub fn validate(params: &SbomParams) -> Result<(), ErrorData> {
    if params
        .license_state
        .as_deref()
        .is_some_and(|state| !STATES.contains(&state))
    {
        return Err(crate::mcp::tools::invalid_params(
            "license_state must be denied, not_allowed, unlisted, allowed or unknown",
        ));
    }
    if !(1..=200).contains(&params.limit.unwrap_or(crate::mcp::server::DEFAULT_LIMIT)) {
        return Err(crate::mcp::tools::invalid_params("limit must be 1..=200"));
    }
    if params
        .query
        .as_ref()
        .is_some_and(|query| query.len() > 512 || query.contains('\0'))
    {
        return Err(crate::mcp::tools::invalid_params(
            "query must be at most 512 bytes without NUL characters",
        ));
    }
    Ok(())
}

fn size(value: &Value) -> usize {
    serde_json::to_vec(value).expect("plain JSON").len()
}

pub fn sbom_value(sbom: &Sbom, policy: &LicensesConfig, params: &SbomParams) -> Value {
    let query = params.query.as_deref().unwrap_or("").trim().to_lowercase();
    let rows: Vec<Value> = sbom
        .components
        .iter()
        .map(|c| serde_json::to_value(c).expect("component serializes"))
        .filter(|c| {
            params
                .license_state
                .as_deref()
                .is_none_or(|state| c["license_state"] == state)
                && (!params.violations_only
                    || serde_json::from_value(c["license_state"].clone())
                        .is_ok_and(|state| policy.violates(state)))
                && (query.is_empty()
                    || c["name"]
                        .as_str()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&query)
                    || c["purl"]
                        .as_str()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&query))
        })
        .collect();
    let total = rows.len();
    let offset = params.offset.unwrap_or(0);
    let limit = params.limit.unwrap_or(crate::mcp::server::DEFAULT_LIMIT);
    let mut reply = json!({
        "components_total": sbom.components.len(), "by_ecosystem": sbom.by_ecosystem,
        "license_states": sbom.license_states, "policy_configured": policy.is_active(),
        "violations": sbom.violations, "manifests_total": sbom.manifests.len(),
        "notes": sbom.notes.iter().take(3).collect::<Vec<_>>(), "notes_total": sbom.notes.len(),
        "total": total, "offset": offset, "returned": total, "next_offset": total, "truncated": true,
        "components": [],
        "scope": "Offline from the lockfiles/manifests in the repository; licences only where they state them, unknown is never guessed. Full CycloneDX 1.6: svelo sbom <path> --format cyclonedx.",
    });
    let mut returned = 0;
    for row in rows.into_iter().skip(offset).take(limit) {
        reply["components"].as_array_mut().unwrap().push(row);
        if size(&reply) > crate::mcp::tools::MAX_RESPONSE_BYTES && returned > 0 {
            reply["components"].as_array_mut().unwrap().pop();
            break;
        }
        // The first row always goes out, or the page would never advance:
        // an oversized one keeps as many manifests as fit, with the total.
        if size(&reply) > crate::mcp::tools::MAX_RESPONSE_BYTES {
            let first = &mut reply["components"][0];
            first["manifests_total"] = first["manifests"].as_array().map_or(0, Vec::len).into();
            while size(&reply) > crate::mcp::tools::MAX_RESPONSE_BYTES
                && reply["components"][0]["manifests"]
                    .as_array_mut()
                    .and_then(Vec::pop)
                    .is_some()
            {}
        }
        returned += 1;
    }
    let next = offset.saturating_add(returned);
    reply["returned"] = returned.into();
    reply["next_offset"] = if next < total {
        next.into()
    } else {
        Value::Null
    };
    reply["truncated"] = (next < total).into();
    reply
}

#[tool_router(router = sbom_router, vis = "pub(crate)")]
impl SveloTools {
    #[tool(
        description = "Software bill of materials of third-party dependencies, built offline from the lockfiles and manifests in the repository (Cargo.lock, package-lock.json, yarn.lock, pnpm-lock.yaml, packages.lock.json/*.csproj, pom.xml, gradle.lockfile, go.mod, poetry.lock, uv.lock, requirements*.txt, composer.lock). Returns ecosystem counts, licence states against the [licenses] policy (denied, not_allowed, unlisted, allowed, unknown) and paginated components with purl, version, scope, stated licence and the manifests (projects/services) that state them. Licences come only from the files; unknown is never fetched or guessed and is no violation unless [licenses] unknown = \"deny\". Full CycloneDX 1.6: svelo sbom <path> --format cyclonedx. 4 KiB pages; a component whose manifest list does not fit keeps the first manifests and states manifests_total."
    )]
    pub(crate) async fn sbom(
        &self,
        Parameters(params): Parameters<SbomParams>,
    ) -> Result<String, ErrorData> {
        validate(&params)?;
        let root = crate::mcp::tools::resolve_root(&self.root, params.path.as_deref())?;
        let loaded = crate::mcp::tools::load_config_at(&root)?;
        let policy = &loaded.config.licenses;
        let sbom = svelo_engine::sbom_with_excludes(&root, policy, &loaded.config.project.exclude);
        Ok(sbom_value(&sbom, policy, &params).to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use svelo_engine::sbom;

    fn fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sbom-polyglot")
    }

    #[test]
    fn violations_are_filtered_and_pages_stay_in_budget() {
        let policy = LicensesConfig {
            deny: vec!["GPL-3.0-only".into()],
            ..LicensesConfig::default()
        };
        let sbom = sbom(&fixture(), &policy);
        let reply = sbom_value(
            &sbom,
            &policy,
            &SbomParams {
                violations_only: true,
                ..Default::default()
            },
        );
        assert_eq!(reply["total"], 1);
        assert_eq!(reply["components"][0]["purl"], "pkg:npm/gpl-thing@2.0.0");
        assert_eq!(reply["components"][0]["license_state"], "denied");
        assert_eq!(reply["license_states"]["unknown"], 18);

        let all = sbom_value(
            &sbom,
            &policy,
            &SbomParams {
                limit: Some(200),
                ..Default::default()
            },
        );
        assert!(size(&all) <= crate::mcp::tools::MAX_RESPONSE_BYTES);
        assert_eq!(all["total"], 24);
        let returned = all["returned"].as_u64().unwrap();
        assert_eq!(all["truncated"], returned < 24);
        assert_eq!(
            all["next_offset"],
            if returned < 24 {
                json!(returned)
            } else {
                Value::Null
            }
        );
    }

    #[test]
    fn a_component_in_many_manifests_is_cut_instead_of_stalling_the_page() {
        let policy = LicensesConfig::default();
        let mut sbom = sbom(&fixture(), &policy);
        for component in &mut sbom.components {
            component.manifests = (0..120)
                .map(|i| format!("services/service-{i:03}/package-lock.json"))
                .collect();
        }
        let mut offset = 0;
        let mut pages = 0;
        loop {
            let page = sbom_value(
                &sbom,
                &policy,
                &SbomParams {
                    offset: Some(offset),
                    ..Default::default()
                },
            );
            assert!(size(&page) <= crate::mcp::tools::MAX_RESPONSE_BYTES);
            assert_eq!(page["returned"], 1, "{page}");
            let row = &page["components"][0];
            assert_eq!(row["manifests_total"], 120);
            assert!(!row["manifests"].as_array().unwrap().is_empty());
            pages += 1;
            match page["next_offset"].as_u64() {
                Some(next) => {
                    assert!(next as usize > offset);
                    offset = next as usize;
                }
                None => break,
            }
        }
        assert_eq!(pages, 24);
    }

    #[test]
    fn unknown_state_filter_and_validation() {
        let policy = LicensesConfig::default();
        let sbom = sbom(&fixture(), &policy);
        let reply = sbom_value(
            &sbom,
            &policy,
            &SbomParams {
                license_state: Some("unknown".into()),
                query: Some("SERDE".into()),
                ..Default::default()
            },
        );
        assert_eq!(reply["total"], 1);
        assert_eq!(reply["components"][0]["license"], Value::Null);
        assert!(
            validate(&SbomParams {
                license_state: Some("bad".into()),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[tokio::test]
    async fn sbom_tool_respects_project_exclude_from_svelo_toml() {
        let dir = tempfile::tempdir().expect("tempdir");
        let write = |rel: &str, content: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, content).expect("write");
        };
        let lock = |name: &str, ver: &str| {
            format!(
                "[[package]]\nname = \"{name}\"\nversion = \"{ver}\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
            )
        };
        write(
            ".svelo/svelo.toml",
            "[project]\nexclude = [\"**/examples/**\"]\n\n[licenses]\ndeny = [\"GPL-3.0-only\"]\n",
        );
        write("Cargo.lock", &lock("serde", "1.0.219"));
        write(
            "examples/demo/package-lock.json",
            r#"{"packages":{"":{"name":"demo"},"node_modules/demo-gpl":{"version":"2.0.0","license":"GPL-3.0-only"}}}"#,
        );
        write("examples/demo/Cargo.lock", &lock("demo-cargo", "0.1.0"));
        write(
            "my_examples_pkg/Cargo.lock",
            &lock("lookalike-cargo", "0.2.0"),
        );

        let tools = SveloTools::new(dir.path().to_path_buf());
        let raw = tools
            .sbom(Parameters(SbomParams::default()))
            .await
            .expect("sbom tool");
        let reply: Value = serde_json::from_str(&raw).expect("valid json");
        let purls: Vec<&str> = reply["components"]
            .as_array()
            .expect("components")
            .iter()
            .map(|c| c["purl"].as_str().expect("purl"))
            .collect();
        assert_eq!(
            purls,
            ["pkg:cargo/lookalike-cargo@0.2.0", "pkg:cargo/serde@1.0.219"],
            "{reply}"
        );
        assert_eq!(reply["components_total"], 2);
        assert_eq!(reply["manifests_total"], 2);
        assert_eq!(reply["violations"], 0);
        assert!(reply["by_ecosystem"].get("npm").is_none());
    }

    #[test]
    fn check_gate_respects_project_exclude_for_licenses() {
        let dir = tempfile::tempdir().expect("tempdir");
        let write = |rel: &str, content: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, content).expect("write");
        };
        let lock = |name: &str, ver: &str| {
            format!("[[package]]\nname = \"{name}\"\nversion = \"{ver}\"\nsource = \"registry\"\n")
        };
        write(
            ".svelo/svelo.toml",
            "[project]\nexclude = [\"**/examples/**\"]\n\n[licenses]\ndeny = [\"GPL-3.0-only\"]\n",
        );
        write("Cargo.lock", &lock("serde", "1.0.219"));
        write(
            "examples/demo/package-lock.json",
            r#"{"packages":{"":{"name":"demo"},"node_modules/demo-gpl":{"version":"2.0.0","license":"GPL-3.0-only"}}}"#,
        );
        write(
            "my_examples_pkg/Cargo.lock",
            &lock("lookalike-cargo", "0.2.0"),
        );

        let loaded = svelo_engine::load_config(None, dir.path()).expect("load config");
        let graph = svelo_engine::core::Graph {
            semantic: None,
            review_kpis: None,
            schema_version: 1,
            root: String::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
        };
        let report = svelo_engine::core::Report {
            schema_version: 1,
            summary: svelo_engine::core::Summary {
                nodes: 0,
                edges: 0,
                sccs: 0,
                largest_scc: 0,
                layer_violations: 0,
                status: svelo_engine::core::Status::Pass,
                ccd: 0,
                acd: 0.0,
                nccd: 0.0,
            },
            config: std::collections::BTreeMap::new(),
            findings: Vec::new(),
            metrics: std::collections::BTreeMap::new(),
            semantic: None,
            review_kpis: None,
        };
        let findings =
            svelo_engine::check_gate_findings(dir.path(), &loaded.config, &graph, &report);
        assert!(
            findings.is_empty(),
            "excluded GPL dependency must not trigger license finding: {findings:?}"
        );
    }
}
