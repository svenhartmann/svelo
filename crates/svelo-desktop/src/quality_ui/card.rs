//! One record of a section as the window shows it: the web viewer's
//! `.engineering-card` with paragraphs, `<details>` and "Locate" buttons.

use std::collections::BTreeSet;

use crate::tab_support::Texts;

/// How an item renders (`QualityItem.kind` in `quality_cards.slint`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text = 0,
    Muted = 1,
    /// Small muted text (`<small class="muted">`).
    Small = 2,
    /// Monospace path (`.path`, `.inspector-full-name`).
    Path = 3,
    /// Preformatted (`<pre>`).
    Pre = 4,
    /// Highlighted verdict (`.detail-verdict`).
    Verdict = 5,
    /// Sub-heading (`<h4>`).
    Heading = 6,
    /// "Locate in graph" button for `node`.
    Locate = 7,
    /// Collapsible `<details>`: `text` is the summary, `lines` the body.
    Details = 8,
    /// Share bar (`.knowledge-bar`), `value` in 0..=1.
    Bar = 9,
    /// The card's metric grid (`.quality-metric-grid`).
    Metrics = 10,
    /// The cohesion card's group buttons.
    Groups = 11,
    /// Link button: `text` opens `node`, an http(s) URL, in the browser.
    Link = 12,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub kind: Kind,
    pub text: String,
    pub node: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub kind: Kind,
    pub text: String,
    pub node: String,
    pub value: f32,
    pub lines: Vec<Line>,
}

/// A structured label/value KPI tile rendered in a card's `Kind::Metrics` slot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetricItem {
    pub label: String,
    pub value: String,
}

/// A cohesion group button.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub index: usize,
    pub label: String,
    pub files: String,
    pub active: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    /// Identity for callbacks (package node, class id).
    pub key: String,
    pub title: String,
    /// Full name shown on hover.
    pub full: String,
    /// Optional status/severity badge in the card header.
    pub badge: String,
    /// Badge and optional left accent variant (`"danger"|"warning"|"accent"|"success"|""`).
    pub badge_variant: String,
    /// Heading button (cohesion "Inspect groups" / "Selected").
    pub action: String,
    pub pressed: bool,
    pub items: Vec<Item>,
    pub metrics: Vec<String>,
    pub metric_items: Vec<MetricItem>,
    pub groups: Vec<Group>,
    pub more_groups: bool,
}

/// Web texts are shortened at 4096 characters (`engineeringText`).
const MAX_TEXT: usize = 4096;

pub fn short(text: &str) -> String {
    match text.char_indices().nth(MAX_TEXT) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_string(),
    }
}

impl Card {
    /// The card as one tooltip text: paragraphs apart, a `<details>`
    /// summary above its lines; buttons and bars have no text to show.
    pub fn plain_text(&self) -> String {
        let paragraph = |i: &Item| match i.kind {
            Kind::Locate | Kind::Link | Kind::Bar | Kind::Metrics | Kind::Groups => None,
            Kind::Details => Some(
                std::iter::once(i.text.as_str())
                    .chain(i.lines.iter().map(|l| l.text.as_str()))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => Some(i.text.clone()),
        };
        let parts: Vec<String> = self.items.iter().filter_map(paragraph).collect();
        parts.join("\n\n")
    }
}

impl Line {
    pub fn new(kind: Kind, text: impl AsRef<str>) -> Self {
        Line {
            kind,
            text: short(text.as_ref()),
            node: String::new(),
        }
    }
}

/// Card builder; `nodes` are the source graph's names ("Locate" needs one).
pub struct Builder<'a> {
    pub lang: &'a Texts,
    pub nodes: &'a BTreeSet<String>,
    pub card: Card,
}

impl<'a> Builder<'a> {
    pub fn new(lang: &'a Texts, nodes: &'a BTreeSet<String>, title: impl Into<String>) -> Self {
        let title = title.into();
        Builder {
            lang,
            nodes,
            card: Card {
                full: title.clone(),
                title,
                ..Card::default()
            },
        }
    }

    pub fn push(&mut self, kind: Kind, text: impl AsRef<str>) -> &mut Self {
        let text = text.as_ref();
        self.card.items.push(Item {
            kind,
            text: short(text),
            node: String::new(),
            value: 0.0,
            lines: Vec::new(),
        });
        if text.chars().count() > MAX_TEXT {
            let note = self
                .lang
                .t("Text shortened; full evidence is included in the export.");
            self.push(Kind::Small, note);
        }
        self
    }

    pub fn details(&mut self, summary: impl Into<String>, lines: Vec<Line>) -> &mut Self {
        self.card.items.push(Item {
            kind: Kind::Details,
            text: summary.into(),
            node: String::new(),
            value: 0.0,
            lines,
        });
        self
    }

    pub fn bar(&mut self, value: f64) -> &mut Self {
        self.push(Kind::Bar, "");
        if let Some(item) = self.card.items.last_mut() {
            item.value = value.clamp(0.0, 1.0) as f32;
        }
        self
    }

    /// A button that opens `url` (already checked) in the browser.
    pub fn link(&mut self, text: &str, url: &str) -> &mut Self {
        self.push(Kind::Link, text);
        if let Some(item) = self.card.items.last_mut() {
            item.node = url.into();
        }
        self
    }

    /// `engineeringLocate`: only for nodes of the source graph.
    pub fn locate(&mut self, node: Option<&str>) -> &mut Self {
        if let Some(line) = locate(self.lang, self.nodes, node) {
            self.card.items.push(Item {
                kind: Kind::Locate,
                text: line.text,
                node: line.node,
                value: 0.0,
                lines: Vec::new(),
            });
        }
        self
    }

    pub fn done(self) -> Card {
        self.card
    }
}

/// A "Locate in graph" line, if `node` is in the source graph.
pub fn locate(lang: &Texts, nodes: &BTreeSet<String>, node: Option<&str>) -> Option<Line> {
    let node = node.filter(|n| nodes.contains(*n))?;
    Some(Line {
        kind: Kind::Locate,
        text: lang.t("Locate in graph").into(),
        node: node.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The status line's "?" shows the notes as one tooltip text, as the
    /// web's `bindExplanation` joins `#engineering-note`'s children.
    #[test]
    fn plain_text_joins_paragraphs_and_keeps_details_lines() {
        let lang = Texts::default();
        let nodes = BTreeSet::from(["a".to_string()]);
        let mut b = Builder::new(&lang, &nodes, "");
        b.push(Kind::Muted, "Original analysis.")
            .push(Kind::Text, "Classes × metrics.")
            .details(
                "Coverage",
                vec![Line::new(Kind::Muted, "one"), Line::new(Kind::Text, "two")],
            )
            .push(Kind::Pre, "svelo quality import")
            .locate(Some("a"))
            .bar(0.5);
        assert_eq!(
            b.done().plain_text(),
            "Original analysis.\n\nClasses × metrics.\n\nCoverage\none\ntwo\n\nsvelo quality import"
        );
    }

    fn strip_slint_comments(src: &str) -> String {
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

    fn extract_slint_block<'a>(src: &'a str, header: &str) -> &'a str {
        let start = src
            .find(header)
            .unwrap_or_else(|| panic!("missing `{header}` in slint source"));
        let open = src[start..]
            .find('{')
            .map(|i| start + i)
            .unwrap_or_else(|| panic!("missing opening `{{` for `{header}`"));
        let (mut depth, mut in_str, mut esc) = (0usize, false, false);
        for (rel, ch) in src[open..].char_indices() {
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
                        return &src[start..open + rel + ch.len_utf8()];
                    }
                }
                _ => {}
            }
        }
        panic!("unterminated block for `{header}`");
    }

    fn contains_ident(src: &str, needle: &str) -> bool {
        let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
        let bytes = src.as_bytes();
        src.match_indices(needle).any(|(pos, _)| {
            let before_ok = pos == 0 || !is_ident(bytes[pos - 1]);
            let end = pos + needle.len();
            let after_ok = end == bytes.len() || !is_ident(bytes[end]);
            before_ok && after_ok
        })
    }

    // SPEC: R4
    #[test]
    fn card_metric_items_and_badges_default_empty_and_keep_plain_text() {
        let empty = Card::default();
        assert!(empty.metric_items.is_empty());
        assert!(empty.badge.is_empty());
        assert!(empty.badge_variant.is_empty());
        assert!(empty.metrics.is_empty());

        let lang = Texts::default();
        let nodes = BTreeSet::new();
        let mut b = Builder::new(&lang, &nodes, "Static testability summary");
        assert!(b.card.metric_items.is_empty());
        assert!(b.card.badge.is_empty());
        assert!(b.card.badge_variant.is_empty());

        let first = MetricItem {
            label: "Production modules".into(),
            value: "12".into(),
        };
        let second = MetricItem {
            label: "Modules with tests".into(),
            value: "9".into(),
        };
        b.card.metric_items = vec![first.clone(), second.clone()];
        b.card.badge = "warning".into();
        b.card.badge_variant = "warning".into();
        b.card.metrics = vec!["WMC: 11".into()];
        b.push(Kind::Metrics, "").push(Kind::Text, "Body.");
        let card = b.done();

        assert_eq!(card.metric_items, vec![first, second]);
        assert_eq!(card.badge, "warning");
        assert_eq!(card.badge_variant, "warning");
        assert_eq!(card.metrics, vec!["WMC: 11"]);
        assert_eq!(card.plain_text(), "Body.");
    }

    // SPEC: R4
    #[test]
    fn quality_cards_and_start_kpis_slint_expose_r4_metrics_badges_and_elevation() {
        let ui_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../svelo-desktop-ui/ui");
        let qc_raw =
            std::fs::read_to_string(ui_dir.join("quality_cards.slint")).expect("quality_cards");
        let qc = strip_slint_comments(&qc_raw);

        let metric_struct: String = extract_slint_block(&qc, "export struct QualityMetric")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(
            metric_struct.contains("label:string") && metric_struct.contains("value:string"),
            "QualityMetric must declare label and value strings: {metric_struct}"
        );

        let card_struct: String = extract_slint_block(&qc, "export struct QualityCard")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        for field in [
            "metrics:[string]",
            "metric-items:[QualityMetric]",
            "badge:string",
            "badge-variant:string",
        ] {
            assert!(
                card_struct.contains(field),
                "QualityCard missing `{field}` in: {card_struct}"
            );
        }

        let card_view = extract_slint_block(&qc, "export component QualityCardView");
        for needle in [
            "Theme.card-shadow",
            "drop-shadow-blur",
            "Theme.radius",
            "card.badge",
            "card.badge-variant",
            "card.metric-items",
            "card.metrics",
        ] {
            assert!(
                card_view.contains(needle),
                "QualityCardView must reference `{needle}`"
            );
        }
        assert!(
            contains_ident(card_view, "Badge"),
            "QualityCardView must render Badge when card.badge is non-empty"
        );
        for token in [
            "Theme.panel-2",
            "Theme.radius-sm",
            "3px",
            "\"danger\"",
            "\"warning\"",
            "\"accent\"",
            "\"success\"",
        ] {
            assert!(
                qc.contains(token),
                "quality_cards.slint missing R4 styling token `{token}`"
            );
        }

        let start_raw =
            std::fs::read_to_string(ui_dir.join("start_kpis.slint")).expect("start_kpis");
        let start = strip_slint_comments(&start_raw);
        let kpi_card = extract_slint_block(&start, "component KpiCard");
        assert!(
            contains_ident(kpi_card, "Theme.panel"),
            "KpiCard must elevate onto Theme.panel (not only Theme.panel-2)"
        );
        assert!(
            kpi_card.contains("Theme.card-shadow") && kpi_card.contains("drop-shadow-blur"),
            "KpiCard must apply Theme.card-shadow and drop-shadow-blur"
        );
        assert!(
            kpi_card.contains("3px"),
            "KpiCard must render a 3px accent strip on the health card"
        );
    }
}
