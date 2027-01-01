use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, Metadata, Permissions},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use stardust_system::files::{self, Found};
use stardust_texts::t;

use super::{Reach, Root, Trouble};

const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

pub type Bin = fn(&Found, &OsStr) -> io::Result<()>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clash {
    Ask,
    Both,
    Replace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Order {
    Make { path: PathBuf, folder: bool },
    Rename { from: PathBuf, to: PathBuf },
    Move { from: PathBuf, into: PathBuf, clash: Clash },
    Copy { from: PathBuf, into: PathBuf, clash: Clash },
    Discard { path: PathBuf },
    Erase { path: PathBuf },
}

impl Order {
    pub fn about(&self) -> &Path {
        match self {
            Self::Make { path, .. } | Self::Discard { path } | Self::Erase { path } => path,
            Self::Rename { from, .. } | Self::Move { from, .. } | Self::Copy { from, .. } => from,
        }
    }

    pub fn leaves(&self) -> Option<&Path> {
        let stays = matches!(self, Self::Make { .. } | Self::Copy { .. });
        (!stays).then(|| self.about())
    }

    pub fn replaces(&self) -> bool {
        matches!(
            self,
            Self::Move { clash: Clash::Replace, .. } | Self::Copy { clash: Clash::Replace, .. }
        )
    }

    pub fn deletes(&self) -> bool {
        matches!(self, Self::Discard { .. } | Self::Erase { .. })
    }

    pub fn settling(self, with: Clash) -> Self {
        match self {
            Self::Move { from, into, .. } => Self::Move { from, into, clash: with },
            Self::Copy { from, into, .. } => Self::Copy { from, into, clash: with },
            other => other,
        }
    }
}

struct Spot {
    folder: Found,
    name: OsString,
}

impl Spot {
    fn path(&self) -> PathBuf {
        self.folder.at().join(&self.name)
    }

    fn real(&self) -> PathBuf {
        self.folder.real.join(&self.name)
    }

    fn meta(&self) -> io::Result<Metadata> {
        fs::symlink_metadata(self.path())
    }
}

type Late = Vec<(PathBuf, Permissions)>;

impl Root {
    pub fn carry_out(&self, order: &Order, bin: Bin) -> Result<PathBuf, Trouble> {
        match order {
            Order::Make { path, folder } => {
                let new = self.spot(path)?;
                check_name(&new.name, cfg!(windows))?;
                match folder {
                    true => fs::create_dir(new.path()),
                    false => File::create_new(new.path()).map(drop),
                }
                .map_err(|e| {
                    if new.meta().is_ok() { Trouble::Exists } else { Trouble::writing(e) }
                })?;
                Ok(path.clone())
            }
            Order::Rename { from, to } => {
                let (old, new) = (self.spot(from)?, self.spot(to)?);
                check_name(&new.name, cfg!(windows))?;
                old.meta()?;
                if old.real() != new.real() {
                    files::rename_new(&old.path(), &new.path()).map_err(Trouble::writing)?;
                }
                Ok(to.clone())
            }
            Order::Move { from, into, clash } => {
                let (old, folder) = (self.spot(from)?, self.folder(into)?);
                if old.folder.real == folder.real {
                    return Ok(from.clone());
                }
                fits(&old, &folder)?;
                let name = match land(&old.path(), &old, &folder, *clash, bin) {
                    Err(Trouble::OtherDisk) => across(&old, &folder, *clash, bin)?,
                    landed => landed?,
                };
                Ok(into.join(name))
            }
            Order::Copy { from, into, clash } => {
                let (old, folder) = (self.spot(from)?, self.folder(into)?);
                fits(&old, &folder)?;
                let clash = if old.folder.real == folder.real { Clash::Both } else { *clash };
                Ok(into.join(copy_into(&old, &folder, clash, bin)?))
            }
            Order::Discard { path } => {
                let old = self.spot(path)?;
                old.meta()?;
                throw(bin, &old.folder, &old.name)?;
                Ok(path.clone())
            }
            Order::Erase { path } => {
                erase(&self.spot(path)?)?;
                Ok(path.clone())
            }
        }
    }

    fn folder(&self, path: &Path) -> Result<Found, Trouble> {
        let folder = self.open(path, Reach::Project)?;
        if folder.metadata()?.is_dir() { Ok(folder) } else { Err(Trouble::NotAFolder) }
    }

    fn spot(&self, path: &Path) -> Result<Spot, Trouble> {
        let outside = || Trouble::Outside { path: self.join(path) };
        let inside = self.inside(path).ok_or_else(outside)?;
        let (Some(folder), Some(name)) = (inside.parent(), inside.file_name()) else {
            return Err(Trouble::IsAFolder);
        };
        Ok(Spot { folder: self.folder(folder)?, name: name.to_owned() })
    }
}

pub fn check_name(name: &OsStr, windows: bool) -> Result<(), Trouble> {
    let text = name.to_string_lossy();
    let plain = !text.trim().is_empty()
        && !matches!(&*text, "." | "..")
        && !text.eq_ignore_ascii_case(".git")
        && !text.contains(['/', '\0']);
    let stem = text.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let port = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
    let port =
        port.is_some_and(|n| matches!(n, "¹" | "²" | "³") || matches!(n.as_bytes(), [b'1'..=b'9']));
    let fits_windows = || {
        !text.ends_with(['.', ' '])
            && !text.contains(|c: char| c.is_ascii_control() || r#"<>:"\|?*"#.contains(c))
            && !port
            && !DEVICES.contains(&stem.as_str())
    };
    if plain && (!windows || fits_windows()) { Ok(()) } else { Err(Trouble::BadName) }
}

fn fits(from: &Spot, into: &Found) -> Result<(), Trouble> {
    let is_folder = from.meta()?.is_dir();
    if is_folder && into.real.starts_with(from.real()) { Err(Trouble::Within) } else { Ok(()) }
}

fn throw(bin: Bin, folder: &Found, name: &OsStr) -> Result<(), Trouble> {
    bin(folder, name).map_err(|e| match e.kind() {
        ErrorKind::Unsupported => Trouble::NoTrash,
        ErrorKind::Interrupted => Trouble::Cancelled,
        _ => Trouble::writing(e),
    })
}

fn land(
    from: &Path,
    old: &Spot,
    into: &Found,
    clash: Clash,
    bin: Bin,
) -> Result<OsString, Trouble> {
    let settle = |name: &OsStr| files::rename_new(from, &into.at().join(name));
    let mut moved = settle(&old.name);
    let taken =
        |moved: &io::Result<()>| matches!(moved, Err(e) if e.kind() == ErrorKind::AlreadyExists);
    let mut name = old.name.clone();
    if taken(&moved) && clash == Clash::Replace {
        if holds(&into.at().join(&name), &old.folder.real)? {
            return Err(Trouble::Within);
        }
        throw(bin, into, &name)?;
        moved = settle(&name);
    }
    let is_folder = fs::symlink_metadata(from).is_ok_and(|meta| meta.is_dir());
    for n in 1.. {
        if !taken(&moved) || clash != Clash::Both {
            break;
        }
        name = spare(&old.name, is_folder, n);
        moved = settle(&name);
    }
    moved.map_err(Trouble::writing)?;
    Ok(name)
}

fn holds(target: &Path, inside: &Path) -> Result<bool, Trouble> {
    let target = fs::symlink_metadata(target)?;
    let same = |path: &Path| {
        fs::symlink_metadata(path).is_ok_and(|meta| files::place(&meta) == files::place(&target))
    };
    Ok(target.is_dir() && inside.ancestors().any(same))
}

fn spare(name: &OsStr, is_folder: bool, n: usize) -> OsString {
    let path = Path::new(name);
    let ending = path.extension().filter(|_| !is_folder);
    let mut spare =
        if ending.is_some() { path.file_stem() } else { None }.unwrap_or(name).to_owned();
    spare.push(" ");
    spare.push(t!(files.copy));
    if n > 1 {
        spare.push(format!(" {n}"));
    }
    if let Some(ending) = ending {
        spare.push(".");
        spare.push(ending);
    }
    spare
}

fn copy_into(old: &Spot, into: &Found, clash: Clash, bin: Bin) -> Result<OsString, Trouble> {
    if clash == Clash::Ask && fs::symlink_metadata(into.at().join(&old.name)).is_ok() {
        return Err(Trouble::Exists);
    }
    let aside = tempfile::Builder::new().prefix(".stardust-").tempdir_in(into.at());
    let aside = aside.map_err(Trouble::writing)?;
    let mut late = vec![];
    copy(&old.folder, &old.name, &files::open(aside.path())?, Path::new(""), &mut late)?;
    let name = land(&aside.path().join(&old.name), old, into, clash, bin)?;
    let landed = into.at().join(&name);
    for (inside, permissions) in late {
        let path = inside.iter().fold(landed.clone(), |path, name| path.join(name));
        let _ = fs::set_permissions(path, permissions);
    }
    Ok(name)
}

fn copy(
    from: &Found,
    name: &OsStr,
    into: &Found,
    inside: &Path,
    late: &mut Late,
) -> Result<(), Trouble> {
    let (old, new) = (from.at().join(name), into.at().join(name));
    if fs::symlink_metadata(&old)?.is_symlink() {
        return files::copy_link(&old, &new).map_err(Trouble::writing);
    }
    let held = files::open(&old)?;
    if held.real != from.real.join(name) {
        return Err(Trouble::Outside { path: held.real });
    }
    let meta = held.metadata()?;
    if meta.is_dir() {
        fs::create_dir(&new).map_err(Trouble::writing)?;
        let made = files::open(&new)?;
        for entry in held.entries()? {
            let name = entry?.file_name();
            copy(&held, &name, &made, &inside.join(&name), late)?;
        }
        late.push((inside.to_owned(), meta.permissions()));
        return Ok(());
    }
    if !meta.is_file() {
        return Err(Trouble::Special);
    }
    let mut source = held.file()?;
    let mut copied = File::create_new(&new).map_err(Trouble::writing)?;
    io::copy(&mut source, &mut copied).map_err(Trouble::writing)?;
    if let Ok(time) = meta.modified() {
        let _ = copied.set_modified(time);
    }
    copied.set_permissions(meta.permissions()).map_err(Trouble::writing)
}

fn across(old: &Spot, into: &Found, clash: Clash, bin: Bin) -> Result<OsString, Trouble> {
    let before = stamps(&old.path())?;
    let name = copy_into(old, into, clash, bin)?;
    if stamps(&old.path())? != before {
        return Err(Trouble::Stirred);
    }
    erase(old)?;
    Ok(name)
}

fn stamps(path: &Path) -> io::Result<Vec<[i64; 7]>> {
    let meta = fs::symlink_metadata(path)?;
    let mut all = vec![files::stamp(&meta)];
    if meta.is_dir() {
        let mut names = fs::read_dir(path)?
            .map(|entry| Ok(entry?.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        names.sort();
        for name in names {
            all.extend(stamps(&path.join(name))?);
        }
    }
    Ok(all)
}

fn erase(old: &Spot) -> Result<(), Trouble> {
    let (meta, path) = (old.meta()?, old.path());
    let erased = match meta.is_dir() {
        true => fs::remove_dir_all(path),
        false if meta.is_symlink() => fs::remove_file(&path).or_else(|_| fs::remove_dir(path)),
        false => fs::remove_file(path),
    };
    erased.map_err(Trouble::writing)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn bin(folder: &Found, name: &OsStr) -> io::Result<()> {
        let bin = folder.real.ancestors().find(|path| path.ends_with("casa")).unwrap();
        fs::rename(folder.real.join(name), bin.with_file_name("papelera").join(name))
    }

    fn no_bin(_: &Found, _: &OsStr) -> io::Result<()> {
        Err(ErrorKind::Unsupported.into())
    }

    fn project() -> (TempDir, Root) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap().join("casa");
        for folder in ["src/dentro", "web"] {
            fs::create_dir_all(home.join(folder)).unwrap();
        }
        fs::create_dir(home.with_file_name("papelera")).unwrap();
        for (file, text) in [
            ("a.txt", "a"),
            ("b.txt", "b"),
            ("src/x.rs", "x"),
            ("src/dentro/y", "y"),
            ("web/a.txt", "otra"),
            ("../fuera", "suyo"),
        ] {
            fs::write(home.join(file), text).unwrap();
        }
        (dir, Root::new(home))
    }

    fn run(root: &Root, order: Order) -> Result<String, Trouble> {
        let path = root.carry_out(&order, bin)?;
        Ok(path.to_str().unwrap().replace('\\', "/"))
    }

    fn make(root: &Root, path: &str, folder: bool) -> Result<String, Trouble> {
        run(root, Order::Make { path: path.into(), folder })
    }

    fn rename(root: &Root, from: &str, to: &str) -> Result<String, Trouble> {
        run(root, Order::Rename { from: from.into(), to: to.into() })
    }

    fn shift(root: &Root, from: &str, into: &str, clash: Clash) -> Result<String, Trouble> {
        run(root, Order::Move { from: from.into(), into: into.into(), clash })
    }

    fn twin(root: &Root, from: &str, into: &str, clash: Clash) -> Result<String, Trouble> {
        run(root, Order::Copy { from: from.into(), into: into.into(), clash })
    }

    fn read(root: &Root, path: &str) -> String {
        fs::read_to_string(root.join(path.as_ref())).unwrap_or_else(|e| e.kind().to_string())
    }

    fn all(root: &Root) -> Vec<String> {
        let mut names: Vec<_> = root.names().paths;
        names.sort();
        names.iter().map(|name| name.to_str().unwrap().replace('\\', "/")).collect()
    }

    const FIRST: [&str; 5] = ["a.txt", "b.txt", "src/dentro/y", "src/x.rs", "web/a.txt"];

    #[test]
    fn what_is_new_never_empties_what_was_there() {
        let (_dir, root) = project();
        assert_eq!(make(&root, "src/n.rs", false).unwrap(), "src/n.rs");
        make(&root, "nueva", true).unwrap();
        assert!(root.join("nueva".as_ref()).is_dir());
        for (path, folder) in [("a.txt", false), ("a.txt", true), ("src", true), ("src", false)] {
            assert_eq!(make(&root, path, folder), Err(Trouble::Exists), "{path}");
        }
        assert_eq!(read(&root, "a.txt"), "a");
        assert_eq!(make(&root, "nada/x", false), Err(Trouble::Missing));
        assert!(matches!(make(&root, "../x", false), Err(Trouble::Outside { .. })));
        assert_eq!(make(&root, "", true), Err(Trouble::IsAFolder));
        assert_eq!(make(&root, ".git", true), Err(Trouble::BadName));
        assert_eq!(make(&root, &"x".repeat(300), false), Err(Trouble::BadName));
    }

    #[test]
    fn a_rename_keeps_the_others() {
        let (_dir, root) = project();
        assert_eq!(rename(&root, "a.txt", "b.txt"), Err(Trouble::Exists));
        assert_eq!(rename(&root, "a.txt", "src"), Err(Trouble::Exists));
        assert_eq!((read(&root, "a.txt"), read(&root, "b.txt")), ("a".into(), "b".into()));
        rename(&root, "a.txt", "A.txt").unwrap();
        rename(&root, "A.txt", "A.txt").unwrap();
        rename(&root, "src", "código").unwrap();
        let now = ["A.txt", "b.txt", "código/dentro/y", "código/x.rs", "web/a.txt"];
        assert_eq!(all(&root), now);
        assert_eq!(rename(&root, "src", "otro"), Err(Trouble::Missing));
        assert_eq!(rename(&root, "b.txt", "src/.."), Err(Trouble::IsAFolder));
        assert!(matches!(rename(&root, "b.txt", "../b"), Err(Trouble::Outside { .. })));
        assert_eq!(all(&root), now);
    }

    #[test]
    fn a_name_that_is_taken_is_asked_about() {
        let (dir, root) = project();
        for clash in [shift, twin] {
            assert_eq!(clash(&root, "a.txt", "web", Clash::Ask), Err(Trouble::Exists));
        }
        assert_eq!(all(&root), FIRST);
        assert_eq!(read(&root, "web/a.txt"), "otra");
        let copy = t!(files.copy);
        let first = twin(&root, "a.txt", "web", Clash::Both).unwrap();
        assert_eq!(first, format!("web/a {copy}.txt"));
        assert_eq!(shift(&root, "a.txt", "web", Clash::Both), Ok(format!("web/a {copy} 2.txt")));
        assert_eq!(read(&root, "web/a.txt"), "otra");
        fs::write(root.join("a.txt".as_ref()), "nueva").unwrap();
        shift(&root, "a.txt", "web", Clash::Replace).unwrap();
        assert_eq!((read(&root, "web/a.txt"), all(&root).len()), ("nueva".into(), 6));
        let binned = dir.path().join("papelera/a.txt");
        assert_eq!(fs::read_to_string(binned).unwrap(), "otra", "lo sustituido se recupera");
        fs::write(root.join("a.txt".as_ref()), "más").unwrap();
        let order = Order::Move { from: "a.txt".into(), into: "web".into(), clash: Clash::Replace };
        assert_eq!(root.carry_out(&order, no_bin), Err(Trouble::NoTrash));
        assert_eq!(
            (read(&root, "web/a.txt"), read(&root, "a.txt")),
            ("nueva".into(), "más".into())
        );
    }

    #[test]
    fn a_duplicate_finds_a_free_name() {
        let (_dir, root) = project();
        fs::write(root.join(".env".as_ref()), "x").unwrap();
        let copy = t!(files.copy);
        let twin = |from: &str, into: &str| twin(&root, from, into, Clash::Ask).unwrap();
        assert_eq!(twin("a.txt", ""), format!("a {copy}.txt"));
        assert_eq!(twin("a.txt", ""), format!("a {copy} 2.txt"));
        assert_eq!(twin(".env", ""), format!(".env {copy}"));
        assert_eq!(twin("src", ""), format!("src {copy}"));
        assert_eq!(read(&root, &format!("src {copy}/dentro/y")), "y");
        assert_eq!(twin("src", "web"), "web/src");
        assert_eq!(read(&root, "web/src/x.rs"), "x");
        assert_eq!(shift(&root, "a.txt", "", Clash::Ask).unwrap(), "a.txt", "ya estaba ahí");
        let left = fs::read_dir(root.path()).unwrap().flatten();
        assert!(left.into_iter().all(|e| !e.file_name().to_string_lossy().contains("stardust")));
    }

    #[test]
    fn a_folder_does_not_fit_in_itself() {
        let (_dir, root) = project();
        for clash in [Clash::Ask, Clash::Both, Clash::Replace] {
            for into in ["src", "src/dentro"] {
                assert_eq!(shift(&root, "src", into, clash), Err(Trouble::Within));
                assert_eq!(twin(&root, "src", into, clash), Err(Trouble::Within));
            }
        }
        fs::create_dir(root.join("src/dentro/src".as_ref())).unwrap();
        let above = shift(&root, "src/dentro/src", "", Clash::Replace);
        assert_eq!(above, Err(Trouble::Within), "sustituiría a la carpeta que lo contiene");
        assert_eq!(all(&root), FIRST);
    }

    #[test]
    fn another_disk_gets_a_copy_before_the_first_goes() {
        let (_dir, root) = project();
        let over = |from: &str, into: &str| {
            let (old, into) = (root.spot(from.as_ref())?, root.folder(into.as_ref())?);
            across(&old, &into, Clash::Ask, bin)
        };
        over("src", "web").unwrap();
        assert_eq!(all(&root), ["a.txt", "b.txt", "web/a.txt", "web/src/dentro/y", "web/src/x.rs"]);
        assert_eq!(over("a.txt", "web"), Err(Trouble::Exists));
        assert_eq!((read(&root, "a.txt"), read(&root, "web/a.txt")), ("a".into(), "otra".into()));
        let before = stamps(&root.join("web".as_ref())).unwrap();
        fs::write(root.join("web/src/nuevo".as_ref()), "").unwrap();
        assert_ne!(stamps(&root.join("web".as_ref())).unwrap(), before);
    }

    #[test]
    fn what_is_deleted_goes_to_the_bin_or_nowhere() {
        let (dir, root) = project();
        run(&root, Order::Discard { path: "src".into() }).unwrap();
        assert!(dir.path().join("papelera/src/dentro/y").exists());
        let a = || PathBuf::from("a.txt");
        assert_eq!(root.carry_out(&Order::Discard { path: a() }, no_bin), Err(Trouble::NoTrash));
        assert_eq!(read(&root, "a.txt"), "a", "sin papelera no se borra nada");
        run(&root, Order::Erase { path: a() }).unwrap();
        run(&root, Order::Erase { path: "web".into() }).unwrap();
        assert_eq!(all(&root), ["b.txt"]);
        assert_eq!(run(&root, Order::Erase { path: a() }), Err(Trouble::Missing));
        assert_eq!(run(&root, Order::Discard { path: a() }), Err(Trouble::Missing));
        for path in ["", ".", "src/.."] {
            let whole = run(&root, Order::Erase { path: path.into() });
            assert_eq!(whole, Err(Trouble::IsAFolder), "la carpeta entera no se borra");
        }
        let outside = run(&root, Order::Erase { path: "../fuera".into() });
        assert!(matches!(outside, Err(Trouble::Outside { .. })));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_not_what_it_points_to() {
        use std::os::unix::fs::symlink;
        let (dir, root) = project();
        let real = root.path().parent().unwrap().to_owned();
        let at = |name: &str| root.join(name.as_ref());
        fs::create_dir(real.join("ajena")).unwrap();
        fs::write(real.join("ajena/z"), "z").unwrap();
        let link = || symlink(real.join("ajena"), at("enlace")).unwrap();
        link();
        for order in [
            Order::Make { path: "enlace/n".into(), folder: false },
            Order::Rename { from: "enlace/z".into(), to: "enlace/w".into() },
            Order::Rename { from: "a.txt".into(), to: "enlace/a.txt".into() },
            Order::Move { from: "enlace/z".into(), into: "".into(), clash: Clash::Ask },
            Order::Move { from: "a.txt".into(), into: "enlace".into(), clash: Clash::Ask },
            Order::Copy { from: "a.txt".into(), into: "enlace".into(), clash: Clash::Replace },
            Order::Copy { from: "enlace/z".into(), into: "".into(), clash: Clash::Ask },
            Order::Discard { path: "enlace/z".into() },
            Order::Erase { path: "enlace/z".into() },
        ] {
            let done = root.carry_out(&order, bin);
            assert!(matches!(done, Err(Trouble::Outside { .. })), "{order:?}: {done:?}");
        }
        assert_eq!(all(&root), FIRST);
        twin(&root, "enlace", "web", Clash::Ask).unwrap();
        assert_eq!(fs::read_link(at("web/enlace")).unwrap(), real.join("ajena"));
        shift(&root, "web/enlace", "src", Clash::Ask).unwrap();
        twin(&root, "src", "web", Clash::Ask).unwrap();
        assert!(at("web/src/enlace").is_symlink(), "se copia el enlace, no lo de fuera");
        run(&root, Order::Erase { path: "src".into() }).unwrap();
        run(&root, Order::Erase { path: "enlace".into() }).unwrap();
        link();
        run(&root, Order::Discard { path: "enlace".into() }).unwrap();
        assert_eq!(fs::read_to_string(dir.path().join("ajena/z")).unwrap(), "z");
        assert!(!at("enlace").is_symlink());

        symlink("web", at("propio")).unwrap();
        assert_eq!(twin(&root, "web", "propio", Clash::Ask), Err(Trouble::Within));
        assert_eq!(make(&root, "propio/n", false).unwrap(), "propio/n");
        assert!(at("web/n").exists());
        symlink("nada", at("roto")).unwrap();
        assert_eq!(make(&root, "roto", false), Err(Trouble::Exists));
        rename(&root, "roto", "otro").unwrap();
        run(&root, Order::Erase { path: "otro".into() }).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_keeps_permissions_and_a_failure_leaves_nothing() {
        use std::os::unix::{fs::PermissionsExt, net::UnixListener};
        let (_dir, root) = project();
        let at = |name: &str| root.join(name.as_ref());
        let mode = |name: &str| fs::metadata(at(name)).unwrap().permissions().mode() & 0o777;
        let set =
            |name: &str, mode| fs::set_permissions(at(name), Permissions::from_mode(mode)).unwrap();
        set("src/x.rs", 0o750);
        set("src/dentro", 0o555);
        twin(&root, "src", "web", Clash::Ask).unwrap();
        assert_eq!((mode("web/src/x.rs"), mode("web/src/dentro")), (0o750, 0o555));
        let time = |name: &str| fs::metadata(at(name)).unwrap().modified().unwrap();
        assert_eq!(time("web/src/x.rs"), time("src/x.rs"));
        set("web/src/dentro", 0o755);
        set("src/dentro", 0o755);
        fs::remove_dir_all(at("web/src")).unwrap();
        let _socket = UnixListener::bind(at("src/socket")).unwrap();
        assert_eq!(twin(&root, "src", "web", Clash::Ask), Err(Trouble::Special));
        assert_eq!(fs::read_dir(at("web")).unwrap().count(), 1);
        set("web", 0o555);
        if File::create_new(at("web/prueba")).is_err() {
            assert_eq!(make(&root, "web/n", false), Err(Trouble::Locked));
            assert_eq!(shift(&root, "b.txt", "web", Clash::Ask), Err(Trouble::Locked));
            assert_eq!(rename(&root, "web/a.txt", "web/z"), Err(Trouble::Locked));
            let erase = run(&root, Order::Erase { path: "web/a.txt".into() });
            assert_eq!(erase, Err(Trouble::Locked));
        }
        set("web", 0o755);
        assert_eq!((read(&root, "web/a.txt"), read(&root, "b.txt")), ("otra".into(), "b".into()));
    }

    #[test]
    fn each_system_has_its_own_names() {
        let good = |name: &str, windows| check_name(name.as_ref(), windows).is_ok();
        for name in ["a", ".env", "a b.txt", "ñ", "console", "com", "COM10", "nul-2", "a.con"] {
            assert!(good(name, true) && good(name, false), "{name}");
        }
        for name in ["", "  ", ".", "..", "a/b", ".git", ".GIT", "a\0"] {
            assert!(!good(name, true) && !good(name, false), "{name}");
        }
        for name in [
            "a:b", "a?", "a*", "a\"", "<a", "a>", "a|b", "a\\b", "a.", "a ", "a\tb", "con",
            "NUL.txt", "nul .a", "Com1", "lpt9.log", "COM²", "CONIN$",
        ] {
            assert!(!good(name, true) && good(name, false), "{name}");
        }
    }
}
