use std::collections::VecDeque;

use gpui::SharedString;
use stardust_core::{ProjectTask, SessionId, TaskKind};

use crate::text;

const KEEP: usize = 2000;
const LINE_CHARS: usize = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    pub session: SessionId,
    pub kind: TaskKind,
    pub run: u32,
}

impl From<&ProjectTask> for Source {
    fn from(task: &ProjectTask) -> Self {
        Self { session: task.session, kind: task.kind, run: task.run }
    }
}

#[derive(Default)]
pub struct Output {
    source: Option<Source>,
    first: u64,
    lines: VecDeque<SharedString>,
    asked: bool,
}

impl Output {
    pub fn follow(&mut self, source: Option<Source>) -> bool {
        let moved = self.source != source;
        if moved {
            *self = Self { source, ..Self::default() };
        }
        moved
    }

    pub fn source(&self) -> Option<Source> {
        self.source
    }

    pub fn lines(&self) -> &VecDeque<SharedString> {
        &self.lines
    }

    pub fn cut(&self) -> bool {
        self.first > 0
    }

    pub fn widest(&self) -> Option<usize> {
        (0..self.lines.len()).max_by_key(|ix| self.lines[*ix].len())
    }

    fn next(&self) -> u64 {
        self.first + self.lines.len() as u64
    }

    pub fn want(&mut self, total: u64) -> Option<(Source, u64)> {
        let source = self.source.filter(|_| !self.asked && self.next() < total)?;
        self.asked = true;
        Some((source, self.next()))
    }

    pub fn receive(&mut self, source: Source, (start, lines): (u64, Vec<String>)) -> bool {
        if self.source != Some(source) {
            return false;
        }
        self.asked = false;
        if lines.is_empty() || start < self.next() {
            return false;
        }
        if start > self.next() {
            self.lines.clear();
            self.first = start;
        }
        self.lines.extend(lines.iter().map(|line| text::clean(line, LINE_CHARS).into()));
        let extra = self.lines.len().saturating_sub(KEEP);
        self.lines.drain(..extra);
        self.first += extra as u64;
        true
    }

    pub fn disconnected(&mut self) {
        self.asked = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(run: u32) -> Source {
        Source { session: SessionId(1), kind: TaskKind::Start, run }
    }

    fn lines(range: std::ops::Range<u64>) -> (u64, Vec<String>) {
        (range.start, range.map(|n| format!("línea {n}")).collect())
    }

    #[test]
    fn output_is_asked_once_and_joined_in_order() {
        let mut output = Output::default();
        assert_eq!(output.want(5), None, "nadie lo mira");
        assert!(output.follow(Some(source(1))) && !output.follow(Some(source(1))));
        assert_eq!(output.want(0), None);
        assert_eq!(output.want(3), Some((source(1), 0)));
        assert_eq!(output.want(9), None, "ya está pedido");
        assert!(output.receive(source(1), lines(0..3)));
        assert_eq!(output.want(9), Some((source(1), 3)));
        assert!(!output.receive(source(1), lines(1..4)), "no se repite nada");
        assert!(!output.cut() && output.lines().len() == 3);
        assert!(output.follow(Some(source(2))));
        assert!(!output.receive(source(1), lines(3..9)), "llega tarde");
        assert!(output.lines().is_empty());
    }

    #[test]
    fn what_is_kept_has_a_limit_and_says_so() {
        let mut output = Output::default();
        output.follow(Some(source(1)));
        output.receive(source(1), lines(0..2500));
        assert_eq!((output.lines().len(), output.next(), output.cut()), (KEEP, 2500, true));
        output.receive(source(1), lines(9000..9001));
        assert_eq!((output.lines().len(), output.next()), (1, 9001), "lo perdido no se inventa");
        output.receive(source(1), (9001, vec![format!("\u{1b}[31m{}", "x".repeat(9999))]));
        assert!(output.lines()[1].starts_with('x') && output.lines()[1].len() < LINE_CHARS + 20);
    }
}
