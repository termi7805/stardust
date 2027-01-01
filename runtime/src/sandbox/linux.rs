use std::{
    ffi::{OsStr, OsString},
    fs::DirBuilder,
    io::{ErrorKind, Write},
    net::Ipv4Addr,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
    time::Duration,
};

use anyhow::{Result, bail, ensure};
use rustix::process::{getgid, getuid};
use seccompiler::{BpfProgram, SeccompAction, SeccompFilter};
use stardust_core::Problem;
use tempfile::NamedTempFile;
use tokio::{process::Child, runtime::Handle, sync::oneshot};

use super::{
    Enforcement, Isolation, Quota, Stream, Tools,
    paths::PathMap,
    shared::{GIT_PARTS, protect_git, tree_of, validate_run_name},
};
use crate::{engines::Launch, problem::Because};

const HOME_TOOLS: &[&str] = &[
    ".cargo/bin",
    ".rustup",
    ".local/bin",
    ".local/lib",
    ".local/share/claude/versions",
    ".nvm/versions",
    ".bun/bin",
    ".deno/bin",
    "go/bin",
];

const SYSTEM_PATH: &[&str] = &["/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"];

fn path_variable(home: &Path) -> Result<OsString> {
    let tools: Vec<PathBuf> = HOME_TOOLS.iter().map(|t| home.join(t)).collect();
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let mut path: Vec<PathBuf> = std::env::split_paths(&inherited)
        .filter(|p| tools.iter().any(|t| p.starts_with(t)))
        .chain([home.join(".cargo/bin"), home.join(".local/bin")])
        .chain(SYSTEM_PATH.iter().map(PathBuf::from))
        .collect();
    let mut seen = std::collections::HashSet::new();
    path.retain(|p| seen.insert(p.clone()));
    Ok(std::env::join_paths(path)?)
}

const PASTA: &[&str] = &[
    "--quiet",
    "--foreground",
    "--ipv4-only",
    "--config-net",
    "--ns-ifname=red0",
    "--address=192.0.2.1",
    "--netmask=29",
    "--gateway=192.0.2.2",
    "--dns-forward=192.0.2.3",
    "--no-map-gw",
    "--map-host-loopback=none",
    "--map-guest-addr=none",
    "--udp-ports=none",
    "--tcp-ns=none",
    "--udp-ns=none",
    "--no-dhcp",
    "--no-dhcpv6",
    "--no-ndp",
    "--no-ra",
];
const RESOLV_CONF: &[u8] = b"nameserver 192.0.2.3\n";

const PRIVATE: &[&str] = &[
    "0.0.0.0/8",
    "10.0.0.0/8",
    "100.64.0.0/10",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "224.0.0.0/3",
];

const NET_SCRIPT: &str = r#""$@"; exit $?"#;

const RUN_SCRIPT: &str = r#"
options=$1 status=$2 filter=$3 ip=$4 blocked=$5 bwrap=$6
shift 6
for net in $blocked; do
    "$ip" route add unreachable "$net" || exit 1
done
"$bwrap" --args 9 --json-status-fd 8 --seccomp 7 -- "$@" \
    9< "$options" 8>> "$status" 7< "$filter"
echo "{\"bwrap\": $?}" >> "$status"
"#;

fn public_addresses() -> Result<Vec<String>> {
    let table = std::fs::read_to_string("/proc/net/fib_trie").because(Problem::NoNetworks)?;
    Ok(parse_local(&table))
}

fn parse_local(table: &str) -> Vec<String> {
    let (mut last, mut found) = ("", vec![]);
    for line in table.lines() {
        if let Some(address) = line.trim_start().strip_prefix("|-- ") {
            last = address;
        } else if line.trim() == "/32 host LOCAL" {
            let private = last.parse().is_ok_and(|a: Ipv4Addr| {
                a.is_private()
                    || a.is_loopback()
                    || a.is_link_local()
                    || a.is_unspecified()
                    || (a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64)
            });
            if !private && !found.contains(&last.to_owned()) {
                found.push(last.to_owned());
            }
        }
    }
    found
}

fn systemd_runs(run: &Path, runtime: Option<&Path>) -> bool {
    run.join("systemd/system").is_dir() && runtime.is_some_and(|r| r.join("systemd").is_dir())
}

fn unit(name: &str) -> String {
    format!("stardust-{name}.scope")
}

fn private_dir(tools: &Tools) -> Result<PathBuf> {
    let dir = tools.runtime_dir.join("stardust-sandbox");
    match DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => Err(e)?,
        _ => {}
    }
    let meta = dir.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
        Problem::MustBePrivate { path: dir.into() }
    );
    Ok(dir)
}

pub const ISOLATES: bool = true;

pub const ISOLATION: Isolation = Isolation {
    memory: Enforcement::Kernel,
    tasks: Enforcement::Kernel,
    time: Enforcement::Kernel,
};

pub fn cleanup_stale(tools: &Tools) -> Result<()> {
    for entry in std::fs::read_dir(private_dir(tools)?)? {
        std::fs::remove_file(entry?.path())?;
    }
    Ok(())
}

pub struct Sandbox {
    tools: Tools,
    paths: PathMap,
    unit: String,
    quota: Quota,
    args: Vec<OsString>,
    files: Vec<NamedTempFile>,
    network: bool,
    port: Option<u16>,
}

impl Sandbox {
    pub fn new(tools: &Tools, name: &str, quota: Quota) -> Result<Self> {
        validate_run_name(name)?;
        ensure!(
            tools.bwrap.is_file(),
            Problem::MissingProgram {
                program: tools.bwrap.display().to_string(),
                package: "bubblewrap".into()
            }
        );
        ensure!(
            tools.systemd_run.is_file(),
            Problem::MissingProgram {
                program: tools.systemd_run.display().to_string(),
                package: "systemd".into()
            }
        );
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        ensure!(systemd_runs(Path::new("/run"), runtime.as_deref()), Problem::NoSystemd);
        for (path, package) in
            [("/usr/bin/setpriv", "util-linux"), ("/usr/bin/unshare", "util-linux")]
        {
            ensure!(
                Path::new(path).is_file(),
                Problem::MissingProgram { program: path.into(), package: package.into() }
            );
        }
        let mut new = Self {
            paths: PathMap::mounted(tools.home.clone()),
            tools: tools.clone(),
            unit: unit(name),
            quota,
            args: vec![],
            files: vec![],
            network: false,
            port: None,
        };
        new.args([OsStr::new("--uid"), getuid().to_string().as_ref()]);
        new.args([OsStr::new("--gid"), getgid().to_string().as_ref()]);
        new.args(["--unshare-user", "--disable-userns", "--unshare-pid", "--unshare-ipc"]);
        new.args(["--unshare-uts", "--unshare-cgroup", "--die-with-parent", "--new-session"]);
        new.args(["--clearenv", "--ro-bind", "/usr", "/usr", "--ro-bind", "/etc", "/etc"]);
        for dir in ["bin", "sbin", "lib", "lib32", "lib64", "libx32"] {
            let path = Path::new("/").join(dir);
            if let Ok(target) = path.read_link() {
                new.args([OsStr::new("--symlink"), target.as_os_str(), path.as_os_str()]);
            } else if path.is_dir() {
                new.bind("--ro-bind", &path);
            }
        }
        new.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--tmpfs", "/var/tmp"]);
        for (key, value) in [
            ("PATH", "/usr/bin:/bin"),
            ("LANG", "C.UTF-8"),
            ("TERM", "dumb"),
            ("TMPDIR", "/tmp"),
            ("SHELL", "/bin/sh"),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("STARDOME_AGENT", "1"),
        ] {
            new.env(key, value);
        }
        Ok(new)
    }

    pub fn home(&self) -> &Path {
        self.paths.home()
    }

    pub fn args<A: AsRef<OsStr>>(&mut self, args: impl IntoIterator<Item = A>) {
        self.args.extend(args.into_iter().map(|a| a.as_ref().to_owned()));
    }

    pub fn env(&mut self, key: &str, value: impl AsRef<OsStr>) {
        self.args([OsStr::new("--setenv"), OsStr::new(key), value.as_ref()]);
    }

    pub fn chdir(&mut self, path: &Path) {
        self.args([OsStr::new("--chdir"), path.as_os_str()]);
    }

    pub fn bind(&mut self, kind: &str, path: &Path) {
        self.args([OsStr::new(kind), path.as_os_str(), path.as_os_str()]);
    }

    pub fn allow_read(&mut self, path: &Path) -> Result<()> {
        self.bind("--ro-bind", path);
        Ok(())
    }

    pub fn keep(&mut self, own: &Path, home_relative: &Path) -> Result<()> {
        let target = self.paths.home_target(home_relative);
        self.args([OsStr::new("--bind"), own.as_os_str(), target.as_os_str()]);
        Ok(())
    }

    pub fn stage_file(&mut self, name: &str, content: &[u8]) -> Result<PathBuf> {
        let target = self.paths.staged_file(name);
        self.file(content, &target)?;
        Ok(target)
    }

    pub fn expose_read_only(&mut self, real: &Path, virtual_path: &Path) -> Result<PathBuf> {
        let target = self.paths.read_only_target(real, virtual_path);
        self.args([OsStr::new("--ro-bind"), real.as_os_str(), target.as_os_str()]);
        Ok(target)
    }

    pub fn hide_file(&mut self, target: &Path) -> Result<()> {
        self.file(b"", target)
    }

    pub fn shell_file(&self, script: &Path) -> Vec<OsString> {
        vec!["/bin/sh".into(), script.as_os_str().to_owned()]
    }

    pub fn shell_script(
        &mut self,
        script: &str,
        program: &Path,
        args: &[String],
    ) -> Result<Vec<OsString>> {
        Ok(["/bin/sh", "-c", script]
            .into_iter()
            .map(OsString::from)
            .chain([program.as_os_str().to_owned()])
            .chain(args.iter().map(OsString::from))
            .collect())
    }

    pub fn file(&mut self, content: &[u8], target: &Path) -> Result<()> {
        let mut file = tempfile::Builder::new()
            .prefix("stardust-")
            .tempfile_in(private_dir(&self.tools)?)
            .because(Problem::SandboxFiles)?;
        file.write_all(content)?;
        self.args([OsStr::new("--ro-bind"), file.path().as_os_str(), target.as_os_str()]);
        self.files.push(file);
        Ok(())
    }

    pub fn developer(&mut self) -> Result<()> {
        self.network = true;
        let resolv = Path::new("/etc/resolv.conf").canonicalize();
        self.file(RESOLV_CONF, &resolv.unwrap_or_else(|_| "/etc/resolv.conf".into()))?;
        let home = self.tools.home.clone();
        self.args([OsStr::new("--tmpfs"), home.as_os_str()]);
        for tool in HOME_TOOLS {
            self.bind("--ro-bind-try", &home.join(tool));
        }
        let registry = home.join(".cargo/registry");
        if registry.is_dir() {
            self.args([OsStr::new("--overlay-src"), registry.as_os_str()]);
            self.args([OsStr::new("--tmp-overlay"), registry.as_os_str()]);
        }
        let user = std::env::var_os("USER").unwrap_or_else(|| "stardust".into());
        self.env("HOME", &home);
        self.env("PATH", path_variable(&home)?);
        self.env("USER", &user);
        self.env("LOGNAME", &user);
        Ok(())
    }

    pub fn publish(&mut self, port: u16) -> Result<u16> {
        self.port = Some(port);
        Ok(port)
    }

    pub fn agent(&mut self, program: &Path, launch: &Launch) -> Result<()> {
        self.bind("--ro-bind", program);
        let home = self.tools.home.clone();
        if let Some(account) = &launch.account {
            let target = home.join(account.target);
            self.args([OsStr::new("--bind"), account.source.as_os_str(), target.as_os_str()]);
            for own in account.own {
                self.args([OsStr::new("--tmpfs"), target.join(own).as_os_str()]);
            }
            for (path, content) in account.fixed {
                self.file(content.as_bytes(), &target.join(path))?;
            }
        }
        for (target, content) in &launch.files {
            let target = home.join(target);
            let parent = target.parent().because(Problem::SandboxFiles)?;
            self.args([
                OsStr::new("--perms"),
                OsStr::new("0700"),
                OsStr::new("--dir"),
                parent.as_os_str(),
            ]);
            self.file(content, &target)?;
        }
        for (key, value) in &launch.env {
            self.env(key, value);
        }
        Ok(())
    }

    pub async fn worktree(&mut self, repo: &Path, worktree: &Path, writable: bool) -> Result<()> {
        let repo = repo.canonicalize().because(Problem::CannotOpenRepository)?;
        let common = crate::git::common_dir(&repo).await?;
        let worktree = worktree.canonicalize().because(Problem::CannotOpenWorktree)?;
        let git_dir =
            crate::git::git_dir_of(&common, &worktree)?.because(Problem::ForeignWorktree)?;
        let link = worktree.join(".git");
        ensure!(link.symlink_metadata().is_ok_and(|m| m.is_file()), Problem::BadGitFile);
        for path in [&repo, &common, &worktree] {
            ensure!(!self.tools.home.starts_with(path), Problem::HoldsHome);
            ensure!(!self.tools.runtime_dir.starts_with(path), Problem::HoldsRuntimeDir);
        }
        ensure!(
            !repo.starts_with(&worktree) && !common.starts_with(&worktree),
            Problem::HoldsRepository { path: worktree.into() }
        );

        let mut hidden = vec![&common];
        if !repo.starts_with(&common) {
            hidden.insert(0, &repo);
        }
        for path in &hidden {
            self.args([OsStr::new("--tmpfs"), path.as_os_str()]);
        }
        for part in GIT_PARTS {
            self.bind("--ro-bind-try", &common.join(part));
        }
        self.bind("--ro-bind", &git_dir);
        for path in
            [common.join("config"), common.join("config.worktree"), git_dir.join("config.worktree")]
        {
            if path.exists() {
                self.file(crate::git::safe_config(&path).await?.as_bytes(), &path)?;
            }
        }
        self.bind(if writable { "--bind" } else { "--ro-bind" }, &worktree);
        self.bind("--ro-bind", &link);
        for path in hidden {
            self.args([OsStr::new("--remount-ro"), path.as_os_str()]);
        }
        self.args([OsStr::new("--chdir"), worktree.as_os_str()]);
        Ok(())
    }

    pub async fn checkout(&mut self, root: &Path, trees: Option<&Path>) -> Result<()> {
        let (common, git_dir, root) = crate::git::locate(root).await?;
        for path in [&root, &common] {
            ensure!(!self.tools.home.starts_with(path), Problem::HoldsHome);
            ensure!(!self.tools.runtime_dir.starts_with(path), Problem::HoldsRuntimeDir);
        }
        let kind = if trees.is_some() { "--bind" } else { "--ro-bind" };
        for path in [&root, &common, &git_dir] {
            self.bind(kind, path);
        }
        let link = root.join(".git");
        let mut linked = vec![];
        if trees.is_some() {
            let moved = link.symlink_metadata().is_ok_and(|m| m.is_symlink());
            ensure!(!moved, Problem::LinkedGitFile { path: link.into() });
            linked = protect_git(&common, &git_dir)?;
        }
        let worktrees = common.join("worktrees");
        if !linked.is_empty() {
            self.bind(kind, &worktrees);
        }
        for dir in linked {
            if dir == git_dir {
                self.bind(kind, &dir);
                self.bind("--ro-bind", &dir.join("commondir"));
                self.bind("--ro-bind", &dir.join("gitdir"));
            } else if !trees.is_some_and(|trees| tree_of(&dir).starts_with(trees)) {
                self.bind("--ro-bind", &dir);
            }
        }
        for name in ["commondir", "hooks", "modules"] {
            self.bind("--ro-bind-try", &common.join(name));
        }
        let configs = [common.join("config"), common.join("config.worktree")];
        let own = (git_dir != common).then(|| git_dir.join("config.worktree"));
        for path in configs.into_iter().chain(own) {
            if path.exists() {
                self.file(crate::git::safe_config(&path).await?.as_bytes(), &path)?;
            }
        }
        if link.is_file() {
            self.bind("--ro-bind", &link);
        }
        if let Some(trees) = trees {
            std::fs::create_dir_all(trees).because(Problem::CannotCreate { path: trees.into() })?;
            self.bind("--bind", trees);
            for (key, value) in crate::git::identity(&root).await {
                self.env(key, value);
            }
        }
        self.args([OsStr::new("--chdir"), root.as_os_str()]);
        Ok(())
    }

    pub async fn spawn(
        mut self,
        program: &[OsString],
        stdin: Stream,
        stdout: Stream,
        stderr: Stream,
    ) -> Result<Running> {
        if !self.network {
            self.args(["--unshare-net"]);
        }
        self.args(["--remount-ro", "/"]);

        let create = || {
            tempfile::Builder::new()
                .prefix("stardust-")
                .tempfile_in(private_dir(&self.tools)?)
                .because(Problem::SandboxFiles)
        };
        let (mut options, status, mut filter) = (create()?, create()?, create()?);
        filter.write_all(&syscall_filter()?)?;
        let mut bytes = vec![];
        for arg in &self.args {
            bytes.extend_from_slice(arg.as_bytes());
            bytes.push(0);
        }
        options.write_all(&bytes)?;

        let mut command = Command::new(&self.tools.systemd_run);
        clean_env(&mut command);
        command.current_dir("/");
        let Quota { memory_mb, max_tasks, timeout_secs } = self.quota;
        command
            .args(["--user", "--scope", "--quiet", "--collect", "--expand-environment=no"])
            .arg(format!("--unit={}", self.unit))
            .arg(format!("--description=Stardust {}", self.unit))
            .arg(format!("--property=MemoryMax={memory_mb}M"))
            .arg("--property=MemorySwapMax=0")
            .arg("--property=OOMPolicy=continue")
            .arg(format!("--property=TasksMax={max_tasks}"))
            .arg("--property=KillSignal=SIGKILL")
            .arg(format!("--property=RuntimeMaxSec={}", timeout_secs.saturating_add(60)))
            .arg("--")
            .args(["/usr/bin/setpriv", "--pdeathsig=KILL", "/usr/bin/unshare", "--user"])
            .args(["--map-current-user", "--pid", "--fork", "--kill-child=KILL", "--mount-proc"])
            .args(["--", "/bin/sh", "-c", NET_SCRIPT, "sh"]);
        let (mut blocked, mut ip) = (String::new(), PathBuf::new());
        if self.network {
            ensure!(
                self.tools.pasta.is_file(),
                Problem::MissingProgram {
                    program: self.tools.pasta.display().to_string(),
                    package: "passt".into()
                }
            );
            ip = ["/usr/sbin/ip", "/usr/bin/ip", "/sbin/ip"]
                .iter()
                .map(PathBuf::from)
                .find(|p| p.is_file())
                .because(Problem::MissingProgram {
                    program: "ip".into(),
                    package: "iproute2".into(),
                })?;
            let own = public_addresses()?;
            blocked = PRIVATE
                .iter()
                .copied()
                .chain(own.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ");
            command.arg(&self.tools.pasta).args(PASTA);
            match self.port {
                Some(port) => {
                    command.arg(format!("--tcp-ports=127.0.0.1/{port}")).arg("--host-lo-to-ns-lo")
                }
                None => command.arg("--tcp-ports=none"),
            };
            command.arg("--");
        }
        command
            .args(["/bin/sh", "-c", RUN_SCRIPT, "sh"])
            .args([options.path(), status.path(), filter.path(), &ip])
            .arg(blocked)
            .arg(&self.tools.bwrap)
            .args(program)
            .stdin(Stdio::from(stdin))
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        let (child, guard) = spawn(command, self.unit).await?;
        let path = status.path().to_owned();
        self.files.extend([options, status, filter]);
        Ok(Running { child, guard, status: path, _files: self.files })
    }
}

fn clean_env(command: &mut Command) {
    command.env_clear();
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        command.env("XDG_RUNTIME_DIR", dir);
    }
}

pub struct Running {
    pub child: Child,
    guard: Guard,
    status: PathBuf,
    _files: Vec<NamedTempFile>,
}

impl Running {
    pub async fn wait(&mut self) -> Result<Option<i32>> {
        self.child.wait().await?;
        let (mut code, mut started, mut bwrap) = (None, false, None);
        for line in std::fs::read(&self.status)?.split(|b| *b == b'\n') {
            let Ok(event) = serde_json::from_slice::<serde_json::Value>(line) else { continue };
            code = code.or(event["exit-code"].as_i64().and_then(|c| c.try_into().ok()));
            started |= event["child-pid"].is_u64();
            bwrap = bwrap.or(event["bwrap"].as_i64());
        }
        let killed = started && bwrap.is_none_or(|c| c > 128);
        ensure!(code.is_some() || killed, Problem::SandboxFailed);
        Ok(code)
    }

    pub async fn finish(mut self) -> Result<()> {
        let _ = self.child.start_kill();
        self.child.wait().await.because(Problem::CannotStop)?;
        self.guard.finish().await
    }
}

struct Guard {
    stop: mpsc::Sender<()>,
    done: oneshot::Receiver<Result<()>>,
}

impl Guard {
    async fn finish(self) -> Result<()> {
        drop(self.stop);
        self.done.await.because(Problem::SandboxDied)?
    }
}

async fn spawn(command: Command, unit: String) -> Result<(Child, Guard)> {
    let handle = Handle::current();
    let (child_tx, child_rx) = oneshot::channel();
    let (stop, stopped) = mpsc::channel::<()>();
    let (done_tx, done) = oneshot::channel();
    thread::Builder::new().name("stardust-sandbox".into()).spawn(move || {
        let runtime = handle.enter();
        static SPAWNING: Mutex<()> = Mutex::new(());
        let lock = SPAWNING.lock();
        close_fds::set_fds_cloexec(3, &[]);
        let child = tokio::process::Command::from(command)
            .kill_on_drop(true)
            .spawn()
            .because(Problem::SandboxFailed);
        drop(lock);
        drop(runtime);
        let started = child.is_ok();
        let _ = child_tx.send(child);
        if started {
            let _ = stopped.recv();
            let _ = done_tx.send(stop_unit(&unit));
        }
    })?;
    let child = child_rx.await.because(Problem::SandboxDied)??;
    Ok((child, Guard { stop, done }))
}

fn syscall_filter() -> Result<Vec<u8>> {
    const X32: i64 = 0x4000_0000;
    let denied = [
        libc::SYS_keyctl,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_userfaultfd,
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
    ];
    let rules = denied.into_iter().flat_map(|n| [(n, vec![]), (n | X32, vec![])]).collect();
    let deny = SeccompAction::Errno(libc::EPERM as u32);
    let arch = std::env::consts::ARCH.try_into()?;
    let program: BpfProgram =
        SeccompFilter::new(rules, SeccompAction::Allow, deny, arch)?.try_into()?;
    let bytes = |op: &seccompiler::sock_filter| {
        let ([a, b], [c, d, e, f]) = (op.code.to_ne_bytes(), op.k.to_ne_bytes());
        [a, b, op.jt, op.jf, c, d, e, f]
    };
    Ok(program.iter().flat_map(bytes).collect())
}

fn stop_unit(unit: &str) -> Result<()> {
    let systemctl = |args: &[&str]| {
        let mut command = Command::new("/usr/bin/systemctl");
        clean_env(&mut command);
        command
            .arg("--user")
            .args(args)
            .args(["--", unit])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .because(Problem::NoSystemctl)
    };
    systemctl(&["stop"])?;
    for _ in 0..100 {
        let state = systemctl(&["show", "--property=ActiveState", "--value"])?.stdout;
        if state.trim_ascii() == b"inactive" {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    bail!(Problem::StillAlive { unit: unit.into() })
}

#[test]
fn own_public_addresses_are_found() {
    let table = "Main:\n  +-- 0.0.0.0/0 3 0 5\n     |-- 0.0.0.0\n        /0 universe UNICAST\n\
        Local:\n     |-- 127.0.0.1\n        /32 host LOCAL\n     |-- 100.71.1.1\n        \
        /32 host LOCAL\n     |-- 203.0.113.5\n        /32 host LOCAL\n     |-- 203.0.113.9\n        \
        /32 link BROADCAST\n";
    assert_eq!(parse_local(table), ["203.0.113.5"]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_has_to_run_for_the_system_and_for_the_person() {
        let run = tempfile::tempdir().unwrap();
        let own = run.path().join("user/1000");
        std::fs::create_dir_all(own.join("systemd")).unwrap();
        assert!(!systemd_runs(run.path(), Some(&own)));
        std::fs::create_dir_all(run.path().join("systemd/system")).unwrap();
        assert!(systemd_runs(run.path(), Some(&own)));
        assert!(!systemd_runs(run.path(), None));
        assert!(!systemd_runs(run.path(), Some(run.path().join("wslg").as_path())));
    }
}
