//! Oracle connect descriptors `(DESCRIPTION=(ADDRESS=...)(CONNECT_DATA=...))` and the
//! aliases of a project's `tnsnames.ora`. Only host, port and service name are kept;
//! every other key, credentials included, is dropped.

use std::{collections::BTreeMap, fs, path::Path};
use svelo_flow_common::support::Discovery;

/// Deepest parenthesis nesting read; real descriptors stay below five.
const MAX_DEPTH: usize = 8;
/// Largest `tnsnames.ora` read; bigger files are skipped, their aliases stay unknown.
const MAX_TNS_BYTES: u64 = 64 * 1024;

/// The raw values of a descriptor; the caller validates them.
#[derive(Default)]
pub(super) struct Leaves {
    pub hosts: Vec<String>,
    pub port: Option<u16>,
    pub name: Option<String>,
}

impl Leaves {
    fn add(&mut self, key: &str, value: &str) {
        match key.to_ascii_uppercase().as_str() {
            "HOST" => self.hosts.push(value.to_owned()),
            "PORT" => self.port = self.port.or(value.parse().ok()),
            "SERVICE_NAME" | "SID" => {
                self.name = self.name.take().or_else(|| Some(value.to_owned()))
            }
            _ => {}
        }
    }
}

fn skip_space(b: &[u8], mut i: usize) -> usize {
    while b.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    i
}

/// Reads one balanced `( ... )` group at the start of `s`; returns the end offset.
fn group(s: &str, leaves: &mut Leaves) -> Result<usize, &'static str> {
    let b = s.as_bytes();
    let (mut i, mut depth) = (skip_space(b, 0), 0usize);
    if b.get(i) != Some(&b'(') {
        return Err("Oracle connect descriptor is malformed");
    }
    loop {
        i = skip_space(b, i);
        match b.get(i) {
            Some(b'(') => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err("Oracle connect descriptor is nested too deeply");
                }
                let eq = s[i + 1..].find(['=', '(', ')']).map(|p| i + 1 + p);
                let Some(eq) = eq.filter(|&p| b[p] == b'=') else {
                    return Err("Oracle connect descriptor is malformed");
                };
                let key = s[i + 1..eq].trim();
                i = skip_space(b, eq + 1);
                if b.get(i) != Some(&b'(') {
                    let close = s[i..].find(['(', ')']).map(|p| i + p);
                    let Some(close) = close.filter(|&p| b[p] == b')') else {
                        return Err("Oracle connect descriptor is malformed");
                    };
                    leaves.add(key, s[i..close].trim());
                    (i, depth) = (close + 1, depth - 1);
                }
            }
            Some(b')') => (i, depth) = (i + 1, depth - 1),
            _ => return Err("Oracle connect descriptor is malformed or not closed"),
        }
        if depth == 0 {
            return Ok(i);
        }
    }
}

/// Host, port and service name of a connect descriptor; every host is listed.
pub(super) fn descriptor(text: &str) -> Result<Leaves, &'static str> {
    let mut leaves = Leaves::default();
    let end = group(text, &mut leaves)?;
    if !text[end..].trim().is_empty() {
        return Err("Oracle connect descriptor has trailing text");
    }
    if leaves.hosts.is_empty() {
        return Err("Oracle connect descriptor names no host");
    }
    Ok(leaves)
}

/// Lower-cased alias to descriptor text, and the lines of entries that were not read;
/// `#` lines are comments.
pub(super) fn entries(text: &str) -> (BTreeMap<String, String>, Vec<usize>) {
    let body: String = text
        .lines()
        .flat_map(|l| {
            [
                if l.trim_start().starts_with('#') {
                    ""
                } else {
                    l
                },
                "\n",
            ]
        })
        .collect();
    let (mut out, mut broken) = (BTreeMap::new(), Vec::new());
    let mut rest = body.as_str();
    let (mut seen, mut line) = (0, 1);
    while let Some((names, tail)) = rest.split_once('=') {
        let start = body.len() - rest.len() + (names.len() - names.trim_start().len());
        line += body[seen..start].matches('\n').count();
        seen = start;
        let (value, line_end) = (
            tail.trim_start(),
            tail.find('\n').map_or(tail.len(), |p| p + 1),
        );
        let Ok(end) = group(value, &mut Leaves::default()) else {
            broken.push(line);
            rest = &tail[line_end..]; // `IFILE=...` or a broken entry: next line
            continue;
        };
        for name in names.split(',').map(|n| n.trim().to_ascii_lowercase()) {
            if !name.is_empty() && !name.contains(char::is_whitespace) {
                out.entry(name).or_insert_with(|| value[..end].to_owned());
            }
        }
        rest = &value[end..];
    }
    (out, broken)
}

/// The aliases of the `tnsnames.ora` files of a project and what could not be read.
#[derive(Default)]
pub(super) struct Tns {
    pub aliases: BTreeMap<String, String>,
    /// Number of `tnsnames.ora` files found, readable or not.
    pub files: usize,
    /// `(file, message)`; messages never contain descriptor text.
    pub problems: Vec<(String, String)>,
}

/// The aliases of every `tnsnames.ora` under `root` allowed by `discovery`.
pub(super) fn load(root: &Path, discovery: &Discovery) -> Tns {
    let mut out = Tns::default();
    let cached = discovery.walk_cached(root);
    let files = cached.entries.iter().filter(|entry| {
        entry.is_file
            && entry.rel.split('/').count() <= MAX_DEPTH
            && entry
                .path
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("tnsnames.ora"))
    });
    for entry in files {
        out.files += 1;
        let file = entry.rel.clone();
        let text = match fs::metadata(&entry.path) {
            Ok(m) if m.len() > MAX_TNS_BYTES => {
                let msg =
                    "tnsnames.ora is larger than 64 KiB and was not read; its aliases are unknown.";
                out.problems.push((file, msg.into()));
                continue;
            }
            _ => fs::read_to_string(&entry.path),
        };
        let Ok(text) = text else {
            let msg = "tnsnames.ora could not be read as UTF-8 text; its aliases are unknown.";
            out.problems.push((file, msg.into()));
            continue;
        };
        let (aliases, broken) = entries(&text);
        for line in broken {
            let msg = format!(
                "tnsnames.ora entry at line {line} is not a readable descriptor and was skipped."
            );
            out.problems.push((file.clone(), msg));
        }
        for (alias, text) in aliases {
            out.aliases.entry(alias).or_insert(text);
        }
    }
    out
}
