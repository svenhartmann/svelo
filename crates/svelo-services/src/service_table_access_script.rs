//! SQL string literals in Python and TypeScript/JavaScript (ADR 0012, ticket 20). The file
//! is masked by the shared lexers (`lang_python::mask`, `lang_ts_decl::mask`: comments and
//! literal contents blanked, same offsets), the literals are found between the remaining
//! quotes, and [`super::access_api::walk`] decides by the call a literal sits in.
use super::access::{Accesses, Reader};
use super::access_api::{
    Api, Bare, Esc, Frame, Lang, Lead, Lit, Positions, Text, followed_by, infix, quoted, unescape,
    walk,
};
use super::sql_ddl::{Dialect, Note};
use svelo_flow_common::{lang_python, lang_ts_decl};

/// Import prefixes (module names after a line break) of the Python database families.
const PY_DRIVERS: &[&str] = &[
    "\nsqlite3",
    "\npsycopg",
    "\npymysql",
    "\nMySQLdb",
    "\nmysql.connector",
    "\npyodbc",
    "\noracledb",
    "\naiosqlite",
    "\ndatabases\n",
    "\nasyncpg",
    "\nsqlalchemy",
    "\ndjango.db",
];
const PYTHON: Api = Api {
    raw: &["executescript", "exec_driver_sql"],
    param: &[],
    weak: &[
        ("execute", PY_DRIVERS),
        ("executemany", PY_DRIVERS),
        ("fetch", &["\nasyncpg"]),
        ("fetchrow", &["\nasyncpg"]),
        ("fetchval", &["\nasyncpg"]),
        ("raw", &["\ndjango.db"]),
    ],
    skip: &[],
    commands: &[],
    annotations: &[],
    formats: &[],
    labels: &["sql", "query", "operation", "text", "raw_query"],
    command_text: false,
    typed: true,
    named_eq: true,
};
const PY_BARE: &[Bare] = &[
    Bare {
        name: "text",
        frame: Frame::Weak,
        imports: &["\nsqlalchemy"],
    },
    Bare {
        name: "read_sql",
        frame: Frame::Raw,
        imports: &[],
    },
    Bare {
        name: "read_sql_query",
        frame: Frame::Raw,
        imports: &[],
    },
    Bare {
        name: "RawSQL",
        frame: Frame::Raw,
        imports: &[],
    },
];

const TS: Api = Api {
    raw: &["_queryRawUnsafe", "_executeRawUnsafe"],
    param: &[],
    weak: &[
        ("query", &["\npg\n", "\nmysql2", "\ntypeorm", "\nsequelize"]),
        ("execute", &["\nmysql2"]),
        ("prepare", &["\nbetter-sqlite3", "\nsqlite3\n"]),
        ("exec", &["\nbetter-sqlite3", "\nsqlite3\n"]),
        ("run", &["\nsqlite3\n"]),
        ("all", &["\nsqlite3\n"]),
        ("get", &["\nsqlite3\n"]),
        ("each", &["\nsqlite3\n"]),
        ("raw", &["\nknex"]),
        ("unsafe", &["\npostgres\n"]),
    ],
    skip: &[],
    commands: &[],
    annotations: &[],
    formats: &[],
    labels: &[],
    command_text: false,
    typed: true,
    named_eq: false,
};
/// Tag functions whose template is an SQL statement and whose holes are parameters, with
/// the imports of the generic ones (`sql`).
const TAGS: &[(&str, &[&str])] = &[
    (
        "sql",
        &[
            "\npostgres\n",
            "\n@neondatabase/serverless",
            "\n@prisma/client",
        ],
    ),
    ("_queryRaw", &[]),
    ("_executeRaw", &[]),
];

/// The accesses and diagnostics of the string literals of one Python or TypeScript file.
pub(super) fn read(
    file: &str,
    text: &str,
    dialect: Dialect,
    found: &mut Accesses,
    notes: &mut Vec<(String, Note)>,
) {
    let mut reader = Reader::new(file, dialect, found, notes);
    if file.ends_with(".py") {
        let masked = py_view(lang_python::mask(text));
        let gate = gate(modules_py(&masked));
        let pos = Positions::new(&PYTHON, &gate).extended(PY_BARE, &gate, false);
        walk(&Py, text, masked.as_bytes(), pos, &mut reader);
    } else {
        // `$` is no word byte for the name positions: `prisma.$queryRawUnsafe` is `_queryRawUnsafe`.
        let masked = lang_ts_decl::mask(text, false).replace('$', "_");
        let gate = gate(modules_ts(text, &masked));
        let tags = (TAGS.iter())
            .filter(|(_, m)| m.is_empty() || m.iter().any(|p| gate.contains(p)))
            .map(|(n, _)| *n)
            .collect();
        let pos = Positions::new(&TS, &gate);
        walk(&Ts { tags }, text, masked.as_bytes(), pos, &mut reader);
    }
}

/// The masked Python file with the `:` that ends a line (`class K:`, `def f():`) blanked, so
/// that the first assignment of a block is no `name: Type = …` annotation of the line above.
fn py_view(masked: String) -> String {
    let mut b = masked.into_bytes();
    for i in 0..b.len() {
        let rest = &b[i + 1..];
        if b[i] == b':'
            && rest
                .iter()
                .find(|c| !matches!(c, b' ' | b'\t' | b'\r'))
                .is_none_or(|&c| c == b'\n')
        {
            b[i] = b' ';
        }
    }
    String::from_utf8(b).unwrap_or_default()
}

/// The imported modules as lines, for the prefixes of the import gates.
fn gate(modules: Vec<String>) -> String {
    format!("\n{}\n", modules.join("\n"))
}

/// `import a.b as c, d` and `from a.b import x`: the modules (first word, lines of the masked file).
fn modules_py(masked: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in masked.lines() {
        let line = line.trim_start();
        let list = match (line.strip_prefix("import "), line.strip_prefix("from ")) {
            (Some(list), _) => list.split(',').collect(),
            (_, Some(from)) => vec![from],
            _ => continue,
        };
        out.extend(
            list.iter()
                .filter_map(|m| m.split_whitespace().next())
                .map(str::to_owned),
        );
    }
    out
}

/// `from "m"`, `import "m"`, `require("m")` and `import("m")`: the quoted module names.
/// Type-only imports count: they are file-level evidence of the library.
fn modules_ts(raw: &str, masked: &str) -> Vec<String> {
    let b = masked.as_bytes();
    let mut out = Vec::new();
    for kw in ["from", "require", "import"] {
        for (at, _) in masked.match_indices(kw) {
            let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
            let after = at + kw.len();
            if at > 0 && word(b[at - 1]) || b.get(after).is_some_and(|&c| word(c)) {
                continue;
            }
            let rest = &b[after..];
            let skip = rest
                .iter()
                .take_while(|c| c.is_ascii_whitespace() || **c == b'(')
                .count();
            let open = after + skip;
            if !matches!(b.get(open), Some(b'\'' | b'"')) {
                continue;
            }
            let Some(close) = b[open + 1..]
                .iter()
                .position(|&c| c == b[open] || c == b'\n')
            else {
                continue;
            };
            if let Some(m) = raw
                .get(open + 1..open + 1 + close)
                .filter(|_| b[open + 1 + close] == b[open])
            {
                out.push(m.to_owned());
            }
        }
    }
    out
}

/// Python: `'…'`, `"…"`, `'''…'''`, prefixes `r b u f`, adjacent literals as one.
struct Py;

impl Py {
    /// The prefix letters before the quote at `i`: where the literal starts.
    fn prefix(b: &[u8], i: usize) -> usize {
        let n = (b[..i].iter().rev())
            .take(3)
            .take_while(|c| matches!(c.to_ascii_lowercase(), b'r' | b'b' | b'u' | b'f'))
            .count();
        let start = i - n.min(2);
        let glued = start > 0 && (b[start - 1].is_ascii_alphanumeric() || b[start - 1] == b'_');
        if n == 0 || n > 2 || glued { i } else { start }
    }

    /// The literal that follows at `from` after blanks and line breaks (implicit concatenation).
    fn piece(b: &[u8], from: usize) -> Option<(usize, Lit)> {
        let at = from
            + b.get(from..)?
                .iter()
                .take_while(|c| c.is_ascii_whitespace())
                .count();
        let letters = b
            .get(at..)?
            .iter()
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        let quote = at + letters;
        let lit = quoted(b, quote, b"", true)?;
        let start = Self::prefix(b, quote);
        (letters <= 2 && start == at).then_some((at, Lit { start, ..lit }))
    }
}

impl Lang for Py {
    fn literal(&self, b: &[u8], i: usize) -> Option<Lit> {
        let first = quoted(b, i, b"", true).filter(|l| l.to <= b.len())?;
        let mut lit = Lit {
            start: Self::prefix(b, i),
            ..first
        };
        while let Some((_, next)) = Self::piece(b, lit.end) {
            lit.end = next.end;
        }
        Some(lit)
    }

    /// Black wraps a long constant: `Q = (\n    "SELECT …"\n)` is still the assignment of `Q`.
    fn lead(&self, pos: &Positions, _raw: &str, b: &[u8], lit: Lit) -> Lead {
        let paren = b[..lit.start]
            .iter()
            .rposition(|c| !c.is_ascii_whitespace());
        match paren {
            Some(p) if b[p] == b'(' && b[..p].trim_ascii_end().last() == Some(&b'=') => {
                pos.lead(b, p)
            }
            _ => pos.lead(b, lit.start),
        }
    }

    fn text(&self, raw: &str, b: &[u8], lit: Lit) -> Text {
        let mut text = Text {
            s: String::new(),
            built: false,
        };
        let mut at = lit.start;
        while let Some((_, piece)) = Self::piece(b, at).filter(|(_, p)| p.end <= lit.end) {
            let prefix = raw[piece.start..piece.from].to_ascii_lowercase();
            let content = raw.get(piece.from..piece.to).unwrap_or("");
            let body = if prefix.contains('f') {
                text.built |= fstring_hole(content);
                content.replace("{{", "{").replace("}}", "}")
            } else {
                content.to_owned()
            };
            let esc = if prefix.contains('r') {
                Esc::None
            } else {
                Esc::Common
            };
            text.s.push_str(&unescape(&body, esc));
            if text.s.len() > super::access::MAX_LITERAL_BYTES {
                break;
            }
            at = piece.end;
        }
        text.built |= infix(b, lit, b'+', false) || infix(b, lit, b'+', true);
        text.built |= infix(b, lit, b'%', false) || followed_by(b, lit, b".format");
        text
    }
}

/// A `{` of an f-string that is no doubled brace.
fn fstring_hole(content: &str) -> bool {
    let b = content.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match (b[i], b.get(i + 1)) {
            (b'{', Some(b'{')) | (b'}', Some(b'}')) => i += 1,
            (b'{', _) => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// TypeScript and JavaScript: `'…'`, `"…"` and template literals; tagged templates of
/// the SQL tag functions in this file carry their holes as parameters.
struct Ts {
    tags: Vec<&'static str>,
}

impl Lang for Ts {
    fn literal(&self, b: &[u8], i: usize) -> Option<Lit> {
        quoted(b, i, b"`", false)
    }

    fn text(&self, raw: &str, b: &[u8], lit: Lit) -> Text {
        let content = raw.get(lit.from..lit.to).unwrap_or("");
        let template = b[lit.start] == b'`';
        let s = if template {
            template_holes(content)
        } else {
            content.to_owned()
        };
        Text {
            s: unescape(&s, Esc::Common),
            built: infix(b, lit, b'+', false) || infix(b, lit, b'+', true),
        }
    }

    fn lead(&self, pos: &Positions, raw: &str, b: &[u8], lit: Lit) -> Lead {
        let tag = (b[lit.start] == b'`')
            .then(|| {
                let end = b[..lit.start].trim_ascii_end().len();
                let start = b[..end]
                    .iter()
                    .rposition(|c| !(c.is_ascii_alphanumeric() || *c == b'_'))
                    .map_or(0, |p| p + 1);
                std::str::from_utf8(&b[start..end]).unwrap_or("")
            })
            .filter(|t| self.tags.contains(t));
        let statement = raw
            .get(lit.from..lit.to)
            .is_some_and(super::access::starts_like_dml);
        match tag {
            Some(_) if statement => Lead::Direct(Frame::Param),
            _ => pos.lead(b, lit.start),
        }
    }
}

/// A template literal with each `${…}` hole as `\u{1}`; `\${` stays text.
fn template_holes(content: &str) -> String {
    let b = content.as_bytes();
    let mut out = String::with_capacity(content.len());
    let (mut i, mut kept) = (0, 0);
    while i < b.len() {
        match (b[i], b.get(i + 1)) {
            (b'\\', _) => i += 2,
            (b'$', Some(b'{')) => {
                out.push_str(&content[kept..i]);
                let mut depth = 0usize;
                let close = b[i + 1..].iter().take(4096).position(|&c| {
                    depth += usize::from(c == b'{');
                    depth -= usize::from(c == b'}' && depth > 0);
                    depth == 0
                });
                i += close.map_or(2, |c| c + 2);
                out.push('\u{1}');
                kept = i.min(b.len());
            }
            _ => i += 1,
        }
    }
    out.push_str(content.get(kept..).unwrap_or(""));
    out
}
