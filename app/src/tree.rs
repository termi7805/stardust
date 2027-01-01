use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use crate::{
    files::{Kind, Listing, Trouble},
    fuzzy,
    git::{Change, State},
};

const MAX_HITS: usize = 200;
const NAME_FIRST: i32 = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    Entry { kind: Kind, ignored: bool, open: bool, change: Option<Change>, touched: bool },
    New(Kind),
    Reading,
    Empty,
    Cut,
    Trouble(Trouble),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub path: PathBuf,
    pub depth: usize,
    pub what: What,
}

impl Row {
    fn is_entry(&self) -> bool {
        matches!(self.what, What::Entry { .. })
    }

    pub fn is_folder(&self) -> bool {
        matches!(self.what, What::Entry { kind: Kind::Folder, .. })
    }

    fn is_open(&self) -> bool {
        matches!(self.what, What::Entry { open: true, .. })
    }
}

pub struct Tree {
    listed: BTreeMap<PathBuf, Result<Listing, Trouble>>,
    open: BTreeSet<PathBuf>,
    state: State,
    pub rows: Vec<Row>,
    selected: Option<PathBuf>,
    fresh: Option<(PathBuf, Kind)>,
}

impl Default for Tree {
    fn default() -> Self {
        let mut tree = Self {
            listed: BTreeMap::new(),
            open: BTreeSet::from([PathBuf::new()]),
            state: State::default(),
            rows: vec![],
            selected: None,
            fresh: None,
        };
        tree.lay();
        tree
    }
}

impl Tree {
    pub fn open(&mut self, folder: &Path) {
        self.open.extend(folder.ancestors().map(Path::to_owned));
        self.lay();
    }

    pub fn close(&mut self, folder: &Path) {
        self.open.retain(|path| !path.starts_with(folder));
        self.listed.retain(|path, _| !path.starts_with(folder));
        if self.selected.as_ref().is_some_and(|path| path.starts_with(folder)) {
            self.selected = Some(folder.to_owned());
        }
        self.lay();
    }

    pub fn make_room(&mut self, fresh: Option<(PathBuf, Kind)>) {
        if self.fresh != fresh {
            if let Some((folder, _)) = &fresh {
                self.open.extend(folder.ancestors().map(Path::to_owned));
            }
            self.fresh = fresh;
            self.lay();
        }
    }

    pub fn fresh_row(&self) -> Option<usize> {
        self.rows.iter().position(|row| matches!(row.what, What::New(_)))
    }

    pub fn moved(&mut self, from: &Path, to: &Path) {
        let now = |path: &PathBuf| match path.strip_prefix(from) {
            Ok(rest) if rest.as_os_str().is_empty() => to.to_owned(),
            Ok(rest) => to.join(rest),
            Err(_) => path.clone(),
        };
        self.open = self.open.iter().map(now).collect();
        self.selected = self.selected.as_ref().map(now);
        self.listed.retain(|path, _| !path.starts_with(from));
        self.lay();
    }

    pub fn leave(&mut self, path: &Path) {
        self.close(path);
        if self.selected.as_deref() == Some(path) {
            let at = self.selected();
            if self.step(1) == at {
                self.step(-1);
            }
        }
    }

    pub fn open_folders(&self) -> Vec<PathBuf> {
        self.open.iter().cloned().collect()
    }

    pub fn unread(&self) -> Vec<PathBuf> {
        self.open.iter().filter(|path| !self.listed.contains_key(*path)).cloned().collect()
    }

    pub fn trouble(&self, folder: &Path) -> Option<&Trouble> {
        self.listed.get(folder)?.as_ref().err()
    }

    pub fn list(&mut self, listed: Vec<(PathBuf, Result<Listing, Trouble>)>) -> bool {
        let mut changed = false;
        for (folder, listing) in listed {
            if self.open.contains(&folder) && self.listed.get(&folder) != Some(&listing) {
                self.listed.insert(folder, listing);
                changed = true;
            }
        }
        if changed {
            self.lay();
        }
        changed
    }

    pub fn forget_missing(&mut self) {
        let missing = |folder: &PathBuf| self.trouble(folder) == Some(&Trouble::Missing);
        let gone = self.open_folders().into_iter().filter(|f| *f != Path::new("") && missing(f));
        for folder in gone.collect::<Vec<_>>() {
            self.close(&folder);
        }
    }

    pub fn mark(&mut self, state: State) -> bool {
        let changed = self.state != state;
        if changed {
            self.state = state;
            self.lay();
        }
        changed
    }

    pub fn change(&self, path: &Path) -> Option<Change> {
        let inside = || path.parent().is_some_and(|folder| self.state.is_new(folder));
        self.state.of(path).or_else(|| inside().then_some(Change::New))
    }

    fn lay(&mut self) {
        let mut rows = vec![];
        self.lay_folder(Path::new(""), 0, &mut rows);
        self.rows = rows;
    }

    fn lay_folder(&self, folder: &Path, depth: usize, rows: &mut Vec<Row>) {
        let mut note = |what| rows.push(Row { path: folder.to_owned(), depth, what });
        let listing = match self.listed.get(folder) {
            None => return note(What::Reading),
            Some(Err(trouble)) => return note(What::Trouble(trouble.clone())),
            Some(Ok(listing)) => listing,
        };
        let inherited = self.state.is_new(folder).then_some(Change::New);
        let entry = |path: PathBuf, kind, ignored: bool| {
            let open = kind == Kind::Folder && self.open.contains(&path);
            let touched = kind == Kind::Folder && self.state.touches(&path);
            let change = self.state.of(&path).or(inherited.filter(|_| !ignored));
            Row { path, depth, what: What::Entry { kind, ignored, open, change, touched } }
        };
        let named = |item: &crate::files::Item| {
            folder.join(item.path.file_name().unwrap_or(item.name.as_ref()))
        };
        let mut entries: Vec<_> = listing
            .items
            .iter()
            .map(|item| (item.name.as_str(), entry(named(item), item.kind, item.ignored)))
            .collect();
        let gone = self.state.gone_from(folder);
        if !gone.is_empty() {
            let there: BTreeSet<_> = entries.iter().map(|(_, row)| row.path.clone()).collect();
            for path in gone.iter().filter(|path| !there.contains(*path)) {
                let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
                entries.push((name, entry(path.clone(), Kind::File, false)));
            }
            entries.sort_by_cached_key(|(name, row)| {
                (!row.is_folder(), name.to_lowercase(), (*name).to_owned())
            });
        }
        let fresh = self.fresh.as_ref().filter(|(place, _)| place == folder);
        match fresh {
            Some((_, kind)) => note(What::New(*kind)),
            None if entries.is_empty() => return note(What::Empty),
            None => {}
        }
        for (_, row) in entries {
            let inside = row.is_open().then(|| row.path.clone());
            rows.push(row);
            if let Some(inside) = inside {
                self.lay_folder(&inside, depth + 1, rows);
            }
        }
        if listing.cut {
            rows.push(Row { path: folder.to_owned(), depth, what: What::Cut });
        }
    }

    pub fn find(&self, path: &Path) -> Option<usize> {
        self.rows.iter().position(|row| row.is_entry() && row.path == path)
    }

    pub fn is_selected(&self, row: &Row) -> bool {
        row.is_entry() && self.selected.as_ref() == Some(&row.path)
    }

    pub fn selected(&self) -> Option<usize> {
        self.find(self.selected.as_ref()?)
    }

    pub fn select(&mut self, path: &Path) -> Option<usize> {
        let found = self.find(path)?;
        self.selected = Some(path.to_owned());
        Some(found)
    }

    pub fn step(&mut self, by: isize) -> Option<usize> {
        let entries = (0..self.rows.len()).filter(|ix| self.rows[*ix].is_entry());
        let entries: Vec<_> = entries.collect();
        let last = entries.len().checked_sub(1)?;
        let to = match self.selected() {
            Some(at) => entries.partition_point(|ix| *ix < at).saturating_add_signed(by).min(last),
            None if by > 0 => 0,
            None => last,
        };
        self.selected = Some(self.rows[entries[to]].path.clone());
        Some(entries[to])
    }

    pub fn shut(&mut self) -> Option<usize> {
        let row = &self.rows[self.selected()?];
        let path = row.path.clone();
        if row.is_open() {
            self.close(&path);
            return self.selected();
        }
        self.select(path.parent()?)
    }

    pub fn enter(&mut self) -> Option<usize> {
        let row = &self.rows[self.selected()?];
        if row.is_open() {
            return self.step(1);
        }
        if row.is_folder() {
            let path = row.path.clone();
            self.open(&path);
        }
        self.selected()
    }
}

pub fn search<'a>(paths: impl IntoIterator<Item = &'a PathBuf>, query: &str) -> Vec<PathBuf> {
    let score = |path: &Path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name = fuzzy::score(query, &name).map(|score| score + NAME_FIRST);
        name.max(fuzzy::score(query, &path.to_string_lossy()))
    };
    let mut hits: Vec<_> =
        paths.into_iter().filter_map(|path| Some((Reverse(score(path)?), path))).collect();
    hits.sort_by_key(|(score, path)| (*score, path.as_os_str().len(), *path));
    hits.into_iter().take(MAX_HITS).map(|(_, path)| path.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::Item;

    fn listing(names: &[&str]) -> Result<Listing, Trouble> {
        let item = |name: &&str| Item {
            name: name.trim_end_matches('/').into(),
            path: Path::new("/r").join(name.trim_end_matches('/')),
            kind: if name.ends_with('/') { Kind::Folder } else { Kind::File },
            link: false,
            ignored: false,
        };
        Ok(Listing { items: names.iter().map(item).collect(), cut: false })
    }

    fn tree() -> Tree {
        let mut tree = Tree::default();
        assert_eq!(tree.unread(), [PathBuf::new()]);
        tree.list(vec![("".into(), listing(&["src/", "web/", "LEEME"]))]);
        tree
    }

    fn plain(path: &Path) -> String {
        path.display().to_string().replace('\\', "/")
    }

    fn shown(tree: &Tree) -> Vec<String> {
        let name = |row: &Row| match &row.what {
            What::Entry { .. } => plain(&row.path),
            what => format!("{what:?}"),
        };
        tree.rows.iter().map(|row| format!("{}{}", "·".repeat(row.depth), name(row))).collect()
    }

    #[test]
    fn folders_are_read_when_they_open() {
        let mut tree = tree();
        assert_eq!(shown(&tree), ["src", "web", "LEEME"]);
        assert!(tree.unread().is_empty());
        tree.open(Path::new("src/hondo"));
        assert_eq!(tree.unread(), [PathBuf::from("src"), "src/hondo".into()]);
        assert_eq!(shown(&tree), ["src", "·Reading", "web", "LEEME"]);
        tree.list(vec![
            ("src".into(), listing(&["hondo/", "a.rs"])),
            ("src/hondo".into(), Err(Trouble::Denied)),
            ("web".into(), listing(&["no se pidió"])),
        ]);
        let all = ["src", "·src/hondo", "··Trouble(Denied)", "·src/a.rs", "web", "LEEME"];
        assert_eq!(shown(&tree), all);
        assert!(!tree.list(vec![("src/hondo".into(), Err(Trouble::Denied))]));
        tree.close(Path::new("src"));
        assert_eq!(shown(&tree), ["src", "web", "LEEME"]);
        tree.open(Path::new("src"));
        assert_eq!(tree.unread(), [PathBuf::from("src")]);
        tree.list(vec![("src".into(), listing(&[]))]);
        assert_eq!(shown(&tree)[1], "·Empty");
        tree.list(vec![("src".into(), Err(Trouble::Missing))]);
        tree.forget_missing();
        assert_eq!(shown(&tree), ["src", "web", "LEEME"]);
    }

    #[test]
    fn the_keyboard_walks_the_tree() {
        let mut tree = tree();
        assert_eq!((tree.step(1), tree.enter()), (Some(0), Some(0)));
        assert_eq!(tree.step(1), Some(2), "lo que no es un fichero se salta");
        tree.step(-1);
        tree.list(vec![("src".into(), listing(&["a.rs", "b.rs"]))]);
        assert_eq!((tree.enter(), tree.step(1)), (Some(1), Some(2)));
        assert_eq!(tree.shut(), Some(0), "sube a su carpeta");
        assert_eq!((tree.shut(), tree.rows.len()), (Some(0), 3));
        assert_eq!((tree.step(isize::MAX), tree.step(isize::MIN)), (Some(2), Some(0)));
        assert_eq!(tree.select(Path::new("src/a.rs")), None);
        assert_eq!(tree.selected(), Some(0));
    }

    #[test]
    fn changes_show_where_they_are() {
        let mut tree = tree();
        let status = b"1 .M N... 1 1 1 a b LEEME\0\
            1 .D N... 1 1 1 a b src/b.rs\0? web/\0";
        assert!(tree.mark(State::parse(status, None)));
        assert!(!tree.mark(State::parse(status, None)));
        tree.open(Path::new("src"));
        tree.open(Path::new("web"));
        let mut web = listing(&["a.log", "x"]).unwrap();
        web.items[0].ignored = true;
        tree.list(vec![
            ("src".into(), listing(&["hondo/", "a.rs", "c.rs"])),
            ("web".into(), Ok(web)),
        ]);
        let marks = tree.rows.iter().filter_map(|row| match row.what {
            What::Entry { change, touched, .. } => Some((plain(&row.path), change, touched)),
            _ => None,
        });
        let expected = [
            ("src", None, true),
            ("src/hondo", None, false),
            ("src/a.rs", None, false),
            ("src/b.rs", Some(Change::Deleted), false),
            ("src/c.rs", None, false),
            ("web", Some(Change::New), false),
            ("web/a.log", None, false),
            ("web/x", Some(Change::New), false),
            ("LEEME", Some(Change::Edited), false),
        ];
        let expected = expected.map(|(path, change, touched)| (path.into(), change, touched));
        assert_eq!(marks.collect::<Vec<_>>(), expected);
        assert_eq!(tree.change(Path::new("web/x")), Some(Change::New));
    }

    #[test]
    fn a_new_entry_has_its_row_while_it_is_named() {
        let mut tree = tree();
        tree.make_room(Some(("src".into(), Kind::Folder)));
        assert_eq!((tree.unread(), tree.fresh_row()), (vec!["src".into()], None));
        tree.list(vec![("src".into(), listing(&[]))]);
        assert_eq!(shown(&tree), ["src", "·New(Folder)", "web", "LEEME"]);
        assert_eq!((tree.fresh_row(), tree.step(1), tree.step(1)), (Some(1), Some(0), Some(2)));
        tree.make_room(Some(("".into(), Kind::File)));
        assert_eq!(shown(&tree), ["New(File)", "src", "·Empty", "web", "LEEME"]);
        tree.make_room(None);
        assert_eq!(tree.fresh_row(), None);
    }

    #[test]
    fn what_moves_stays_open_and_what_goes_leaves_the_next() {
        let mut tree = tree();
        tree.open(Path::new("src/hondo"));
        tree.list(vec![
            ("src".into(), listing(&["hondo/", "a.rs"])),
            ("src/hondo".into(), listing(&["b"])),
        ]);
        tree.select(Path::new("src/hondo/b"));
        tree.moved(Path::new("src"), Path::new("web/src"));
        assert_eq!(tree.unread(), ["web/src", "web/src/hondo"].map(PathBuf::from));
        assert_eq!(tree.selected, Some("web/src/hondo/b".into()));

        let selected = |tree: &Tree| tree.selected.clone().unwrap();
        tree.select(Path::new("web"));
        tree.leave(Path::new("web"));
        assert_eq!(selected(&tree), PathBuf::from("LEEME"));
        tree.leave(Path::new("LEEME"));
        assert_eq!(selected(&tree), PathBuf::from("web"));
        tree.leave(Path::new("src"));
        assert_eq!(selected(&tree), PathBuf::from("web"), "lo que no se borra sigue elegido");
    }

    #[test]
    fn a_file_is_found_by_its_name() {
        let paths = ["app/src/model.rs", "app/src/model/clone.rs", "docs/modelo.md", "m/o/d/x"];
        let paths = paths.map(PathBuf::from);
        let first = |query: &str| search(&paths, query).first().cloned().unwrap_or_default();
        assert_eq!(first("model.rs"), paths[0]);
        assert_eq!(first("clone"), paths[1]);
        assert_eq!(first("model/clo"), paths[1]);
        assert_eq!(first("modelo"), paths[2]);
        assert_eq!(first("zzz"), PathBuf::new());
        let many: Vec<_> = (0..1000).map(|n| PathBuf::from(format!("a{n}"))).collect();
        assert_eq!(search(&many, "a").len(), MAX_HITS);
    }
}
