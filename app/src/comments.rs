use std::{
    collections::BTreeMap,
    fs, io,
    ops::Range,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use stardust_core::SessionId;
use stardust_texts::t;

use crate::{
    diff::{DiffText, LineKind},
    settings::write,
};

pub const MAX_LINES: usize = 200;
pub const MAX_COMMENTS: usize = 100;
const CONTEXT: usize = 5;
const NEEDED: usize = 3;
const LETTERS: usize = 4;
const QUOTED_LINES: usize = 30;
const QUOTED_CHARS: usize = 300;
const MAX_MESSAGE: usize = 48 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    path: String,
    numbers: Option<(u32, u32)>,
    removed: bool,
    lines: Vec<String>,
    before: Vec<String>,
    after: Vec<String>,
    rival: usize,
    twin: (usize, usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: u32,
    pub anchor: Anchor,
    pub text: String,
    pub outdated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    placed: Option<String>,
    #[serde(skip)]
    pub lines: Option<Range<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InBox {
    Out,
    Old,
    In,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comments(BTreeMap<SessionId, Vec<Comment>>);

pub struct Placed {
    pub text: String,
    pub left_out: usize,
}

fn code(line: &str) -> &str {
    line.get(1..).unwrap_or_default()
}

fn same(one: &str, other: &str) -> bool {
    one.starts_with('-') == other.starts_with('-') && code(one) == code(other)
}

fn telling(line: &str) -> bool {
    code(line).chars().filter(|c| c.is_alphanumeric()).count() >= LETTERS
}

impl Anchor {
    pub fn at(diff: &DiffText, lines: Range<usize>) -> Option<Self> {
        let block = diff.block(lines.start)?;
        if lines.is_empty() || lines.end > block.end || lines.len() > MAX_LINES {
            return None;
        }
        let file = diff.file_of(lines.start)?;
        let texts = |range: Range<usize>| -> Vec<String> {
            range.map(|line| diff.line(line).to_owned()).collect()
        };
        let removed = lines.clone().all(|line| diff.kind(line) == LineKind::Removed);
        let of = lines.clone().filter(|line| removed || diff.kind(*line) != LineKind::Removed);
        let numbers: Vec<_> = of.filter_map(|line| diff.number(line)).collect();
        let mut anchor = Self {
            path: file.path,
            numbers: numbers.first().copied().zip(numbers.last().copied()),
            removed,
            lines: texts(lines.clone()),
            before: texts(lines.start.saturating_sub(CONTEXT).max(block.start)..lines.start),
            after: texts(lines.end..(lines.end + CONTEXT).min(block.end)),
            rival: 0,
            twin: (0, 1),
        };
        let found = anchor.found(diff);
        let whole = anchor.context();
        let twins: Vec<_> = found.iter().filter(|(_, score)| *score == whole).collect();
        anchor.twin = (twins.iter().position(|(at, _)| *at == lines.start)?, twins.len());
        let others = found.iter().filter(|(at, _)| *at != lines.start);
        anchor.rival = others.map(|(_, score)| *score).max().unwrap_or(0);
        Some(anchor)
    }

    fn context(&self) -> usize {
        self.before.len() + self.after.len()
    }

    fn found(&self, diff: &DiffText) -> Vec<(usize, usize)> {
        let mut found = vec![];
        let is_mine = |file: &crate::diff::Part| {
            file.path == self.path || file.was.as_deref() == Some(&self.path)
        };
        for file in diff.files().into_iter().filter(is_mine) {
            let mut at = file.lines.start;
            while at < file.lines.end {
                let Some(block) = diff.block(at) else {
                    at += 1;
                    continue;
                };
                for start in block.start..(block.end + 1).saturating_sub(self.lines.len()) {
                    if self.reads(diff, start) {
                        found.push((start, self.score(diff, start, &block)));
                    }
                }
                at = block.end;
            }
        }
        found
    }

    fn reads(&self, diff: &DiffText, start: usize) -> bool {
        self.lines.iter().zip(start..).all(|(mine, line)| same(mine, diff.line(line)))
    }

    fn score(&self, diff: &DiffText, start: usize, block: &Range<usize>) -> usize {
        let matches = |(mine, line): &(&String, usize)| same(mine, diff.line(*line));
        let before = self.before.iter().rev().zip((block.start..start).rev());
        let after = self.after.iter().zip(start + self.lines.len()..block.end);
        before.take_while(matches).count() + after.take_while(matches).count()
    }

    fn tells(&self, diff: &DiffText, start: usize, block: &Range<usize>) -> bool {
        let matches = |(mine, line): &(&String, usize)| same(mine, diff.line(*line));
        let before = self.before.iter().rev().zip((block.start..start).rev());
        let after = self.after.iter().zip(start + self.lines.len()..block.end);
        let kept = before.take_while(matches).chain(after.take_while(matches));
        let kept = kept.filter(|(mine, _)| telling(mine)).count();
        kept + self.lines.iter().filter(|line| telling(line)).count() >= 2
    }

    pub fn follow(&self, diff: &DiffText) -> Option<Range<usize>> {
        let found = self.found(diff);
        let best = found.iter().map(|(_, score)| *score).max()?;
        let tied: Vec<_> = found.iter().filter(|(_, score)| *score == best).collect();
        let whole = self.context();
        let start = if best == whole && tied.len() == self.twin.1 {
            tied[self.twin.0].0
        } else {
            let [(start, _)] = tied[..] else { return None };
            let start = *start;
            let block = diff.block(start)?;
            let enough = best > self.rival && best >= NEEDED.min(whole);
            if !enough || !self.tells(diff, start, &block) {
                return None;
            }
            start
        };
        Some(start..start + self.lines.len())
    }

    pub fn track(&mut self, diff: &DiffText) -> Option<Range<usize>> {
        let lines = self.follow(diff)?;
        if let Some(anchor) = Self::at(diff, lines.clone()) {
            *self = anchor;
        }
        Some(lines)
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn first_line(&self) -> &str {
        let line = self.lines.iter().find(|line| telling(line)).or(self.lines.first());
        line.map_or("", |line| code(line).trim())
    }

    pub fn place(&self) -> String {
        match (self.numbers, self.removed) {
            (None, _) => String::new(),
            (Some((from, to)), false) if from == to => t!(comments.line, n = from),
            (Some((from, to)), false) => t!(comments.lines, from = from, to = to),
            (Some((from, to)), true) if from == to => t!(comments.old_line, n = from),
            (Some((from, to)), true) => t!(comments.old_lines, from = from, to = to),
        }
    }

    fn head(&self, outdated: bool) -> String {
        let path = match self.path.contains('`') {
            true => format!("`` {} ``", self.path),
            false => format!("`{}`", self.path),
        };
        match outdated {
            false => t!(comments.head, path = path, place = self.place()),
            true => t!(comments.old_head, path = path, place = self.place()),
        }
    }

    fn quote(&self) -> String {
        let cut = |line: &String| match line.char_indices().nth(QUOTED_CHARS) {
            Some((end, _)) => format!("{}…", &line[..end]),
            None => line.clone(),
        };
        let mut lines: Vec<_> = self.lines.iter().take(QUOTED_LINES).map(cut).collect();
        let left = self.lines.len() - lines.len();
        if left > 0 {
            lines.push(t!(comments.more_lines, n = left));
        }
        let longest = lines.iter().map(|line| longest_run(line)).max().unwrap_or(0);
        let fence = "`".repeat(longest.max(2) + 1);
        format!("{fence}diff\n{}\n{fence}", lines.join("\n"))
    }
}

fn longest_run(line: &str) -> usize {
    line.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

impl Comment {
    fn block(&self) -> String {
        let (head, quote) = (self.anchor.head(self.outdated), self.anchor.quote());
        format!("{head}\n{quote}\n{}", self.text)
    }

    pub fn in_box(&self, text: &str) -> InBox {
        let Some(placed) = &self.placed else { return InBox::Out };
        match text.contains(placed.as_str()) {
            true if *placed == self.block() => InBox::In,
            true => InBox::Old,
            false if text.contains(first_line(placed)) => InBox::In,
            false => InBox::Out,
        }
    }
}

fn first_line(block: &str) -> &str {
    block.lines().next().unwrap_or_default()
}

fn path() -> Option<PathBuf> {
    Some(stardust_system::state().ok()?.join("comments.json"))
}

impl Comments {
    pub fn load() -> Self {
        path().map(|path| Self::load_from(&path)).unwrap_or_default()
    }

    fn load_from(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else { return Self::default() };
        serde_json::from_str(&text).unwrap_or_else(|_| {
            let _ = fs::rename(path, path.with_extension("unreadable.json"));
            Self::default()
        })
    }

    pub fn save(&self) -> io::Result<()> {
        write(&path().ok_or(io::ErrorKind::NotFound)?, self)
    }

    pub fn of(&self, session: SessionId) -> &[Comment] {
        self.0.get(&session).map_or(&[], Vec::as_slice)
    }

    pub fn add(&mut self, session: SessionId, mut anchor: Anchor, text: String, diff: &DiffText) {
        let all = self.0.entry(session).or_default();
        let id = all.iter().map(|comment| comment.id + 1).max().unwrap_or(0);
        let lines = anchor.track(diff);
        let outdated = lines.is_none();
        all.push(Comment { id, anchor, text, outdated, placed: None, lines });
    }

    pub fn edit(&mut self, session: SessionId, id: u32, text: String) -> bool {
        let mut all = self.0.get_mut(&session).into_iter().flatten();
        let found = all.find(|comment| comment.id == id);
        found.map(|comment| comment.text = text).is_some()
    }

    pub fn remove(&mut self, session: SessionId, gone: impl Fn(&Comment) -> bool) -> bool {
        let Some(all) = self.0.get_mut(&session) else { return false };
        let before = all.len();
        all.retain(|comment| !gone(comment));
        let changed = all.len() != before;
        if all.is_empty() {
            self.0.remove(&session);
        }
        changed
    }

    pub fn forget(&mut self, gone: impl Fn(SessionId) -> bool) -> bool {
        let before = self.0.len();
        self.0.retain(|session, _| !gone(*session));
        self.0.len() != before
    }

    pub fn follow(&mut self, session: SessionId, diff: &DiffText) -> bool {
        let mut changed = false;
        for comment in self.0.get_mut(&session).into_iter().flatten() {
            let old = comment.anchor.clone();
            let lines = comment.anchor.track(diff);
            let outdated = lines.is_none();
            changed |= old != comment.anchor || outdated != comment.outdated;
            (comment.outdated, comment.lines) = (outdated, lines);
        }
        changed
    }

    pub fn place(&mut self, session: SessionId, written: &str) -> Placed {
        let mut text = written.trim_end().to_owned();
        let (mut left_out, mut fresh) = (0, vec![]);
        let mut all: Vec<_> = self.0.get_mut(&session).into_iter().flatten().collect();
        all.sort_by_key(|c| c.lines.as_ref().map_or(usize::MAX, |lines| lines.start));
        for comment in all {
            let state = comment.in_box(&text);
            if state == InBox::In {
                continue;
            }
            let block = comment.block();
            let used = text.len() + fresh.iter().map(String::len).sum::<usize>();
            if used > 0 && used + block.len() > MAX_MESSAGE {
                left_out += 1;
                continue;
            }
            match comment.placed.replace(block.clone()) {
                Some(old) if state == InBox::Old => text = text.replacen(&old, &block, 1),
                _ => fresh.push(block),
            }
        }
        let intro = t!(comments.intro);
        if !fresh.is_empty() && !text.contains(intro) {
            fresh.insert(0, intro.to_owned());
        }
        let parts = Some(text).filter(|text| !text.is_empty()).into_iter().chain(fresh);
        Placed { text: parts.collect::<Vec<_>>().join("\n\n"), left_out }
    }

    pub fn sent(&mut self, session: SessionId, text: &str) -> bool {
        let heads: Vec<_> = self.of(session).iter().filter_map(|c| c.placed.clone()).collect();
        let repeated = |head: &str| heads.iter().filter(|one| first_line(one) == head).count() > 1;
        self.remove(session, |comment| {
            let Some(placed) = &comment.placed else { return false };
            let head = first_line(placed);
            text.contains(placed.as_str()) || (text.contains(head) && !repeated(head))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: SessionId = SessionId(1);

    fn file(path: &str, hunks: &[&str]) -> String {
        let mut diff = format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n");
        for hunk in hunks {
            diff += &format!("@@ -1,9 +1,9 @@\n{hunk}");
        }
        diff
    }

    fn parse(diff: &str) -> DiffText {
        DiffText::parse(diff)
    }

    fn at(diff: &DiffText, text: &str) -> usize {
        (0..diff.lines()).find(|line| diff.line(*line) == text).unwrap()
    }

    fn anchor(diff: &DiffText, text: &str) -> Anchor {
        let line = at(diff, text);
        Anchor::at(diff, line..line + 1).unwrap()
    }

    const CODE: &str =
        " fn total() {\n-    old(1);\n+    let sum = add(1);\n+    check(sum);\n     sum\n }\n";

    #[test]
    fn a_comment_follows_code_that_moves_without_changing() {
        let before = parse(&file("a.rs", &[CODE]));
        let mine = anchor(&before, "+    check(sum);");
        let above = "+use std::io;\n+use std::fs;\n \n";
        let moved = parse(&(file("0.rs", &["+x\n"]) + &file("a.rs", &[&format!("{above}{CODE}")])));
        let to = at(&moved, "+    check(sum);");
        assert_eq!(mine.follow(&moved), Some(to..to + 1));
        assert_eq!(anchor(&moved, "+    check(sum);").numbers, Some((6, 6)));
    }

    #[test]
    fn code_that_changes_leaves_the_comment_out_of_date() {
        let before = parse(&file("a.rs", &[CODE]));
        let mine = anchor(&before, "+    check(sum);");
        for changed in [
            CODE.replace("check(sum)", "check(sum + 1)"),
            CODE.replace("+    check(sum);\n", ""),
            CODE.replace("+    check(sum);", "-    check(sum);"),
        ] {
            assert_eq!(mine.follow(&parse(&file("a.rs", &[&changed]))), None, "{changed}");
        }
        assert_eq!(mine.follow(&parse(&file("b.rs", &[CODE]))), None);
        assert_eq!(mine.follow(&parse("")), None);
        let mut range = Anchor::at(&before, at(&before, "-    old(1);")..before.lines()).unwrap();
        assert_eq!((range.lines.len(), range.numbers), (5, Some((2, 5))));
        assert!(range.follow(&before).is_some());
        range.lines[1] += "x";
        assert!(range.follow(&before).is_none());
    }

    #[test]
    fn a_comment_never_jumps_to_code_that_only_looks_alike() {
        let one = "+fn one() {\n+    start();\n+    return None;\n+}\n";
        let two = "+fn two() {\n+    begin();\n+    return None;\n+}\n";
        let before = parse(&file("a.rs", &[one, two]));
        let mine = anchor(&before, "+    return None;");
        let changed = one.replace("return None", "return Some(1)");
        assert_eq!(mine.follow(&parse(&file("a.rs", &[&changed, two]))), None);
        assert_eq!(mine.follow(&parse(&file("a.rs", &[two]))), None);

        let brace = Anchor::at(&before, at(&before, "+}")..at(&before, "+}") + 1).unwrap();
        assert_eq!(brace.follow(&parse(&file("a.rs", &[two]))), None);
        let swapped = parse(&file("a.rs", &[two, one]));
        let to = at(&swapped, "+    start();") + 1;
        assert_eq!(mine.follow(&swapped), Some(to..to + 1));
    }

    #[test]
    fn equal_blocks_are_told_apart_only_while_there_are_as_many() {
        let block = "+call();\n+again();\n";
        let before = parse(&file("a.rs", &[block, block]));
        let second = at(&before, "+again();") + 3;
        let mine = Anchor::at(&before, second..second + 1).unwrap();
        assert_eq!(mine.twin, (1, 2));
        assert_eq!(mine.follow(&before), Some(second..second + 1));
        assert_eq!(mine.follow(&parse(&file("a.rs", &[block]))), None);
    }

    #[test]
    fn a_renamed_file_keeps_its_comments_and_a_deleted_one_is_read_by_its_old_lines() {
        let before = parse(&file("a.rs", &[CODE]));
        let mine = anchor(&before, "+    check(sum);");
        let renamed = format!(
            "diff --git a/a.rs b/c.rs\nsimilarity index 90%\nrename from a.rs\nrename to c.rs\n\
            --- a/a.rs\n+++ b/c.rs\n@@ -1,9 +1,9 @@\n{CODE}"
        );
        let renamed = parse(&renamed);
        let lines = mine.follow(&renamed).unwrap();
        assert_eq!(Anchor::at(&renamed, lines).unwrap().path, "c.rs");

        let gone = "diff --git a/a.rs b/a.rs\ndeleted file mode 100644\n--- a/a.rs\n+++ /dev/null\n\
            @@ -1,2 +0,0 @@\n-one();\n-two();\n";
        let gone = parse(gone);
        let old = anchor(&gone, "-two();");
        assert!(old.removed && old.numbers == Some((2, 2)) && old.path == "a.rs");

        let binary = "diff --git a/i.png b/i.png\nindex 1..2 100644\n\
            Binary files a/i.png and b/i.png differ\n";
        let binary = parse(binary);
        assert!((0..binary.lines()).all(|line| Anchor::at(&binary, line..line + 1).is_none()));
    }

    #[test]
    fn a_range_stays_inside_its_hunk() {
        let diff = parse(&file("a.rs", &["+one();\n", "+two();\n"]));
        let first = at(&diff, "+one();");
        assert!(Anchor::at(&diff, first..first + 3).is_none());
        assert!(Anchor::at(&diff, first - 1..first + 1).is_none());
    }

    fn commented(diff: &DiffText, notes: &[(&str, &str)]) -> Comments {
        let mut all = Comments::default();
        for (line, text) in notes {
            all.add(SESSION, anchor(diff, line), (*text).into(), diff);
        }
        all
    }

    #[test]
    fn the_message_has_each_file_line_code_and_comment() {
        let diff = parse(&file("a.rs", &[CODE]));
        let mut all =
            commented(&diff, &[("+    check(sum);", "¿Y si falla?"), ("-    old(1);", "No")]);
        let Placed { text, left_out } = all.place(SESSION, "Antes de seguir:\n");
        assert_eq!(left_out, 0);
        assert!(text.starts_with("Antes de seguir:\n\n"));
        assert_eq!(text.matches(t!(comments.intro)).count(), 1);
        let line: String = t!(comments.line, n = 3);
        let head: String = t!(comments.head, path = "`a.rs`", place = line);
        assert!(text.contains(&format!("{head}\n```diff\n+    check(sum);\n```\n¿Y si falla?")));
        assert!(text.contains("```diff\n-    old(1);\n```\nNo"));
        assert_eq!(all.place(SESSION, &text).text, text, "no se repite");
    }

    #[test]
    fn quoted_code_cannot_close_its_own_quote_and_is_cut() {
        let long = "+".to_owned() + &"x".repeat(5000);
        let many: String = (0..60).map(|n| format!("+line{n}();\n")).collect();
        let diff = parse(&file("a.md", &[&format!("+````\n{long}\n{many}")]));
        let start = at(&diff, "+````");
        let quote = Anchor::at(&diff, start..start + 62).unwrap().quote();
        assert!(quote.starts_with("`````diff\n") && quote.ends_with("\n`````"));
        assert!(quote.len() < 2000 && quote.lines().count() == QUOTED_LINES + 3, "{quote}");
    }

    #[test]
    fn what_changes_after_putting_it_in_the_message_is_updated_there() {
        let diff = parse(&file("a.rs", &[CODE]));
        let mut all = commented(&diff, &[("+    check(sum);", "uno")]);
        let text = all.place(SESSION, "").text;
        assert_eq!(all.of(SESSION)[0].in_box(&text), InBox::In);
        assert_eq!(all.of(SESSION)[0].in_box(""), InBox::Out);
        assert!(all.edit(SESSION, 0, "dos".into()));
        assert_eq!(all.of(SESSION)[0].in_box(&text), InBox::Old);
        all.add(SESSION, anchor(&diff, "-    old(1);"), "tres".into(), &diff);
        let text = all.place(SESSION, &text).text;
        assert!(!text.contains("uno") && text.contains("dos") && text.contains("tres"));
        assert_eq!(text.matches("```diff").count(), 2);
    }

    #[test]
    fn only_what_was_sent_is_forgotten() {
        let diff = parse(&file("a.rs", &[CODE]));
        let mut all = commented(&diff, &[("-    old(1);", "uno"), ("+    check(sum);", "dos")]);
        assert!(!all.sent(SESSION, "uno dos"), "no estaban en el mensaje");
        let text = all.place(SESSION, "").text;
        let half = &text[..text.find(&all.of(SESSION)[1].block()).unwrap()];
        assert!(all.sent(SESSION, &half.replace("uno", "otra cosa")));
        assert_eq!(all.of(SESSION).iter().map(|c| &c.text[..]).collect::<Vec<_>>(), ["dos"]);
        assert!(all.sent(SESSION, &text));
        assert_eq!(all, Comments::default());
    }

    #[test]
    fn a_message_never_grows_beyond_what_fits() {
        let diff = parse(&file("a.rs", &[CODE]));
        let long = "x".repeat(20 * 1024);
        let mut all = commented(&diff, &[("+    check(sum);", &long), ("-    old(1);", &long)]);
        all.add(SESSION, anchor(&diff, "     sum"), long, &diff);
        let Placed { text, left_out } = all.place(SESSION, "");
        assert!(text.len() < MAX_MESSAGE + 1024 && left_out == 1);
        assert!(all.sent(SESSION, &text));
        assert_eq!(all.of(SESSION).len(), 1);
    }

    #[test]
    fn comments_survive_closing_and_find_their_lines_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("comments.json");
        let diff = parse(&file("a.rs", &[CODE]));
        let mut all = commented(&diff, &[("+    check(sum);", "uno")]);
        write(&path, &all).unwrap();
        let mut back = Comments::load_from(&path);
        assert_eq!(back.of(SESSION)[0].lines, None);
        assert!(!back.follow(SESSION, &diff));
        assert_eq!(back, all);

        let changed = parse(&file("a.rs", &[&CODE.replace("check(sum)", "verify(sum)")]));
        assert!(back.follow(SESSION, &changed) && back.of(SESSION)[0].outdated);
        assert!(back.place(SESSION, "").text.contains("+    check(sum);"));
        assert!(back.follow(SESSION, &diff) && !back.of(SESSION)[0].outdated);

        assert!(!all.forget(|session| session != SESSION));
        assert!(all.forget(|session| session == SESSION));

        fs::write(&path, "roto").unwrap();
        assert_eq!(Comments::load_from(&path), Comments::default());
        assert_eq!(
            fs::read_to_string(dir.path().join("comments.unreadable.json")).unwrap(),
            "roto"
        );
    }
}
