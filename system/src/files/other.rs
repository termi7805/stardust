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
    Ok(real.to_str().and_then(plain).unwrap_or(real))
}

fn plain(path: &str) -> Option<PathBuf> {
    let short = path.strip_prefix(r"\\?\")?;
    if let Some(share) = short.strip_prefix(r"UNC\") {
        return Some(format!(r"\\{share}").into());
    }
    (short.as_bytes().get(1) == Some(&b':')).then(|| short.into())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_real_path_is_written_as_the_other_programs_understand_it() {
        let whole = |path| plain(path).map(|path| path.into_os_string().into_string().unwrap());
        assert_eq!(whole(r"\\?\C:\a b\c").unwrap(), r"C:\a b\c");
        assert_eq!(whole(r"\\?\UNC\wsl.localhost\x\y").unwrap(), r"\\wsl.localhost\x\y");
        assert_eq!(whole(r"\\?\Volume{1}\a"), None);
        assert_eq!(whole("/a/b"), None);
        let dir = tempfile::tempdir().unwrap();
        assert!(!real(dir.path()).unwrap().to_str().unwrap().starts_with(r"\\?\"));
    }
}
