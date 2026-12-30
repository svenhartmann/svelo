//! Acceptance tests for R1: Cockpit default theme family (`family == 3`),
//! WCAG AA contrast, settings/SVG parity, menu + DE translations, and
//! 13 rail view icons + `command` icon in `widgets.slint`.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use crate::export::{Diagram, DiagramBox, DiagramEdge, EdgeKind, Theme as SvgTheme, svg};
use crate::settings::{self, Theme as SettingsTheme};
use crate::tab_support::texts_check::po_de;

const COCKPIT_DARK: &[(&str, &str)] = &[
    ("bg", "#070B12"),
    ("panel", "#0C1422"),
    ("panel-2", "#0A101B"),
    ("text", "#E8F0FA"),
    ("muted", "#8DA2BD"),
    ("accent", "#38BDF8"),
    ("accent-contrast", "#07101A"),
    ("border", "#1C2E45"),
    ("success", "#34D399"),
    ("warning", "#F5B749"),
    ("danger", "#F87171"),
];

const COCKPIT_LIGHT: &[(&str, &str)] = &[
    ("bg", "#F4F7FA"),
    ("panel", "#FFFFFF"),
    ("panel-2", "#EBF0F6"),
    ("text", "#0F172A"),
    ("muted", "#475569"),
    ("accent", "#0369A1"),
    ("accent-contrast", "#FFFFFF"),
    ("border", "#CFDCE8"),
    ("success", "#166534"),
    ("warning", "#9A5500"),
    ("danger", "#B91C1C"),
    ("cycle", "#B91C1C"),
    ("sev-high", "#B91C1C"),
    ("rate-high", "#B91C1C"),
    ("rate-low", "#166534"),
];

type LegacyFamily = (
    &'static str,
    i32,
    bool,
    &'static [(&'static str, &'static str)],
);

const LEGACY_FAMILIES: &[LegacyFamily] = &[
    (
        "standard-light",
        0,
        false,
        &[
            ("bg", "#F5F7FB"),
            ("panel", "#FFFFFF"),
            ("panel-2", "#EEF2F8"),
            ("accent", "#2563EB"),
            ("danger", "#D92D20"),
        ],
    ),
    (
        "standard-dark",
        0,
        true,
        &[
            ("bg", "#101722"),
            ("panel", "#182231"),
            ("panel-2", "#131C29"),
            ("accent", "#5B9CF6"),
            ("warning", "#FFC267"),
        ],
    ),
    (
        "solarized-light",
        1,
        false,
        &[
            ("bg", "#EEE8D5"),
            ("panel", "#FDF6E3"),
            ("panel-2", "#F5EFDC"),
            ("accent", "#1F6FA8"),
            ("danger", "#C02B28"),
        ],
    ),
    (
        "solarized-dark",
        1,
        true,
        &[
            ("bg", "#002B36"),
            ("panel", "#073642"),
            ("panel-2", "#04303C"),
            ("accent", "#4FA3E0"),
            ("warning", "#D4A20B"),
        ],
    ),
    (
        "graphite-light",
        2,
        false,
        &[
            ("bg", "#F6F7F9"),
            ("panel", "#FFFFFF"),
            ("panel-2", "#ECEEF2"),
            ("accent", "#2563EB"),
            ("danger", "#DC2626"),
        ],
    ),
    (
        "graphite-dark",
        2,
        true,
        &[
            ("bg", "#0E1014"),
            ("panel", "#161920"),
            ("panel-2", "#1E222B"),
            ("accent", "#5E9BFF"),
            ("warning", "#F5B749"),
        ],
    ),
];

const RAIL_ICONS: &[&str] = &[
    "start",
    "architecture",
    "graph",
    "dsm",
    "calls",
    "services",
    "database",
    "runtime",
    "screens",
    "access",
    "domain",
    "quality",
    "security",
    "command",
];

const SVG_DRAW: &str = "LlHhVvCcSsQqTtAaZz";
const SVG_VALID: &str = "MmLlHhVvCcSsQqTtAaZz0123456789 \t.-,";

fn ui_file(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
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

fn parse_global_props(src: &str, header: &str) -> HashMap<String, (bool, String, String)> {
    let clean = strip_comments(src);
    let start = clean
        .find(header)
        .unwrap_or_else(|| panic!("missing `{header}`"));
    let open = clean[start..].find('{').expect("open brace") + start + 1;
    let close = clean[open..].find('}').expect("close brace") + open;
    let mut props = HashMap::new();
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
            (words[..i].contains(&"out"), ty, rhs.trim().to_string()),
        );
    }
    props
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Val {
    Bool(bool),
    Int(i32),
    Color(String),
}

fn tokenize(expr: &str) -> Vec<String> {
    let bytes = expr.as_bytes();
    let (mut i, mut toks) = (0, Vec::new());
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if matches!(bytes.get(i..i + 2), Some(b"==" | b"!=" | b"&&" | b"||")) {
            toks.push(expr[i..i + 2].to_string());
            i += 2;
        } else if matches!(b, b'(' | b')' | b'?' | b':' | b'!') {
            toks.push(expr[i..i + 1].to_string());
            i += 1;
        } else {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_'))
            {
                i += 1;
            }
            let word = &expr[start..i];
            if matches!(word, "root" | "self") && bytes.get(i) == Some(&b'.') {
                i += 1;
                continue;
            }
            toks.push(word.to_string());
        }
    }
    toks
}

struct ExprEval<'a> {
    props: &'a HashMap<String, (bool, String, String)>,
    family: i32,
    dark: bool,
    toks: Vec<String>,
    pos: usize,
}

impl<'a> ExprEval<'a> {
    fn prop(
        props: &'a HashMap<String, (bool, String, String)>,
        name: &str,
        family: i32,
        dark: bool,
        depth: usize,
    ) -> Val {
        assert!(depth < 8, "cyclic Theme property {name:?}");
        let (_, _, expr) = props
            .get(name)
            .unwrap_or_else(|| panic!("theme.slint missing property `{name}`"));
        let mut parser = Self {
            props,
            family,
            dark,
            toks: tokenize(expr),
            pos: 0,
        };
        let val = parser.ternary(depth + 1);
        assert_eq!(
            parser.pos,
            parser.toks.len(),
            "trailing tokens in `{name}`: {:?}",
            &parser.toks[parser.pos..]
        );
        val
    }

    fn eat(&mut self, expected: &str) -> bool {
        if self.toks.get(self.pos).map(String::as_str) == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn ternary(&mut self, depth: usize) -> Val {
        let cond = self.logic(depth);
        if !self.eat("?") {
            return cond;
        }
        let Val::Bool(b) = cond else {
            panic!("non-bool ternary condition: {cond:?}");
        };
        let then_val = self.ternary(depth);
        assert!(self.eat(":"), "expected ':' in ternary");
        let else_val = self.ternary(depth);
        if b { then_val } else { else_val }
    }

    fn logic(&mut self, depth: usize) -> Val {
        let mut lhs = self.cmp(depth);
        while let Some(op) = self.toks.get(self.pos).cloned() {
            if op != "&&" && op != "||" {
                break;
            }
            self.pos += 1;
            let rhs = self.cmp(depth);
            let (Val::Bool(a), Val::Bool(b)) = (lhs, rhs) else {
                panic!("non-bool operand to {op}");
            };
            lhs = Val::Bool(if op == "&&" { a && b } else { a || b });
        }
        lhs
    }

    fn cmp(&mut self, depth: usize) -> Val {
        let lhs = self.atom(depth);
        if self.eat("==") {
            Val::Bool(lhs == self.atom(depth))
        } else if self.eat("!=") {
            Val::Bool(lhs != self.atom(depth))
        } else {
            lhs
        }
    }

    fn atom(&mut self, depth: usize) -> Val {
        if self.eat("!") {
            let Val::Bool(b) = self.atom(depth) else {
                panic!("non-bool operand to !");
            };
            return Val::Bool(!b);
        }
        let tok = self
            .toks
            .get(self.pos)
            .expect("unexpected end of expr")
            .clone();
        self.pos += 1;
        match tok.as_str() {
            "(" => {
                let v = self.ternary(depth);
                assert!(self.eat(")"), "expected ')'");
                v
            }
            "family" => Val::Int(self.family),
            "dark" => Val::Bool(self.dark),
            "true" => Val::Bool(true),
            "false" => Val::Bool(false),
            s if s.starts_with('#') => Val::Color(s.to_string()),
            s if s.chars().all(|c| c.is_ascii_digit()) => Val::Int(s.parse().expect("int literal")),
            other => Self::prop(self.props, other, self.family, self.dark, depth),
        }
    }
}

fn eval_color(
    props: &HashMap<String, (bool, String, String)>,
    name: &str,
    family: i32,
    dark: bool,
) -> String {
    match ExprEval::prop(props, name, family, dark, 0) {
        Val::Color(c) => c,
        other => panic!("expected color for `{name}`, got {other:?}"),
    }
}

fn parse_rgb(hex: &str) -> (u8, u8, u8) {
    let h = hex
        .strip_prefix('#')
        .unwrap_or_else(|| panic!("expected #RRGGBB, got {hex:?}"));
    assert_eq!(h.len(), 6, "expected 6-digit #RRGGBB, got {hex:?}");
    let r = u8::from_str_radix(&h[0..2], 16).expect("red");
    let g = u8::from_str_radix(&h[2..4], 16).expect("green");
    let b = u8::from_str_radix(&h[4..6], 16).expect("blue");
    (r, g, b)
}

fn contrast_ratio(fg: &str, bg: &str) -> f64 {
    let lum = |hex: &str| {
        let (r, g, b) = parse_rgb(hex);
        let lin = |c: u8| {
            let s = f64::from(c) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    };
    let (l1, l2) = (lum(fg), lum(bg));
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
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

fn assert_tokens(
    props: &HashMap<String, (bool, String, String)>,
    label: &str,
    family: i32,
    dark: bool,
    expected: &[(&str, &str)],
) {
    for &(token, want) in expected {
        let got = eval_color(props, token, family, dark);
        assert!(
            got.eq_ignore_ascii_case(want),
            "{label}: Theme.{token} = {got}, expected {want}"
        );
    }
}

// SPEC: R1
#[test]
fn cockpit_theme_default_exact_tokens_and_existing_families_preserved() {
    let props = parse_global_props(&ui_file("ui/theme.slint"), "export global Theme");
    let (_, fam_ty, fam_default) = props.get("family").expect("Theme.family property");
    assert_eq!(fam_ty, "int", "Theme.family must be <int>");
    assert_eq!(
        fam_default, "3",
        "Theme.family default must be 3 (Cockpit), got {fam_default:?}"
    );

    assert_tokens(&props, "cockpit-dark", 3, true, COCKPIT_DARK);
    assert_tokens(&props, "cockpit-light", 3, false, COCKPIT_LIGHT);
    for &(label, family, dark, expected) in LEGACY_FAMILIES {
        assert_tokens(&props, label, family, dark, expected);
    }
}

// SPEC: R1
#[test]
fn cockpit_wcag_aa_contrast_and_warm_dark_warning() {
    let props = parse_global_props(&ui_file("ui/theme.slint"), "export global Theme");
    let fg_tokens = ["text", "muted", "accent", "success", "warning", "danger"];
    let surfaces = ["bg", "panel", "panel-2"];

    for (label, dark) in [("cockpit-light", false), ("cockpit-dark", true)] {
        for fg_name in fg_tokens {
            let fg = eval_color(&props, fg_name, 3, dark);
            for surf_name in surfaces {
                let surf = eval_color(&props, surf_name, 3, dark);
                let ratio = contrast_ratio(&fg, &surf);
                assert!(
                    ratio >= 4.5,
                    "{label}: {fg_name} ({fg}) on {surf_name} ({surf}) = {ratio:.2}:1 < 4.5:1"
                );
            }
        }
        let accent = eval_color(&props, "accent", 3, dark);
        let contrast = eval_color(&props, "accent-contrast", 3, dark);
        let ratio = contrast_ratio(&contrast, &accent);
        assert!(
            ratio >= 4.5,
            "{label}: accent-contrast ({contrast}) on accent ({accent}) = {ratio:.2}:1 < 4.5:1"
        );
    }

    // Matches `services_ui/tree_check.rs`: dark warning must stay a warm hue.
    let (r, g, b) = parse_rgb(&eval_color(&props, "warning", 3, true));
    assert!(
        i32::from(r) - i32::from(b) > 80 && i32::from(g) - i32::from(b) > 40,
        "cockpit-dark warning RGB({r},{g},{b}) must satisfy warm hue invariant"
    );
}

// SPEC: R1
#[test]
fn cockpit_settings_theme_roundtrips_parse_look_and_toml() {
    for (theme, expected_name, expected_look) in [
        (SettingsTheme::CockpitLight, "cockpit-light", (3, false)),
        (SettingsTheme::CockpitDark, "cockpit-dark", (3, true)),
    ] {
        assert_eq!(SettingsTheme::parse(expected_name), Some(theme));
        assert_eq!(theme.look(), Some(expected_look));
        assert_eq!(
            SettingsTheme::from_look(expected_look.0, expected_look.1),
            theme
        );

        let (mut doc, mut s) = settings::parse("").expect("valid empty toml");
        s.theme = theme;
        let out = settings::render(&mut doc, &s);
        assert!(
            out.contains(&format!("theme = \"{expected_name}\"")),
            "expected theme = \"{expected_name}\" in:\n{out}"
        );
        assert_eq!(
            settings::parse(&out).expect("roundtrip parses").1.theme,
            theme,
            "{out}"
        );
    }
    assert_eq!(SettingsTheme::parse("cockpit"), None);
    assert_eq!(SettingsTheme::parse("cockpit-system"), None);
    assert_eq!(SettingsTheme::System.look(), None);
}

// SPEC: R1
#[test]
fn app_theme_menu_system_default_and_german_po_expose_cockpit() {
    let blocks = menu_item_blocks(&ui_file("ui/app.slint"));
    for (label, dark) in [("Cockpit Light", false), ("Cockpit Dark", true)] {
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
            compact.contains("checked:") && compact.contains("Theme.family==3") && dark_checked,
            "{label}: MenuItem must bind checked to Theme.family == 3 and dark == {flag}:\n{block}"
        );
        assert!(
            compact.contains(&format!("set-look(3,{flag})"))
                && compact.contains(&format!("choose-theme(3,{flag})")),
            "{label}: MenuItem must call set-look(3, {flag}) and choose-theme(3, {flag}):\n{block}"
        );
    }

    let system_block = blocks
        .iter()
        .find(|b| b.contains("@tr(\"System theme\")"))
        .expect("app.slint Theme menu missing System theme MenuItem");
    let sys_compact: String = system_block
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(
        sys_compact.contains("set-look(3,root.system-dark)")
            && !sys_compact.contains("set-look(0,root.system-dark)")
            && sys_compact.contains("follow-system-theme()"),
        "System theme must use set-look(3, root.system-dark):\n{system_block}"
    );

    let shell_po = ui_file("lang/de/shell.po");
    let po = po_de();
    for (msgid, msgstr) in [
        ("Cockpit Light", "Cockpit hell"),
        ("Cockpit Dark", "Cockpit dunkel"),
    ] {
        assert!(
            shell_po.contains(&format!("msgid \"{msgid}\"")),
            "lang/de/shell.po must declare msgid \"{msgid}\""
        );
        assert_eq!(
            po.get(msgid).map(String::as_str),
            Some(msgstr),
            "German translation for {msgid:?}"
        );
    }
}

fn sample_diagram() -> Diagram {
    Diagram {
        title: "cockpit · Dependencies".into(),
        description: "Parity check".into(),
        width: 400.0,
        height: 120.0,
        boxes: vec![DiagramBox {
            x: 20.0,
            y: 20.0,
            w: 140.0,
            h: 28.0,
            label: "core".into(),
            selected: false,
            cyclic: true,
        }],
        edges: vec![DiagramEdge {
            path: "M 20 34 L 160 34".into(),
            kind: EdgeKind::Cyclic,
            dx: 0.0,
            dy: 0.0,
            width: 0.0,
            arrow: true,
        }],
    }
}

// SPEC: R1
#[test]
fn cockpit_svg_export_constants_and_theme_slint_parity() {
    assert_eq!(SvgTheme::of(3, false), SvgTheme::COCKPIT_LIGHT);
    assert_eq!(SvgTheme::of(3, true), SvgTheme::COCKPIT_DARK);
    assert_ne!(SvgTheme::COCKPIT_LIGHT, SvgTheme::COCKPIT_DARK);
    for other in [
        SvgTheme::LIGHT,
        SvgTheme::DARK,
        SvgTheme::SOLARIZED_LIGHT,
        SvgTheme::SOLARIZED_DARK,
        SvgTheme::GRAPHITE_LIGHT,
        SvgTheme::GRAPHITE_DARK,
    ] {
        assert_ne!(SvgTheme::COCKPIT_LIGHT, other);
        assert_ne!(SvgTheme::COCKPIT_DARK, other);
    }
    assert!(
        SvgTheme::COCKPIT_LIGHT
            .cycle
            .eq_ignore_ascii_case("#B91C1C"),
        "COCKPIT_LIGHT.cycle must match AA danger #B91C1C, got {}",
        SvgTheme::COCKPIT_LIGHT.cycle
    );

    let props = parse_global_props(&ui_file("ui/theme.slint"), "export global Theme");
    let sample = sample_diagram();
    for (label, dark, expected) in [
        ("cockpit-light", false, SvgTheme::COCKPIT_LIGHT),
        ("cockpit-dark", true, SvgTheme::COCKPIT_DARK),
    ] {
        for (tok, svg_val, slint_name) in [
            ("bg", expected.bg, "bg"),
            ("panel", expected.panel, "panel-2"),
            ("text", expected.text, "text"),
            ("border", expected.border, "border"),
            ("accent", expected.accent, "accent"),
            ("edge", expected.edge, "edge"),
            ("incoming", expected.incoming, "incoming"),
            ("outgoing", expected.outgoing, "outgoing"),
            ("cycle", expected.cycle, "cycle"),
        ] {
            let slint_val = eval_color(&props, slint_name, 3, dark);
            assert!(
                svg_val.eq_ignore_ascii_case(&slint_val),
                "{label}: svg::Theme.{tok} ({svg_val}) != theme.slint {slint_name} ({slint_val})"
            );
        }
        let xml = svg(&sample, SvgTheme::of(3, dark));
        let doc = roxmltree::Document::parse(&xml).expect("well-formed Cockpit SVG");
        let bg_rect = doc
            .root_element()
            .children()
            .find(|n| n.has_tag_name("rect"))
            .expect("background rect");
        assert_eq!(
            bg_rect.attribute("style"),
            Some(format!("fill:{}", expected.bg).as_str())
        );
        assert!(xml.contains(&format!("stroke:{}", expected.cycle)));
    }
}

// SPEC: R1
#[test]
fn widgets_icons_define_all_13_rail_views_and_command_svg_paths() {
    let widgets = ui_file("ui/widgets.slint");
    let props = parse_global_props(&widgets, "export global Icons");
    let mut distinct = BTreeSet::new();
    for &name in RAIL_ICONS {
        let (is_out, ty, raw) = props
            .get(name)
            .unwrap_or_else(|| panic!("widgets.slint Icons missing `{name}`"));
        assert!(
            *is_out && ty == "string",
            "Icons.{name} must be `out property <string>`"
        );
        let path = raw
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or_else(|| panic!("Icons.{name} must be a string literal, got {raw:?}"))
            .trim();
        assert!(
            path.starts_with(['M', 'm']),
            "Icons.{name} must start with SVG move command M/m, got {path:?}"
        );
        assert!(
            path.chars().any(|c| SVG_DRAW.contains(c)),
            "Icons.{name} must contain SVG path drawing commands, got {path:?}"
        );
        assert!(
            path.chars().all(|c| SVG_VALID.contains(c)),
            "Icons.{name} contains invalid SVG path characters: {path:?}"
        );
        distinct.insert(path.to_string());
    }
    assert_eq!(
        distinct.len(),
        RAIL_ICONS.len(),
        "all 14 rail/command Icons must have distinct SVG paths"
    );
    let compact: String = strip_comments(&widgets)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(
        compact.contains("viewbox-width:24;") && compact.contains("viewbox-height:24;"),
        "Icon component in widgets.slint must keep 24x24 viewbox"
    );
}
