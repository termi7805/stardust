#[path = "windows/win32.rs"]
pub(crate) mod win32;

use std::{
    collections::{BTreeMap, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, OpenOptions},
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
};

use anyhow::{Result, ensure};
use stardust_core::Problem;

use super::{
    Enforcement, Isolation, Quota, Stream, Tools,
    paths::PathMap,
    shared::{GIT_PARTS, LiveAccount, agent_read_grants, protect_git, tree_of, validate_run_name},
    win_plan::{
        AclAccess, AclJournal, AclPlan, RELAY_SCRIPT, build_command_line, build_env_block,
        build_powershell_file_args, container_name, reject_unc_or_device, relay_pipe_sddl,
        resolve_cmd_shim, strip_verbatim, with_utf8_bom,
    },
};
use crate::{engines::Launch, problem::Because};
use win32::{
    AppContainer, ChildIo, JobObject, NetAccess, ProcessHandle, SpawnSpec, StopEvent,
    apply_acl_sid_string, check_no_reparse_point, connect_named_pipe_cancellable, create_junction,
    create_restricted_named_pipe, is_owned_by_current_user, pipe_read_cancellable,
    pipe_write_all_cancellable, revert_acl, spawn_in_appcontainer,
};

const HOME_TOOLS: &[&str] = &[
    r".cargo\bin",
    r".rustup",
    r".local\bin",
    r".local\lib",
    r".local\share\claude\versions",
    r".bun\bin",
    r".deno\bin",
    r".opencode\bin",
    r".volta\bin",
    r"go\bin",
    r"scoop\shims",
];

pub const ISOLATES: bool = false;

pub const ISOLATION: Isolation = Isolation {
    memory: Enforcement::Kernel,
    tasks: Enforcement::Kernel,
    time: Enforcement::Watchdog,
};

fn private_dir(tools: &Tools) -> Result<PathBuf> {
    let dir = strip_verbatim(&tools.runtime_dir.join("stardust-sandbox"));
    fs::create_dir_all(&dir).because(Problem::SandboxFiles)?;
    check_no_reparse_point(&dir)?;
    Ok(dir)
}

fn clean_path(path: &Path) -> Result<PathBuf> {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    reject_unc_or_device(&canon)?;
    Ok(strip_verbatim(&canon))
}

fn is_journal_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("acl-") && n.ends_with(".json"))
}

fn revert_journal(journal: &AclJournal, journal_path: &Path) -> Result<()> {
    let mut remaining = Vec::new();
    let mut first_err: Option<anyhow::Error> = None;
    for path in &journal.paths {
        if let Err(err) = revert_acl(path, &journal.sid) {
            remaining.push(path.clone());
            if first_err.is_none() {
                first_err = Some(err);
            }
        }
    }
    let _ = fs::remove_dir_all(&journal.staging);
    if remaining.is_empty() {
        AppContainer::delete_profile(&journal.container_name);
        let _ = fs::remove_file(journal_path);
        return Ok(());
    }
    let updated = AclJournal {
        container_name: journal.container_name.clone(),
        sid: journal.sid.clone(),
        staging: journal.staging.clone(),
        paths: remaining,
    };
    let _ = updated.write_atomic(journal_path);
    Err(first_err.unwrap_or_else(|| Problem::SandboxAclRevert { path: journal_path.into() }.into()))
}

pub fn cleanup_stale(tools: &Tools) -> Result<()> {
    let dir = private_dir(tools)?;
    let mut first_err: Option<anyhow::Error> = None;
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        if !is_journal_file(&path) {
            continue;
        }
        match AclJournal::read(&path) {
            Ok(journal) => {
                if let Err(err) = revert_journal(&journal, &path)
                    && first_err.is_none()
                {
                    first_err = Some(err);
                }
            }
            Err(_) => {
                if first_err.is_none() {
                    first_err =
                        Some(Problem::SandboxAclRevert { path: path.clone().into() }.into());
                }
            }
        }
    }
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        if is_journal_file(&path) {
            continue;
        }
        if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
    let direct = super::direct::cleanup_stale(tools);
    first_err.map_or(direct, Err)
}

fn windows_path_variable(home: &Path, git: &Path) -> Result<OsString> {
    let sysroot = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let sysroot = PathBuf::from(sysroot);
    let tools: Vec<PathBuf> = HOME_TOOLS.iter().map(|t| home.join(t)).collect();
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&inherited)
        .filter(|p| {
            let lower = p.to_string_lossy().to_ascii_lowercase();
            let is_msys = lower.contains(r"\git\usr\bin") || lower.contains(r"\msys");
            !is_msys
                && (tools.iter().any(|t| p.starts_with(t))
                    || p.starts_with(&sysroot)
                    || p.starts_with(r"C:\Program Files")
                    || p.starts_with(r"C:\Program Files (x86)"))
        })
        .collect();
    if let Some(git_dir) = git.parent() {
        dirs.push(git_dir.to_path_buf());
    }
    dirs.extend([
        sysroot.join("System32"),
        sysroot.clone(),
        sysroot.join(r"System32\Wbem"),
        sysroot.join(r"System32\WindowsPowerShell\v1.0"),
        PathBuf::from(r"C:\Program Files\Git\cmd"),
        PathBuf::from(r"C:\Program Files\nodejs"),
    ]);
    let mut seen = HashSet::new();
    dirs.retain(|p| seen.insert(p.to_string_lossy().to_ascii_lowercase()));
    Ok(std::env::join_paths(dirs)?)
}

fn node_candidates(env_path: Option<&OsStr>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(path) = env_path {
        for dir in std::env::split_paths(path) {
            out.push(dir.join("node.exe"));
        }
    }
    if let Some(inherited) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&inherited) {
            out.push(dir.join("node.exe"));
        }
    }
    out.push(PathBuf::from(r"C:\Program Files\nodejs\node.exe"));
    out.push(PathBuf::from(r"C:\Program Files (x86)\nodejs\node.exe"));
    out
}

fn pick_inner_port(host_port: u16) -> Result<u16> {
    for _ in 0..16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).because(Problem::SandboxFailed)?;
        let port = listener.local_addr().because(Problem::SandboxFailed)?.port();
        if port != host_port {
            return Ok(port);
        }
    }
    Err(Problem::SandboxFailed.into())
}

struct RelaySpec<'a> {
    host_port: u16,
    inner_port: u16,
    prefix: &'a str,
    container: &'a AppContainer,
    job: &'a JobObject,
    staging: &'a Path,
    base_env: &'a BTreeMap<String, OsString>,
    powershell: &'a Path,
    comspec: &'a Path,
}

struct PublishRelay {
    host_port: u16,
    stop_flag: Arc<AtomicBool>,
    stop_event: Arc<StopEvent>,
    accept_thread: Option<JoinHandle<()>>,
    _relay_proc: ProcessHandle,
}

impl PublishRelay {
    fn start(spec: &RelaySpec<'_>) -> Result<Self> {
        let listener =
            TcpListener::bind(("127.0.0.1", spec.host_port)).because(Problem::SandboxFailed)?;
        let sddl = relay_pipe_sddl(spec.container.sid_string())?;
        let ctl_name = format!(r"\\.\pipe\{}-ctl", spec.prefix);
        let ctl_handle = create_restricted_named_pipe(&ctl_name, &sddl, true)?;

        let relay_path = spec.staging.join(r"files\relay.ps1");
        fs::write(&relay_path, with_utf8_bom(RELAY_SCRIPT.as_bytes()))
            .because(Problem::SandboxFiles)?;

        let mut relay_env = spec.base_env.clone();
        relay_env.insert("STARDUST_RELAY_PREFIX".into(), OsString::from(spec.prefix));
        relay_env.insert("STARDUST_RELAY_PORT".into(), OsString::from(spec.inner_port.to_string()));
        let env_block = build_env_block(&relay_env)?;
        let relay_args = build_powershell_file_args(spec.powershell, &relay_path);
        let (app, cmd_line) = build_command_line(&relay_args, spec.comspec)?;
        let spawned = spawn_in_appcontainer(
            &SpawnSpec {
                app: &app,
                command_line: &cmd_line,
                cwd: spec.staging,
                env_block: &env_block,
                container: spec.container,
                job: spec.job,
                net: NetAccess::ClientAndLocalServer,
            },
            Stream::Null,
            Stream::Null,
            Stream::Null,
        )?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_event = Arc::new(StopEvent::new()?);
        let stop_bg = Arc::clone(&stop_flag);
        let event_bg = Arc::clone(&stop_event);
        let prefix_bg = spec.prefix.to_owned();
        let sddl_bg = sddl;
        let accept_thread = std::thread::Builder::new()
            .name("stardust-win-relay".into())
            .spawn(move || {
                if connect_named_pipe_cancellable(&ctl_handle, &event_bg, 15_000).is_err() {
                    return;
                }
                let mut conn_id: u64 = 0;
                for incoming in listener.incoming() {
                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(stream) = incoming else {
                        break;
                    };
                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }
                    conn_id = conn_id.saturating_add(1);
                    let in_name = format!(r"\\.\pipe\{prefix_bg}-{conn_id}-in");
                    let out_name = format!(r"\\.\pipe\{prefix_bg}-{conn_id}-out");
                    let Ok(pipe_in) = create_restricted_named_pipe(&in_name, &sddl_bg, true) else {
                        continue;
                    };
                    let Ok(pipe_out) = create_restricted_named_pipe(&out_name, &sddl_bg, false)
                    else {
                        continue;
                    };
                    let line = format!("{conn_id}\n");
                    if pipe_write_all_cancellable(&ctl_handle, line.as_bytes(), &event_bg).is_err()
                    {
                        break;
                    }
                    let ev_conn = Arc::clone(&event_bg);
                    std::thread::spawn(move || {
                        if connect_named_pipe_cancellable(&pipe_in, &ev_conn, 10_000).is_err() {
                            return;
                        }
                        if connect_named_pipe_cancellable(&pipe_out, &ev_conn, 10_000).is_err() {
                            return;
                        }
                        let Ok(mut tcp_read) = stream.try_clone() else {
                            return;
                        };
                        let mut tcp_write = stream;
                        let ev_w = Arc::clone(&ev_conn);
                        let t = std::thread::spawn(move || {
                            let mut buf = [0u8; 8192];
                            loop {
                                match tcp_read.read(&mut buf) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => {
                                        if pipe_write_all_cancellable(&pipe_in, &buf[..n], &ev_w)
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                }
                            }
                            drop(pipe_in);
                        });
                        let mut buf = [0u8; 8192];
                        loop {
                            match pipe_read_cancellable(&pipe_out, &mut buf, &ev_conn) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    if tcp_write.write_all(&buf[..n]).is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                        let _ = tcp_write.shutdown(Shutdown::Both);
                        drop(pipe_out);
                        let _ = t.join();
                    });
                }
            })
            .because(Problem::SandboxFailed)?;

        Ok(Self {
            host_port: spec.host_port,
            stop_flag,
            stop_event,
            accept_thread: Some(accept_thread),
            _relay_proc: spawned.process,
        })
    }

    fn stop(&mut self) {
        if !self.stop_flag.swap(true, Ordering::AcqRel) {
            self.stop_event.signal();
            let _ = TcpStream::connect(("127.0.0.1", self.host_port));
        }
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PublishRelay {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct Sandbox {
    tools: Tools,
    user_home: PathBuf,
    container_name: String,
    relay_prefix: String,
    quota: Quota,
    staging: PathBuf,
    journal_path: PathBuf,
    paths: PathMap,
    acl: AclPlan,
    env: BTreeMap<String, OsString>,
    chdir: Option<PathBuf>,
    network: bool,
    publish: Option<(u16, u16)>,
    account: Option<LiveAccount>,
    inline_scripts: u64,
}

impl Sandbox {
    pub fn new(tools: &Tools, name: &str, quota: Quota) -> Result<Self> {
        ensure!(ISOLATES, Problem::NoIsolation);
        validate_run_name(name)?;
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let user_home = clean_path(&tools.home)?;
        let base = clean_path(&private_dir(tools)?)?;
        let staging = base.join(format!("{name}-{pid}-{seq}"));
        for sub in ["", "home", "tmp", "files", "git", "appdata", "localappdata"] {
            let dir = if sub.is_empty() { staging.clone() } else { staging.join(sub) };
            fs::create_dir_all(&dir).because(Problem::SandboxFiles)?;
        }
        let journal_path = base.join(format!("acl-{name}-{pid}-{seq}.json"));
        let paths = PathMap::direct(staging.clone());
        let mut acl = AclPlan::default();
        acl.add_traverse_ancestors(&staging, &user_home);
        acl.grant(staging.clone(), AclAccess::ReadWrite, true);
        acl.deny_write(staging.join("files"), true);
        acl.deny_write(staging.join("git"), true);
        acl.deny_delete_child(staging.clone());

        let sysroot = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let comspec = PathBuf::from(&sysroot).join(r"System32\cmd.exe");
        let mut env = BTreeMap::new();
        for (key, value) in [
            ("SYSTEMROOT", sysroot.clone()),
            ("WINDIR", sysroot),
            ("COMSPEC", comspec.into_os_string()),
            ("PATHEXT", OsString::from(".COM;.EXE;.BAT;.CMD")),
            ("HOME", paths.home().as_os_str().to_owned()),
            ("USERPROFILE", paths.home().as_os_str().to_owned()),
            ("APPDATA", staging.join("appdata").into_os_string()),
            ("LOCALAPPDATA", staging.join("localappdata").into_os_string()),
            ("TMP", paths.temp().as_os_str().to_owned()),
            ("TEMP", paths.temp().as_os_str().to_owned()),
            ("TMPDIR", paths.temp().as_os_str().to_owned()),
            ("TERM", OsString::from("dumb")),
            ("GIT_OPTIONAL_LOCKS", OsString::from("0")),
            ("GIT_TERMINAL_PROMPT", OsString::from("0")),
            ("STARDOME_AGENT", OsString::from("1")),
            ("NODE_OPTIONS", OsString::from("--preserve-symlinks --preserve-symlinks-main")),
        ] {
            env.insert(key.into(), value);
        }
        for key in [
            "SystemDrive",
            "ProgramData",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramW6432",
            "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE",
            "OS",
        ] {
            if let Some(value) = std::env::var_os(key) {
                env.insert(key.into(), value);
            }
        }
        let git_path = windows_path_variable(&tools.home, &tools.git)?;
        env.insert("PATH".into(), git_path);

        Ok(Self {
            tools: tools.clone(),
            user_home,
            container_name: container_name(name, pid, seq),
            relay_prefix: format!("stardust-pub-{pid}-{seq}"),
            quota,
            staging,
            journal_path,
            paths,
            acl,
            env,
            chdir: None,
            network: false,
            publish: None,
            account: None,
            inline_scripts: 0,
        })
    }

    fn protect_parent_chain(&mut self, protected: &Path, writable_roots: &[&Path]) {
        if let Some(parent) = protected.parent()
            && writable_roots.iter().any(|r| parent.starts_with(r))
        {
            self.acl.deny_delete_child(parent.to_path_buf());
        }
        let mut cur = protected.parent();
        while let Some(dir) = cur {
            if writable_roots.iter().any(|r| dir.starts_with(r)) {
                self.acl.deny_delete_rename(dir.to_path_buf());
                if let Some(parent) = dir.parent()
                    && writable_roots.iter().any(|r| parent.starts_with(r))
                {
                    self.acl.deny_delete_child(parent.to_path_buf());
                }
                cur = dir.parent();
            } else {
                break;
            }
        }
    }

    pub fn home(&self) -> &Path {
        self.paths.home()
    }

    pub fn env(&mut self, key: &str, value: impl AsRef<OsStr>) {
        self.env.insert(key.into(), value.as_ref().to_owned());
    }

    pub fn chdir(&mut self, path: &Path) {
        self.chdir = Some(strip_verbatim(path));
    }

    pub fn allow_read(&mut self, path: &Path) -> Result<()> {
        let p = clean_path(path)?;
        check_no_reparse_point(&p)?;
        self.acl.add_traverse_ancestors(&p, &self.user_home);
        self.acl.grant(p, AclAccess::ReadOnly, true);
        Ok(())
    }

    pub fn keep(&mut self, own: &Path, home_relative: &Path) -> Result<()> {
        let own = clean_path(own)?;
        check_no_reparse_point(&own)?;
        let link = self.paths.home_target(home_relative);
        if let Some(parent) = link.parent() {
            fs::create_dir_all(parent).because(Problem::SandboxFiles)?;
        }
        if link.symlink_metadata().is_ok() {
            if link.is_dir() {
                fs::remove_dir_all(&link).because(Problem::SandboxFiles)?;
            } else {
                fs::remove_file(&link).because(Problem::SandboxFiles)?;
            }
        }
        create_junction(&link, &own)?;
        self.acl.add_traverse_ancestors(&own, &self.user_home);
        self.acl.grant(own, AclAccess::ReadWrite, true);
        Ok(())
    }

    pub fn stage_file(&mut self, name: &str, content: &[u8]) -> Result<PathBuf> {
        let is_script = name == super::paths::SCRIPT_NAME
            || Path::new(name)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("ps1"));
        let target = if name == super::paths::SCRIPT_NAME {
            self.paths.staged_file("orden.ps1")
        } else {
            self.paths.staged_file(name)
        };
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).because(Problem::SandboxFiles)?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&target)
            .because(Problem::SandboxFiles)?;
        if is_script {
            file.write_all(&with_utf8_bom(content)).because(Problem::SandboxFiles)?;
        } else {
            file.write_all(content).because(Problem::SandboxFiles)?;
        }
        self.acl.deny_write(target.clone(), false);
        Ok(target)
    }

    pub fn expose_read_only(&mut self, real: &Path, virtual_path: &Path) -> Result<PathBuf> {
        let real = clean_path(real)?;
        check_no_reparse_point(&real)?;
        let target = self.paths.read_only_target(&real, virtual_path);
        self.acl.add_traverse_ancestors(&real, &self.user_home);
        self.acl.grant(real, AclAccess::ReadOnly, true);
        Ok(target)
    }

    pub fn hide_file(&mut self, _: &Path) -> Result<()> {
        Ok(())
    }

    pub fn shell_file(&self, script: &Path) -> Vec<OsString> {
        build_powershell_file_args(&self.tools.shell, script)
    }

    pub fn shell_script(
        &mut self,
        script: &str,
        program: &Path,
        args: &[String],
    ) -> Result<Vec<OsString>> {
        let id = self.inline_scripts;
        self.inline_scripts = self.inline_scripts.saturating_add(1);
        let script_path = self.staging.join(format!(r"files\inline-{id}.ps1"));
        if let Some(parent) = script_path.parent() {
            fs::create_dir_all(parent).because(Problem::SandboxFiles)?;
        }
        fs::write(&script_path, with_utf8_bom(script.as_bytes())).because(Problem::SandboxFiles)?;
        self.acl.deny_write(script_path.clone(), false);
        let mut cmd = build_powershell_file_args(&self.tools.shell, &script_path);
        cmd.push(program.as_os_str().to_owned());
        cmd.extend(args.iter().map(OsString::from));
        Ok(cmd)
    }

    pub fn developer(&mut self) -> Result<()> {
        self.network = true;
        for tool in HOME_TOOLS {
            let dir = self.user_home.join(tool);
            if dir.exists() && check_no_reparse_point(&dir).is_ok() {
                self.acl.add_traverse_ancestors(&dir, &self.user_home);
                self.acl.grant(dir, AclAccess::ReadExecute, true);
            }
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let npm = PathBuf::from(appdata).join("npm");
            if npm.is_dir() && check_no_reparse_point(&npm).is_ok() {
                self.acl.add_traverse_ancestors(&npm, &self.user_home);
                self.acl.grant(npm, AclAccess::ReadExecute, true);
            }
        }
        if let Some(git_dir) = self.tools.git.parent().and_then(Path::parent)
            && git_dir.is_dir()
            && !git_dir.starts_with(r"C:\Program Files")
            && let Ok(clean) = clean_path(git_dir)
        {
            self.acl.add_traverse_ancestors(&clean, &self.user_home);
            self.acl.grant(clean, AclAccess::ReadExecute, true);
        }
        if let Some(user) = std::env::var_os("USERNAME") {
            self.env("USERNAME", user);
        }
        Ok(())
    }

    pub fn publish(&mut self, port: u16) -> Result<u16> {
        let inner = pick_inner_port(port)?;
        self.publish = Some((port, inner));
        Ok(inner)
    }

    pub fn agent(&mut self, program: &Path, launch: &Launch) -> Result<()> {
        let program = clean_path(program)?;
        check_no_reparse_point(&program)?;
        let runtime = clean_path(&self.tools.runtime_dir)?;
        let stardust_data = runtime.join("stardust");
        let accounts = clean_path(&self.tools.accounts)?;
        let protected = [
            self.user_home.as_path(),
            runtime.as_path(),
            stardust_data.as_path(),
            accounts.as_path(),
        ];

        let mut grant_targets = vec![program.clone()];
        let nodes = node_candidates(self.env.get("PATH").map(OsString::as_os_str));
        if let Some(resolved) = resolve_cmd_shim(&program, &nodes, Some(self.tools.shell.as_path()))
        {
            for item in resolved {
                let candidate = Path::new(&item);
                if candidate.is_file()
                    && let Ok(p) = clean_path(candidate)
                    && check_no_reparse_point(&p).is_ok()
                {
                    grant_targets.push(p);
                }
            }
        }
        for target in &grant_targets {
            let grants = agent_read_grants(target, &protected);
            for f in grants.files {
                self.acl.add_traverse_ancestors(&f, &self.user_home);
                self.acl.grant(f, AclAccess::ReadExecute, false);
            }
            for d in grants.dirs {
                self.acl.add_traverse_ancestors(&d, &self.user_home);
                self.acl.grant(d, AclAccess::ReadExecute, true);
            }
        }

        let staging_home = self.paths.home().to_path_buf();
        if let Some(account) = &launch.account {
            let staged = LiveAccount::stage(&staging_home, account, |link, target| {
                create_junction(link, target)
            })?;
            for dir in staged.live_rw_dirs {
                let d = clean_path(&dir)?;
                check_no_reparse_point(&d)?;
                self.acl.add_traverse_ancestors(&d, &self.user_home);
                self.acl.grant(d, AclAccess::ReadWrite, true);
            }
            for file in staged.live_rw_files {
                let f = clean_path(&file)?;
                check_no_reparse_point(&f)?;
                self.acl.add_traverse_ancestors(&f, &self.user_home);
                self.acl.grant(f, AclAccess::ReadWrite, false);
            }
            for fixed in staged.fixed_paths {
                self.acl.deny_write(fixed.clone(), false);
                self.protect_parent_chain(&fixed, &[staging_home.as_path()]);
            }
            self.account = Some(staged.live);
        }
        for (target, content) in &launch.files {
            let dest = self.paths.home_target(Path::new(target));
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).because(Problem::SandboxFiles)?;
            }
            fs::write(&dest, content).because(Problem::SandboxFiles)?;
            self.acl.deny_write(dest.clone(), false);
            self.protect_parent_chain(&dest, &[staging_home.as_path()]);
        }
        self.env("CLAUDE_CODE_USE_POWERSHELL_TOOL", "1");
        for (key, value) in &launch.env {
            let mapped = self.paths.map_env(&self.user_home, key, value);
            let mapped = self.paths.map_env(&self.tools.home, key, &mapped);
            self.env(key, mapped);
        }
        Ok(())
    }

    pub async fn worktree(&mut self, repo: &Path, worktree: &Path, writable: bool) -> Result<()> {
        let repo = clean_path(repo).because(Problem::CannotOpenRepository)?;
        let common = clean_path(&crate::git::common_dir(&repo).await?)?;
        check_no_reparse_point(worktree)?;
        let worktree = clean_path(worktree).because(Problem::CannotOpenWorktree)?;
        let git_dir = clean_path(
            &crate::git::git_dir_of(&common, &worktree)?.because(Problem::ForeignWorktree)?,
        )?;
        let link = worktree.join(".git");
        ensure!(link.symlink_metadata().is_ok_and(|m| m.is_file()), Problem::BadGitFile);
        for p in [&repo, &common, &worktree, &git_dir, &link] {
            check_no_reparse_point(p)?;
        }
        let runtime = clean_path(&self.tools.runtime_dir)?;
        let accounts = clean_path(&self.tools.accounts)?;
        for path in [&repo, &common, &worktree] {
            ensure!(!self.user_home.starts_with(path), Problem::HoldsHome);
            ensure!(!runtime.starts_with(path), Problem::HoldsRuntimeDir);
            ensure!(!accounts.starts_with(path), Problem::HoldsRuntimeDir);
        }
        ensure!(
            !repo.starts_with(&worktree) && !common.starts_with(&worktree),
            Problem::HoldsRepository { path: worktree.into() }
        );

        let shadow_common = self.staging.join(r"git\common");
        let shadow_git = self.staging.join(r"git\worktree");
        fs::create_dir_all(&shadow_common).because(Problem::SandboxFiles)?;
        fs::create_dir_all(&shadow_git).because(Problem::SandboxFiles)?;

        for part in GIT_PARTS {
            let src = common.join(part);
            if src.exists() {
                check_no_reparse_point(&src)?;
                if src.is_dir() {
                    self.acl.add_traverse_ancestors(&src, &self.user_home);
                    self.acl.grant(src.clone(), AclAccess::ReadOnly, true);
                    create_junction(&shadow_common.join(part), &src)?;
                } else {
                    fs::copy(&src, shadow_common.join(part)).because(Problem::SandboxFiles)?;
                }
            }
        }
        for (src, dst) in [
            (common.join("config"), shadow_common.join("config")),
            (common.join("config.worktree"), shadow_common.join("config.worktree")),
            (git_dir.join("config.worktree"), shadow_git.join("config.worktree")),
        ] {
            if src.exists() {
                let safe = crate::git::safe_config(&src).await?;
                fs::write(&dst, safe).because(Problem::SandboxFiles)?;
            }
        }
        fs::write(shadow_git.join("commondir"), "../common\n").because(Problem::SandboxFiles)?;
        fs::write(shadow_git.join("gitdir"), format!("{}\n", link.display()))
            .because(Problem::SandboxFiles)?;
        for name in ["HEAD", "index"] {
            let src = git_dir.join(name);
            if src.is_file() {
                fs::copy(&src, shadow_git.join(name)).because(Problem::SandboxFiles)?;
            }
        }

        self.acl.add_traverse_ancestors(&worktree, &self.user_home);
        if writable {
            self.acl.grant(worktree.clone(), AclAccess::ReadWrite, true);
            self.acl.deny_write(link, false);
            self.acl.deny_delete_child(worktree.clone());
            self.acl.deny_delete_rename(worktree.clone());
        } else {
            self.acl.grant(worktree.clone(), AclAccess::ReadExecute, true);
        }
        self.env("GIT_DIR", &shadow_git);
        self.env("GIT_WORK_TREE", &worktree);
        self.chdir(&worktree);
        Ok(())
    }

    pub async fn checkout(&mut self, root: &Path, trees: Option<&Path>) -> Result<()> {
        let (common, git_dir, root) = crate::git::locate(root).await?;
        let (common, git_dir, root) =
            (clean_path(&common)?, clean_path(&git_dir)?, clean_path(&root)?);
        for p in [&root, &common, &git_dir] {
            check_no_reparse_point(p)?;
        }
        let runtime = clean_path(&self.tools.runtime_dir)?;
        let accounts = clean_path(&self.tools.accounts)?;
        for path in [&root, &common] {
            ensure!(!self.user_home.starts_with(path), Problem::HoldsHome);
            ensure!(!runtime.starts_with(path), Problem::HoldsRuntimeDir);
            ensure!(!accounts.starts_with(path), Problem::HoldsRuntimeDir);
        }
        let access = if trees.is_some() { AclAccess::ReadWrite } else { AclAccess::ReadExecute };
        for path in [&root, &common, &git_dir] {
            self.acl.add_traverse_ancestors(path, &self.user_home);
            self.acl.grant(path.clone(), access, true);
        }
        let link = root.join(".git");
        let mut linked = vec![];
        if trees.is_some() {
            check_no_reparse_point(&link)?;
            linked = protect_git(&common, &git_dir)?;
            for name in ["commondir", "hooks", "modules", "config", "config.worktree", "worktrees"]
            {
                check_no_reparse_point(&common.join(name))?;
            }
        }
        let writable_roots = [root.as_path(), common.as_path(), git_dir.as_path()];
        for dir in linked {
            let dir = clean_path(&dir)?;
            if dir == git_dir {
                for name in ["commondir", "gitdir"] {
                    let p = dir.join(name);
                    if p.exists() {
                        self.acl.deny_write(p.clone(), false);
                        self.protect_parent_chain(&p, &writable_roots);
                    }
                }
            } else if !trees.is_some_and(|trees| tree_of(&dir).starts_with(trees)) {
                self.acl.deny_write(dir.clone(), true);
                self.protect_parent_chain(&dir, &writable_roots);
            }
        }
        for name in ["commondir", "config", "config.worktree"] {
            let p = common.join(name);
            if p.exists() {
                self.acl.deny_write(p.clone(), false);
                self.protect_parent_chain(&p, &writable_roots);
            }
        }
        for name in ["hooks", "modules"] {
            let p = common.join(name);
            if p.exists() {
                self.acl.deny_write(p.clone(), true);
                self.protect_parent_chain(&p, &writable_roots);
            }
        }
        if git_dir != common {
            let p = git_dir.join("config.worktree");
            if p.exists() {
                self.acl.deny_write(p.clone(), false);
                self.protect_parent_chain(&p, &writable_roots);
            }
            self.acl.deny_delete_rename(git_dir.clone());
            self.protect_parent_chain(&git_dir, &writable_roots);
        }
        if link.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            self.acl.deny_delete_rename(link);
            self.acl.deny_delete_child(root.clone());
        } else if link.exists() {
            self.acl.deny_write(link, false);
            self.acl.deny_delete_child(root.clone());
        }
        self.acl.deny_delete_rename(root.clone());
        self.acl.deny_delete_rename(common.clone());
        self.acl.deny_delete_child(common.clone());
        let worktrees_dir = common.join("worktrees");
        if worktrees_dir.exists() {
            self.acl.deny_delete_rename(worktrees_dir.clone());
            self.acl.deny_delete_child(worktrees_dir);
        }
        if let Some(trees) = trees {
            fs::create_dir_all(trees).because(Problem::CannotCreate { path: trees.into() })?;
            let trees = clean_path(trees)?;
            check_no_reparse_point(&trees)?;
            self.acl.add_traverse_ancestors(&trees, &self.user_home);
            self.acl.grant(trees, AclAccess::ReadWrite, true);
            for (key, value) in crate::git::identity(&root).await {
                self.env(key, value);
            }
        }
        self.chdir(&root);
        Ok(())
    }

    pub async fn spawn(
        self,
        program: &[OsString],
        stdin: Stream,
        stdout: Stream,
        stderr: Stream,
    ) -> Result<Running> {
        let comspec = self
            .env
            .get("COMSPEC")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"));

        let resolved_program: Vec<OsString> = if let Some((first, rest)) = program.split_first() {
            let nodes = node_candidates(self.env.get("PATH").map(OsString::as_os_str));
            if let Some(mut prefix) =
                resolve_cmd_shim(Path::new(first), &nodes, Some(self.tools.shell.as_path()))
            {
                prefix.extend(rest.iter().cloned());
                prefix
            } else {
                program.to_vec()
            }
        } else {
            program.to_vec()
        };

        let (app, command_line) = build_command_line(&resolved_program, &comspec)?;
        let env_block = build_env_block(&self.env)?;
        let cwd = self.chdir.clone().unwrap_or_else(|| self.paths.home().to_path_buf());

        let container = AppContainer::create(&self.container_name)?;
        let raw_entries = self.acl.ordered_entries();
        let container_name = container.name().to_owned();
        let sid_string = container.sid_string().to_owned();
        let staging_bg = self.staging.clone();
        let journal_path_bg = self.journal_path.clone();

        struct CancelFlag(Arc<AtomicBool>);
        impl Drop for CancelFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_guard = CancelFlag(Arc::clone(&cancelled));

        let journal = tokio::task::spawn_blocking(move || -> Result<AclJournal> {
            let ordered: Vec<_> = raw_entries
                .into_iter()
                .filter(|entry| {
                    entry.access != AclAccess::TraverseOnly
                        || is_owned_by_current_user(&entry.path).unwrap_or(false)
                })
                .collect();
            let journal = AclJournal {
                container_name,
                sid: sid_string.clone(),
                staging: staging_bg,
                paths: AclPlan::touched_paths_from(&ordered),
            };
            journal.write_atomic(&journal_path_bg)?;
            for entry in &ordered {
                if cancelled.load(Ordering::Acquire) {
                    let _ = revert_journal(&journal, &journal_path_bg);
                    return Err(Problem::Cancelled.into());
                }
                if let Err(err) =
                    apply_acl_sid_string(&entry.path, &sid_string, entry.access, entry.inherit)
                {
                    let _ = revert_journal(&journal, &journal_path_bg);
                    return Err(err);
                }
            }
            if cancelled.load(Ordering::Acquire) {
                let _ = revert_journal(&journal, &journal_path_bg);
                return Err(Problem::Cancelled.into());
            }
            Ok(journal)
        })
        .await
        .because(Problem::SandboxDied)??;
        std::mem::forget(cancel_guard);

        let extra_tasks = if self.publish.is_some() { 1 } else { 0 };
        let job = match JobObject::create(self.quota, extra_tasks) {
            Ok(job) => job,
            Err(err) => {
                let _ = revert_journal(&journal, &self.journal_path);
                return Err(err);
            }
        };

        let relay = if let Some((host_port, inner_port)) = self.publish {
            match PublishRelay::start(&RelaySpec {
                host_port,
                inner_port,
                prefix: &self.relay_prefix,
                container: &container,
                job: &job,
                staging: &self.staging,
                base_env: &self.env,
                powershell: &self.tools.shell,
                comspec: &comspec,
            }) {
                Ok(relay) => Some(relay),
                Err(err) => {
                    drop(job);
                    let _ = revert_journal(&journal, &self.journal_path);
                    return Err(err);
                }
            }
        } else {
            None
        };

        let net = if self.publish.is_some() {
            NetAccess::ClientAndLocalServer
        } else if self.network {
            NetAccess::ClientOnly
        } else {
            NetAccess::None
        };

        let spawned = match spawn_in_appcontainer(
            &SpawnSpec {
                app: &app,
                command_line: &command_line,
                cwd: &cwd,
                env_block: &env_block,
                container: &container,
                job: &job,
                net,
            },
            stdin,
            stdout,
            stderr,
        ) {
            Ok(spawned) => spawned,
            Err(err) => {
                drop(relay);
                drop(job);
                let _ = revert_journal(&journal, &self.journal_path);
                return Err(err);
            }
        };

        if let Some(account) = &self.account {
            account.start_watcher();
        }

        Ok(Running {
            child: spawned.io,
            process: Some(spawned.process),
            job: Some(job),
            relay,
            _container: container,
            journal: Some(journal),
            journal_path: self.journal_path,
            account: self.account,
        })
    }
}

pub struct Running {
    pub child: ChildIo,
    process: Option<ProcessHandle>,
    job: Option<JobObject>,
    relay: Option<PublishRelay>,
    _container: AppContainer,
    journal: Option<AclJournal>,
    journal_path: PathBuf,
    account: Option<LiveAccount>,
}

impl Running {
    pub async fn wait(&mut self) -> Result<Option<i32>> {
        let process = self.process.take().because(Problem::SandboxFailed)?;
        let code = tokio::task::spawn_blocking(move || process.wait_exit())
            .await
            .because(Problem::SandboxDied)??;
        if self.job.as_ref().is_some_and(|j| j.hit_memory_limit() || j.hit_task_limit()) {
            return Ok(None);
        }
        Ok(code)
    }

    pub async fn finish(mut self) -> Result<()> {
        if let Some(mut relay) = self.relay.take() {
            relay.stop();
        }
        if let Some(job) = self.job.take() {
            let _ = tokio::task::spawn_blocking(move || job.terminate()).await;
        }
        if let Some(process) = self.process.take() {
            process.terminate();
            let _ = tokio::task::spawn_blocking(move || process.wait_exit()).await;
        }
        let sync_res = match self.account.take() {
            Some(account) => account.sync_sessions(),
            None => Ok(()),
        };
        let revert_res = match self.journal.take() {
            Some(journal) => {
                let path = self.journal_path.clone();
                tokio::task::spawn_blocking(move || revert_journal(&journal, &path))
                    .await
                    .because(Problem::SandboxDied)?
            }
            None => Ok(()),
        };
        sync_res?;
        revert_res
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(mut relay) = self.relay.take() {
            relay.stop();
        }
        if let Some(job) = self.job.take() {
            job.terminate();
            drop(job);
        }
        if let Some(process) = self.process.take() {
            process.terminate();
        }
        if let Some(account) = self.account.take() {
            let _ = account.sync_sessions();
        }
        if let Some(journal) = self.journal.take() {
            let _ = revert_journal(&journal, &self.journal_path);
        }
    }
}
