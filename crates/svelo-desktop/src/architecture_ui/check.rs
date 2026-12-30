//! Pixel check of the Architecture tab in a narrow split pane: the page
//! fits the pane. The download buttons flow into further rows, long texts
//! wrap and the diagrams scale or scroll inside their own boxes, so the
//! chapter panel keeps its right border in view instead of being widened
//! beyond the pane, where it would be clipped and scroll sideways. And
//! the panel is as tall as its wrapped blocks: none is drawn below it.

use std::rc::Rc;

use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::{ComponentHandle, Model, ModelRc, PhysicalSize, SharedString, StyledText, VecModel};

slint::slint! {
    import { ArchitectureView, ArchitectureData } from "../svelo-desktop-ui/ui/architecture_view.slint";
    import { Theme } from "../svelo-desktop-ui/ui/theme.slint";
    export { ArchitectureData, Theme }
    export component Page inherits Window {
        in property <length> page-w: 380px;
        in property <length> page-h: 3000px;
        out property <length> view-w: view.width;
        width: root.page-w;
        height: root.page-h;
        // The diagrams on their tab open, so they are checked too.
        view := ArchitectureView { width: 100%; height: 100%; map-open: true; figures-open: true; }
    }
}

const W: usize = 380;
const H: usize = 3000;
const WIDE_W: usize = 1280;
const WIDE_H: usize = 1200;
/// The page's right padding (`Theme.page-pad`).
const PAD: usize = 16;
const LONG: &str = "A long sentence about the building blocks of this project that has to wrap in a narrow pane, as the German text does.";

thread_local! {
    static ACTIVE_WINDOW: std::cell::RefCell<Option<Rc<MinimalSoftwareWindow>>> =
        const { std::cell::RefCell::new(None) };
}

struct Pixels;

impl slint::platform::Platform for Pixels {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        ACTIVE_WINDOW.with(|slot| {
            slot.borrow()
                .clone()
                .ok_or_else(|| slint::PlatformError::Other("no active software window".into()))
                .map(|w| w as Rc<dyn slint::platform::WindowAdapter>)
        })
    }
}

fn software_window(w: usize, h: usize) -> Rc<MinimalSoftwareWindow> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(w as u32, h as u32));
    ACTIVE_WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone()));
    let _ = slint::platform::set_platform(Box::new(Pixels));
    window
}

fn rows<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

fn level(scope: i32, level: i32, label: &str) -> ArcLevelItem {
    ArcLevelItem {
        scope,
        level,
        label: label.into(),
        current: level == 3,
    }
}

fn card(index: i32, x: f32) -> ArcCard {
    ArcCard {
        index,
        x,
        y: 20.0,
        w: 220.0,
        h: 90.0,
        name1: "svelo-engine".into(),
        files: 12,
        ..Default::default()
    }
}

/// A package map on level 3, wider than the pane, with a selection.
fn map() -> ArcMap {
    ArcMap {
        kind: 0,
        level: 3,
        levels: rows(vec![
            level(-1, 1, "Project overview"),
            level(1, 2, "svelo-engine"),
        ]),
        crumbs: rows(vec![
            level(-1, 1, "Project overview"),
            level(1, 2, "svelo-engine"),
            level(2, 3, "svelo-engine/src/report"),
        ]),
        scopes: rows(vec![SharedString::from("Project overview")]),
        total: 1732,
        internal: 1350,
        cycles: KpiItem {
            value: "0".into(),
            label: "Package cycles".into(),
            ..Default::default()
        },
        cards: rows(vec![card(0, 20.0), card(1, 600.0)]),
        lines: rows(vec![ArcLine {
            path: "M 240 60 L 600 60".into(),
            count: 3,
            ..Default::default()
        }]),
        dw: 840.0,
        dh: 140.0,
        selected_name: "svelo-engine/src/report/arc42".into(),
        selected_path: "crates/svelo-engine/src/report/arc42".into(),
        selected_action: 1,
        relation_total: 1,
        ..Default::default()
    }
}

fn figure() -> ArcFigure {
    ArcFigure {
        id: "context".into(),
        title: "Context diagram of the project and its neighbours".into(),
        note: LONG.into(),
        shown: true,
        cards: rows(vec![card(0, 20.0), card(1, 1000.0)]),
        dw: 1240.0,
        dh: 140.0,
        legend: LONG.into(),
        ..Default::default()
    }
}

fn block(kind: i32, text: &str) -> ArcBlock {
    ArcBlock {
        kind,
        level: 2,
        plain: text.into(),
        text: StyledText::from_plain_text(text),
        ..Default::default()
    }
}

fn model() -> ArchitectureModel {
    ArchitectureModel {
        state: 1,
        chapters: rows(
            (1..=12)
                .map(|n| ArcChapter {
                    number: n,
                    label: format!("{n:02}").into(),
                    title: "Chapter".into(),
                })
                .collect(),
        ),
        chapter: 5,
        chapter_title: "5. Building block view".into(),
        chapter_note: LONG.into(),
        // Heading, paragraphs, list items and code, each wrapping.
        blocks: rows([0, 1, 1, 2, 2, 5].iter().map(|&k| block(k, LONG)).collect()),
        map: map(),
        map_id: "packages".into(),
        map_title: "Packages".into(),
        map_shown: true,
        figures: rows(vec![figure()]),
        saved: "/a/very/long/path/to/the/project/folder/arc42-05.md".into(),
        ..Default::default()
    }
}

fn frame_wh(window: &MinimalSoftwareWindow, w: usize, h: usize) -> Vec<PremultipliedRgbaColor> {
    let mut buf = vec![PremultipliedRgbaColor::default(); w * h];
    window.request_redraw();
    window.draw_if_needed(|r| {
        r.render(&mut buf, w);
    });
    buf
}

fn frame(window: &MinimalSoftwareWindow) -> Vec<PremultipliedRgbaColor> {
    frame_wh(window, W, H)
}

fn same(a: &PremultipliedRgbaColor, b: &PremultipliedRgbaColor) -> bool {
    (a.red, a.green, a.blue) == (b.red, b.green, b.blue)
}

/// Asserts that nothing is drawn in the page's right padding.
fn fits_wh(buf: &[PremultipliedRgbaColor], w: usize, h: usize, ctx: &str) {
    let bg = buf[(h - 2) * w + w - 2];
    let ink = (0..h)
        .flat_map(|y| (w - PAD + 2..w).map(move |x| (x, y)))
        .find(|&(x, y)| !same(&buf[y * w + x], &bg));
    assert_eq!(ink, None, "{ctx}: drawn in the page's right padding");
}

fn fits(buf: &[PremultipliedRgbaColor]) {
    fits_wh(buf, W, H, "narrow");
}

/// The rows (first, last) of the chapter panel's right border: the
/// longest run of one colour in the column left of the page's right
/// padding that is neither the background nor the colour left of it (a
/// panel widened beyond the pane shows its fill and content there).
fn right_border(buf: &[PremultipliedRgbaColor]) -> (usize, usize) {
    let x = W - PAD - 1;
    let bg = buf[(H - 2) * W + W - 2];
    let line = |y: usize| {
        let p = &buf[y * W + x];
        !same(p, &bg) && !same(p, &buf[y * W + x - 1])
    };
    let mut best = (0, 0);
    let mut start = 0;
    for y in 1..H {
        if !line(y) || !same(&buf[(y - 1) * W + x], &buf[y * W + x]) {
            start = y;
        } else if y - start > best.1 - best.0 {
            best = (start, y);
        }
    }
    best
}

/// `ARCH_CHECK_PNG=<file>` saves the frame of tab `tab` as `<file>.<tab>.png`, to look at the layout.
fn save(buf: &[PremultipliedRgbaColor], tab: usize) {
    let Ok(path) = std::env::var("ARCH_CHECK_PNG") else {
        return;
    };
    let file = std::fs::File::create(format!("{path}.{tab}.png")).expect("png file");
    let mut enc = png::Encoder::new(file, W as u32, H as u32);
    enc.set_color(png::ColorType::Rgba);
    let data: Vec<u8> = buf
        .iter()
        .flat_map(|p| [p.red, p.green, p.blue, 255])
        .collect();
    enc.write_header()
        .and_then(|mut w| w.write_image_data(&data))
        .expect("png");
}

/// Quality goals view populated with long texts, breaches, KPIs, gaps, and findings.
fn goals_model() -> ArchitectureModel {
    let goal = ArcGoal {
        name: "Maintainable and fault-tolerant core services across bounded modules".into(),
        priority: "P0".into(),
        attribute: "Performance efficiency".into(),
        sub_attribute: "Resource utilization".into(),
        scope: "crates/svelo-engine/src/quality_goals/**".into(),
        scenario: LONG.into(),
        enforce: true,
        status: "findings".into(),
        threshold_breaches: rows(vec![ArcGoalBreach {
            metric: "max_p95_latency_ms".into(),
            actual: "420.5".into(),
            limit: "250".into(),
            message: LONG.into(),
        }]),
        kpis: rows(vec![SharedString::from("coverage.coverage_percent: 82.5")]),
        kpi_items: rows(vec![ArcGoalKpi {
            label: "Coverage percent".into(),
            value: "82.5".into(),
        }]),
        evidence_sources: rows(vec![
            SharedString::from("✓ Static analysis"),
            SharedString::from("– Runtime profile"),
        ]),
        source_items: rows(vec![
            ArcGoalSource {
                label: "Static analysis".into(),
                present: true,
            },
            ArcGoalSource {
                label: "Runtime profile".into(),
                present: false,
            },
        ]),
        gaps: rows(vec![SharedString::from(LONG)]),
        findings: rows(vec![ArcGoalFinding {
            id: "layer-violation-core-domain".into(),
            severity: "error".into(),
            message: LONG.into(),
            file: "crates/svelo-engine/src/quality_goals.rs".into(),
            line: 42,
            location: "crates/svelo-engine/src/quality_goals.rs:42".into(),
        }]),
    };
    ArchitectureModel {
        state: 1,
        chapters: model().chapters,
        goals_view: true,
        goals: ArcGoals {
            configured: true,
            goals_count: 1,
            no_findings_count: 0,
            findings_count: 1,
            unassessed_count: 0,
            goals: rows(vec![goal]),
        },
        ..Default::default()
    }
}

/// ADR drift view populated with long titles, statuses, and guards.
fn adr_model() -> ArchitectureModel {
    let adr = ArcAdr {
        id: "ADR-0042".into(),
        title: "Keep domain models isolated from infrastructure adapters across crates".into(),
        decision_status: "accepted".into(),
        status: "drifted".into(),
        adr_file: "docs/adr/0042-domain-isolation.md".into(),
        guards: rows(vec![
            ArcAdrGuard {
                guard: "layer:domain".into(),
                status: "violated".into(),
                reason: LONG.into(),
                file: "crates/svelo-engine/src/adr_drift.rs".into(),
                line: 42,
                location: "crates/svelo-engine/src/adr_drift.rs:42".into(),
            },
            ArcAdrGuard {
                guard: "rule:clean-architecture/no-cycles".into(),
                status: "missing_rule".into(),
                reason: "Rule not enabled in config".into(),
                file: SharedString::new(),
                line: 1,
                location: SharedString::new(),
            },
        ]),
    };
    ArchitectureModel {
        state: 1,
        chapters: model().chapters,
        adr_view: true,
        adr: ArcAdrReport {
            configured: true,
            total: 1,
            enforced: 0,
            drifted: 1,
            paper_adr: 0,
            unmeasured: 0,
            superseded: 0,
            decisions: rows(vec![adr]),
        },
        ..Default::default()
    }
}

/// The page with `model`, its chapter tabs (0 the text, 1 the diagrams),
/// the quality goals page (2), and the ADR drift page (3) drawn in sequence.
fn render(model: ArchitectureModel) -> [Vec<PremultipliedRgbaColor>; 4] {
    let window = software_window(W, H);
    let page = Page::new().expect("component");
    page.show().expect("shown");
    page.global::<ArchitectureData>().set_model(model);
    let text_buf = {
        page.global::<ArchitectureData>().set_chapter_tab(0);
        frame(&window)
    };
    let diag_buf = {
        page.global::<ArchitectureData>().set_chapter_tab(1);
        frame(&window)
    };
    page.global::<ArchitectureData>().set_model(goals_model());
    let goals_buf = frame(&window);
    page.global::<ArchitectureData>().set_model(adr_model());
    let adr_buf = frame(&window);
    [text_buf, diag_buf, goals_buf, adr_buf]
}

/// Asserts that nothing is drawn in the gap between the chapter panel's
/// bottom and the line below it (the layout's 18 px spacing). `bottom`
/// is where the right border ends, above the 12 px corner.
fn encloses_its_blocks(buf: &[PremultipliedRgbaColor], bottom: usize) {
    let bg = buf[(H - 2) * W + W - 2];
    let ink = (bottom + 15..bottom + 27)
        .flat_map(|y| (90..W - PAD - 2).map(move |x| (x, y)))
        .find(|&(x, y)| !same(&buf[y * W + x], &bg));
    assert_eq!(ink, None, "drawn below the panel's bottom at {bottom}");
}

/// On both chapter tabs the panel ends at the pane's right edge, where
/// its border is drawn top to bottom: the content did not widen it. Its
/// blocks and diagrams, which wrap into many lines there, stay inside it.
#[test]
fn the_page_fits_a_narrow_pane() {
    for (tab, buf) in render(model()).iter().enumerate() {
        save(buf, tab);
        fits(buf);
        let (top, bottom) = right_border(buf);
        assert!(
            bottom - top > 600,
            "tab {tab}: the panel's right border, rows {top}..{bottom}"
        );
        encloses_its_blocks(buf, bottom);
    }
}

fn ui_file(rel: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../svelo-desktop-ui")
        .join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Remove `//` and `/* ... */` comments while preserving `"..."` string literals.
fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut in_str = false;
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            if c == '\\' {
                if let Some(esc) = chars.next() {
                    out.push(esc);
                }
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
        } else if c == '/' && chars.peek() == Some(&'/') {
            for next in chars.by_ref() {
                if next == '\n' {
                    out.push('\n');
                    break;
                }
            }
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(next) = chars.next() {
                if next == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Index of the `}` matching the `{` at `open` (skipping string literals).
fn matching_brace(src: &str, open: usize) -> usize {
    let bytes = src.as_bytes();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'{' if !in_str => depth += 1,
            b'}' if !in_str => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    panic!("unclosed `{{` at byte {open}");
}

/// Slice strictly inside the `{ ... }` block following `needle`.
fn brace_block<'a>(src: &'a str, needle: &str) -> &'a str {
    let at = src
        .find(needle)
        .unwrap_or_else(|| panic!("missing `{needle}` in Slint source"));
    let open = src[at..]
        .find('{')
        .map(|i| at + i)
        .unwrap_or_else(|| panic!("missing `{{` after `{needle}`"));
    &src[open + 1..matching_brace(src, open)]
}

/// Slice strictly inside the `{ ... }` block immediately enclosing byte offset `target`.
fn enclosing_block(src: &str, target: usize) -> &str {
    let bytes = src.as_bytes();
    let mut opens = Vec::new();
    let mut in_str = false;
    let mut i = 0;
    while i < target {
        match bytes[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'{' if !in_str => opens.push(i),
            b'}' if !in_str => {
                opens.pop();
            }
            _ => {}
        }
        i += 1;
    }
    let open = opens
        .pop()
        .unwrap_or_else(|| panic!("no enclosing `{{ ... }}` for offset {target}"));
    &src[open + 1..matching_brace(src, open)]
}

/// Top-level `prop: <expr>;` inside a component/block body (ignoring child blocks).
fn top_level_prop(body: &str, prop: &str) -> Option<String> {
    let prefix = format!("{prop}:");
    let bytes = body.as_bytes();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'{' if !in_str => depth += 1,
            b'}' if !in_str => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    start = i + 1;
                }
            }
            b';' if !in_str && depth == 0 => {
                let stmt = body[start..i].trim();
                if let Some(rest) = stmt.strip_prefix(&prefix) {
                    return Some(rest.trim().to_string());
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// True if a top-level `animate ... { ... }` block on the component animates `background`.
fn has_top_level_animate_background(body: &str) -> bool {
    let bytes = body.as_bytes();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'{' if !in_str => {
                if depth == 0 {
                    let head = body[start..i].trim();
                    if head.starts_with("animate ") && head.contains("background") {
                        return true;
                    }
                }
                depth += 1;
            }
            b'}' if !in_str => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    start = i + 1;
                }
            }
            b';' if !in_str && depth == 0 => start = i + 1,
            _ => {}
        }
        i += 1;
    }
    false
}

/// First double-quoted string literal inside `s`.
fn first_string_literal(s: &str) -> Option<String> {
    let open = s.find('"')?;
    let rest = &s[open + 1..];
    let close = rest.find('"')?;
    Some(rest[..close].to_string())
}

/// Parse top-level `ViewBarTab` groups and `Divider` count inside `tabs := HorizontalLayout`.
fn parse_view_bar_groups(tabs_body: &str) -> (Vec<Vec<String>>, usize) {
    let bytes = tabs_body.as_bytes();
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut dividers = 0usize;
    let mut start = 0usize;
    let mut in_str = false;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b';' if !in_str => start = i + 1,
            b'{' if !in_str => {
                let head = tabs_body[start..i].trim();
                let close = matching_brace(tabs_body, i);
                let inner = &tabs_body[i + 1..close];
                if head.ends_with("ViewBarTab") {
                    let view = top_level_prop(inner, "view")
                        .and_then(|v| first_string_literal(&v))
                        .unwrap_or_else(|| panic!("ViewBarTab missing view property:\n{inner}"));
                    current.push(view);
                } else if head.ends_with("Divider") || inner.contains("Divider") {
                    dividers += 1;
                    groups.push(std::mem::take(&mut current));
                }
                i = close;
                start = close + 1;
            }
            _ => {}
        }
        i += 1;
    }
    groups.push(current);
    (groups, dividers)
}

/// Evaluate `header.bar(pad)` into `(has_m_labels, pad_coeff, fixed_px)`.
fn eval_bar_expr(bar_body: &str) -> (bool, u32, u32) {
    let trimmed = bar_body.trim();
    let trimmed = trimmed.strip_prefix("return").unwrap_or(trimmed).trim();
    let trimmed = trimmed.strip_suffix(';').unwrap_or(trimmed);
    let expr = compact(trimmed);
    let (mut has_labels, mut pad_coeff, mut fixed_px) = (false, 0u32, 0u32);
    for term in expr.split('+') {
        if term == "m-labels.preferred-width" {
            has_labels = true;
            continue;
        }
        let factors: Vec<&str> = term.split('*').collect();
        if factors.contains(&"pad") {
            let coeff: u32 = factors
                .iter()
                .filter(|&&f| f != "pad")
                .map(|f| {
                    f.parse::<u32>()
                        .unwrap_or_else(|_| panic!("bad pad factor `{f}` in `{expr}`"))
                })
                .product();
            pad_coeff += coeff;
        } else {
            let prod: u32 = factors
                .iter()
                .map(|f| {
                    let digits = f.strip_suffix("px").unwrap_or(f);
                    digits
                        .parse::<u32>()
                        .unwrap_or_else(|_| panic!("bad px factor `{f}` in `{expr}`"))
                })
                .product();
            fixed_px += prod;
        }
    }
    (has_labels, pad_coeff, fixed_px)
}

/// True if `needle` inside `block` sits under an enclosing header matching `guard` (compact).
fn is_guarded_by(block: &str, needle: &str, guard: &str) -> bool {
    let Some(target) = block.find(needle) else {
        return false;
    };
    let bytes = block.as_bytes();
    let mut headers: Vec<String> = Vec::new();
    let mut start = 0usize;
    let mut in_str = false;
    let mut i = 0usize;
    while i < target {
        match bytes[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'{' if !in_str => {
                headers.push(compact(&block[start..i]));
                start = i + 1;
            }
            b'}' if !in_str => {
                headers.pop();
                start = i + 1;
            }
            b';' if !in_str => start = i + 1,
            _ => {}
        }
        i += 1;
    }
    headers.push(compact(&block[start..target]));
    headers.iter().any(|h| h.contains(guard))
}

/// Collect every `{ ... }` body of instantiations named `component_name` in `src`.
fn component_blocks<'a>(src: &'a str, component_name: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel) = src[pos..].find(component_name) {
        let start = pos + rel;
        let before_ok = start == 0
            || !src.as_bytes()[start - 1].is_ascii_alphanumeric()
                && src.as_bytes()[start - 1] != b'_';
        let after = start + component_name.len();
        let rest = &src[after..];
        let trimmed = rest.trim_start();
        if before_ok && trimmed.starts_with('{') {
            let open = after + (rest.len() - trimmed.len());
            let close = matching_brace(src, open);
            out.push(&src[open + 1..close]);
            pos = close + 1;
        } else {
            pos = after;
        }
    }
    out
}

/// Verify an elevated active tab component (`DocTab` or `ViewTabChip`).
fn assert_elevated_tab(rel: &str, component_header: &str) {
    let src = strip_comments(&ui_file(rel));
    let body = brace_block(&src, component_header);
    let bg = top_level_prop(body, "background")
        .unwrap_or_else(|| panic!("{rel} `{component_header}` missing top-level `background:`"));
    assert!(
        compact(&bg).contains("active?Theme.panel:"),
        "{rel} `{component_header}` must elevate active tab with Theme.panel, got: {bg}"
    );
    let bw = top_level_prop(body, "border-width")
        .unwrap_or_else(|| panic!("{rel} `{component_header}` missing `border-width:`"));
    assert!(
        bw.contains("1px"),
        "{rel} `{component_header}` must keep 1px border on active tab, got: {bw}"
    );
    let bc = top_level_prop(body, "border-color")
        .unwrap_or_else(|| panic!("{rel} `{component_header}` missing `border-color:`"));
    assert!(
        bc.contains("Theme.border"),
        "{rel} `{component_header}` must use Theme.border, got: {bc}"
    );
    let blur = top_level_prop(body, "drop-shadow-blur")
        .unwrap_or_else(|| panic!("{rel} `{component_header}` missing `drop-shadow-blur:`"));
    let blur_c = compact(&blur);
    assert!(
        blur_c.contains("active?") && blur_c.contains("4px"),
        "{rel} `{component_header}` must set active drop-shadow-blur to 4px, got: {blur}"
    );
    let shadow = top_level_prop(body, "drop-shadow-color")
        .unwrap_or_else(|| panic!("{rel} `{component_header}` missing `drop-shadow-color:`"));
    assert!(
        shadow.contains("Theme.card-shadow"),
        "{rel} `{component_header}` must use Theme.card-shadow, got: {shadow}"
    );
    assert!(
        has_top_level_animate_background(body),
        "{rel} `{component_header}` must animate background on hover"
    );
}

// SPEC: R2
#[test]
fn top_view_bar_groups_width_math_and_track_background() {
    let src = strip_comments(&ui_file("ui/app.slint"));
    let header = brace_block(&src, "header := Rectangle");

    let tabs = brace_block(header, "tabs := HorizontalLayout");
    let (groups, dividers) = parse_view_bar_groups(tabs);
    let expected: Vec<Vec<&str>> = vec![
        vec!["start", "architecture"],
        vec!["graph", "dsm", "calls"],
        vec![
            "services", "database", "runtime", "screens", "access", "domain",
        ],
        vec!["quality", "security"],
    ];
    let got: Vec<Vec<&str>> = groups
        .iter()
        .map(|g| g.iter().map(String::as_str).collect())
        .collect();
    assert_eq!(
        dividers, 3,
        "app.slint tabs must have 3 Divider separators for 4 logical groups, got {dividers}: {got:?}"
    );
    assert_eq!(
        got, expected,
        "app.slint view bar must define the 4 logical groups"
    );

    let bar = brace_block(header, "pure function bar(");
    let bar_c = compact(bar);
    assert!(
        bar_c.contains("13*pad"),
        "header.bar(pad) must multiply pad by 13 tabs, got: {}",
        bar.trim()
    );
    let (has_labels, pad_coeff, fixed_px) = eval_bar_expr(bar);
    assert!(
        has_labels,
        "header.bar(pad) must include m-labels.preferred-width"
    );
    assert_eq!(pad_coeff, 13, "header.bar(pad) pad coefficient must be 13");
    let expected_px = 8 + 15 * 2 + 3 * 9;
    assert_eq!(
        fixed_px,
        expected_px,
        "header.bar(pad) fixed width must match padding (8px) + 15 gaps (15*2px) + 3 dividers (3*9px) = {expected_px}px, got {fixed_px}px in: {}",
        bar.trim()
    );

    let tabs_pos = header
        .find("tabs := HorizontalLayout")
        .expect("tabs layout in header");
    let track = enclosing_block(header, tabs_pos);
    let track_bg = top_level_prop(track, "background").expect("tab track background");
    assert_eq!(
        track_bg, "Theme.panel-2",
        "app.slint view bar track must use Theme.panel-2 as background"
    );
}

// SPEC: R2
#[test]
fn active_doc_and_pane_tabs_are_elevated() {
    assert_elevated_tab(
        "ui/documents_strip.slint",
        "component DocTab inherits Rectangle",
    );
    assert_elevated_tab("ui/panes.slint", "component ViewTabChip inherits Rectangle");
}

// SPEC: R2
#[test]
fn architecture_sidebar_uses_icons_section_headings_and_german_translations() {
    let src = strip_comments(&ui_file("ui/architecture_view.slint"));
    let btn = brace_block(&src, "component ChapterButton inherits Rectangle");
    let btn_c = compact(btn);
    assert!(
        btn_c.contains("inproperty<string>icon"),
        "ChapterButton must declare `in property <string> icon;`"
    );
    assert_eq!(
        top_level_prop(btn, "border-radius").as_deref(),
        Some("Theme.radius-sm"),
        "ChapterButton must use Theme.radius-sm"
    );
    assert!(
        btn_c.contains("width:3px") && btn_c.contains("background:Theme.accent"),
        "ChapterButton must keep its 3px left Theme.accent indicator"
    );
    assert!(
        btn_c.contains("icon!=\"\"") && btn_c.contains("icon==\"\""),
        "ChapterButton must render Icon when icon != \"\" and chapter label text when icon == \"\""
    );
    let icon_body = brace_block(btn, "Icon");
    let icon_c = compact(icon_body);
    assert!(
        icon_c.contains("icon:root.icon") || icon_c.contains("icon:icon"),
        "ChapterButton Icon must bind `icon` property"
    );
    assert!(
        icon_c.contains("current?Theme.accent:Theme.muted"),
        "ChapterButton Icon must tint current ? Theme.accent : Theme.muted"
    );
    assert!(
        icon_c.contains("width:16px")
            && (icon_c.contains("height:16px") || icon_c.contains("height:self.width")),
        "ChapterButton Icon must render at 16x16px"
    );
    assert!(
        !is_guarded_by(btn, "Icon", "if!root.compact:")
            && !is_guarded_by(btn, "Icon", "if!compact:")
            && !icon_c.contains("visible:!root.compact")
            && !icon_c.contains("visible:!compact"),
        "ChapterButton Icon must render in both wide and narrow (compact) sidebars"
    );

    let arch_view = brace_block(&src, "export component ArchitectureView inherits Rectangle");
    let sidebar_pos = arch_view
        .find("58px : 236px")
        .or_else(|| arch_view.find("58px: 236px"))
        .expect("ArchitectureView sidebar width `58px : 236px`");
    let sidebar_card = brace_block(&arch_view[sidebar_pos..], "Rectangle");
    let card_blur = top_level_prop(sidebar_card, "drop-shadow-blur")
        .expect("sidebar card must set drop-shadow-blur");
    assert!(
        card_blur.contains("6px"),
        "sidebar card drop-shadow-blur should be 6px, got: {card_blur}"
    );
    let card_shadow = top_level_prop(sidebar_card, "drop-shadow-color")
        .expect("sidebar card must set drop-shadow-color");
    assert!(
        card_shadow.contains("Theme.card-shadow"),
        "sidebar card must use Theme.card-shadow, got: {card_shadow}"
    );

    for heading in ["@tr(\"arc42\")", "@tr(\"Governance & Checks\")"] {
        assert!(
            sidebar_card.contains(heading),
            "ArchitectureView sidebar missing section heading {heading}"
        );
        assert!(
            is_guarded_by(sidebar_card, heading, "if!root.narrow:")
                || is_guarded_by(sidebar_card, heading, "if(!root.narrow):"),
            "ArchitectureView sidebar heading {heading} must be gated by `!root.narrow`"
        );
    }
    let pos_arc42 = sidebar_card.find("@tr(\"arc42\")").expect("arc42 heading");
    let pos_chapters = sidebar_card
        .find("for c in ArchitectureData.model.chapters")
        .expect("chapters loop");
    let pos_gov = sidebar_card
        .find("@tr(\"Governance & Checks\")")
        .expect("Governance & Checks heading");
    let pos_diag = sidebar_card.find("@tr(\"Diagrams\")").expect("Diagrams");
    assert!(
        pos_arc42 < pos_chapters && pos_chapters < pos_gov && pos_gov < pos_diag,
        "sidebar headings must wrap chapters (`arc42`) and governance items (`Governance & Checks`)"
    );

    let buttons = component_blocks(sidebar_card, "ChapterButton");
    for (title, icon_ref, legacy_letter) in [
        ("Diagrams", "Icons.diagram", "D"),
        ("Target architecture", "Icons.target", "T"),
        ("Fitness rules", "Icons.fitness", "F"),
        ("Quality goals", "Icons.goal", "G"),
        ("ADR drift", "Icons.adr", "A"),
    ] {
        let needle = format!("@tr(\"{title}\")");
        let block = buttons
            .iter()
            .find(|b| b.contains(&needle))
            .unwrap_or_else(|| panic!("sidebar missing ChapterButton for {title:?}"));
        let c = compact(block);
        assert!(
            c.contains(&format!("icon:{icon_ref}")),
            "sidebar item {title:?} must pass `icon: {icon_ref}`:\n{block}"
        );
        assert!(
            !c.contains(&format!("label:\"{legacy_letter}\"")),
            "sidebar item {title:?} must replace single letter {legacy_letter:?} with {icon_ref}:\n{block}"
        );
    }

    let arch_po = ui_file("lang/de/architecture.po");
    let po = crate::tab_support::texts_check::po_de();
    for msgid in ["arc42", "Governance & Checks"] {
        assert!(
            arch_po.contains(&format!("msgid \"{msgid}\"")),
            "lang/de/architecture.po must declare msgid {msgid:?}"
        );
        assert!(
            po.get(msgid).is_some_and(|s| !s.trim().is_empty()),
            "German translation for {msgid:?} missing or empty in po_de()"
        );
    }
}

fn catalogue_model() -> ArchitectureModel {
    ArchitectureModel {
        state: 1,
        chapters: model().chapters,
        catalogue: true,
        chapter_title: "Diagrams".into(),
        figures: rows(vec![figure()]),
        ..Default::default()
    }
}

fn region_has_ink(
    buf: &[PremultipliedRgbaColor],
    w: usize,
    h: usize,
    xs: std::ops::Range<usize>,
    mut ys: std::ops::Range<usize>,
) -> bool {
    let bg = buf[(h - 2) * w + w - 2];
    ys.any(|y| xs.clone().any(|x| !same(&buf[y * w + x], &bg)))
}

// SPEC: R2
#[test]
fn architecture_view_renders_narrow_and_wide_across_all_platforms() {
    let window = software_window(W, H);
    let page = Page::new().expect("component");
    page.show().expect("shown");

    for (platform, name) in [(0, "macos"), (1, "windows"), (2, "linux")] {
        page.global::<Theme>().set_platform(platform);

        window.set_size(PhysicalSize::new(W as u32, H as u32));
        page.set_page_w(W as f32);
        page.set_page_h(H as f32);
        let data = page.global::<ArchitectureData>();

        data.set_model(model());
        data.set_chapter_tab(0);
        let text_buf = frame_wh(&window, W, H);
        assert!(
            (page.get_view_w() - W as f32).abs() < 1.0,
            "{name} narrow width"
        );
        data.set_chapter_tab(1);
        let diag_buf = frame_wh(&window, W, H);
        data.set_model(goals_model());
        let goals_buf = frame_wh(&window, W, H);
        data.set_model(adr_model());
        let adr_buf = frame_wh(&window, W, H);
        for (view, buf) in [
            ("chapter", &text_buf),
            ("diagrams", &diag_buf),
            ("goals", &goals_buf),
            ("adr", &adr_buf),
        ] {
            let ctx = format!("{name} narrow {view}");
            fits_wh(buf, W, H, &ctx);
            let (top, bottom) = right_border(buf);
            assert!(
                bottom - top > 600,
                "{ctx}: panel right border rows {top}..{bottom}"
            );
            encloses_its_blocks(buf, bottom);
        }
        data.set_model(catalogue_model());
        fits_wh(
            &frame_wh(&window, W, H),
            W,
            H,
            &format!("{name} narrow catalogue"),
        );

        window.set_size(PhysicalSize::new(WIDE_W as u32, WIDE_H as u32));
        page.set_page_w(WIDE_W as f32);
        page.set_page_h(WIDE_H as f32);
        for (view, m) in [
            ("chapter", model()),
            ("catalogue", catalogue_model()),
            ("goals", goals_model()),
            ("adr", adr_model()),
        ] {
            data.set_model(m);
            data.set_chapter_tab(0);
            let buf = frame_wh(&window, WIDE_W, WIDE_H);
            assert!(
                (page.get_view_w() - WIDE_W as f32).abs() < 1.0,
                "{name} wide width"
            );
            let ctx = format!("{name} wide {view}");
            fits_wh(&buf, WIDE_W, WIDE_H, &ctx);
            assert!(
                region_has_ink(&buf, WIDE_W, WIDE_H, 20..240, 20..600),
                "{ctx}: wide sidebar drew no content"
            );
            assert!(
                region_has_ink(&buf, WIDE_W, WIDE_H, 300..WIDE_W - PAD - 20, 20..600),
                "{ctx}: wide main panel drew no content"
            );
        }
    }
}

const R3_WIDE_H: usize = 2400;

fn right_border_wh(buf: &[PremultipliedRgbaColor], w: usize, h: usize) -> (usize, usize) {
    let x = w - PAD - 1;
    let bg = buf[(h - 2) * w + w - 2];
    let line = |y: usize| {
        let p = &buf[y * w + x];
        !same(p, &bg) && !same(p, &buf[y * w + x - 1])
    };
    let mut best = (0, 0);
    let mut start = 0;
    for y in 1..h {
        if !line(y) || !same(&buf[(y - 1) * w + x], &buf[y * w + x]) {
            start = y;
        } else if y - start > best.1 - best.0 {
            best = (start, y);
        }
    }
    best
}

fn encloses_its_blocks_wh(
    buf: &[PremultipliedRgbaColor],
    w: usize,
    h: usize,
    bottom: usize,
    left_x: usize,
    ctx: &str,
) {
    assert!(
        bottom + 27 < h,
        "{ctx}: panel bottom {bottom} too close to viewport height {h}"
    );
    let bg = buf[(h - 2) * w + w - 2];
    let ink = (bottom + 15..bottom + 27)
        .flat_map(|y| (left_x..w - PAD - 2).map(move |x| (x, y)))
        .find(|&(x, y)| !same(&buf[y * w + x], &bg));
    assert_eq!(
        ink, None,
        "{ctx}: shadow or content bled below panel bottom at {bottom}"
    );
}

fn r3_goals_findings_model() -> ArchitectureModel {
    let goal = ArcGoal {
        name: "Maintainable and fault-tolerant core services across bounded modules".into(),
        priority: "P0".into(),
        attribute: "Performance efficiency".into(),
        sub_attribute: "Resource utilization".into(),
        scope: "crates/svelo-engine/src/quality_goals/**".into(),
        scenario: LONG.into(),
        enforce: true,
        status: "findings".into(),
        threshold_breaches: rows(vec![ArcGoalBreach {
            metric: "max_p95_latency_ms".into(),
            actual: "420.5".into(),
            limit: "250".into(),
            message: LONG.into(),
        }]),
        kpis: rows(vec![
            SharedString::from("hotspot_profiles.bus_factor_1_hotspots: 3"),
            SharedString::from("testability_signals.production_modules: 42"),
            SharedString::from("propagation_cost_max: 0.25"),
            SharedString::from("coverage.coverage_percent: 82.5"),
        ]),
        kpi_items: rows(vec![
            ArcGoalKpi {
                label: "Bus factor 1 hotspots".into(),
                value: "3".into(),
            },
            ArcGoalKpi {
                label: "Production modules".into(),
                value: "42".into(),
            },
            ArcGoalKpi {
                label: "Propagation cost max".into(),
                value: "0.25".into(),
            },
            ArcGoalKpi {
                label: "Coverage percent".into(),
                value: "82.5".into(),
            },
        ]),
        evidence_sources: rows(vec![
            SharedString::from("✓ Static analysis"),
            SharedString::from("✓ Testability signals"),
            SharedString::from("– Runtime profile"),
            SharedString::from("– Dependency advisories"),
            SharedString::from("– Hotspot profiles"),
            SharedString::from("✓ Coverage"),
        ]),
        source_items: rows(vec![
            ArcGoalSource {
                label: "Static analysis".into(),
                present: true,
            },
            ArcGoalSource {
                label: "Testability signals".into(),
                present: true,
            },
            ArcGoalSource {
                label: "Runtime profile".into(),
                present: false,
            },
            ArcGoalSource {
                label: "Dependency advisories".into(),
                present: false,
            },
            ArcGoalSource {
                label: "Hotspot profiles".into(),
                present: false,
            },
            ArcGoalSource {
                label: "Coverage".into(),
                present: true,
            },
        ]),
        gaps: rows(vec![SharedString::from(LONG)]),
        findings: rows(vec![ArcGoalFinding {
            id: "layer-violation-core-domain".into(),
            severity: "error".into(),
            message: LONG.into(),
            file: "crates/svelo-engine/src/quality_goals.rs".into(),
            line: 42,
            location: "crates/svelo-engine/src/quality_goals.rs:42".into(),
        }]),
    };
    ArchitectureModel {
        state: 1,
        chapters: model().chapters,
        goals_view: true,
        goals: ArcGoals {
            configured: true,
            goals_count: 1,
            no_findings_count: 0,
            findings_count: 1,
            unassessed_count: 0,
            goals: rows(vec![goal]),
        },
        ..Default::default()
    }
}

fn r3_goals_no_findings_model() -> ArchitectureModel {
    let goal = ArcGoal {
        name: "Modular layered core".into(),
        priority: "P1".into(),
        attribute: "Maintainability".into(),
        sub_attribute: "Modularity".into(),
        status: "no_findings".into(),
        kpis: rows(vec![
            SharedString::from("propagation_cost_max: 0.14"),
            SharedString::from("testability_signals.production_modules: 28"),
        ]),
        kpi_items: rows(vec![
            ArcGoalKpi {
                label: "Propagation cost max".into(),
                value: "0.14".into(),
            },
            ArcGoalKpi {
                label: "Production modules".into(),
                value: "28".into(),
            },
        ]),
        evidence_sources: rows(vec![
            SharedString::from("✓ Static analysis"),
            SharedString::from("✓ Testability signals"),
            SharedString::from("– Mutation"),
        ]),
        source_items: rows(vec![
            ArcGoalSource {
                label: "Static analysis".into(),
                present: true,
            },
            ArcGoalSource {
                label: "Testability signals".into(),
                present: true,
            },
            ArcGoalSource {
                label: "Mutation".into(),
                present: false,
            },
        ]),
        ..Default::default()
    };
    ArchitectureModel {
        state: 1,
        chapters: model().chapters,
        goals_view: true,
        goals: ArcGoals {
            configured: true,
            goals_count: 1,
            no_findings_count: 1,
            findings_count: 0,
            unassessed_count: 0,
            goals: rows(vec![goal]),
        },
        ..Default::default()
    }
}

fn r3_adr_enforced_model() -> ArchitectureModel {
    let enforced = ArcAdr {
        id: "ADR-0003".into(),
        title: "Quality goals report absence of findings without claiming pass".into(),
        decision_status: "accepted".into(),
        status: "enforced".into(),
        adr_file: "docs/adr/0003-quality-goals.md".into(),
        guards: rows(vec![ArcAdrGuard {
            guard: "layer:core".into(),
            status: "enforced".into(),
            reason: "All edges respect declared layers".into(),
            file: SharedString::new(),
            line: 1,
            location: SharedString::new(),
        }]),
    };
    let paper = ArcAdr {
        id: "ADR-0009".into(),
        title: "Prefer portable vector rendering across operating systems".into(),
        decision_status: "accepted".into(),
        status: "paper_adr".into(),
        adr_file: SharedString::new(),
        guards: rows(Vec::new()),
    };
    ArchitectureModel {
        state: 1,
        chapters: model().chapters,
        adr_view: true,
        adr: ArcAdrReport {
            configured: true,
            total: 2,
            enforced: 1,
            drifted: 0,
            paper_adr: 1,
            unmeasured: 0,
            superseded: 0,
            decisions: rows(vec![enforced, paper]),
        },
        ..Default::default()
    }
}

// SPEC: R3
#[test]
fn goals_and_adr_panels_render_narrow_and_wide_without_shadow_bleed() {
    let window = software_window(W, H);
    let page = Page::new().expect("component");
    page.show().expect("shown");
    let data = page.global::<ArchitectureData>();

    for (platform, name) in [(0, "macos"), (1, "windows"), (2, "linux")] {
        page.global::<Theme>().set_platform(platform);

        window.set_size(PhysicalSize::new(W as u32, H as u32));
        page.set_page_w(W as f32);
        page.set_page_h(H as f32);
        for (label, m, min_h) in [
            ("goals-findings", r3_goals_findings_model(), 600),
            ("goals-no-findings", r3_goals_no_findings_model(), 350),
            ("adr-drifted", adr_model(), 600),
            ("adr-enforced", r3_adr_enforced_model(), 350),
        ] {
            data.set_model(m);
            let buf = frame_wh(&window, W, H);
            let ctx = format!("{name} narrow {label}");
            fits_wh(&buf, W, H, &ctx);
            let (top, bottom) = right_border_wh(&buf, W, H);
            assert!(
                bottom - top > min_h,
                "{ctx}: panel right border rows {top}..{bottom} (min {min_h})"
            );
            encloses_its_blocks_wh(&buf, W, H, bottom, 90, &ctx);
        }

        window.set_size(PhysicalSize::new(WIDE_W as u32, R3_WIDE_H as u32));
        page.set_page_w(WIDE_W as f32);
        page.set_page_h(R3_WIDE_H as f32);
        for (label, m, min_h) in [
            ("goals-findings", r3_goals_findings_model(), 400),
            ("goals-no-findings", r3_goals_no_findings_model(), 300),
            ("adr-drifted", adr_model(), 300),
            ("adr-enforced", r3_adr_enforced_model(), 300),
        ] {
            data.set_model(m);
            let buf = frame_wh(&window, WIDE_W, R3_WIDE_H);
            let ctx = format!("{name} wide {label}");
            assert!(
                (page.get_view_w() - WIDE_W as f32).abs() < 1.0,
                "{ctx}: view width"
            );
            fits_wh(&buf, WIDE_W, R3_WIDE_H, &ctx);
            assert!(
                region_has_ink(&buf, WIDE_W, R3_WIDE_H, 300..WIDE_W - PAD - 20, 20..600),
                "{ctx}: wide panel drew no content"
            );
            let (top, bottom) = right_border_wh(&buf, WIDE_W, R3_WIDE_H);
            assert!(
                bottom - top > min_h,
                "{ctx}: wide panel right border rows {top}..{bottom} (min {min_h})"
            );
            encloses_its_blocks_wh(&buf, WIDE_W, R3_WIDE_H, bottom, 290, &ctx);
        }
    }
}

struct ThemeResetGuard<'a> {
    page: &'a Page,
    platform: i32,
    family: i32,
    dark: bool,
}

impl<'a> ThemeResetGuard<'a> {
    fn capture(page: &'a Page) -> Self {
        let theme = page.global::<Theme>();
        Self {
            page,
            platform: theme.get_platform(),
            family: theme.get_family(),
            dark: theme.get_dark(),
        }
    }
}

impl Drop for ThemeResetGuard<'_> {
    fn drop(&mut self) {
        let theme = self.page.global::<Theme>();
        theme.set_platform(self.platform);
        theme.set_family(self.family);
        theme.set_dark(self.dark);
    }
}

type Rgb = (u8, u8, u8);
type ThemeBackgrounds = std::collections::BTreeMap<(i32, bool), Rgb>;

struct ViewportSpec {
    label: &'static str,
    w: usize,
    h: usize,
    left_x: usize,
    goals_min_h: usize,
    adr_min_h: usize,
}

fn panel_content_ink(
    buf: &[PremultipliedRgbaColor],
    w: usize,
    xs: std::ops::Range<usize>,
    ys: std::ops::Range<usize>,
    bg: &PremultipliedRgbaColor,
    panel_fill: &PremultipliedRgbaColor,
) -> usize {
    ys.map(|y| {
        xs.clone()
            .filter(|&x| {
                let p = &buf[y * w + x];
                !same(p, bg) && !same(p, panel_fill)
            })
            .count()
    })
    .sum()
}

fn assert_panel_frame(
    buf: &[PremultipliedRgbaColor],
    vp: &ViewportSpec,
    min_h: usize,
    ctx: &str,
) -> Rgb {
    fits_wh(buf, vp.w, vp.h, ctx);
    let (top, bottom) = right_border_wh(buf, vp.w, vp.h);
    assert!(
        bottom - top > min_h,
        "{ctx}: panel right border rows {top}..{bottom} (min {min_h})"
    );
    encloses_its_blocks_wh(buf, vp.w, vp.h, bottom, vp.left_x, ctx);

    let bg = buf[(vp.h - 2) * vp.w + vp.w - 2];
    assert_eq!(bg.alpha, 255, "{ctx}: expected opaque background pixel");
    let panel_fill = buf[(top + 2) * vp.w + (vp.w - PAD - 4)];
    assert!(
        !same(&panel_fill, &bg),
        "{ctx}: panel fill matched page background"
    );
    let ink = panel_content_ink(
        buf,
        vp.w,
        vp.left_x + 12..vp.w - PAD - 12,
        top + 12..bottom - 12,
        &bg,
        &panel_fill,
    );
    assert!(ink > 0, "{ctx}: panel drew no rendered content ink");
    (bg.red, bg.green, bg.blue)
}

fn check_theme_combo(window: &MinimalSoftwareWindow, page: &Page, label: &str) -> Rgb {
    let viewports = [
        ViewportSpec {
            label: "narrow",
            w: W,
            h: H,
            left_x: 90,
            goals_min_h: 600,
            adr_min_h: 600,
        },
        ViewportSpec {
            label: "wide",
            w: WIDE_W,
            h: R3_WIDE_H,
            left_x: 290,
            goals_min_h: 400,
            adr_min_h: 300,
        },
    ];
    let data = page.global::<ArchitectureData>();
    let mut combo_bg: Option<Rgb> = None;

    for vp in &viewports {
        window.set_size(PhysicalSize::new(vp.w as u32, vp.h as u32));
        page.set_page_w(vp.w as f32);
        page.set_page_h(vp.h as f32);

        for (panel, model, min_h) in [
            ("goals", r3_goals_findings_model(), vp.goals_min_h),
            ("adr", adr_model(), vp.adr_min_h),
        ] {
            let ctx = format!("{label} {} {panel}", vp.label);
            data.set_model(model);
            let buf = frame_wh(window, vp.w, vp.h);
            assert!(
                (page.get_view_w() - vp.w as f32).abs() < 1.0,
                "{ctx}: view width"
            );
            let bg = assert_panel_frame(&buf, vp, min_h, &ctx);
            if let Some(prev) = combo_bg {
                assert_eq!(bg, prev, "{ctx}: inconsistent background across views");
            } else {
                combo_bg = Some(bg);
            }
        }
    }
    combo_bg.expect("checked at least one frame")
}

// SPEC: R5
#[test]
fn cross_platform_and_multi_theme_matrix_renders_without_bleed() {
    let goals_sample = r3_goals_findings_model();
    let first_goal = goals_sample
        .goals
        .goals
        .row_data(0)
        .expect("populated goal");
    assert!(
        first_goal.kpi_items.row_count() > 0 && first_goal.source_items.row_count() > 0,
        "R5 goals fixture must populate kpi_items and source_items"
    );

    let window = software_window(W, H);
    let page = Page::new().expect("component");
    page.show().expect("shown");
    let _reset = ThemeResetGuard::capture(&page);

    let looks = [
        (0, "standard", false, "light"),
        (0, "standard", true, "dark"),
        (1, "solarized", false, "light"),
        (1, "solarized", true, "dark"),
        (2, "graphite", false, "light"),
        (2, "graphite", true, "dark"),
        (3, "cockpit", false, "light"),
        (3, "cockpit", true, "dark"),
    ];
    let mut reference_bgs: Option<ThemeBackgrounds> = None;

    for (platform, platform_name) in [(0, "macos"), (1, "windows"), (2, "linux")] {
        let mut platform_bgs = ThemeBackgrounds::new();
        for &(family, family_name, dark, mode_name) in &looks {
            let theme = page.global::<Theme>();
            theme.set_platform(platform);
            theme.set_family(family);
            theme.set_dark(dark);

            let label = format!("{platform_name} {family_name}-{mode_name}");
            let bg = check_theme_combo(&window, &page, &label);
            platform_bgs.insert((family, dark), bg);
        }

        let distinct: std::collections::BTreeSet<Rgb> = platform_bgs.values().copied().collect();
        assert_eq!(
            distinct.len(),
            looks.len(),
            "{platform_name}: all 8 (family, dark) themes must render distinct background pixels: {platform_bgs:?}"
        );
        if let Some(ref expected) = reference_bgs {
            assert_eq!(
                &platform_bgs, expected,
                "{platform_name}: theme background pixels drifted from reference platform"
            );
        } else {
            reference_bgs = Some(platform_bgs);
        }
    }

    drop(_reset);
    let theme = page.global::<Theme>();
    assert_eq!(
        (theme.get_platform(), theme.get_family(), theme.get_dark()),
        (0, 3, true),
        "Theme global must be reset to defaults after matrix test"
    );
}
