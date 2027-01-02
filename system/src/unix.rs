use std::{
    fs, io,
    os::unix::{
        fs::{
            DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt, fchown,
            symlink,
        },
        net::{UnixListener, UnixStream},
    },
    path::Path,
};

use nix::{fcntl::OFlag, unistd::geteuid};
use rustix::{
    fs::{CWD, RenameFlags, renameat_with},
    io::Errno,
};
use stardust_core::{Failure, Problem};

use crate::{failed, link::Refusal, os::peer};

pub type Stream = UnixStream;

pub fn private_dir(path: &Path) -> Result<(), Failure> {
    let cannot = |e| failed(e, Problem::CannotCreate { path: path.into() });
    private_folder(path).map_err(cannot)?;
    let meta = fs::symlink_metadata(path).map_err(cannot)?;
    if !meta.is_dir() {
        return Err(Problem::NotADirectory { path: path.into() }.into());
    }
    if !own(&meta) {
        return Err(Problem::ForeignOwner { path: path.into() }.into());
    }
    if meta.mode() & 0o777 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(cannot)?;
    }
    Ok(())
}

pub fn check_base(path: &Path) -> Result<(), Failure> {
    let missing = |e| failed(e, Problem::MissingPath { path: path.into() });
    let meta = fs::metadata(path).map_err(missing)?;
    match meta.is_dir() && own(&meta) && meta.mode() & 0o022 == 0 {
        true => Ok(()),
        false => Err(Problem::OpenToOthers { path: path.into() }.into()),
    }
}

pub fn is_socket(meta: &fs::Metadata) -> bool {
    meta.file_type().is_socket()
}

pub fn connect(socket: &Path) -> Result<Stream, Refusal> {
    let folder = socket.parent().unwrap_or(Path::new("/"));
    let meta = fs::symlink_metadata(folder)?;
    if !meta.is_dir() || !own(&meta) || meta.mode() & 0o077 != 0 {
        return Err(Problem::NotPrivate { path: folder.into() }.into());
    }
    let meta = fs::symlink_metadata(socket)?;
    if !is_socket(&meta) {
        return Err(Problem::NotASocket { path: socket.into() }.into());
    }
    let stream = UnixStream::connect(socket)?;
    match own(&meta) && is_own(&stream) {
        true => Ok(stream),
        false => Err(Problem::ForeignOwner { path: socket.into() }.into()),
    }
}

pub struct Door(UnixListener);

impl Door {
    pub fn open(socket: &Path) -> io::Result<Self> {
        let listener = UnixListener::bind(socket)?;
        fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
        Ok(Self(listener))
    }

    pub fn accept(&self) -> io::Result<Stream> {
        loop {
            let (stream, _) = self.0.accept()?;
            if is_own(&stream) {
                return Ok(stream);
            }
        }
    }
}

#[cfg(feature = "tokio")]
pub mod waiting {
    use tokio::net::{UnixListener, UnixStream, unix};

    use super::*;

    pub type Stream = UnixStream;
    pub type ReadHalf = unix::OwnedReadHalf;
    pub type WriteHalf = unix::OwnedWriteHalf;

    pub struct Door(UnixListener);

    pub fn waiting(stream: super::Stream) -> io::Result<Stream> {
        stream.set_nonblocking(true)?;
        Stream::from_std(stream)
    }

    impl Door {
        pub fn new(door: super::Door) -> io::Result<Self> {
            door.0.set_nonblocking(true)?;
            Ok(Self(UnixListener::from_std(door.0)?))
        }

        pub async fn accept(&mut self) -> io::Result<Stream> {
            loop {
                let (stream, _) = self.0.accept().await?;
                if is_own(&stream) {
                    return Ok(stream);
                }
            }
        }
    }
}

fn own(meta: &fs::Metadata) -> bool {
    meta.uid() == geteuid().as_raw()
}

fn is_own(stream: &impl std::os::fd::AsFd) -> bool {
    peer(stream).is_ok_and(|uid| uid == geteuid().as_raw())
}

pub fn private_file(options: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    options.mode(0o600)
}

pub fn stamp(meta: &fs::Metadata) -> [i64; 7] {
    let (id, len) = ([meta.dev() as i64, meta.ino() as i64], meta.len() as i64);
    [id[0], id[1], len, meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec()]
}

pub fn private_folder(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

pub fn new_private_folder(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)
}

pub fn is_private(meta: &fs::Metadata) -> bool {
    meta.is_dir() && meta.mode() & 0o077 == 0
}

pub fn read_only(file: &fs::File) -> io::Result<()> {
    file.set_permissions(fs::Permissions::from_mode(0o400))
}

pub fn keep(file: &fs::File, like: &fs::Metadata) -> io::Result<()> {
    let own = file.metadata()?;
    if (own.uid(), own.gid()) != (like.uid(), like.gid()) {
        fchown(file, Some(like.uid()), Some(like.gid()))?;
    }
    file.set_permissions(like.permissions())
}

pub fn peek(path: &Path, links: bool) -> io::Result<fs::File> {
    let mut flags = OFlag::O_NONBLOCK | OFlag::O_NOCTTY;
    flags.set(OFlag::O_NOFOLLOW, !links);
    fs::OpenOptions::new().read(true).custom_flags(flags.bits()).open(path)
}

pub fn place(meta: &fs::Metadata) -> [u64; 2] {
    [meta.dev(), meta.ino()]
}

pub fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    symlink(fs::read_link(from)?, to)
}

pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => rename_by_hand(from, to),
        renamed => Ok(renamed?),
    }
}

fn rename_by_hand(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(from)?.is_dir() {
        fs::create_dir(to)?;
        return fs::rename(from, to).inspect_err(|_| {
            let _ = fs::remove_dir(to);
        });
    }
    fs::File::create_new(to)?;
    fs::rename(from, to).inspect_err(|_| {
        let _ = fs::remove_file(to);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_without_exclusive_renames_does_not_lose_anything_either() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for name in ["a", "b"] {
            fs::write(at(name), name).unwrap();
            fs::create_dir(at(&format!("carpeta {name}"))).unwrap();
        }
        fs::write(at("carpeta a/x"), "x").unwrap();
        assert!(rename_by_hand(&at("a"), &at("b")).is_err());
        assert!(rename_by_hand(&at("carpeta a"), &at("carpeta b")).is_err());
        assert!(rename_by_hand(&at("carpeta a"), &at("carpeta a/dentro")).is_err());
        assert!(!at("carpeta a/dentro").exists());
        assert_eq!(fs::read_to_string(at("b")).unwrap(), "b");
        rename_by_hand(&at("a"), &at("c")).unwrap();
        rename_by_hand(&at("carpeta a"), &at("carpeta c")).unwrap();
        assert_eq!(fs::read_to_string(at("c")).unwrap(), "a");
        assert!(at("carpeta c/x").exists() && !at("a").exists() && !at("carpeta a").exists());
    }
}
