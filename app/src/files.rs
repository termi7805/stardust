use std::{
    collections::HashSet,
    ffi::OsStr,
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Component, Path, PathBuf},
    time::Duration,
};

use gpui::{App, Task};
use ignore::WalkBuilder;
use rustix::fs::OFlags;
use stardust_texts::t;

const MAX_BYTES: u64 = 10 * 1024 * 1024;
const MAX_ITEMS: usize = 10_000;
const MAX_NAMES: usize = 100_000;
const PROBE: usize = 8 * 1024;
const LOOK_EVERY: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    Outside { path: PathBuf },
    Missing,
    Denied,
    Special,
    Binary,
    TooBig,
    NotAFolder,
    IsAFolder,
    Unreadable { reason: String },
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&match self {
            Self::Outside { path } => {
                t!(files.outside, path = crate::text::clean(&path.to_string_lossy(), 300))
            }
            Self::Missing => t!(files.missing).into(),
            Self::Denied => t!(files.denied).into(),
            Self::Special => t!(files.special).into(),
            Self::Binary => t!(files.binary).into(),
            Self::TooBig => t!(files.too_big, max = MAX_BYTES >> 20),
            Self::NotAFolder => t!(files.not_a_folder).into(),
            Self::IsAFolder => t!(files.is_a_folder).into(),
            Self::Unreadable { reason } => t!(files.unreadable, reason = reason),
        })
    }
}

impl std::error::Error for Trouble {}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            ErrorKind::NotFound => Self::Missing,
            ErrorKind::PermissionDenied => Self::Denied,
            ErrorKind::NotADirectory => Self::NotAFolder,
            ErrorKind::IsADirectory => Self::IsAFolder,
            _ => Self::Unreadable { reason: error.to_string() },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Folder,
    File,
    Special,
    Broken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
    pub link: bool,
    pub ignored: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub items: Vec<Item>,
    pub cut: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Names {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    pub path: PathBuf,
    pub content: String,
    pub lossy: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp([i64; 7]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Project,
    Anywhere,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root(PathBuf);

impl Root {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self(folder.into())
    }

    pub fn join(&self, path: &Path) -> PathBuf {
        self.0.join(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn inside(&self, path: &Path) -> Option<PathBuf> {
        let mut inside = PathBuf::new();
        for part in self.0.join(path).components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => drop(inside.pop()),
                part => inside.push(part),
            }
        }
        inside.strip_prefix(&self.0).ok().map(Path::to_owned)
    }

    pub fn list(&self, folder: &Path, reach: Reach, cx: &App) -> Task<Result<Listing, Trouble>> {
        let (root, folder) = (self.clone(), folder.to_owned());
        cx.background_executor().spawn(async move { root.list_now(&folder, reach) })
    }

    pub fn read(&self, file: &Path, reach: Reach, cx: &App) -> Task<Result<Text, Trouble>> {
        let (root, file) = (self.clone(), file.to_owned());
        cx.background_executor().spawn(async move { root.read_now(&file, reach) })
    }

    pub fn changed(&self, file: &Path, reach: Reach, known: Option<Stamp>, cx: &App) -> Task<()> {
        let (root, file) = (self.clone(), file.to_owned());
        let clock = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            while root.stamp(&file, reach) == known {
                clock.timer(LOOK_EVERY).await;
            }
        })
    }

    pub fn stamp(&self, file: &Path, reach: Reach) -> Option<Stamp> {
        let meta = self.open(file, reach).ok()?.0.metadata().ok()?;
        let (id, len) = ([meta.dev() as i64, meta.ino() as i64], meta.len() as i64);
        let times = [meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec()];
        Some(Stamp([id[0], id[1], len, times[0], times[1], times[2], times[3]]))
    }

    fn open(&self, path: &Path, reach: Reach) -> Result<(File, PathBuf), Trouble> {
        let root = self.0.canonicalize()?;
        let found = OpenOptions::new()
            .read(true)
            .custom_flags(OFlags::PATH.bits() as i32)
            .open(root.join(path))?;
        let real = fs::read_link(handle(&found))?;
        if reach == Reach::Project && !real.starts_with(&root) {
            return Err(Trouble::Outside { path: real });
        }
        Ok((found, real))
    }

    pub fn list_now(&self, folder: &Path, reach: Reach) -> Result<Listing, Trouble> {
        let (found, real) = self.open(folder, reach)?;
        if !found.metadata()?.is_dir() {
            return Err(Trouble::NotAFolder);
        }
        let shown = self.0.join(folder);
        let mut listing = Listing::default();
        for entry in fs::read_dir(handle(&found))? {
            let entry = entry?;
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            if listing.items.len() == MAX_ITEMS {
                listing.cut = true;
                break;
            }
            let link = entry.file_type()?.is_symlink();
            let kind = match fs::metadata(entry.path()) {
                Ok(meta) if meta.is_dir() => Kind::Folder,
                Ok(meta) if meta.is_file() => Kind::File,
                Ok(_) => Kind::Special,
                Err(_) => Kind::Broken,
            };
            let (path, name) = (shown.join(&name), name.to_string_lossy().into_owned());
            listing.items.push(Item { name, path, kind, link, ignored: false });
        }
        let kept = (!self.ignores(&real)).then(|| kept(&real));
        for item in &mut listing.items {
            let name = item.path.file_name().unwrap_or_default();
            item.ignored = kept.as_ref().is_none_or(|kept| !kept.contains(name.as_bytes()));
        }
        listing.items.sort_by_cached_key(|item| {
            (item.kind != Kind::Folder, item.name.to_lowercase(), item.name.clone())
        });
        Ok(listing)
    }

    pub fn names(&self) -> Names {
        let mut walk = walk(&self.0);
        walk.max_depth(None).filter_entry(|entry| entry.file_name() != ".git");
        let mut names = Names::default();
        for entry in walk.build().flatten() {
            let folder = match entry.file_type() {
                Some(kind) if kind.is_symlink() => entry.path().is_dir(),
                kind => kind.is_none_or(|kind| kind.is_dir()),
            };
            let Ok(path) = entry.path().strip_prefix(&self.0) else { continue };
            if folder {
                continue;
            }
            if names.paths.len() == MAX_NAMES {
                names.cut = true;
                break;
            }
            names.paths.push(path.to_owned());
        }
        names
    }

    fn ignores(&self, folder: &Path) -> bool {
        let Ok(root) = self.0.canonicalize() else { return false };
        let Ok(inside) = folder.strip_prefix(&root) else { return false };
        let mut at = root;
        inside.iter().any(|name| {
            let ignored = !keeps(&at, name);
            at.push(name);
            ignored
        })
    }

    pub fn read_now(&self, file: &Path, reach: Reach) -> Result<Text, Trouble> {
        let (found, path) = self.open(file, reach)?;
        let meta = found.metadata()?;
        if meta.is_dir() {
            return Err(Trouble::IsAFolder);
        }
        if !meta.is_file() {
            return Err(Trouble::Special);
        }
        if meta.len() > MAX_BYTES {
            return Err(Trouble::TooBig);
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        File::open(handle(&found))?.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Trouble::TooBig);
        }
        if bytes[..bytes.len().min(PROBE)].contains(&0) {
            return Err(Trouble::Binary);
        }
        let (content, lossy) = match String::from_utf8(bytes) {
            Ok(content) => (content, false),
            Err(error) => (String::from_utf8_lossy(error.as_bytes()).into_owned(), true),
        };
        Ok(Text { path, content, lossy })
    }
}

fn handle(file: &File) -> PathBuf {
    format!("/proc/self/fd/{}", file.as_raw_fd()).into()
}

fn walk(folder: &Path) -> WalkBuilder {
    let mut walk = WalkBuilder::new(folder);
    walk.max_depth(Some(1)).hidden(false).ignore(false);
    walk
}

fn kept(folder: &Path) -> HashSet<Vec<u8>> {
    let entries = walk(folder).build().flatten().filter(|entry| entry.depth() == 1);
    entries.map(|entry| entry.file_name().as_bytes().to_vec()).collect()
}

fn keeps(folder: &Path, name: &OsStr) -> bool {
    let only = name.to_owned();
    let mut walk = walk(folder);
    walk.filter_entry(move |entry| entry.depth() == 0 || entry.file_name() == only);
    walk.build().flatten().any(|entry| entry.depth() == 1)
}

#[cfg(test)]
mod tests {
    use std::os::unix::{fs::PermissionsExt, fs::symlink, net::UnixListener};

    use tempfile::TempDir;

    use super::*;

    fn project() -> (TempDir, Root) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        for folder in [".git", "src/dentro", "target/debug", "Zeta"] {
            fs::create_dir_all(repo.join(folder)).unwrap();
        }
        for (file, text) in [
            (".gitignore", "/target\n*.log\n"),
            ("README.md", "hola"),
            ("a.log", "x"),
            ("src/lib.rs", "fn ñ() {}\n"),
            ("target/debug/x.rs", "x"),
            ("../secreto", "clave"),
        ] {
            fs::write(repo.join(file), text).unwrap();
        }
        (dir, Root::new(repo))
    }

    fn read(root: &Root, file: &str) -> Result<String, Trouble> {
        root.read_now(Path::new(file), Reach::Project).map(|text| text.content)
    }

    fn names(root: &Root, folder: &str) -> Vec<(String, bool)> {
        let listing = root.list_now(Path::new(folder), Reach::Project).unwrap();
        listing.items.into_iter().map(|item| (item.name, item.ignored)).collect()
    }

    #[test]
    fn folders_go_first_and_ignored_files_are_told_apart() {
        let (_dir, root) = project();
        let expected = [
            ("src", false),
            ("target", true),
            ("Zeta", false),
            (".gitignore", false),
            ("a.log", true),
            ("README.md", false),
        ];
        assert_eq!(names(&root, ""), expected.map(|(name, ignored)| (name.to_owned(), ignored)));
        assert_eq!(names(&root, "target"), [("debug".to_owned(), true)]);
        assert_eq!(names(&root, "target/debug"), [("x.rs".to_owned(), true)]);
        assert_eq!(names(&root, "src").last().unwrap(), &("lib.rs".to_owned(), false));
    }

    #[test]
    fn reads_from_relative_and_absolute_paths() {
        let (_dir, root) = project();
        assert_eq!(read(&root, "src/../src/lib.rs").unwrap(), "fn ñ() {}\n");
        assert_eq!(read(&root, root.0.join("README.md").to_str().unwrap()).unwrap(), "hola");
        fs::write(root.0.join("viejo.txt"), b"a\xf1o").unwrap();
        let old = root.read_now(Path::new("viejo.txt"), Reach::Project).unwrap();
        assert_eq!((old.content.as_str(), old.lossy), ("a\u{fffd}o", true));
    }

    #[test]
    fn leaving_the_project_needs_permission() {
        let (dir, root) = project();
        let secret = dir.path().canonicalize().unwrap().join("secreto");
        symlink(&secret, root.0.join("enlace")).unwrap();
        symlink(dir.path(), root.0.join("fuera")).unwrap();
        symlink("README.md", root.0.join("propio")).unwrap();
        for path in ["enlace", "../secreto", "fuera/secreto", secret.to_str().unwrap()] {
            assert_eq!(read(&root, path), Err(Trouble::Outside { path: secret.clone() }));
            let anywhere = root.read_now(Path::new(path), Reach::Anywhere).unwrap();
            assert_eq!((anywhere.content.as_str(), &anywhere.path), ("clave", &secret));
        }
        assert!(matches!(
            root.list_now(Path::new("fuera"), Reach::Project),
            Err(Trouble::Outside { .. })
        ));
        assert!(root.list_now(Path::new("fuera"), Reach::Anywhere).is_ok());
        assert_eq!(read(&root, "propio").unwrap(), "hola");
        let similar = dir.path().join("repo2");
        fs::write(&similar, "x").unwrap();
        assert!(matches!(read(&root, "../repo2"), Err(Trouble::Outside { .. })));
    }

    #[test]
    fn what_cannot_be_shown_says_why() {
        let (_dir, root) = project();
        let at = |name: &str| root.0.join(name);
        fs::write(at("foto"), b"\x89PNG\0\0").unwrap();
        File::create(at("enorme")).unwrap().set_len(MAX_BYTES + 1).unwrap();
        fs::write(at("justo"), " ".repeat(MAX_BYTES as usize)).unwrap();
        fs::write(at("cerrado"), "x").unwrap();
        fs::set_permissions(at("cerrado"), fs::Permissions::from_mode(0o000)).unwrap();
        let _socket = UnixListener::bind(at("socket")).unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, at("tubo"), rustix::fs::Mode::RUSR).unwrap();
        symlink("nada", at("roto")).unwrap();
        for (name, trouble) in [
            ("foto", Trouble::Binary),
            ("enorme", Trouble::TooBig),
            ("cerrado", Trouble::Denied),
            ("socket", Trouble::Special),
            ("tubo", Trouble::Special),
            ("roto", Trouble::Missing),
            ("borrado", Trouble::Missing),
            ("src", Trouble::IsAFolder),
            ("README.md/x", Trouble::NotAFolder),
        ] {
            assert_eq!(read(&root, name), Err(trouble), "{name}");
        }
        assert!(read(&root, "justo").is_ok());
        let file = root.list_now(Path::new("README.md"), Reach::Project);
        assert_eq!(file, Err(Trouble::NotAFolder));
        let listing = root.list_now(Path::new(""), Reach::Project).unwrap();
        let kind = |name: &str| {
            let item = listing.items.iter().find(|item| item.name == name).unwrap();
            (item.kind, item.link)
        };
        assert_eq!(kind("tubo"), (Kind::Special, false));
        assert_eq!(kind("roto"), (Kind::Broken, true));
        assert!(!Trouble::TooBig.to_string().is_empty());
    }

    #[test]
    fn a_stamp_tells_when_a_file_changes() {
        let (_dir, root) = project();
        let stamp = |file: &str| root.stamp(Path::new(file), Reach::Project);
        let old = stamp("README.md");
        assert_eq!((old.is_some(), old), (true, stamp("README.md")));
        fs::write(root.0.join("otro"), "hola").unwrap();
        fs::rename(root.0.join("otro"), root.0.join("README.md")).unwrap();
        assert_ne!(stamp("README.md"), old);
        fs::remove_file(root.0.join("README.md")).unwrap();
        assert_eq!((stamp("README.md"), stamp("../secreto")), (None, None));
    }

    #[test]
    fn names_leave_out_what_git_ignores() {
        let (dir, root) = project();
        symlink("README.md", root.0.join("propio")).unwrap();
        symlink(dir.path(), root.0.join("fuera")).unwrap();
        fs::write(root.0.join(".git/config"), "x").unwrap();
        let mut names = root.names();
        names.paths.sort();
        let expected = [".gitignore", "README.md", "propio", "src/lib.rs"].map(PathBuf::from);
        assert_eq!((names.paths.as_slice(), names.cut), (&expected[..], false));
    }

    #[test]
    fn a_path_is_told_from_the_root() {
        let root = Root::new("/r/repo");
        let inside = |path: &str| root.inside(Path::new(path));
        assert_eq!(inside("src/../src/./a"), Some("src/a".into()));
        assert_eq!(inside("/r/repo/src/"), Some("src".into()));
        assert_eq!(inside("/r/repo"), Some(PathBuf::new()));
        assert_eq!((inside("../otro"), inside("/r/repo2")), (None, None));
    }

    #[test]
    fn a_huge_folder_is_cut() {
        let (_dir, root) = project();
        for n in 0..=MAX_ITEMS {
            File::create(root.0.join(format!("Zeta/{n}"))).unwrap();
        }
        let listing = root.list_now(Path::new("Zeta"), Reach::Project).unwrap();
        assert_eq!((listing.items.len(), listing.cut), (MAX_ITEMS, true));
    }
}
