//! Two-tier static data classification (ADR 0033):
//! - Tier 1 (`Declared`): ODCS v3 contracts (`ServiceTopology.data_contracts`) and
//!   explicit source-code annotations (`[PersonalData]`, `[ProtectedPersonalData]`,
//!   `@PersonalData`, `@SensitiveData`, `@DataClassification("...")`, plus custom
//!   annotations passed from `svelo-engine`).
//! - Tier 2 (`HeuristicCandidate`): conservative, token-bounded matching on DDL
//!   columns and Elasticsearch mapping leaf fields with strict lookalike filters.
//!
//! Strictly privacy-preserving: never extracts, stores, or logs data values,
//! default literals, or secrets.

use std::collections::BTreeSet;
use std::path::Path;

use svelo_core::display::one_line;
use svelo_core::{
    ClassificationEvidenceLevel, ClassificationSource, DataClassification, DataSensitivity,
    ServiceDiagnostic, ServiceEvidence, ServiceTopology,
};
use svelo_flow_common::repo_file::read_repo_file;
use svelo_flow_common::support::{Discovery, diagnostic, owners, test_path};

const MAX_SOURCE_BYTES: u64 = 1 << 20;
const MAX_SOURCE_FILES: usize = 10_000;
const SOURCE_EXTS: &[&str] = &["cs", "java", "kt", "kts", "ts", "tsx", "py"];

/// Minimal curated high-signal PII vocabulary for Tier 2 (`HeuristicCandidate`).
const PII_TERMS: &[&[&str]] = &[
    &["ssn"],
    &["social", "security", "number"],
    &["iban"],
    &["tax", "id"],
    &["passport", "number"],
    &["national", "id"],
    &["credit", "card"],
    &["card", "number"],
    &["email"],
    &["email", "address"],
    &["phone", "number"],
    &["date", "of", "birth"],
    &["birth", "date"],
    &["street", "address"],
    &["ip", "address"],
];

/// Prefix tokens that indicate boolean flags, metadata, counters, or non-PII lookalikes.
const REJECT_PREFIX_TOKENS: &[&str] = &[
    "is",
    "has",
    "can",
    "allow",
    "enable",
    "enabled",
    "require",
    "show",
    "use",
    "validate",
    "verify",
    "verified",
    "send",
    "notify",
    "opt",
    "template",
    "count",
    "cnt",
    "total",
    "num",
    "flag",
    "status",
    "state",
    "format",
    "fmt",
    "pattern",
    "regex",
    "bucket",
    "year",
    "month",
    "day",
    "country",
    "code",
    "prefix",
    "suffix",
    "length",
    "len",
    "size",
    "max",
    "min",
    "type",
    "kind",
    "version",
    "ver",
    "hash",
    "digest",
    "token",
    "salt",
    "id",
    "ids",
    "key",
    "ref",
    "url",
    "uri",
    "link",
    "icon",
    "label",
    "title",
    "desc",
    "description",
    "config",
    "setting",
    "policy",
    "rule",
    "group",
    "category",
    "channel",
    "provider",
    "domain",
    "host",
    "port",
    "protocol",
    "header",
    "subject",
    "body",
    "text",
    "html",
    "msg",
    "message",
    "log",
    "event",
    "ts",
    "at",
    "test",
    "mock",
    "dummy",
    "sample",
    "fake",
    "default",
    "fallback",
    "system",
    "noreply",
    "support",
    "admin",
];

/// Runs config-free two-tier data classification (ODCS + built-in code annotations + heuristics).
pub(crate) fn augment(root: &Path, discovery: &Discovery, report: &mut ServiceTopology) {
    let before = report.trust_boundaries.classifications.len();
    let diags_before = report.trust_boundaries.diagnostics.len();
    collect_odcs(report);
    scan_code_annotations(root, discovery, report, &[]);
    collect_heuristics(report);
    if report.trust_boundaries.classifications.len() != before
        || report.trust_boundaries.diagnostics.len() != diags_before
    {
        finalize_classifications(report);
    }
}

/// Scans service source files for project-configured custom classification annotations.
/// Called from `svelo-engine` when `[security.data_classification].annotations` is non-empty.
pub fn scan_custom_annotations(
    root: &Path,
    report: &mut ServiceTopology,
    custom_annotations: &[String],
) {
    let normalized: Vec<String> = custom_annotations
        .iter()
        .map(|a| {
            a.trim()
                .trim_start_matches(['@', '['])
                .trim_end_matches(']')
                .to_string()
        })
        .filter(|a| !a.is_empty())
        .collect();
    if normalized.is_empty() {
        return;
    }
    let Ok(discovery) = Discovery::new(root, report) else {
        return;
    };
    scan_code_annotations(root, &discovery, report, &normalized);
    finalize_classifications(report);
}

/// Deduplicates classifications, enforces `Declared` dominance over `HeuristicCandidate`,
/// sorts deterministically, and recomputes `trust_boundaries.summary`.
pub fn finalize_classifications(report: &mut ServiceTopology) {
    let mut declared_fields: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut declared_targets: BTreeSet<(String, String)> = BTreeSet::new();
    for c in &report.trust_boundaries.classifications {
        if c.evidence_level != ClassificationEvidenceLevel::Declared {
            continue;
        }
        let kind = c.target_kind.to_ascii_lowercase();
        let target = c.target.to_ascii_lowercase();
        match &c.field {
            Some(f) => {
                declared_fields.insert((kind, target, f.to_ascii_lowercase()));
            }
            None => {
                declared_targets.insert((kind, target));
            }
        }
    }
    report.trust_boundaries.classifications.retain(|c| {
        if c.evidence_level == ClassificationEvidenceLevel::Declared {
            return true;
        }
        let kind = c.target_kind.to_ascii_lowercase();
        let target = c.target.to_ascii_lowercase();
        if declared_targets.contains(&(kind.clone(), target.clone())) {
            return false;
        }
        match &c.field {
            Some(f) => !declared_fields.contains(&(kind, target, f.to_ascii_lowercase())),
            None => true,
        }
    });
    report.trust_boundaries.classifications.sort_by(|a, b| {
        (
            a.evidence_level,
            &a.target_kind,
            &a.target,
            &a.field,
            a.source,
            a.classification,
            &a.service,
        )
            .cmp(&(
                b.evidence_level,
                &b.target_kind,
                &b.target,
                &b.field,
                b.source,
                b.classification,
                &b.service,
            ))
    });
    report.trust_boundaries.classifications.dedup_by(|a, b| {
        a.target_kind == b.target_kind
            && a.target.eq_ignore_ascii_case(&b.target)
            && a.field.as_deref().map(str::to_ascii_lowercase)
                == b.field.as_deref().map(str::to_ascii_lowercase)
            && a.evidence_level == b.evidence_level
            && a.source == b.source
            && a.classification == b.classification
            && a.service == b.service
    });
    report.trust_boundaries.diagnostics.sort();
    report.trust_boundaries.diagnostics.dedup();
    report.trust_boundaries.recompute_summary();
}

/// Tier 1a: Consumes ODCS `schema[].properties[].classification` directly from `report.data_contracts`.
fn collect_odcs(report: &mut ServiceTopology) {
    let mut found = Vec::new();
    let mut gaps = Vec::new();
    for contract in &report.data_contracts.contracts {
        for obj in &contract.objects {
            collect_odcs_object(contract, obj, &mut found, &mut gaps);
        }
    }
    report.trust_boundaries.classifications.extend(found);
    for (file, service, msg) in gaps {
        push_diag(report, &file, service.as_deref(), msg);
    }
}

fn collect_odcs_object(
    contract: &svelo_core::DataContract,
    obj: &svelo_core::DataContractObject,
    found: &mut Vec<DataClassification>,
    gaps: &mut Vec<(String, Option<String>, String)>,
) {
    let target = obj.physical_name.as_deref().unwrap_or(&obj.name);
    let status = if contract.status.is_empty() {
        "unspecified"
    } else {
        &contract.status
    };
    for prop in &obj.properties {
        let Some(raw) = prop.classification.as_deref() else {
            continue;
        };
        let Some(sensitivity) = DataSensitivity::parse_tag(raw) else {
            gaps.push((
                contract.file.clone(),
                contract.service.clone(),
                format!(
                    "Unrecognized ODCS classification `{}` on `{}.{}`; not classified.",
                    one_line(raw),
                    target,
                    prop.name
                ),
            ));
            continue;
        };
        found.push(DataClassification {
            target: target.to_string(),
            target_kind: "table".into(),
            schema: obj.schema.clone(),
            field: Some(prop.name.clone()),
            service: contract.service.clone(),
            classification: sensitivity,
            evidence_level: ClassificationEvidenceLevel::Declared,
            source: ClassificationSource::OdcsContract,
            contract_ref: Some(contract.id.clone()),
            search_policy: None,
            evidence: vec![ServiceEvidence {
                file: contract.file.clone(),
                pointer: format!("/schema/{}/properties/{}", obj.name, prop.name),
                line: u32::try_from(prop.line).ok(),
                description: one_line(&format!(
                    "ODCS contract `{}` (status: {status}) declares `{}` classification.",
                    contract.id,
                    sensitivity.as_str()
                ))
                .into_owned(),
            }],
        });
    }
}

/// Tier 1b: Single-pass source scan for declarative classification annotations.
fn scan_code_annotations(
    root: &Path,
    discovery: &Discovery,
    report: &mut ServiceTopology,
    custom: &[String],
) {
    let mut scanned = 0usize;
    let mut found = Vec::new();
    let mut gaps = Vec::new();
    for entry in discovery.walk_cached(root).entries.iter() {
        if !entry.is_file {
            continue;
        }
        let Some(ext) = entry.path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let ext_lower = ext.to_ascii_lowercase();
        if !SOURCE_EXTS.contains(&ext_lower.as_str()) {
            continue;
        }
        let rel = entry.rel.as_str();
        if test_path(rel) {
            continue;
        }
        scanned += 1;
        if scanned > MAX_SOURCE_FILES {
            gaps.push((
                rel.to_string(),
                None,
                format!("Data classification source scan stopped after {MAX_SOURCE_FILES} files."),
            ));
            break;
        }
        let Ok(bytes) = read_repo_file(root, Path::new(rel), MAX_SOURCE_BYTES) else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        if !may_contain_annotation(text, custom) {
            continue;
        }
        let svc_owners = owners(report, rel);
        let service = (svc_owners.len() == 1).then(|| svc_owners[0].clone());
        let mut scanner = AnnotationScanner::new(text, rel, &ext_lower, service, custom);
        scanner.scan(&mut found, &mut gaps);
    }
    report.trust_boundaries.classifications.extend(found);
    for (file, service, msg) in gaps {
        push_diag(report, &file, service.as_deref(), msg);
    }
}

fn may_contain_annotation(text: &str, custom: &[String]) -> bool {
    if custom.is_empty() {
        text.contains("PersonalData")
            || text.contains("SensitiveData")
            || text.contains("DataClassification")
    } else {
        custom.iter().any(|c| text.contains(c.as_str()))
    }
}

/// Single-pass comment- and string-aware scanner for classification annotations.
struct AnnotationScanner<'a> {
    bytes: &'a [u8],
    text: &'a str,
    file: &'a str,
    is_python: bool,
    is_csharp: bool,
    service: Option<String>,
    custom: &'a [String],
    pos: usize,
    line: u32,
    entity: String,
    pending_table: Option<String>,
}

impl<'a> AnnotationScanner<'a> {
    fn new(
        text: &'a str,
        file: &'a str,
        ext: &str,
        service: Option<String>,
        custom: &'a [String],
    ) -> Self {
        let fallback_entity = Path::new(file)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_ascii_lowercase();
        Self {
            bytes: text.as_bytes(),
            text,
            file,
            is_python: ext == "py",
            is_csharp: ext == "cs",
            service,
            custom,
            pos: 0,
            line: 1,
            entity: fallback_entity,
            pending_table: None,
        }
    }

    fn scan(
        &mut self,
        out: &mut Vec<DataClassification>,
        gaps: &mut Vec<(String, Option<String>, String)>,
    ) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'\n' {
                self.line += 1;
                self.pos += 1;
                continue;
            }
            if self.try_skip_comment() || self.try_skip_string() {
                continue;
            }
            if (b == b'@' && !self.is_csharp) || (b == b'[' && self.is_csharp) {
                self.handle_annotation(b, out, gaps);
                continue;
            }
            if is_ident_start(b) {
                self.handle_keyword();
                continue;
            }
            self.pos += 1;
        }
    }

    fn try_skip_comment(&mut self) -> bool {
        let b = self.bytes[self.pos];
        if self.is_python && b == b'#' {
            self.skip_to_eol();
            return true;
        }
        if !self.is_python && b == b'/' && self.pos + 1 < self.bytes.len() {
            let next = self.bytes[self.pos + 1];
            if next == b'/' {
                self.skip_to_eol();
                return true;
            }
            if next == b'*' {
                self.pos += 2;
                while self.pos + 1 < self.bytes.len() {
                    if self.bytes[self.pos] == b'\n' {
                        self.line += 1;
                    }
                    if self.bytes[self.pos] == b'*' && self.bytes[self.pos + 1] == b'/' {
                        self.pos += 2;
                        return true;
                    }
                    self.pos += 1;
                }
                self.pos = self.bytes.len();
                return true;
            }
        }
        false
    }

    fn try_skip_string(&mut self) -> bool {
        let b = self.bytes[self.pos];
        if self.is_csharp && b == b'@' && self.bytes.get(self.pos + 1) == Some(&b'"') {
            self.skip_verbatim_string();
            return true;
        }
        if !matches!(b, b'"' | b'\'' | b'`') {
            return false;
        }
        if matches!(b, b'"' | b'\'') && self.has_triple_quote(b) {
            self.skip_triple_quoted(b);
            return true;
        }
        self.skip_quoted(b);
        true
    }

    fn has_triple_quote(&self, quote: u8) -> bool {
        self.bytes.get(self.pos + 1) == Some(&quote) && self.bytes.get(self.pos + 2) == Some(&quote)
    }

    fn skip_verbatim_string(&mut self) {
        self.pos += 2;
        while self.pos < self.bytes.len() {
            let c = self.bytes[self.pos];
            if c == b'\n' {
                self.line += 1;
            }
            if c == b'"' {
                if self.bytes.get(self.pos + 1) == Some(&b'"') {
                    self.pos += 2;
                    continue;
                }
                self.pos += 1;
                return;
            }
            self.pos += 1;
        }
    }

    fn skip_triple_quoted(&mut self, quote: u8) {
        self.pos += 3;
        while self.pos + 2 < self.bytes.len() {
            if self.bytes[self.pos] == b'\n' {
                self.line += 1;
            }
            if self.bytes[self.pos] == quote && self.has_triple_quote(quote) {
                self.pos += 3;
                return;
            }
            self.pos += 1;
        }
        self.pos = self.bytes.len();
    }

    fn skip_quoted(&mut self, quote: u8) {
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let c = self.bytes[self.pos];
            if c == b'\\' && quote != b'`' {
                self.pos = (self.pos + 2).min(self.bytes.len());
                continue;
            }
            if c == b'\n' {
                self.line += 1;
                if quote != b'`' {
                    self.pos += 1;
                    return;
                }
            }
            self.pos += 1;
            if c == quote {
                return;
            }
        }
    }

    fn skip_to_eol(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
            self.pos += 1;
        }
    }

    fn handle_keyword(&mut self) {
        let start = self.pos;
        while self.pos < self.bytes.len() && is_ident_cont(self.bytes[self.pos]) {
            self.pos += 1;
        }
        let word = &self.text[start..self.pos];
        if matches!(word, "class" | "record" | "struct" | "interface") {
            let saved = (self.pos, self.line);
            self.skip_ws_and_comments();
            if let Some(name) = self.read_ident() {
                self.entity = self
                    .pending_table
                    .take()
                    .unwrap_or_else(|| to_snake_case(&name));
            } else {
                (self.pos, self.line) = saved;
            }
        }
    }

    fn handle_annotation(
        &mut self,
        opener: u8,
        out: &mut Vec<DataClassification>,
        gaps: &mut Vec<(String, Option<String>, String)>,
    ) {
        let ann_line = self.line;
        self.pos += 1;
        if opener == b'[' {
            self.skip_ws_inline();
        }
        let Some(name) = self.read_ident() else {
            return;
        };
        let short = name.strip_suffix("Attribute").unwrap_or(&name);
        if short == "Table" {
            if let Some(arg) = self.parse_paren_literal_arg() {
                self.pending_table = Some(arg.to_ascii_lowercase());
            }
            return;
        }
        let is_custom = !self.custom.is_empty();
        if is_custom && !self.custom.iter().any(|c| c == short) {
            return;
        }
        let sensitivity = match self.resolve_annotation_sensitivity(short, is_custom) {
            Ok(Some(s)) => s,
            Ok(None) => return,
            Err(reason) => {
                gaps.push((
                    self.file.to_string(),
                    self.service.clone(),
                    format!("Annotation `{short}` at {}:{ann_line}: {reason}", self.file),
                ));
                return;
            }
        };
        if opener == b'[' {
            self.skip_to_bracket_end();
        }
        let field = self.peek_following_field();
        let target = self
            .pending_table
            .clone()
            .unwrap_or_else(|| self.entity.clone());
        out.push(DataClassification {
            target,
            target_kind: "table".into(),
            schema: None,
            field,
            service: self.service.clone(),
            classification: sensitivity,
            evidence_level: ClassificationEvidenceLevel::Declared,
            source: ClassificationSource::CodeAnnotation,
            contract_ref: None,
            search_policy: None,
            evidence: vec![ServiceEvidence {
                file: self.file.to_string(),
                pointer: format!("@{short}"),
                line: Some(ann_line),
                description: one_line(&format!(
                    "Declared via code annotation `{short}` ({}).",
                    sensitivity.as_str()
                ))
                .into_owned(),
            }],
        });
    }

    fn resolve_annotation_sensitivity(
        &mut self,
        short: &str,
        is_custom: bool,
    ) -> Result<Option<DataSensitivity>, String> {
        if is_custom {
            return match self.parse_optional_arg() {
                ArgParse::None => Ok(Some(DataSensitivity::Pii)),
                ArgParse::Literal(tag) => DataSensitivity::parse_tag(&tag)
                    .map(Some)
                    .ok_or_else(|| format!("unrecognized classification tag `{tag}`")),
                ArgParse::NonLiteral => {
                    Err("non-literal classification argument is not evaluated".into())
                }
            };
        }
        match short {
            "PersonalData" | "ProtectedPersonalData" => Ok(Some(DataSensitivity::Pii)),
            "SensitiveData" => Ok(Some(DataSensitivity::Confidential)),
            "DataClassification" => match self.parse_optional_arg() {
                ArgParse::Literal(tag) => DataSensitivity::parse_tag(&tag)
                    .map(Some)
                    .ok_or_else(|| format!("unrecognized classification tag `{tag}`")),
                ArgParse::None => Err("missing classification argument".into()),
                ArgParse::NonLiteral => {
                    Err("non-literal classification argument is not evaluated".into())
                }
            },
            _ => Ok(None),
        }
    }

    fn parse_paren_literal_arg(&mut self) -> Option<String> {
        match self.parse_optional_arg() {
            ArgParse::Literal(s) => Some(s),
            _ => None,
        }
    }

    fn parse_optional_arg(&mut self) -> ArgParse {
        let saved = (self.pos, self.line);
        self.skip_ws_and_comments();
        if self.bytes.get(self.pos) != Some(&b'(') {
            (self.pos, self.line) = saved;
            return ArgParse::None;
        }
        self.pos += 1;
        let mut depth = 1usize;
        let arg_start = self.pos;
        while self.pos < self.bytes.len() && depth > 0 {
            let c = self.bytes[self.pos];
            if c == b'\n' {
                self.line += 1;
            } else if c == b'(' {
                depth += 1;
            } else if c == b')' {
                depth -= 1;
                if depth == 0 {
                    let inside = self.text[arg_start..self.pos].trim();
                    self.pos += 1;
                    return extract_arg_literal(inside);
                }
            }
            self.pos += 1;
        }
        ArgParse::NonLiteral
    }

    fn skip_to_bracket_end(&mut self) {
        while self.pos < self.bytes.len() {
            let c = self.bytes[self.pos];
            if c == b'\n' {
                self.line += 1;
            }
            self.pos += 1;
            if c == b']' {
                return;
            }
        }
    }

    /// Bounded lookahead after an annotation to extract the declared field/property name
    /// without advancing the main scanner past the member declaration.
    fn peek_following_field(&self) -> Option<String> {
        let mut start = self.pos.min(self.text.len());
        while start < self.text.len() && !self.text.is_char_boundary(start) {
            start += 1;
        }
        let mut end = self.text.len().min(start + 512);
        while end > start && !self.text.is_char_boundary(end) {
            end -= 1;
        }
        extract_member_name(&self.text[start..end])
    }

    fn skip_ws_inline(&mut self) {
        while self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b' ' | b'\t') {
            self.pos += 1;
        }
    }

    fn skip_ws_and_comments(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'\n' {
                self.line += 1;
                self.pos += 1;
            } else if b.is_ascii_whitespace() {
                self.pos += 1;
            } else if !self.try_skip_comment() {
                break;
            }
        }
    }

    fn read_ident(&mut self) -> Option<String> {
        if self.pos >= self.bytes.len() || !is_ident_start(self.bytes[self.pos]) {
            return None;
        }
        let start = self.pos;
        while self.pos < self.bytes.len() && is_ident_cont(self.bytes[self.pos]) {
            self.pos += 1;
        }
        Some(self.text[start..self.pos].to_string())
    }
}

enum ArgParse {
    None,
    Literal(String),
    NonLiteral,
}

fn extract_arg_literal(inside: &str) -> ArgParse {
    if inside.is_empty() {
        return ArgParse::None;
    }
    // Support named parameter forms like `name = "customers"` or `level = "pii"`.
    let value = inside.split_once('=').map_or(inside, |(_, r)| r).trim();
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        let inner = &value[1..value.len() - 1];
        if !inner.contains(['"', '\'', '$', '{']) {
            return ArgParse::Literal(inner.to_string());
        }
    }
    ArgParse::NonLiteral
}

/// Extracts the declared field/property identifier following stacked annotations.
fn extract_member_name(tail: &str) -> Option<String> {
    let mut rest = tail;
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("//").or_else(|| rest.strip_prefix('#')) {
            rest = after.split_once('\n').map_or("", |(_, r)| r);
            continue;
        }
        if rest.starts_with('@') {
            rest = skip_stacked_at(rest);
            continue;
        }
        if rest.starts_with('[') {
            rest = rest.split_once(']').map_or("", |(_, r)| r);
            continue;
        }
        break;
    }
    let decl_end = rest.find(['=', ';', '{', ')']).unwrap_or(rest.len());
    let head = rest[..decl_end].trim();
    if head.is_empty() || head.starts_with("class ") || head.starts_with("record ") {
        return None;
    }
    // TS / Python / Kotlin typed form: `[val|var|private|readonly] fieldName: Type`
    if let Some((lhs, _)) = head.split_once(':') {
        return last_identifier(lhs);
    }
    // C# / Java form: `public string Email` or `private final String ssn`
    last_identifier(head)
}

fn skip_stacked_at(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut i = 1;
    while i < bytes.len() && (is_ident_cont(bytes[i]) || bytes[i] == b'.') {
        i += 1;
    }
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) == Some(&b'(') {
        let mut depth = 1usize;
        i += 1;
        while i < bytes.len() && depth > 0 {
            if bytes[i] == b'(' {
                depth += 1;
            } else if bytes[i] == b')' {
                depth -= 1;
            }
            i += 1;
        }
    }
    &s[i..]
}

fn last_identifier(segment: &str) -> Option<String> {
    segment
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .rfind(|tok| !tok.is_empty() && !tok.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .map(str::to_string)
}

/// Tier 2: Conservative heuristic matching on DDL columns and Elasticsearch mapping leaf fields.
fn collect_heuristics(report: &mut ServiceTopology) {
    let mut found = collect_table_heuristics(report);
    found.extend(collect_search_heuristics(report));
    report.trust_boundaries.classifications.extend(found);
}

fn collect_table_heuristics(report: &ServiceTopology) -> Vec<DataClassification> {
    let mut found = Vec::new();
    for table in &report.datastores.tables {
        for col in &table.columns {
            let Some(term) = match_heuristic_pii(&col.name) else {
                continue;
            };
            let evidence = table
                .evidence
                .first()
                .map(|ev| {
                    vec![ServiceEvidence {
                        file: ev.file.clone(),
                        pointer: format!("{}.{}", table.name, col.name),
                        line: ev.line,
                        description: one_line(&format!(
                            "Heuristic PII candidate: column `{}` matches curated token `{term}` (not declared).",
                            col.name
                        ))
                        .into_owned(),
                    }]
                })
                .unwrap_or_default();
            found.push(DataClassification {
                target: table.name.clone(),
                target_kind: "table".into(),
                schema: table.schema.clone(),
                field: Some(col.name.clone()),
                service: Some(table.service.clone()),
                classification: DataSensitivity::Pii,
                evidence_level: ClassificationEvidenceLevel::HeuristicCandidate,
                source: ClassificationSource::HeuristicColumnName,
                contract_ref: None,
                search_policy: None,
                evidence,
            });
        }
    }
    found
}

fn collect_search_heuristics(report: &ServiceTopology) -> Vec<DataClassification> {
    let mut found = Vec::new();
    for art in &report.elasticsearch.artifacts {
        let Some(detail) = &art.detail else { continue };
        let target = art.name.clone().unwrap_or_else(|| art.address.clone());
        for field in &detail.fields {
            let leaf = field.path.rsplit('.').next().unwrap_or(&field.path);
            let Some(term) = match_heuristic_pii(leaf) else {
                continue;
            };
            let evidence = art
                .evidence
                .first()
                .map(|ev| {
                    vec![ServiceEvidence {
                        file: ev.file.clone(),
                        pointer: format!("/mappings/properties/{}", field.path),
                        line: ev.line,
                        description: one_line(&format!(
                            "Heuristic PII candidate: search field `{}` leaf `{leaf}` matches curated token `{term}` (not declared).",
                            field.path
                        ))
                        .into_owned(),
                    }]
                })
                .unwrap_or_default();
            found.push(DataClassification {
                target: target.clone(),
                target_kind: "search_index".into(),
                schema: None,
                field: Some(field.path.clone()),
                service: None,
                classification: DataSensitivity::Pii,
                evidence_level: ClassificationEvidenceLevel::HeuristicCandidate,
                source: ClassificationSource::HeuristicSearchField,
                contract_ref: None,
                search_policy: None,
                evidence,
            });
        }
    }
    found
}

/// Token-bounded PII vocabulary check with strict lookalike rejection.
pub(crate) fn match_heuristic_pii(ident: &str) -> Option<String> {
    let tokens = tokenize_ident(ident);
    if tokens.is_empty() {
        return None;
    }
    for term in PII_TERMS {
        if tokens.len() < term.len() {
            continue;
        }
        let split = tokens.len() - term.len();
        let suffix_matches = tokens[split..]
            .iter()
            .zip(term.iter())
            .all(|(t, expected)| t == expected);
        if !suffix_matches {
            continue;
        }
        let prefix = &tokens[..split];
        if prefix.len() > 2 {
            continue;
        }
        if prefix
            .iter()
            .any(|p| REJECT_PREFIX_TOKENS.contains(&p.as_str()))
        {
            return None;
        }
        return Some(term.join("_"));
    }
    None
}

fn tokenize_ident(ident: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = ident.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            continue;
        }
        let prev = idx.checked_sub(1).map(|i| chars[i]);
        let next = chars.get(idx + 1).copied();
        let boundary = ch.is_ascii_uppercase()
            && !cur.is_empty()
            && (prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
                || next.is_some_and(|n| n.is_ascii_lowercase()));
        if boundary {
            tokens.push(std::mem::take(&mut cur));
        }
        cur.push(ch.to_ascii_lowercase());
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn to_snake_case(ident: &str) -> String {
    tokenize_ident(ident).join("_")
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn push_diag(report: &mut ServiceTopology, file: &str, service: Option<&str>, msg: String) {
    let clean = one_line(&msg).into_owned();
    report.trust_boundaries.diagnostics.push(ServiceDiagnostic {
        file: file.to_string(),
        service: service.map(str::to_string),
        message: clean.clone(),
    });
    diagnostic(report, file, service, clean);
}
