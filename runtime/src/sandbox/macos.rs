use std::{
    collections::{BTreeMap, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, DirBuilder, OpenOptions},
    io::{ErrorKind, Write},
    net::IpAddr,
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt, symlink},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, ensure};
use nix::{
    sys::signal::{Signal, kill, killpg},
    unistd::Pid,
};
use stardust_core::Problem;
use tokio::process::Child;

use super::{
    Enforcement, Isolation, Quota, Stream, Tools,
    paths::PathMap,
    proxy::{FilteringProxy, NetworkPolicy},
    seatbelt::{SeatbeltPolicy, render},
    shared::{GIT_PARTS, ShadowAccount, protect_git, tree_of, validate_run_name},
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
    ".opencode/bin",
    ".volta/bin",
    "go/bin",
];

const SYSTEM_PATH: &[&str] =
    &["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"];

const INNER_BOOT: &str = r#"marker=$1; shift; printf '1\n' > "$marker"; exec "$@""#;

const WATCHDOG_SCRIPT: &str = r#"
profile=$1
status=$2
runfile=$3
marker=$4
staging=$5
mem_kb=$6
max_tasks=$7
timeout_s=$8
sandbox_exec=$9
shift 9

daemon_pid="$STARDUST_DAEMON_PID"
unset STARDUST_DAEMON_PID
ulimit -c 0 2>/dev/null || :
pgid=$$
tracked=""

collect_tree() {
    ps -axo pid=,ppid=,pgid=,rss= 2>/dev/null | awk -v root="$1" -v pg="$2" -v prev="$3" '
    BEGIN {
        n = split(prev, a, ",")
        for (i = 1; i <= n; i++) if (a[i] != "") seen[a[i]] = 1
        seen[root] = 1
    }
    {
        pid[NR] = $1; ppid[NR] = $2; pgid_arr[NR] = $3; rss[NR] = $4
        if ($3 == pg) seen[$1] = 1
    }
    END {
        changed = 1
        while (changed) {
            changed = 0
            for (i = 1; i <= NR; i++) {
                if ((ppid[i] in seen) && !(pid[i] in seen)) {
                    seen[pid[i]] = 1
                    changed = 1
                }
            }
        }
        total_rss = 0
        count = 0
        list = ""
        for (i = 1; i <= NR; i++) {
            if (pid[i] in seen) {
                total_rss += rss[i]
                count++
                list = (list == "" ? pid[i] : list "," pid[i])
            }
        }
        print count, total_rss, list
    }'
}

save_runfile() {
    printf '%s\n%s\n%s\n%s\n' "$pgid" "$child" "$tracked" "$staging" > "$runfile"
}

kill_children() {
    for p in $(printf '%s' "$tracked" | tr ',' ' '); do
        [ -n "$p" ] && [ "$p" != "$$" ] && kill -9 "$p" 2>/dev/null || :
    done
    [ -n "$child" ] && [ "$child" != "$$" ] && kill -9 "$child" 2>/dev/null || :
}

kill_all() {
    kill_children
    kill -9 -- -"$pgid" 2>/dev/null || :
}

"$sandbox_exec" -f "$profile" -- "$@" &
child=$!
tracked="$child"
save_runfile
printf '{"child-pid":%s}\n' "$child" >> "$status"

start=$(date +%s)
while kill -0 "$child" 2>/dev/null; do
    if [ -n "$daemon_pid" ] && ! kill -0 "$daemon_pid" 2>/dev/null; then
        printf '{"killed":"daemon"}\n' >> "$status"
        kill_all
        rm -f "$runfile"
        rm -rf "$staging"
        exit 137
    fi
    now=$(date +%s)
    if [ $((now - start)) -ge "$timeout_s" ]; then
        printf '{"killed":"timeout"}\n' >> "$status"
        kill_all
        exit 137
    fi
    info=$(collect_tree "$child" "$pgid" "$tracked")
    set -- $info
    count=${1:-0}
    rss=${2:-0}
    new_list=${3:-}
    if [ -n "$new_list" ]; then
        tracked="$new_list"
        save_runfile
    fi
    if [ "$mem_kb" -gt 0 ] && [ "$rss" -gt "$mem_kb" ]; then
        printf '{"oom":true}\n' >> "$status"
        kill_all
        exit 137
    fi
    if [ "$max_tasks" -gt 0 ] && [ "$count" -gt "$max_tasks" ]; then
        printf '{"tasks":true}\n' >> "$status"
        kill_all
        exit 137
    fi
    sleep 0.15
done

wait "$child"
rc=$?
printf '{"exit-code":%s}\n' "$rc" >> "$status"
kill_children
exit "$rc"
"#;

pub const ISOLATES: bool = true;

pub const ISOLATION: Isolation = Isolation {
    memory: Enforcement::Watchdog,
    tasks: Enforcement::Watchdog,
    time: Enforcement::Watchdog,
};

#[derive(Debug, Default)]
struct RunRecord {
    pgid: i32,
    pid: i32,
    pids: Vec<i32>,
    staging: Option<PathBuf>,
}

fn parse_runfile(text: &str) -> RunRecord {
    let mut lines = text.lines();
    let pgid = lines.next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    let pid = lines.next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    let pids = lines
        .next()
        .unwrap_or_default()
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    let staging = lines.next().filter(|s| !s.is_empty()).map(PathBuf::from);
    RunRecord { pgid, pid, pids, staging }
}

fn kill_record(record: &RunRecord) {
    if record.pgid > 0 {
        let _ = killpg(Pid::from_raw(record.pgid), Signal::SIGKILL);
    }
    if record.pid > 0 {
        let _ = kill(Pid::from_raw(record.pid), Signal::SIGKILL);
    }
    for &pid in &record.pids {
        if pid > 0 {
            let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
        }
    }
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

fn physical(path: &Path) -> PathBuf {
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        return physical(parent).join(name);
    }
    path.to_path_buf()
}

pub fn cleanup_stale(tools: &Tools) -> Result<()> {
    let dir = private_dir(tools)?;
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "run") {
            if let Ok(text) = fs::read_to_string(&path) {
                let record = parse_runfile(&text);
                kill_record(&record);
                if let Some(staging) = record.staging {
                    let _ = fs::remove_dir_all(staging);
                }
            }
            let _ = fs::remove_file(&path);
        } else if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
    Ok(())
}

fn path_variable(home: &Path) -> Result<OsString> {
    let tools: Vec<PathBuf> = HOME_TOOLS.iter().map(|t| home.join(t)).collect();
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let mut path: Vec<PathBuf> = std::env::split_paths(&inherited)
        .filter(|p| tools.iter().any(|t| p.starts_with(t)))
        .chain([home.join(".cargo/bin"), home.join(".local/bin")])
        .chain(SYSTEM_PATH.iter().map(PathBuf::from))
        .collect();
    let mut seen = HashSet::new();
    path.retain(|p| seen.insert(p.clone()));
    Ok(std::env::join_paths(path)?)
}

fn local_interface_ips() -> Vec<IpAddr> {
    let Ok(output) = Command::new("/sbin/ifconfig").output() else {
        return vec![];
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut found = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let token = trimmed
            .strip_prefix("inet ")
            .or_else(|| trimmed.strip_prefix("inet6 "))
            .and_then(|rest| rest.split_whitespace().next())
            .map(|raw| raw.split('%').next().unwrap_or(raw));
        if let Some(raw) = token
            && let Ok(ip) = raw.parse::<IpAddr>()
            && !found.contains(&ip)
        {
            found.push(ip);
        }
    }
    found
}

pub struct Sandbox {
    tools: Tools,
    name: String,
    quota: Quota,
    staging: PathBuf,
    runfile: PathBuf,
    paths: PathMap,
    policy: SeatbeltPolicy,
    env: BTreeMap<String, OsString>,
    chdir: Option<PathBuf>,
    network: bool,
    port: Option<u16>,
    account: Option<ShadowAccount>,
}

impl Sandbox {
    pub fn new(tools: &Tools, name: &str, quota: Quota) -> Result<Self> {
        validate_run_name(name)?;
        ensure!(
            tools.sandbox_exec.is_file(),
            Problem::MissingProgram {
                program: tools.sandbox_exec.display().to_string(),
                package: "macOS Seatbelt".into(),
            }
        );
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let base = physical(&private_dir(tools)?);
        let staging = base.join(format!("{name}-{}-{seq}", std::process::id()));
        for sub in ["", "home", "tmp", "files", "git"] {
            let dir = if sub.is_empty() { staging.clone() } else { staging.join(sub) };
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .because(Problem::SandboxFiles)?;
        }
        let runfile = base.join(format!("{name}-{}-{seq}.run", std::process::id()));
        let paths = PathMap::direct(staging.clone());
        let mut policy = SeatbeltPolicy::default();
        if Path::new("/opt/homebrew").is_dir() {
            policy.read_subpaths.push(PathBuf::from("/opt/homebrew"));
        }
        if Path::new("/Applications/Xcode.app").is_dir() {
            policy.read_subpaths.push(PathBuf::from("/Applications/Xcode.app"));
        }
        policy.write_subpaths.push(paths.home().to_path_buf());
        policy.write_subpaths.push(paths.temp().to_path_buf());
        policy.read_subpaths.push(staging.join("files"));
        policy.read_subpaths.push(staging.join("git"));
        policy.unix_socket_subpath = Some(paths.temp().to_path_buf());

        let home_phys = physical(&tools.home);
        policy.deny_read_subpaths.push(home_phys.join("Library/Keychains"));
        policy.deny_read_subpaths.push(physical(&tools.runtime_dir).join("stardust"));
        policy.deny_read_subpaths.push(physical(&tools.accounts));

        let mut env = BTreeMap::new();
        for (key, value) in [
            ("PATH", OsString::from("/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")),
            ("LANG", OsString::from("C.UTF-8")),
            ("TERM", OsString::from("dumb")),
            ("HOME", paths.home().as_os_str().to_owned()),
            ("TMPDIR", paths.temp().as_os_str().to_owned()),
            ("TEMP", paths.temp().as_os_str().to_owned()),
            ("TMP", paths.temp().as_os_str().to_owned()),
            ("DARWIN_USER_TEMP_DIR", paths.temp().as_os_str().to_owned()),
            ("SHELL", OsString::from("/bin/sh")),
            ("GIT_OPTIONAL_LOCKS", OsString::from("0")),
            ("GIT_TERMINAL_PROMPT", OsString::from("0")),
            ("STARDOME_AGENT", OsString::from("1")),
        ] {
            env.insert(key.into(), value);
        }

        Ok(Self {
            tools: tools.clone(),
            name: name.into(),
            quota,
            staging,
            runfile,
            paths,
            policy,
            env,
            chdir: None,
            network: false,
            port: None,
            account: None,
        })
    }

    pub fn home(&self) -> &Path {
        self.paths.home()
    }

    pub fn env(&mut self, key: &str, value: impl AsRef<OsStr>) {
        self.env.insert(key.into(), value.as_ref().to_owned());
    }

    pub fn chdir(&mut self, path: &Path) {
        self.chdir = Some(physical(path));
    }

    pub fn allow_read(&mut self, path: &Path) -> Result<()> {
        let p = physical(path);
        if p.is_dir() {
            self.policy.read_subpaths.push(p);
        } else {
            self.policy.read_literals.push(p);
        }
        Ok(())
    }

    pub fn keep(&mut self, own: &Path, home_relative: &Path) -> Result<()> {
        let own = physical(own);
        let link_path = self.paths.home_target(home_relative);
        if let Some(parent) = link_path.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .because(Problem::SandboxFiles)?;
        }
        if link_path.symlink_metadata().is_ok() {
            if link_path.is_dir() && !link_path.is_symlink() {
                fs::remove_dir_all(&link_path).because(Problem::SandboxFiles)?;
            } else {
                fs::remove_file(&link_path).because(Problem::SandboxFiles)?;
            }
        }
        symlink(&own, &link_path).because(Problem::SandboxFiles)?;
        self.policy.write_subpaths.push(own);
        Ok(())
    }

    pub fn stage_file(&mut self, name: &str, content: &[u8]) -> Result<PathBuf> {
        let target = self.paths.staged_file(name);
        if let Some(parent) = target.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .because(Problem::SandboxFiles)?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&target)
            .because(Problem::SandboxFiles)?;
        file.write_all(content).because(Problem::SandboxFiles)?;
        file.set_permissions(fs::Permissions::from_mode(0o400))
            .because(Problem::SandboxFiles)?;
        self.policy.read_literals.push(target.clone());
        self.policy.deny_write_literals.push(target.clone());
        Ok(target)
    }

    pub fn expose_read_only(&mut self, real: &Path, virtual_path: &Path) -> Result<PathBuf> {
        let real = physical(real);
        let target = self.paths.read_only_target(&real, virtual_path);
        self.allow_read(&real)?;
        Ok(target)
    }

    pub fn hide_file(&mut self, _: &Path) -> Result<()> {
        Ok(())
    }

    pub fn shell_file(&self, script: &Path) -> Vec<OsString> {
        vec![self.tools.shell.as_os_str().to_owned(), script.as_os_str().to_owned()]
    }

    pub fn shell_script(&self, script: &str, program: &Path, args: &[String]) -> Vec<OsString> {
        [self.tools.shell.as_os_str(), OsStr::new("-c"), OsStr::new(script)]
            .into_iter()
            .map(OsStr::to_owned)
            .chain([program.as_os_str().to_owned()])
            .chain(args.iter().map(OsString::from))
            .collect()
    }

    pub fn developer(&mut self) -> Result<()> {
        self.network = true;
        let home = physical(&self.tools.home);
        for tool in HOME_TOOLS {
            let dir = home.join(tool);
            if dir.exists() {
                self.policy.read_subpaths.push(physical(&dir));
            }
        }
        let user = std::env::var_os("USER").unwrap_or_else(|| "stardust".into());
        self.env("PATH", path_variable(&home)?);
        self.env("USER", &user);
        self.env("LOGNAME", &user);
        Ok(())
    }

    pub fn publish(&mut self, port: u16) -> Result<()> {
        self.port = Some(port);
        Ok(())
    }

    pub fn agent(&mut self, program: &Path, launch: &Launch) -> Result<()> {
        let program = physical(program);
        self.policy.read_literals.push(program.clone());
        if let Some(parent) = program.parent() {
            let is_pkg = parent.components().any(|c| {
                matches!(c.as_os_str().to_str(), Some("node_modules" | "versions" | "Cellar" | "libexec"))
            });
            if is_pkg {
                self.policy.read_subpaths.push(parent.to_path_buf());
            }
        }
        if let Some(account) = &launch.account {
            let (shadow, fixed_paths) = ShadowAccount::stage(self.paths.home(), account)?;
            for fixed in fixed_paths {
                self.policy.deny_write_literals.push(physical(&fixed));
            }
            self.account = Some(shadow);
        }
        for (target, content) in &launch.files {
            let dest = self.paths.home_target(Path::new(target));
            if let Some(parent) = dest.parent() {
                DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)
                    .because(Problem::SandboxFiles)?;
            }
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&dest)
                .because(Problem::SandboxFiles)?;
            file.write_all(content).because(Problem::SandboxFiles)?;
            file.set_permissions(fs::Permissions::from_mode(0o400))
                .because(Problem::SandboxFiles)?;
            self.policy.deny_write_literals.push(physical(&dest));
        }
        let real_home = physical(&self.tools.home);
        for (key, value) in &launch.env {
            let mapped = self.paths.map_env(&real_home, key, value);
            let mapped = self.paths.map_env(&self.tools.home, key, &mapped);
            self.env(key, mapped);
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
        let home_phys = physical(&self.tools.home);
        let runtime_phys = physical(&self.tools.runtime_dir);
        let accounts_phys = physical(&self.tools.accounts);
        for path in [&repo, &common, &worktree] {
            ensure!(!home_phys.starts_with(path), Problem::HoldsHome);
            ensure!(!runtime_phys.starts_with(path), Problem::HoldsRuntimeDir);
            ensure!(!accounts_phys.starts_with(path), Problem::HoldsRuntimeDir);
        }
        ensure!(
            !repo.starts_with(&worktree) && !common.starts_with(&worktree),
            Problem::HoldsRepository { path: worktree.into() }
        );

        let shadow_common = self.staging.join("git/common");
        let shadow_git = self.staging.join("git/worktree");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&shadow_common)
            .because(Problem::SandboxFiles)?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&shadow_git)
            .because(Problem::SandboxFiles)?;

        for part in GIT_PARTS {
            let src = common.join(part);
            if src.exists() {
                let phys = physical(&src);
                if phys.is_dir() {
                    self.policy.read_subpaths.push(phys.clone());
                    symlink(&phys, shadow_common.join(part)).because(Problem::SandboxFiles)?;
                } else {
                    self.policy.read_literals.push(phys.clone());
                    fs::copy(&phys, shadow_common.join(part)).because(Problem::SandboxFiles)?;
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

        self.policy.read_subpaths.push(physical(&git_dir));
        for secret in [
            common.join("config"),
            common.join("config.worktree"),
            git_dir.join("config.worktree"),
            common.join("FETCH_HEAD"),
            common.join("credentials"),
        ] {
            self.policy.deny_read_literals.push(physical(&secret));
        }
        for secret_dir in [common.join("logs"), common.join("hooks"), common.join("modules")] {
            self.policy.deny_read_subpaths.push(physical(&secret_dir));
        }
        if !worktree.starts_with(&repo) {
            self.policy.deny_read_subpaths.push(physical(&repo));
        }

        if writable {
            self.policy.write_subpaths.push(worktree.clone());
        } else {
            self.policy.read_subpaths.push(worktree.clone());
        }
        self.policy.deny_write_literals.push(physical(&link));
        self.policy.deny_write_subpaths.push(physical(&common));
        self.policy.deny_write_subpaths.push(physical(&git_dir));
        self.policy.deny_write_subpaths.push(physical(&self.staging.join("git")));

        self.env("GIT_DIR", &shadow_git);
        self.env("GIT_WORK_TREE", &worktree);
        self.chdir(&worktree);
        Ok(())
    }

    pub async fn checkout(&mut self, root: &Path, trees: Option<&Path>) -> Result<()> {
        let (common, git_dir, root) = crate::git::locate(root).await?;
        let home_phys = physical(&self.tools.home);
        let runtime_phys = physical(&self.tools.runtime_dir);
        let accounts_phys = physical(&self.tools.accounts);
        for path in [&root, &common] {
            ensure!(!home_phys.starts_with(path), Problem::HoldsHome);
            ensure!(!runtime_phys.starts_with(path), Problem::HoldsRuntimeDir);
            ensure!(!accounts_phys.starts_with(path), Problem::HoldsRuntimeDir);
        }
        for path in [&root, &common, &git_dir] {
            if trees.is_some() {
                self.policy.write_subpaths.push(physical(path));
            } else {
                self.policy.read_subpaths.push(physical(path));
            }
        }
        let link = root.join(".git");
        let mut linked = vec![];
        if trees.is_some() {
            let moved = link.symlink_metadata().is_ok_and(|m| m.is_symlink());
            ensure!(!moved, Problem::LinkedGitFile { path: link.into() });
            linked = protect_git(&common, &git_dir)?;
        }
        for dir in linked {
            if dir == git_dir {
                self.policy.deny_write_literals.push(physical(&dir.join("commondir")));
                self.policy.deny_write_literals.push(physical(&dir.join("gitdir")));
            } else if !trees.is_some_and(|trees| tree_of(&dir).starts_with(trees)) {
                self.policy.deny_write_subpaths.push(physical(&dir));
            }
        }
        for name in ["commondir", "config", "config.worktree"] {
            self.policy.deny_write_literals.push(physical(&common.join(name)));
        }
        for name in ["hooks", "modules"] {
            self.policy.deny_write_subpaths.push(physical(&common.join(name)));
        }
        if git_dir != common {
            self.policy.deny_write_literals.push(physical(&git_dir.join("config.worktree")));
        }
        self.policy.deny_write_literals.push(physical(&link));
        self.policy.deny_write_literals.push(physical(&common.join("worktrees")));
        if let Some(trees) = trees {
            fs::create_dir_all(trees).because(Problem::CannotCreate { path: trees.into() })?;
            self.policy.write_subpaths.push(physical(trees));
            for (key, value) in crate::git::identity(&root).await {
                self.env(key, value);
            }
        }
        self.chdir(&root);
        Ok(())
    }

    pub async fn spawn(
        mut self,
        program: &[OsString],
        stdin: Stream,
        stdout: Stream,
        stderr: Stream,
    ) -> Result<Running> {
        let proxy = if self.network {
            let policy = NetworkPolicy { host_ips: local_interface_ips() };
            let proxy = FilteringProxy::start(policy).await?;
            let http = proxy.http_url();
            let socks = proxy.socks_url();
            for (k, v) in [
                ("HTTP_PROXY", http.as_str()),
                ("HTTPS_PROXY", http.as_str()),
                ("http_proxy", http.as_str()),
                ("https_proxy", http.as_str()),
                ("ALL_PROXY", socks.as_str()),
                ("all_proxy", socks.as_str()),
                ("NO_PROXY", ""),
                ("no_proxy", ""),
                ("NODE_USE_ENV_PROXY", "1"),
            ] {
                self.env(k, v);
            }
            self.policy.proxy_ports = Some((proxy.http_port(), proxy.socks_port()));
            Some(proxy)
        } else {
            None
        };
        self.policy.publish_port = self.port;

        let profile_text = render(&self.policy).because(Problem::SandboxProfile)?;
        let profile_path = self.staging.join("profile.sb");
        let status_path = self.staging.join("status.json");
        let marker_path = self.paths.temp().join(".stardust-started");
        let watchdog_path = self.staging.join("watchdog.sh");
        fs::write(&profile_path, profile_text).because(Problem::SandboxFiles)?;
        fs::write(&status_path, "").because(Problem::SandboxFiles)?;
        fs::write(&watchdog_path, WATCHDOG_SCRIPT).because(Problem::SandboxFiles)?;
        fs::set_permissions(&profile_path, fs::Permissions::from_mode(0o400))
            .because(Problem::SandboxFiles)?;
        fs::set_permissions(&watchdog_path, fs::Permissions::from_mode(0o700))
            .because(Problem::SandboxFiles)?;

        let mut command = Command::new("/bin/sh");
        command.env_clear();
        for (key, value) in &self.env {
            command.env(key, value);
        }
        command.env("STARDUST_DAEMON_PID", std::process::id().to_string());
        if let Some(dir) = &self.chdir {
            command.current_dir(dir);
        } else {
            command.current_dir(self.paths.home());
        }
        let mem_kb = self.quota.memory_mb.saturating_mul(1024);
        let timeout_s = self.quota.timeout_secs.saturating_add(60);
        command
            .arg(&watchdog_path)
            .arg(&profile_path)
            .arg(&status_path)
            .arg(&self.runfile)
            .arg(&marker_path)
            .arg(&self.staging)
            .arg(mem_kb.to_string())
            .arg(self.quota.max_tasks.to_string())
            .arg(timeout_s.to_string())
            .arg(&self.tools.sandbox_exec)
            .args(["/bin/sh", "-c", INNER_BOOT, "sh"])
            .arg(&marker_path)
            .args(program)
            .stdin(Stdio::from(stdin))
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr))
            .process_group(0);

        static SPAWNING: Mutex<()> = Mutex::new(());
        let child = {
            let _lock = SPAWNING.lock();
            close_fds::set_fds_cloexec(3, &[]);
            tokio::process::Command::from(command)
                .kill_on_drop(true)
                .spawn()
                .because(Problem::SandboxFailed)?
        };
        let pgid = child.id().map(|id| id as i32).unwrap_or(0);
        if pgid > 0 {
            let record = format!("{pgid}\n{pgid}\n{pgid}\n{}\n", self.staging.display());
            let _ = fs::write(&self.runfile, record);
        }
        Ok(Running {
            child,
            pgid,
            status: status_path,
            marker: marker_path,
            runfile: self.runfile,
            staging: self.staging,
            account: self.account,
            _proxy: proxy,
            _name: self.name,
        })
    }
}

pub struct Running {
    pub child: Child,
    pgid: i32,
    status: PathBuf,
    marker: PathBuf,
    runfile: PathBuf,
    staging: PathBuf,
    account: Option<ShadowAccount>,
    _proxy: Option<FilteringProxy>,
    _name: String,
}

impl Running {
    pub async fn wait(&mut self) -> Result<Option<i32>> {
        let status = self.child.wait().await?;
        let (mut code, mut oom, mut killed) = (None, false, false);
        if let Ok(bytes) = fs::read(&self.status) {
            for line in bytes.split(|b| *b == b'\n') {
                let Ok(event) = serde_json::from_slice::<serde_json::Value>(line) else {
                    continue;
                };
                code = code.or(event["exit-code"].as_i64().and_then(|c| c.try_into().ok()));
                oom |= event["oom"].as_bool() == Some(true);
                killed |= event["killed"].is_string() || event["tasks"].as_bool() == Some(true);
            }
        }
        if oom || killed {
            return Ok(None);
        }
        let started = self.marker.is_file();
        ensure!(started, Problem::SandboxFailed);
        Ok(code.or_else(|| status.code()))
    }

    pub async fn finish(mut self) -> Result<()> {
        if self.pgid > 0 {
            let _ = killpg(Pid::from_raw(self.pgid), Signal::SIGKILL);
        }
        if let Ok(text) = fs::read_to_string(&self.runfile) {
            kill_record(&parse_runfile(&text));
        }
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
        if let Some(account) = self.account.take() {
            let _ = account.sync_back();
        }
        let _ = fs::remove_file(&self.runfile);
        let _ = fs::remove_dir_all(&self.staging);
        Ok(())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.pgid > 0 {
            let _ = killpg(Pid::from_raw(self.pgid), Signal::SIGKILL);
        }
        if let Ok(text) = fs::read_to_string(&self.runfile) {
            kill_record(&parse_runfile(&text));
        }
        let _ = fs::remove_file(&self.runfile);
        let _ = fs::remove_dir_all(&self.staging);
    }
}
