//! Own Mermaid sequences for the Architecture tab: participants named as
//! written, messages in order without drawn returns, and block frames.
//! Shared sequence rendering lives in [`crate::sequence_diagram`].

use svelo_engine::core::{Diagram, DiagramElement, ElementKind, SequenceStep as Step};

use super::mermaid::Item;
use crate::sequence_diagram::{card_height, drawn, participant};
pub use crate::sequence_diagram::{figure, tone};
use crate::tab_support::Texts;
use crate::ui::{ArcCard, ArcFigure};

mod lanes;

/// Own Mermaid: participants named as written, plain boxes or actors;
/// messages in order with no drawn returns; blocks and notes as frames.
pub fn own(d: &Diagram, items: &[Item], texts: &Texts) -> ArcFigure {
    let labels: Vec<String> = d.elements.iter().map(|e| e.name.clone()).collect();
    let (lanes, frames, dividers) = lanes::own(d, items, card_height(&labels));
    let rows: Vec<Step> = (0..d.relations.len()).map(Step::Call).collect();
    let head = |i: usize, e: &DiagramElement| ArcCard {
        kind: if e.kind == ElementKind::Person { 5 } else { 6 },
        ..participant(i, e, &labels[i], false, texts)
    };
    drawn(d, &rows, &lanes, head, frames, dividers)
}
