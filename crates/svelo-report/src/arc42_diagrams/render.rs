//! Mermaid and PlantUML text of a catalogue diagram: package diagrams as
//! flowchart / packages, C4 diagrams with Mermaid's C4 syntax and the
//! C4-PlantUML standard library.

use std::fmt::Write;
use svelo_core::{
    Diagram, DiagramElement, DiagramKind, DiagramRelation, ElementKind, RelationKind, SequenceStep,
    sequence_steps,
};

/// German units: the unit is written in the document's language (ADR
/// 0008), so it also tells the language of the relation labels.
const GERMAN_UNITS: [&str; 6] = [
    "Quellverbindungen",
    "Aufrufstellen",
    "Konfigurationsbelege",
    "Belege",
    "Dateien",
    "Aufrufe",
];

/// The relation's label in the document's language.
fn label(r: &DiagramRelation, unit: &str) -> String {
    let de = GERMAN_UNITS.contains(&unit);
    let say = |en: &str, german: &str| if de { german } else { en }.to_string();
    match r.kind {
        RelationKind::Dependency | RelationKind::Call => counted(r.count, unit),
        RelationKind::Startup => say("needs start of", "benötigt Start von"),
        RelationKind::Http => "HTTP".into(),
        RelationKind::Grpc => "gRPC".into(),
        RelationKind::Event => "Event".into(),
        RelationKind::Reference => say("configuration reference", "Konfigurationsverweis"),
        RelationKind::Data => say("uses datastore", "nutzt Datenbank"),
        RelationKind::Runs => say("starts", "startet"),
    }
}

/// `n` with its unit, singular for one.
pub fn counted(n: usize, unit: &str) -> String {
    let one = match unit {
        "Quellverbindungen" => "Quellverbindung",
        "Aufrufstellen" => "Aufrufstelle",
        "Konfigurationsbelege" => "Konfigurationsbeleg",
        "Belege" => "Beleg",
        "Dateien" => "Datei",
        "Aufrufe" => "Aufruf",
        "source connections" => "source connection",
        "call sites" => "call site",
        "configuration evidence" => "configuration evidence",
        "files" => "file",
        "calls" => "call",
        other => other,
    };
    format!("{n} {}", if n == 1 { one } else { unit })
}

/// Groups in first-use order, each with its elements; ungrouped last.
fn groups(d: &Diagram) -> Vec<(Option<&str>, Vec<&DiagramElement>)> {
    let mut out: Vec<(Option<&str>, Vec<&DiagramElement>)> = Vec::new();
    for e in &d.elements {
        let g = e.group.as_deref();
        match out.iter_mut().find(|(k, _)| *k == g) {
            Some((_, list)) => list.push(e),
            None => out.push((g, vec![e])),
        }
    }
    out.sort_by_key(|(g, _)| g.is_none());
    out
}

/// Mermaid label text: anything beyond plain characters as an entity.
fn entity(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '/' | '.' | '_' | '-') {
            out.push(ch);
        } else {
            let _ = write!(out, "#{};", ch as u32);
        }
    }
    out
}

/// Flatten control characters (`\r`, `\n`, etc.) so repository labels can never
/// break out into a top-level PlantUML preprocessor directive (`!include`) or
/// inject extra Mermaid lines.
fn single_line(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

/// Sanitize a single-line PlantUML title or message (neutralizes leading `!`/`'`).
fn plantuml_line(text: &str) -> String {
    let clean = single_line(text);
    if clean.trim_start().starts_with(['!', '\'']) {
        format!("\\{clean}")
    } else {
        clean
    }
}

/// A quoted C4 macro argument; quotes and control chars are sanitized.
fn arg(text: &str) -> String {
    format!("\"{}\"", single_line(text).replace('"', "'"))
}

pub fn mermaid(d: &Diagram) -> String {
    match d.kind {
        DiagramKind::Packages => mermaid_flowchart(d),
        DiagramKind::Deployment => c4(d, C4Text::Mermaid("C4Deployment")),
        DiagramKind::Communication => c4(d, C4Text::Mermaid("C4Container")),
        DiagramKind::Context => c4(d, C4Text::Mermaid("C4Context")),
        DiagramKind::Sequence => sequence(d, false),
    }
}

pub fn plantuml(d: &Diagram) -> String {
    match d.kind {
        DiagramKind::Packages => plantuml_packages(d),
        DiagramKind::Deployment => c4(d, C4Text::Plantuml("C4_Deployment")),
        DiagramKind::Communication => c4(d, C4Text::Plantuml("C4_Container")),
        DiagramKind::Context => c4(d, C4Text::Plantuml("C4_Context")),
        DiagramKind::Sequence => sequence(d, true),
    }
}

fn mermaid_flowchart(d: &Diagram) -> String {
    let mut out = String::from("flowchart LR\n");
    for (n, (group, elements)) in groups(d).into_iter().enumerate() {
        let indent = if group.is_some() { "    " } else { "  " };
        if let Some(g) = group {
            let _ = writeln!(out, "  subgraph g{n}[\"{}\"]", entity(g));
        }
        for e in elements {
            let _ = writeln!(out, "{indent}{}[\"{}\"]", e.id, entity(&e.name));
        }
        if group.is_some() {
            out.push_str("  end\n");
        }
    }
    for r in &d.relations {
        let _ = writeln!(out, "  {} -->|{}| {}", r.from, r.count, r.to);
    }
    let cyclic: Vec<&str> = d
        .elements
        .iter()
        .filter(|e| e.cycle)
        .map(|e| e.id.as_str())
        .collect();
    if !cyclic.is_empty() {
        let _ = writeln!(
            out,
            "  classDef cycle stroke:#d33,stroke-width:2px\n  class {} cycle",
            cyclic.join(",")
        );
    }
    out
}

fn plantuml_packages(d: &Diagram) -> String {
    let mut out = String::from("@startuml\nskinparam shadowing false\n");
    for (group, elements) in groups(d) {
        if let Some(g) = group {
            let _ = writeln!(out, "rectangle {} {{", arg(g));
        }
        for e in elements {
            let shape = if e.kind == ElementKind::Remainder {
                "rectangle"
            } else {
                "package"
            };
            let color = if e.cycle { " #FFE4E6" } else { "" };
            let _ = writeln!(out, "{shape} {} as {}{color}", arg(&e.name), e.id);
        }
        if group.is_some() {
            out.push_str("}\n");
        }
    }
    for r in &d.relations {
        let color = if r.cycle { "#d33" } else { "#607796" };
        let _ = writeln!(
            out,
            "{} -[{color}]-> {} : {}",
            r.from,
            r.to,
            label(r, &d.unit)
        );
    }
    out.push_str("@enduml\n");
    out
}

enum C4Text {
    /// Mermaid diagram type.
    Mermaid(&'static str),
    /// C4-PlantUML library.
    Plantuml(&'static str),
}

/// C4 elements in their deployment nodes, then the relations. Mermaid and
/// C4-PlantUML share the macro names.
fn c4(d: &Diagram, text: C4Text) -> String {
    let mut out = match text {
        C4Text::Mermaid(kind) => format!(
            "{kind}\n  title {}\n",
            single_line(&d.title).replace('"', "'")
        ),
        C4Text::Plantuml(lib) => format!(
            "@startuml\n!include <C4/{lib}>\ntitle {}\n",
            plantuml_line(&d.title)
        ),
    };
    for (n, (group, elements)) in groups(d).into_iter().enumerate() {
        let indent = if group.is_some() { "    " } else { "  " };
        if let Some(g) = group {
            let _ = writeln!(
                out,
                "  Deployment_Node(g{n}, {}, \"Docker Compose\") {{",
                arg(g)
            );
        }
        for e in elements {
            let _ = writeln!(out, "{indent}{}", c4_element(e, &d.unit));
        }
        if group.is_some() {
            out.push_str("  }\n");
        }
    }
    for r in &d.relations {
        let evidence = counted(r.count, &d.unit);
        let text = r.label.clone().unwrap_or_else(|| label(r, &d.unit));
        let _ = writeln!(
            out,
            "  Rel({}, {}, {}, {})",
            r.from,
            r.to,
            arg(&text),
            arg(&evidence)
        );
    }
    if matches!(text, C4Text::Plantuml(_)) {
        out.push_str("@enduml\n");
    }
    out
}

fn c4_element(e: &DiagramElement, unit: &str) -> String {
    if e.kind == ElementKind::Person {
        let detail = e.detail.as_deref().unwrap_or("");
        return format!("Person({}, {}, {})", e.id, arg(&e.name), arg(detail));
    }
    let shape = match e.kind {
        ElementKind::Database => "ContainerDb",
        ElementKind::External => "Container_Ext",
        _ => "Container",
    };
    format!(
        "{shape}({}, {}, {}, {})",
        e.id,
        arg(&e.name),
        arg(e
            .technology
            .as_deref()
            .unwrap_or(if GERMAN_UNITS.contains(&unit) {
                "Dienst"
            } else {
                "Service"
            })),
        arg(e.detail.as_deref().unwrap_or(""))
    )
}

/// A sequence diagram: participants in first-use order, then one message
/// per relation, a dashed return once the calls made within it are done,
/// and the callee active (`+`/`-`) in between. Events are asynchronous,
/// errors are marked; a call to oneself returns without a drawn line.
fn sequence(d: &Diagram, plantuml: bool) -> String {
    let mut out = if plantuml {
        format!("@startuml\ntitle {}\n", plantuml_line(&d.title))
    } else {
        format!(
            "sequenceDiagram\n  title {}\n",
            single_line(&d.title).replace(':', " ")
        )
    };
    for e in &d.elements {
        let name = match &e.group {
            Some(space) => format!("{space}.{}", e.name),
            None => e.name.clone(),
        };
        let _ = if plantuml {
            writeln!(out, "participant {} as {}", arg(&name), e.id)
        } else {
            writeln!(out, "  participant {} as {}", e.id, entity(&name))
        };
    }
    let back = if GERMAN_UNITS.contains(&d.unit.as_str()) {
        "zurück"
    } else {
        "return"
    };
    for step in sequence_steps(&d.relations) {
        let line = match step {
            SequenceStep::Call(i) => Some(message(d, &d.relations[i], plantuml)),
            SequenceStep::Return(i) => answer(&d.relations[i], plantuml, back),
        };
        if let Some(line) = line {
            out.push_str(&line);
            out.push('\n');
        }
    }
    if plantuml {
        out.push_str("@enduml\n");
    }
    out
}

/// The dashed return of `r` that ends its callee's activation; none for a
/// call to oneself.
fn answer(r: &DiagramRelation, plantuml: bool, back: &str) -> Option<String> {
    (r.from != r.to).then(|| {
        if plantuml {
            format!("{} --> {} -- : {back}", r.to, r.from)
        } else {
            format!("  {}-->>-{}: {back}", r.to, r.from)
        }
    })
}

/// One call line; a call that gets a drawn return activates its callee.
fn message(d: &Diagram, r: &DiagramRelation, plantuml: bool) -> String {
    let text = r.label.clone().unwrap_or_else(|| label(r, &d.unit));
    let event = r.kind == RelationKind::Event;
    let active = !event && !r.reply && r.from != r.to;
    let arrow = match (plantuml, event, r.error) {
        (true, _, true) => "-[#d33]>",
        (true, true, _) => "->>",
        (true, false, _) => "->",
        (false, _, true) => "-x",
        (false, true, _) => "-)",
        (false, false, _) => "->>",
    };
    if plantuml {
        let on = if active { " ++" } else { "" };
        format!("{} {arrow} {}{on} : {}", r.from, r.to, plantuml_line(&text))
    } else {
        let on = if active { "+" } else { "" };
        let text = single_line(&text)
            .replace([':', ';', '#'], " ")
            .replace('<', "#lt;")
            .replace('>', "#gt;");
        format!("  {}{arrow}{on}{}: {text}", r.from, r.to)
    }
}
