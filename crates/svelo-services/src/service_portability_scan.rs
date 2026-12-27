//! Linear-time static scanners for portability analysis:
//! - Container image tag/digest extraction from Kubernetes & Docker Compose YAML
//! - Single-pass `O(bytes)` Cloud SDK import scanner with cross-line comment/string lexing
//! - Terraform HCL proprietary cloud provider extractor via `svelo-terraform`

use std::collections::BTreeSet;
use std::ops::Range;

use hcl_edit::parser;
use serde_yaml_ng::Value;
use svelo_core::yaml_limit::too_many_flow_bytes;
use svelo_terraform::hcl::{block, get, literal};

const MAX_DOCS_PER_FILE: usize = 2_000;
const MAX_LIST_ITEMS: usize = 2_000;
const MAX_RAW_HASHES: usize = 16;
const MAX_SDKS_PER_FILE: usize = 8;

/// Supported source language families for comment/string/import lexing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanLang {
    Rust,
    Python,
    JsTs,
    Go,
    CStyle,
}

impl ScanLang {
    pub(crate) fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Some(Self::Rust),
            "py" => Some(Self::Python),
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Some(Self::JsTs),
            "go" => Some(Self::Go),
            "java" | "kt" | "kts" | "scala" | "cs" => Some(Self::CStyle),
            _ => None,
        }
    }
}

/// One unpinned container image found in a Kubernetes or Docker Compose manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnpinnedImageHit {
    pub key: String,
    pub image: String,
    pub context: String,
}

/// Inspect a YAML manifest for unpinned container images (K8s workloads & Docker Compose).
pub(crate) fn scan_yaml_unpinned_images(
    rel: &str,
    text: &str,
    diagnostics: &mut Vec<String>,
) -> Vec<UnpinnedImageHit> {
    if too_many_flow_bytes(text) {
        diagnostics.push(format!(
            "{rel}: YAML manifest skipped because flow-collection limit was exceeded"
        ));
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (doc_idx, doc) in serde_yaml_ng::Deserializer::from_str(text)
        .take(MAX_DOCS_PER_FILE)
        .enumerate()
    {
        match serde::Deserialize::deserialize(doc) {
            Ok(value) => inspect_yaml_doc(&value, doc_idx, &mut hits),
            Err(_) => {
                diagnostics.push(format!("{rel}: malformed or unrendered YAML skipped"));
                break;
            }
        }
    }
    hits
}

fn inspect_yaml_doc(doc: &Value, doc_idx: usize, hits: &mut Vec<UnpinnedImageHit>) {
    if let Some(svc_map) = doc.get("services").and_then(Value::as_mapping) {
        for (idx, (key, val)) in svc_map.iter().enumerate() {
            let Some(name) = key.as_str() else { continue };
            let Some(image) = val.get("image").and_then(Value::as_str) else {
                continue;
            };
            if is_unpinned_image(image) {
                hits.push(UnpinnedImageHit {
                    key: format!("compose:{doc_idx}:{name}:{idx}"),
                    image: image.trim().to_string(),
                    context: format!("Docker Compose service `{name}`"),
                });
            }
        }
    }
    if doc.get("kind").and_then(Value::as_str) == Some("List")
        && let Some(items) = doc.get("items").and_then(Value::as_sequence)
    {
        for (item_idx, item) in items.iter().take(MAX_LIST_ITEMS).enumerate() {
            inspect_k8s_workload(item, doc_idx, item_idx, hits);
        }
        return;
    }
    inspect_k8s_workload(doc, doc_idx, 0, hits);
}

fn inspect_k8s_workload(
    doc: &Value,
    doc_idx: usize,
    item_idx: usize,
    hits: &mut Vec<UnpinnedImageHit>,
) {
    let Some(kind) = doc.get("kind").and_then(Value::as_str) else {
        return;
    };
    let Some(pod_spec) = k8s_pod_spec(doc, kind) else {
        return;
    };
    let workload = doc
        .get("metadata")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("unnamed");
    for field in ["containers", "initContainers", "ephemeralContainers"] {
        let Some(seq) = pod_spec.get(field).and_then(Value::as_sequence) else {
            continue;
        };
        for (c_idx, container) in seq.iter().enumerate() {
            let Some(image) = container.get("image").and_then(Value::as_str) else {
                continue;
            };
            if !is_unpinned_image(image) {
                continue;
            }
            let cname = container
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("unnamed");
            hits.push(UnpinnedImageHit {
                key: format!("k8s:{doc_idx}:{item_idx}:{workload}:{field}:{cname}:{c_idx}"),
                image: image.trim().to_string(),
                context: format!("Kubernetes {kind} `{workload}` container `{cname}`"),
            });
        }
    }
}

fn k8s_pod_spec<'a>(doc: &'a Value, kind: &str) -> Option<&'a Value> {
    match kind {
        "Pod" => doc.get("spec"),
        "Deployment"
        | "StatefulSet"
        | "DaemonSet"
        | "ReplicaSet"
        | "Job"
        | "ReplicationController" => doc
            .get("spec")
            .and_then(|s| s.get("template"))
            .and_then(|t| t.get("spec")),
        "CronJob" => doc
            .get("spec")
            .and_then(|s| s.get("jobTemplate"))
            .and_then(|jt| jt.get("spec"))
            .and_then(|s| s.get("template"))
            .and_then(|t| t.get("spec")),
        _ => None,
    }
}

/// Returns `true` when `raw` uses `:latest`, lacks both tag and digest, or has an invalid digest.
pub(crate) fn is_unpinned_image(raw: &str) -> bool {
    let image = raw.trim();
    if image.is_empty() {
        return false;
    }
    if let Some((_, digest)) = image.split_once('@') {
        return !is_pinned_digest(digest);
    }
    let last_segment = image.rsplit('/').next().unwrap_or(image);
    let Some((_, tag)) = last_segment.split_once(':') else {
        return true;
    };
    let tag = tag.trim();
    tag.is_empty() || tag.eq_ignore_ascii_case("latest")
}

fn is_pinned_digest(digest: &str) -> bool {
    let Some((algo, hex)) = digest.split_once(':') else {
        return false;
    };
    matches!(algo, "sha256" | "sha384" | "sha512")
        && !hex.is_empty()
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parse one `.tf` file via `hcl-edit` + `svelo-terraform::hcl` helpers and return
/// any proprietary cloud providers (`aws`, `azurerm`, `google`) used.
pub(crate) fn scan_tf_providers(
    rel: &str,
    text: &str,
    diagnostics: &mut Vec<String>,
) -> BTreeSet<&'static str> {
    let Ok(body) = parser::parse_body(text) else {
        diagnostics.push(format!("{rel}: invalid Terraform HCL skipped"));
        return BTreeSet::new();
    };
    let mut providers = BTreeSet::new();
    for b in body.blocks() {
        match b.ident.as_str() {
            "terraform" => {
                if let Some(req) = block(&b.body, "required_providers") {
                    collect_required_providers(req, &mut providers);
                }
            }
            "provider" => {
                if let Some(label) = b.labels.first()
                    && let Some(p) = cloud_provider_from_name(label.as_str())
                {
                    providers.insert(p);
                }
            }
            "resource" | "data" => {
                if let Some(kind) = b.labels.first()
                    && let Some(p) = cloud_provider_from_resource_kind(kind.as_str())
                {
                    providers.insert(p);
                }
            }
            _ => {}
        }
    }
    providers
}

fn collect_required_providers(req: &hcl_edit::structure::Body, out: &mut BTreeSet<&'static str>) {
    for attr in req.attributes() {
        if let Some(source) = get(&attr.value, "source").and_then(literal) {
            let tail = source.trim().rsplit('/').next().unwrap_or(source.trim());
            if let Some(p) = cloud_provider_from_name(tail) {
                out.insert(p);
                continue;
            }
        }
        if let Some(p) = cloud_provider_from_name(attr.key.as_str()) {
            out.insert(p);
        }
    }
}

fn cloud_provider_from_name(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "aws" | "awscc" => Some("aws"),
        "azurerm" | "azuread" | "azapi" => Some("azurerm"),
        "google" | "google-beta" => Some("google"),
        _ => None,
    }
}

fn cloud_provider_from_resource_kind(kind: &str) -> Option<&'static str> {
    let lower = kind.to_ascii_lowercase();
    if lower.starts_with("aws_") || lower.starts_with("awscc_") {
        Some("aws")
    } else if lower.starts_with("azurerm_")
        || lower.starts_with("azuread_")
        || lower.starts_with("azapi_")
    {
        Some("azurerm")
    } else if lower.starts_with("google_") {
        Some("google")
    } else {
        None
    }
}

/// Scan `src` in a single `O(bytes)` pass for proprietary Cloud SDK imports.
/// Comments and non-import string literals are skipped without inspecting contents.
pub(crate) fn scan_cloud_sdk_imports(src: &str, lang: ScanLang) -> Vec<String> {
    let mut scanner = ImportScanner::new(src, lang);
    scanner.run();
    scanner.matches.into_iter().collect()
}

struct Cursor<'a> {
    src: &'a str,
    bytes: &'a [u8],
    lang: ScanLang,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(src: &'a str, lang: ScanLang) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            lang,
            pos: 0,
        }
    }

    fn peek(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn skip_line_comment(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
            self.pos += 1;
        }
    }

    fn skip_block_comment(&mut self) {
        self.pos += 2;
        let mut depth = 1usize;
        while self.pos < self.bytes.len() && depth > 0 {
            let b = self.bytes[self.pos];
            if self.lang == ScanLang::Rust && b == b'/' && self.peek(1) == Some(b'*') {
                depth += 1;
                self.pos += 2;
            } else if b == b'*' && self.peek(1) == Some(b'/') {
                depth -= 1;
                self.pos += 2;
            } else {
                self.pos += 1;
            }
        }
    }

    fn try_skip_rust_raw_string(&mut self, b: u8) -> bool {
        let mut start = self.pos;
        if matches!(b, b'b' | b'c') && self.peek(1) == Some(b'r') {
            start += 1;
        } else if b != b'r' {
            return false;
        }
        let mut hashes = 0usize;
        let mut idx = start + 1;
        while idx < self.bytes.len() && self.bytes[idx] == b'#' && hashes < MAX_RAW_HASHES {
            hashes += 1;
            idx += 1;
        }
        if idx >= self.bytes.len() || self.bytes[idx] != b'"' {
            return false;
        }
        self.pos = idx + 1;
        while self.pos < self.bytes.len() {
            if self.bytes[self.pos] == b'"' && self.has_hashes(self.pos + 1, hashes) {
                self.pos += 1 + hashes;
                return true;
            }
            self.pos += 1;
        }
        true
    }

    fn skip_double_quoted(&mut self) -> Option<Range<usize>> {
        if matches!(self.lang, ScanLang::Python | ScanLang::CStyle)
            && self.peek(1) == Some(b'"')
            && self.peek(2) == Some(b'"')
        {
            self.skip_triple_quote(b'"');
            return None;
        }
        self.scan_quoted(b'"', true)
    }

    fn skip_single_quoted(&mut self) -> Option<Range<usize>> {
        if self.lang == ScanLang::Python
            && self.peek(1) == Some(b'\'')
            && self.peek(2) == Some(b'\'')
        {
            self.skip_triple_quote(b'\'');
            return None;
        }
        if self.lang == ScanLang::Rust {
            self.skip_rust_char_or_lifetime();
            return None;
        }
        self.scan_quoted(b'\'', false)
    }

    fn scan_quoted(&mut self, quote: u8, allow_multiline: bool) -> Option<Range<usize>> {
        let start = self.pos + 1;
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let cur = self.bytes[self.pos];
            if cur == b'\\' {
                self.pos = (self.pos + 2).min(self.bytes.len());
            } else if cur == quote {
                let range = start..self.pos;
                self.pos += 1;
                return Some(range);
            } else if cur == b'\n' && !allow_multiline {
                self.pos += 1;
                break;
            } else {
                self.pos += 1;
            }
        }
        None
    }

    fn skip_rust_char_or_lifetime(&mut self) {
        let limit = (self.pos + 16).min(self.bytes.len());
        let mut idx = self.pos + 1;
        if idx < limit && self.bytes[idx] == b'\\' {
            idx = (idx + 2).min(limit);
            while idx < limit && self.bytes[idx] != b'\n' {
                if self.bytes[idx] == b'\'' {
                    self.pos = idx + 1;
                    return;
                }
                idx += 1;
            }
        } else if let Some(ch) = self.src[self.pos + 1..].chars().next() {
            let end = self.pos + 1 + ch.len_utf8();
            if ch != '\n' && end < self.bytes.len() && self.bytes[end] == b'\'' {
                self.pos = end + 1;
                return;
            }
        }
        self.pos += 1;
    }

    fn skip_triple_quote(&mut self, quote: u8) {
        self.pos += 3;
        while self.pos < self.bytes.len() {
            let cur = self.bytes[self.pos];
            if cur == b'\\' {
                self.pos = (self.pos + 2).min(self.bytes.len());
            } else if cur == quote && self.peek(1) == Some(quote) && self.peek(2) == Some(quote) {
                self.pos += 3;
                return;
            } else {
                self.pos += 1;
            }
        }
    }

    fn skip_backtick_string(&mut self) -> Option<Range<usize>> {
        let start = self.pos + 1;
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let cur = self.bytes[self.pos];
            if cur == b'\\' && self.lang == ScanLang::JsTs {
                self.pos = (self.pos + 2).min(self.bytes.len());
            } else if cur == b'`' {
                let range = start..self.pos;
                self.pos += 1;
                return Some(range);
            } else {
                self.pos += 1;
            }
        }
        None
    }

    fn has_hashes(&self, start: usize, count: usize) -> bool {
        self.bytes
            .get(start..start + count)
            .is_some_and(|slice| slice.iter().all(|b| *b == b'#'))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportState {
    Idle,
    JsImport,
    JsCallArg(usize),
    GoSingle,
    GoBlock(usize),
    PyImport,
    PyFrom,
    CStyleDirective,
    RustUse,
}

struct ImportScanner<'a> {
    cur: Cursor<'a>,
    state: ImportState,
    paren_depth: usize,
    after_member_sep: bool,
    last_ident: Option<Range<usize>>,
    path_buf: String,
    matches: BTreeSet<String>,
}

impl<'a> ImportScanner<'a> {
    fn new(src: &'a str, lang: ScanLang) -> Self {
        Self {
            cur: Cursor::new(src, lang),
            state: ImportState::Idle,
            paren_depth: 0,
            after_member_sep: false,
            last_ident: None,
            path_buf: String::new(),
            matches: BTreeSet::new(),
        }
    }

    fn run(&mut self) {
        while self.cur.pos < self.cur.bytes.len() {
            let b = self.cur.bytes[self.cur.pos];
            if self.try_skip_trivia(b) || self.try_consume_string(b) {
                continue;
            }
            if b.is_ascii_alphabetic() || b == b'_' {
                self.consume_ident();
                continue;
            }
            self.consume_punct(b);
        }
        self.flush_path();
    }

    fn try_skip_trivia(&mut self, b: u8) -> bool {
        if b == b'\n' {
            self.cur.pos += 1;
            self.handle_newline();
            return true;
        }
        if b.is_ascii_whitespace() {
            self.cur.pos += 1;
            return true;
        }
        if self.cur.lang == ScanLang::Python && b == b'#' {
            self.cur.skip_line_comment();
            return true;
        }
        if self.cur.lang != ScanLang::Python && b == b'/' && self.cur.peek(1) == Some(b'/') {
            self.cur.skip_line_comment();
            return true;
        }
        if self.cur.lang != ScanLang::Python && b == b'/' && self.cur.peek(1) == Some(b'*') {
            self.cur.skip_block_comment();
            return true;
        }
        false
    }

    fn try_consume_string(&mut self, b: u8) -> bool {
        if self.cur.lang == ScanLang::Rust && self.cur.try_skip_rust_raw_string(b) {
            self.after_member_sep = false;
            self.last_ident = None;
            return true;
        }
        let lit = if b == b'"' {
            Some(self.cur.skip_double_quoted())
        } else if b == b'\'' {
            Some(self.cur.skip_single_quoted())
        } else if b == b'`' && matches!(self.cur.lang, ScanLang::Go | ScanLang::JsTs) {
            Some(self.cur.skip_backtick_string())
        } else {
            None
        };
        let Some(range_opt) = lit else {
            return false;
        };
        if let Some(range) = range_opt {
            self.check_string_specifier(range);
        }
        self.after_member_sep = false;
        self.last_ident = None;
        true
    }

    fn consume_ident(&mut self) {
        let start = self.cur.pos;
        self.cur.pos += 1;
        while self.cur.pos < self.cur.bytes.len()
            && (self.cur.bytes[self.cur.pos].is_ascii_alphanumeric()
                || self.cur.bytes[self.cur.pos] == b'_')
        {
            self.cur.pos += 1;
        }
        let range = start..self.cur.pos;
        let ident = &self.cur.src[range.clone()];
        self.handle_ident(ident);
        self.after_member_sep = false;
        self.last_ident = Some(range);
    }

    fn handle_ident(&mut self, ident: &str) {
        if self.state == ImportState::Idle {
            if !self.after_member_sep {
                self.enter_import_keyword(ident);
            }
            return;
        }
        match self.state {
            ImportState::PyFrom | ImportState::PyImport => self.handle_py_ident(ident),
            ImportState::CStyleDirective => self.handle_cstyle_ident(ident),
            ImportState::RustUse if self.path_buf.is_empty() => {
                if let Some(sdk) = match_rust_sdk_crate(ident) {
                    self.record_sdk(sdk);
                }
                self.path_buf.push_str(ident);
            }
            ImportState::JsImport if is_js_stmt_keyword(ident) => self.state = ImportState::Idle,
            _ => {}
        }
    }

    fn handle_py_ident(&mut self, ident: &str) {
        if self.state == ImportState::PyFrom {
            if ident == "import" {
                self.flush_path();
                self.state = ImportState::Idle;
            } else {
                self.push_dotted_segment(ident);
            }
            return;
        }
        if ident == "as" {
            self.flush_path();
            return;
        }
        if !self.after_member_sep && !self.path_buf.is_empty() {
            self.flush_path();
        }
        self.push_dotted_segment(ident);
    }

    fn handle_cstyle_ident(&mut self, ident: &str) {
        if self.path_buf.is_empty() && matches!(ident, "static" | "global") {
            return;
        }
        if !self.after_member_sep && !self.path_buf.is_empty() {
            self.flush_path();
            self.state = ImportState::Idle;
        } else {
            self.push_dotted_segment(ident);
        }
    }

    fn enter_import_keyword(&mut self, ident: &str) {
        match (self.cur.lang, ident) {
            (ScanLang::JsTs, "import") => self.state = ImportState::JsImport,
            (ScanLang::Go, "import") => self.state = ImportState::GoSingle,
            (ScanLang::Python, "import") => {
                self.path_buf.clear();
                self.state = ImportState::PyImport;
            }
            (ScanLang::Python, "from") => {
                self.path_buf.clear();
                self.state = ImportState::PyFrom;
            }
            (ScanLang::CStyle, "import" | "using") => {
                self.path_buf.clear();
                self.state = ImportState::CStyleDirective;
            }
            (ScanLang::Rust, "use") => {
                self.path_buf.clear();
                self.state = ImportState::RustUse;
            }
            _ => {}
        }
    }

    fn consume_punct(&mut self, b: u8) {
        match b {
            b'.' => {
                self.after_member_sep = true;
                self.cur.pos += 1;
            }
            b':' if self.cur.peek(1) == Some(b':') => {
                self.after_member_sep = true;
                self.cur.pos += 2;
            }
            b'(' => {
                self.paren_depth += 1;
                self.handle_open_paren();
                self.cur.pos += 1;
            }
            b')' => {
                self.handle_close_paren();
                self.paren_depth = self.paren_depth.saturating_sub(1);
                self.cur.pos += 1;
            }
            b';' => {
                self.flush_path();
                if !matches!(self.state, ImportState::GoBlock(_)) {
                    self.state = ImportState::Idle;
                }
                self.after_member_sep = false;
                self.last_ident = None;
                self.cur.pos += 1;
            }
            b',' if self.state == ImportState::PyImport => {
                self.flush_path();
                self.after_member_sep = false;
                self.cur.pos += 1;
            }
            b'=' if self.state == ImportState::CStyleDirective => {
                self.path_buf.clear();
                self.after_member_sep = false;
                self.cur.pos += 1;
            }
            b'{' | b'}' if self.state == ImportState::CStyleDirective => {
                self.flush_path();
                self.state = ImportState::Idle;
                self.cur.pos += 1;
            }
            _ => {
                self.after_member_sep = false;
                self.last_ident = None;
                self.cur.pos += 1;
            }
        }
    }

    fn handle_open_paren(&mut self) {
        if self.state == ImportState::GoSingle {
            self.state = ImportState::GoBlock(self.paren_depth);
        } else if self.state == ImportState::CStyleDirective {
            self.path_buf.clear();
            self.state = ImportState::Idle;
        } else if self.cur.lang == ScanLang::JsTs
            && self
                .last_ident
                .clone()
                .is_some_and(|r| matches!(&self.cur.src[r], "require" | "import"))
        {
            self.state = ImportState::JsCallArg(self.paren_depth);
        }
        self.after_member_sep = false;
        self.last_ident = None;
    }

    fn handle_close_paren(&mut self) {
        if matches!(
            self.state,
            ImportState::GoBlock(d) | ImportState::JsCallArg(d) if d == self.paren_depth
        ) {
            self.state = ImportState::Idle;
        }
        self.after_member_sep = false;
        self.last_ident = None;
    }

    fn handle_newline(&mut self) {
        match self.state {
            ImportState::PyImport | ImportState::PyFrom if self.paren_depth == 0 => {
                self.flush_path();
                self.state = ImportState::Idle;
            }
            ImportState::GoSingle => self.state = ImportState::Idle,
            ImportState::CStyleDirective if !self.path_buf.is_empty() && !self.after_member_sep => {
                self.flush_path();
                self.state = ImportState::Idle;
            }
            _ => {}
        }
    }

    fn push_dotted_segment(&mut self, ident: &str) {
        if !self.path_buf.is_empty() {
            self.path_buf.push('.');
        }
        if self.path_buf.len() < 128 {
            self.path_buf.push_str(ident);
        }
    }

    fn flush_path(&mut self) {
        if self.path_buf.is_empty() {
            return;
        }
        if let Some(sdk) = match_dotted_sdk_path(&self.path_buf) {
            self.record_sdk(sdk);
        }
        self.path_buf.clear();
    }

    fn check_string_specifier(&mut self, range: Range<usize>) {
        match self.state {
            ImportState::JsImport | ImportState::JsCallArg(_) => {
                if let Some(sdk) = match_string_sdk_specifier(&self.cur.src[range]) {
                    self.record_sdk(sdk);
                }
                if self.state == ImportState::JsImport {
                    self.state = ImportState::Idle;
                }
            }
            ImportState::GoSingle | ImportState::GoBlock(_) => {
                if let Some(sdk) = match_string_sdk_specifier(&self.cur.src[range]) {
                    self.record_sdk(sdk);
                }
            }
            _ => {}
        }
    }

    fn record_sdk(&mut self, sdk: &str) {
        if self.matches.len() < MAX_SDKS_PER_FILE {
            self.matches.insert(sdk.to_string());
        }
    }
}

fn match_string_sdk_specifier(spec: &str) -> Option<&'static str> {
    let s = spec.trim();
    if s == "aws-sdk" || s.starts_with("aws-sdk/") {
        return Some("aws-sdk");
    }
    if s.starts_with("@aws-sdk/") {
        return Some("@aws-sdk/");
    }
    if s.starts_with("@google-cloud/") {
        return Some("@google-cloud/");
    }
    if s == "github.com/aws/aws-sdk-go"
        || s.starts_with("github.com/aws/aws-sdk-go/")
        || s == "github.com/aws/aws-sdk-go-v2"
        || s.starts_with("github.com/aws/aws-sdk-go-v2/")
    {
        return Some("github.com/aws/aws-sdk-go");
    }
    None
}

fn match_dotted_sdk_path(path: &str) -> Option<&'static str> {
    const PREFIXES: &[&str] = &[
        "boto3",
        "botocore",
        "google.cloud",
        "com.amazonaws",
        "software.amazon.awssdk",
        "Azure.Storage",
        "Azure.Messaging",
    ];
    PREFIXES
        .iter()
        .copied()
        .find(|prefix| dotted_prefix_match(path, prefix))
}

fn dotted_prefix_match(path: &str, prefix: &str) -> bool {
    path == prefix
        || (path.len() > prefix.len()
            && path.starts_with(prefix)
            && path.as_bytes()[prefix.len()] == b'.')
}

fn is_js_stmt_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "const" | "let" | "var" | "function" | "class" | "return"
    )
}

fn match_rust_sdk_crate(ident: &str) -> Option<&'static str> {
    if ident.starts_with("aws_sdk_") {
        Some("aws-sdk")
    } else if ident.starts_with("google_cloud_") {
        Some("google.cloud")
    } else if ident.starts_with("azure_storage_") {
        Some("Azure.Storage")
    } else if ident.starts_with("azure_messaging_") {
        Some("Azure.Messaging")
    } else {
        None
    }
}
