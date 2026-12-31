mod change;

use std::{
    collections::HashSet,
    ffi::OsStr,
    fmt,
    fs::{self, OpenOptions},
    hash::{DefaultHasher, Hasher},
    io::{self, ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::Duration,
};

use gpui::{App, Task};
use ignore::{DirEntry, WalkBuilder};
use stardust_system::files::{self, Found};
use stardust_texts::t;

pub use change::{Clash, Order, check_name};

pub const MAX_BYTES: u64 = 10 * 1024 * 1024;
const MAX_ITEMS: usize = 10_000;
const MAX_NAMES: usize = 100_000;
const PROBE: usize = 8 * 1024;
const LOOK_EVERY: Duration = Duration::from_secs(1);

static SAVING: Mutex<()> = Mutex::new(());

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
    Locked,
    Unwritable { reason: String },
    Exists,
    BadName,
    Within,
    NoTrash,
    OtherDisk,
    Stirred,
    Cancelled,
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
            Self::Locked => t!(files.locked).into(),
            Self::Unwritable { reason } => t!(files.unwritable, reason = reason),
            Self::Exists => t!(files.exists).into(),
            Self::BadName => t!(files.bad_name).into(),
            Self::Within => t!(files.within).into(),
            Self::NoTrash => t!(files.no_trash).into(),
            Self::OtherDisk => t!(files.other_disk).into(),
            Self::Stirred => t!(files.stirred).into(),
            Self::Cancelled => t!(files.cancelled).into(),
        })
    }
}

impl std::error::Error for Trouble {}

impl Trouble {
    fn writing(error: io::Error) -> Self {
        match error.kind() {
            ErrorKind::NotFound => Self::Missing,
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => Self::Locked,
            ErrorKind::AlreadyExists | ErrorKind::DirectoryNotEmpty => Self::Exists,
            ErrorKind::InvalidFilename => Self::BadName,
            ErrorKind::CrossesDevices => Self::OtherDisk,
            _ => Self::Unwritable { reason: error.to_string() },
        }
    }
}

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
pub struct Known {
    pub stamp: Option<Stamp>,
    pub digest: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Changed,
    Gone,
    Trouble(Trouble),
}

impl From<Trouble> for Refusal {
    fn from(trouble: Trouble) -> Self {
        Self::Trouble(trouble)
    }
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self::Trouble(Trouble::writing(error))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Project,
    Anywhere,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
        let meta = self.open(file, reach).ok()?.metadata().ok()?;
        Some(Stamp(files::stamp(&meta)))
    }

    fn open(&self, path: &Path, reach: Reach) -> Result<Found, Trouble> {
        let root = files::real(&self.0)?;
        let found = files::open(&root.join(path))?;
        if reach == Reach::Project && !found.real.starts_with(&root) {
            return Err(Trouble::Outside { path: found.real });
        }
        Ok(found)
    }

    pub fn place(&self, path: &Path, reach: Reach) -> Result<(PathBuf, bool), Trouble> {
        let found = self.open(path, reach)?;
        let meta = found.metadata()?;
        match meta.is_dir() || meta.is_file() {
            true => Ok((found.real, meta.is_dir())),
            false => Err(Trouble::Special),
        }
    }

    pub fn is_direct(&self, file: &Path) -> Result<bool, Trouble> {
        Ok(self.open(file, Reach::Project)?.real == files::real(&self.0)?.join(file))
    }

    pub fn list_now(&self, folder: &Path, reach: Reach) -> Result<Listing, Trouble> {
        let found = self.open(folder, reach)?;
        if !found.metadata()?.is_dir() {
            return Err(Trouble::NotAFolder);
        }
        let shown = self.0.join(folder);
        let mut listing = Listing::default();
        for entry in found.entries()? {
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
        let kept = (!self.ignores(&found.real)).then(|| kept(&found.real));
        for item in &mut listing.items {
            let name = item.path.file_name().unwrap_or_default();
            item.ignored = kept.as_ref().is_none_or(|kept| !kept.contains(name.as_encoded_bytes()));
        }
        listing.items.sort_by_cached_key(|item| {
            (item.kind != Kind::Folder, item.name.to_lowercase(), item.name.clone())
        });
        Ok(listing)
    }

    pub fn files(&self, sorted: bool) -> impl Iterator<Item = DirEntry> + use<> {
        let mut walk = walk(&self.0);
        walk.max_depth(None).filter_entry(|entry| entry.file_name() != ".git");
        if sorted {
            walk.sort_by_file_name(OsStr::cmp);
        }
        walk.build().flatten().filter(|entry| match entry.file_type() {
            Some(kind) if kind.is_symlink() => !entry.path().is_dir(),
            kind => kind.is_some_and(|kind| !kind.is_dir()),
        })
    }

    pub fn names(&self) -> Names {
        let mut names = Names::default();
        for entry in self.files(false) {
            let Ok(path) = entry.path().strip_prefix(&self.0) else { continue };
            if names.paths.len() == MAX_NAMES {
                names.cut = true;
                break;
            }
            names.paths.push(path.to_owned());
        }
        names
    }

    fn ignores(&self, folder: &Path) -> bool {
        let Ok(root) = files::real(&self.0) else { return false };
        let Ok(inside) = folder.strip_prefix(&root) else { return false };
        let mut at = root;
        inside.iter().any(|name| {
            let ignored = !keeps(&at, name);
            at.push(name);
            ignored
        })
    }

    pub fn save_now(
        &self,
        file: &Path,
        reach: Reach,
        text: &str,
        known: Option<Known>,
    ) -> Result<Stamp, Refusal> {
        let _alone = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
        let found = match self.open(file, reach) {
            Err(Trouble::Missing) if known.is_some() => return Err(Refusal::Gone),
            Err(Trouble::Missing) => return self.create(file, reach, text),
            found => found?,
        };
        let meta = found.metadata()?;
        if !meta.is_file() {
            return Err(Trouble::Special.into());
        }
        OpenOptions::new().write(true).open(&found.real)?;
        let same = |known: Known| {
            self.stamp(file, reach) == known.stamp
                || self.read_now(file, reach).is_ok_and(|now| digest(&now.content) == known.digest)
        };
        let folder = found.real.parent().unwrap_or(&self.0);
        let mut new = tempfile::Builder::new().prefix(".stardust-").tempfile_in(folder)?;
        new.write_all(text.as_bytes())?;
        files::keep(new.as_file(), &meta)?;
        new.as_file().sync_all()?;
        if !known.is_none_or(same) {
            return Err(Refusal::Changed);
        }
        let saved = new.persist(&found.real).map_err(|e| e.error)?;
        Ok(Stamp(files::stamp(&saved.metadata()?)))
    }

    fn create(&self, file: &Path, reach: Reach, text: &str) -> Result<Stamp, Refusal> {
        let whole = self.0.join(file);
        let folder = self.open(whole.parent().unwrap_or(&self.0), reach)?;
        let path = folder.real.join(whole.file_name().unwrap_or_default());
        let mut new = OpenOptions::new().write(true).create_new(true).open(&path)?;
        let written = new.write_all(text.as_bytes()).and_then(|()| new.sync_all());
        if let Err(error) = written {
            let _ = fs::remove_file(&path);
            return Err(error.into());
        }
        Ok(Stamp(files::stamp(&new.metadata()?)))
    }

    pub fn bytes(&self, file: &Path, reach: Reach, max: u64) -> Result<Vec<u8>, Trouble> {
        Ok(self.open_whole(file, reach, max)?.0)
    }

    pub fn head(&self, file: &Path, reach: Reach, max: u64) -> Result<Vec<u8>, Trouble> {
        let found = self.open(file, reach)?;
        if !found.metadata()?.is_file() {
            return Err(Trouble::Special);
        }
        let mut bytes = vec![];
        found.file()?.take(max).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn open_whole(
        &self,
        file: &Path,
        reach: Reach,
        max: u64,
    ) -> Result<(Vec<u8>, PathBuf), Trouble> {
        let found = self.open(file, reach)?;
        let meta = found.metadata()?;
        if meta.is_dir() {
            return Err(Trouble::IsAFolder);
        }
        if !meta.is_file() {
            return Err(Trouble::Special);
        }
        if meta.len() > max {
            return Err(Trouble::TooBig);
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        found.file()?.take(max + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > max {
            return Err(Trouble::TooBig);
        }
        Ok((bytes, found.real))
    }

    pub fn read_now(&self, file: &Path, reach: Reach) -> Result<Text, Trouble> {
        let (bytes, path) = self.open_whole(file, reach, MAX_BYTES)?;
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

pub fn digest(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(text.as_bytes());
    hasher.finish()
}

fn walk(folder: &Path) -> WalkBuilder {
    let mut walk = WalkBuilder::new(folder);
    walk.max_depth(Some(1)).hidden(false).ignore(false);
    walk
}

fn kept(folder: &Path) -> HashSet<Vec<u8>> {
    let entries = walk(folder).build().flatten().filter(|entry| entry.depth() == 1);
    entries.map(|entry| entry.file_name().as_encoded_bytes().to_vec()).collect()
}

fn keeps(folder: &Path, name: &OsStr) -> bool {
    let only = name.to_owned();
    let mut walk = walk(folder);
    walk.filter_entry(move |entry| entry.depth() == 0 || entry.file_name() == only);
    walk.build().flatten().any(|entry| entry.depth() == 1)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    #[cfg(unix)]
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

    fn save(root: &Root, text: &str, known: Option<Known>) -> Result<Stamp, Refusal> {
        root.save_now(Path::new("src/lib.rs"), Reach::Project, text, known)
    }

    fn known(root: &Root) -> Known {
        let text = read(root, "src/lib.rs").unwrap();
        let stamp = root.stamp(Path::new("src/lib.rs"), Reach::Project);
        Known { stamp, digest: digest(&text) }
    }

    #[test]
    fn saving_replaces_the_file_only_if_nobody_else_changed_it() {
        let (_dir, root) = project();
        let path = root.0.join("src/lib.rs");
        let first = known(&root);
        let stamp = save(&root, "uno\r\ndos", Some(first)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"uno\r\ndos");
        assert_eq!(root.stamp(Path::new("src/lib.rs"), Reach::Project), Some(stamp));

        assert_eq!(save(&root, "tres", Some(first)), Err(Refusal::Changed));
        assert_eq!(read(&root, "src/lib.rs").unwrap(), "uno\r\ndos");
        let second = known(&root);
        fs::write(&path, "uno\r\ndos").unwrap();
        save(&root, "tres", Some(second)).unwrap();
        save(&root, "cuatro", None).unwrap();
        assert_eq!(read(&root, "src/lib.rs").unwrap(), "cuatro");

        let last = known(&root);
        fs::remove_file(&path).unwrap();
        assert_eq!(save(&root, "cinco", Some(last)), Err(Refusal::Gone));
        assert!(!path.exists());
        save(&root, "cinco", None).unwrap();
        assert_eq!(read(&root, "src/lib.rs").unwrap(), "cinco");
        fs::remove_dir_all(root.0.join("src")).unwrap();
        assert_eq!(save(&root, "seis", None), Err(Refusal::Trouble(Trouble::Missing)));
        let left = fs::read_dir(&root.0).unwrap().flatten();
        assert!(left.into_iter().all(|e| !e.file_name().to_string_lossy().contains("stardust")));
    }

    #[test]
    fn of_two_saves_at_once_only_one_replaces_the_file() {
        let (_dir, root) = project();
        for turn in 0..200 {
            let (root, first) = (&root, known(&root));
            let texts = [format!("uno {turn}"), format!("dos {turn}")];
            let saved = std::thread::scope(|scope| {
                let both = texts.clone();
                let both = both.map(|text| scope.spawn(move || save(root, &text, Some(first))));
                both.map(|thread| thread.join().unwrap())
            });
            let kept = saved.iter().position(Result::is_ok).unwrap();
            assert_eq!(saved[1 - kept], Err(Refusal::Changed));
            assert_eq!(read(root, "src/lib.rs").unwrap(), texts[kept]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn saving_keeps_permissions_and_links_and_never_leaves_the_project() {
        let (dir, root) = project();
        let path = root.0.join("src/lib.rs");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o754)).unwrap();
        symlink("src/lib.rs", root.0.join("enlace")).unwrap();
        let through =
            |file: &str| root.save_now(Path::new(file), Reach::Project, "nuevo", None).map(|_| ());
        through("enlace").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "nuevo");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o7777, 0o754);
        assert!(root.0.join("enlace").is_symlink());

        assert!(matches!(through("../secreto"), Err(Refusal::Trouble(Trouble::Outside { .. }))));
        assert!(matches!(through("../otro"), Err(Refusal::Trouble(Trouble::Outside { .. }))));
        assert_eq!(fs::read_to_string(dir.path().join("secreto")).unwrap(), "clave");
        assert_eq!(through("src"), Err(Refusal::Trouble(Trouble::Special)));

        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        if OpenOptions::new().write(true).open(&path).is_err() {
            assert_eq!(through("src/lib.rs"), Err(Refusal::Trouble(Trouble::Locked)));
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            let src = root.0.join("src");
            fs::set_permissions(&src, fs::Permissions::from_mode(0o555)).unwrap();
            assert_eq!(through("src/lib.rs"), Err(Refusal::Trouble(Trouble::Locked)));
            fs::set_permissions(&src, fs::Permissions::from_mode(0o755)).unwrap();
        }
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

    #[cfg(unix)]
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

    #[cfg(unix)]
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
        assert!(std::process::Command::new("mkfifo").arg(at("tubo")).status().unwrap().success());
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

    #[cfg(unix)]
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
