//! Diagnostics that count what a limit left out.
use super::sql_ddl::Note;

/// Slot of the per-file diagnostic cap.
const CAP: usize = 0;
/// Slot of the limit of kept candidates.
pub(super) const OVER_SLOT: usize = 1;

const MORE: &str = "Further SQL strings in this file were not read or are built at run time; {n} diagnostics are not listed.";

/// One limit's diagnostic: where it stands in the notes, its first line, the cases so far.
#[derive(Default)]
struct Tally {
    at: Option<usize>,
    line: u32,
    n: usize,
}

/// Per-file gap diagnostics bounded by a budget, with slots that count what a limit left out.
pub(super) struct LimitNotes<'a> {
    file: &'a str,
    notes: &'a mut Vec<(String, Note)>,
    budget: usize,
    tally: [Tally; 2],
}

impl<'a> LimitNotes<'a> {
    pub(super) fn new(file: &'a str, notes: &'a mut Vec<(String, Note)>, budget: usize) -> Self {
        Self {
            file,
            notes,
            budget,
            tally: Default::default(),
        }
    }

    pub(super) fn note(&mut self, line: u32, message: &str) {
        if self.budget <= 1 {
            return self.count(CAP, line, MORE);
        }
        self.budget -= 1;
        // SQL that was not read may name any table: the service's tables stay incomplete.
        let note = Note {
            message: format!("line {line}: {message}"),
            gap: true,
        };
        self.notes.push((self.file.to_owned(), note));
    }

    /// One more case of the limit `slot`; its diagnostic is written at the first case and
    /// rewritten with the count at each later one (`template` has `{n}` and `{line}`).
    /// Without room for its own line it is counted by the cap.
    pub(super) fn count(&mut self, slot: usize, line: u32, template: &str) {
        if self.tally[slot].at.is_none() {
            if slot != CAP && self.budget <= 1 {
                return self.count(CAP, line, MORE);
            }
            if slot != CAP {
                self.budget -= 1;
            }
            let note = Note {
                message: String::new(),
                gap: true,
            };
            self.notes.push((self.file.to_owned(), note));
            self.tally[slot] = Tally {
                at: Some(self.notes.len() - 1),
                line,
                n: 0,
            };
        }
        let t = &mut self.tally[slot];
        t.n += 1;
        let message = template
            .replace("{line}", &t.line.to_string())
            .replace("{n}", &t.n.to_string());
        if let Some(at) = t.at {
            self.notes[at].1.message = message;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LimitNotes, OVER_SLOT};

    #[test]
    fn notes_respect_budget_and_fold_overflow_into_cap_tally() {
        let mut notes = Vec::new();
        let mut limits = LimitNotes::new("R.cs", &mut notes, 3);

        limits.note(10, "first");
        limits.note(20, "second");
        limits.note(30, "third");
        limits.note(40, "fourth");

        assert_eq!(notes.len(), 3);
        assert_eq!(notes[0].0, "R.cs");
        assert_eq!(notes[0].1.message, "line 10: first");
        assert!(notes[0].1.gap);
        assert_eq!(notes[1].1.message, "line 20: second");
        assert!(notes[1].1.gap);
        assert_eq!(
            notes[2].1.message,
            "Further SQL strings in this file were not read or are built at run time; 2 diagnostics are not listed."
        );
        assert!(notes[2].1.gap);
    }

    #[test]
    fn limit_slot_rewrites_in_place_keeping_first_line() {
        let mut notes = Vec::new();
        let mut limits = LimitNotes::new("A.cs", &mut notes, 3);
        let tpl = "line {line}: over by {n}";

        limits.count(OVER_SLOT, 12, tpl);
        limits.count(OVER_SLOT, 99, tpl);
        limits.note(100, "warn");
        // Already allocated slot continues updating in place even when budget is down to cap.
        limits.count(OVER_SLOT, 120, tpl);
        limits.note(130, "extra");

        assert_eq!(notes.len(), 3);
        assert_eq!(notes[0].0, "A.cs");
        assert_eq!(notes[0].1.message, "line 12: over by 3");
        assert!(notes[0].1.gap);
        assert_eq!(notes[1].1.message, "line 100: warn");
        assert_eq!(
            notes[2].1.message,
            "Further SQL strings in this file were not read or are built at run time; 1 diagnostics are not listed."
        );
    }

    #[test]
    fn limit_slot_falls_back_to_cap_when_budget_has_no_room() {
        let mut notes = Vec::new();
        let mut limits = LimitNotes::new("B.cs", &mut notes, 2);
        let tpl = "line {line}: over by {n}";

        limits.note(5, "one");
        limits.count(OVER_SLOT, 15, tpl);
        limits.count(OVER_SLOT, 25, tpl);
        limits.note(35, "two");

        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].1.message, "line 5: one");
        assert_eq!(
            notes[1].1.message,
            "Further SQL strings in this file were not read or are built at run time; 3 diagnostics are not listed."
        );
    }

    #[test]
    fn zero_or_one_budget_records_everything_under_cap_without_underflow() {
        for budget in [0, 1] {
            let mut notes = Vec::new();
            let mut limits = LimitNotes::new("Z.cs", &mut notes, budget);

            limits.note(1, "a");
            limits.count(OVER_SLOT, 2, "line {line}: {n}");
            limits.note(3, "b");

            assert_eq!(notes.len(), 1, "budget={budget}");
            assert_eq!(
                notes[0].1.message,
                "Further SQL strings in this file were not read or are built at run time; 3 diagnostics are not listed.",
                "budget={budget}"
            );
            assert!(notes[0].1.gap);
        }
    }
}
