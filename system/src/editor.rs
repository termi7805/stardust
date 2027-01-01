mod catalog;
mod passing;
#[cfg(all(test, unix))]
mod tests;

use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use catalog::{EDITORS, Editor, TERMINALS};

use crate::{
    files, home,
    process::{detach, is_program},
};

const LOOK_EVERY: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Os {
    Linux,
    Mac,
    Windows,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Known(String),
    Own { program: String, args: Vec<String> },
}

#[derive(Clone, Copy, Debug)]
pub struct Spot<'a> {
    pub path: &'a Path,
    pub folder: bool,
    pub line: Option<usize>,
}

#[derive(Debug)]
pub enum Trouble {
    Gone { editor: Option<&'static str> },
    Missing { program: String },
    Relative,
    Script { program: PathBuf },
    Fenced { program: PathBuf },
    OnlyFiles { editor: &'static str },
    BadName,
    NotStarted { program: PathBuf, error: io::Error },
    Closed { status: ExitStatus },
}

pub struct Search {
    os: Os,
    path: Vec<PathBuf>,
    usual: Vec<PathBuf>,
    bases: Vec<(&'static str, PathBuf)>,
    home: Option<PathBuf>,
    fences: Vec<PathBuf>,
    distro: Option<String>,
}

struct Program {
    path: PathBuf,
    before: Vec<OsString>,
}

pub fn name_of(id: &str) -> Option<&'static str> {
    EDITORS.iter().find(|editor| editor.id == id).map(|editor| editor.name)
}

impl Search {
    pub fn here(fences: Vec<PathBuf>) -> Self {
        let os = match () {
            () if cfg!(windows) => Os::Windows,
            () if cfg!(target_os = "macos") => Os::Mac,
            () => Os::Linux,
        };
        let distro = env::var("WSL_DISTRO_NAME").ok().filter(|_| os == Os::Linux);
        let path = env::var_os("PATH").unwrap_or_default();
        let path = env::split_paths(&path).collect();
        let variable = |name: &str| env::var_os(name).map(PathBuf::from);
        let mut windows: Vec<_> = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
            .into_iter()
            .filter_map(|name| Some(("{files}", variable(name)?)))
            .collect();
        windows.extend(variable("LOCALAPPDATA").map(|local| ("{local}", local)));
        let windows = if os == Os::Windows { windows } else { vec![] };
        Self::new(os, path, home().ok(), windows, fences, distro)
    }

    fn new(
        os: Os,
        path: Vec<PathBuf>,
        home: Option<PathBuf>,
        windows: Vec<(&'static str, PathBuf)>,
        fences: Vec<PathBuf>,
        distro: Option<String>,
    ) -> Self {
        let mut bases = windows;
        if distro.is_some() {
            bases.extend(passing::windows_folders(&path));
        }
        bases.push(("", "/".into()));
        bases.push(("{apps}", "/Applications".into()));
        bases.extend(home.iter().map(|home| ("~", home.clone())));
        bases.extend(home.iter().map(|home| ("{apps}", home.join("Applications"))));
        let homes = home.iter().cloned().chain(home.iter().filter_map(|h| files::real(h).ok()));
        let homes: Vec<_> = homes.collect();
        let real = fences.iter().filter_map(|fence| files::real(fence).ok()).collect::<Vec<_>>();
        let mut fences = [fences, real].concat();
        fences.retain(|fence| !homes.iter().any(|home| home.starts_with(fence)));
        let path = path.into_iter().filter(|folder| folder.is_absolute());
        let path = path.filter(|folder| !fenced(&fences, folder)).collect();
        let mut this = Self { os, path, usual: vec![], bases, home, fences, distro };
        let usual: &[&str] = match os {
            Os::Linux => catalog::LINUX_FOLDERS,
            Os::Mac => catalog::MAC_FOLDERS,
            Os::Windows => &[],
        };
        this.usual = usual.iter().flat_map(|pattern| this.expand(pattern)).collect();
        this
    }

    pub fn installed(&self) -> Vec<(&'static str, &'static str)> {
        let found = EDITORS.iter().filter(|editor| self.find(editor, OsStr::new("")).is_some());
        found.map(|editor| (editor.id, editor.name)).collect()
    }

    pub fn command(&self, choice: &Choice, spot: &Spot) -> Result<Command, Trouble> {
        let (program, args) = match choice {
            Choice::Known(id) => {
                let editor = EDITORS.iter().find(|editor| editor.id == id);
                let gone = || Trouble::Gone { editor: editor.map(|editor| editor.name) };
                let editor = editor.ok_or_else(gone)?;
                if spot.folder && !editor.way.opens_folders() {
                    return Err(Trouble::OnlyFiles { editor: editor.name });
                }
                let found = self.find(editor, spot.path.as_os_str()).ok_or_else(gone)?;
                let mut args = found.before;
                args.extend(self.passed(&found.path, editor.way, spot)?);
                (found.path, args)
            }
            Choice::Own { program, args } => {
                let program = self.program(program)?;
                let path = self.told(&program, spot.path)?;
                (program, passing::filled(args, &path, spot.line.filter(|_| !spot.folder)))
            }
        };
        let mut command = Command::new(program);
        command.args(args).stdin(Stdio::null()).stdout(Stdio::null());
        if let Ok(path) = env::join_paths(&self.path) {
            command.env("PATH", path);
        }
        let apart = self.home.clone().filter(|home| home.is_dir()).unwrap_or_else(env::temp_dir);
        command.current_dir(apart);
        Ok(command)
    }

    pub fn program(&self, name: &str) -> Result<PathBuf, Trouble> {
        let name = name.trim();
        let missing = || Trouble::Missing { program: name.into() };
        let at_home = name.strip_prefix("~/").or_else(|| name.strip_prefix(r"~\"));
        let whole = match (at_home, &self.home) {
            (Some(rest), Some(home)) => home.join(rest),
            _ => name.into(),
        };
        let runs_scripts = self.os == Os::Windows || self.distro.is_some();
        if runs_scripts && is_script(&whole) {
            return Err(Trouble::Script { program: whole });
        }
        if whole.is_absolute() {
            let program = self.runnable(whole);
            return match fs::metadata(&program) {
                Ok(meta) if !is_program(&meta) => Err(missing()),
                Ok(_) if self.is_fenced(&program) => Err(Trouble::Fenced { program }),
                Ok(_) => Ok(program),
                Err(_) => Err(missing()),
            };
        }
        if name.is_empty() || name.contains('/') || self.os == Os::Windows && name.contains('\\') {
            return Err(if name.is_empty() { missing() } else { Trouble::Relative });
        }
        if let Some(program) = self.on_path(name).next() {
            return Ok(program);
        }
        let mut scripts = self
            .folders()
            .flat_map(|folder| [".cmd", ".bat"].map(|kind| folder.join(format!("{name}{kind}"))));
        match scripts.find(|script| runs_scripts && script.is_file()) {
            Some(program) => Err(Trouble::Script { program }),
            None => Err(missing()),
        }
    }

    fn runnable(&self, program: PathBuf) -> PathBuf {
        let kind = program.extension().map(OsStr::to_ascii_lowercase);
        let whole = kind.is_some_and(|kind| kind == "exe" || kind == "com");
        if self.os != Os::Windows || whole {
            return program;
        }
        let mut named = program.into_os_string();
        named.push(".exe");
        named.into()
    }

    fn folders(&self) -> impl Iterator<Item = &PathBuf> {
        self.path.iter().chain(&self.usual)
    }

    fn on_path(&self, name: &str) -> impl Iterator<Item = PathBuf> {
        let all = self.folders().map(move |folder| self.runnable(folder.join(name)));
        all.filter(|program| self.allows(program))
    }

    fn is_fenced(&self, program: &Path) -> bool {
        let real = files::real(program).ok();
        fenced(&self.fences, program) || real.is_some_and(|real| fenced(&self.fences, &real))
    }

    fn allows(&self, program: &Path) -> bool {
        fs::metadata(program).is_ok_and(|meta| is_program(&meta)) && !self.is_fenced(program)
    }

    fn find(&self, editor: &Editor, spot: &OsStr) -> Option<Program> {
        let own = |path| Program { path, before: vec![] };
        if editor.terminal {
            return self.in_terminal(self.command_of(editor)?, spot);
        }
        let first = |patterns: &[&str]| {
            let mut all = patterns.iter().flat_map(|pattern| self.expand(pattern));
            all.find(|program| self.allows(program))
        };
        match self.os {
            Os::Linux => {
                let found = self.command_of(editor).or_else(|| first(editor.linux));
                let windows = || self.distro.as_ref().and_then(|_| self.windows_one(editor));
                found.or_else(windows).map(own)
            }
            Os::Windows => self.windows_one(editor).map(own),
            Os::Mac => {
                let found = self.command_of(editor).or_else(|| first(editor.mac));
                found.map(own).or_else(|| {
                    let mut apps = editor.mac.iter().filter(|pattern| pattern.ends_with(".app"));
                    let app = apps.find_map(|pattern| {
                        let mut all = self.expand(pattern).into_iter();
                        all.find(|app| app.is_dir() && !self.is_fenced(app))
                    })?;
                    let before = vec!["-na".into(), app.into(), "--args".into()];
                    Some(Program { path: "/usr/bin/open".into(), before })
                })
            }
        }
    }

    fn command_of(&self, editor: &Editor) -> Option<PathBuf> {
        let mut found = editor.commands.iter().flat_map(|name| self.on_path(name));
        found.find(|program| match editor.beside {
            [] => true,
            beside => files::real(program).is_ok_and(|real| {
                let around = real.parent().and_then(Path::parent);
                around.is_some_and(|around| beside.iter().any(|own| around.join(own).is_file()))
            }),
        })
    }

    fn windows_one(&self, editor: &Editor) -> Option<PathBuf> {
        let mut found = editor.windows.iter().flat_map(|pattern| self.expand(pattern));
        let usual = found.find(|program| self.allows(program));
        let exe = editor.windows.first().and_then(|pattern| pattern.rsplit('/').next())?;
        usual.or_else(|| {
            let own = self.path.iter().map(|folder| folder.join(exe));
            let above = self.path.iter().filter(|folder| {
                editor.commands.iter().any(|name| folder.join(format!("{name}.cmd")).is_file())
            });
            let above = above.filter_map(|folder| Some(folder.parent()?.join(exe)));
            own.chain(above).find(|program| self.allows(program))
        })
    }

    fn in_terminal(&self, editor: PathBuf, spot: &OsStr) -> Option<Program> {
        if self.os != Os::Linux {
            return None;
        }
        let altered = [editor.as_os_str(), spot];
        let altered = altered.iter().any(|text| text.as_encoded_bytes().contains(&b'$'));
        let ready = TERMINALS.iter().filter(|terminal| !(terminal.expands && altered));
        ready.into_iter().find_map(|terminal| {
            let path = self.on_path(terminal.name).next()?;
            let before = terminal.before.iter().map(OsString::from);
            let before = before.chain([editor.clone().into_os_string()]).collect();
            Some(Program { path, before })
        })
    }

    fn expand(&self, pattern: &str) -> Vec<PathBuf> {
        let (base, rest) = pattern.split_once('/').unwrap_or((pattern, ""));
        let bases = self.bases.iter().filter(|(name, _)| *name == base);
        let mut found: Vec<_> = bases.map(|(_, folder)| folder.clone()).collect();
        for part in rest.split('/').filter(|part| !part.is_empty()) {
            found = found.iter().flat_map(|folder| inside(folder, part)).collect();
        }
        found
    }
}

fn is_script(program: &Path) -> bool {
    let kind = program.extension().map(OsStr::to_ascii_lowercase);
    kind.is_some_and(|kind| kind == "cmd" || kind == "bat")
}

fn fenced(fences: &[PathBuf], path: &Path) -> bool {
    fences.iter().any(|fence| path.starts_with(fence))
}

fn inside(folder: &Path, part: &str) -> Vec<PathBuf> {
    let Some((start, end)) = part.split_once('*') else { return vec![folder.join(part)] };
    let names = fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.file_name());
    let mut names: Vec<_> = names
        .filter(|name| {
            let name = name.to_string_lossy();
            name.len() >= start.len() + end.len() && name.starts_with(start) && name.ends_with(end)
        })
        .collect();
    names.sort_by(|a, b| b.cmp(a));
    names.into_iter().map(|name| folder.join(name)).collect()
}

pub struct Running(Child);

pub fn start(mut command: Command, errors: File) -> Result<Running, Trouble> {
    command.stderr(errors);
    detach(&mut command);
    let program = command.get_program().into();
    command.spawn().map(Running).map_err(|error| Trouble::NotStarted { program, error })
}

impl Running {
    pub fn settle(&mut self, patience: Duration) -> Result<(), Trouble> {
        let start = Instant::now();
        while start.elapsed() < patience {
            match self.0.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => return Err(Trouble::Closed { status }),
                Ok(None) => thread::sleep(LOOK_EVERY),
                Err(_) => return Ok(()),
            }
        }
        Ok(())
    }

    pub fn end(mut self) {
        let _ = self.0.wait();
    }
}
