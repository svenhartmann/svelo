//! Reading the body of a handler: whether it always runs a call.
use svelo_core::{CallMethod, MethodCall};

use svelo_flow_clike::source::Source;

fn line_start(src: &Source, line: u32) -> Option<usize> {
    let mut off = 0;
    for (i, l) in src.text.split_inclusive('\n').enumerate() {
        if i + 1 == line as usize {
            return Some(off);
        }
        off += l.len();
    }
    None
}

/// `(start, end, braces)` of the body of `h`: a block, or an expression after `=`.
fn body_of(src: &Source, h: &CallMethod) -> Option<(usize, usize, bool)> {
    let start = line_start(src, h.line)?;
    let name_at = src.text[start..].find(&format!("{}(", h.name))? + start;
    let close = src.pair(name_at + h.name.len())?;
    let rest = &src.text[close + 1..];
    let delim = rest.find(['{', '=', ';'])?;
    let body_start = close + 1 + delim;
    let braces = rest.as_bytes()[delim] == b'{';
    let end = if braces {
        src.pair(body_start)?
    } else {
        usize::MAX
    };
    Some((body_start, end, braces))
}

/// The offset of the expression of `call` in its line.
fn call_offset(src: &Source, call: &MethodCall) -> Option<usize> {
    let line_at = line_start(src, call.line)?;
    let line = src.text[line_at..].lines().next().unwrap_or("");
    let probe: String = (call.code.lines().next().unwrap_or(""))
        .chars()
        .take(60)
        .collect();
    let probe = probe.trim();
    let col = line.find(probe).filter(|_| !probe.is_empty())?;
    Some(line_at + col)
}

/// Whether offset `at` lies inside a block or in the parentheses of a
/// condition that starts after `from`.
fn nested(src: &Source, from: usize, at: usize) -> bool {
    let conditional = |p: usize| {
        let word = word_before(&src.text, p);
        matches!(
            word,
            "if" | "while" | "for" | "switch" | "catch" | "when" | "try" | "synchronized"
        )
    };
    (src.bytes().iter().enumerate().take(at).skip(from)).any(|(p, &c)| {
        let open = src.pair(p).is_some_and(|close| close > at);
        (c == b'{' && open) || (c == b'(' && open && conditional(p))
    })
}

/// Whether the handler `h` always runs `call`: it is not inside a block of the
/// body (`if`, loop, `try`, lambda, local class), not in the parentheses of a
/// condition, and not behind `?`, `&&`, `||`, `->`, `::`, `?.` or `?:`.
pub(super) fn unconditional(src: &Source, h: &CallMethod, call: &MethodCall) -> bool {
    let (Some((body_start, body_end, braces)), Some(at)) =
        (body_of(src, h), call_offset(src, call))
    else {
        return false;
    };
    if at <= body_start || at >= body_end || nested(src, body_start + usize::from(braces), at) {
        return false;
    }
    let from = (src.bytes()[body_start..at].iter())
        .rposition(|c| matches!(c, b';' | b'{' | b'}'))
        .map_or(body_start, |p| body_start + p + 1);
    let statement = &src.text[from..at];
    // an earlier `return` may leave the handler before the call
    let before = &src.text[body_start..from];
    if before
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "return")
    {
        return false;
    }
    let keyword = |w: &str| matches!(w, "if" | "else" | "when" | "try");
    !["?", "&&", "||", "->", "::"]
        .iter()
        .any(|t| statement.contains(t))
        && !(statement.split(|c: char| !c.is_alphanumeric())).any(keyword)
}

fn word_before(text: &str, at: usize) -> &str {
    let head = text[..at].trim_end();
    let start = head
        .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map_or(0, |p| p + 1);
    &head[start..]
}
