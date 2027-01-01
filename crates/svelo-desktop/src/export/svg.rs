//! Standalone SVG of a drawn diagram, as `exportSvg` in the web viewer:
//! title and description (coverage, filters, legend), a background in
//! the theme's colour, every style inlined, source → target arrows.
//!
//! The input is plain geometry, so the views' layout code stays free to
//! change. Mapping for the integrator:
//!
//! - Graph → Tree (`tree.rs`, `ui/tree_view.slint`): one [`DiagramBox`] per
//!   row at `y = TOP + row * ROW_H`, height `ROW_H - 4`, x after the left
//!   lane (`LANE_W`) and the indent; one [`DiagramEdge`] per `Drawn`:
//!   `path`, `kind` from `LinkKind`, `dx` = `LANE_W + tree width` when
//!   `right` (right-lane paths are relative to the tree's right edge),
//!   else 0. The paths carry their own arrow heads: `arrow: false`.
//! - Services (`services_ui/layout.rs`): one box per `Layout::rows` entry
//!   (`x - w/2`, `y - h/2`, `w`, `h`), one edge per route path
//!   (`paths::curve` / `paths::dashed` plus `paths::head`), `arrow: false`.
//! - Network (`network.rs`): one box per `Card` (`CARD_W` × `CARD_H`), one
//!   edge per `Arrow` with `width` = `Arrow::width`.
//!
//! `description` is [`super::Snapshot::description`] of the same view plus
//! the legend text; `title` is "<project> · Import dependencies" (Graph)
//! or "<project> · Service configuration" (Services), as in the web.

use std::fmt::Write as _;

/// Colour class of an edge (`TreeLink.kind` in `tree_view.slint`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeKind {
    Neutral,
    Incoming,
    Outgoing,
    Cyclic,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiagramBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub label: String,
    pub selected: bool,
    pub cyclic: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiagramEdge {
    /// SVG path data, as the views draw it.
    pub path: String,
    pub kind: EdgeKind,
    /// Offset of the path's coordinate system.
    pub dx: f32,
    pub dy: f32,
    /// Stroke width; 0 uses the tree's width for `kind`.
    pub width: f32,
    /// Add an arrow head at the end (for paths without their own).
    pub arrow: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Diagram {
    pub title: String,
    pub description: String,
    pub width: f32,
    pub height: f32,
    pub boxes: Vec<DiagramBox>,
    pub edges: Vec<DiagramEdge>,
}

/// The colour tokens of `ui/theme.slint` that a diagram uses
/// (`panel` is the window's `panel-2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub bg: &'static str,
    pub panel: &'static str,
    pub text: &'static str,
    pub border: &'static str,
    pub accent: &'static str,
    pub edge: &'static str,
    pub incoming: &'static str,
    pub outgoing: &'static str,
    pub cycle: &'static str,
}

impl Theme {
    pub const LIGHT: Theme = Theme {
        bg: "#F5F7FB",
        panel: "#EEF2F8",
        text: "#172033",
        border: "#DDE3ED",
        accent: "#2563EB",
        edge: "#64748B",
        incoming: "#0369A1",
        outgoing: "#7C3AED",
        cycle: "#D92D20",
    };
    pub const DARK: Theme = Theme {
        bg: "#101722",
        panel: "#131C29",
        text: "#E6EDF7",
        border: "#2B3A4E",
        accent: "#5B9CF6",
        edge: "#8FA0B5",
        incoming: "#38BDF8",
        outgoing: "#C4B5FD",
        cycle: "#FF6B61",
    };

    pub const SOLARIZED_LIGHT: Theme = Theme {
        bg: "#EEE8D5",
        panel: "#F5EFDC",
        text: "#073642",
        border: "#DDD6C1",
        accent: "#1F6FA8",
        edge: "#657B83",
        incoming: "#1A7A73",
        outgoing: "#6C71C4",
        cycle: "#DC322F",
    };
    pub const SOLARIZED_DARK: Theme = Theme {
        bg: "#002B36",
        panel: "#04303C",
        text: "#EEE8D5",
        border: "#1A4955",
        accent: "#4FA3E0",
        edge: "#839496",
        incoming: "#3DBDB3",
        outgoing: "#9A9EE0",
        cycle: "#F0605D",
    };

    pub const GRAPHITE_LIGHT: Theme = Theme {
        bg: "#F6F7F9",
        panel: "#ECEEF2",
        text: "#14171F",
        border: "#DCE0E7",
        accent: "#2563EB",
        edge: "#646D7A",
        incoming: "#0369A1",
        outgoing: "#7C3AED",
        cycle: "#DC2626",
    };
    pub const GRAPHITE_DARK: Theme = Theme {
        bg: "#0E1014",
        panel: "#1E222B",
        text: "#E8ECF2",
        border: "#2A2F3B",
        accent: "#5E9BFF",
        edge: "#8E97A6",
        incoming: "#38BDF8",
        outgoing: "#A78BFA",
        cycle: "#F87171",
    };

    pub const COCKPIT_LIGHT: Theme = Theme {
        bg: "#F4F7FA",
        panel: "#EBF0F6",
        text: "#0F172A",
        border: "#CFDCE8",
        accent: "#0369A1",
        edge: "#64748B",
        incoming: "#0369A1",
        outgoing: "#6D28D9",
        cycle: "#B91C1C",
    };
    pub const COCKPIT_DARK: Theme = Theme {
        bg: "#070B12",
        panel: "#0A101B",
        text: "#E8F0FA",
        border: "#1C2E45",
        accent: "#38BDF8",
        edge: "#7E95B2",
        incoming: "#38BDF8",
        outgoing: "#A78BFA",
        cycle: "#F87171",
    };

    /// The theme the window shows (`Theme.family` and `Theme.dark` in Slint).
    pub fn of(family: i32, dark: bool) -> Theme {
        match (family, dark) {
            (1, false) => Theme::SOLARIZED_LIGHT,
            (1, true) => Theme::SOLARIZED_DARK,
            (2, false) => Theme::GRAPHITE_LIGHT,
            (2, true) => Theme::GRAPHITE_DARK,
            (3, false) => Theme::COCKPIT_LIGHT,
            (3, true) => Theme::COCKPIT_DARK,
            (_, false) => Theme::LIGHT,
            (_, true) => Theme::DARK,
        }
    }

    fn stroke(&self, kind: EdgeKind) -> &'static str {
        match kind {
            EdgeKind::Neutral => self.edge,
            EdgeKind::Incoming => self.incoming,
            EdgeKind::Outgoing => self.outgoing,
            EdgeKind::Cyclic => self.cycle,
        }
    }
}

const KINDS: [EdgeKind; 4] = [
    EdgeKind::Neutral,
    EdgeKind::Incoming,
    EdgeKind::Outgoing,
    EdgeKind::Cyclic,
];
const FONT: &str =
    "font-family:-apple-system,'Segoe UI',Roboto,Helvetica,Arial,sans-serif;font-size:13px";

/// Escape text for XML content and attribute values.
fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// The diagram as a standalone SVG document.
pub fn svg(d: &Diagram, theme: Theme) -> String {
    let (w, h) = (d.width.max(1.0), d.height.max(1.0));
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = write!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\">\
         <title>{}</title><desc>{}</desc><defs>",
        xml(&d.title),
        xml(&d.description)
    );
    for (i, kind) in KINDS.iter().enumerate() {
        let _ = write!(
            out,
            "<marker id=\"arrow-{i}\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"7\" markerHeight=\"7\" orient=\"auto-start-reverse\"><path d=\"M 0 0 L 10 5 L 0 10 z\" style=\"fill:{}\"/></marker>",
            theme.stroke(*kind)
        );
    }
    let _ = write!(
        out,
        "</defs><rect x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\" style=\"fill:{}\"/>",
        theme.bg
    );
    for b in &d.boxes {
        node(&mut out, b, theme);
    }
    for e in &d.edges {
        edge(&mut out, e, theme);
    }
    out.push_str("</svg>\n");
    out
}

fn node(out: &mut String, b: &DiagramBox, t: Theme) {
    let stroke = match (b.selected, b.cyclic) {
        (true, _) => t.accent,
        (false, true) => t.cycle,
        _ => t.border,
    };
    let _ = write!(
        out,
        "<g><rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"6\" style=\"fill:{};stroke:{stroke};stroke-width:1\"/>\
         <text x=\"{}\" y=\"{}\" style=\"fill:{};{FONT};dominant-baseline:middle\">{}</text></g>",
        b.x,
        b.y,
        b.w,
        b.h,
        t.panel,
        b.x + 10.0,
        b.y + b.h / 2.0,
        t.text,
        xml(&b.label)
    );
}

fn edge(out: &mut String, e: &DiagramEdge, t: Theme) {
    let width = match (e.width, e.kind) {
        (w, _) if w > 0.0 => w,
        (_, EdgeKind::Neutral) => 1.3,
        _ => 1.8,
    };
    let marker = if e.arrow {
        let i = KINDS.iter().position(|k| *k == e.kind).unwrap_or(0);
        format!(" marker-end=\"url(#arrow-{i})\"")
    } else {
        String::new()
    };
    let _ = write!(
        out,
        "<path d=\"{}\" transform=\"translate({} {})\" style=\"fill:none;stroke:{};stroke-width:{width};stroke-linecap:round;stroke-linejoin:round\"{marker}/>",
        xml(&e.path),
        e.dx,
        e.dy,
        t.stroke(e.kind)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diagram() -> Diagram {
        let row = |y: f32, label: &str| DiagramBox {
            x: 300.0,
            y,
            w: 200.0,
            h: 26.0,
            label: label.into(),
            selected: false,
            cyclic: true,
        };
        Diagram {
            title: "ts-cyclic · Import dependencies".into(),
            description: "Shown graph nodes & \"filters\" <all>.".into(),
            width: 800.0,
            height: 120.0,
            boxes: vec![row(34.0, "src/a"), row(64.0, "src/<b>")],
            edges: vec![
                DiagramEdge { path: "M 22.0 47.0 C 45.0 47.0 45.0 77.0 22.0 77.0 M 29.0 72.5 L 22.0 77.0 L 29.0 81.5".into(), kind: EdgeKind::Cyclic, dx: 500.0, dy: 0.0, width: 0.0, arrow: false },
                DiagramEdge { path: "M 10 10 L 90 90".into(), kind: EdgeKind::Neutral, dx: 0.0, dy: 0.0, width: 3.0, arrow: true },
            ],
        }
    }

    #[test]
    fn svg_is_well_formed_with_title_desc_and_background() {
        let text = svg(&diagram(), Theme::DARK);
        let doc = roxmltree::Document::parse(&text).expect("well-formed SVG");
        let root = doc.root_element();
        assert_eq!(root.tag_name().name(), "svg");
        assert_eq!(
            root.tag_name().namespace(),
            Some("http://www.w3.org/2000/svg")
        );
        assert_eq!(root.attribute("width"), Some("800"));
        let child = |name: &str| root.children().find(|n| n.has_tag_name(name)).expect(name);
        assert_eq!(
            child("title").text(),
            Some("ts-cyclic · Import dependencies")
        );
        assert_eq!(
            child("desc").text(),
            Some("Shown graph nodes & \"filters\" <all>.")
        );
        let background = child("rect");
        assert_eq!(background.attribute("width"), Some("800"));
        assert_eq!(background.attribute("style"), Some("fill:#101722"));
        let labels: Vec<_> = doc
            .descendants()
            .filter(|n| n.has_tag_name("text"))
            .filter_map(|n| n.text())
            .collect();
        assert_eq!(labels, ["src/a", "src/<b>"]);
        let paths: Vec<_> = root.children().filter(|n| n.has_tag_name("path")).collect();
        assert_eq!(paths.len(), 2);
        assert!(
            paths[0]
                .attribute("style")
                .unwrap()
                .contains("stroke:#FF6B61")
        );
        assert_eq!(paths[1].attribute("marker-end"), Some("url(#arrow-0)"));
        assert!(!text.contains("class="), "styles are inlined");
    }

    #[test]
    fn light_theme_changes_the_background() {
        let text = svg(&diagram(), Theme::of(0, false));
        assert!(text.contains("style=\"fill:#F5F7FB\""), "{text}");
    }

    #[test]
    fn solarized_follows_the_window() {
        let light = svg(&diagram(), Theme::of(1, false));
        assert!(light.contains("style=\"fill:#EEE8D5\""), "{light}");
        let dark = svg(&diagram(), Theme::of(1, true));
        assert!(dark.contains("style=\"fill:#002B36\""), "{dark}");
    }

    const VARIANTS: [(&str, i32, bool); 8] = [
        ("standard-light", 0, false),
        ("standard-dark", 0, true),
        ("solarized-light", 1, false),
        ("solarized-dark", 1, true),
        ("graphite-light", 2, false),
        ("graphite-dark", 2, true),
        ("cockpit-light", 3, false),
        ("cockpit-dark", 3, true),
    ];

    fn ui_file(rel: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../svelo-desktop-ui")
            .join(rel);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
    }

    fn strip_comments(src: &str) -> String {
        let mut out = String::with_capacity(src.len());
        for line in src.lines() {
            let (mut in_str, mut esc) = (false, false);
            let mut chars = line.chars().peekable();
            while let Some(c) = chars.next() {
                if in_str {
                    out.push(c);
                    if esc {
                        esc = false;
                    } else if c == '\\' {
                        esc = true;
                    } else if c == '"' {
                        in_str = false;
                    }
                    continue;
                }
                if c == '/' && chars.peek() == Some(&'/') {
                    break;
                }
                in_str = c == '"';
                out.push(c);
            }
            out.push('\n');
        }
        out
    }

    struct SlintProp {
        is_out: bool,
        ty: String,
        expr: String,
    }

    fn parse_theme_props(src: &str) -> std::collections::HashMap<String, SlintProp> {
        let clean = strip_comments(src);
        let start = clean.find("export global Theme").expect("Theme global");
        let open = clean[start..].find('{').expect("Theme open brace") + start + 1;
        let close = clean[open..].rfind('}').expect("Theme close brace") + open;
        let mut props = std::collections::HashMap::new();
        for stmt in clean[open..close].split(';') {
            let Some((lhs, rhs)) = stmt.split_once(':') else {
                continue;
            };
            let norm = lhs.replace('<', " <").replace('>', "> ");
            let words: Vec<&str> = norm.split_whitespace().collect();
            let Some(i) = words.iter().position(|w| *w == "property") else {
                continue;
            };
            if words.len() < i + 3 {
                continue;
            }
            let ty = words[i + 1]
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_string();
            props.insert(
                words[i + 2].to_string(),
                SlintProp {
                    is_out: words[..i].contains(&"out"),
                    ty,
                    expr: rhs.trim().to_string(),
                },
            );
        }
        props
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Tok {
        LParen,
        RParen,
        Question,
        Colon,
        Bang,
        Eq,
        Ne,
        And,
        Or,
        Int(i32),
        Hex(String),
        Ident(String),
    }

    fn tokenize_slint(expr: &str) -> Vec<Tok> {
        let bytes = expr.as_bytes();
        let (mut i, mut toks) = (0, Vec::new());
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if let Some((tok, step)) = match_punct(bytes, i) {
                toks.push(tok);
                i += step;
            } else if b == b'#' {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                    i += 1;
                }
                toks.push(Tok::Hex(expr[start..i].to_string()));
            } else if b.is_ascii_digit() {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                toks.push(Tok::Int(expr[start..i].parse().expect("int literal")));
            } else if b.is_ascii_alphabetic() || b == b'_' {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
                {
                    i += 1;
                }
                let word = &expr[start..i];
                if (word == "root" || word == "self") && bytes.get(i) == Some(&b'.') {
                    i += 1;
                    continue;
                }
                toks.push(Tok::Ident(word.to_string()));
            } else {
                panic!(
                    "unexpected char {:?} in theme expression {expr:?}",
                    b as char
                );
            }
        }
        toks
    }

    fn match_punct(bytes: &[u8], i: usize) -> Option<(Tok, usize)> {
        let next = bytes.get(i + 1).copied();
        match (bytes[i], next) {
            (b'(', _) => Some((Tok::LParen, 1)),
            (b')', _) => Some((Tok::RParen, 1)),
            (b'?', _) => Some((Tok::Question, 1)),
            (b':', _) => Some((Tok::Colon, 1)),
            (b'=', Some(b'=')) => Some((Tok::Eq, 2)),
            (b'!', Some(b'=')) => Some((Tok::Ne, 2)),
            (b'!', _) => Some((Tok::Bang, 1)),
            (b'&', Some(b'&')) => Some((Tok::And, 2)),
            (b'|', Some(b'|')) => Some((Tok::Or, 2)),
            _ => None,
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Val {
        Bool(bool),
        Int(i32),
        Color(String),
    }

    struct ThemeEval<'a> {
        props: &'a std::collections::HashMap<String, SlintProp>,
        family: i32,
        dark: bool,
    }

    impl ThemeEval<'_> {
        fn prop(&self, name: &str, depth: usize) -> Val {
            assert!(depth < 8, "cyclic Theme property {name:?}");
            let prop = self
                .props
                .get(name)
                .unwrap_or_else(|| panic!("theme.slint missing property `{name}`"));
            let toks = tokenize_slint(&prop.expr);
            let mut parser = SlintParser {
                toks: &toks,
                pos: 0,
            };
            let val = parser.eval_expr(self, depth + 1);
            assert_eq!(
                parser.pos,
                toks.len(),
                "unparsed trailing tokens in `{name}`: {:?}",
                &toks[parser.pos..]
            );
            val
        }
    }

    struct SlintParser<'a> {
        toks: &'a [Tok],
        pos: usize,
    }

    impl SlintParser<'_> {
        fn eat(&mut self, expected: &Tok) -> bool {
            if self.toks.get(self.pos) == Some(expected) {
                self.pos += 1;
                true
            } else {
                false
            }
        }

        fn eval_expr(&mut self, ctx: &ThemeEval<'_>, depth: usize) -> Val {
            let cond = self.eval_or(ctx, depth);
            if !self.eat(&Tok::Question) {
                return cond;
            }
            let Val::Bool(b) = cond else {
                panic!("non-bool ternary condition: {cond:?}");
            };
            let then_val = self.eval_expr(ctx, depth);
            assert!(self.eat(&Tok::Colon), "expected ':' in ternary");
            let else_val = self.eval_expr(ctx, depth);
            if b { then_val } else { else_val }
        }

        fn eval_or(&mut self, ctx: &ThemeEval<'_>, depth: usize) -> Val {
            let mut lhs = self.eval_and(ctx, depth);
            while self.eat(&Tok::Or) {
                let rhs = self.eval_and(ctx, depth);
                let (Val::Bool(a), Val::Bool(b)) = (lhs, rhs) else {
                    panic!("non-bool operand to ||");
                };
                lhs = Val::Bool(a || b);
            }
            lhs
        }

        fn eval_and(&mut self, ctx: &ThemeEval<'_>, depth: usize) -> Val {
            let mut lhs = self.eval_unary(ctx, depth);
            while self.eat(&Tok::And) {
                let rhs = self.eval_unary(ctx, depth);
                let (Val::Bool(a), Val::Bool(b)) = (lhs, rhs) else {
                    panic!("non-bool operand to &&");
                };
                lhs = Val::Bool(a && b);
            }
            lhs
        }

        fn eval_unary(&mut self, ctx: &ThemeEval<'_>, depth: usize) -> Val {
            if self.eat(&Tok::Bang) {
                let Val::Bool(b) = self.eval_unary(ctx, depth) else {
                    panic!("non-bool operand to !");
                };
                return Val::Bool(!b);
            }
            self.eval_cmp(ctx, depth)
        }

        fn eval_cmp(&mut self, ctx: &ThemeEval<'_>, depth: usize) -> Val {
            let lhs = self.eval_atom(ctx, depth);
            if self.eat(&Tok::Eq) {
                Val::Bool(lhs == self.eval_atom(ctx, depth))
            } else if self.eat(&Tok::Ne) {
                Val::Bool(lhs != self.eval_atom(ctx, depth))
            } else {
                lhs
            }
        }

        fn eval_atom(&mut self, ctx: &ThemeEval<'_>, depth: usize) -> Val {
            let tok = self
                .toks
                .get(self.pos)
                .expect("unexpected end of expr")
                .clone();
            self.pos += 1;
            match tok {
                Tok::LParen => {
                    let v = self.eval_expr(ctx, depth);
                    assert!(self.eat(&Tok::RParen), "expected ')'");
                    v
                }
                Tok::Hex(h) => Val::Color(h),
                Tok::Int(n) => Val::Int(n),
                Tok::Ident(id) => match id.as_str() {
                    "family" => Val::Int(ctx.family),
                    "dark" => Val::Bool(ctx.dark),
                    "true" => Val::Bool(true),
                    "false" => Val::Bool(false),
                    other => ctx.prop(other, depth),
                },
                other => panic!("unexpected token {other:?}"),
            }
        }
    }

    fn eval_color(
        props: &std::collections::HashMap<String, SlintProp>,
        name: &str,
        family: i32,
        dark: bool,
    ) -> String {
        let eval = ThemeEval {
            props,
            family,
            dark,
        };
        match eval.prop(name, 0) {
            Val::Color(c) => c,
            other => panic!("expected color for `{name}`, got {other:?}"),
        }
    }

    fn eval_bool(
        props: &std::collections::HashMap<String, SlintProp>,
        name: &str,
        family: i32,
        dark: bool,
    ) -> bool {
        let eval = ThemeEval {
            props,
            family,
            dark,
        };
        match eval.prop(name, 0) {
            Val::Bool(b) => b,
            other => panic!("expected bool for `{name}`, got {other:?}"),
        }
    }

    fn parse_rgb(hex: &str) -> (u8, u8, u8) {
        let h = hex
            .strip_prefix('#')
            .unwrap_or_else(|| panic!("expected #RRGGBB hex color, got {hex:?}"));
        assert_eq!(
            h.len(),
            6,
            "expected 6-digit #RRGGBB hex color, got {hex:?}"
        );
        let r = u8::from_str_radix(&h[0..2], 16).expect("red hex");
        let g = u8::from_str_radix(&h[2..4], 16).expect("green hex");
        let b = u8::from_str_radix(&h[4..6], 16).expect("blue hex");
        (r, g, b)
    }

    fn relative_luminance(hex: &str) -> f64 {
        let (r, g, b) = parse_rgb(hex);
        let linear = |c: u8| {
            let s = f64::from(c) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    fn contrast_ratio(fg: &str, bg: &str) -> f64 {
        let l1 = relative_luminance(fg);
        let l2 = relative_luminance(bg);
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn parse_icons(src: &str) -> std::collections::HashMap<String, String> {
        let clean = strip_comments(src);
        let start = clean.find("export global Icons").expect("Icons global");
        let open = clean[start..].find('{').expect("Icons open brace") + start + 1;
        let close = clean[open..].find('}').expect("Icons close brace") + open;
        let mut icons = std::collections::HashMap::new();
        for stmt in clean[open..close].split(';') {
            let Some((lhs, rhs)) = stmt.split_once(':') else {
                continue;
            };
            let norm = lhs.replace('<', " <").replace('>', "> ");
            let words: Vec<&str> = norm.split_whitespace().collect();
            let Some(i) = words.iter().position(|w| *w == "property") else {
                continue;
            };
            if words.len() < i + 3 || words[i + 1] != "<string>" {
                continue;
            }
            let raw = rhs.trim();
            if let Some(path) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                icons.insert(words[i + 2].to_string(), path.to_string());
            }
        }
        icons
    }

    fn menu_item_blocks(src: &str) -> Vec<String> {
        let clean = strip_comments(src);
        let mut blocks = Vec::new();
        let mut cursor = 0;
        while let Some(rel) = clean[cursor..].find("MenuItem") {
            let start = cursor + rel + "MenuItem".len();
            let Some(brace_rel) = clean[start..].find('{') else {
                break;
            };
            let open = start + brace_rel;
            if !clean[start..open].trim().is_empty() {
                cursor = start;
                continue;
            }
            let (mut depth, mut in_str, mut esc, mut end) = (0usize, false, false, open);
            for (offset, ch) in clean[open..].char_indices() {
                if in_str {
                    if esc {
                        esc = false;
                    } else if ch == '\\' {
                        esc = true;
                    } else if ch == '"' {
                        in_str = false;
                    }
                    continue;
                }
                match ch {
                    '"' => in_str = true,
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = open + offset + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            blocks.push(clean[open..end].to_string());
            cursor = end.max(open + 1);
        }
        blocks
    }

    // SPEC: R1
    #[test]
    fn graphite_theme_constants_and_svg_rendering_follow_the_window() {
        assert_eq!(Theme::of(2, false), Theme::GRAPHITE_LIGHT);
        assert_eq!(Theme::of(2, true), Theme::GRAPHITE_DARK);
        assert_ne!(Theme::GRAPHITE_LIGHT, Theme::LIGHT);
        assert_ne!(Theme::GRAPHITE_DARK, Theme::DARK);
        assert_ne!(Theme::GRAPHITE_LIGHT, Theme::SOLARIZED_LIGHT);
        assert_ne!(Theme::GRAPHITE_DARK, Theme::SOLARIZED_DARK);
        assert_ne!(Theme::GRAPHITE_LIGHT.bg, Theme::GRAPHITE_DARK.bg);

        for (dark, expected) in [(false, Theme::GRAPHITE_LIGHT), (true, Theme::GRAPHITE_DARK)] {
            let text = svg(&diagram(), Theme::of(2, dark));
            let doc = roxmltree::Document::parse(&text).expect("well-formed Graphite SVG");
            let root = doc.root_element();
            let bg_rect = root
                .children()
                .find(|n| n.has_tag_name("rect"))
                .expect("background rect");
            assert_eq!(
                bg_rect.attribute("style"),
                Some(format!("fill:{}", expected.bg).as_str()),
                "dark={dark}"
            );
            assert!(
                text.contains(&format!("fill:{};", expected.panel)),
                "node panel fill missing for dark={dark}:\n{text}"
            );
            assert!(
                text.contains(&format!("fill:{};", expected.text)),
                "node text fill missing for dark={dark}:\n{text}"
            );
            assert!(
                text.contains(&format!("stroke:{}", expected.cycle)),
                "cyclic edge stroke missing for dark={dark}:\n{text}"
            );
        }
    }

    // SPEC: R1
    #[test]
    fn all_eight_theme_variants_meet_wcag_aa_and_match_theme_slint() {
        assert!((contrast_ratio("#FFFFFF", "#000000") - 21.0).abs() < 1e-6);
        assert!((contrast_ratio("#777777", "#777777") - 1.0).abs() < 1e-6);

        let props = parse_theme_props(&ui_file("ui/theme.slint"));
        for (name, family, dark) in VARIANTS {
            let bg = eval_color(&props, "bg", family, dark);
            let panel = eval_color(&props, "panel", family, dark);
            let panel_2 = eval_color(&props, "panel-2", family, dark);
            let text = eval_color(&props, "text", family, dark);
            let border = eval_color(&props, "border", family, dark);
            let accent = eval_color(&props, "accent", family, dark);
            let accent_contrast = eval_color(&props, "accent-contrast", family, dark);
            let edge = eval_color(&props, "edge", family, dark);
            let incoming = eval_color(&props, "incoming", family, dark);
            let outgoing = eval_color(&props, "outgoing", family, dark);
            let cycle = eval_color(&props, "cycle", family, dark);

            for (pair, fg, surface) in [
                ("text on bg", text.as_str(), bg.as_str()),
                ("text on panel", text.as_str(), panel.as_str()),
                ("text on panel-2", text.as_str(), panel_2.as_str()),
                (
                    "accent-contrast on accent",
                    accent_contrast.as_str(),
                    accent.as_str(),
                ),
            ] {
                let ratio = contrast_ratio(fg, surface);
                assert!(
                    ratio >= 4.5,
                    "{name}: {pair} ({fg} on {surface}) contrast {ratio:.2}:1 < 4.5:1"
                );
            }

            let svg_theme = Theme::of(family, dark);
            for (token, svg_val, slint_val) in [
                ("bg", svg_theme.bg, bg.as_str()),
                ("panel-2", svg_theme.panel, panel_2.as_str()),
                ("text", svg_theme.text, text.as_str()),
                ("border", svg_theme.border, border.as_str()),
                ("accent", svg_theme.accent, accent.as_str()),
                ("edge", svg_theme.edge, edge.as_str()),
                ("incoming", svg_theme.incoming, incoming.as_str()),
                ("outgoing", svg_theme.outgoing, outgoing.as_str()),
                ("cycle", svg_theme.cycle, cycle.as_str()),
            ] {
                assert!(
                    svg_val.eq_ignore_ascii_case(slint_val),
                    "{name}: svg::Theme.{token} ({svg_val}) != theme.slint ({slint_val})"
                );
            }
        }
    }

    // SPEC: R1
    #[test]
    fn theme_slint_and_widgets_icons_define_r1_tokens() {
        let theme_src = ui_file("ui/theme.slint");
        let props = parse_theme_props(&theme_src);
        let graphite = props
            .get("graphite")
            .expect("theme.slint must define property <bool> graphite");
        assert_eq!(graphite.ty, "bool", "graphite must be a <bool> property");
        assert!(!eval_bool(&props, "graphite", 0, false));
        assert!(!eval_bool(&props, "graphite", 1, false));
        assert!(eval_bool(&props, "graphite", 2, false));
        assert!(eval_bool(&props, "graphite", 2, true));

        let card_shadow = props
            .get("card-shadow")
            .expect("theme.slint must define out property <color> card-shadow");
        assert!(
            card_shadow.is_out && card_shadow.ty == "color" && !card_shadow.expr.is_empty(),
            "card-shadow must be `out property <color>` with an expression"
        );
        if !card_shadow.expr.contains('.') && !card_shadow.expr.contains("rgba") {
            for (name, family, dark) in VARIANTS {
                let hex = eval_color(&props, "card-shadow", family, dark);
                assert!(
                    hex.starts_with('#') && (hex.len() == 7 || hex.len() == 9),
                    "{name}: card-shadow must resolve to #RRGGBB or #RRGGBBAA, got {hex:?}"
                );
            }
        }

        let widgets_src = ui_file("ui/widgets.slint");
        let icons = parse_icons(&widgets_src);
        for name in ["diagram", "target", "fitness", "goal", "adr"] {
            let path = icons
                .get(name)
                .unwrap_or_else(|| panic!("widgets.slint Icons must define `{name}`"));
            let trimmed = path.trim();
            assert!(
                trimmed.starts_with('M') || trimmed.starts_with('m'),
                "Icons.{name} must be an SVG path starting with M/m, got {path:?}"
            );
        }
        assert!(
            widgets_src.contains("Theme.shadow-elevated"),
            "widgets.slint should apply Theme.shadow-elevated to elevated controls"
        );
    }

    // SPEC: R1
    #[test]
    fn app_menu_and_german_po_expose_graphite_themes() {
        let blocks = menu_item_blocks(&ui_file("ui/app.slint"));
        for (label, dark) in [("Graphite Light", false), ("Graphite Dark", true)] {
            let needle = format!("@tr(\"{label}\")");
            let block = blocks
                .iter()
                .find(|b| b.contains(&needle))
                .unwrap_or_else(|| panic!("app.slint Theme menu missing MenuItem for {label:?}"));
            let compact: String = block.chars().filter(|c| !c.is_whitespace()).collect();
            let flag = if dark { "true" } else { "false" };
            let dark_checked = if dark {
                compact.contains("Theme.dark==true")
                    || (compact.contains("Theme.dark")
                        && !compact.contains("!Theme.dark")
                        && !compact.contains("Theme.dark==false"))
            } else {
                compact.contains("Theme.dark==false") || compact.contains("!Theme.dark")
            };
            assert!(
                compact.contains("checked:") && compact.contains("Theme.family==2") && dark_checked,
                "{label}: MenuItem must bind checked to Theme.family == 2 and dark == {flag}:\n{block}"
            );
            assert!(
                compact.contains(&format!("set-look(2,{flag})")),
                "{label}: MenuItem must call set-look(2, {flag}):\n{block}"
            );
            assert!(
                compact.contains(&format!("choose-theme(2,{flag})")),
                "{label}: MenuItem must call choose-theme(2, {flag}):\n{block}"
            );
        }

        let shell_po = ui_file("lang/de/shell.po");
        let po = crate::tab_support::texts_check::po_de();
        for (msgid, msgstr) in [
            ("Graphite Light", "Graphite hell"),
            ("Graphite Dark", "Graphite dunkel"),
        ] {
            assert!(
                shell_po.contains(&format!("msgid \"{msgid}\"")),
                "lang/de/shell.po must declare msgid \"{msgid}\""
            );
            assert_eq!(
                po.get(msgid).map(String::as_str),
                Some(msgstr),
                "German translation for {msgid:?} via po_de()"
            );
        }
    }
}
