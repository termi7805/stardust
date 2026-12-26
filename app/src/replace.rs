use std::{
    collections::HashMap,
    fmt,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use regex::{Captures, Regex};
use stardust_texts::t;

use crate::{
    files::{Known, MAX_BYTES, Reach, Refusal, Root, Stamp, Trouble, digest},
    search::Search,
};

const MAX_MARKS: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Part {
    Text(String),
    Group(usize),
}

#[derive(Clone, Debug)]
pub struct Rewrite {
    pattern: Regex,
    parts: Vec<Part>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Order {
    pub path: PathBuf,
    pub digest: u64,
    pub lines: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub line: usize,
    now: Range<usize>,
    was: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub digest: u64,
    pub times: usize,
    pub edits: Vec<Edit>,
    was: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    Changed,
    Open,
    Link,
    Trouble(Trouble),
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub done: Vec<Change>,
    pub skipped: Vec<(PathBuf, Why)>,
    pub left: usize,
}

#[derive(Debug, Default)]
pub struct Progress {
    pub done: AtomicUsize,
    pub stop: AtomicBool,
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed => f.write_str(t!(contents.why_changed)),
            Self::Open => f.write_str(t!(contents.why_open)),
            Self::Link => f.write_str(t!(contents.why_link)),
            Self::Trouble(trouble) => trouble.fmt(f),
        }
    }
}

impl From<Trouble> for Why {
    fn from(trouble: Trouble) -> Self {
        Self::Trouble(trouble)
    }
}

impl From<Refusal> for Why {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Changed => Self::Changed,
            Refusal::Gone => Self::Trouble(Trouble::Missing),
            Refusal::Trouble(trouble) => Self::Trouble(trouble),
        }
    }
}

impl Rewrite {
    pub fn new(search: &Search, text: &str, regex: bool) -> Result<Self, String> {
        let pattern = search.pattern().clone();
        let parts = match regex {
            true => parts(text, &pattern)?,
            false => vec![Part::Text(text.to_owned())],
        };
        Ok(Self { pattern, parts })
    }

    pub fn line(&self, line: &str) -> (String, Vec<Range<usize>>, usize) {
        let (mut new, mut marks) = (String::with_capacity(line.len()), vec![]);
        let (mut at, mut times) = (0, 0);
        for found in self.pattern.captures_iter(line) {
            let whole = found.get_match().range();
            if whole.is_empty() {
                continue;
            }
            new.push_str(&line[at..whole.start]);
            let start = new.len();
            self.fill(&found, &mut new);
            if marks.len() < MAX_MARKS {
                marks.push(start..new.len());
            }
            (at, times) = (whole.end, times + 1);
        }
        new.push_str(&line[at..]);
        (new, marks, times)
    }

    fn fill(&self, found: &Captures, new: &mut String) {
        for part in &self.parts {
            new.push_str(match part {
                Part::Text(text) => text,
                Part::Group(group) => found.get(*group).map_or("", |group| group.as_str()),
            });
        }
    }

    fn file(&self, root: &Root, order: &Order) -> Result<Option<Change>, Why> {
        let (old, stamp) = read(root, &order.path, order.digest)?;
        let mut new = String::with_capacity(old.len());
        let (mut edits, mut times) = (vec![], 0);
        for (ix, whole) in old.split_inclusive('\n').enumerate() {
            let line = whole.strip_suffix('\n').unwrap_or(whole);
            let line = line.strip_suffix('\r').unwrap_or(line);
            if order.lines.binary_search(&(ix + 1)).is_err() {
                new.push_str(whole);
                continue;
            }
            let (text, _, found) = self.line(line);
            let start = new.len();
            new.push_str(&text);
            times += found;
            if text != line {
                edits.push(Edit { line: ix + 1, now: start..new.len(), was: line.to_owned() });
            }
            new.push_str(&whole[line.len()..]);
        }
        if edits.is_empty() {
            return Ok(None);
        }
        let digest = write(root, &order.path, &new, stamp, order.digest)?;
        Ok(Some(Change { path: order.path.clone(), digest, times, edits, was: order.digest }))
    }

    pub fn run(&self, root: &Root, orders: &[Order], progress: &Arc<Progress>) -> Outcome {
        each(orders, |order| &order.path, progress, |order| self.file(root, order))
    }
}

impl Change {
    fn undo(&self, root: &Root) -> Result<Option<Self>, Why> {
        let (now, stamp) = read(root, &self.path, self.digest)?;
        let mut old = String::with_capacity(now.len());
        let mut at = 0;
        for edit in &self.edits {
            old.push_str(now.get(at..edit.now.start).ok_or(Why::Changed)?);
            old.push_str(&edit.was);
            at = edit.now.end;
        }
        old.push_str(now.get(at..).ok_or(Why::Changed)?);
        if digest(&old) != self.was {
            return Err(Why::Changed);
        }
        write(root, &self.path, &old, stamp, self.digest)?;
        Ok(Some(self.clone()))
    }
}

pub fn undo(root: &Root, changes: &[Change], progress: &Arc<Progress>) -> Outcome {
    each(changes, |change| &change.path, progress, |change| change.undo(root))
}

fn each<T>(
    all: &[T],
    path: impl Fn(&T) -> &PathBuf,
    progress: &Progress,
    run: impl Fn(&T) -> Result<Option<Change>, Why>,
) -> Outcome {
    let mut outcome = Outcome::default();
    for (ix, one) in all.iter().enumerate() {
        if progress.stop.load(Ordering::Relaxed) {
            outcome.left = all.len() - ix;
            break;
        }
        match run(one) {
            Ok(change) => outcome.done.extend(change),
            Err(why) => outcome.skipped.push((path(one).clone(), why)),
        }
        progress.done.store(ix + 1, Ordering::Relaxed);
    }
    outcome
}

fn read(root: &Root, path: &Path, known: u64) -> Result<(String, Option<Stamp>), Why> {
    if !root.is_direct(path)? {
        return Err(Why::Link);
    }
    let stamp = root.stamp(path, Reach::Project);
    let text = root.read_now(path, Reach::Project)?;
    if text.lossy || digest(&text.content) != known {
        return Err(Why::Changed);
    }
    Ok((text.content, stamp))
}

fn write(
    root: &Root,
    path: &Path,
    text: &str,
    stamp: Option<Stamp>,
    known: u64,
) -> Result<u64, Why> {
    if text.len() as u64 > MAX_BYTES {
        return Err(Trouble::TooBig.into());
    }
    root.save_now(path, Reach::Project, text, Some(Known { stamp, digest: known }))?;
    Ok(digest(text))
}

fn parts(text: &str, pattern: &Regex) -> Result<Vec<Part>, String> {
    let names: HashMap<&str, usize> =
        pattern.capture_names().enumerate().filter_map(|(ix, name)| Some((name?, ix))).collect();
    let numbered = |name: &str| name.parse().ok().filter(|group| *group < pattern.captures_len());
    let (mut parts, mut plain, mut rest) = (vec![], String::new(), text);
    while let Some(at) = rest.find('$') {
        plain.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('$') {
            plain.push('$');
            rest = after;
            continue;
        }
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let (group, after) = match rest.strip_prefix('{').and_then(|rest| rest.split_once('}')) {
            Some((name, after)) => {
                let group = numbered(name).or_else(|| names.get(name).copied());
                (group.ok_or_else(|| name.to_owned())?, after)
            }
            None if digits > 0 => {
                let known = (1..=digits).rev().find_map(|n| Some((numbered(&rest[..n])?, n)));
                let (group, length) = known.ok_or_else(|| rest[..digits].to_owned())?;
                (group, &rest[length..])
            }
            None => {
                plain.push('$');
                continue;
            }
        };
        if !plain.is_empty() {
            parts.push(Part::Text(std::mem::take(&mut plain)));
        }
        parts.push(Part::Group(group));
        rest = after;
    }
    plain.push_str(rest);
    parts.push(Part::Text(plain));
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::search::{Ask, Batch, Matches};

    fn project(files: &[(&str, &[u8])]) -> (TempDir, Root) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        for (path, text) in files {
            fs::write(repo.join(path), text).unwrap();
        }
        (dir, Root::new(repo))
    }

    fn found(root: &Root, search: &Search) -> Vec<Matches> {
        let (out, found) = async_channel::unbounded::<Batch>();
        search.run(root, &out);
        let mut all = vec![];
        while let Ok(batch) = found.try_recv() {
            all.extend(batch.files);
        }
        all
    }

    fn search(text: &str, regex: bool) -> Search {
        let ask = Ask { text: text.into(), case: true, regex, ..Ask::default() };
        Search::new(&ask).unwrap()
    }

    fn orders(root: &Root, search: &Search) -> Vec<Order> {
        let order = |file: Matches| {
            let hits = file.hits.iter().filter(|hit| hit.whole.is_some());
            let lines = hits.map(|hit| hit.line).collect();
            Order { path: file.path, digest: file.digest, lines }
        };
        found(root, search).into_iter().map(order).collect()
    }

    fn bytes(root: &Root, path: &str) -> Vec<u8> {
        fs::read(root.join(Path::new(path))).unwrap()
    }

    fn write(root: &Root, path: &str, text: &str) {
        fs::write(root.join(Path::new(path)), text).unwrap();
    }

    fn names(root: &Root) -> usize {
        fs::read_dir(root.path()).unwrap().count()
    }

    #[test]
    fn groups_are_put_where_they_are_asked() {
        let line = |pattern: &str, with: &str| {
            Rewrite::new(&search(pattern, true), with, true).map(|new| new.line("uno=1, dos=2").0)
        };
        let ok = |text: &str| Ok(text.to_owned());
        assert_eq!(line(r"(\w+)=(\d)", "$2:$1"), ok("1:uno, 2:dos"));
        assert_eq!(line(r"(\w+)=(\d)", "$1a$10${2}0"), ok("unoauno010, dosados020"));
        assert_eq!(line(r"(?<n>\w+)=(\d)", "${n}$$1 $ $x"), ok("uno$1 $ $x, dos$1 $ $x"));
        assert_eq!(line(r"(\w+)=(\d)(x)?", "$0$3"), ok("uno=1, dos=2"));
        assert_eq!(line(r"(\w+)=(\d)", "$3"), Err("3".into()));
        assert_eq!(line(r"(\w+)=(\d)", "${no}"), Err("no".into()));
        let plain = Rewrite::new(&search("uno", false), "$1", false).unwrap();
        assert_eq!(plain.line("uno uno"), ("$1 $1".into(), vec![0..2, 3..5], 2));
    }

    #[test]
    fn line_endings_marks_and_what_is_left_out_are_kept() {
        let text = "\u{feff}uno\r\nuno uno\nzz\r\nuno".as_bytes();
        let (_dir, root) = project(&[("a", text), ("b", b"uno\n")]);
        let search = search("uno", false);
        let mut orders = orders(&root, &search);
        orders.truncate(1);
        orders[0].lines.retain(|line| *line != 4);
        let rewrite = Rewrite::new(&search, "año", false).unwrap();
        let outcome = rewrite.run(&root, &orders, &Arc::default());
        assert_eq!(bytes(&root, "a"), "\u{feff}año\r\naño año\nzz\r\nuno".as_bytes());
        assert_eq!(bytes(&root, "b"), b"uno\n");
        assert_eq!((outcome.done[0].times, outcome.done[0].edits.len()), (3, 2));
        assert!(outcome.skipped.is_empty() && names(&root) == 3);

        let undone = undo(&root, &outcome.done, &Arc::default());
        assert_eq!((undone.done.len(), bytes(&root, "a")), (1, text.to_vec()));
    }

    #[test]
    fn what_changed_is_neither_replaced_nor_undone() {
        let (_dir, root) = project(&[("a", b"uno\n"), ("b", b"uno\n"), ("c", b"uno\n")]);
        let search = search("uno", false);
        let orders = orders(&root, &search);
        write(&root, "a", "uno y otro\n");
        let rewrite = Rewrite::new(&search, "", false).unwrap();
        let outcome = rewrite.run(&root, &orders, &Arc::default());
        assert_eq!(outcome.skipped, [("a".into(), Why::Changed)]);
        assert_eq!((bytes(&root, "a"), bytes(&root, "b")), (b"uno y otro\n".into(), b"\n".into()));

        write(&root, "b", "del agente\n");
        fs::remove_file(root.join(Path::new("c"))).unwrap();
        let undone = undo(&root, &outcome.done, &Arc::default());
        let gone = Why::Trouble(Trouble::Missing);
        assert_eq!(undone.skipped, [("b".into(), Why::Changed), ("c".into(), gone)]);
        assert_eq!(bytes(&root, "b"), b"del agente\n");
        assert!(!root.join(Path::new("c")).exists());
    }

    #[test]
    fn it_can_be_stopped_and_nothing_equal_is_written() {
        let (_dir, root) = project(&[("a", b"uno\n"), ("b", b"uno\n")]);
        let search = search("uno", false);
        let orders = orders(&root, &search);
        let progress = Arc::new(Progress { stop: true.into(), ..Progress::default() });
        let rewrite = Rewrite::new(&search, "dos", false).unwrap();
        let outcome = rewrite.run(&root, &orders, &progress);
        assert_eq!((outcome.left, bytes(&root, "a")), (2, b"uno\n".into()));

        let stamp = root.stamp(Path::new("a"), Reach::Project);
        let same = Rewrite::new(&search, "uno", false).unwrap();
        let outcome = same.run(&root, &orders, &Arc::default());
        assert!(outcome.done.is_empty() && outcome.skipped.is_empty());
        assert_eq!(root.stamp(Path::new("a"), Reach::Project), stamp);
    }

    #[test]
    fn what_cannot_be_kept_as_it_was_is_not_touched() {
        let long = format!("uno{}\n", " ".repeat(9000));
        let (_dir, root) = project(&[("a", b"a\xf1o uno\n"), ("b", long.as_bytes())]);
        let search = search("uno", false);
        let files = found(&root, &search);
        assert!(files.len() == 2 && files.iter().all(|file| file.hits[0].whole.is_none()));
        let rewrite = Rewrite::new(&search, "dos", false).unwrap();
        let order = Order { path: "a".into(), digest: files[0].digest, lines: vec![1] };
        let outcome = rewrite.run(&root, &[order], &Arc::default());
        assert_eq!(outcome.skipped.len(), 1);
        assert_eq!(bytes(&root, "a"), b"a\xf1o uno\n");

        let big = Rewrite::new(&search, &"x".repeat(MAX_BYTES as usize), false).unwrap();
        write(&root, "c", "uno\n");
        let order = Order { path: "c".into(), digest: digest("uno\n"), lines: vec![1] };
        let outcome = big.run(&root, &[order], &Arc::default());
        assert_eq!(outcome.skipped, [("c".into(), Why::Trouble(Trouble::TooBig))]);
        assert_eq!(bytes(&root, "c"), b"uno\n");
    }

    #[cfg(unix)]
    #[test]
    fn permissions_stay_and_links_are_not_written_through() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let (dir, root) = project(&[("a", b"uno\n"), ("b", b"uno\n"), ("c", b"uno\n")]);
        let mode = |path: &str, mode| {
            let path = root.join(Path::new(path));
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        mode("a", 0o755);
        mode("b", 0o444);
        let search = search("uno", false);
        let orders = orders(&root, &search);
        let (outside, link) = (dir.path().join("fuera"), root.join(Path::new("c")));
        fs::rename(&link, &outside).unwrap();
        symlink(&outside, &link).unwrap();
        let rewrite = Rewrite::new(&search, "dos", false).unwrap();
        let outcome = rewrite.run(&root, &orders, &Arc::default());
        let kept = fs::metadata(root.join(Path::new("a"))).unwrap().permissions().mode();
        assert_eq!((bytes(&root, "a"), kept & 0o777), (b"dos\n".into(), 0o755));
        assert_eq!(fs::read(&outside).unwrap(), b"uno\n");
        assert!(matches!(outcome.skipped[..], [_, (_, Why::Trouble(Trouble::Outside { .. }))]));
        if bytes(&root, "b") == b"uno\n" {
            assert_eq!(outcome.skipped[0], ("b".into(), Why::Trouble(Trouble::Locked)));
        }

        fs::remove_file(&link).unwrap();
        write(&root, "d", "uno\n");
        symlink("d", &link).unwrap();
        let outcome = rewrite.run(&root, &orders[2..], &Arc::default());
        assert_eq!(outcome.skipped, [("c".into(), Why::Link)]);
        assert_eq!(bytes(&root, "d"), b"uno\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_failure_halfway_leaves_whole_files_and_the_rest_goes_on() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, root) = project(&[("a", b"uno\n"), ("z", b"uno\n")]);
        let folder = root.join(Path::new("cerrada"));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("m"), "uno\n").unwrap();
        let search = search("uno", false);
        let orders = orders(&root, &search);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let can_anyway = fs::write(folder.join("x"), "").is_ok();
        let rewrite = Rewrite::new(&search, "dos", false).unwrap();
        let outcome = rewrite.run(&root, &orders, &Arc::default());
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!((bytes(&root, "a"), bytes(&root, "z")), (b"dos\n".into(), b"dos\n".into()));
        if !can_anyway {
            assert_eq!(outcome.skipped.len(), 1);
            assert_eq!(bytes(&root, "cerrada/m"), b"uno\n");
        }
    }
}
