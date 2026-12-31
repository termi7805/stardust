#[cfg_attr(target_os = "linux", path = "sandbox/linux.rs")]
#[cfg_attr(target_os = "macos", path = "sandbox/macos.rs")]
#[cfg_attr(windows, path = "sandbox/windows.rs")]
#[cfg_attr(not(any(target_os = "linux", target_os = "macos", windows)), path = "sandbox/none.rs")]
mod kind;

pub(crate) mod paths;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) mod proxy;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) mod seatbelt;
pub(crate) mod shared;
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) mod win_plan;

use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

use anyhow::Result;
use stardust_core::Backend;

pub use kind::{ISOLATES, ISOLATION, cleanup_stale};
pub(crate) use kind::{Running, Sandbox};

pub(crate) enum Stream {
    Null,
    Piped,
    Writer(std::io::PipeWriter),
}

impl From<Stream> for Stdio {
    fn from(stream: Stream) -> Self {
        match stream {
            Stream::Null => Stdio::null(),
            Stream::Piped => Stdio::piped(),
            Stream::Writer(writer) => writer.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enforcement {
    Kernel,
    Watchdog,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Isolation {
    pub memory: Enforcement,
    pub tasks: Enforcement,
    pub time: Enforcement,
}

#[derive(Clone, Copy, Debug)]
pub struct Quota {
    pub memory_mb: u64,
    pub max_tasks: u32,
    pub timeout_secs: u64,
}

#[derive(Clone, Debug)]
pub struct Tools {
    pub claude: Program,
    pub codex: Program,
    pub opencode: Program,
    pub antigravity: Program,
    pub bwrap: PathBuf,
    pub pasta: PathBuf,
    pub systemd_run: PathBuf,
    pub sandbox_exec: PathBuf,
    pub shell: PathBuf,
    pub git: PathBuf,
    pub home: PathBuf,
    pub accounts: PathBuf,
    pub opencode_keys: PathBuf,
    pub runtime_dir: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Program {
    pub path: PathBuf,
}

impl Tools {
    pub fn detect() -> Result<Self> {
        let home = stardust_system::home()?.canonicalize()?;
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let places = search_places(&home, &inherited);
        let exts = program_extensions();
        let fallback = fallback_dir();
        let program = |backend: Backend| Program {
            path: shared::discover_program(backend.program(), &places, exts, &fallback),
        };
        let git = detect_git(&places, exts);
        let opencode_keys = detect_opencode_keys(&home);
        Ok(Self {
            claude: program(Backend::Claude),
            codex: program(Backend::Codex),
            opencode: program(Backend::Opencode),
            antigravity: program(Backend::Antigravity),
            accounts: stardust_system::data()?.join("cuentas"),
            opencode_keys,
            bwrap: "/usr/bin/bwrap".into(),
            pasta: "/usr/bin/pasta".into(),
            systemd_run: "/usr/bin/systemd-run".into(),
            sandbox_exec: "/usr/bin/sandbox-exec".into(),
            shell: default_shell(),
            git,
            home,
            runtime_dir: stardust_system::runtime()?,
        })
    }

    pub(crate) fn program(&self, backend: Backend) -> &Program {
        match backend {
            Backend::Claude => &self.claude,
            Backend::Codex => &self.codex,
            Backend::Opencode => &self.opencode,
            Backend::Antigravity => &self.antigravity,
        }
    }
}

fn program_extensions() -> &'static [&'static str] {
    if cfg!(windows) { &[".exe", ".cmd", ".bat", ".com", ""] } else { &[""] }
}

fn fallback_dir() -> PathBuf {
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        PathBuf::from(root).join("System32")
    } else {
        PathBuf::from("/usr/bin")
    }
}

fn default_shell() -> PathBuf {
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
    } else {
        PathBuf::from("/bin/sh")
    }
}

fn detect_opencode_keys(home: &Path) -> PathBuf {
    let xdg = stardust_system::xdg("XDG_DATA_HOME", home, ".local/share").join("opencode/auth.json");
    if cfg!(windows) && !xdg.exists()
        && let Some(local) = std::env::var_os("LOCALAPPDATA")
    {
        let alt = PathBuf::from(local).join(r"opencode\auth.json");
        if alt.exists() {
            return alt;
        }
    }
    xdg
}

fn detect_git(places: &[PathBuf], exts: &[&str]) -> PathBuf {
    let mut git_places = places.to_vec();
    if cfg!(windows) {
        git_places.extend([
            PathBuf::from(r"C:\Program Files\Git\cmd"),
            PathBuf::from(r"C:\Program Files\Git\mingw64\bin"),
            PathBuf::from(r"C:\Program Files (x86)\Git\cmd"),
        ]);
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            git_places.push(PathBuf::from(local).join(r"Programs\Git\cmd"));
        }
    }
    shared::discover_program("git", &git_places, exts, &fallback_dir())
}

fn search_places(home: &Path, inherited_path: &std::ffi::OsStr) -> Vec<PathBuf> {
    let mut places = Vec::new();
    if cfg!(target_os = "macos") {
        places.extend([
            home.join(".local/bin"),
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/opt/homebrew/sbin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
            home.join(".opencode/bin"),
            home.join(".bun/bin"),
            home.join(".cargo/bin"),
            home.join(".volta/bin"),
        ]);
    } else if cfg!(windows) {
        places.push(home.join(r".local\bin"));
        if let Some(appdata) = std::env::var_os("APPDATA") {
            places.push(PathBuf::from(appdata).join("npm"));
        } else {
            places.push(home.join(r"AppData\Roaming\npm"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            places.push(local.join("Programs"));
            places.push(local.join(r"Microsoft\WinGet\Links"));
            places.push(local.join(r"Programs\Git\cmd"));
        }
        places.extend([
            home.join(r".opencode\bin"),
            home.join(r".bun\bin"),
            home.join(r".cargo\bin"),
            home.join(r".volta\bin"),
            home.join(r"scoop\shims"),
            PathBuf::from(r"C:\Program Files\nodejs"),
            PathBuf::from(r"C:\Program Files\Git\cmd"),
        ]);
    } else {
        places.extend([
            home.join(".local/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
            home.join(".opencode/bin"),
            home.join(".bun/bin"),
        ]);
    }
    places.extend(std::env::split_paths(inherited_path).filter(|p| p.is_absolute()));
    shared::dedup_paths(places)
}
