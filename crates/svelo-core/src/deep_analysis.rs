//! Canonical report schemas for deep static analysis capabilities (ADR 0035):
//! interprocedural loop depth and static N+1 candidates, call-graph dead-code
//! screening, correlated 5D hotspot profiles, and service coupling metrics.

use serde::{Deserialize, Serialize};

use crate::review::HotspotThresholdsConfig;
use crate::services::ServiceSelfCall;

/// Current schema version for deep-analysis JSON reports.
pub const DEEP_ANALYSIS_SCHEMA_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// R3: Interprocedural loop depth & static N+1 candidates
// ---------------------------------------------------------------------------

/// Report of interprocedural transitive loop nesting and static N+1 candidates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopDepthReport {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<MethodTransitiveLoop>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nested_loop_hotspots: Vec<MethodTransitiveLoop>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub n_plus_one_candidates: Vec<NPlusOneCandidate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub language_coverage: Vec<LanguageLoopCoverage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
}

impl Default for LoopDepthReport {
    fn default() -> Self {
        Self {
            schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
            methods: Vec::new(),
            nested_loop_hotspots: Vec::new(),
            n_plus_one_candidates: Vec::new(),
            language_coverage: Vec::new(),
            limitations: Vec::new(),
        }
    }
}

/// Transitive loop nesting computed for one method across the static call graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodTransitiveLoop {
    pub method_id: String,
    pub class_id: String,
    pub name: String,
    pub file: String,
    pub line: u32,
    pub local_loop_depth: u32,
    pub transitive_loop_depth: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_recursive_loop_cycle: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_chain: Vec<LoopCallStep>,
}

/// One call-graph step along a transitive loop or static N+1 witness chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopCallStep {
    pub from_method: String,
    pub to_method: String,
    pub file: String,
    pub line: u32,
    pub loop_depth: u32,
}

/// External I/O channel reached inside a loop for a static N+1 candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NPlusOneKind {
    Sql,
    Http,
    Grpc,
}

/// A static N+1 candidate where a SQL, HTTP, or gRPC operation is reachable inside a loop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NPlusOneCandidate {
    pub kind: NPlusOneKind,
    pub method_id: String,
    pub file: String,
    pub line: u32,
    pub target: String,
    pub loop_depth: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_chain: Vec<LoopCallStep>,
    pub reason: String,
}

/// Per-language coverage status for static loop-nesting extraction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageLoopCoverage {
    pub language: String,
    /// `ready`, `partial`, or `unmeasured`.
    pub status: String,
    pub measured: bool,
    pub methods_analyzed: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

// ---------------------------------------------------------------------------
// R4: Call-graph dead-code screening
// ---------------------------------------------------------------------------

/// Report of statically unreferenced methods and types (screening, not proof of dead code).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadCodeReport {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub internal_unreferenced: Vec<UnreferencedSymbol>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exported_unreferenced: Vec<UnreferencedSymbol>,
    pub excluded_entry_points: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub language_coverage: Vec<DeadCodeLanguageCoverage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
}

impl Default for DeadCodeReport {
    fn default() -> Self {
        Self {
            schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
            internal_unreferenced: Vec::new(),
            exported_unreferenced: Vec::new(),
            excluded_entry_points: 0,
            language_coverage: Vec::new(),
            limitations: Vec::new(),
        }
    }
}

/// Visibility exposure classification for an unreferenced symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolExposure {
    Internal,
    Exported,
}

/// One method or type with no incoming static references inside the analyzed project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreferencedSymbol {
    pub symbol_id: String,
    /// `method` or `type`.
    pub kind: String,
    pub name: String,
    pub file: String,
    pub line: u32,
    pub exposure: SymbolExposure,
    pub module: String,
    pub reason: String,
}

/// Per-language coverage status for call-graph dead-code screening.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadCodeLanguageCoverage {
    pub language: String,
    /// `ready`, `partial`, or `unmeasured`.
    pub status: String,
    pub measured: bool,
    pub total_symbols: u32,
    pub unresolved_calls: u32,
    pub unreferenced_internal: u32,
    pub unreferenced_exported: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

// ---------------------------------------------------------------------------
// R5: 5D hotspot archetypes & severity profiles
// ---------------------------------------------------------------------------

/// Correlated 5D hotspot profile report across complexity, size, churn, bus factor, and activity span.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HotspotProfilesReport {
    pub schema_version: u32,
    pub thresholds: HotspotThresholdsConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<HotspotProfile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmeasured_dimensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
}

impl Default for HotspotProfilesReport {
    fn default() -> Self {
        Self {
            schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
            thresholds: HotspotThresholdsConfig::default(),
            profiles: Vec::new(),
            unmeasured_dimensions: Vec::new(),
            limitations: Vec::new(),
        }
    }
}

/// Deterministic hotspot archetype derived from measured dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotspotArchetype {
    BusFactorRisk,
    ChronicHotspot,
    UnstableModule,
}

/// Severity tier for a hotspot profile (`Critical < High < Medium < Low` for worst-first sorting).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotspotSeverity {
    Critical,
    High,
    Medium,
    Low,
}

/// Raw measured values for the five hotspot dimensions; `None` means unmeasured, never zero.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HotspotDimensions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub complexity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub churn: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bus_factor_50: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_commit_ts: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_commit_ts: Option<i64>,
}

/// One classified module or file hotspot profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HotspotProfile {
    pub node: String,
    pub score: f64,
    pub severity: HotspotSeverity,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archetypes: Vec<HotspotArchetype>,
    pub dimensions: HotspotDimensions,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmeasured_dimensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
}

// ---------------------------------------------------------------------------
// R6: Service coupling, self-calls & shared types
// ---------------------------------------------------------------------------

/// Service-level coupling report combining call edges, self-calls, and cross-service shared types.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceCouplingReport {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pairs: Vec<ServicePairCoupling>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metrics: Vec<ServiceCouplingMetrics>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub self_calls: Vec<ServiceSelfCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributed_shared_libraries: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
}

impl Default for ServiceCouplingReport {
    fn default() -> Self {
        Self {
            schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
            pairs: Vec::new(),
            metrics: Vec::new(),
            self_calls: Vec::new(),
            attributed_shared_libraries: Vec::new(),
            limitations: Vec::new(),
        }
    }
}

/// Coupling summary between a directed pair of services.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServicePairCoupling {
    pub from_service: String,
    pub to_service: String,
    pub call_count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_types: Vec<SharedTypeRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_tables: Vec<String>,
}

/// Evidence of one public type or proxy referenced across a service boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedTypeRef {
    pub type_name: String,
    pub file: String,
    pub line: u32,
    pub source_service: String,
    pub target_service: String,
}

/// Per-service coupling summary metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceCouplingMetrics {
    pub service: String,
    pub fan_in: u32,
    pub fan_out: u32,
    pub instability: f64,
    pub shared_type_count: u32,
    pub self_call_count: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::{ServiceDependencyKind, ServiceEvidence};

    #[test]
    fn loop_depth_report_round_trips() {
        let report = LoopDepthReport {
            schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
            methods: vec![MethodTransitiveLoop {
                method_id: "java:Orders.java::Orders#sync@10".into(),
                class_id: "java:Orders.java::Orders".into(),
                name: "sync".into(),
                file: "src/Orders.java".into(),
                line: 10,
                local_loop_depth: 1,
                transitive_loop_depth: 2,
                in_recursive_loop_cycle: true,
                call_chain: vec![LoopCallStep {
                    from_method: "Orders#sync".into(),
                    to_method: "Orders#loadItem".into(),
                    file: "src/Orders.java".into(),
                    line: 14,
                    loop_depth: 1,
                }],
            }],
            nested_loop_hotspots: vec![],
            n_plus_one_candidates: vec![NPlusOneCandidate {
                kind: NPlusOneKind::Sql,
                method_id: "java:Orders.java::Orders#sync@10".into(),
                file: "src/Orders.java".into(),
                line: 14,
                target: "orders".into(),
                loop_depth: 1,
                call_chain: vec![],
                reason: "SQL read inside loop".into(),
            }],
            language_coverage: vec![LanguageLoopCoverage {
                language: "java".into(),
                status: "ready".into(),
                measured: true,
                methods_analyzed: 4,
                reason: String::new(),
            }],
            limitations: vec!["Dynamic dispatch is not resolved.".into()],
        };
        let json = serde_json::to_string(&report).expect("serialize");
        let back: LoopDepthReport = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(report, back);
    }

    #[test]
    fn dead_code_report_round_trips() {
        let report = DeadCodeReport {
            schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
            internal_unreferenced: vec![UnreferencedSymbol {
                symbol_id: "rust:a.rs::(module)#helper@5".into(),
                kind: "method".into(),
                name: "helper".into(),
                file: "src/a.rs".into(),
                line: 5,
                exposure: SymbolExposure::Internal,
                module: "a".into(),
                reason: "No static callers".into(),
            }],
            exported_unreferenced: vec![],
            excluded_entry_points: 2,
            language_coverage: vec![DeadCodeLanguageCoverage {
                language: "rust".into(),
                status: "ready".into(),
                measured: true,
                total_symbols: 10,
                unresolved_calls: 1,
                unreferenced_internal: 1,
                unreferenced_exported: 0,
                reason: String::new(),
            }],
            limitations: vec!["Reflection and DI are not tracked statically.".into()],
        };
        let json = serde_json::to_string(&report).expect("serialize");
        let back: DeadCodeReport = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(report, back);
    }

    #[test]
    fn hotspot_profiles_report_round_trips_and_sorts_severity() {
        assert!(HotspotSeverity::Critical < HotspotSeverity::High);
        assert!(HotspotSeverity::High < HotspotSeverity::Medium);
        assert!(HotspotSeverity::Medium < HotspotSeverity::Low);
        let report = HotspotProfilesReport {
            schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
            thresholds: HotspotThresholdsConfig::default(),
            profiles: vec![HotspotProfile {
                node: "core/billing".into(),
                score: 84.5,
                severity: HotspotSeverity::Critical,
                archetypes: vec![
                    HotspotArchetype::BusFactorRisk,
                    HotspotArchetype::ChronicHotspot,
                ],
                dimensions: HotspotDimensions {
                    complexity: Some(32.0),
                    lines: Some(900),
                    churn: Some(25),
                    bus_factor_50: Some(1),
                    active_days: Some(150),
                    first_commit_ts: Some(1_700_000_000),
                    last_commit_ts: Some(1_712_960_000),
                },
                unmeasured_dimensions: vec![],
                reasons: vec!["Single primary author with sustained churn".into()],
            }],
            unmeasured_dimensions: vec![],
            limitations: vec![],
        };
        let json = serde_json::to_string(&report).expect("serialize");
        let back: HotspotProfilesReport = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(report, back);
    }

    #[test]
    fn service_coupling_report_round_trips() {
        let report = ServiceCouplingReport {
            schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
            pairs: vec![ServicePairCoupling {
                from_service: "orders".into(),
                to_service: "billing".into(),
                call_count: 3,
                shared_types: vec![SharedTypeRef {
                    type_name: "InvoiceDto".into(),
                    file: "services/orders/client.ts".into(),
                    line: 12,
                    source_service: "orders".into(),
                    target_service: "billing".into(),
                }],
                shared_tables: vec!["invoices".into()],
            }],
            metrics: vec![ServiceCouplingMetrics {
                service: "orders".into(),
                fan_in: 1,
                fan_out: 2,
                instability: 0.67,
                shared_type_count: 1,
                self_call_count: 1,
            }],
            self_calls: vec![ServiceSelfCall {
                service: "orders".into(),
                kind: ServiceDependencyKind::HttpCall,
                evidence: vec![ServiceEvidence {
                    file: "services/orders/self.ts".into(),
                    pointer: "fetch".into(),
                    line: Some(8),
                    description: "HTTP call to orders".into(),
                }],
            }],
            attributed_shared_libraries: vec!["core-sdk".into()],
            limitations: vec![],
        };
        let json = serde_json::to_string(&report).expect("serialize");
        let back: ServiceCouplingReport = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(report, back);
    }

    #[test]
    fn semantic_details_loops_and_source_evidence_activity_round_trip() {
        let mut details = crate::semantic_details::SemanticDetails::default();
        let empty = serde_json::to_string(&details).expect("empty");
        assert!(!empty.contains("method_loops") && !empty.contains("call_loops"));
        details
            .method_loops
            .push(crate::semantic_details::MethodLoopDepth {
                method_id: "rust:a.rs::(module)#f@1".into(),
                max_loop_depth: 2,
            });
        details
            .call_loops
            .push(crate::semantic_details::CallLoopSite {
                from_method: "rust:a.rs::(module)#f@1".into(),
                to_method: Some("rust:a.rs::(module)#g@9".into()),
                file: "src/a.rs".into(),
                line: 4,
                loop_depth: 2,
            });
        let json = serde_json::to_string(&details).expect("filled");
        assert_eq!(
            serde_json::from_str::<crate::semantic_details::SemanticDetails>(&json).unwrap(),
            details
        );

        let base_ev = crate::review::SourceEvidence {
            node_id: crate::model::NodeId(1),
            path: Some("src/a.rs".into()),
            lines: Some(42),
            changes: Some(3),
            first_commit_ts: None,
            last_commit_ts: None,
            active_days: None,
        };
        let base_json = serde_json::to_string(&base_ev).expect("base evidence");
        assert!(!base_json.contains("first_commit_ts"));
        assert!(!base_json.contains("last_commit_ts"));
        assert!(!base_json.contains("active_days"));

        let mut full_ev = base_ev;
        full_ev.first_commit_ts = Some(1_700_000_000);
        full_ev.last_commit_ts = Some(1_705_000_000);
        full_ev.active_days = Some(58);
        let full_json = serde_json::to_string(&full_ev).expect("full evidence");
        assert_eq!(
            serde_json::from_str::<crate::review::SourceEvidence>(&full_json).unwrap(),
            full_ev
        );
    }
}
