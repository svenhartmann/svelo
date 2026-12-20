# ADR 0033: Trust boundaries and PII data-lineage overlay

- **Status:** proposed
- **Date:** 2026-12-08

## Context

ArchGuard already extracts three static architectural views that remain
unconnected from a security and data-protection perspective:

1. **Deployment and service topology** (`archguard-services`): Docker Compose
   files, Kubernetes workloads and Services, Terraform workloads and managed
   datastores ([ADR 0015](0015-terraform-deployment-evidence.md)), service-to-service
   dependencies (`ConfiguredHttp`, `HttpCall`, `GrpcCall`, `Event`,
   `ConfiguredReference`), HTTP routes (`ServiceRoute`), relational datastores,
   DDL/ORM tables and SQL read/write accesses ([ADR 0012](0012-datastore-tables.md)),
   plus Elasticsearch/OpenSearch index artifacts, fields and usages
   ([ADR 0023](0023-elasticsearch-artifacts.md), [ADR 0025](0025-search-crate.md)).
2. **Endpoint authentication and authorization** (`archguard-engine` /
   `archguard-flow-*`): over 20 framework extractors producing `UiFlow`
   endpoints, effective access states (`AccessState::Open`,
   `AccessState::Protected`, `AccessState::Undeclared`), roles, policies, and
   service-layer checks (`ui_flow_roles`, `ui_flow_service`,
   `ui_flow_service_cs`, [ADR 0021](0021-ui-flow-and-permission-simulator.md)).
3. **Static security and declared data contracts**: dependency advisories and
   static connection-string credential findings in `SecurityReport`
   (`security.rs`, `security_config.rs`), and declared ODCS v3 data contracts
   carrying column-level `classification` metadata
   ([ADR 0027](0027-data-contracts-and-semantic-models.md)).

When architects perform threat modeling, GDPR/privacy reviews or security
audits, four structural questions remain unanswered across these views:

1. **Where are the trust boundaries?** Knowing that service A talks to service B
   does not show whether A is directly exposed to the public internet, sits
   behind an edge gateway, is isolated inside a cluster, or has no deployment
   evidence at all.
2. **Which endpoints reach sensitive stores without static auth evidence?**
   `UiFlow` knows endpoint guards and `ServiceTopology` knows table accesses,
   but the two are never correlated against deployment exposure and data
   classification.
3. **Where does classified or personal data travel statically?** A table
   containing PII may be read by a service, shared across service boundaries
   without a data contract, or indexed into an Elasticsearch/OpenSearch index
   without a redaction or indexing policy.
4. **Are datastores directly exposed?** Deployment files frequently expose
   databases via Compose `ports:` (`0.0.0.0`), Kubernetes
   `LoadBalancer`/`NodePort`, or Terraform `publicly_accessible = true`, which
   currently produces neither a trust-zone classification nor a security
   finding.

At the same time, naive security overlays fail in practice for two opposite
reasons: silently assuming "internal/safe" when deployment files are missing,
and presenting heuristic column-name guesses (`email`, `name`) as proven PII
facts, drowning teams in false positives.

## Decision

Introduce a purely static **Trust-Boundaries & PII Data-Lineage Overlay** across
`archguard-core`, `archguard-services`, `archguard-engine`, `archguard-report`,
`archguard-cli`, `archguard-mcp`, and the existing `Security` and `Services`
desktop views.

### 1. Core principles: static only, honest uncertainty, byte-identical when absent

- **No runtime probing, no payload inspection.** ArchGuard never connects to a
  cluster, cloud API, database, or search engine, and never extracts, stores,
  serializes, or logs real data values, sample rows, secrets, or credentials.
  Only structural metadata (service/datastore/table/column/index/field names,
  classification tags, file paths, line numbers, YAML/HCL pointers) is kept.
- **Never guess "internal/safe" on missing evidence.** When deployment
  manifests are missing, incomplete, interpolated (`var.*`, `local.*`, unrendered
  Helm/Kustomize templates), or ambiguous, a service's or datastore's trust zone
  is explicitly **`unknown`** (never `internal_service`) and a diagnostic clears
  `complete`.
- **Never claim runtime proof.** Absence of static auth evidence is reported
  explicitly as `no_static_auth_evidence_found` (an API gateway, service mesh,
  reverse proxy, or custom runtime middleware outside static scope is not ruled
  out). Data lineage represents static reachability along configured/code edges,
  not proven runtime data flow or field-level taint tracking.
- **Byte-identical when absent.** All new fields on `Config`, `ServiceTopology`,
  and `SecurityReport` use `#[serde(default, skip_serializing_if = "...")]`.
  Repositories without trust-boundary or classification evidence produce
  byte-identical CLI, MCP, arc42, and golden-file outputs.
- **Bounded, linear reads.** All readers reuse the no-follow bounded file
  helpers (`archguard-flow-common`), `yaml_guarded`, and single-pass per-file
  tables; no per-match rest-of-file scans. Every unreadable or non-literal
  construct yields a diagnostic with `file:line` or pointer, never a silent skip.

### 2. Static trust-boundary classification

Each service and datastore node receives a `TrustZone` and explicit
`ExposureEvidence[]` derived strictly from static deployment manifests:

| Zone | Static evidence required |
| --- | --- |
| `public_internet` | Kubernetes `Ingress` / Gateway API `HTTPRoute` targeting the service's selecting `Service`; Kubernetes `Service` of `type: LoadBalancer` or `NodePort` (unless explicitly annotated internal); Compose `ports:` publishing on `0.0.0.0`, `::`, or without a loopback `host_ip`; Terraform public `aws_lb`/`aws_alb` (`internal = false`/default), `aws_apigatewayv2_api` / `aws_api_gateway_rest_api`, `azurerm_container_app` (`ingress.external_enabled = true`), `google_cloud_run_*` with `allUsers`, or Security Group ingress `0.0.0.0/0` / `::/0` attached to the workload. |
| `edge_dmz` | Explicit reverse proxy / API gateway / ingress controller sitting between `public_internet` and internal services — evidenced by known proxy/gateway deployment config (e.g. nginx/envoy/traefik/haproxy/kong/yarp/spring-cloud-gateway image or K8s Ingress/Gateway routing to backend services, Compose service bridging a published network and an `internal: true` network, or Terraform ALB/API Gateway targeting private backend workloads). Never guessed from a service name alone. |
| `internal_service` | Positive static isolation evidence: Kubernetes `Service` of `type: ClusterIP` with no targeting `Ingress` (strengthened when a `NetworkPolicy` restricts pod/namespace ingress); Compose service with no published host `ports:` (or only `expose:` / `127.0.0.1` loopback binding) on Compose networks; Terraform workload in private subnets/security groups without `0.0.0.0/0` ingress and without public LB/Gateway binding. |
| `datastore` | Any node classified by `service_datastores` (known datastore image, managed Terraform datastore resource, external datastore host, embedded DB). Carries an orthogonal `DatastoreExposure` (`public`, `loopback`, `internal`, `unknown`) so a publicly exposed database retains zone `datastore` while explicitly surfacing `public` exposure. |
| `unknown` | Default whenever deployment manifests are absent, incomplete (e.g., manifest-only project without Compose/K8s/Terraform, `network_mode: host`, unrendered Helm/Kustomize, Terraform `var.*`/`local.*` for exposure or CIDR blocks). |

Lookalike guards prevent misclassifying non-exposure fields (e.g., Compose
`expose:` is container-internal, not host-published; `127.0.0.1:5432:5432` is
`loopback`, not `public_internet`; Kubernetes `Service` without matching
selector labels does not classify unrelated workloads).

### 3. Endpoint authentication evidence

In `archguard-engine`, `UiFlow` endpoints (`endpoints[]` + `service_layers[]`
evaluated via `UiFlow::effective_access`) are correlated with each service's
source directory and `ServiceTopology.routes`:

- **`declared_auth`**: `AccessState::Protected(_)` from controller attributes,
  annotations, route guards, or `[views.access]` configuration (e.g.,
  `[Authorize]`, `@PreAuthorize`, `@Secured`, `@RolesAllowed`, NestJS/Express/
  FastAPI/Django/Laravel/Rails/Go guards). Preserves the condition label and
  `file:line`.
- **`explicitly_open`**: `AccessState::Open` (e.g., `[AllowAnonymous]`,
  `permitAll()`, `@PermitAll`).
- **`no_static_auth_evidence_found`**: `AccessState::Undeclared`, or a route in
  `ServiceTopology.routes` for which no static auth declaration was observed.
  Always accompanied by the caveat that external gateway, mesh, or custom
  middleware auth is outside static scope.
- **`incomplete`**: a `UiFlow` gap/unreadable guard applies to the endpoint's
  handler or application.

### 4. Data classification: strict two-tier evidence model

To prevent false-positive name guessing from being treated as architectural
fact, every classification entry carries an explicit `ClassificationEvidenceLevel`:

1. **Tier 1 — `declared` (authoritative):**
   - **ODCS v3 contracts ([ADR 0027](0027-data-contracts-and-semantic-models.md)):**
     `schema[].properties[].classification` (and object-level classification
     tags) from discovered `kind: DataContract` (`apiVersion: v3.*`) files. When
     ADR 0027's `DataContractReport` is present on `ServiceTopology`, its parsed
     classifications are consumed directly; until ADR 0027 lands (or as a shared
     helper), a bounded ODCS classification reader extracts `schema[].name` /
     `physicalName` and `properties[].classification` using the same strict
     detection and lookalike rules.
   - **Explicit `archguard.toml` declarations (`[security.data_classification]`):**
     table, column, or search-index entries declaring canonical sensitivity
     levels (`pii`, `confidential`, `restricted`, `internal`, `public`),
     optional `owner_service`, optional `contract_ref`, and optional
     `search_policy` (`allowed`, `redacted`, `tokenized`, `forbidden`).
   - **Explicit source-code classification annotations:** recognized declarative
     annotations on entity classes or fields (`[PersonalData]`,
     `[ProtectedPersonalData]`, `@PersonalData`, `@SensitiveData`,
     `@DataClassification("...")`, plus project-configured custom annotation
     names under `[security.data_classification].annotations`). Comments and
     free text are never treated as declarations.
2. **Tier 2 — `heuristic_candidate` (optional, strictly segregated):**
   - Conservative, token-bounded match on physical DDL column names
     (`ServiceTable.columns`) and Elasticsearch/OpenSearch mapping leaf field
     names (`SearchIndexDetail.fields`) against a curated, minimal high-signal
     PII vocabulary (`ssn`, `social_security_number`, `iban`, `tax_id`,
     `passport_number`, `national_id`, `credit_card`, `card_number`, `email`,
     `email_address`, `phone_number`, `date_of_birth`, `birth_date`,
     `street_address`, `ip_address`).
   - Strict negative lookalike filters reject metadata/counter/boolean/template
     columns (`email_template_id`, `email_count`, `is_email_verified`,
     `ssn_enabled`, `iban_format`, `birth_year_bucket`, `phone_country_code`).
   - Controlled by `[security.data_classification] heuristic_candidates = true`
     (default `true` for visibility in advisory views, switchable to `false`).
   - **Never conflated with `declared`:** UI badges, CLI sections, MCP fields,
     arc42 tables, and findings always separate `declared` from
     `heuristic_candidate`. Opt-in `check` gates ignore `heuristic_candidate`
     findings unless `include_heuristic_in_gate = true` is explicitly set.

### 5. Static PII data-lineage graph

Using existing static edges in `ServiceTopology`, `archguard-engine` derives
cycle-safe, bounded (max 4 service hops) lineage paths:

```text
Datastore / Table (classified)
  ──[TableAccess / ServiceTable]──▶ Service (Read / Write)
  ──[ServiceDependency / ServiceRoute]──▶ Downstream Service(s)
  ──[elasticsearch.usages (write)]──▶ Search Index
  ──[TrustZone + EndpointAuthSummary]──▶ Public / Edge / Internal / Unknown Boundary
```

Each path records its `classification`, `evidence_level` (`declared` or
`heuristic_candidate`), ordered hops with `ServiceEvidence`, and terminating
boundary + auth state.

### 6. Boundary and lineage findings (opt-in gate)

Four deterministic findings are computed statically on every `read_security` /
`scan_security` (never written into `.archguard/security.json`, mirroring
`SecurityReport.configuration`) and attached to
`ServiceTopology.trust_boundaries.findings` when topology is enriched with
config and `UiFlow`:

| Rule ID | Default severity (`declared` / `heuristic`) | Trigger condition |
| --- | --- | --- |
| `public_datastore_exposure` | `critical` (if declared classified) / `high` (otherwise) | Datastore node has `DatastoreExposure::Public` (Compose `ports:` on `0.0.0.0`/all interfaces, K8s `LoadBalancer`/`NodePort`/`Ingress`, Terraform `publicly_accessible = true`, GCP Cloud SQL `ipv4_enabled` + `0.0.0.0/0`, Azure `public_network_access_enabled = true`, or SG `0.0.0.0/0` ingress on datastore port). |
| `public_endpoint_reaches_classified_store_without_auth_evidence` | `high` / `medium` | Service in `public_internet` (or reachable via `edge_dmz` from public ingress) has an endpoint with `explicitly_open` or `no_static_auth_evidence_found` and reaches (directly or within bounded service hops) a table/store classified as `pii`, `confidential`, or `restricted`. |
| `classified_data_crosses_service_boundary_uncontracted` | `medium` / `low` | Two or more services access a classified table (`datastores.shared` / `TableAccess`) or a service owning a classified table transmits across a service boundary (`ConfiguredHttp`, `HttpCall`, `GrpcCall`, `Event`) without a covering active ODCS data contract (ADR 0027) or explicit `[security.data_classification]` sharing declaration. |
| `classified_table_indexed_in_search_without_policy` | `high` / `medium` | A service reads a classified table and writes to an Elasticsearch/OpenSearch index (`elasticsearch.usages`, `access == "write"`), or an index mapping carries classified fields, without a declared `search_policy` (`redacted`, `tokenized`, `allowed`) or an attached ingest pipeline with explicit redaction/removal processors. |

**Opt-in CI gate (`archguard.toml`):**

```toml
[security.trust_boundaries]
check = false                      # opt-in: true promotes rules into `archguard check`
errors = []                        # e.g. ["public_datastore_exposure"]
disabled = []                      # switch off individual rules everywhere
include_heuristic_in_gate = false  # never fail CI on heuristic candidates by default

[security.data_classification]
heuristic_candidates = true
annotations = []                   # optional custom annotation names

[[security.data_classification.tables]]
table = "customers"
schema = "public"                  # optional
columns = ["email", "iban"]        # optional; empty means whole table
classification = "pii"             # pii | confidential | restricted | internal | public
owner_service = "billing-api"      # optional
contract_ref = "odcs:customers"    # optional
search_policy = "forbidden"        # optional: allowed | redacted | tokenized | forbidden
```

- When `[security.trust_boundaries] check = false` (default), `archguard check`
  is completely unchanged.
- When `check = true`, findings integrate into `check_gate.rs` as
  `FindingKind::Convention` with full support for baselines and review-register
  `AcceptRisk` decisions (including `expires_on`).
- `SecurityReport.schema_version` remains `1`; `boundary_findings` and
  `trust_summary` are never written into `.archguard/security.json` and do not
  depend on Trivy's scan status (`not_scanned` with boundary findings is never
  reported as clean).

### 7. Presentation across ArchGuard surfaces

#### 7.1 Desktop UI (`archguard-desktop` & `archguard-desktop-ui`)

No new top-level tab is added to [app.slint](../../crates/svelo-desktop-ui/ui/app.slint).

1. **`Security` tab ([security_view.slint](../../crates/svelo-desktop-ui/ui/security_view.slint), `security_ui.rs`):**
   - Adds a static **Trust boundaries & PII lineage** section next to
     `Credentials in configuration`, visible regardless of Trivy's `not_scanned`
     state and hidden when empty.
   - Displays zone summary, separate counts for `Declared` vs. `Heuristic
     candidate` classifications, and finding rows with rule, severity, evidence
     tier badge, lineage path, and static-observation caveat.
   - Included in the Security tab's JSON and Markdown exports (`export/security.rs`).
2. **`Services` tab ([services_view.slint](../../crates/svelo-desktop-ui/ui/services_view.slint), [services_tree.slint](../../crates/svelo-desktop-ui/ui/services_tree.slint), `services_ui.rs`):**
   - Adds a toolbar toggle **Trust & PII overlay** (shown when trust-boundary or
     classification data is present) that overlays zone badges (`Public`,
     `Edge/DMZ`, `Internal`, `Store`, `Unknown`) on service rows and marks
     classified-data lineage edges (solid accent for `Declared`, muted/dashed
     marker for `Heuristic candidate`).
   - Adds a collapsible `Trust boundaries & PII lineage` disclosure under
     `Details` (following `Patterns`, `Contracts`, `Elasticsearch`) and shows
     the selected service's trust zone, exposure evidence, endpoint auth summary,
     and classified-table lineage in `ServicesInspector`.

#### 7.2 CLI and MCP (`archguard-cli`, `archguard-mcp`)

- `archguard security`: renders the boundary findings section in text output
  when non-empty and includes `boundary_findings` / `trust_summary` in JSON
  (omitted when empty). Existing `--fail-on-found` behavior stays compatible;
  boundary findings fail only when `--include-boundaries` or
  `[security.trust_boundaries] check = true` is active.
- `archguard services`: streams `trust_boundaries` inside `ServiceTopology` JSON
  (omitted when empty) and prints a concise Trust Boundaries summary in text
  mode when non-empty.
- **MCP `security_findings`:** adds paginated `boundary_findings`
  (`boundary_offset`, `evidence_level` filter, `boundary_total`,
  `boundary_matching`, `boundary_next_offset`) strictly within the 4 KiB
  `MAX_RESPONSE_BYTES` budget, preserving advisory and configuration slices.
- **MCP `service_topology`:** adds `trust_boundaries` totals, `zone_counts`, and
  `classification_counts` within the 4 KiB budget; omits detailed hop arrays
  first during truncation so totals remain exact.

#### 7.3 arc42 documentation (`archguard-report`)

- **Chapter 8 (Crosscutting Concepts — Security concept):** emits a bilingual
  (EN/DE, [ADR 0008](0008-arc42-document-language.md)) subsection *"Trust
  boundaries and data classification (static)"* / *"Vertrauensgrenzen und
  Datenklassifikation (statisch)"* when evidence exists: service trust zones
  (explicitly listing `unknown`), declared vs. heuristic classifications in
  separate tables, and static PII lineage paths with explicit static-scope
  caveats.
- **Chapter 10 (Quality Requirements):** emits static security boundary findings
  (split by `declared` vs. `heuristic_candidate`), datastore exposure counts,
  and configured `[security.trust_boundaries]` gate rules as static
  observations.

### 8. Crate placement

No new workspace crate and no `scripts/checks/check_architecture.py` allowlist
change are required:

- **`archguard-core` (L0):** data model (`trust_boundaries.rs`) and `[security]`
  config (`Config.security` with `skip_serializing_if` when default).
- **`archguard-services` (L2):** deployment exposure & trust-zone extractor
  (`service_trust_boundaries.rs`, fed by `service_deployments.rs` and
  `service_terraform.rs`), plus ODCS/code/heuristic classification extractors
  (`service_data_classification.rs`). Keeps `archguard-services` config-free
  and avoids adding `flow-*` dependencies to `archguard-services`.
- **`archguard-engine` (L2):** cross-domain correlation (`trust_lineage.rs`,
  `security_boundaries.rs`) joining `ServiceTopology` + `UiFlow` + `Config`,
  wiring into `security.rs` (`read_security` / `scan_security`), `check_gate.rs`,
  and `arc42.rs`.
- **`archguard-report`, `archguard-cli`, `archguard-mcp`, `archguard-desktop`,
  `archguard-desktop-ui`:** surface adapters only, zero analysis logic.

## Alternatives

- **Add a new top-level `Privacy` or `Trust` tab in the desktop UI.** Rejected:
  [app.slint](../../crates/svelo-desktop-ui/ui/app.slint) already carries 13
  top-level tabs; repositories without deployment or PII declarations would see
  an empty tab. Placing findings in `Security` and the topology overlay in
  `Services` keeps security posture and service maps together.
- **Treat heuristic column-name matches as proven PII.** Rejected: columns such
  as `email_template_id`, `ip_version`, or `name` generate unacceptable false
  positives and erode trust in `archguard check`. Strict separation between
  `declared` and `heuristic_candidate` gives visibility without noisy gates.
- **Default services without deployment files to `internal_service`.** Rejected:
  missing deployment manifests mean exposure is unknown, not private. Guessing
  "internal" creates dangerous false negatives during security reviews.
- **Depend directly on `ui_flow` from `archguard-services`.** Rejected:
  `archguard-services` deliberately stays independent of the 10 `flow-*` crates
  ([ADR 0026](0026-engine-domain-crates.md)). Performing the `ServiceTopology` +
  `UiFlow` join in `archguard-engine` preserves strict Layer 2 isolation and
  keeps `check_architecture.py` unchanged.
- **Full inter-procedural data-flow / field-level taint analysis in v1.**
  Rejected: cross-language taint analysis across 12+ languages requires
  compiler-grade points-to graphs and explodes scope. Static table-to-service-to-
  boundary reachability delivers immediate architectural value with transparent,
  auditable limitations.
- **Store boundary findings inside `.archguard/security.json`.** Rejected:
  `.archguard/security.json` is a Trivy dependency snapshot keyed by lockfile
  hashes. Recomputing static boundary findings on read (like
  `SecurityReport.configuration`) guarantees freshness without breaking
  fingerprint semantics or requiring Trivy to be installed.

## Consequences

- Repositories without Compose/K8s/Terraform manifests, ODCS contracts,
  annotations, or `[security]` config see zero UI clutter and byte-identical
  CLI/MCP/arc42/golden outputs.
- Teams gain an immediate, offline, zero-cluster-access architectural threat
  model linking deployment exposure, endpoint auth declarations, relational
  tables, ODCS contracts, and Elasticsearch indices.
- Static lineage operates at service/table/index granularity rather than
  per-field runtime taint flow: a service that reads a PII table on one route
  and exposes an unrelated public route without auth may produce a coarse-grained
  service-level finding unless route-to-table call evidence narrows it (documented
  explicitly in every finding caveat and targeted for refinement in follow-ups).
- Coordinating with [ADR 0027](0027-data-contracts-and-semantic-models.md):
  once `ServiceTopology.data_contracts` is implemented, `service_data_classification`
  and `classified_data_crosses_service_boundary_uncontracted` consume it directly
  without duplicating ODCS parsing.

## Open points

- **Route-to-table narrowing via call graphs:** when compiler-backed call graphs
  (`archguard-semantic`, Java/Kotlin/C#/TypeScript) are available, should
  `public_endpoint_reaches_classified_store_without_auth_evidence` narrow
  service-level reachability to the specific controller handler's call tree,
  falling back to service-level reachability with an explicit note when no call
  graph exists?
- **Project-set merge ([ADR 0024](0024-project-sets.md)):** how cross-repository
  lineage paths should be merged when a public BFF lives in repo A, an internal
  service + PII table live in repo B, and an ODCS contract lives in repo C.
- **Gateway-level auth declarations:** whether static Ingress/API-Gateway
  authentication annotations (e.g., `nginx.ingress.kubernetes.io/auth-url`,
  `aws_apigatewayv2_authorizer`, Istio `RequestAuthentication`) should become a
  separate `edge_auth_evidence` source in Phase 2 to reduce false positives on
  services relying on perimeter authentication.
- **Elasticsearch ingest-pipeline redaction rules:** exact processor allowlist
  (e.g., `remove`, `redact`, `fingerprint`, `drop`) that counts as a valid
  redaction policy vs. requiring an explicit `[security.data_classification]`
  `search_policy`.

## History

- **2026-12-08:** Proposed as ADR 0033 covering static trust-boundary
  classification, two-tier PII data classification, lineage overlay, opt-in
  gates, and cross-surface integration.
