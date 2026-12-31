use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use stardust_core::{Backend, Problem};

use crate::{
    launch,
    text::{LINE_CHARS, Live, clean, live, short_path},
};

mod antigravity;
mod claude;
mod codex;
mod hooks;
mod opencode;
mod splice;

const MAX_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Watching {
    Off,
    On,
    Stale,
}

pub trait Place: Sync {
    fn backend(&self) -> Backend;
    fn starts(&self) -> &'static str;
    fn path(&self) -> Result<PathBuf, Problem>;
    fn read(&self, text: Option<&str>, program: &Path) -> Result<Watching, Live>;
    fn note(&self) -> Option<Live>;
    fn warnings(&self, path: &Path, text: Option<&str>) -> Vec<Live>;
    fn added(&self, text: Option<&str>, program: &Path) -> Vec<String>;
    fn whole(&self) -> bool {
        false
    }
    fn turned(&self, text: Option<&str>, program: &Path, on: bool) -> Result<Option<String>, Live>;
}

pub const PLACES: [&dyn Place; 4] =
    [&claude::HOOKS, &codex::HOOKS, &antigravity::Antigravity, &opencode::Opencode];

#[derive(Clone)]
pub struct Found {
    place: &'static dyn Place,
    path: PathBuf,
    program: PathBuf,
    before: Option<String>,
    pub watching: Watching,
    pub warnings: Vec<Live>,
}

pub fn find(place: &'static dyn Place) -> Result<Found, Live> {
    let agent = place.backend().label();
    let path = place.path().map_err(|e| live!(watching.unread, agent = agent, error = e))?;
    Found::read(place, path, launch::beside("stardust")?)
}

impl Found {
    fn read(place: &'static dyn Place, path: PathBuf, program: PathBuf) -> Result<Self, Live> {
        let agent = place.backend().label();
        let before = read(&path).map_err(|e| live!(watching.unread, agent = agent, error = e))?;
        let watching = place.read(before.as_deref(), &program)?;
        let warnings = place.warnings(&path, before.as_deref());
        Ok(Self { place, path, program, before, watching, warnings })
    }

    pub fn agent(&self) -> Backend {
        self.place.backend()
    }

    pub fn shown_path(&self) -> String {
        shown(&self.path)
    }

    pub fn note(&self) -> Option<Live> {
        self.place.note()
    }

    pub fn whole(&self) -> bool {
        self.place.whole()
    }

    pub fn added(&self) -> Vec<String> {
        self.place.added(self.before.as_deref(), &self.program)
    }

    pub fn turn(&self, on: bool) -> Result<(), Live> {
        let text = self.place.turned(self.before.as_deref(), &self.program, on)?;
        match text {
            _ if self.before == text || (!on && self.before.is_none()) => Ok(()),
            Some(text) => self.write(&text),
            None => self.remove(),
        }
    }

    fn remove(&self) -> Result<(), Live> {
        let agent = self.place.backend().label();
        let failed = |e: io::Error| live!(watching.unwritten, agent = agent, error = e);
        if read(&self.path).map_err(failed)? != self.before {
            return Err(live!(watching.changed, agent = agent));
        }
        fs::remove_file(&self.path).map_err(failed)
    }

    fn write(&self, text: &str) -> Result<(), Live> {
        let agent = self.place.backend().label();
        let failed = |e: io::Error| live!(watching.unwritten, agent = agent, error = e);
        let real = match fs::canonicalize(&self.path) {
            Ok(real) => real,
            Err(e) if e.kind() == io::ErrorKind::NotFound && !self.path.is_symlink() => {
                self.path.clone()
            }
            Err(e) => return Err(failed(e)),
        };
        let folder = real.parent().expect("la ruta tiene carpeta");
        fs::create_dir_all(folder).map_err(failed)?;
        let new = tempfile::Builder::new().prefix(".stardust-").tempfile_in(folder);
        let new = new.map_err(failed)?;
        fs::write(new.path(), text).map_err(failed)?;
        if let Ok(meta) = fs::metadata(&real) {
            if meta.permissions().readonly() {
                return Err(failed(io::ErrorKind::PermissionDenied.into()));
            }
            fs::set_permissions(new.path(), meta.permissions()).map_err(failed)?;
        }
        new.as_file().sync_all().map_err(failed)?;
        if read(&self.path).map_err(failed)? != self.before {
            return Err(live!(watching.changed, agent = agent));
        }
        new.persist(&real).map_err(|e| failed(e.error))?;
        Ok(())
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut text = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut text)?;
    match text.len() as u64 > MAX_BYTES {
        true => Err(io::ErrorKind::FileTooLarge.into()),
        false => Ok(Some(text)),
    }
}

fn or_empty(text: Option<&str>) -> &str {
    text.filter(|text| !text.trim().is_empty()).unwrap_or("{}\n")
}

fn folder(variable: &str, usual: &str) -> Result<PathBuf, Problem> {
    match env::var_os(variable).filter(|folder| !folder.is_empty()) {
        Some(folder) => Ok(folder.into()),
        None => Ok(stardust_system::home()?.join(usual)),
    }
}

fn shown(path: &Path) -> String {
    clean(&short_path(path), LINE_CHARS)
}
