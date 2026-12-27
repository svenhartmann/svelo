//! Single-pass linear source scanner for PII-in-logs and telemetry imports.
//!
//! Tracks comment and string states across lines without regex backtracking.
//! All scans run in strict `O(bytes)` time with bounded per-call memory.

use std::collections::HashSet;
use std::ops::Range;

const MAX_CALL_NESTING: usize = 16;
const MAX_MATCHED_PER_CALL: usize = 8;
const MAX_RAW_HASHES: usize = 16;

/// Supported source language families for comment/string lexing.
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
            "java" | "kt" | "kts" | "scala" | "cs" | "c" | "cc" | "cpp" | "h" | "hpp" | "php"
            | "swift" => Some(Self::CStyle),
            _ => None,
        }
    }
}

/// One detected sensitive-identifier reference inside a recognized log call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PiiMatch {
    pub sink: String,
    pub line: usize,
    pub col: usize,
    pub identifiers: Vec<String>,
}

/// Output of scanning one source file.
#[derive(Debug, Default)]
pub(crate) struct FileScanResult {
    pub pii_matches: Vec<PiiMatch>,
    pub has_telemetry_import: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemberSep {
    Dot,
    DoubleColon,
}

struct ActiveLogCall {
    sink: String,
    line: usize,
    col: usize,
    start_depth: usize,
    matched: Vec<String>,
}

/// Low-level single-pass byte cursor tracking line/column positions across trivia and literals.
struct Cursor<'a> {
    src: &'a str,
    bytes: &'a [u8],
    lang: ScanLang,
    pos: usize,
    line: usize,
    line_start: usize,
}

impl<'a> Cursor<'a> {
    fn new(src: &'a str, lang: ScanLang) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            lang,
            pos: 0,
            line: 1,
            line_start: 0,
        }
    }

    fn peek(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn col(&self) -> usize {
        self.pos.saturating_sub(self.line_start) + 1
    }

    fn advance_newline(&mut self) {
        self.pos += 1;
        self.line += 1;
        self.line_start = self.pos;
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
            if b == b'\n' {
                self.advance_newline();
            } else if self.lang == ScanLang::Rust && b == b'/' && self.peek(1) == Some(b'*') {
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
            let cur = self.bytes[self.pos];
            if cur == b'\n' {
                self.advance_newline();
            } else if cur == b'"' && self.has_hashes(self.pos + 1, hashes) {
                self.pos += 1 + hashes;
                return true;
            } else {
                self.pos += 1;
            }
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
        let start = self.pos + 1;
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let cur = self.bytes[self.pos];
            if cur == b'\\' {
                self.advance_escape();
            } else if cur == b'"' {
                let range = start..self.pos;
                self.pos += 1;
                return Some(range);
            } else if cur == b'\n' {
                self.advance_newline();
            } else {
                self.pos += 1;
            }
        }
        None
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
        let start = self.pos + 1;
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let cur = self.bytes[self.pos];
            if cur == b'\\' {
                self.advance_escape();
            } else if cur == b'\'' {
                let range = start..self.pos;
                self.pos += 1;
                return Some(range);
            } else if cur == b'\n' {
                self.advance_newline();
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
                self.advance_escape();
            } else if cur == quote && self.peek(1) == Some(quote) && self.peek(2) == Some(quote) {
                self.pos += 3;
                return;
            } else if cur == b'\n' {
                self.advance_newline();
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
                self.advance_escape();
            } else if cur == b'`' {
                let range = start..self.pos;
                self.pos += 1;
                return Some(range);
            } else if cur == b'\n' {
                self.advance_newline();
            } else {
                self.pos += 1;
            }
        }
        None
    }

    fn advance_escape(&mut self) {
        self.pos += 1;
        if self.pos < self.bytes.len() {
            if self.bytes[self.pos] == b'\n' {
                self.advance_newline();
            } else {
                self.pos += 1;
            }
        }
    }

    fn has_hashes(&self, start: usize, count: usize) -> bool {
        self.bytes
            .get(start..start + count)
            .is_some_and(|slice| slice.iter().all(|b| *b == b'#'))
    }
}

struct ScanState<'a> {
    cur: Cursor<'a>,
    sensitive: &'a HashSet<String>,
    check_telemetry: bool,
    paren_depth: usize,
    prev_ident: Option<Range<usize>>,
    sep: Option<MemberSep>,
    last_ident: Option<Range<usize>>,
    saw_bang: bool,
    in_import: bool,
    import_paren_depth: Option<usize>,
    active_calls: Vec<ActiveLogCall>,
    scratch_lower: String,
    scratch_snake: String,
    result: FileScanResult,
}

/// Scan `src` in a single linear pass for log-call PII references and telemetry imports.
pub(crate) fn scan_source_file(
    src: &str,
    lang: ScanLang,
    sensitive: &HashSet<String>,
    check_telemetry: bool,
) -> FileScanResult {
    let mut state = ScanState {
        cur: Cursor::new(src, lang),
        sensitive,
        check_telemetry,
        paren_depth: 0,
        prev_ident: None,
        sep: None,
        last_ident: None,
        saw_bang: false,
        in_import: false,
        import_paren_depth: None,
        active_calls: Vec::new(),
        scratch_lower: String::new(),
        scratch_snake: String::new(),
        result: FileScanResult::default(),
    };
    state.run();
    state.result
}

impl<'a> ScanState<'a> {
    fn run(&mut self) {
        while self.cur.pos < self.cur.bytes.len() {
            let b = self.cur.bytes[self.cur.pos];
            if self.try_skip_trivia(b) || self.try_skip_string(b) {
                continue;
            }
            if is_ident_start(b) {
                self.consume_ident();
                continue;
            }
            self.consume_punct(b);
        }
        self.flush_unclosed_calls();
    }

    fn try_skip_trivia(&mut self, b: u8) -> bool {
        if b == b'\n' {
            self.cur.advance_newline();
            if self.import_paren_depth.is_none() {
                self.in_import = false;
            }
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

    fn try_skip_string(&mut self, b: u8) -> bool {
        if self.cur.lang == ScanLang::Rust && self.cur.try_skip_rust_raw_string(b) {
            self.reset_member_chain();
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
            self.check_import_string(range);
        }
        self.reset_member_chain();
        true
    }

    fn consume_ident(&mut self) {
        let start = self.cur.pos;
        self.cur.pos += 1;
        while self.cur.pos < self.cur.bytes.len() && is_ident_cont(self.cur.bytes[self.cur.pos]) {
            self.cur.pos += 1;
        }
        let range = start..self.cur.pos;
        let ident = &self.cur.src[range.clone()];

        if self.check_telemetry && !self.result.has_telemetry_import {
            self.check_import_ident(ident);
        }
        if !self.active_calls.is_empty() {
            self.record_if_sensitive(ident);
        }
        if self.sep.is_some() && self.last_ident.is_none() {
            self.last_ident = Some(range);
        } else {
            self.prev_ident = None;
            self.sep = None;
            self.last_ident = Some(range);
        }
        self.saw_bang = false;
    }

    fn consume_punct(&mut self, b: u8) {
        match b {
            b'.' => self.promote_separator(MemberSep::Dot, 1),
            b':' if self.cur.peek(1) == Some(b':') => {
                self.promote_separator(MemberSep::DoubleColon, 2);
            }
            b'!' if self.cur.lang == ScanLang::Rust => {
                self.saw_bang = true;
                self.cur.pos += 1;
            }
            b'(' => self.handle_open_paren(),
            b')' => self.handle_close_paren(),
            b';' => {
                if self.import_paren_depth.is_none() {
                    self.in_import = false;
                }
                self.reset_member_chain();
                self.cur.pos += 1;
            }
            _ => {
                self.reset_member_chain();
                self.cur.pos += 1;
            }
        }
    }

    fn promote_separator(&mut self, sep: MemberSep, width: usize) {
        if let Some(last) = self.last_ident.take() {
            self.prev_ident = Some(last);
            self.sep = Some(sep);
        } else {
            self.reset_member_chain();
        }
        self.saw_bang = false;
        self.cur.pos += width;
    }

    fn handle_open_paren(&mut self) {
        self.paren_depth += 1;
        if self.in_import && self.cur.lang == ScanLang::Go && self.import_paren_depth.is_none() {
            self.import_paren_depth = Some(self.paren_depth);
        }
        if self.active_calls.len() < MAX_CALL_NESTING
            && let Some(sink) = self.match_active_log_sink()
        {
            self.active_calls.push(ActiveLogCall {
                sink,
                line: self.cur.line,
                col: self.cur.col(),
                start_depth: self.paren_depth,
                matched: Vec::new(),
            });
        }
        self.reset_member_chain();
        self.cur.pos += 1;
    }

    fn handle_close_paren(&mut self) {
        if self.import_paren_depth == Some(self.paren_depth) {
            self.import_paren_depth = None;
            self.in_import = false;
        }
        if self
            .active_calls
            .last()
            .is_some_and(|c| c.start_depth == self.paren_depth)
            && let Some(call) = self.active_calls.pop()
            && !call.matched.is_empty()
        {
            self.result.pii_matches.push(PiiMatch {
                sink: call.sink,
                line: call.line,
                col: call.col,
                identifiers: call.matched,
            });
        }
        self.paren_depth = self.paren_depth.saturating_sub(1);
        self.reset_member_chain();
        self.cur.pos += 1;
    }

    fn flush_unclosed_calls(&mut self) {
        for call in self.active_calls.drain(..) {
            if !call.matched.is_empty() {
                self.result.pii_matches.push(PiiMatch {
                    sink: call.sink,
                    line: call.line,
                    col: call.col,
                    identifiers: call.matched,
                });
            }
        }
    }

    fn match_active_log_sink(&self) -> Option<String> {
        let prev = &self.cur.src[self.prev_ident.clone()?];
        let sep = self.sep?;
        let method = &self.cur.src[self.last_ident.clone()?];
        match_log_sink(prev, sep, method, self.saw_bang)
    }

    fn record_if_sensitive(&mut self, ident: &str) {
        let Some(matched) = self.lookup_sensitive(ident) else {
            return;
        };
        if let Some(call) = self.active_calls.last_mut()
            && call.matched.len() < MAX_MATCHED_PER_CALL
            && !call.matched.iter().any(|existing| existing == &matched)
        {
            call.matched.push(matched);
        }
    }

    fn lookup_sensitive(&mut self, ident: &str) -> Option<String> {
        if !ident.bytes().any(|b| b.is_ascii_uppercase()) {
            return self.sensitive.contains(ident).then(|| ident.to_string());
        }
        self.scratch_lower.clear();
        self.scratch_lower.push_str(ident);
        self.scratch_lower.make_ascii_lowercase();
        if self.sensitive.contains(&self.scratch_lower) {
            return Some(self.scratch_lower.clone());
        }
        camel_to_snake(ident, &mut self.scratch_snake);
        if self.sensitive.contains(&self.scratch_snake) {
            return Some(self.scratch_snake.clone());
        }
        None
    }

    fn check_import_ident(&mut self, ident: &str) {
        if matches!(ident, "use" | "import" | "from" | "using" | "require") {
            self.in_import = true;
            return;
        }
        if self.in_import && is_telemetry_import_ident(ident) {
            self.result.has_telemetry_import = true;
        }
    }

    fn check_import_string(&mut self, range: Range<usize>) {
        if !self.check_telemetry || self.result.has_telemetry_import || !self.in_import {
            return;
        }
        if is_telemetry_import_str(&self.cur.src[range]) {
            self.result.has_telemetry_import = true;
        }
    }

    fn reset_member_chain(&mut self) {
        self.prev_ident = None;
        self.sep = None;
        self.last_ident = None;
        self.saw_bang = false;
    }
}

fn match_log_sink(prev: &str, sep: MemberSep, method: &str, bang: bool) -> Option<String> {
    let lower_method = method.to_ascii_lowercase();
    match sep {
        MemberSep::DoubleColon => {
            let is_ns = matches!(prev, "log" | "tracing");
            let is_lvl = matches!(
                lower_method.as_str(),
                "trace" | "debug" | "info" | "warn" | "error" | "log" | "event"
            );
            if is_ns && is_lvl {
                let suffix = if bang { "!" } else { "" };
                return Some(format!("{prev}::{method}{suffix}"));
            }
            None
        }
        MemberSep::Dot => {
            if prev == "console"
                && matches!(
                    lower_method.as_str(),
                    "log" | "warn" | "error" | "info" | "debug" | "trace"
                )
            {
                return Some(format!("{prev}.{method}"));
            }
            let is_logger = matches!(prev, "logger" | "logging" | "slog" | "Log");
            let is_method = matches!(
                lower_method.as_str(),
                "trace"
                    | "debug"
                    | "info"
                    | "warn"
                    | "warning"
                    | "error"
                    | "fatal"
                    | "critical"
                    | "exception"
                    | "log"
                    | "print"
                    | "printf"
                    | "println"
            );
            (is_logger && is_method).then(|| format!("{prev}.{method}"))
        }
    }
}

fn camel_to_snake(ident: &str, out: &mut String) {
    out.clear();
    let mut prev_lower = false;
    for b in ident.bytes() {
        if b.is_ascii_uppercase() {
            if prev_lower {
                out.push('_');
            }
            out.push(b.to_ascii_lowercase() as char);
            prev_lower = false;
        } else {
            out.push(b as char);
            prev_lower = b.is_ascii_lowercase() || b.is_ascii_digit();
        }
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_telemetry_import_ident(ident: &str) -> bool {
    let lower = ident.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "tracing"
            | "tracing_subscriber"
            | "tracing_opentelemetry"
            | "opentelemetry"
            | "prometheus"
            | "prometheus_client"
            | "micrometer"
            | "metrics"
            | "opentracing"
            | "ddtrace"
            | "jaeger"
            | "zipkin"
            | "sentry_sdk"
    )
}

fn is_telemetry_import_str(content: &str) -> bool {
    let lower = content.to_ascii_lowercase();
    [
        "opentelemetry",
        "prometheus",
        "prom-client",
        "micrometer",
        "opentracing",
        "dd-trace",
        "jaeger",
        "zipkin",
        "@sentry/",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}
