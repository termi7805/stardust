use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

use anyhow::{Result, bail};
use stardust_core::{Attachment, MAX_ATTACHED_MB, MAX_ATTACHMENTS, Problem, is_deceptive};
use stardust_runtime::problem::Because;

use stardust_system::{files, private_dir};

const MAX_BYTES: u64 = (MAX_ATTACHED_MB as u64) << 20;
const MAX_NAME_BYTES: usize = 120;
const NEW: &str = "nuevo-";

static NEXT: AtomicU32 = AtomicU32::new(0);

#[derive(Debug, Default)]
pub struct Attached {
    files: Vec<Attachment>,
    folder: Option<PathBuf>,
}

impl Attached {
    pub fn kept(files: Vec<Attachment>) -> Self {
        Self { files, folder: None }
    }

    pub fn files(&self) -> &[Attachment] {
        &self.files
    }

    pub fn move_into(&mut self, session: &Path) -> Result<()> {
        let Some(folder) = &self.folder else { return Ok(()) };
        private_dir(session).because(Problem::CannotKeepAttachments)?;
        let place = (1u32..).map(|n| session.join(n.to_string())).find(|p| !p.exists());
        let place = place.expect("hay números de sobra");
        fs::rename(folder, &place).because(Problem::CannotKeepAttachments)?;
        for file in &mut self.files {
            if let Ok(name) = file.path.strip_prefix(folder) {
                file.path = place.join(name);
            }
        }
        self.folder = Some(place);
        Ok(())
    }

    pub fn keep(mut self) {
        self.folder = None;
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        if let Some(folder) = &self.folder {
            let _ = fs::remove_dir_all(folder);
        }
    }
}

pub fn check(files: &[PathBuf]) -> Result<()> {
    if files.len() > MAX_ATTACHMENTS {
        bail!(Problem::TooManyAttachments { max: MAX_ATTACHMENTS as u32 });
    }
    Ok(())
}

pub fn attach(chosen: &[PathBuf], project: Option<&Path>, folder: &Path) -> Result<Attached> {
    check(chosen)?;
    let mut attached = Attached::default();
    let project = project.and_then(|project| project.canonicalize().ok());
    for path in chosen {
        let name = name(path);
        let unreadable = || Problem::CannotAttach { name: name.clone() };
        let real = path.canonicalize().because(unreadable())?;
        let meta = fs::metadata(&real).because(unreadable())?;
        if !meta.is_file() {
            bail!(Problem::NotAFile { name });
        }
        let source = files::peek(&real, true).because(unreadable())?;
        let meta = source.metadata().because(unreadable())?;
        if !meta.is_file() {
            bail!(Problem::NotAFile { name });
        }
        let big = || Problem::AttachmentTooBig { name: name.clone(), max_mb: MAX_ATTACHED_MB };
        if meta.len() > MAX_BYTES {
            bail!(big());
        }
        if project.as_ref().is_some_and(|project| inside(&real, project)) {
            attached.files.push(Attachment { name, path: real, bytes: meta.len() });
            continue;
        }
        if attached.folder.is_none() {
            attached.folder = Some(new_folder(folder)?);
        }
        let own = attached.folder.as_ref().expect("se acaba de crear");
        let (target, mut copy) = create(own, &name)?;
        let bytes = io::copy(&mut source.take(MAX_BYTES + 1), &mut copy)
            .because(Problem::CannotKeepAttachments)?;
        if bytes > MAX_BYTES {
            bail!(big());
        }
        files::read_only(&copy).because(Problem::CannotKeepAttachments)?;
        attached.files.push(Attachment { name, path: target, bytes });
    }
    Ok(attached)
}

pub fn forget_new(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(NEW) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn inside(path: &Path, project: &Path) -> bool {
    let plain = |path: &Path| path.to_str().is_some_and(|p| !p.chars().any(is_odd));
    path.strip_prefix(project)
        .is_ok_and(|rest| plain(path) && rest.components().all(|part| part.as_os_str() != ".git"))
}

fn is_odd(c: char) -> bool {
    c.is_control() || is_deceptive(c)
}

fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name: String = name.chars().map(|c| if is_odd(c) || c == '/' { '_' } else { c }).collect();
    if name.len() <= MAX_NAME_BYTES {
        return if name.trim_matches('.').is_empty() { "adjunto".into() } else { name };
    }
    let dot = name.rfind('.').filter(|dot| name.len() - dot <= 16);
    let ending = &name[dot.unwrap_or(name.len())..];
    let end = name.floor_char_boundary(MAX_NAME_BYTES - ending.len());
    format!("{}{ending}", &name[..end])
}

fn new_folder(folder: &Path) -> Result<PathBuf> {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let new = folder.join(format!("{NEW}{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&new);
    private_dir(&new).because(Problem::CannotKeepAttachments)?;
    Ok(new)
}

fn create(folder: &Path, name: &str) -> Result<(PathBuf, File)> {
    for n in 1.. {
        let path = match n {
            1 => folder.join(name),
            n => folder.join(format!("{n}-{name}")),
        };
        let file = files::private_file(OpenOptions::new().write(true).create_new(true)).open(&path);
        match file {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            file => return Ok((path, file.because(Problem::CannotKeepAttachments)?)),
        }
    }
    unreachable!()
}

#[cfg(all(test, unix))]
mod tests {
    use stardust_runtime::problem::failure;
    use std::os::unix::{ffi::OsStrExt, fs::symlink, net::UnixListener};

    use super::*;

    #[test]
    fn files_are_copied_unless_the_project_has_them() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for folder in ["proyecto/.git", "a", "b"] {
            fs::create_dir_all(at(folder)).unwrap();
        }
        for file in ["proyecto/x.rs", "proyecto/.git/config", "a/foto.png", "b/foto.png"] {
            fs::write(at(file), file).unwrap();
        }
        symlink(at("a/foto.png"), at("proyecto/enlace.png")).unwrap();
        let only_utf8 = cfg!(target_os = "macos");
        let (raw, shown) = match only_utf8 {
            true => (&b"ra\nro.txt"[..], "ra_ro.txt"),
            false => (&b"ra\nro\xff.txt"[..], "ra_ro\u{fffd}.txt"),
        };
        let odd = dir.path().join(std::ffi::OsStr::from_bytes(raw));
        fs::write(&odd, "raro").unwrap();
        let files = [
            at("proyecto/x.rs"),
            at("a/foto.png"),
            at("b/foto.png"),
            at("proyecto/.git/config"),
            at("proyecto/enlace.png"),
            odd,
        ];
        let (store, session) = (at("adjuntos"), at("adjuntos/7"));
        let mut attached = attach(&files, Some(&at("proyecto")), &store).unwrap();
        attached.move_into(&session).unwrap();
        let listed: Vec<_> = attached
            .files()
            .iter()
            .map(|f| (f.name.clone(), f.path.clone(), fs::read_to_string(&f.path).unwrap()))
            .collect();
        let real = at("proyecto/x.rs").canonicalize().unwrap();
        let copy = |shown: &str, name: &str, text: &str| {
            (shown.to_owned(), session.join("1").join(name), text.to_owned())
        };
        assert_eq!(
            listed,
            [
                ("x.rs".to_owned(), real, "proyecto/x.rs".to_owned()),
                copy("foto.png", "foto.png", "a/foto.png"),
                copy("foto.png", "2-foto.png", "b/foto.png"),
                copy("config", "config", "proyecto/.git/config"),
                copy("enlace.png", "enlace.png", "a/foto.png"),
                copy(shown, shown, "raro"),
            ]
        );
        attached.keep();
        assert_eq!(fs::read_dir(session.join("1")).unwrap().count(), 5);

        let mut again = attach(&files[1..2], None, &store).unwrap();
        again.move_into(&session).unwrap();
        assert!(session.join("2/foto.png").exists());
        drop(again);
        assert!(!session.join("2").exists() && session.join("1").exists());
    }

    #[test]
    fn only_plain_files_of_a_sane_size_are_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("carpeta")).unwrap();
        let _socket = UnixListener::bind(at("tubo")).unwrap();
        File::create(at("enorme")).unwrap().set_len(MAX_BYTES + 1).unwrap();
        fs::write(at("bien"), "bien").unwrap();
        let store = at("adjuntos");
        let refused = |name: &str, problem: Problem| {
            let error = failure(attach(&[at("bien"), at(name)], None, &store).unwrap_err());
            assert!(error.has(|p| *p == problem), "{error:?}");
        };
        for name in ["carpeta", "tubo"] {
            refused(name, Problem::NotAFile { name: name.into() });
        }
        refused("nada", Problem::CannotAttach { name: "nada".into() });
        let max_mb = MAX_ATTACHED_MB;
        refused("enorme", Problem::AttachmentTooBig { name: "enorme".into(), max_mb });
        assert_eq!(fs::read_dir(&store).unwrap().count(), 0);
        let many = vec![at("bien"); MAX_ATTACHMENTS + 1];
        assert!(attach(&many, None, &store).is_err());

        let left = attach(&[at("bien")], None, &store).unwrap();
        std::mem::forget(left);
        fs::create_dir(store.join("7")).unwrap();
        forget_new(&store);
        assert_eq!(fs::read_dir(&store).unwrap().count(), 1);
    }

    #[test]
    fn long_names_keep_their_ending() {
        let long = name(Path::new(&format!("/x/{}.png", "ñ".repeat(200))));
        assert!(long.len() <= MAX_NAME_BYTES && long.ends_with("ñ.png"));
        assert_eq!(name(Path::new("/")), "adjunto");
    }
}
