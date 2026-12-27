# ADR 0003: Quality goals linked to evidence

- **Status:** accepted
- **Date:** 2026-11-06

## Context

ArchGuard reports structural findings (cycles, layer, dependency, ownership
and target-architecture violations, metric thresholds, orphans), review KPIs
and imported evidence (dependency advisories, runtime and test measurements,
test results, coverage, mutation tests). Organizations declare their quality
goals as free text in `[[architecture.goals]]` (`name`, `priority`,
`rationale`). The goals are only listed: in `architecture_context`, the
architecture document and arc42 chapter 1. No output says which declared
goal a finding endangers, or which goal ArchGuard cannot judge at all.

Deriving that link from free text would be guessing. A goal needs a
machine-readable quality characteristic, and the link from evidence to a
characteristic must be the same for every project.

## Decision

1. **Optional goal fields.** `ArchitectureGoal` gains three optional fields.
   Old goal files load unchanged (`serde(default)`), unknown keys stay
   rejected (`deny_unknown_fields`).
   - `attribute`: one ISO/IEC 25010 product quality characteristic:
     `functional_suitability`, `performance_efficiency`, `compatibility`,
     `usability`, `reliability`, `security`, `maintainability`,
     `portability`. Other values are rejected when the configuration loads.
   - `scope`: node-name globs; empty means the whole system. They use the
     same `globset` matching as `layers[].contains` and
     `architecture.model.components[].include`. Invalid globs are rejected
     when the configuration loads.
   - `scenario`: free text quality scenario (stimulus, response, measure).
     ArchGuard shows it and does not evaluate it.
2. **Fixed mapping from evidence to characteristics.** The table below is
   the whole mapping (`archguard-analysis/src/goals.rs`). It does not change
   per project.

   | Characteristic | Evidence sources | What is used |
   |---|---|---|
   | maintainability | `static_analysis` (report findings), `review_kpis` | Findings of kind `cycle`, `layer_violation`, `layer_unranked`, `dependency_rule`, `ownership_rule`, `target_architecture`, `metric_threshold`, `orphan`; KPIs: highest propagation cost, tangledness, SDP violation count, zone of pain and zone of uselessness counts when zones are measured |
   | security | `dependency_advisories` (`.archguard/security.json`) | Saved advisories as findings (`<advisory id>@<package>`), counted by the advisory's own severity; KPI: packages scanned |
   | performance_efficiency | `measurement_runs` (`.archguard/measurement-runs.json`) | Presence and counts the reader already reports (runs, groups, test groups with mixed results, their share) |
   | reliability | `test_results` (`.archguard/tests.json`), `coverage` (`.archguard/coverage.json`), `mutation` (`.archguard/mutation.json`), `measurement_runs` | Presence and counts the readers already report (tests, failed tests, coverage files, unmatched coverage files, mutants, survived mutants, killed share, runs) |
   | functional_suitability, compatibility, usability, portability | none | ArchGuard has no evidence for them |

   A saved snapshot counts as present when its reader reports `ready`,
   `partial` or `stale`; `partial` and `stale` add a gap line.
3. **Per goal assessment.** Each goal yields a `GoalAssessment` with `goal`,
   `priority`, `attribute`, `scope`, `status`, `findings` (finding ids),
   `finding_count_by_severity`, `kpis` (name and value), `evidence_sources`
   (source and `present`) and `gaps`. The status is one of:
   - `unclassified`: no `attribute`. The assessment and the architecture
     questions ask "Which ISO 25010 characteristic does X address?".
   - `not_assessable`: ArchGuard has no evidence source for the
     characteristic.
   - `no_evidence`: the characteristic is assessable, but the needed source
     is absent (for example no saved security scan).
   - `findings`: at least one finding matches.
   - `no_findings`: sources are present and nothing matched. Outputs say
     "no findings from the available sources", never "goal met".
4. **Matching.** A finding matches a goal when its kind maps to the goal's
   characteristic and the scope is empty or one of the finding's nodes
   matches a scope glob. KPIs and imported counts are project-wide; a scoped
   goal names this in its gaps. Dependency advisories name manifests, not
   modules, so a scoped security goal gets `no_evidence` with a gap instead
   of a guessed assignment.
5. **Order and priority.** Goals keep their file order. `priority` stays the
   organization's own string; ArchGuard invents no numeric ranking.
6. **No derived health weights.** `[review] health_weights` are not derived
   from goals. A maintainability goal with priority "high" does not change
   the health index; the weights stay what the configuration states.
7. **Surfaces.** `ArchitectureContext.goal_assessment` (MCP
   `architecture_context`, `archguard review`), the architecture document,
   arc42 chapter 1 (characteristic, scope and status columns) and arc42
   chapter 10 (per goal: scenario, status, linked finding ids, KPIs,
   evidence sources; the English gap texts stay in `architecture_context`).
   Over the MCP 4 KiB budget, every goal keeps its status; only its finding
   id list is shortened and counted in `omitted_arrays`.

## Alternatives

- **Infer the characteristic from goal names or rationale text.** Rejected:
  "Fast delivery" can mean maintainability or performance; a keyword guess
  would attach findings to the wrong goal without the organization noticing.
- **Per-project mapping in the configuration** (for example
  `cycle -> reliability`). Rejected for now: findings would mean different
  things in different projects, and every project would have to maintain a
  table. The fixed table can grow when ArchGuard gains new evidence.
- **Derive `health_weights` from goal priorities.** Rejected: priorities are
  free text without an order ArchGuard may interpret, and a derived weight
  would be a hidden default that changes the health index when someone
  edits a goal's wording.
- **Report "goal met" when nothing matched.** Rejected: absent findings from
  static analysis and imported reports do not show that a quality goal is
  reached.
- **Use the ISO/IEC 25010:2023 characteristic list** (adds safety, renames
  usability to interaction capability and portability to flexibility).
  Not chosen for this change, which specified the eight characteristics of
  the 2011 edition; new values can be added later without breaking
  existing files.

## Consequences

- Goals without `attribute` keep working and produce a question instead of
  an assessment.
- An assessment depends on which reports are saved under `.archguard/`.
  The same goal can move from `no_evidence` to `findings` after an explicit
  `archguard security` scan.
- Every new finding kind must be placed in the mapping; the match in
  `goals.rs` is exhaustive, so the compiler enforces this.
- Statuses report evidence, not conformance. `no_findings` for a
  performance or reliability goal only says that imported measurements
  exist; ArchGuard derives no findings from them.

## History

### 2026-12-26: ISO/IEC 25010:2023, expanded evidence sources, static quality signals and opt-in CI gate

The original decision above stays valid for legacy configurations and
unchanged goals. The quality-goal model, evidence mapping, threshold
evaluation and CI gate were extended as follows (product renamed to Svelo;
state snapshots live under `.svelo/`):

1. **ISO/IEC 25010:2023 characteristics and sub-characteristics.**
   - `QualityAttribute` adds `safety` and accepts the 2023 aliases
     `interaction_capability` (deserializes to `usability`) and
     `flexibility` (deserializes to `portability`) without breaking
     existing configurations or serialized values.
   - `ArchitectureGoal` gains optional `sub_attribute`
     (`QualitySubAttribute`, 26 sub-characteristics across all nine
     characteristics, each mapped via `QualitySubAttribute::parent()` to
     its parent `QualityAttribute`). A goal declaring `sub_attribute`
     without `attribute` inherits the parent characteristic automatically;
     if both are declared, they must match.
   - Reports (`arc42` chapters 1 & 10 EN/DE and `architecture_doc`) render
     `<attribute> / <sub_attribute>` when `sub_attribute` is present and
     keep legacy output byte-identical when omitted.

2. **Expanded fixed evidence mapping (`svelo-analysis/src/goals.rs`, `svelo-engine/src/quality_goals_sources.rs`).**
   Eleven additional `EvidenceSource` variants were wired lazily from
   existing Svelo analyses and saved snapshots (no external scanner or
   compiler invocations, bounded advisory collection):

   | Characteristic | Evidence sources | Notes / static & imported signals |
   |---|---|---|
   | `maintainability` | `static_analysis`, `review_kpis`, `search_definitions`, `hotspot_profiles`, `quality_sarif`, `testability_signals` | Adds 5D hotspot archetypes & bus-factor-1 profiles (`hotspot_profiles`), imported SARIF quality findings (`quality_sarif`), and static module testability signals (`testability_signals`) |
   | `security` | `dependency_advisories`, `trust_boundaries`, `observability_signals`, `quality_sarif` | Adds trust-boundary & data-classification model (`trust_boundaries`, ADR 0033), PII-in-logs signals (`observability_signals`), and SARIF security findings (`quality_sarif`) |
   | `performance_efficiency` | `measurement_runs`, `runtime_profile`, `static_performance`, `search_definitions` | Adds imported runtime trace profiles (`runtime_profile`, ADR 0004) and static loop / N+1 analysis (`static_performance`, ADR 0035) |
   | `reliability` | `test_results`, `coverage`, `mutation`, `measurement_runs`, `resilience_signals`, `observability_signals`, `search_definitions` | Adds hard defects (`reliability-tests-failed`, `reliability-flaky-tests`), static service resilience signals (`resilience_signals`: single replica, missing probes/limits, sync chains, shared-fate datastores) and missing telemetry signals (`observability_signals`) |
   | `compatibility` | `api_contracts`, `data_contracts` | OpenAPI/GraphQL (`api_contracts`) and ODCS (`data_contracts`) contract checks |
   | `portability` | `portability_signals` | Static portability and cloud lock-in signals (`portability_signals`: unpinned images, cloud SDK in domain, cloud providers) |
   | `functional_suitability`, `usability`, `safety` | none | Still `not_assessable` by Svelo (no guessed assessments) |

   `sub_attribute` narrows static structural findings and matching
   advisories to the declared sub-characteristic.

3. **Quantitative thresholds (`GoalThresholds` & `GoalThresholdBreach`).**
   `ArchitectureGoal` gains optional `thresholds` (`GoalThresholds`,
   `deny_unknown_fields`): `max_findings`, `max_failed_tests`,
   `max_flaky_test_percent`, `min_coverage_percent`,
   `min_mutation_killed_percent`, `max_p95_latency_ms`, `max_n_plus_one`,
   `max_breaking_changes`, `max_propagation_cost`, `max_tangledness`,
   `max_bus_factor_1_hotspots`, and `max_unpinned_images`.
   - Unmeasured metrics record an explicit gap and never fabricate a
     breach.
   - Any breach adds a `GoalThresholdBreach` (`metric`, `actual`, `limit`,
     `message`) to `GoalAssessment.threshold_breaches` and transitions the
     goal status to `findings`.
   - `arc42` chapter 10 (EN/DE) and `architecture_doc` render breaches as
     a bounded, sanitized list (control chars, Unicode line separators,
     HTML and Markdown syntax escaped) and omit the section when empty.

4. **Opt-in CI gate, baseline ratchet and `accept-risk` ADR link.**
   - `ArchitectureGoal` gains `enforce: bool` (default `false`). When
     `enforce = true` — or globally via CLI `svelo check --fail-on-goal-findings`
     or MCP `check` parameter `fail_on_goal_findings: true` (rejected when
     combined with incremental `--changed` / `changed`) — matching goal
     findings and threshold breaches are projected into deterministic
     `FindingKind::QualityGoal` (`goal:*`) error findings (bounded per goal
     and per run, never fed back into recursive goal assessment).
   - `Baseline` gains `quality_goals: BTreeSet<String>` (backward-compatible
     via `serde(default)`), ratcheting recorded `goal:*` findings and
     emitting `Severity::Info` notices once resolved.
   - Review register `accept-risk` decisions suppress a `FindingKind::QualityGoal`
     finding only when paired with a valid `adr_link` (and non-expired
     `expires_on`, matching ADR 0032's fitness-rule discipline).
