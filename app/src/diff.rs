use stardust_texts::t;
use std::ops::Range;

use crate::text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    File,
    Meta,
    Warning,
    Hunk,
    Added,
    Removed,
    Context,
}

struct Line {
    text: Range<usize>,
    kind: LineKind,
    number: Option<u32>,
}

pub struct Row<'a> {
    pub kind: LineKind,
    pub text: &'a str,
    pub number: Option<u32>,
}

#[derive(Default)]
pub struct DiffText {
    text: String,
    lines: Vec<Line>,
    pub warnings: Vec<(String, Warning)>,
    rows: Vec<(u32, Range<u32>)>,
    cols: usize,
}

pub type Warning = fn() -> &'static str;

impl DiffText {
    pub fn parse(diff: &str) -> Self {
        let mut text = String::with_capacity(diff.len());
        let (mut lines, mut warnings) = (vec![], vec![]);
        let mut file = String::new();
        let (mut old, mut new) = (0, 0);
        let mut header = true;
        for line in diff.split_terminator('\n') {
            if let Some(paths) = line.strip_prefix("diff --git ") {
                header = true;
                let path = paths.rsplit_once(" b/").map_or(paths, |(_, path)| path);
                file = text::clean(path, 200);
            } else if let Some(starts) = hunk(line) {
                (old, new) = starts;
                header = false;
            }
            let warning = if header { warning(line) } else { None };
            if let Some(warning) = warning {
                warnings.push((file.clone(), warning));
            }
            let (kind, number) = match line.as_bytes().first() {
                Some(b'+') if !header => (LineKind::Added, Some(next(&mut new))),
                Some(b'-') if !header => (LineKind::Removed, Some(next(&mut old))),
                Some(b' ') | None if !header => {
                    next(&mut old);
                    (LineKind::Context, Some(next(&mut new)))
                }
                _ if warning.is_some() => (LineKind::Warning, None),
                Some(b'd') if line.starts_with("diff ") => (LineKind::File, None),
                Some(b'@') => (LineKind::Hunk, None),
                _ => (LineKind::Meta, None),
            };
            let start = text.len();
            text.push_str(&text::reveal(line));
            lines.push(Line { text: start..text.len(), kind, number });
        }
        text.shrink_to_fit();
        Self { text, lines, warnings, rows: vec![], cols: 0 }
    }

    pub fn wrap(&mut self, cols: usize) {
        let cols = cols.max(20);
        if self.cols == cols {
            return;
        }
        self.cols = cols;
        self.rows.clear();
        for (i, line) in self.lines.iter().enumerate() {
            for part in text::wrap(&self.text[line.text.clone()], cols) {
                let at = |n: usize| (line.text.start + n) as u32;
                self.rows.push((i as u32, at(part.start)..at(part.end)));
            }
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn row(&self, ix: usize) -> Row<'_> {
        let (line, range) = &self.rows[ix];
        let line = &self.lines[*line as usize];
        let first = range.start as usize == line.text.start;
        Row {
            kind: line.kind,
            text: &self.text[range.start as usize..range.end as usize],
            number: line.number.filter(|_| first),
        }
    }
}

fn warning(line: &str) -> Option<Warning> {
    if line.starts_with("Binary files ") || line == "GIT binary patch" {
        return Some(|| t!(warning.binary));
    }
    let mode = ["new file mode ", "deleted file mode ", "new mode "]
        .iter()
        .find_map(|prefix| line.strip_prefix(prefix))
        .or_else(|| line.strip_prefix("index ")?.split_once(' ').map(|(_, mode)| mode))?;
    match mode.trim() {
        "120000" => Some(|| t!(warning.symlink)),
        "160000" => Some(|| t!(warning.submodule)),
        "100755" if line.starts_with("new file") => Some(|| t!(warning.new_executable)),
        "100755" if line.starts_with("new mode") => Some(|| t!(warning.now_executable)),
        _ if line.starts_with("new mode") => Some(|| t!(warning.permissions)),
        _ => None,
    }
}

fn next(n: &mut u32) -> u32 {
    let current = *n;
    *n = n.saturating_add(1);
    current
}

fn hunk(line: &str) -> Option<(u32, u32)> {
    let (old, rest) = line.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let start = |s: &str| s.split(',').next()?.parse().ok();
    Some((start(old)?, start(new)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/x.sql b/x.sql\n--- a/x.sql\n+++ b/x.sql\n\
        @@ -3,3 +3,3 @@ ctx\n igual\n--- comentario viejo\n+++ suma\n fin\n\
        diff --git a/y b/y\n";

    fn rows(diff: &DiffText) -> Vec<(LineKind, Option<u32>, &str)> {
        (0..diff.len()).map(|i| diff.row(i)).map(|r| (r.kind, r.number, r.text)).collect()
    }

    #[test]
    fn classifies_and_numbers_lines() {
        use LineKind::*;
        let mut diff = DiffText::parse(DIFF);
        diff.wrap(80);
        assert_eq!(
            rows(&diff),
            [
                (File, None, "diff --git a/x.sql b/x.sql"),
                (Meta, None, "--- a/x.sql"),
                (Meta, None, "+++ b/x.sql"),
                (Hunk, None, "@@ -3,3 +3,3 @@ ctx"),
                (Context, Some(3), " igual"),
                (Removed, Some(4), "--- comentario viejo"),
                (Added, Some(4), "+++ suma"),
                (Context, Some(5), " fin"),
                (File, None, "diff --git a/y b/y"),
            ]
        );
    }

    #[test]
    fn changes_that_lines_do_not_show_are_flagged() {
        stardust_texts::set_lang(stardust_texts::Lang::Es);
        let diff = DiffText::parse(
            "diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n\
             diff --git a/x b/x\nnew file mode 120000\nindex 000..1\n--- /dev/null\n+++ b/x\n\
             @@ -0,0 +1 @@\n+/etc/passwd\n+new mode 100755\n\
             diff --git a/lib b/lib\nindex 1..2 160000\n--- a/lib\n+++ b/lib\n\
             @@ -1 +1 @@\n-Subproject commit 1\n+Subproject commit 2\n\
             diff --git a/i.png b/i.png\nindex 1..2 100644\nBinary files a/i.png and b/i.png differ",
        );
        let found: Vec<_> = diff
            .warnings
            .iter()
            .map(|(file, w)| [file.as_str(), w().split([',', ':']).next().unwrap()])
            .collect();
        assert_eq!(
            found,
            [
                ["run.sh", "cambian los permisos"],
                ["x", "enlace simbólico"],
                ["lib", "submódulo"],
                ["i.png", "archivo binario"],
            ]
        );
    }

    #[test]
    fn wrong_hunk_lengths_never_hide_changes() {
        use LineKind::*;
        let kinds = |text: &str| {
            let mut diff = DiffText::parse(text);
            diff.wrap(80);
            rows(&diff).iter().map(|r| r.0).collect::<Vec<_>>()
        };
        let long = "@@ -1,9 +1,9 @@\n a\ndiff --git a/y b/y\n--- a/y\n+++ b/y\n@@ -1 +1 @@\n+b";
        assert_eq!(kinds(long), [Hunk, Context, File, Meta, Meta, Hunk, Added]);
        assert_eq!(kinds("@@ -1 +1 @@\n+a\n-b\n+c\n-d"), [Hunk, Added, Removed, Added, Removed]);
    }

    #[test]
    fn code_pushed_off_screen_still_shows() {
        let hidden = format!("@@ -0,0 +1 @@\n+ok();{}malo(\u{202e});", " ".repeat(3000));
        let mut diff = DiffText::parse(&hidden);
        diff.wrap(100);
        let rows = rows(&diff);
        assert!(rows.iter().all(|r| r.2.chars().count() <= 100));
        assert!(rows.iter().any(|r| r.2.contains("malo(‹U+202E›);") && r.0 == LineKind::Added));
        assert_eq!(rows.iter().filter(|r| r.1.is_some()).count(), 1);
    }
}
