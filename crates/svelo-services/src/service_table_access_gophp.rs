//! SQL string literals in Go and PHP (ADR 0012, ticket 20), read like the script languages
//! ([`super::access_script`]): the shared lexers mask the file (`lang_ts_decl::mask` for
//! Go, whose strings and backtick raw strings it blanks, `lang_php::mask` for PHP), the
//! literals are found between the remaining quotes, and [`super::access_api::walk`]
//! decides by the call a literal sits in.
use super::access::{Accesses, Reader};
use super::access_api::{
    Api, Bare, Esc, Frame, Lang, Lit, Positions, Text, infix, quoted, unescape, walk,
};
use super::sql_ddl::{Dialect, Note};
use svelo_flow_common::{lang_php, lang_ts_decl};

const GO_SQL: &[&str] = &[
    "\ndatabase/sql",
    "\ngithub.com/jmoiron/sqlx",
    "\ngithub.com/jackc/pgx",
];
const GO_ALL: &[&str] = &[
    "\ndatabase/sql",
    "\ngithub.com/jmoiron/sqlx",
    "\ngithub.com/jackc/pgx",
    "\ngorm.io/gorm",
];
const SQLX: &[&str] = &["\ngithub.com/jmoiron/sqlx"];
/// The `…Context` forms and pgx take the SQL after the context (argument 2 or 3).
const GO: Api = Api {
    raw: &[
        "NamedExec",
        "NamedExecContext",
        "NamedQuery",
        "NamedQueryContext",
        "MustExec",
        "MustExecContext",
        "Queryx",
        "QueryxContext",
        "QueryRowx",
        "QueryRowxContext",
        "Preparex",
        "PreparexContext",
    ],
    param: &[],
    weak: &[
        ("Query", GO_SQL),
        ("QueryContext", GO_SQL),
        ("QueryRow", GO_SQL),
        ("QueryRowContext", GO_SQL),
        ("Prepare", GO_SQL),
        ("PrepareContext", GO_SQL),
        ("Exec", GO_ALL),
        ("ExecContext", GO_ALL),
        ("Get", SQLX),
        ("GetContext", SQLX),
        ("Select", SQLX),
        ("SelectContext", SQLX),
        ("Raw", &["\ngorm.io/gorm"]),
    ],
    skip: &[],
    commands: &[],
    annotations: &[],
    formats: &[],
    labels: &[],
    command_text: false,
    typed: false,
    named_eq: false,
};
/// `fmt.Sprintf(…)` as the argument of an SQL call builds the statement at run time.
const GO_BARE: &[Bare] = &[Bare {
    name: "Sprintf",
    frame: Frame::Built,
    imports: &[],
}];

const PDO: &[&str] = &["PDO", "mysqli", "wpdb"];
const LARAVEL: &[&str] = &["Support\\Facades\\DB", "\\DB..", "use DB;"];
const PHP: Api = Api {
    raw: &[
        "executeQuery",
        "executeStatement",
        "fetchAllAssociative",
        "fetchAssociative",
        "fetchOne",
        "createNativeQuery",
        "get_results",
        "get_row",
        "get_var",
        "real_query",
        "multi_query",
    ],
    param: &[],
    weak: &[
        ("query", PDO),
        ("prepare", PDO),
        ("exec", &["PDO"]),
        ("select", LARAVEL),
        ("insert", LARAVEL),
        ("update", LARAVEL),
        ("delete", LARAVEL),
        ("statement", LARAVEL),
        ("unprepared", LARAVEL),
        ("raw", LARAVEL),
    ],
    skip: &["createQuery"],
    commands: &[],
    annotations: &[],
    formats: &[],
    labels: &[],
    command_text: false,
    typed: false,
    named_eq: false,
};
const PHP_BARE: &[Bare] = &[
    Bare {
        name: "pg_query",
        frame: Frame::Raw,
        imports: &[],
    },
    Bare {
        name: "pg_query_params",
        frame: Frame::Raw,
        imports: &[],
    },
    Bare {
        name: "pg_prepare",
        frame: Frame::Raw,
        imports: &[],
    },
    Bare {
        name: "mysqli_query",
        frame: Frame::Raw,
        imports: &[],
    },
    Bare {
        name: "mysqli_real_query",
        frame: Frame::Raw,
        imports: &[],
    },
    Bare {
        name: "mysqli_multi_query",
        frame: Frame::Raw,
        imports: &[],
    },
    Bare {
        name: "mysqli_prepare",
        frame: Frame::Raw,
        imports: &[],
    },
    Bare {
        name: "sprintf",
        frame: Frame::Built,
        imports: &[],
    },
];

/// The accesses and diagnostics of the string literals of one Go or PHP file.
pub(super) fn read(
    file: &str,
    text: &str,
    dialect: Dialect,
    found: &mut Accesses,
    notes: &mut Vec<(String, Note)>,
) {
    let mut reader = Reader::new(file, dialect, found, notes);
    if file.ends_with(".go") {
        let masked = go_view(lang_ts_decl::mask_go(text));
        let gate = format!("\n{}\n", modules_go(text, &masked).join("\n"));
        let pos = Positions::new(&GO, &gate).extended(GO_BARE, &gate, true);
        walk(&Go, text, masked.as_bytes(), pos, &mut reader);
    } else {
        let masked = php_view(lang_php::mask(text));
        let pos = Positions::new(&PHP, &masked).extended(PHP_BARE, &masked, true);
        walk(&Php, text, masked.as_bytes(), pos, &mut reader);
    }
}

/// The masked Go file with `x := "…"` as `x  = "…"` and `var q string = …` as `var q        = …`
/// (same length), so that the shared name positions see an assignment of `q`.
fn go_view(masked: String) -> String {
    let mut b = masked.into_bytes();
    for i in 0..b.len().saturating_sub(1) {
        if b[i] == b':' && b[i + 1] == b'=' {
            b[i] = b' ';
        }
    }
    let at: Vec<usize> = (b.windows(6))
        .enumerate()
        .filter(|(i, w)| {
            *w == b"string"
                && b.get(i + 6..).is_some_and(|r| {
                    r.trim_ascii_start().starts_with(b"=")
                        && !r.trim_ascii_start().starts_with(b"==")
                })
        })
        .map(|(i, _)| i)
        .collect();
    for i in at {
        b[i..i + 6].fill(b' ');
    }
    String::from_utf8(b).unwrap_or_default()
}

/// The masked PHP file with `$x` as ` x`, `->` and `::` as `..` (same length): the name
/// positions of the shared reader know identifiers and dots, not sigils.
fn php_view(masked: String) -> String {
    let mut b = masked.into_bytes();
    for i in 0..b.len() {
        match (b[i], b.get(i + 1)) {
            (b'$', _) => b[i] = b' ',
            (b'-', Some(b'>')) | (b':', Some(b':')) => {
                b[i] = b'.';
                b[i + 1] = b'.';
            }
            _ => {}
        }
    }
    String::from_utf8(b).unwrap_or_default()
}

/// The quoted import paths of `import "p"`, `import alias "p"` and `import ( … )`.
fn modules_go(raw: &str, masked: &str) -> Vec<String> {
    let b = masked.as_bytes();
    let mut out = Vec::new();
    let mut resume = 0;
    for (at, _) in masked.match_indices("import") {
        let after = at + 6;
        if at < resume {
            continue;
        }
        if at > 0 && (b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_')
            || b.get(after).is_some_and(|c| c.is_ascii_alphanumeric())
        {
            continue;
        }
        let rest = &b[after..];
        let skip = rest.iter().take_while(|c| c.is_ascii_whitespace()).count();
        let block = rest.get(skip) == Some(&b'(');
        let end = if block {
            rest.iter()
                .position(|&c| c == b')')
                .map_or(b.len(), |p| after + p)
        } else {
            after + rest.iter().position(|&c| c == b'\n').unwrap_or(rest.len())
        };
        resume = end;
        let mut i = after;
        while i < end {
            let q = b[i];
            if matches!(q, b'"' | b'`')
                && let Some(n) = b[i + 1..end].iter().position(|&c| c == q)
            {
                out.extend(raw.get(i + 1..i + 1 + n).map(str::to_owned));
                i += n + 1;
            }
            i += 1;
        }
    }
    out
}

/// Go: `"…"` with escapes and `` `…` `` raw strings.
struct Go;

impl Lang for Go {
    fn literal(&self, b: &[u8], i: usize) -> Option<Lit> {
        quoted(b, i, b"`", false)
    }

    fn text(&self, raw: &str, b: &[u8], lit: Lit) -> Text {
        let content = raw.get(lit.from..lit.to).unwrap_or("");
        let esc = if b[lit.start] == b'`' {
            Esc::None
        } else {
            Esc::Common
        };
        Text {
            s: unescape(content, esc),
            built: infix(b, lit, b'+', false) || infix(b, lit, b'+', true),
        }
    }
}

/// PHP: `'…'`, `"…"`, heredoc and nowdoc; `$name` and `{$…}` in the interpolating forms
/// make the text run-time built.
struct Php;

impl Php {
    /// `<<<ID`, `<<<"ID"` or `<<<'ID'` up to the line that starts with `ID`.
    fn heredoc(b: &[u8], i: usize) -> Option<Lit> {
        let mut k = i + 3;
        while matches!(b.get(k), Some(b' ' | b'\t')) {
            k += 1;
        }
        k += usize::from(matches!(b.get(k), Some(b'\'' | b'"')));
        let id_len = b
            .get(k..)?
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
            .count();
        let id = b
            .get(k..k + id_len)
            .filter(|id| !id.is_empty() && !id[0].is_ascii_digit())?;
        let from = k + id_len + b[k + id_len..].iter().position(|&c| c == b'\n')? + 1;
        let mut line = from;
        while line < b.len() {
            let word = line
                + b[line..]
                    .iter()
                    .take_while(|c| matches!(c, b' ' | b'\t'))
                    .count();
            let rest = &b[word..];
            if rest.starts_with(id)
                && !rest
                    .get(id.len())
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
            {
                return Some(Lit {
                    start: i,
                    from,
                    to: line,
                    end: word + id.len(),
                });
            }
            line += b[line..]
                .iter()
                .position(|&c| c == b'\n')
                .map_or(b.len(), |p| p + 1);
        }
        None
    }
}

impl Lang for Php {
    fn literal(&self, b: &[u8], i: usize) -> Option<Lit> {
        if b[i..].starts_with(b"<<<") {
            Self::heredoc(b, i)
        } else {
            quoted(b, i, b"'\"", false).filter(|_| b[i] != b'`')
        }
    }

    fn text(&self, raw: &str, b: &[u8], lit: Lit) -> Text {
        let content = raw.get(lit.from..lit.to).unwrap_or("");
        let nowdoc = b[lit.start] == b'<' && raw[lit.start..lit.from].contains('\'');
        let (esc, plain) = match b[lit.start] {
            b'\'' => (Esc::Single, true),
            _ if nowdoc => (Esc::None, true),
            _ => (Esc::Common, false),
        };
        Text {
            s: unescape(content, esc),
            built: !plain && interpolates(content)
                || infix(b, lit, b'.', false)
                || infix(b, lit, b'.', true),
        }
    }
}

/// `$name`, `${…}` or `{$…}` in the content of a double-quoted string or heredoc; `\$` is text.
fn interpolates(content: &str) -> bool {
    let b = content.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match (b[i], b.get(i + 1)) {
            (b'\\', _) => i += 1,
            (b'$', Some(c)) if c.is_ascii_alphabetic() || *c == b'_' || *c == b'{' => return true,
            _ => {}
        }
        i += 1;
    }
    false
}
