//! The command-line interface as clap sees it.

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};
use svelo_engine::Level;

/// Default location of the graph-DB mirror of `db sync|query`
/// (Kap. 8, T33).
pub(crate) const DEFAULT_DB_PATH: &str = ".svelo/graph.db";

/// Default row cap of `db query` (mirrors the MCP's `DEFAULT_LIMIT`).
pub(crate) const DEFAULT_DB_LIMIT: usize = 20;

#[derive(Parser)]
#[command(
    name = "svelo",
    version,
    about = "Analyze software architecture and dependencies."
)]
pub(crate) struct Cli {
    /// Config file; defaults to <project>/.svelo/svelo.toml, then legacy svelo.toml.
    #[arg(long, global = true, value_name = "PFAD")]
    pub(crate) config: Option<PathBuf>,
    /// Output format. `mermaid` is only valid for `cycles`, `sarif`
    /// only for `check`, `compact` only for `mcp`, `asciidoc` and `docx`
    /// only for `doc --arc42`; `graph` has its own `--format` (dot, mermaid,
    /// json, graphml, gexf, structurizr).
    #[arg(
        long,
        global = true,
        value_name = "FORMAT",
        value_enum,
        default_value = "text"
    )]
    pub(crate) format: Format,
    /// Suppress summary and finding output on stdout.
    #[arg(long, short = 'q', global = true)]
    pub(crate) quiet: bool,
    /// Extra diagnostics on stdout.
    #[arg(long, short = 'v', global = true)]
    pub(crate) verbose: bool,
    /// Set by `main` when `--format` was explicitly passed on the command line.
    #[arg(skip)]
    pub(crate) format_explicit: bool,
    #[command(subcommand)]
    pub(crate) command: Command,
}

/// Global `--format` value set. `dot`, `graphml` and `gexf`
/// exist only for `graph`, `table` only for `db query` and `trend`; these
/// commands re-declare `--format` as their own (subcommand-level)
/// argument, with the defaults `dot` and `table`. Every other command
/// rejects the foreign values at runtime, like `mermaid`/`sarif` outside
/// their home commands. (The re-declared argument must share this type: clap keeps
/// one arg per id, and the global's parent-side downcast would break on
/// a foreign enum.)
#[derive(Copy, Clone, PartialEq, Eq, ValueEnum)]
pub(crate) enum Format {
    Text,
    Json,
    Mermaid,
    Sarif,
    Dot,
    Graphml,
    Gexf,
    Table,
    /// Only for `ui-flow matrix`.
    Csv,
    /// Markdown PR comment against `review --base`.
    PrComment,
    /// CycloneDX 1.6 JSON, only for `sbom`.
    Cyclonedx,
    /// Structurizr DSL (C4) of `graph`.
    Structurizr,
    /// AsciiDoc of `doc --arc42`.
    Asciidoc,
    /// Word document of `doc --arc42`, e.g. for a Confluence import.
    Docx,
    /// Markdown output (accepts `--format md` or `--format markdown`).
    #[value(alias = "md")]
    Markdown,
    /// Interactive self-contained offline HTML report of `report` (ADR 0030).
    Html,
    /// Token-optimized sparse JSON for `mcp` (default under `--profile compact`).
    Compact,
}

#[derive(Copy, Clone, PartialEq, Eq, ValueEnum)]
pub(crate) enum LevelArg {
    Module,
    File,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Cross-layer impact analysis across data, code, domain, service, contract, UI and tests.
    Impact(Box<ImpactArgs>),
    /// Bundle pre-change risk signals (layers, impact, tests, hotspots, reviewers, security).
    Preflight(Box<PreflightArgs>),
    /// Assemble architecture findings, change impact, evidence gaps and review decisions.
    Review(Box<ReviewArgs>),
    /// Record and inspect review decisions (`.svelo/reviews.json`).
    ReviewDecision {
        #[command(subcommand)]
        action: ReviewDecisionAction,
    },
    /// Extract the graph, write it as JSON (`--out`) and print a summary.
    Scan(Box<ScanArgs>),
    /// Report cycles.
    Cycles(Box<CyclesArgs>),
    /// List and explain built-in fitness rule packs and active custom rules.
    Rules {
        #[command(subcommand)]
        action: RulesAction,
    },
    /// The CI command: cycles + layer rules + thresholds against the
    /// config.
    Check(Box<CheckArgs>),
    /// Scan dependency advisories with Trivy and save .svelo/security.json.
    Security(Box<SecurityArgs>),
    /// Third-party dependencies from the lockfiles (offline) as CycloneDX
    /// 1.6 (`--format cyclonedx`), JSON or text summary with licence states.
    Sbom {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
    },
    /// A shareable single-file report (Markdown with Mermaid diagrams):
    /// KPIs, gate findings, cycles, review priorities, services, diagrams.
    Report {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Write the report to this file instead of standard output.
        #[arg(long, value_name = "DATEI")]
        out: Option<PathBuf>,
    },
    /// Coupling metrics per module.
    Metrics(MetricsArgs),
    /// Ranked, explained review candidates from coupling, cycles and Git churn.
    Hotspots(Box<HotspotsArgs>),
    /// Find repeatedly co-changing source pairs without static import edges.
    CoChange(Box<CoChangeArgs>),
    /// Explain CODEOWNERS boundaries and configured forbidden team directions.
    Ownership {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
    },
    /// Structural load, heavy imports, barrels and compiler-backed abstractions.
    Performance {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
    },
    /// Compiler-backed classes, methods, calls and per-language coverage.
    Calls {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
    },
    /// Interprocedural loop nesting hotspots and static N+1 candidates.
    Loops {
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
    },
    /// Call-graph dead-code screening for statically unreferenced symbols.
    DeadCode {
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Also include exported/public unreferenced symbols.
        #[arg(long)]
        include_exported: bool,
    },
    /// Structural cohesion of immediate package members and split-review candidates.
    Cohesion {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Compiler-backed class cohesion (LCOM4), groups and instance complexity.
        #[arg(long)]
        classes: bool,
    },
    /// Propose bounded-context hypotheses from static imports, Git co-change,
    /// SQL tables and CODEOWNERS, with validated simulation ops (ADR 0034).
    Decompose(Box<DecomposeArgs>),
    /// Read quality history, or explicitly record current per-package measurements.
    QualityHistory {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        #[arg(long)]
        record: bool,
        #[arg(long, requires = "record")]
        tag: Option<String>,
    },
    /// Import JUnit test results, optional exact source mappings, and recommend affected tests.
    TestEvidence(Box<TestEvidenceArgs>),
    /// Import or read mutation-testing-elements JSON evidence without executing tests.
    Mutations {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        #[arg(long, value_name = "JSON")]
        report: Option<PathBuf>,
        #[arg(long, requires = "report", value_name = "PFAD")]
        source_root: Option<PathBuf>,
    },
    /// Compare findings with an expert assessment: recall, precision, unjudged findings (ADR 0005).
    Evaluate {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Assessment file (default: <project>/.svelo/assessment.toml).
        #[arg(long, value_name = "DATEI")]
        assessment: Option<PathBuf>,
        /// Write a template with every current finding as an unjudged stub; never overwrites.
        #[arg(long)]
        init: bool,
    },
    /// Assess architecture pattern candidates from original graph, compiler and contract evidence.
    Patterns {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
    },
    /// Import CPD XML or run the built-in token scan, or read saved duplicate groups.
    Duplicates(Box<DuplicatesArgs>),
    /// Import an OpenAPI contract for an exact service ID, or read saved comparisons and GraphQL schemas.
    Contracts(Box<ContractsArgs>),
    /// Import test coverage, or read its saved snapshot and change-impact ranking.
    Coverage {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// JaCoCo/Cobertura/Clover XML or LCOV tracefile; relative paths are resolved under the project.
        #[arg(long, value_name = "DATEI")]
        report: Option<PathBuf>,
        /// Project-relative source prefix for report paths (e.g. src/main/java).
        #[arg(long, requires = "report", value_name = "PFAD")]
        source_root: Option<PathBuf>,
    },
    /// Check which external packages this OS (macOS/Windows/Linux) needs for
    /// full features: git history, Java/C#/TypeScript call analysis. Always exit 0.
    Doctor,
    /// Replace this binary with the latest published GitHub release after
    /// verifying its SHA-256 checksums.
    Update {
        /// Only report whether a newer release exists; change nothing.
        #[arg(long)]
        check: bool,
    },
    /// Import/read SARIF quality findings, optionally gate changed-code quality.
    Quality(Box<QualityArgs>),
    /// Compare modeled logical components and allowed directions with actual imports.
    Architecture {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
    },
    /// Check ADR-to-code drift against configured layer, dependency and fitness guards.
    Adr(Box<AdrArgs>),
    /// Discover monorepo projects, applications and Compose HTTP/startup dependency cycles.
    Services(Box<ServicesArgs>),
    /// Access chain per endpoint: screens, endpoint check, service and data checks.
    ///
    /// The effective condition is the endpoint's ANDed with every enforced
    /// service layer; path-only and hint layers are shown, never counted.
    AccessLayers {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// One row per endpoint (default) or per screen/endpoint pair.
        #[arg(long, value_enum, default_value = "endpoint")]
        from: AccessFrom,
        /// Keep only endpoints protected below the endpoint, not by it.
        #[arg(long, value_enum)]
        only: Option<AccessOnly>,
    },
    /// UI screens, navigations and permissions against backend endpoints (ADR 0021).
    ///
    /// A backend in another repository joins with `[views] backends =
    /// ["../server"]` in svelo.toml (paths relative to the project root;
    /// only its endpoints are taken, with the access rules of its own
    /// svelo.toml, else this project's).
    #[command(args_conflicts_with_subcommands = true)]
    UiFlow {
        #[command(subcommand)]
        action: Option<crate::ui_flow_run_cmd::UiFlowAction>,
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Simulate a signed-in user with this role (repeatable).
        #[arg(long, value_name = "ROLE", conflicts_with = "anonymous")]
        role: Vec<String>,
        /// Simulate a user who is not signed in.
        #[arg(long)]
        anonymous: bool,
    },
    /// Domain entities, state machines, use cases and events (ADR 0022).
    #[command(group(clap::ArgGroup::new("chains").args(["chain", "state"]).multiple(true)))]
    Domain(Box<DomainArgs>),
    /// Runtime profile from recorded OTLP traces in .svelo/runtime (ADR 0004).
    Runtime {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
    },
    /// Analyze declared dependencies between local projects; source analysis is opt-in.
    Workspace {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Include isolated source graphs and supported compiler-resolved cross-project calls.
        #[arg(long)]
        sources: bool,
        /// Project ID, qualified file ID or repository-relative source path to inspect.
        #[arg(long, value_name = "TARGET", requires = "sources")]
        target: Vec<String>,
    },
    /// Generate architecture Markdown, or fail if the saved document has drifted.
    Doc(Box<DocArgs>),
    /// List the arc42 diagram catalogue, or draw one diagram in the terminal.
    Diagram(Box<DiagramArgs>),
    /// Compare two Git refs, or a ref with the staged index; never the worktree.
    Diff(Box<DiffArgs>),
    /// Export the graph to stdout and <project>/.svelo/reports/.
    Graph(Box<GraphArgs>),
    /// Dependency-structure matrix of the module view.
    Dsm(Box<DsmArgs>),
    /// Simulate virtual refactorings (add/cut/move/merge ops) on the module
    /// view and print the delta without changing the graph on disk.
    Simulate(Box<SimulateArgs>),
    /// Validate planned nodes, edges and refactorings against layers, cycles,
    /// dependency rules and `[review]` KPI gates without changing disk state.
    ValidatePlan {
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        #[command(flatten)]
        sim_ops: SimOpArgs,
        /// Output format (default: text).
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
    },
    /// Verify an executable Refactoring Brief JSON against the current repository.
    VerifyBrief {
        /// Path to the Refactoring Brief JSON file.
        #[arg(value_name = "BRIEF")]
        brief: PathBuf,
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Output format (default: text).
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
    },
    /// Cut suggestions for cycles.
    Suggest(Box<SuggestArgs>),
    /// Baseline ratchet: accept existing cycles, block new ones.
    Baseline {
        #[command(subcommand)]
        action: BaselineAction,
    },
    /// Write .svelo/svelo.toml; refuses to overwrite or shadow existing config.
    Init {
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Write the commented stock defaults instead of the derived config.
        #[arg(long)]
        defaults: bool,
    },
    /// Show the effective config with per-section provenance.
    Config {
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
    },
    /// Append a snapshot of the current summary to
    /// `.svelo/history/` for the trend.
    Snapshot {
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Free label stored inside the snapshot file; the file name
        /// keeps the timestamp and the git SHA (`notag` without git).
        #[arg(long, value_name = "TAG")]
        tag: Option<String>,
    },
    /// Print the snapshot history — fixed-width table with `+`/`-`
    /// deltas against the previous row, or JSON.
    Trend {
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Show only the N newest snapshots (0 = all).
        #[arg(long, value_name = "N", default_value_t = 0)]
        last: usize,
        /// Output format (default: table).
        #[arg(long, value_enum, default_value = "table")]
        format: Format,
    },
    /// Sample retroactive architecture history across Git commits without
    /// mutating the working tree (ADR 0029).
    History(HistoryArgs),
    /// Bisect Git history to find which commit introduced a cyclic SCC or cycle edge.
    BlameCycle(BlameCycleArgs),
    /// Bisect Git history to find which commit introduced a cycle, layer violation, or shared table.
    BlameFinding(BlameFindingArgs),
    /// Store the analysis in a graph database and query it with openCypher.
    /// Requires an Svelo installation with database support.
    Db {
        #[command(subcommand)]
        action: DbAction,
    },
    /// Start the MCP server on stdio.
    Mcp {
        /// Project root the tools analyse by default.
        #[arg(long, value_name = "PFAD", default_value = ".")]
        root: PathBuf,
        /// Exposed MCP tool surface: `compact` (default) or `full`.
        #[arg(long, value_enum, default_value = "compact")]
        profile: McpProfileArg,
    },
    /// Coding-agent integrations: fast post-edit hook runner and setup.
    Agent {
        #[command(subcommand)]
        action: AgentAction,
    },
}

/// The decision kinds of `review-decision record`.
#[derive(Copy, Clone, PartialEq, Eq, ValueEnum)]
pub(crate) enum DecisionArg {
    Fix,
    Defer,
    AcceptRisk,
}

/// Subcommands of `review-decision`; the handler lives in
/// [`review_session_cmd`].
#[derive(Subcommand)]
pub(crate) enum ReviewDecisionAction {
    /// Record a decision about a finding (re-recording the same id replaces it).
    Record {
        /// Stable finding id, e.g. `scc-3`.
        #[arg(long)]
        finding: String,
        /// What was decided about the finding.
        #[arg(long, value_enum)]
        decision: DecisionArg,
        /// Architecture decision record (ADR) link explaining the decision.
        #[arg(long, value_name = "PFAD")]
        adr: Option<PathBuf>,
        /// Free-form rationale.
        #[arg(long)]
        note: Option<String>,
        /// Recorder (default: cli).
        #[arg(long)]
        author: Option<String>,
        /// Decision id (default: the finding id).
        #[arg(long)]
        id: Option<String>,
    },
    /// List all recorded decisions.
    List,
    /// Write the decision document of a fresh review, as `review --decisions` imports it.
    Export {
        /// Write the JSON to this file instead of stdout.
        #[arg(long, value_name = "DATEI")]
        out: Option<PathBuf>,
    },
    /// Show one decision by id (or by finding id).
    Show {
        /// Decision id, falling back to the finding id.
        id: String,
    },
}

/// Subcommands of `db`; the handler lives in [`db`].
#[derive(Subcommand)]
pub(crate) enum DbAction {
    /// Analyse the project and mirror graph and report into the DB.
    Sync {
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Path of the graph database.
        #[arg(long, value_name = "PFAD", default_value = DEFAULT_DB_PATH)]
        db: PathBuf,
        /// Also sync multi-layer rich graph tables (files, types, methods, services, db_tables).
        #[arg(long)]
        rich: bool,
    },
    /// Run a read-only openCypher statement against the DB.
    Query {
        /// The statement, e.g. "MATCH (m:module) RETURN m.name".
        cypher: String,
        /// Path of the graph database.
        #[arg(long, value_name = "PFAD", default_value = DEFAULT_DB_PATH)]
        db: PathBuf,
        /// Maximum number of result rows. Database resource limits still apply.
        #[arg(long, value_name = "N", default_value_t = DEFAULT_DB_LIMIT)]
        limit: usize,
        /// Output format: table (default) or json.
        #[arg(long, value_enum, default_value = "table")]
        format: Format,
    },
}

#[derive(Subcommand)]
pub(crate) enum RulesAction {
    /// List built-in rule packs and active pack/custom rules without a full scan.
    List {
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
    },
    /// Explain a built-in rule pack or a single rule (pack or custom).
    Explain {
        /// Pack name (e.g. clean-architecture) or rule id (e.g. clean-architecture/domain-isolation).
        target: String,
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
pub(crate) enum BaselineAction {
    /// Write the current cycle hashes to a baseline file.
    Write {
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Where to write the baseline JSON (default: `[rules].baseline`
        /// under the project root).
        #[arg(value_name = "DATEI")]
        file: Option<PathBuf>,
    },
    /// Compare the current cycles against a baseline file (exit 1 on new cycles).
    Diff {
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// The baseline JSON to compare against (default: `[rules].baseline`
        /// under the project root).
        #[arg(value_name = "DATEI")]
        file: Option<PathBuf>,
    },
}

impl RulesAction {
    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            Self::List { path } | Self::Explain { path, .. } => path.as_deref(),
        }
    }
}

impl BaselineAction {
    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            Self::Write { path, .. } | Self::Diff { path, .. } => path.as_deref(),
        }
    }
}

/// Subcommands of `agent`; the handler lives in [`agent_cmd`].
#[derive(Subcommand)]
pub(crate) enum AgentAction {
    /// Idempotently configure MCP, instructions and post-edit hooks for a coding agent.
    Init {
        /// Project root (default: current directory).
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Target coding agent configuration layout.
        #[arg(long, value_enum)]
        target: AgentInitTargetArg,
        /// MCP tool profile written into the server config (default: compact).
        #[arg(long, value_enum, default_value = "compact")]
        mcp_profile: McpProfileArg,
        /// Do not install or update a native post-edit hook.
        #[arg(long)]
        no_hook: bool,
        /// Configure the post-edit hook in blocking mode (`--block`).
        #[arg(long)]
        block: bool,
        /// Print planned changes without creating or modifying any files.
        #[arg(long)]
        dry_run: bool,
        /// Write user-level config under the user's home directory instead of project root.
        #[arg(long)]
        user: bool,
    },
    /// Native post-edit hook runner for Claude Code, Cursor or generic workflows.
    Hook {
        /// Project root (default: current directory), plus optional changed file
        /// paths for `--target generic`.
        #[arg(value_name = "PFAD")]
        paths: Vec<PathBuf>,
        /// Hook payload and output protocol.
        #[arg(long, value_enum)]
        target: AgentHookTargetArg,
        /// Block on newly introduced violations (exit 2 for claude/cursor, exit 1 for generic).
        #[arg(long)]
        block: bool,
        /// Latency budget in milliseconds before returning a non-blocking skip hint.
        #[arg(long, value_name = "MS", default_value_t = 300)]
        budget_ms: u64,
        /// Explicit changed file path(s) (repeatable, primarily for `--target generic`).
        #[arg(long = "file", value_name = "DATEI")]
        files: Vec<PathBuf>,
    },
}

impl AgentAction {
    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            AgentAction::Init { path, .. } => path.as_deref(),
            AgentAction::Hook { paths, target, .. } => match target {
                AgentHookTargetArg::Generic => {
                    paths.first().filter(|p| p.is_dir()).map(PathBuf::as_path)
                }
                AgentHookTargetArg::Claude | AgentHookTargetArg::Cursor => {
                    paths.first().map(PathBuf::as_path)
                }
            },
        }
    }
}

impl LevelArg {
    pub(crate) fn to_engine(self) -> Level {
        match self {
            LevelArg::Module => Level::Module,
            LevelArg::File => Level::File,
        }
    }
}

impl Command {
    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            Command::Sbom { path }
            | Command::Report { path, .. }
            | Command::Ownership { path, .. }
            | Command::Performance { path, .. }
            | Command::Calls { path, .. }
            | Command::Cohesion { path, .. }
            | Command::QualityHistory { path, .. }
            | Command::Mutations { path, .. }
            | Command::Coverage { path, .. }
            | Command::Architecture { path, .. }
            | Command::Patterns { path, .. }
            | Command::Evaluate { path, .. }
            | Command::Runtime { path }
            | Command::Workspace { path, .. }
            | Command::VerifyBrief { path, .. }
            | Command::Snapshot { path, .. }
            | Command::Trend { path, .. }
            | Command::Init { path, .. }
            | Command::Config { path, .. }
            | Command::AccessLayers { path, .. } => path.as_deref(),
            Command::Baseline { action } => action.path(),
            Command::Rules { action } => action.path(),
            Command::Db { action } => match action {
                DbAction::Sync { path, .. } => path.as_deref(),
                DbAction::Query { .. } => None,
            },
            Command::Agent { action } => action.path(),
            Command::UiFlow { path, action, .. } => action
                .as_ref()
                .map_or(path.as_deref(), |action| action.path()),
            other => other.extra_path(),
        }
    }

    fn extra_path(&self) -> Option<&Path> {
        match self {
            Command::Loops { path }
            | Command::DeadCode { path, .. }
            | Command::ValidatePlan { path, .. } => path.as_deref(),
            Command::History(args) => args.path.as_deref(),
            Command::BlameCycle(args) => args.path.as_deref(),
            Command::BlameFinding(args) => args.path.as_deref(),
            Command::Impact(args) => args.path.as_deref(),
            Command::Review(args) => args.path.as_deref(),
            Command::Scan(args) => args.path.as_deref(),
            Command::Cycles(args) => args.path.as_deref(),
            Command::Check(args) => args.path.as_deref(),
            Command::Security(args) => args.path.as_deref(),
            Command::Metrics(args) => args.path.as_deref(),
            Command::Hotspots(args) => args.path.as_deref(),
            other => other.boxed_extra_path(),
        }
    }

    fn boxed_extra_path(&self) -> Option<&Path> {
        match self {
            Command::CoChange(args) => args.path.as_deref(),
            Command::Decompose(args) => args.path.as_deref(),
            Command::TestEvidence(args) => args.path.as_deref(),
            Command::Duplicates(args) => args.path.as_deref(),
            Command::Contracts(args) => args.path.as_deref(),
            Command::Quality(args) => args.path.as_deref(),
            Command::Services(args) => args.paths.first().map(PathBuf::as_path),
            Command::Domain(args) => args.path.as_deref(),
            other => other.boxed_export_path(),
        }
    }

    fn boxed_export_path(&self) -> Option<&Path> {
        match self {
            Command::Doc(args) => args.path.as_deref(),
            Command::Diagram(args) => args
                .path
                .as_deref()
                .filter(|p| args.id.is_some() || p.is_dir()),
            Command::Diff(args) => args.path.as_deref(),
            Command::Graph(args) => args.path.as_deref(),
            Command::Dsm(args) => args.path.as_deref(),
            Command::Simulate(args) => args.path.as_deref(),
            Command::Suggest(args) => args.path.as_deref(),
            Command::Preflight(args) => args.path.as_deref(),
            Command::Adr(args) => args.path.as_deref(),
            _ => None,
        }
    }

    /// `--measure-zones` on `scan`/`check`.
    pub(crate) fn measure_zones(&self) -> bool {
        match self {
            Command::Scan(args) => args.measure_zones,
            Command::Check(args) => args.measure_zones,
            _ => false,
        }
    }

    pub(crate) fn level(&self) -> Level {
        match self {
            Command::Scan(args) => args.level.to_engine(),
            Command::Cycles(args) => args.level.to_engine(),
            Command::Hotspots(args) => args.level.to_engine(),
            Command::Decompose(args) => args.level.to_engine(),
            _ => Level::Module,
        }
    }
}

impl Cli {
    /// The CLI spelling of the selected global format (for usage errors).
    pub(crate) fn format_name(&self) -> &'static str {
        format_label(self.format)
    }
}

/// Stable lowercase label for any [`Format`] value — the string the user
/// typed. Used for usage messages of commands with their own subcommand
/// `--format` (`graph`, `dsm`, `simulate`), which must quote the value
/// that was actually rejected, not the global flag's.
pub(crate) fn format_label(format: Format) -> &'static str {
    match format {
        Format::Text => "text",
        Format::Json => "json",
        Format::Mermaid => "mermaid",
        Format::Sarif => "sarif",
        Format::Dot => "dot",
        Format::Graphml => "graphml",
        Format::Gexf => "gexf",
        other => format_label_documents(other),
    }
}

/// The remaining labels, split off to keep each `match` small.
fn format_label_documents(format: Format) -> &'static str {
    match format {
        Format::Table => "table",
        Format::Csv => "csv",
        Format::PrComment => "pr-comment",
        Format::Cyclonedx => "cyclonedx",
        Format::Structurizr => "structurizr",
        Format::Asciidoc => "asciidoc",
        Format::Docx => "docx",
        Format::Markdown => "markdown",
        Format::Html => "html",
        Format::Compact => "compact",
        _ => unreachable!("labelled by format_label"),
    }
}

/// `access-layers --from`: one row per endpoint or per screen/endpoint pair.
#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum AccessFrom {
    Endpoint,
    Screen,
}

/// `mcp --profile`.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum McpProfileArg {
    Full,
    Compact,
}

/// `agent hook --target`.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum AgentHookTargetArg {
    Claude,
    Cursor,
    Generic,
}

/// `agent init --target`.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum AgentInitTargetArg {
    Claude,
    Cursor,
    Codex,
    Generic,
}

impl AgentInitTargetArg {
    pub(crate) fn to_engine(self) -> svelo_engine::AgentTarget {
        match self {
            Self::Claude => svelo_engine::AgentTarget::Claude,
            Self::Cursor => svelo_engine::AgentTarget::Cursor,
            Self::Codex => svelo_engine::AgentTarget::Codex,
            Self::Generic => svelo_engine::AgentTarget::Generic,
        }
    }
}

impl McpProfileArg {
    pub(crate) fn to_agent_profile(self) -> svelo_engine::AgentMcpProfile {
        match self {
            Self::Compact => svelo_engine::AgentMcpProfile::Compact,
            Self::Full => svelo_engine::AgentMcpProfile::Full,
        }
    }
}

/// `access-layers --only`.
#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum AccessOnly {
    ServiceGuarded,
}

/// Arguments for `svelo history` (ADR 0029).
#[derive(clap::Args)]
pub(crate) struct HistoryArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// History window: YYYY-MM-DD or positive relative duration (default: 12.months).
    #[arg(long, value_name = "FENSTER", default_value = "12.months")]
    pub(crate) since: String,
    /// Sampling granularity: month, week, tag, or commit (default: month).
    #[arg(long, value_name = "STEP", default_value = "month")]
    pub(crate) step: String,
    /// Maximum number of sampled points (default: 24, max: 200).
    #[arg(long, value_name = "N", default_value_t = 24)]
    pub(crate) max_points: usize,
    /// Tip Git ref to sample backward from (default: HEAD).
    #[arg(long = "ref", value_name = "REF", default_value = "HEAD")]
    pub(crate) git_ref: String,
    /// Also run static service topology & shared-table detection per commit.
    #[arg(long)]
    pub(crate) include_services: bool,
    /// Ignore existing `.svelo/history/` cache entries during sampling.
    #[arg(long)]
    pub(crate) no_cache: bool,
    /// Output format: table (default) or json.
    #[arg(long, value_enum, default_value = "table")]
    pub(crate) format: Format,
}

/// Arguments for `svelo blame-cycle` (ADR 0029).
#[derive(clap::Args)]
pub(crate) struct BlameCycleArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Cycle finding ID (e.g. `scc-1`) or stable `cycle_hash`.
    #[arg(long, value_name = "ID|HASH")]
    pub(crate) cycle: Option<String>,
    /// Directed edge `FROM->TO` inside a cyclic SCC.
    #[arg(long, value_name = "VON->BIS")]
    pub(crate) edge: Option<String>,
    /// Cycle matching semantics: exact (default), edge, or overlap.
    #[arg(long = "match", value_name = "MODE", default_value = "exact")]
    pub(crate) match_mode: String,
    /// History window (YYYY-MM-DD or relative duration) when `--from` is omitted.
    #[arg(long, value_name = "FENSTER")]
    pub(crate) since: Option<String>,
    /// Start commit/ref of the bisect window.
    #[arg(long, value_name = "REF")]
    pub(crate) from: Option<String>,
    /// End commit/ref of the bisect window (default: HEAD).
    #[arg(long, value_name = "REF", default_value = "HEAD")]
    pub(crate) to: String,
    /// Bisect mode: binary (default) or linear.
    #[arg(long, value_name = "MODE", default_value = "binary")]
    pub(crate) mode: String,
    /// Maximum Git probe evaluations (default: 30, max: 100).
    #[arg(long, value_name = "N", default_value_t = 30)]
    pub(crate) max_probes: usize,
    /// Output format: text (default) or json.
    #[arg(long, value_enum, default_value = "text")]
    pub(crate) format: Format,
}

/// Arguments for `svelo blame-finding` (ADR 0029).
#[derive(clap::Args)]
pub(crate) struct BlameFindingArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Cycle finding ID (e.g. `scc-1`) or stable `cycle_hash`.
    #[arg(long, value_name = "ID|HASH")]
    pub(crate) cycle: Option<String>,
    /// Directed edge `FROM->TO` inside a cyclic SCC.
    #[arg(long, value_name = "VON->BIS")]
    pub(crate) edge: Option<String>,
    /// Directed layer violation `FROM->TO`.
    #[arg(long, value_name = "VON->BIS")]
    pub(crate) layer_violation: Option<String>,
    /// Shared database table `[schema.]table`.
    #[arg(long, value_name = "TABELLE")]
    pub(crate) shared_table: Option<String>,
    /// Cycle matching semantics: exact (default), edge, or overlap.
    #[arg(long = "match", value_name = "MODE", default_value = "exact")]
    pub(crate) match_mode: String,
    /// History window (YYYY-MM-DD or relative duration) when `--from` is omitted.
    #[arg(long, value_name = "FENSTER")]
    pub(crate) since: Option<String>,
    /// Start commit/ref of the bisect window.
    #[arg(long, value_name = "REF")]
    pub(crate) from: Option<String>,
    /// End commit/ref of the bisect window (default: HEAD).
    #[arg(long, value_name = "REF", default_value = "HEAD")]
    pub(crate) to: String,
    /// Bisect mode: binary (default) or linear.
    #[arg(long, value_name = "MODE", default_value = "binary")]
    pub(crate) mode: String,
    /// Maximum Git probe evaluations (default: 30, max: 100).
    #[arg(long, value_name = "N", default_value_t = 30)]
    pub(crate) max_probes: usize,
    /// Output format: text (default) or json.
    #[arg(long, value_enum, default_value = "text")]
    pub(crate) format: Format,
}

/// `decompose --ops-mode`: boundary-cut ops or validated re-homing moves.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum DecomposeOpsMode {
    BoundaryCuts,
    Rehome,
}

/// Shared simulation and plan-validation operation flags (`simulate` and `validate-plan`).
#[derive(clap::Args)]
pub(crate) struct SimOpArgs {
    /// Add a planned node `KNOTEN[:file|:module]` (repeatable).
    #[arg(long = "add-node", value_name = "KNOTEN[:file|:module]")]
    pub(crate) add_node: Vec<String>,
    /// Add a planned directed dependency `VON,BIS` (repeatable).
    #[arg(long = "add-edge", value_name = "VON,BIS")]
    pub(crate) add_edge: Vec<String>,
    /// Cut the edge `VON,BIS` (repeatable).
    #[arg(long, value_name = "VON,BIS")]
    pub(crate) cut: Vec<String>,
    /// Move node `KNOTEN` under parent `ELTERN` (repeatable).
    #[arg(long = "move", value_name = "KNOTEN:ELTERN")]
    pub(crate) move_node: Vec<String>,
    /// Merge `UEBERLEBENDER,AUFGENOMMENER` (repeatable).
    #[arg(long, value_name = "UEBERLEBENDER,AUFGENOMMENER")]
    pub(crate) merge: Vec<String>,
    /// JSON file of operations, as the desktop app's simulation "Export changes" writes it.
    /// Applied after operations supplied as command-line flags.
    #[arg(long, value_name = "DATEI")]
    pub(crate) ops: Option<PathBuf>,
}

/// Extracted `#[derive(clap::Args)]` structs for the largest subcommands so
/// `<Command as clap::Subcommand>::augment_subcommands` stays well below a
/// 1 MiB stack frame in unoptimized debug builds (Linux test threads default
/// to 2 MiB).
#[derive(clap::Args)]
pub(crate) struct ImpactArgs {
    /// Targets (`table:`, `column:`, `file:`, `symbol:`, `service:`, `endpoint:`, `event:`, `screen:`, `contract:`, or unprefixed) and optional trailing project directory.
    #[arg(value_name = "TARGET")]
    pub(crate) args: Vec<String>,
    /// Project root (default: trailing directory argument or current directory).
    #[arg(long, value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Project set roots (2..=16 directories).
    #[arg(long, value_name = "PFAD", num_args = 2..=16)]
    pub(crate) paths: Vec<PathBuf>,
    /// Project set file (`.svelo-set.toml`, ADR 0024).
    #[arg(long, value_name = "DATEI")]
    pub(crate) set: Option<PathBuf>,
    /// Seed targets from Git-changed files against this ref.
    #[arg(long, value_name = "GIT_REF")]
    pub(crate) base: Option<String>,
    /// Traversal direction: downstream (default), upstream, or both.
    #[arg(long, default_value = "downstream")]
    pub(crate) direction: String,
    /// Maximum traversal depth (0..=8, default 4).
    #[arg(long, default_value_t = 4)]
    pub(crate) depth: usize,
    /// Comma-separated layer filter (data,code,domain,service,contract,ui,test).
    #[arg(long, value_name = "LAYERS")]
    pub(crate) layers: Option<String>,
    /// Maximum number of nodes in the result (1..=2000, default 500).
    #[arg(long, default_value_t = 500)]
    pub(crate) max_nodes: usize,
}

#[derive(clap::Args)]
pub(crate) struct ReviewArgs {
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Compare directly with this Git commit/ref under current policy.
    #[arg(long)]
    pub(crate) base: Option<String>,
    /// Import an explicit decision document exported from this review revision.
    #[arg(long, value_name = "JSON")]
    pub(crate) decisions: Option<PathBuf>,
    /// Record an immutable review and update .svelo/review.json.
    #[arg(long)]
    pub(crate) save: bool,
    /// With `--format pr-comment`: write the Markdown to this path
    /// instead of stdout; bare `--out` uses
    /// .svelo/reports/pr-comment.md.
    #[arg(
        long,
        value_name = "DATEI",
        num_args = 0..=1,
        default_missing_value = ".svelo/reports/pr-comment.md"
    )]
    pub(crate) out: Option<PathBuf>,
    /// With `--format pr-comment`: omit the 1-hop dependency delta
    /// Mermaid diagram.
    #[arg(long)]
    pub(crate) no_diagram: bool,
}

#[derive(clap::Args)]
pub(crate) struct ScanArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Override graph JSON output (default: <project>/.svelo/graph.json).
    #[arg(long, value_name = "DATEI")]
    pub(crate) out: Option<PathBuf>,
    /// Graph granularity.
    #[arg(long, value_enum, default_value = "module")]
    pub(crate) level: LevelArg,
    /// Also measure the Martin A/I zones of the review KPIs: runs the
    /// call analysis (Java/C# javac/.NET helpers, slow, plus Rust syn
    /// traits vs. structs/enums). Zones stay "not measured" without
    /// Java, C#, or Rust abstractness.
    #[arg(long)]
    pub(crate) measure_zones: bool,
}

#[derive(clap::Args)]
pub(crate) struct CyclesArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Graph granularity.
    #[arg(long, value_enum, default_value = "module")]
    pub(crate) level: LevelArg,
    /// Show at most N cycle findings.
    #[arg(long, value_name = "N")]
    pub(crate) max_cycles: Option<usize>,
    /// Exit with code 1 when cycles are found.
    #[arg(long)]
    pub(crate) fail_on_found: bool,
}

#[derive(clap::Args)]
pub(crate) struct CheckArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Accept the cycles recorded in this baseline; only NEW cycles
    /// fail. Bare `--baseline` uses `[rules].baseline` under the
    /// project root.
    #[arg(long, value_name = "DATEI", num_args = 0..=1)]
    pub(crate) baseline: Option<Option<PathBuf>>,
    /// Compare the working tree to this Git ref under the current policy.
    #[arg(long)]
    pub(crate) base: Option<String>,
    /// Fail when ACD grows by more than this percentage (bare flag: 10).
    /// Reference: --base, otherwise the latest saved snapshot.
    #[arg(long, num_args=0..=1, default_missing_value="10")]
    pub(crate) fail_on_acd_regression: Option<f64>,
    /// Also measure the Martin A/I zones of the review KPIs: runs the
    /// call analysis (Java/C# javac/.NET helpers, slow, plus Rust syn
    /// traits vs. structs/enums). Zones stay "not measured" without
    /// Java, C#, or Rust abstractness.
    #[arg(long)]
    pub(crate) measure_zones: bool,
    /// Fast incremental check for specific changed source file(s) against
    /// the cached graph (ADR 0031). Repeatable.
    #[arg(long, value_name = "DATEI", conflicts_with = "measure_zones")]
    pub(crate) changed: Vec<PathBuf>,
    /// Optional latency budget in milliseconds for `--changed` checks;
    /// on cold cache or exceeded budget returns a non-blocking skip hint.
    #[arg(long, value_name = "N", requires = "changed")]
    pub(crate) budget_ms: Option<u64>,
    /// Evaluate all declared `[[architecture.goals]]` in the gate and fail on
    /// goal findings or threshold breaches (opt-in; `enforce = true` goals
    /// always run).
    #[arg(long, conflicts_with = "changed")]
    pub(crate) fail_on_goal_findings: bool,
}

#[derive(clap::Args)]
pub(crate) struct SecurityArgs {
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Read the saved snapshot without executing Trivy or accessing the network.
    #[arg(long, conflicts_with_all = ["offline", "cache_dir"])]
    pub(crate) cached: bool,
    /// Use the existing local Trivy database without downloading updates.
    #[arg(long)]
    pub(crate) offline: bool,
    /// Override Trivy's database cache directory.
    #[arg(long, value_name = "PFAD")]
    pub(crate) cache_dir: Option<PathBuf>,
    /// Exit 1 for advisories or configuration findings; exit 3 if the scan is missing, stale or incomplete.
    #[arg(long)]
    pub(crate) fail_on_found: bool,
    /// Include static trust-boundary and PII findings when evaluating --fail-on-found.
    #[arg(long)]
    pub(crate) include_boundaries: bool,
}

#[derive(clap::Args)]
pub(crate) struct MetricsArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Include class/method quality, Git knowledge concentration and measured runs.
    #[arg(long, conflicts_with_all = ["module", "top"])]
    pub(crate) extended: bool,
    /// Import revision-labelled build, runtime or repeated-test observations.
    #[arg(long, requires = "extended", value_name = "JSON")]
    pub(crate) report: Option<PathBuf>,
    /// Show only this module.
    #[arg(long, value_name = "NAME")]
    pub(crate) module: Option<String>,
    /// Show only the N most unstable modules.
    #[arg(long, value_name = "N")]
    pub(crate) top: Option<usize>,
}

#[derive(clap::Args)]
pub(crate) struct HotspotsArgs {
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    #[arg(long, value_enum, default_value = "module")]
    pub(crate) level: LevelArg,
    #[arg(long, default_value_t = 20)]
    pub(crate) top: usize,
    /// Git history window, e.g. 180.days or 6.months.
    #[arg(long)]
    pub(crate) since: Option<String>,
    /// Classify correlated 5D hotspot archetypes (bus_factor_risk, chronic_hotspot, unstable_module).
    #[arg(long)]
    pub(crate) profiles: bool,
    /// With --profiles: include compiler/AST complexity analysis (enabled by default with --profiles).
    #[arg(long, requires = "profiles")]
    pub(crate) with_complexity: bool,
}

#[derive(clap::Args)]
pub(crate) struct CoChangeArgs {
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    #[arg(long)]
    pub(crate) since: Option<String>,
    #[arg(long, default_value_t = 3)]
    pub(crate) min_shared: u32,
    #[arg(long, default_value_t = 0.5)]
    pub(crate) min_ratio: f64,
    #[arg(long, default_value_t = 50)]
    pub(crate) top: usize,
}

#[derive(clap::Args)]
pub(crate) struct DecomposeArgs {
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Louvain modularity resolution in [0.25, 4.0] (higher = finer contexts).
    #[arg(long, default_value_t = 1.0)]
    pub(crate) resolution: f64,
    /// Git history window for co-change evidence (e.g. 180.days).
    #[arg(long, value_name = "WINDOW")]
    pub(crate) since: Option<String>,
    /// Minimum shared commits for a co-change pair.
    #[arg(long, value_name = "N", default_value_t = 3)]
    pub(crate) min_shared: u32,
    /// Restrict clustering to one module subtree.
    #[arg(long, value_name = "MODUL")]
    pub(crate) within: Option<String>,
    /// Override module tree depth (default: config modules.depth).
    #[arg(long, value_name = "N")]
    pub(crate) depth: Option<usize>,
    /// Clustering granularity: module (default) or file.
    #[arg(long, value_enum, default_value = "module")]
    pub(crate) level: LevelArg,
    /// Weight for static code dependencies (default 0.50).
    #[arg(long, default_value_t = 0.50)]
    pub(crate) weight_static: f64,
    /// Weight for Git co-change coupling (default 0.25).
    #[arg(long, default_value_t = 0.25)]
    pub(crate) weight_cochange: f64,
    /// Weight for shared SQL tables (default 0.25).
    #[arg(long, default_value_t = 0.25)]
    pub(crate) weight_tables: f64,
    /// Optional weight for CODEOWNERS team overlap (default 0.0; Conway evaluation only).
    #[arg(long, default_value_t = 0.0)]
    pub(crate) weight_ownership: f64,
    /// Disable Git co-change collection.
    #[arg(long)]
    pub(crate) no_git: bool,
    /// Disable SQL table collection.
    #[arg(long)]
    pub(crate) no_tables: bool,
    /// Disable CODEOWNERS ownership collection and Conway evaluation.
    #[arg(long)]
    pub(crate) no_ownership: bool,
    /// Focus output and `--emit-ops` on a single cluster id (e.g. bc-1).
    #[arg(long, value_name = "ID")]
    pub(crate) cluster: Option<String>,
    /// Write frozen `Vec<SimOp>` JSON for `svelo simulate --ops`.
    #[arg(long, value_name = "DATEI")]
    pub(crate) emit_ops: Option<PathBuf>,
    /// Which simulation plan `--emit-ops` exports: boundary-cuts (default) or rehome.
    #[arg(long, value_enum, default_value = "boundary-cuts")]
    pub(crate) ops_mode: DecomposeOpsMode,
}

#[derive(clap::Args)]
pub(crate) struct TestEvidenceArgs {
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    #[arg(long, value_name = "XML")]
    pub(crate) report: Option<PathBuf>,
    #[arg(long, requires = "report", value_name = "JSON")]
    pub(crate) mapping: Option<PathBuf>,
    #[arg(long, requires = "mapping", value_name = "PFAD")]
    pub(crate) source_root: Option<PathBuf>,
    /// Exact graph-node or mapped source path; repeat for multiple changed targets.
    #[arg(long, value_name = "FILE")]
    pub(crate) target: Vec<String>,
}

#[derive(clap::Args)]
pub(crate) struct DuplicatesArgs {
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    #[arg(long, value_name = "XML", conflicts_with = "scan")]
    pub(crate) report: Option<PathBuf>,
    #[arg(long, requires = "report", value_name = "PFAD")]
    pub(crate) source_root: Option<PathBuf>,
    /// Run Svelo's token clone scanner over the walked sources instead of importing CPD.
    #[arg(long)]
    pub(crate) scan: bool,
    /// Shortest reported clone in lexical tokens (one punctuation character is one token).
    #[arg(long, requires = "scan", default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) min_tokens: u32,
    /// Also match copies whose identifiers and literals differ (Type-2 clones).
    #[arg(long, requires = "scan")]
    pub(crate) normalize: bool,
    /// Overwrite an imported CPD snapshot; without it the scan refuses.
    #[arg(long, requires = "scan")]
    pub(crate) replace: bool,
}

#[derive(clap::Args)]
pub(crate) struct ContractsArgs {
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    #[arg(long, requires = "service", value_name = "JSON_OR_YAML")]
    pub(crate) report: Option<PathBuf>,
    #[arg(long, requires = "report", value_name = "ID")]
    pub(crate) service: Option<String>,
    #[arg(long, requires = "report", value_name = "JSON")]
    pub(crate) usage: Option<PathBuf>,
    /// Save the current GraphQL schemas as the baseline that later changes are compared against.
    #[arg(long, conflicts_with = "report")]
    pub(crate) graphql_baseline: bool,
    /// Save the current ODCS data contracts as the baseline that later changes are compared against.
    #[arg(long, conflicts_with = "report")]
    pub(crate) odcs_baseline: bool,
}

#[derive(clap::Args)]
pub(crate) struct QualityArgs {
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Explicit SARIF 2.1.0 import; without this flag, read the saved findings.
    #[arg(long, value_name = "SARIF")]
    pub(crate) report: Option<PathBuf>,
    /// Project-relative source prefix for report paths.
    #[arg(long, requires = "report", value_name = "PFAD")]
    pub(crate) source_root: Option<PathBuf>,
    /// Compare working-tree source lines with this Git ref. Requires a threshold.
    #[arg(long)]
    pub(crate) base: Option<String>,
    /// Minimum coverage of changed executable lines, 0..=100 (import coverage first).
    #[arg(long, requires = "base", value_name = "PERCENT")]
    pub(crate) min_changed_coverage: Option<f64>,
    /// Maximum AST complexity of methods intersecting changed lines, at least 1.
    #[arg(long, requires = "base", value_name = "N")]
    pub(crate) max_complexity: Option<u32>,
    /// Maximum control-structure nesting of methods intersecting changed lines.
    #[arg(long, requires = "base", value_name = "N")]
    pub(crate) max_nesting: Option<u32>,
}

#[derive(clap::Args)]
pub(crate) struct ServicesArgs {
    /// Project folders; several merge their Elasticsearch model (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) paths: Vec<PathBuf>,
    /// Project set file (.svelo-set.toml) instead of PFAD arguments.
    #[arg(long, value_name = "DATEI", conflicts_with = "paths")]
    pub(crate) set: Option<PathBuf>,
    /// Exit 1 for configured HTTP cycles; startup cycles are reported separately.
    #[arg(long)]
    pub(crate) fail_on_found: bool,
    /// Report service self-calls, shared-type coupling, and per-service instability.
    #[arg(long, conflicts_with = "set")]
    pub(crate) coupling: bool,
}

#[derive(clap::Args)]
pub(crate) struct DomainArgs {
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Limit the output to this entity (id or name).
    #[arg(long, value_name = "NAME")]
    pub(crate) entity: Option<String>,
    /// Show the chain endpoint → use case → transitions → events → handlers.
    #[arg(long)]
    pub(crate) chain: bool,
    /// With --entity: the endpoints, screens and message handlers that can cause this state.
    #[arg(long, value_name = "STATE", requires = "entity")]
    pub(crate) state: Option<String>,
    /// With --chain or --state: whether a signed-in user with this role can run each chain (repeatable).
    #[arg(
        long,
        value_name = "ROLE",
        conflicts_with = "anonymous",
        requires = "chains"
    )]
    pub(crate) role: Vec<String>,
    /// With --chain or --state: whether a user who is not signed in can run each chain.
    #[arg(long, requires = "chains")]
    pub(crate) anonymous: bool,
}

#[derive(clap::Args)]
pub(crate) struct DocArgs {
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// File relative to the project root, or an absolute path.
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    /// Generate/update the project's arc42.md or arc42/ chapter folder (found as the
    /// desktop app finds it) with protected manual text and 12 evidence chapters;
    /// with `--format asciidoc|docx` export it to arc42.adoc or arc42.docx instead.
    #[arg(long)]
    pub(crate) arc42: bool,
    /// Only update/export/check this arc42 chapter (1..=12).
    #[arg(long, requires = "arc42", value_parser = clap::value_parser!(u8).range(1..=12))]
    pub(crate) chapter: Option<u8>,
    /// Print the document without writing a file.
    #[arg(long, conflicts_with_all = ["check", "out"])]
    pub(crate) stdout: bool,
    /// Read-only comparison; exit 1 if the document is missing or outdated.
    #[arg(long)]
    pub(crate) check: bool,
}

#[derive(clap::Args)]
pub(crate) struct DiagramArgs {
    /// Project root; a single argument that is no folder is taken as ID.
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Catalogue id to draw (`svelo diagram` lists them).
    pub(crate) id: Option<String>,
    /// Draw the package map level of this package (`<ID>@<package>`,
    /// ID defaults to building-blocks).
    #[arg(long, value_name = "PACKAGE")]
    pub(crate) level: Option<String>,
    /// Plain ASCII instead of Unicode box-drawing characters.
    #[arg(long)]
    pub(crate) ascii: bool,
}

#[derive(clap::Args)]
pub(crate) struct DiffArgs {
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Explicitly select the Git index as target.
    #[arg(long, required_unless_present = "to", conflicts_with = "to")]
    pub(crate) staged: bool,
    /// Left-hand branch, tag or commit.
    #[arg(long = "from", visible_alias = "base", default_value = "HEAD")]
    pub(crate) base: String,
    /// Right-hand branch, tag or commit; read directly without a checkout.
    #[arg(long, required_unless_present = "staged")]
    pub(crate) to: Option<String>,
    #[arg(long, value_enum, default_value = "text")]
    pub(crate) format: Format,
}

#[derive(clap::Args)]
pub(crate) struct GraphArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Export format (default: dot).
    #[arg(long, value_enum, default_value = "dot")]
    pub(crate) format: Format,
    /// Restrict the export to this module's neighbourhood.
    #[arg(long, value_name = "MODUL")]
    pub(crate) focus: Option<String>,
    /// Radius around `--focus` to include (default 1 when focusing).
    #[arg(long, value_name = "N")]
    pub(crate) depth: Option<u32>,
    /// Zoom into these modules' children first (comma-separated or
    /// repeated) — the aggregate view the analysis checked, with
    /// these modules unfolded.
    #[arg(long, value_name = "MODULN", value_delimiter = ',')]
    pub(crate) expand: Vec<String>,
    /// `structurizr` only: add this service's packages as components (id or unique name).
    #[arg(long, value_name = "SERVICE")]
    pub(crate) service: Option<String>,
}

#[derive(clap::Args)]
pub(crate) struct DsmArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Zoom into these modules' children first (comma-separated or
    /// repeated), like `graph --expand`.
    #[arg(long, value_name = "MODULN", value_delimiter = ',')]
    pub(crate) expand: Vec<String>,
    /// Show exactly the direct children of this module.
    #[arg(long, value_name = "MODUL")]
    pub(crate) within: Option<String>,
    /// Output format (default: text).
    #[arg(long, value_enum, default_value = "text")]
    pub(crate) format: Format,
}

#[derive(clap::Args)]
pub(crate) struct SimulateArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    #[command(flatten)]
    pub(crate) sim_ops: SimOpArgs,
    /// Output format (default: text; with `--brief`: md).
    #[arg(long, value_enum, default_value = "text")]
    pub(crate) format: Format,
    /// Generate an executable Refactoring Brief instead of a SimDelta.
    #[arg(long)]
    pub(crate) brief: bool,
    /// With `--brief`: write the brief to this file instead of stdout.
    #[arg(long, requires = "brief", value_name = "DATEI")]
    pub(crate) out: Option<PathBuf>,
}

#[derive(clap::Args)]
pub(crate) struct SuggestArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Only this cycle finding, e.g. `scc-1`.
    #[arg(long, value_name = "ID")]
    pub(crate) cycle: Option<String>,
    /// Show at most N cuts per cycle.
    #[arg(long, value_name = "N")]
    pub(crate) max: Option<usize>,
    /// Up to three repair plans (sets of dependencies to remove) per cycle instead.
    #[arg(long, conflicts_with = "max")]
    pub(crate) plans: bool,
    /// Generate an executable Refactoring Brief for one repair plan (requires `--plans` and `--cycle`).
    #[arg(long, requires_all = ["plans", "cycle"])]
    pub(crate) brief: bool,
    /// 1-based repair plan index for `--brief` (1..=3, default: 1).
    #[arg(long, requires = "brief", default_value_t = 1, value_name = "N")]
    pub(crate) plan: usize,
    /// With `--brief`: write the brief to this file instead of stdout.
    #[arg(long, requires = "brief", value_name = "DATEI")]
    pub(crate) out: Option<PathBuf>,
}

/// Arguments for `svelo preflight` (F1).
#[derive(clap::Args)]
pub(crate) struct PreflightArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Git base ref whose changed files define the preflight scope.
    #[arg(long, value_name = "REF", conflicts_with_all = ["staged", "targets"])]
    pub(crate) base: Option<String>,
    /// Inspect only files staged in the Git index.
    #[arg(long, conflicts_with_all = ["base", "targets"])]
    pub(crate) staged: bool,
    /// Project-relative source file(s) to inspect (repeatable).
    #[arg(long, value_name = "DATEI", conflicts_with_all = ["base", "staged"])]
    pub(crate) targets: Vec<String>,
    /// Output format: text (default) or json.
    #[arg(long, value_enum, default_value = "text")]
    pub(crate) format: Format,
}

/// Arguments for `svelo adr` (F3).
#[derive(clap::Args)]
pub(crate) struct AdrArgs {
    /// Project root (default: current directory).
    #[arg(value_name = "PFAD")]
    pub(crate) path: Option<PathBuf>,
    /// Exit with code 1 when one or more ADRs are drifted.
    #[arg(long)]
    pub(crate) fail_on_drift: bool,
}
