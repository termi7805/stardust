#[cfg_attr(target_os = "linux", path = "files/linux.rs")]
#[cfg_attr(not(target_os = "linux"), path = "files/other.rs")]
mod found;

use std::{
    fs, io,
    path::{Path, PathBuf},
    process,
    time::SystemTime,
};

pub use crate::shared::{
    copy_link, is_private, keep, new_private_folder, peek, place, private_file, private_folder,
    read_only, stamp,
};
pub use found::{Found, inside, open, real};

pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    match crate::shared::rename_new(from, to) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && is_same(from, to) => recase(from, to),
        renamed => renamed,
    }
}

fn is_same(from: &Path, to: &Path) -> bool {
    let name = |path: &Path| path.file_name().map(|name| name.to_string_lossy().to_lowercase());
    let found = |path: &Path| fs::symlink_metadata(path).ok().map(|meta| place(&meta));
    from != to && name(from) == name(to) && found(from).is_some() && found(from) == found(to)
}

fn recase(from: &Path, to: &Path) -> io::Result<()> {
    let aside = aside(from);
    crate::shared::rename_new(from, &aside)?;
    crate::shared::rename_new(&aside, to).inspect_err(|_| {
        let _ = crate::shared::rename_new(&aside, from);
    })
}

fn aside(path: &Path) -> PathBuf {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    path.with_file_name(format!(".stardust-{}-{}", process::id(), now.as_nanos()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rename_never_takes_the_place_of_another() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let exists = |from: &str, to: &str| {
            let error = rename_new(&at(from), &at(to)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{from} {to}");
        };
        fs::write(at("a"), "a").unwrap();
        fs::write(at("b"), "b").unwrap();
        fs::create_dir(at("vacía")).unwrap();
        fs::create_dir(at("otra")).unwrap();
        exists("a", "b");
        exists("a", "vacía");
        exists("otra", "vacía");
        rename_new(&at("a"), &at("vacía/a")).unwrap();
        rename_new(&at("vacía"), &at("c")).unwrap();
        assert_eq!(fs::read_to_string(at("c/a")).unwrap(), "a");
        assert_eq!(fs::read_to_string(at("b")).unwrap(), "b");
        let missing = rename_new(&at("nada"), &at("d")).unwrap_err();
        assert_eq!((missing.kind(), at("d").exists()), (io::ErrorKind::NotFound, false));
    }

    #[test]
    fn a_name_changes_its_case() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::write(at("leeme"), "x").unwrap();
        rename_new(&at("leeme"), &at("Leeme")).unwrap();
        recase(&at("Leeme"), &at("LEEME")).unwrap();
        let names = || fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name());
        assert_eq!(names().collect::<Vec<_>>(), ["LEEME"]);
        fs::write(at("otro"), "y").unwrap();
        assert!(recase(&at("LEEME"), &at("otro")).is_err());
        assert_eq!(fs::read_to_string(at("LEEME")).unwrap(), "x", "vuelve a su sitio");
        assert_eq!(names().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn two_names_of_one_file_are_not_mixed_up() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::write(at("a"), "x").unwrap();
        fs::hard_link(at("a"), at("b")).unwrap();
        assert!(!is_same(&at("a"), &at("b")));
        assert!(rename_new(&at("a"), &at("b")).is_err());
        assert!(at("a").exists() && at("b").exists());
    }
}
