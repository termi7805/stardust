use std::{
    fs::{self, File, Metadata, OpenOptions, ReadDir},
    io,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
};

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};

pub struct Found {
    held: File,
    pub real: PathBuf,
}

pub fn real(path: &Path) -> io::Result<PathBuf> {
    path.canonicalize()
}

pub fn open(path: &Path) -> io::Result<Found> {
    let held = OpenOptions::new().read(true).custom_flags(OFlags::PATH.bits() as i32).open(path)?;
    found(held)
}

pub fn inside(root: &Path, path: &Path) -> io::Result<Found> {
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    let root = openat2(CWD, root, flags, Mode::empty(), ResolveFlags::empty())?;
    let inside = ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS;
    found(File::from(openat2(root, path, flags, Mode::empty(), inside)?))
}

fn found(held: File) -> io::Result<Found> {
    let real = fs::read_link(handle(&held))?;
    Ok(Found { held, real })
}

impl Found {
    pub fn at(&self) -> PathBuf {
        handle(&self.held)
    }

    pub fn metadata(&self) -> io::Result<Metadata> {
        self.held.metadata()
    }

    pub fn file(&self) -> io::Result<File> {
        File::open(handle(&self.held))
    }

    pub fn entries(&self) -> io::Result<ReadDir> {
        fs::read_dir(handle(&self.held))
    }
}

fn handle(file: &File) -> PathBuf {
    format!("/proc/self/fd/{}", file.as_raw_fd()).into()
}
