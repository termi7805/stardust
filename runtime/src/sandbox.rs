#[cfg_attr(target_os = "linux", path = "sandbox/linux.rs")]
#[cfg_attr(target_os = "macos", path = "sandbox/macos.rs")]
#[cfg_attr(windows, path = "sandbox/windows.rs")]
#[cfg_attr(not(any(target_os = "linux", target_os = "macos", windows)), path = "sandbox/none.rs")]
mod kind;

pub mod check;
pub(crate) mod direct;
pub(crate) mod paths;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) mod proxy;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) mod seatbelt;
pub(crate) mod shared;
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) mod win_plan;

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Stdio,
};

use anyhow::Result;
use stardust_core::{Backend, PermissionMode, Problem};
use stardust_system::files;

#[cfg(windows)]
pub(crate) use kind::win32::{create_junction, is_junction};

pub use check::{CheckResult, run_self_check};
pub use kind::{ISOLATES, ISOLATION, cleanup_stale};
pub(crate) use kind::{Running, Sandbox};

use crate::{engines::Launch, problem::Because};
use direct::{DirectRunning, DirectSandbox};

pub(crate) enum Runner {
    Sandboxed(Box<Sandbox>),
    Direct(Box<DirectSandbox>),
}

pub(crate) enum Active {
    Sandboxed(Box<Running>),
    Direct(Box<DirectRunning>),
}

#[cfg(not(windows))]
pub(crate) type ChildStdin = tokio::process::ChildStdin;
#[cfg(not(windows))]
pub(crate) type ChildStdout = tokio::process::ChildStdout;
#[cfg(not(windows))]
pub(crate) type ChildStderr = tokio::process::ChildStderr;

#[cfg(windows)]
pub(crate) type ChildStdin = tokio::fs::File;
#[cfg(windows)]
pub(crate) type ChildStdout = tokio::fs::File;
#[cfg(windows)]
pub(crate) type ChildStderr = tokio::fs::File;

impl Runner {
    pub fn new(mode: PermissionMode, tools: &Tools, name: &str, quota: Quota) -> Result<Self> {
        if mode.uses_sandbox() {
            Ok(Self::Sandboxed(Box::new(Sandbox::new(tools, name, quota)?)))
        } else {
            Ok(Self::Direct(Box::new(DirectSandbox::new(tools, name, quota)?)))
        }
    }

    pub fn query(
        tools: &Tools,
        name: &str,
        quota: Quota,
        backend: Backend,
        shared: bool,
    ) -> Result<Self> {
        if shared {
            return Ok(Self::Direct(Box::new(DirectSandbox::apart(tools, name, quota)?)));
        }
        Ok(match crate::engines::isolates(backend) {
            true => Self::Sandboxed(Box::new(Sandbox::new(tools, name, quota)?)),
            false => Self::Direct(Box::new(DirectSandbox::private(tools, name, quota)?)),
        })
    }

    pub fn home(&self) -> &Path {
        match self {
            Self::Sandboxed(s) => s.home(),
            Self::Direct(d) => d.home(),
        }
    }

    pub fn chdir(&mut self, folder: &Path) {
        match self {
            Self::Sandboxed(s) => s.chdir(folder),
            Self::Direct(d) => d.chdir(folder),
        }
    }

    pub fn developer(&mut self) -> Result<()> {
        match self {
            Self::Sandboxed(s) => s.developer(),
            Self::Direct(d) => d.developer(),
        }
    }

    pub fn publish(&mut self, host_port: u16) -> Result<u16> {
        match self {
            Self::Sandboxed(s) => s.publish(host_port),
            Self::Direct(d) => d.publish(host_port),
        }
    }

    pub fn env(&mut self, name: &str, value: impl AsRef<OsStr>) {
        match self {
            Self::Sandboxed(s) => s.env(name, value),
            Self::Direct(d) => d.env(name, value.as_ref().to_os_string()),
        }
    }

    pub fn stage_file(&mut self, name: &str, content: &[u8]) -> Result<PathBuf> {
        match self {
            Self::Sandboxed(s) => s.stage_file(name, content),
            Self::Direct(d) => d.stage_file(name, content),
        }
    }

    pub fn shell_file(&self, script: &Path) -> Vec<OsString> {
        match self {
            Self::Sandboxed(s) => s.shell_file(script),
            Self::Direct(d) => d.shell_file(script),
        }
    }

    pub fn shell_script(
        &mut self,
        script: &str,
        program: &Path,
        args: &[String],
    ) -> Result<Vec<OsString>> {
        match self {
            Self::Sandboxed(s) => s.shell_script(script, program, args),
            Self::Direct(d) => d.shell_script(script, program, args),
        }
    }

    pub fn agent(&mut self, program: &Path, launch: &Launch) -> Result<()> {
        match self {
            Self::Sandboxed(s) => s.agent(program, launch),
            Self::Direct(d) => d.agent(program, launch),
        }
    }

    pub fn allow_read(&mut self, path: &Path) -> Result<()> {
        match self {
            Self::Sandboxed(s) => s.allow_read(path),
            Self::Direct(d) => d.allow_read(path),
        }
    }

    pub fn keep(&mut self, own: &Path, target: &Path) -> Result<()> {
        match self {
            Self::Sandboxed(s) => s.keep(own, target),
            Self::Direct(d) => d.keep(own, target),
        }
    }

    pub async fn worktree(&mut self, repo: &Path, worktree: &Path, writable: bool) -> Result<()> {
        match self {
            Self::Sandboxed(s) => s.worktree(repo, worktree, writable).await,
            Self::Direct(d) => d.worktree(repo, worktree, writable).await,
        }
    }

    pub async fn checkout(&mut self, root: &Path, trees: Option<&Path>) -> Result<()> {
        match self {
            Self::Sandboxed(s) => s.checkout(root, trees).await,
            Self::Direct(d) => d.checkout(root, trees).await,
        }
    }

    pub async fn spawn(
        self,
        program: &[OsString],
        stdin: Stream,
        stdout: Stream,
        stderr: Stream,
    ) -> Result<Active> {
        match self {
            Self::Sandboxed(s) => {
                Ok(Active::Sandboxed(Box::new(s.spawn(program, stdin, stdout, stderr).await?)))
            }
            Self::Direct(d) => {
                Ok(Active::Direct(Box::new(d.spawn(program, stdin, stdout, stderr).await?)))
            }
        }
    }
}

impl Active {
    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        match self {
            Self::Sandboxed(r) => r.child.stdin.take(),
            Self::Direct(r) => r.child.stdin.take(),
        }
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        match self {
            Self::Sandboxed(r) => r.child.stdout.take(),
            Self::Direct(r) => r.child.stdout.take(),
        }
    }

    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        match self {
            Self::Sandboxed(r) => r.child.stderr.take(),
            Self::Direct(r) => r.child.stderr.take(),
        }
    }

    pub async fn wait(&mut self) -> Result<Option<i32>> {
        match self {
            Self::Sandboxed(r) => r.wait().await,
            Self::Direct(r) => r.wait().await,
        }
    }

    pub async fn finish(self) -> Result<()> {
        match self {
            Self::Sandboxed(r) => r.finish().await,
            Self::Direct(r) => r.finish().await,
        }
    }
}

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
    pub shares_sessions: bool,
}

#[derive(Clone, Debug)]
pub struct Program {
    pub path: PathBuf,
}

impl Tools {
    pub fn detect() -> Result<Self> {
        let home = files::real(&stardust_system::home()?)?;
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
            shares_sessions: cfg!(target_os = "macos"),
        })
    }

    #[cfg(test)]
    pub(crate) fn simulated(dir: &Path) -> Self {
        let mut tools = Self::detect().unwrap();
        for program in
            [&mut tools.claude, &mut tools.codex, &mut tools.opencode, &mut tools.antigravity]
        {
            program.path = dir.join("simulated-agent");
            std::fs::write(&program.path, "").unwrap();
        }
        tools.accounts = dir.join("cuentas");
        tools.opencode_keys = dir.join("auth.json");
        tools.shares_sessions = false;
        tools
    }

    pub(crate) fn path_for(
        &self,
        program: &Path,
        first: Option<PathBuf>,
        path: &OsStr,
    ) -> Result<OsString> {
        let real = files::real(program).unwrap_or_else(|_| program.into());
        let near = [program.parent().map(Path::to_owned), npm_programs(&real)];
        let places = near.into_iter().flatten().chain(search_places(&self.home, OsStr::new("")));
        let all = first
            .into_iter()
            .chain(std::env::split_paths(path))
            .chain(places.filter(|place| place.is_dir()));
        std::env::join_paths(shared::dedup_paths(all)).because(Problem::CannotPrepareAccount)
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
    let xdg =
        stardust_system::xdg("XDG_DATA_HOME", home, ".local/share").join("opencode/auth.json");
    if cfg!(windows)
        && !xdg.exists()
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

fn npm_programs(program: &Path) -> Option<PathBuf> {
    let modules = program.ancestors().filter(|dir| dir.ends_with("lib/node_modules")).last()?;
    Some(modules.parent()?.with_file_name("bin"))
}

fn node_places(home: &Path) -> Vec<PathBuf> {
    let version = |folder: &Path| -> Vec<u32> {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        name.trim_start_matches('v').split('.').map_while(|part| part.parse().ok()).collect()
    };
    let mut places = vec![];
    for (folder, programs) in [
        (".nvm/versions/node", "bin"),
        (".local/share/fnm/node-versions", "installation/bin"),
        ("Library/Application Support/fnm/node-versions", "installation/bin"),
    ] {
        let entries = std::fs::read_dir(home.join(folder)).into_iter().flatten().flatten();
        let mut versions: Vec<_> = entries.map(|entry| entry.path()).collect();
        versions.sort_by_key(|folder| std::cmp::Reverse(version(folder)));
        places.extend(versions.into_iter().map(|folder| folder.join(programs)));
    }
    places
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
            home.join(".npm-global/bin"),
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
    if cfg!(target_os = "macos") {
        places.extend(node_places(home));
    }
    shared::dedup_paths(places)
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_program_of_npm_finds_its_node() {
        let dir = tempfile::tempdir().unwrap();
        let home = files::real(dir.path()).unwrap();
        for version in ["v9.1.0", "v22.20.0", "v22.3.1"] {
            fs::create_dir_all(home.join(".nvm/versions/node").join(version).join("bin")).unwrap();
        }
        let places = node_places(&home);
        let names = ["v22.20.0", "v22.3.1", "v9.1.0"];
        let expected = names.map(|v| home.join(".nvm/versions/node").join(v).join("bin"));
        assert_eq!(places, expected);

        let node = home.join(".nvm/versions/node/v9.1.0");
        let package = node.join("lib/node_modules/@openai/codex/node_modules/x/bin");
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("codex.js"), "").unwrap();
        fs::create_dir(home.join("mios")).unwrap();
        let program = home.join("mios/codex");
        std::os::unix::fs::symlink(package.join("codex.js"), &program).unwrap();
        let tools = Tools { home: home.clone(), ..Tools::detect().unwrap() };
        let first = home.join("primero");
        let path = tools.path_for(&program, Some(first.clone()), "/usr/bin:/bin".as_ref()).unwrap();
        let places: Vec<_> = std::env::split_paths(&path).collect();
        let known = ["/usr/bin".into(), "/bin".into(), home.join("mios"), node.join("bin")];
        assert_eq!(places[0], first);
        assert_eq!(places[1..5], known);
    }
}
