//! Model assembly shared by the C# and Java/Kotlin domain readers (ADR 0022):
//! diagnostics, final sort and the integration events of publish sites.
use crate::lang_text::line;
use std::collections::{BTreeMap, BTreeSet};
use svelo_core::domain_model::{
    DomainDiagnostic, DomainModel, IntegrationEvent, Publisher, link_integration_events,
};

/// A diagnostic without a position; the model is no longer complete.
pub fn push_diag(model: &mut DomainModel, file: &str, message: String) {
    model.diagnostics.push(DomainDiagnostic {
        file: file.into(),
        line: 0,
        message,
    });
    model.complete = false;
}

/// Turns `pending` (file index, offset, message, drops an element) into
/// diagnostics and sorts the model. `file` gives (relative path, text).
pub fn finish_model<'a>(
    mut model: DomainModel,
    pending: Vec<(usize, usize, String, bool)>,
    file: impl Fn(usize) -> (&'a str, &'a str),
) -> DomainModel {
    for (f, pos, message, drops) in pending {
        let (rel, text) = file(f);
        model.diagnostics.push(DomainDiagnostic {
            file: rel.to_string(),
            line: line(text, pos),
            message,
        });
        model.complete &= !drops;
    }
    link_integration_events(&mut model);
    let m = &mut model;
    m.rules.sort();
    m.validations.sort();
    m.entities.sort();
    m.relations.sort();
    m.relations.dedup();
    m.state_machines.sort();
    m.use_cases.sort();
    m.events.sort();
    m.diagnostics.sort();
    m.diagnostics.dedup();
    model
}

/// One integration event per published type, with its publishers.
pub fn integration_events(
    found: BTreeMap<String, BTreeSet<Publisher>>,
    source: &str,
) -> Vec<IntegrationEvent> {
    (found.into_iter())
        .map(|(type_name, by)| IntegrationEvent {
            type_name,
            published_by: by.into_iter().collect(),
            handled_by: vec![],
            source: source.into(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_core::domain_model::{Relation, RelationKind};

    /// Pins the final order: diagnostics sorted by file and line, equal ones once.
    #[test]
    fn diagnostics_are_sorted_and_deduplicated() {
        let texts = [("b.cs", "x\ny"), ("a.cs", "x\ny")];
        let pending = vec![
            (0, 2, "m".to_string(), false),
            (1, 2, "m".to_string(), false),
            (0, 2, "m".to_string(), false),
            (1, 0, "n".to_string(), true),
        ];
        let model = finish_model(DomainModel::default(), pending, |f| texts[f]);
        let rows: Vec<_> = (model.diagnostics.iter())
            .map(|d| (d.file.as_str(), d.line, d.message.as_str()))
            .collect();
        assert_eq!(rows, [("a.cs", 1, "n"), ("a.cs", 2, "m"), ("b.cs", 2, "m")]);
        assert!(
            !model.complete,
            "a dropping diagnostic leaves the model incomplete"
        );
    }

    /// Pins: equal relations once.
    #[test]
    fn equal_relations_are_kept_once() {
        let rel = Relation {
            from: "a".into(),
            to: "b".into(),
            kind: RelationKind::HasOne,
            via: "b".into(),
            source: "x".into(),
            external: false,
        };
        let model = DomainModel {
            relations: vec![rel.clone(), rel],
            ..DomainModel::default()
        };
        assert_eq!(finish_model(model, vec![], |_| ("", "")).relations.len(), 1);
    }

    /// Pins: one event per type, publishers sorted, no handlers yet.
    #[test]
    fn integration_events_group_publishers_per_type() {
        let site = |by: &str| Publisher {
            by: by.into(),
            service: "s".into(),
            file: "f".into(),
            line: 1,
        };
        let found = BTreeMap::from([
            ("B".to_string(), BTreeSet::from([site("z"), site("y")])),
            ("A".to_string(), BTreeSet::from([site("x")])),
        ]);
        let events = integration_events(found, "java");
        let rows: Vec<_> = (events.iter())
            .map(|e| {
                (
                    e.type_name.as_str(),
                    e.published_by.len(),
                    e.handled_by.len(),
                    e.source.as_str(),
                )
            })
            .collect();
        assert_eq!(rows, [("A", 1, 0, "java"), ("B", 2, 0, "java")]);
        assert_eq!(events[1].published_by[0].by, "y");
    }
}
