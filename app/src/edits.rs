use std::ops::Range;

const MAX_EDITS: usize = 2000;
const MAX_KEPT: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caret {
    pub anchor: usize,
    pub head: usize,
}

#[derive(Debug)]
pub struct Edit {
    pub at: usize,
    pub removed: String,
    pub inserted: String,
    pub before: Caret,
    pub after: Option<Caret>,
    pub composing: bool,
}

struct Step {
    id: u64,
    open: bool,
    edit: Edit,
}

#[derive(Default)]
pub struct History {
    done: Vec<Step>,
    undone: Vec<Step>,
    last: u64,
    floor: u64,
    saved: u64,
    kept: usize,
}

pub struct Change {
    pub range: Range<usize>,
    pub text: String,
    pub caret: Caret,
}

impl Edit {
    fn len(&self) -> usize {
        self.removed.len() + self.inserted.len()
    }

    fn recomposes(&self, next: &Self) -> bool {
        self.composing
            && next.at + next.removed.len() == self.at + self.inserted.len()
            && self.inserted.ends_with(&next.removed)
            && next.removed.is_empty() == self.inserted.is_empty()
    }

    fn joins(&self, next: &Self) -> bool {
        let end = self.at + self.inserted.len();
        let breaks = |text: &str| text.contains('\n') || text.chars().nth(1).is_some();
        if self.recomposes(next) {
            return true;
        }
        if next.removed.is_empty() {
            let word = self.inserted.ends_with(char::is_whitespace)
                && !next.inserted.starts_with(char::is_whitespace);
            return next.at == end
                && !self.inserted.is_empty()
                && !self.inserted.ends_with('\n')
                && !breaks(&next.inserted)
                && !word;
        }
        let deletes = self.inserted.is_empty() && next.inserted.is_empty();
        let near = next.at == self.at || next.at + next.removed.len() == self.at;
        deletes && near && !breaks(&next.removed) && !self.removed.contains('\n')
    }

    fn join(&mut self, next: Self) {
        if self.recomposes(&next) {
            self.inserted.truncate(self.inserted.len() - next.removed.len());
            self.inserted.push_str(&next.inserted);
        } else if next.removed.is_empty() {
            self.inserted.push_str(&next.inserted);
        } else if next.at == self.at {
            self.removed.push_str(&next.removed);
        } else {
            self.removed.insert_str(0, &next.removed);
            self.at = next.at;
        }
        (self.after, self.composing) = (next.after, next.composing);
    }
}

impl History {
    pub fn at(&self) -> u64 {
        self.done.last().map_or(self.floor, |step| step.id)
    }

    pub fn dirty(&self) -> bool {
        self.at() != self.saved
    }

    pub fn save(&mut self, at: u64) {
        self.saved = at;
        self.seal();
    }

    pub fn seal(&mut self) {
        if let Some(step) = self.done.last_mut() {
            step.open = false;
        }
    }

    pub fn record(&mut self, edit: Edit) {
        self.kept -= self.undone.drain(..).map(|step| step.edit.len()).sum::<usize>();
        self.last += 1;
        let id = self.last;
        self.kept += edit.len();
        match self.done.last_mut().filter(|step| step.open && step.edit.joins(&edit)) {
            Some(step) => {
                let before = step.edit.len() + edit.len();
                step.edit.join(edit);
                step.id = id;
                self.kept -= before - step.edit.len();
                if step.edit.len() == 0 {
                    self.done.pop();
                }
            }
            None => self.done.push(Step { id, open: true, edit }),
        }
        while self.done.len() > 1 && (self.done.len() > MAX_EDITS || self.kept > MAX_KEPT) {
            let old = self.done.remove(0);
            self.floor = old.id;
            self.kept -= old.edit.len();
        }
    }

    pub fn undo(&mut self) -> Option<Change> {
        let mut step = self.done.pop()?;
        step.open = false;
        let Edit { at, removed, inserted, before, .. } = &step.edit;
        let change =
            Change { range: *at..at + inserted.len(), text: removed.clone(), caret: *before };
        self.undone.push(step);
        self.seal();
        Some(change)
    }

    pub fn redo(&mut self) -> Option<Change> {
        let step = self.undone.pop()?;
        let Edit { at, removed, inserted, after, .. } = &step.edit;
        let end = at + inserted.len();
        let caret = after.unwrap_or(Caret { anchor: end, head: end });
        let change = Change { range: *at..at + removed.len(), text: inserted.clone(), caret };
        self.done.push(step);
        Some(change)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Paper {
        text: String,
        history: History,
    }

    impl Paper {
        fn new(text: &str) -> Self {
            Self { text: text.into(), history: History::default() }
        }

        fn put(&mut self, range: Range<usize>, text: &str, composing: bool) {
            let (at, before) = (range.start, Caret { anchor: range.start, head: range.end });
            let (removed, inserted) = (self.text[range.clone()].into(), text.into());
            self.text.replace_range(range, text);
            self.history.record(Edit { at, removed, inserted, before, after: None, composing });
        }

        fn write(&mut self, text: &str) {
            for c in text.chars() {
                let end = self.text.len();
                self.put(end..end, &c.to_string(), false);
            }
        }

        fn turn(&mut self, change: Option<Change>) -> Option<&str> {
            let change = change?;
            self.text.replace_range(change.range, &change.text);
            Some(&self.text)
        }

        fn undo(&mut self) -> Option<&str> {
            let change = self.history.undo();
            self.turn(change)
        }

        fn redo(&mut self) -> Option<&str> {
            let change = self.history.redo();
            self.turn(change)
        }
    }

    #[test]
    fn typing_is_undone_word_by_word_and_can_be_redone() {
        let mut paper = Paper::new("");
        paper.write("hola que\ntal");
        for left in ["hola que\n", "hola que", "hola ", ""] {
            assert_eq!(paper.undo(), Some(left));
        }
        assert_eq!(paper.undo(), None);
        for back in ["hola ", "hola que", "hola que\n", "hola que\ntal"] {
            assert_eq!(paper.redo(), Some(back));
        }
        assert_eq!(paper.redo(), None);
        paper.undo();
        paper.write("x");
        assert_eq!(paper.redo(), None, "escribir olvida lo deshecho");
        assert_eq!(paper.undo(), Some("hola que\n"));
    }

    #[test]
    fn what_is_deleted_in_a_row_comes_back_together() {
        let mut paper = Paper::new("abcdef");
        paper.put(3..4, "", false);
        paper.put(2..3, "", false);
        paper.put(2..3, "", false);
        assert_eq!(paper.text, "abf");
        assert_eq!(paper.undo(), Some("abcdef"));
        paper.put(1..4, "ñ", false);
        assert_eq!(paper.undo(), Some("abcdef"));
    }

    #[test]
    fn a_composed_letter_is_one_step() {
        let mut paper = Paper::new("a");
        paper.put(1..1, "´", true);
        paper.put(1..3, "é", false);
        assert_eq!((paper.text.as_str(), paper.history.done.len()), ("aé", 1));
        assert_eq!(paper.undo(), Some("a"));
    }

    #[test]
    fn a_letter_composed_inside_a_word_is_part_of_the_word() {
        let mut paper = Paper::new("");
        paper.write("caf");
        paper.put(3..3, "´", true);
        paper.put(3..5, "é", false);
        paper.write("s");
        assert_eq!(paper.text, "cafés");
        assert_eq!(paper.undo(), Some(""));
        assert_eq!(paper.redo(), Some("cafés"));
        assert_eq!(paper.redo(), None);
    }

    #[test]
    fn a_composition_left_halfway_is_not_a_step() {
        let mut paper = Paper::new("a ");
        paper.put(2..2, "´", true);
        paper.put(2..4, "", true);
        assert_eq!((paper.text.as_str(), paper.history.kept), ("a ", 0));
        assert_eq!(paper.undo(), None);
    }

    #[test]
    fn it_knows_when_the_text_is_the_saved_one() {
        let mut paper = Paper::new("");
        assert!(!paper.history.dirty());
        paper.write("ab");
        assert!(paper.history.dirty());
        let at = paper.history.at();
        paper.history.save(at);
        paper.write("c");
        assert!(paper.history.dirty());
        assert_eq!(paper.undo(), Some("ab"));
        assert!(!paper.history.dirty());
        paper.undo();
        assert!(paper.history.dirty());
        paper.write("zz");
        assert!(paper.history.dirty(), "tiene otro texto con los mismos pasos");
    }

    #[test]
    fn old_steps_are_forgotten_without_losing_the_saved_mark() {
        let mut paper = Paper::new("");
        for _ in 0..MAX_EDITS + 5 {
            let end = paper.text.len();
            paper.put(end..end, "\n", false);
        }
        assert_eq!(paper.history.done.len(), MAX_EDITS);
        while paper.undo().is_some() {}
        assert_eq!(paper.text.len(), 5);
        assert!(paper.history.dirty(), "ya no puede volver a lo guardado");
        assert_eq!(paper.history.kept, MAX_EDITS);
        paper.put(0..0, &"x".repeat(MAX_KEPT + 1), false);
        assert_eq!(paper.history.done.len(), 1);
    }
}
