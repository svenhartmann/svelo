//! Which `class`/`module` a Ruby statement sits in, by indentation (rubocop form), so that
//! `self.table_name =` is attributed to the model it is written in (ticket 16).
use super::super::sql_ddl::Note;

struct Frame {
    indent: usize,
    line: u32,
    model: bool,
}

pub(super) struct Nesting {
    /// Indentation of every line (index = line - 1); a tab counts as one.
    indent: Vec<usize>,
    frames: Vec<Frame>,
}

impl Nesting {
    pub(super) fn new(text: &str) -> Self {
        let indent = text
            .split('\n')
            .map(|l| l.bytes().take_while(|c| matches!(c, b' ' | b'\t')).count())
            .collect();
        Nesting {
            indent,
            frames: Vec::new(),
        }
    }

    fn indent(&self, line: u32) -> usize {
        self.indent.get(line as usize - 1).copied().unwrap_or(0)
    }

    /// The innermost open `class`/`module` is a model.
    pub(super) fn in_model(&self) -> bool {
        self.frames.last().is_some_and(|f| f.model)
    }

    /// A `class`/`module` starts on `line`. When its indentation is not deeper than an open
    /// model's, where that model ends is not known: a diagnostic, no guess.
    pub(super) fn open(
        &mut self,
        file: &str,
        line: u32,
        model: bool,
        notes: &mut Vec<(String, Note)>,
    ) {
        let indent = self.indent(line);
        while let Some(f) = self.frames.pop_if(|f| f.indent >= indent) {
            if f.model {
                let message = format!(
                    "Ruby class or module on line {line} is not indented deeper than the model on line {}; where the model ends is not guessed, so its table_name is not read.",
                    f.line
                );
                notes.push((file.to_owned(), Note { message, gap: true }));
            }
        }
        self.frames.push(Frame {
            indent,
            line,
            model,
        });
    }

    /// An `end` on `line` after a token on line `before`. It closes the innermost frame when it
    /// starts its line at the frame's indentation or stands on the frame's opening line. An `end`
    /// dedented below the innermost frame is a diagnostic when it matches no frame and a model
    /// is open: where that model ends is not guessed.
    pub(super) fn end(
        &mut self,
        file: &str,
        line: u32,
        before: Option<u32>,
        notes: &mut Vec<(String, Note)>,
    ) {
        let first = before.is_none_or(|b| b < line);
        let at = self.indent(line);
        let Some(top) = self.frames.last() else {
            return;
        };
        if top.line == line || (first && top.indent == at) {
            self.frames.pop();
        } else if first && at < top.indent {
            let found = self.frames.iter().rposition(|f| f.indent == at);
            // Frames above the matching one were never closed; a model among the others may
            // have lost a `table_name` to them.
            let skipped = found.is_none_or(|i| i + 1 < self.frames.len());
            let kept = &self.frames[..found.map_or(self.frames.len(), |i| i + 1)];
            if let Some(m) = kept.iter().find(|f| f.model).filter(|_| skipped) {
                let message = format!(
                    "Ruby `end` on line {line} does not close the innermost open class or module; where the model on line {} ends is not guessed, so its table_name may not be read.",
                    m.line
                );
                notes.push((file.to_owned(), Note { message, gap: true }));
            }
            self.frames.truncate(found.unwrap_or(0));
        }
    }

    /// End of file: a model that is still open has no `end` at its indentation.
    pub(super) fn finish(&mut self, file: &str, notes: &mut Vec<(String, Note)>) {
        if let Some(m) = self.frames.iter().find(|f| f.model) {
            let message = format!(
                "Ruby model on line {} is not closed by an `end` at its indentation; where it ends is not guessed, so its table_name may not be read.",
                m.line
            );
            notes.push((file.to_owned(), Note { message, gap: true }));
        }
    }
}
