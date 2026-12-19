use std::path::{Path, PathBuf};

use svelo_core::{
    ClassificationEvidenceLevel, ClassificationSource, Config, DataSensitivity,
    SearchIndexingPolicy,
};

use crate::trust_classification::apply_config_classifications;

fn fixture_dir(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/trust-boundaries/03")
        .join(rel)
}

#[test]
fn config_tables_and_indices_override_heuristics_as_declared() {
    let root = fixture_dir("odcs_and_ddl");
    let mut topo = svelo_services::analyze_services(&root).unwrap();
    // Before config: `customers.iban` is a HeuristicCandidate.
    assert!(topo.trust_boundaries.classifications.iter().any(|c| {
        c.target == "customers"
            && c.field.as_deref() == Some("iban")
            && c.evidence_level == ClassificationEvidenceLevel::HeuristicCandidate
    }));

    let cfg: Config = toml::from_str(
        r#"
[security.data_classification]
heuristic_candidates = true

[[security.data_classification.tables]]
table = "customers"
columns = ["iban"]
classification = "restricted"
owner_service = "billing"
contract_ref = "urn:policy:iban"
search_policy = "forbidden"

[[security.data_classification.indices]]
index = "customers_index"
fields = ["customer.email"]
classification = "pii"
search_policy = "redacted"
"#,
    )
    .unwrap();

    apply_config_classifications(&root, &mut topo, &cfg.security.data_classification);

    let iban_entries: Vec<_> = topo
        .trust_boundaries
        .classifications
        .iter()
        .filter(|c| c.target == "customers" && c.field.as_deref() == Some("iban"))
        .collect();
    assert_eq!(
        iban_entries.len(),
        1,
        "Declared must replace HeuristicCandidate: {iban_entries:#?}"
    );
    assert_eq!(
        iban_entries[0].evidence_level,
        ClassificationEvidenceLevel::Declared
    );
    assert_eq!(iban_entries[0].source, ClassificationSource::Config);
    assert_eq!(iban_entries[0].classification, DataSensitivity::Restricted);
    assert_eq!(
        iban_entries[0].search_policy,
        Some(SearchIndexingPolicy::Forbidden)
    );
    assert_eq!(
        iban_entries[0].contract_ref.as_deref(),
        Some("urn:policy:iban")
    );

    let idx_entry = topo
        .trust_boundaries
        .classifications
        .iter()
        .find(|c| {
            c.target_kind == "search_index"
                && c.target == "customers_index"
                && c.field.as_deref() == Some("customer.email")
        })
        .expect("declared index classification");
    assert_eq!(
        idx_entry.evidence_level,
        ClassificationEvidenceLevel::Declared
    );
    assert_eq!(
        idx_entry.search_policy,
        Some(SearchIndexingPolicy::Redacted)
    );
}

#[test]
fn heuristic_candidates_false_suppresses_tier_two_completely() {
    let root = fixture_dir("odcs_and_ddl");
    let mut topo = svelo_services::analyze_services(&root).unwrap();
    assert!(topo.trust_boundaries.summary.heuristic_classifications > 0);

    let cfg: Config = toml::from_str(
        r#"
[security.data_classification]
heuristic_candidates = false
"#,
    )
    .unwrap();

    apply_config_classifications(&root, &mut topo, &cfg.security.data_classification);
    assert_eq!(topo.trust_boundaries.summary.heuristic_classifications, 0);
    assert!(
        topo.trust_boundaries
            .classifications
            .iter()
            .all(|c| c.evidence_level == ClassificationEvidenceLevel::Declared)
    );
    assert!(topo.trust_boundaries.summary.declared_classifications >= 1);
}

#[test]
fn custom_annotations_in_config_are_extracted_as_declared() {
    let root = fixture_dir("annotations");
    let mut topo = svelo_services::analyze_services(&root).unwrap();
    assert!(
        !topo
            .trust_boundaries
            .classifications
            .iter()
            .any(|c| c.field.as_deref() == Some("passportNo"))
    );

    let cfg: Config = toml::from_str(
        r#"
[security.data_classification]
annotations = ["GdprSensitive"]
"#,
    )
    .unwrap();
    apply_config_classifications(&root, &mut topo, &cfg.security.data_classification);
    let custom = topo
        .trust_boundaries
        .classifications
        .iter()
        .find(|c| c.field.as_deref() == Some("passportNo"))
        .expect("custom @GdprSensitive classification");
    assert_eq!(custom.evidence_level, ClassificationEvidenceLevel::Declared);
    assert_eq!(custom.source, ClassificationSource::CodeAnnotation);
    assert_eq!(custom.classification, DataSensitivity::Pii);
}
