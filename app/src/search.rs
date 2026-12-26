use std::{
    mem,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use async_channel::Sender;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use regex::{Regex, RegexBuilder};
use stardust_core::is_deceptive;

use crate::files::{Reach, Root, Trouble, digest};

const MAX_LINES: usize = 10_000;
const MAX_IN_FILE: usize = 1_000;
const MAX_MARKS: usize = 50;
const BEFORE: usize = 80;
const SHOWN: usize = 300;
const LONGEST: usize = 8 * 1024;
const AT_ONCE: usize = 256;
const MAX_THREADS: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ask {
    pub text: String,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    pub only: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wrong {
    Pattern(String),
    Filter(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub line: usize,
    pub text: String,
    pub marks: Vec<Range<usize>>,
    pub times: usize,
    pub whole: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Matches {
    pub path: PathBuf,
    pub digest: u64,
    pub hits: Vec<Hit>,
    pub cut: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Batch {
    pub files: Vec<Matches>,
    pub unread: usize,
    pub cut: bool,
}

pub struct Search {
    pattern: Regex,
    include: Option<Gitignore>,
    exclude: Gitignore,
}

enum Looked {
    Found(Matches),
    Nothing,
    Unread,
}

impl Search {
    pub fn new(ask: &Ask) -> Result<Self, Wrong> {
        let pattern = if ask.regex { ask.text.clone() } else { regex::escape(&ask.text) };
        let build = |pattern: &str| {
            let mut build = RegexBuilder::new(pattern);
            build.case_insensitive(!ask.case).multi_line(true).crlf(true).build()
        };
        let whole = |pattern: Regex| match ask.word {
            true => build(&format!(r"\b{{start-half}}(?:{pattern})\b{{end-half}}")),
            false => Ok(pattern),
        };
        let pattern = build(&pattern).and_then(whole);
        let pattern = pattern.map_err(|error| Wrong::Pattern(reason(&error.to_string())))?;
        let (exclude, include): (Vec<_>, Vec<_>) =
            parts(&ask.only).into_iter().partition(|part| part.starts_with('!'));
        let exclude = globs(exclude.iter().map(|part| &part[1..]))?;
        let include = (!include.is_empty()).then(|| globs(include.iter().map(String::as_str)));
        Ok(Self { pattern, include: include.transpose()?, exclude })
    }

    pub fn pattern(&self) -> &Regex {
        &self.pattern
    }

    pub fn run(&self, root: &Root, out: &Sender<Batch>) {
        let mut files = root.files(true).filter(|entry| {
            let is_link = entry.file_type().is_none_or(|kind| kind.is_symlink());
            !is_link && entry.path().strip_prefix(root.path()).is_ok_and(|path| self.wants(path))
        });
        let mut left = MAX_LINES;
        let mut last = Batch::default();
        loop {
            let paths: Vec<_> =
                files.by_ref().take(AT_ONCE).map(|entry| entry.into_path()).collect();
            if paths.is_empty() || out.is_closed() {
                break;
            }
            let mut found = vec![];
            for looked in self.look_at_all(root, &paths, out) {
                match looked {
                    Looked::Nothing => {}
                    Looked::Unread => last.unread += 1,
                    Looked::Found(mut matches) => {
                        if matches.hits.len() > left {
                            matches.hits.truncate(left);
                            (matches.cut, last.cut) = (true, true);
                        }
                        left -= matches.hits.len();
                        last.cut |= matches.cut;
                        if !matches.hits.is_empty() {
                            found.push(matches);
                        }
                    }
                }
            }
            let batch = Batch { files: found, ..Batch::default() };
            if !batch.files.is_empty() && out.send_blocking(batch).is_err() {
                return;
            }
            if left == 0 {
                last.cut |= files.next().is_some();
                break;
            }
        }
        let _ = out.send_blocking(last);
    }

    fn look_at_all(&self, root: &Root, paths: &[PathBuf], out: &Sender<Batch>) -> Vec<Looked> {
        let looked: Vec<_> = paths.iter().map(|_| OnceLock::new()).collect();
        let next = AtomicUsize::new(0);
        let work = || {
            loop {
                let ix = next.fetch_add(1, Ordering::Relaxed);
                let Some(path) = paths.get(ix).filter(|_| !out.is_closed()) else { return };
                let _ = looked[ix].set(self.look_at(root, path));
            }
        };
        let threads = thread::available_parallelism().map_or(1, usize::from).min(MAX_THREADS);
        thread::scope(|scope| {
            for _ in 1..threads.min(paths.len()) {
                scope.spawn(work);
            }
            work();
        });
        looked.into_iter().filter_map(OnceLock::into_inner).collect()
    }

    fn look_at(&self, root: &Root, path: &Path) -> Looked {
        let text = match root.read_now(path, Reach::Project) {
            Ok(text) => text,
            Err(Trouble::TooBig | Trouble::Denied | Trouble::Unreadable { .. }) => {
                return Looked::Unread;
            }
            Err(_) => return Looked::Nothing,
        };
        let (text, lossy) = (text.content, text.lossy);
        if !self.pattern.is_match(&text) {
            return Looked::Nothing;
        }
        let mut hits = vec![];
        let mut cut = false;
        for (ix, line) in text.split('\n').enumerate() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let mut all = self.pattern.find_iter(line).map(|m| m.range()).filter(|m| !m.is_empty());
            let marks: Vec<_> = all.by_ref().take(MAX_MARKS).collect();
            if marks.is_empty() {
                continue;
            }
            if hits.len() == MAX_IN_FILE {
                cut = true;
                break;
            }
            let times = marks.len() + all.count();
            let whole = (!lossy && line.len() <= LONGEST).then(|| line.to_owned());
            let (text, marks) = excerpt(line, &marks, BEFORE, SHOWN);
            hits.push(Hit { line: ix + 1, text, marks, times, whole });
        }
        let path = path.strip_prefix(root.path()).unwrap_or(path).to_owned();
        match hits.is_empty() {
            true => Looked::Nothing,
            false => Looked::Found(Matches { path, digest: digest(&text), hits, cut }),
        }
    }

    fn wants(&self, path: &Path) -> bool {
        let is_in = |globs: &Gitignore| globs.matched_path_or_any_parents(path, false).is_ignore();
        self.include.as_ref().is_none_or(is_in) && !is_in(&self.exclude)
    }
}

pub fn excerpt(
    line: &str,
    marks: &[Range<usize>],
    before: usize,
    most: usize,
) -> (String, Vec<Range<usize>>) {
    let first = marks.first().map_or(0, |mark| mark.start);
    let indent = (line.len() - line.trim_start().len()).min(first);
    let ahead = line[indent..first].char_indices().rev();
    let start = ahead.take(before).last().map_or(first, |(at, _)| indent + at);
    let mut text = String::from(if start > indent { "…" } else { "" });
    let mut shown: Vec<_> = marks.iter().map(|_| 0..0).collect();
    let mut chars = line[start..].char_indices().map(|(at, c)| (start + at, c));
    for (at, c) in chars.by_ref().take(most) {
        for (mark, shown) in marks.iter().zip(&mut shown) {
            if mark.start <= at && at < mark.end {
                if shown.start == shown.end {
                    shown.start = text.len();
                }
                shown.end = text.len() + 1;
            }
        }
        let c = match c {
            c if c.is_control() => ' ',
            c if is_deceptive(c) => char::REPLACEMENT_CHARACTER,
            c => c,
        };
        text.push(c);
        for shown in shown.iter_mut().filter(|shown| shown.end > text.len() - c.len_utf8()) {
            shown.end = text.len();
        }
    }
    if chars.next().is_some() {
        text.push('…');
    }
    shown.retain(|mark| !mark.is_empty());
    (text, shown)
}

pub fn literal(folder: &Path) -> String {
    let mut glob = String::new();
    for part in folder {
        glob.push('/');
        for c in part.to_string_lossy().chars() {
            match c {
                '*' | '?' | '[' | '{' | '}' | ',' => glob.extend(['[', c, ']']),
                c => glob.push(c),
            }
        }
    }
    glob
}

fn parts(only: &str) -> Vec<String> {
    let (mut parts, mut part) = (vec![], String::new());
    let (mut braces, mut class) = (0_usize, false);
    for c in only.chars() {
        match c {
            ',' if braces == 0 && !class => {
                parts.push(mem::take(&mut part));
                continue;
            }
            ']' => class = false,
            '[' => class = true,
            '{' if !class => braces += 1,
            '}' if !class => braces = braces.saturating_sub(1),
            _ => {}
        }
        part.push(c);
    }
    parts.push(part);
    let tidy = |part: &String| {
        let part = part.trim();
        let (not, part) = part.strip_prefix('!').map_or(("", part), |part| ("!", part.trim()));
        let part = if cfg!(windows) { part.replace('\\', "/") } else { part.to_owned() };
        let part = part.strip_prefix("./").unwrap_or(&part);
        (!part.is_empty()).then(|| format!("{not}{part}"))
    };
    parts.iter().filter_map(tidy).collect()
}

fn globs<'a>(parts: impl Iterator<Item = &'a str>) -> Result<Gitignore, Wrong> {
    let mut globs = GitignoreBuilder::new("");
    let wrong = |error: ignore::Error| Wrong::Filter(reason(&error.to_string()));
    globs.case_insensitive(true).map_err(wrong)?;
    for part in parts {
        globs.add_line(None, part).map_err(wrong)?;
    }
    globs.build().map_err(wrong)
}

fn reason(error: &str) -> String {
    let last = error.lines().last().unwrap_or_default().trim();
    crate::text::clean(last.strip_prefix("error: ").unwrap_or(last), 200)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::files::MAX_BYTES;

    fn project(files: &[(&str, &str)]) -> (TempDir, Root) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        for (path, text) in files {
            let path = repo.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        (dir, Root::new(repo))
    }

    fn all(root: &Root, ask: &Ask) -> Batch {
        let (out, found) = async_channel::unbounded();
        Search::new(ask).unwrap().run(root, &out);
        drop(out);
        let mut all = Batch::default();
        while let Ok(batch) = found.try_recv() {
            all.files.extend(batch.files);
            all.unread += batch.unread;
            all.cut |= batch.cut;
        }
        all
    }

    fn places(root: &Root, ask: &Ask) -> Vec<String> {
        let place = |file: &Matches| {
            let lines: Vec<_> = file.hits.iter().map(|hit| hit.line.to_string()).collect();
            let path = file.path.to_string_lossy().replace('\\', "/");
            format!("{path}:{}", lines.join(","))
        };
        all(root, ask).files.iter().map(place).collect()
    }

    fn ask(text: &str) -> Ask {
        Ask { text: text.into(), ..Ask::default() }
    }

    #[test]
    fn case_whole_words_and_expressions_can_be_asked_for() {
        let (_dir, root) = project(&[("a.txt", "Año\r\naños\r\nx AÑO.\r\na.o $uno(\r\n")]);
        let find = |text: &str, case, word, regex| {
            places(&root, &Ask { case, word, regex, ..ask(text) }).join(" ")
        };
        assert_eq!(find("año", false, false, false), "a.txt:1,2,3");
        assert_eq!(find("Año", true, false, false), "a.txt:1");
        assert_eq!(find("año", false, true, false), "a.txt:1,3");
        assert_eq!(find("$uno(", false, true, false), "a.txt:4");
        assert_eq!(find("a.o", false, false, false), "a.txt:4");
        assert_eq!(find("^a.o$", false, false, true), "a.txt:1");
        assert_eq!(find("añ|os", false, true, true), "");
        assert_eq!(find("z*", false, false, true), "");
        assert_eq!(find(r"\s", false, false, true), "a.txt:3,4");
    }

    #[test]
    fn what_is_badly_written_says_why() {
        let wrong = |text: &str, only: &str| {
            Search::new(&Ask { regex: true, word: true, only: only.into(), ..ask(text) }).err()
        };
        for text in ["(", "a)(b", "[", "*"] {
            let Some(Wrong::Pattern(reason)) = wrong(text, "") else { panic!("{text}") };
            assert!(!reason.is_empty() && !reason.contains('\n'), "{reason}");
        }
        assert!(matches!(wrong("a", "src/{a"), Some(Wrong::Filter(_))));
        assert!(Search::new(&ask("(")).is_ok());
    }

    #[test]
    fn a_filter_chooses_folders_and_types_of_file() {
        let files = ["app/src/a.rs", "app/src/b.toml", "core/src/a.rs", "docs/[id]/x,y/c.md"];
        let (_dir, root) = project(&files.map(|path| (path, "uno")));
        let find = |only: &str| {
            let found = places(&root, &Ask { only: only.into(), ..ask("uno") });
            let short = |place: &String| {
                files.iter().position(|file| place.strip_suffix(":1") == Some(file)).unwrap()
            };
            found.iter().map(short).collect::<Vec<_>>()
        };
        assert_eq!(find(" , "), [0, 1, 2, 3]);
        assert_eq!(find("app"), [0, 1]);
        assert_eq!(find("./app/src/"), [0, 1]);
        assert_eq!(find("*.RS"), [0, 2]);
        assert_eq!(find("*.{toml,md}"), [1, 3]);
        assert_eq!(find("*.rs, docs, !core"), [0, 3]);
        assert_eq!(find("!*.rs"), [1, 3]);
        assert_eq!(find("/src"), [0_usize; 0]);
        assert_eq!(find(&literal(Path::new("docs/[id]/x,y"))), [3]);
    }

    #[test]
    fn ignored_binary_and_huge_files_are_left_out() {
        let (_dir, root) = project(&[
            (".gitignore", "target\n"),
            ("target/x", "uno"),
            (".git/config", "uno"),
            (".oculto", "uno"),
            ("b.txt", "uno"),
            ("binario", "\0uno"),
        ]);
        fs::File::create(root.join(Path::new("enorme"))).unwrap().set_len(MAX_BYTES + 1).unwrap();
        fs::write(root.join(Path::new("viejo")), b"a\xf1o uno").unwrap();
        let found = all(&root, &ask("uno"));
        let paths: Vec<_> = found.files.iter().map(|file| file.path.to_str().unwrap()).collect();
        assert_eq!(paths, [".oculto", "b.txt", "viejo"]);
        assert_eq!((found.unread, found.cut), (1, false));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed() {
        use std::os::unix::fs::symlink;
        let (dir, root) = project(&[("a", "uno")]);
        fs::create_dir(dir.path().join("fuera")).unwrap();
        fs::write(dir.path().join("fuera/secreto"), "uno").unwrap();
        for (from, to) in [("../fuera", "carpeta"), ("../fuera/secreto", "enlace"), ("a", "z")] {
            symlink(from, root.join(Path::new(to))).unwrap();
        }
        assert_eq!(places(&root, &ask("uno")), ["a:1"]);
    }

    #[test]
    fn too_many_results_are_cut_and_told() {
        let many = "uno\n".repeat(MAX_IN_FILE + 1);
        let names: Vec<_> = (0..=MAX_LINES / MAX_IN_FILE).map(|n| format!("{n:03}")).collect();
        let files: Vec<_> = names.iter().map(|name| (name.as_str(), many.as_str())).collect();
        let (_dir, root) = project(&files);
        let found = all(&root, &ask("uno"));
        assert!(found.cut && found.files.iter().all(|file| file.cut));
        assert_eq!(found.files.iter().map(|file| file.hits.len()).sum::<usize>(), MAX_LINES);

        let just = "uno\n".repeat(MAX_IN_FILE);
        let (_dir, root) = project(&[("a", &just)]);
        assert!(!all(&root, &ask("uno")).cut);
    }

    #[test]
    fn a_search_nobody_waits_for_stops() {
        let names: Vec<_> = (0..AT_ONCE * 4).map(|n| format!("{n:04}")).collect();
        let files: Vec<_> = names.iter().map(|name| (name.as_str(), "uno")).collect();
        let (_dir, root) = project(&files);
        let (out, found) = async_channel::bounded(1);
        let search = Search::new(&ask("uno")).unwrap();
        thread::scope(|scope| {
            let running = scope.spawn(|| search.run(&root, &out));
            assert_eq!(found.recv_blocking().unwrap().files.len(), AT_ONCE);
            assert!(!running.is_finished());
            found.close();
        });
        while let Ok(batch) = found.try_recv() {
            assert!(batch.files.len() <= AT_ONCE);
        }
        search.run(&root, &out);
        assert!(found.is_empty());
    }

    #[test]
    fn a_long_line_is_shown_around_what_was_found() {
        let shown = |line: &str, mark: &str, before, most| {
            let marks: Vec<_> = line.match_indices(mark).map(|(at, m)| at..at + m.len()).collect();
            let (text, marks) = excerpt(line, &marks, before, most);
            let marked = marks.iter().map(|mark| text[mark.clone()].to_owned()).collect();
            (text, marked)
        };
        let told = |text: &str, marks: &[&str]| {
            (text.to_owned(), marks.iter().map(|mark| (*mark).to_owned()).collect::<Vec<_>>())
        };
        assert_eq!(shown("\t\tlet año = 1;", "año", 80, 300), told("let año = 1;", &["año"]));
        assert_eq!(shown("ñññ uno ñññ", "uno", 2, 6), told("…ñ uno …", &["uno"]));
        assert_eq!(
            shown("a\tb\u{202e}c", "\tb\u{202e}", 9, 9),
            told("a b\u{fffd}c", &[" b\u{fffd}"])
        );
        assert_eq!(shown("uno dos uno", "uno", 9, 5), told("uno d…", &["uno"]));
        assert_eq!(shown("  x", "  ", 9, 9), told("  x", &["  "]));
    }
}
