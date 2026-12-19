use std::fs;
use std::path::{Path, PathBuf};

use svelo_core::{ClassificationEvidenceLevel, ClassificationSource, DataSensitivity};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::service_data_classification::match_heuristic_pii;
use crate::services::analyze_services;

fn fixture_dir(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/trust-boundaries/03")
        .join(rel)
}

#[test]
fn odcs_declared_dominates_heuristic_and_lookalikes_are_rejected() {
    let report = analyze_services(&fixture_dir("odcs_and_ddl")).unwrap();
    assert!(report.complete, "{:?}", report.diagnostics);
    let cls = &report.trust_boundaries.classifications;

    // `customers.email` declared via ODCS (ADR 0027) -> Declared, NOT HeuristicCandidate.
    let email_entries: Vec<_> = cls
        .iter()
        .filter(|c| {
            c.target_kind == "table"
                && c.target == "customers"
                && c.field.as_deref() == Some("email")
        })
        .collect();
    assert_eq!(
        email_entries.len(),
        1,
        "expected single Declared email entry: {email_entries:#?}"
    );
    assert_eq!(
        email_entries[0].evidence_level,
        ClassificationEvidenceLevel::Declared
    );
    assert_eq!(email_entries[0].source, ClassificationSource::OdcsContract);
    assert_eq!(email_entries[0].classification, DataSensitivity::Pii);
    assert_eq!(
        email_entries[0].contract_ref.as_deref(),
        Some("urn:odcs:billing:customers")
    );
    assert!(
        email_entries[0].evidence.iter().any(|e| e.line == Some(14)),
        "expected line 14 for ODCS email property, got {:?}",
        email_entries[0].evidence
    );

    // `customers.iban` is only in DDL -> HeuristicCandidate.
    let iban = cls
        .iter()
        .find(|c| c.target == "customers" && c.field.as_deref() == Some("iban"))
        .expect("iban heuristic candidate");
    assert_eq!(
        iban.evidence_level,
        ClassificationEvidenceLevel::HeuristicCandidate
    );
    assert_eq!(iban.source, ClassificationSource::HeuristicColumnName);

    // Search index leaf segment `customer.email` -> HeuristicCandidate; `email_template_id` rejected.
    let es_email = cls
        .iter()
        .find(|c| c.target_kind == "search_index" && c.field.as_deref() == Some("customer.email"));
    assert!(
        es_email.is_some(),
        "expected search_index heuristic for customer.email in {cls:#?}"
    );
    assert_eq!(
        es_email.unwrap().source,
        ClassificationSource::HeuristicSearchField
    );

    // Strict lookalike rejection on both SQL columns and ES fields.
    for lookalike in [
        "email_template_id",
        "email_count",
        "is_email_verified",
        "ssn_enabled",
        "iban_format",
        "birth_year_bucket",
        "phone_country_code",
    ] {
        assert!(
            match_heuristic_pii(lookalike).is_none(),
            "lookalike `{lookalike}` must not match"
        );
        assert!(
            !cls.iter()
                .any(|c| c.field.as_deref().is_some_and(|f| f.ends_with(lookalike))),
            "lookalike `{lookalike}` leaked into classifications: {cls:#?}"
        );
    }
}

#[test]
fn code_annotations_across_five_languages_preserve_lines_ignore_comments_and_never_leak_values() {
    let report = analyze_services(&fixture_dir("annotations")).unwrap();
    assert!(report.complete, "{:?}", report.diagnostics);
    let cls = &report.trust_boundaries.classifications;

    let find = |field: &str| {
        cls.iter()
            .find(|c| c.field.as_deref() == Some(field))
            .unwrap_or_else(|| panic!("missing classification for field `{field}` in {cls:#?}"))
    };

    // C# [PersonalData] and [ProtectedPersonalData]
    assert_eq!(find("Email").classification, DataSensitivity::Pii);
    assert_eq!(find("Email").source, ClassificationSource::CodeAnnotation);
    assert_eq!(find("Ssn").classification, DataSensitivity::Pii);

    // Java @Table(name = "accounts"), @PersonalData, and wrapped @DataClassification("confidential")
    let holder = find("holderEmail");
    assert_eq!(holder.target, "accounts");
    assert_eq!(holder.classification, DataSensitivity::Pii);

    let tax = find("taxNumber");
    assert_eq!(tax.target, "accounts");
    assert_eq!(tax.classification, DataSensitivity::Confidential);
    assert_eq!(
        tax.evidence[0].line,
        Some(11),
        "wrapped @DataClassification must report declaring line 11, got {:?}",
        tax.evidence
    );

    // Kotlin @SensitiveData
    assert_eq!(
        find("phoneNumber").classification,
        DataSensitivity::Confidential
    );
    // TypeScript @DataClassification("restricted")
    assert_eq!(find("taxId").classification, DataSensitivity::Restricted);
    // Python @PersonalData
    assert_eq!(find("national_id").classification, DataSensitivity::Pii);

    // Comments and string literals must NOT create bogus classifications.
    assert_eq!(
        cls.len(),
        7,
        "expected exactly 7 real annotations (no comment/string lookalikes): {cls:#?}"
    );

    // Privacy check (E2): zero literal values or secrets anywhere in serialized output.
    let json = serde_json::to_string(&report).unwrap();
    for secret in [
        "SUPER_SECRET_TOKEN_999",
        "alice@example.com",
        "123-45-6789",
        "PRIVATE_TAX_VALUE_777",
        "SECRET_TAX_ID_888",
        "NAT_SECRET_444",
    ] {
        assert!(
            !json.contains(secret),
            "privacy leak: found `{secret}` in JSON"
        );
    }
}

#[test]
fn unread_classification_forms_emit_diagnostics() {
    for case in ["unread/unknown_odcs_tag", "unread/non_literal_annotation"] {
        let report = analyze_services(&fixture_dir(case)).unwrap();
        assert!(
            !report.complete,
            "{case}: expected complete = false on unread classification form"
        );
        assert!(
            !report.trust_boundaries.diagnostics.is_empty(),
            "{case}: expected trust_boundaries diagnostic"
        );
    }
}

#[test]
fn annotation_scanner_scales_linearly_with_file_size() {
    let build = |blocks: usize| {
        let dir = tempfile::tempdir().unwrap();
        let mut java = String::from("public class BigEntity {\n");
        for i in 0..blocks {
            java.push_str(&format!(
                "  // @PersonalData comment {i}\n  private String note{i} = \"@SensitiveData\";\n"
            ));
        }
        java.push_str("  @PersonalData\n  private String realEmail;\n}\n");
        fs::write(dir.path().join("BigEntity.java"), java).unwrap();
        dir
    };
    let small_dir = build(200);
    let large_dir = build(800);
    let (small, large) = fastest_pair(
        3,
        || {
            let r = analyze_services(small_dir.path()).unwrap();
            assert_eq!(r.trust_boundaries.classifications.len(), 1);
        },
        || {
            let r = analyze_services(large_dir.path()).unwrap();
            assert_eq!(r.trust_boundaries.classifications.len(), 1);
        },
    );
    assert!(small >= MIN_SMALL_SECS, "small={small}s");
    let ratio = large / small;
    assert!(
        ratio < 12.0,
        "expected linear scaling, got ratio={ratio:.2} (small={small:.4}s, large={large:.4}s)"
    );
}

#[test]
fn annotation_lookahead_handles_multibyte_utf8_at_512_byte_boundary() {
    for pad in 502..=512 {
        let dir = tempfile::tempdir().unwrap();
        let padding = " ".repeat(pad);
        let java = format!(
            "public class Utf8Entity {{\n  @PersonalData\n  // {padding}äöü€🔒\n  private String customerEmail;\n}}\n"
        );
        fs::write(dir.path().join("Utf8Entity.java"), java).unwrap();
        let report = analyze_services(dir.path()).unwrap();
        assert_eq!(
            report.trust_boundaries.classifications.len(),
            1,
            "pad={pad}"
        );
        assert_eq!(
            report.trust_boundaries.classifications[0].evidence_level,
            ClassificationEvidenceLevel::Declared
        );
    }
}
