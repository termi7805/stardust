use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, ErrorKind, Write},
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::MetadataExt,
    },
    path::{Path, PathBuf},
};

use jiff::Zoned;
use rustix::process::geteuid;

use crate::files::{Found, new_private_folder, private_folder, rename_new};

const STICKY: u32 = 0o1000;
const NAME_BYTES: usize = 200;

pub fn send(folder: &Found, name: &OsStr) -> io::Result<()> {
    let home = crate::home().map_err(|_| ErrorKind::Unsupported)?;
    throw(folder, name, &crate::xdg("XDG_DATA_HOME", &home, ".local/share").join("Trash"))
}

fn throw(folder: &Found, name: &OsStr, home: &Path) -> io::Result<()> {
    let from = folder.at().join(name);
    fs::symlink_metadata(&from)?;
    let (device, whole) = (folder.metadata()?.dev(), folder.real.join(name));
    let here = |path: &Path| fs::symlink_metadata(path).is_ok_and(|meta| meta.dev() == device);
    if private_folder(home).is_ok() && here(home) {
        return keep(&from, home, &whole);
    }
    let top = folder.real.ancestors().take_while(|path| here(path)).last();
    let top = top.ok_or(ErrorKind::Unsupported)?;
    keep(&from, &bin_of(top)?, whole.strip_prefix(top).unwrap_or(&whole))
}

fn bin_of(top: &Path) -> io::Result<PathBuf> {
    let me = geteuid().as_raw();
    let shared = top.join(".Trash");
    let sticky = |meta: fs::Metadata| meta.is_dir() && meta.mode() & STICKY != 0;
    let shared =
        fs::symlink_metadata(&shared).is_ok_and(sticky).then(|| shared.join(me.to_string()));
    let mine = |bin: &PathBuf| {
        let _ = new_private_folder(bin);
        fs::symlink_metadata(bin).is_ok_and(|meta| meta.is_dir() && meta.uid() == me)
    };
    let bins = shared.into_iter().chain([top.join(format!(".Trash-{me}"))]);
    Ok(bins.into_iter().find(mine).ok_or(ErrorKind::Unsupported)?)
}

fn keep(from: &Path, bin: &Path, origin: &Path) -> io::Result<()> {
    let (files, notes) = (bin.join("files"), bin.join("info"));
    private_folder(&files)?;
    private_folder(&notes)?;
    let date = Zoned::now().strftime("%Y-%m-%dT%H:%M:%S").to_string();
    let note = format!("[Trash Info]\nPath={}\nDeletionDate={date}\n", escaped(origin));
    for n in 1_u64.. {
        let name = named(origin.file_name().unwrap_or_default(), n);
        let mut told = name.clone();
        told.push(".trashinfo");
        let told = notes.join(told);
        let mut file = match File::create_new(&told) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            file => file?,
        };
        let moved = file
            .write_all(note.as_bytes())
            .and_then(|()| file.sync_all())
            .and_then(|()| rename_new(from, &files.join(name)));
        let Err(error) = moved else { return Ok(()) };
        fs::remove_file(&told)?;
        match error.kind() {
            ErrorKind::AlreadyExists => {}
            ErrorKind::CrossesDevices => return Err(ErrorKind::Unsupported.into()),
            _ => return Err(error),
        }
    }
    unreachable!()
}

fn named(name: &OsStr, n: u64) -> OsString {
    let bytes = name.as_bytes();
    let mut name = OsString::from_vec(bytes[..bytes.len().min(NAME_BYTES)].to_vec());
    if n > 1 {
        name.push(format!(".{n}"));
    }
    name
}

fn escaped(path: &Path) -> String {
    let escape = |byte: &u8| match byte {
        b'/' | b'-' | b'_' | b'.' | b'~' => char::from(*byte).to_string(),
        byte if byte.is_ascii_alphanumeric() => char::from(*byte).to_string(),
        byte => format!("%{byte:02X}"),
    };
    path.as_os_str().as_bytes().iter().map(escape).collect()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;
    use crate::files::open;

    fn note(bin: &Path, name: &str) -> String {
        fs::read_to_string(bin.join("info").join(name)).unwrap()
    }

    #[test]
    fn what_is_thrown_can_be_brought_back() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let (work, bin) = (real.join("mi obra"), real.join("datos/Trash"));
        fs::create_dir_all(work.join("carpeta/dentro")).unwrap();
        let throw = |name: &str| throw(&open(&work).unwrap(), name.as_ref(), &bin);
        for text in ["uno", "dos"] {
            fs::write(work.join("año.txt"), text).unwrap();
            throw("año.txt").unwrap();
        }
        assert_eq!(fs::read_to_string(bin.join("files/año.txt")).unwrap(), "uno");
        assert_eq!(fs::read_to_string(bin.join("files/año.txt.2")).unwrap(), "dos");
        let told = note(&bin, "año.txt.2.trashinfo");
        let path = format!("{}/a%C3%B1o.txt", escaped(&work));
        assert!(path.contains("mi%20obra"));
        assert!(told.starts_with(&format!("[Trash Info]\nPath={path}\nDeletionDate=2")), "{told}");
        throw("carpeta").unwrap();
        assert!(bin.join("files/carpeta/dentro").is_dir());
        assert_eq!(throw("carpeta").unwrap_err().kind(), ErrorKind::NotFound);
        let long = "x".repeat(255);
        fs::write(work.join(&long), "").unwrap();
        throw(&long).unwrap();
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
        assert_eq!(fs::read_dir(bin.join("info")).unwrap().count(), 4);
    }

    #[test]
    fn a_thrown_link_leaves_what_it_points_to() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("obra")).unwrap();
        fs::create_dir(at("suyo")).unwrap();
        fs::write(at("suyo/a"), "x").unwrap();
        symlink(at("suyo"), at("obra/enlace")).unwrap();
        throw(&open(&at("obra")).unwrap(), "enlace".as_ref(), &at("Trash")).unwrap();
        assert!(at("Trash/files/enlace").is_symlink() && at("suyo/a").exists());
    }

    #[test]
    fn a_bin_that_is_not_ours_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let me = geteuid().as_raw();
        let own = at(&format!(".Trash-{me}"));
        fs::create_dir(at("Trash")).unwrap();
        symlink(at("Trash"), &own).unwrap();
        assert_eq!(bin_of(dir.path()).unwrap_err().kind(), ErrorKind::Unsupported);
        fs::remove_file(&own).unwrap();
        fs::create_dir(at(".Trash")).unwrap();
        assert_eq!(bin_of(dir.path()).unwrap(), own, "sin su bit no vale");
        fs::set_permissions(at(".Trash"), fs::Permissions::from_mode(0o1777)).unwrap();
        assert_eq!(bin_of(dir.path()).unwrap(), at(".Trash").join(me.to_string()));
        fs::write(at("a b"), "x").unwrap();
        keep(&at("a b"), &own, Path::new("a b")).unwrap();
        assert!(note(&own, "a b.trashinfo").contains("\nPath=a%20b\n"));
    }

    #[test]
    fn a_folder_that_holds_the_bin_stays() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("casa")).unwrap();
        let bin = at("casa/datos/Trash");
        assert!(throw(&open(dir.path()).unwrap(), "casa".as_ref(), &bin).is_err());
        let left = |name: &str| fs::read_dir(bin.join(name)).unwrap().count();
        assert_eq!((left("files"), left("info")), (0, 0));
    }
}
