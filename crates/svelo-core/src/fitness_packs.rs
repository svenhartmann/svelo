//! Built-in, versioned architecture fitness rule packs (ADR 0032).
//!
//! Packs are static, offline definitions embedded in the binary. Each pack
//! declares named slots with default globs and rule templates that use
//! `slot:<name>` selectors; the engine expands them into standard
//! [`CustomRule`] entries before evaluation.

use crate::rules::{
    CustomRule, FitnessRuleKind, FitnessSeverity, OnUnmeasured, StringOrList, TableRuleMode,
};

/// Default polyglot public-API globs used when `only_depend_on_public_api` omits `public_api`.
pub const DEFAULT_PUBLIC_API_GLOBS: &[&str] = &[
    "index.*",
    "mod.rs",
    "lib.rs",
    "__init__.py",
    "api/**",
    "public/**",
];

/// A configurable path slot declared by a built-in pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackSlot {
    pub name: &'static str,
    pub description: &'static str,
    pub default_globs: &'static [&'static str],
}

/// One static rule template belonging to a built-in pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackRuleTemplate {
    /// Canonical id: `<pack>/<slug>`.
    pub id: &'static str,
    pub kind: FitnessRuleKind,
    pub severity: FitnessSeverity,
    pub message: &'static str,
    pub from: Option<&'static [&'static str]>,
    pub to: Option<&'static [&'static str]>,
    pub scope: Option<&'static [&'static str]>,
    pub modules: Option<&'static [&'static str]>,
    pub public_api: Option<&'static [&'static str]>,
    pub max_lcom4: Option<u32>,
    pub max_wmc: Option<u32>,
    pub on_unmeasured: Option<OnUnmeasured>,
    pub access_mode: Option<TableRuleMode>,
    pub unless_contracted: Option<bool>,
}

impl PackRuleTemplate {
    /// Convert this static template into an unexpanded [`CustomRule`] (retaining `slot:*`).
    pub fn to_custom_rule(&self) -> CustomRule {
        CustomRule {
            id: self.id.to_string(),
            kind: Some(self.kind),
            severity: self.severity,
            message: self.message.to_string(),
            from: self.from.map(StringOrList::from),
            to: self.to.map(StringOrList::from),
            scope: self.scope.map(StringOrList::from),
            modules: self.modules.map(StringOrList::from),
            public_api: self.public_api.map(StringOrList::from),
            max_lcom4: self.max_lcom4,
            max_wmc: self.max_wmc,
            on_unmeasured: self.on_unmeasured,
            access_mode: self.access_mode,
            unless_contracted: self.unless_contracted,
            ..CustomRule::default()
        }
    }
}

/// One versioned built-in rule pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackDef {
    pub name: &'static str,
    pub version: u32,
    pub summary: &'static str,
    pub rationale: &'static str,
    pub slots: &'static [PackSlot],
    pub rules: &'static [PackRuleTemplate],
}

impl PackDef {
    pub fn has_slot(&self, slot: &str) -> bool {
        self.slots.iter().any(|entry| entry.name == slot)
    }

    pub fn slot(&self, name: &str) -> Option<&'static PackSlot> {
        self.slots.iter().find(|entry| entry.name == name)
    }

    pub fn rule(&self, id: &str) -> Option<&'static PackRuleTemplate> {
        self.rules.iter().find(|entry| entry.id == id)
    }
}

const fn rule_base(
    id: &'static str,
    kind: FitnessRuleKind,
    severity: FitnessSeverity,
    message: &'static str,
) -> PackRuleTemplate {
    PackRuleTemplate {
        id,
        kind,
        severity,
        message,
        from: None,
        to: None,
        scope: None,
        modules: None,
        public_api: None,
        max_lcom4: None,
        max_wmc: None,
        on_unmeasured: None,
        access_mode: None,
        unless_contracted: None,
    }
}

const CLEAN_SLOTS: &[PackSlot] = &[
    PackSlot {
        name: "domain",
        description: "Core domain entities and business rules.",
        default_globs: &["domain/**", "**/domain/**"],
    },
    PackSlot {
        name: "application",
        description: "Application use-cases orchestrating domain logic.",
        default_globs: &["application/**", "**/application/**", "app/**", "**/app/**"],
    },
    PackSlot {
        name: "adapters",
        description: "Infrastructure and external gateway adapters.",
        default_globs: &[
            "adapters/**",
            "**/adapters/**",
            "infra/**",
            "**/infra/**",
            "infrastructure/**",
            "**/infrastructure/**",
        ],
    },
    PackSlot {
        name: "ui",
        description: "User interface and presentation layer.",
        default_globs: &[
            "ui/**",
            "**/ui/**",
            "web/**",
            "**/web/**",
            "presentation/**",
            "**/presentation/**",
        ],
    },
];

const CLEAN_RULES: &[PackRuleTemplate] = &[
    PackRuleTemplate {
        from: Some(&["slot:domain"]),
        to: Some(&[]),
        ..rule_base(
            "clean-architecture/domain-isolation",
            FitnessRuleKind::AllowOnlyDependencies,
            FitnessSeverity::Error,
            "Domain must not depend on outer layers.",
        )
    },
    PackRuleTemplate {
        from: Some(&["slot:application"]),
        to: Some(&["slot:adapters", "slot:ui"]),
        ..rule_base(
            "clean-architecture/application-no-adapters",
            FitnessRuleKind::ForbidDependency,
            FitnessSeverity::Error,
            "Application layer must not depend on adapters or UI.",
        )
    },
    PackRuleTemplate {
        from: Some(&["slot:ui"]),
        to: Some(&["slot:adapters"]),
        ..rule_base(
            "clean-architecture/ui-no-adapters",
            FitnessRuleKind::ForbidDependency,
            FitnessSeverity::Warn,
            "UI should depend on the application layer rather than adapters directly.",
        )
    },
    PackRuleTemplate {
        scope: Some(&["slot:ui"]),
        ..rule_base(
            "clean-architecture/ui-no-direct-sql",
            FitnessRuleKind::ForbidDirectTableAccess,
            FitnessSeverity::Error,
            "UI must not query database tables directly.",
        )
    },
    PackRuleTemplate {
        scope: Some(&["slot:domain"]),
        max_lcom4: Some(2),
        on_unmeasured: Some(OnUnmeasured::Report),
        ..rule_base(
            "clean-architecture/domain-cohesion",
            FitnessRuleKind::Metric,
            FitnessSeverity::Warn,
            "Domain classes should remain cohesive (LCOM4 <= 2).",
        )
    },
];

const HEXAGONAL_SLOTS: &[PackSlot] = &[
    PackSlot {
        name: "core",
        description: "Application core and domain logic.",
        default_globs: &["core/**", "**/core/**", "domain/**", "**/domain/**"],
    },
    PackSlot {
        name: "ports",
        description: "Inbound and outbound port interfaces.",
        default_globs: &["ports/**", "**/ports/**"],
    },
    PackSlot {
        name: "inbound_adapters",
        description: "Driving adapters (HTTP controllers, CLI, consumers).",
        default_globs: &[
            "adapters/in/**",
            "**/adapters/in/**",
            "inbound/**",
            "**/inbound/**",
        ],
    },
    PackSlot {
        name: "outbound_adapters",
        description: "Driven adapters (databases, external clients, publishers).",
        default_globs: &[
            "adapters/out/**",
            "**/adapters/out/**",
            "outbound/**",
            "**/outbound/**",
        ],
    },
];

const HEXAGONAL_RULES: &[PackRuleTemplate] = &[
    PackRuleTemplate {
        from: Some(&["slot:core", "slot:ports"]),
        to: Some(&["slot:inbound_adapters", "slot:outbound_adapters"]),
        ..rule_base(
            "hexagonal/core-no-adapters",
            FitnessRuleKind::ForbidDependency,
            FitnessSeverity::Error,
            "Core and ports must not depend on inbound or outbound adapters.",
        )
    },
    PackRuleTemplate {
        from: Some(&["slot:inbound_adapters"]),
        to: Some(&["slot:outbound_adapters"]),
        ..rule_base(
            "hexagonal/adapters-separated",
            FitnessRuleKind::ForbidDependency,
            FitnessSeverity::Error,
            "Inbound adapters must go through ports instead of calling outbound adapters.",
        )
    },
    PackRuleTemplate {
        from: Some(&["slot:outbound_adapters"]),
        to: Some(&["slot:inbound_adapters"]),
        ..rule_base(
            "hexagonal/outbound-no-inbound",
            FitnessRuleKind::ForbidDependency,
            FitnessSeverity::Error,
            "Outbound adapters must not depend on inbound adapters.",
        )
    },
    PackRuleTemplate {
        scope: Some(&["slot:inbound_adapters"]),
        ..rule_base(
            "hexagonal/inbound-no-direct-sql",
            FitnessRuleKind::ForbidDirectTableAccess,
            FitnessSeverity::Error,
            "Inbound adapters must not query database tables directly.",
        )
    },
];

const MODULAR_MONOLITH_SLOTS: &[PackSlot] = &[
    PackSlot {
        name: "modules",
        description: "Top-level feature module roots.",
        default_globs: &["modules/*"],
    },
    PackSlot {
        name: "public_api",
        description: "Public facade/barrel files relative to each module root.",
        default_globs: DEFAULT_PUBLIC_API_GLOBS,
    },
    PackSlot {
        name: "shared",
        description: "Shared kernel reusable across modules.",
        default_globs: &["shared/**", "**/shared/**"],
    },
];

const MODULAR_MONOLITH_RULES: &[PackRuleTemplate] = &[
    PackRuleTemplate {
        modules: Some(&["slot:modules"]),
        public_api: Some(&["slot:public_api"]),
        ..rule_base(
            "modular-monolith/public-api-only",
            FitnessRuleKind::OnlyDependOnPublicApi,
            FitnessSeverity::Error,
            "Modules may only depend on another module's public API.",
        )
    },
    PackRuleTemplate {
        from: Some(&["slot:shared"]),
        to: Some(&["slot:modules"]),
        ..rule_base(
            "modular-monolith/shared-no-modules",
            FitnessRuleKind::ForbidDependency,
            FitnessSeverity::Error,
            "Shared kernel must not depend back on feature modules.",
        )
    },
    PackRuleTemplate {
        scope: Some(&["slot:modules"]),
        on_unmeasured: Some(OnUnmeasured::Report),
        ..rule_base(
            "modular-monolith/modules-require-owner",
            FitnessRuleKind::RequireOwner,
            FitnessSeverity::Warn,
            "Module files should declare a CODEOWNERS owner.",
        )
    },
];

const MICROSERVICE_SLOTS: &[PackSlot] = &[
    PackSlot {
        name: "services",
        description: "Service implementation directories.",
        default_globs: &["services/**"],
    },
    PackSlot {
        name: "controllers",
        description: "HTTP/RPC controller or handler directories.",
        default_globs: &["**/controllers/**", "**/handlers/**", "**/routes/**"],
    },
];

const MICROSERVICE_RULES: &[PackRuleTemplate] = &[
    PackRuleTemplate {
        unless_contracted: Some(true),
        access_mode: Some(TableRuleMode::Any),
        ..rule_base(
            "microservice-autonomy/no-shared-table",
            FitnessRuleKind::ForbidSharedTable,
            FitnessSeverity::Error,
            "Services must not share database tables without an active ODCS data contract.",
        )
    },
    PackRuleTemplate {
        ..rule_base(
            "microservice-autonomy/no-sync-from-event",
            FitnessRuleKind::ForbidSyncCallFromEventHandler,
            FitnessSeverity::Error,
            "Event handlers must not perform synchronous RPC/HTTP calls.",
        )
    },
    PackRuleTemplate {
        scope: Some(&["slot:controllers"]),
        ..rule_base(
            "microservice-autonomy/controllers-no-direct-sql",
            FitnessRuleKind::ForbidDirectTableAccess,
            FitnessSeverity::Warn,
            "Controllers should delegate database access instead of querying tables directly.",
        )
    },
    PackRuleTemplate {
        scope: Some(&["slot:services"]),
        on_unmeasured: Some(OnUnmeasured::Report),
        ..rule_base(
            "microservice-autonomy/services-require-owner",
            FitnessRuleKind::RequireOwner,
            FitnessSeverity::Warn,
            "Service files should declare a CODEOWNERS owner.",
        )
    },
];

const DDD_SLOTS: &[PackSlot] = &[
    PackSlot {
        name: "contexts",
        description: "Bounded context roots.",
        default_globs: &["contexts/*"],
    },
    PackSlot {
        name: "public_api",
        description: "Published language / public API files inside each context.",
        default_globs: DEFAULT_PUBLIC_API_GLOBS,
    },
    PackSlot {
        name: "domain_model",
        description: "Domain model packages inside bounded contexts.",
        default_globs: &["**/domain/**"],
    },
    PackSlot {
        name: "shared_kernel",
        description: "Shared kernel common to multiple bounded contexts.",
        default_globs: &["shared_kernel/**", "**/shared_kernel/**"],
    },
    PackSlot {
        name: "infrastructure",
        description: "Technical infrastructure packages.",
        default_globs: &["**/infrastructure/**", "**/infra/**"],
    },
];

const DDD_RULES: &[PackRuleTemplate] = &[
    PackRuleTemplate {
        modules: Some(&["slot:contexts"]),
        public_api: Some(&["slot:public_api"]),
        ..rule_base(
            "ddd-boundaries/context-public-api",
            FitnessRuleKind::OnlyDependOnPublicApi,
            FitnessSeverity::Error,
            "Bounded contexts may only depend on another context's public API.",
        )
    },
    PackRuleTemplate {
        from: Some(&["slot:domain_model"]),
        to: Some(&["slot:infrastructure"]),
        ..rule_base(
            "ddd-boundaries/domain-no-infra",
            FitnessRuleKind::ForbidDependency,
            FitnessSeverity::Error,
            "Domain models must not depend on infrastructure.",
        )
    },
    PackRuleTemplate {
        from: Some(&["slot:shared_kernel"]),
        to: Some(&[]),
        ..rule_base(
            "ddd-boundaries/shared-kernel-pure",
            FitnessRuleKind::AllowOnlyDependencies,
            FitnessSeverity::Error,
            "Shared kernel must remain free of dependencies on bounded contexts or infrastructure.",
        )
    },
    PackRuleTemplate {
        scope: Some(&["slot:domain_model"]),
        max_lcom4: Some(2),
        max_wmc: Some(30),
        on_unmeasured: Some(OnUnmeasured::Report),
        ..rule_base(
            "ddd-boundaries/domain-complexity",
            FitnessRuleKind::Metric,
            FitnessSeverity::Warn,
            "Domain model classes should stay cohesive (LCOM4 <= 2) and bounded in complexity (WMC <= 30).",
        )
    },
];

/// All embedded built-in rule packs.
pub const BUILTIN_PACKS: &[PackDef] = &[
    PackDef {
        name: "clean-architecture",
        version: 1,
        summary: "Clean Architecture dependency direction, UI SQL guard, and domain cohesion.",
        rationale: "Enforces inward-only dependencies toward a pure domain core while surfacing UI-to-adapter leaks and low domain cohesion.",
        slots: CLEAN_SLOTS,
        rules: CLEAN_RULES,
    },
    PackDef {
        name: "hexagonal",
        version: 1,
        summary: "Ports & Adapters separation between core, ports, inbound, and outbound adapters.",
        rationale: "Keeps business logic and ports free of adapter dependencies and prevents driving and driven adapters from coupling directly.",
        slots: HEXAGONAL_SLOTS,
        rules: HEXAGONAL_RULES,
    },
    PackDef {
        name: "modular-monolith",
        version: 1,
        summary: "Module public-API encapsulation, pure shared kernel, and CODEOWNERS coverage.",
        rationale: "Restricts cross-module imports to explicit facades/barrels, prevents back-edges from shared code, and encourages team ownership.",
        slots: MODULAR_MONOLITH_SLOTS,
        rules: MODULAR_MONOLITH_RULES,
    },
    PackDef {
        name: "microservice-autonomy",
        version: 1,
        summary: "Database-per-service (with ODCS exceptions), async event isolation, and ownership.",
        rationale: "Prevents uncontracted shared tables, synchronous calls from event handlers, and direct controller SQL queries.",
        slots: MICROSERVICE_SLOTS,
        rules: MICROSERVICE_RULES,
    },
    PackDef {
        name: "ddd-boundaries",
        version: 1,
        summary: "Bounded-context published APIs, infrastructure-free domain models, and pure shared kernel.",
        rationale: "Protects bounded-context boundaries, keeps domain models free of technical infrastructure, and guards domain complexity.",
        slots: DDD_SLOTS,
        rules: DDD_RULES,
    },
];

/// All built-in rule packs in canonical order.
pub fn builtin_packs() -> &'static [PackDef] {
    BUILTIN_PACKS
}

/// Find a built-in pack by unversioned name (returns the latest embedded version).
pub fn find_pack(name: &str) -> Option<&'static PackDef> {
    BUILTIN_PACKS.iter().find(|pack| pack.name == name)
}

/// Parse `"<name>"` or `"<name>@<version>"`.
pub fn parse_pack_spec(spec: &str) -> Result<(&str, Option<u32>), String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed != spec {
        return Err(format!("invalid pack spec {spec:?}"));
    }
    if let Some((name, ver)) = spec.split_once('@') {
        if name.is_empty() || ver.is_empty() {
            return Err(format!("invalid pack spec {spec:?}"));
        }
        let version = ver
            .parse::<u32>()
            .map_err(|_| format!("invalid pack version in {spec:?}"))?;
        if version == 0 {
            return Err(format!("unsupported pack version 0 in {spec:?}"));
        }
        Ok((name, Some(version)))
    } else {
        Ok((spec, None))
    }
}

/// Resolve a pack spec (`"clean-architecture"` or `"clean-architecture@1"`) to its definition.
pub fn resolve_pack(spec: &str) -> Result<&'static PackDef, String> {
    let (name, version) = parse_pack_spec(spec)?;
    let Some(pack) = find_pack(name) else {
        let names: Vec<_> = BUILTIN_PACKS.iter().map(|p| p.name).collect();
        return Err(format!(
            "unknown rule pack {name:?}; available packs: {}",
            names.join(", ")
        ));
    };
    if let Some(requested) = version
        && requested != pack.version
    {
        return Err(format!(
            "unsupported version @{requested} for pack {name:?}; available version is @{}",
            pack.version
        ));
    }
    Ok(pack)
}
