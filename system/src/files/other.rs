use std::{
    fs::{self, File, Metadata, ReadDir},
    io,
    path::{Path, PathBuf},
};

pub struct Found {
    pub real: PathBuf,
}

pub fn real(path: &Path) -> io::Result<PathBuf> {
    let real = path.canonicalize()?;
    let short = real.to_str().and_then(|path| path.strip_prefix(r"\\?\"));
    let drive = short.filter(|path| path.as_bytes().get(1) == Some(&b':'));
    Ok(drive.map(PathBuf::from).unwrap_or(real))
}

pub fn open(path: &Path) -> io::Result<Found> {
    Ok(Found { real: real(path)? })
}

pub fn inside(root: &Path, path: &Path) -> io::Result<Found> {
    let found = open(&root.join(path))?;
    match found.real.starts_with(real(root)?) {
        true => Ok(found),
        false => Err(io::ErrorKind::PermissionDenied.into()),
    }
}

impl Found {
    pub fn at(&self) -> PathBuf {
        self.real.clone()
    }

    pub fn metadata(&self) -> io::Result<Metadata> {
        fs::metadata(&self.real)
    }

    pub fn file(&self) -> io::Result<File> {
        File::open(&self.real)
    }

    pub fn entries(&self) -> io::Result<ReadDir> {
        fs::read_dir(&self.real)
    }
}
