use std::{
    collections::{BTreeMap, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, DirBuilder, OpenOptions},
    io::{ErrorKind, PipeWriter, Write},
    net::IpAddr,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
        io::AsRawFd,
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
    fcntl::{FcntlArg, FdFlag, fcntl},
    sys::signal::{Signal, kill, killpg},
    unistd::{Pid, geteuid},
};
use stardust_core::Problem;
use tokio::process::Child;

use super::{
    Enforcement, Isolation, Quota, Stream, Tools,
    paths::PathMap,
    proxy::{FilteringProxy, NetworkPolicy},
    seatbelt::{
        MacRunRecord, SeatbeltPolicy, TrackedPid, format_runfile, parse_boottime_sec,
        parse_runfile, plan_kills, render,
    },
    shared::{
        GIT_PARTS, LiveAccount, agent_read_grants, protect_git, tree_of, validate_run_name,
    },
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

const SYSTEM_PATH: &[&str] = &[
    "/opt/homebrew/bin",
    "/opt/homebrew/sbin",
    "/usr/local/bin",
    "/usr/bin",
    "/bin",
    "/usr/sbin",
    "/sbin",
];

const MAX_SHORT_TMP_BYTES: usize = 56;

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
watch_fd=${10}
boot_time=${11}
temp_root=${12}
shift 12

ulimit -c 0 2>/dev/null || :
pgid=$$
pgid_lstart=$(LC_ALL=C /bin/ps -p "$pgid" -o lstart= 2>/dev/null | awk '{$1=$1; print}')
tracked=""
tracked_lines=""
child=""
child_lstart=""

collect_tree() {
    LC_ALL=C /bin/ps -axo pid=,ppid=,pgid=,rss=,lstart= 2>/dev/null | awk -v root="$1" -v pg="$2" -v prev="$3" '
    BEGIN {
        n = split(prev, a, ",")
        for (i = 1; i <= n; i++) if (a[i] != "") seen[a[i]] = 1
        seen[root] = 1
    }
    {
        pid[NR] = $1; ppid[NR] = $2; pgid_arr[NR] = $3; rss[NR] = $4
        ls = $5 " " $6 " " $7 " " $8 " " $9
        lstart[NR] = ls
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
        records = ""
        for (i = 1; i <= NR; i++) {
            if (pid[i] in seen) {
                total_rss += rss[i]
                count++
                list = (list == "" ? pid[i] : list "," pid[i])
                records = records "pid\t" pid[i] "\t" lstart[i] "\n"
            }
        }
        printf "%d %d %s\n%s", count, total_rss, list, records
    }'
}

save_runfile() {
    tmpf="${runfile}.tmp"
    {
        printf 'boot\t%s\n' "$boot_time"
        [ -n "$pgid_lstart" ] && printf 'pgid\t%s\t%s\n' "$pgid" "$pgid_lstart"
        [ -n "$child" ] && [ -n "$child_lstart" ] && printf 'child\t%s\t%s\n' "$child" "$child_lstart"
        printf 'staging\t%s\n' "$staging"
        [ -n "$temp_root" ] && printf 'temp\t%s\n' "$temp_root"
        [ -n "$tracked_lines" ] && printf '%s' "$tracked_lines"
    } > "$tmpf" && mv -f "$tmpf" "$runfile"
}

kill_children() {
    for p in $(printf '%s' "$tracked" | tr ',' ' '); do
        [ -n "$p" ] && [ "$p" != "$$" ] && kill -9 "$p" 2>/dev/null || :
    done
    [ -n "$child" ] && [ "$child" != "$$" ] && kill -9 "$child" 2>/dev/null || :
    [ -n "$watcher" ] && kill -9 "$watcher" 2>/dev/null || :
}

kill_all() {
    kill_children
    kill -9 -- -"$pgid" 2>/dev/null || :
}

daemon_dead() {
    printf '{"killed":"daemon"}\n' >> "$status"
    kill_children
    rm -f "$runfile" "${runfile}.tmp"
    rm -rf "$staging"
    [ -n "$temp_root" ] && rm -rf "$temp_root"
    kill -9 -- -"$pgid" 2>/dev/null || :
    exit 137
}

trap daemon_dead USR1

(cat <&"$watch_fd" >/dev/null 2>&1; kill -USR1 "$$" 2>/dev/null || :) &
watcher=$!
eval "exec ${watch_fd}<&-"

"$sandbox_exec" -f "$profile" -- "$@" &
child=$!
child_lstart=$(LC_ALL=C /bin/ps -p "$child" -o lstart= 2>/dev/null | awk '{$1=$1; print}')
tracked="$child"
[ -n "$child_lstart" ] && tracked_lines=$(printf 'pid\t%s\t%s\n' "$child" "$child_lstart")
save_runfile
printf '{"child-pid":%s}\n' "$child" >> "$status"

start=$(date +%s)
while kill -0 "$child" 2>/dev/null; do
    now=$(date +%s)
    if [ $((now - start)) -ge "$timeout_s" ]; then
        printf '{"killed":"timeout"}\n' >> "$status"
        kill_all
        exit 137
    fi
    raw=$(collect_tree "$child" "$pgid" "$tracked")
    header=$(printf '%s\n' "$raw" | head -n 1)
    body=$(printf '%s\n' "$raw" | tail -n +2)
    set -- $header
    count=${1:-0}
    rss=${2:-0}
    new_list=${3:-}
    if [ -n "$new_list" ]; then
        tracked="$new_list"
        tracked_lines="$body
"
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

fn current_boottime() -> Option<String> {
    let out = Command::new("/usr/sbin/sysctl").args(["-n", "kern.boottime"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_boottime_sec(&text)
}

fn process_lstart(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    let out = Command::new("/bin/ps")
        .env("LC_ALL", "C")
        .args(["-p", &pid.to_string(), "-o", "lstart="])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() { None } else { Some(text) }
}

fn kill_verified_record(record: &MacRunRecord) {
    let boot = current_boottime();
    let plan = plan_kills(record, boot.as_deref(), process_lstart);
    if let Some(pgid) = plan.pgid {
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
    }
    for pid in plan.pids {
        let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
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
        meta.is_dir()
            && !meta.is_symlink()
            && meta.uid() == geteuid().as_raw()
            && meta.permissions().mode() & 0o077 == 0,
        Problem::MustBePrivate { path: dir.into() }
    );
    Ok(dir)
}

fn short_temp_dir(staging: &Path, pid: u32, seq: u64) -> Result<(PathBuf, Option<PathBuf>)> {
    let local = staging.join("t");
    if local.as_os_str().len() <= MAX_SHORT_TMP_BYTES {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&local)
            .because(Problem::SandboxFiles)?;
        return Ok((local, None));
    }
    let uid = geteuid().as_raw();
    let user_tmp = PathBuf::from(format!("/private/tmp/sd-{uid}"));
    match DirBuilder::new().mode(0o700).create(&user_tmp) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => {
            return Err(e).because(Problem::SandboxFiles);
        }
        _ => {}
    }
    let meta = user_tmp.symlink_metadata().because(Problem::SandboxFiles)?;
    ensure!(
        meta.is_dir()
            && !meta.is_symlink()
            && meta.uid() == uid
            && meta.permissions().mode() & 0o077 == 0,
        Problem::MustBePrivate { path: user_tmp.into() }
    );
    let temp_root = user_tmp.join(format!("{pid}-{seq}"));
    let temp_dir = temp_root.join("t");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&temp_dir)
        .because(Problem::SandboxFiles)?;
    Ok((temp_dir, Some(temp_root)))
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
                kill_verified_record(&record);
                if let Some(staging) = record.staging {
                    let _ = fs::remove_dir_all(staging);
                }
                if let Some(temp_root) = record.temp_root {
                    let _ = fs::remove_dir_all(temp_root);
                }
            }
            let _ = fs::remove_file(&path);
        } else if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
    let user_tmp = PathBuf::from(format!("/private/tmp/sd-{}", geteuid().as_raw()));
    if let Ok(meta) = user_tmp.symlink_metadata()
        && meta.is_dir()
        && !meta.is_symlink()
        && meta.uid() == geteuid().as_raw()
        && let Ok(entries) = fs::read_dir(&user_tmp)
    {
        for entry in entries.flatten() {
            let _ = fs::remove_dir_all(entry.path());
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
    temp_root: Option<PathBuf>,
    runfile: PathBuf,
    paths: PathMap,
    policy: SeatbeltPolicy,
    env: BTreeMap<String, OsString>,
    chdir: Option<PathBuf>,
    network: bool,
    port: Option<u16>,
    account: Option<LiveAccount>,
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
        let pid = std::process::id();
        let base = physical(&private_dir(tools)?);
        let staging = base.join(format!("{pid}-{seq}"));
        for sub in ["", "home", "files", "git"] {
            let dir = if sub.is_empty() { staging.clone() } else { staging.join(sub) };
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .because(Problem::SandboxFiles)?;
        }
        let (temp_dir, temp_root) = short_temp_dir(&staging, pid, seq)?;
        let runfile = base.join(format!("{pid}-{seq}.run"));
        let paths = PathMap::direct_with_temp(staging.clone(), temp_dir);

        let home_phys = physical(&tools.home);
        let runtime_phys = physical(&tools.runtime_dir);
        let stardust_data = runtime_phys.join("stardust");
        let accounts_phys = physical(&tools.accounts);

        let mut policy = SeatbeltPolicy::default();
        policy.broad_deny_subpaths.extend([
            home_phys.clone(),
            home_phys.join("Library/Keychains"),
            stardust_data.clone(),
            accounts_phys,
            PathBuf::from("/private/tmp"),
            PathBuf::from("/private/var/folders"),
        ]);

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

        for secret in [
            "stardust.sock",
            "external.sock",
            "watch.sock",
            "stardust.db",
            "stardust.db-wal",
            "stardust.db-shm",
            "lock",
        ] {
            policy.protected_no_read_literals.push(stardust_data.join(secret));
        }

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
            temp_root,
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

    fn protect_parent_chain(&mut self, protected: &Path, writable_roots: &[&Path]) {
        let mut cur = protected.parent();
        while let Some(dir) = cur {
            if writable_roots.iter().any(|root| dir.starts_with(root)) {
                self.policy.protected_no_unlink_literals.push(physical(dir));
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
        self.policy.protected_no_write_literals.push(target.clone());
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

    pub fn shell_script(
        &mut self,
        script: &str,
        program: &Path,
        args: &[String],
    ) -> Result<Vec<OsString>> {
        Ok([self.tools.shell.as_os_str(), OsStr::new("-c"), OsStr::new(script)]
            .into_iter()
            .map(OsStr::to_owned)
            .chain([program.as_os_str().to_owned()])
            .chain(args.iter().map(OsString::from))
            .collect())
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

    pub fn publish(&mut self, port: u16) -> Result<u16> {
        self.port = Some(port);
        Ok(port)
    }

    pub fn agent(&mut self, program: &Path, launch: &Launch) -> Result<()> {
        let program = physical(program);
        let home_phys = physical(&self.tools.home);
        let runtime_phys = physical(&self.tools.runtime_dir);
        let stardust_data = runtime_phys.join("stardust");
        let accounts_phys = physical(&self.tools.accounts);
        let protected = [
            home_phys.as_path(),
            runtime_phys.as_path(),
            stardust_data.as_path(),
            accounts_phys.as_path(),
        ];
        let grants = agent_read_grants(&program, &protected);
        for f in grants.files {
            self.policy.read_literals.push(f);
        }
        for d in grants.dirs {
            self.policy.read_subpaths.push(d);
        }

        let staging_home = self.paths.home().to_path_buf();
        if let Some(account) = &launch.account {
            let staged = LiveAccount::stage(&staging_home, account, |link, target| {
                symlink(target, link).because(Problem::SandboxFiles)?;
                Ok(())
            })?;
            for dir in staged.live_rw_dirs {
                self.policy.write_subpaths.push(physical(&dir));
            }
            for file in staged.live_rw_files {
                self.policy.write_literals.push(physical(&file));
            }
            for fixed in staged.fixed_paths {
                let p = physical(&fixed);
                self.policy.protected_no_write_literals.push(p.clone());
                self.protect_parent_chain(&p, &[staging_home.as_path()]);
            }
            self.account = Some(staged.live);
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
            let p = physical(&dest);
            self.policy.protected_no_write_literals.push(p.clone());
            self.protect_parent_chain(&p, &[staging_home.as_path()]);
        }
        for (key, value) in &launch.env {
            let mapped = self.paths.map_env(&home_phys, key, value);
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

        if !worktree.starts_with(&repo) {
            self.policy.broad_deny_subpaths.push(physical(&repo));
        }
        self.policy.broad_deny_subpaths.push(physical(&common));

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
            self.policy.protected_no_read_literals.push(physical(&secret));
        }
        for secret_dir in [common.join("logs"), common.join("hooks"), common.join("modules")] {
            self.policy.protected_no_read_subpaths.push(physical(&secret_dir));
        }

        if writable {
            self.policy.write_subpaths.push(worktree.clone());
            self.policy.protected_no_unlink_literals.push(worktree.clone());
        } else {
            self.policy.read_subpaths.push(worktree.clone());
        }
        self.policy.protected_no_write_literals.push(physical(&link));
        self.policy.protected_no_write_subpaths.push(physical(&common));
        self.policy.protected_no_write_subpaths.push(physical(&git_dir));
        self.policy.protected_no_write_subpaths.push(physical(&self.staging.join("git")));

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
        let root_phys = physical(&root);
        let common_phys = physical(&common);
        let git_dir_phys = physical(&git_dir);
        for path in [&root_phys, &common_phys, &git_dir_phys] {
            if trees.is_some() {
                self.policy.write_subpaths.push(path.clone());
            } else {
                self.policy.read_subpaths.push(path.clone());
            }
        }
        let link = root.join(".git");
        let link_phys = physical(&link);
        let mut linked = vec![];
        if trees.is_some() {
            let moved = link.symlink_metadata().is_ok_and(|m| m.is_symlink());
            ensure!(!moved, Problem::LinkedGitFile { path: link.clone().into() });
            linked = protect_git(&common, &git_dir)?;
        }
        let writable_roots = [root_phys.as_path(), common_phys.as_path(), git_dir_phys.as_path()];
        for dir in linked {
            if dir == git_dir {
                for name in ["commondir", "gitdir"] {
                    let p = physical(&dir.join(name));
                    self.policy.protected_no_write_literals.push(p.clone());
                    self.protect_parent_chain(&p, &writable_roots);
                }
            } else if !trees.is_some_and(|trees| tree_of(&dir).starts_with(trees)) {
                let p = physical(&dir);
                self.policy.protected_no_write_subpaths.push(p.clone());
                self.protect_parent_chain(&p, &writable_roots);
            }
        }
        for name in ["commondir", "config", "config.worktree"] {
            let p = physical(&common.join(name));
            self.policy.protected_no_write_literals.push(p.clone());
            self.protect_parent_chain(&p, &writable_roots);
        }
        for name in ["hooks", "modules"] {
            let p = physical(&common.join(name));
            self.policy.protected_no_write_subpaths.push(p.clone());
            self.protect_parent_chain(&p, &writable_roots);
        }
        if git_dir != common {
            let p = physical(&git_dir.join("config.worktree"));
            self.policy.protected_no_write_literals.push(p.clone());
            self.protect_parent_chain(&p, &writable_roots);
            self.policy.protected_no_unlink_literals.push(git_dir_phys.clone());
        }
        if link.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            self.policy.protected_no_unlink_literals.push(link_phys);
        } else {
            self.policy.protected_no_write_literals.push(link_phys);
        }
        self.policy.protected_no_unlink_literals.push(root_phys);
        self.policy.protected_no_unlink_literals.push(common_phys);
        self.policy.protected_no_unlink_literals.push(physical(&common.join("worktrees")));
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

        let (watch_r, watch_w) = std::io::pipe().because(Problem::SandboxFailed)?;
        let watch_fd = watch_r.as_raw_fd();
        let boot_time = current_boottime().unwrap_or_default();
        let temp_root_arg = self
            .temp_root
            .as_ref()
            .map(|p| p.as_os_str().to_owned())
            .unwrap_or_default();

        let mut command = Command::new("/bin/sh");
        command.env_clear();
        for (key, value) in &self.env {
            command.env(key, value);
        }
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
            .arg(watch_fd.to_string())
            .arg(&boot_time)
            .arg(&temp_root_arg)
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
            close_fds::set_fds_cloexec(3, &[watch_fd]);
            fcntl(&watch_r, FcntlArg::F_SETFD(FdFlag::empty()))
                .because(Problem::SandboxFailed)?;
            let res = tokio::process::Command::from(command)
                .kill_on_drop(true)
                .spawn()
                .because(Problem::SandboxFailed);
            drop(watch_r);
            res?
        };
        let pgid = child.id().map(|id| id as i32).unwrap_or(0);
        let pgid_lstart = process_lstart(pgid).unwrap_or_default();
        if pgid > 0 && !pgid_lstart.is_empty() {
            let initial = MacRunRecord {
                boot_time: boot_time.clone(),
                pgid: TrackedPid { pid: pgid, lstart: pgid_lstart.clone() },
                child: TrackedPid { pid: pgid, lstart: pgid_lstart.clone() },
                pids: vec![TrackedPid { pid: pgid, lstart: pgid_lstart.clone() }],
                staging: Some(self.staging.clone()),
                temp_root: self.temp_root.clone(),
            };
            let _ = fs::write(&self.runfile, format_runfile(&initial));
        }
        if let Some(account) = &self.account {
            account.start_watcher();
        }
        Ok(Running {
            child,
            boot_time,
            pgid: TrackedPid { pid: pgid, lstart: pgid_lstart },
            status: status_path,
            marker: marker_path,
            runfile: self.runfile,
            staging: self.staging,
            temp_root: self.temp_root,
            account: self.account,
            liveness: Some(watch_w),
            _proxy: proxy,
            _name: self.name,
        })
    }
}

pub struct Running {
    pub child: Child,
    boot_time: String,
    pgid: TrackedPid,
    status: PathBuf,
    marker: PathBuf,
    runfile: PathBuf,
    staging: PathBuf,
    temp_root: Option<PathBuf>,
    account: Option<LiveAccount>,
    liveness: Option<PipeWriter>,
    _proxy: Option<FilteringProxy>,
    _name: String,
}

impl Running {
    fn terminate_verified(&self) {
        let mut record = fs::read_to_string(&self.runfile)
            .ok()
            .map(|text| parse_runfile(&text))
            .unwrap_or_default();
        if record.boot_time.is_empty() {
            record.boot_time = self.boot_time.clone();
        }
        if record.pgid.pid == 0 && self.pgid.pid > 0 {
            record.pgid = self.pgid.clone();
        }
        kill_verified_record(&record);
    }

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
        self.liveness.take();
        self.terminate_verified();
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
        let sync_res = match self.account.take() {
            Some(account) => account.sync_sessions(),
            None => Ok(()),
        };
        let _ = fs::remove_file(&self.runfile);
        let _ = fs::remove_dir_all(&self.staging);
        if let Some(temp_root) = &self.temp_root {
            let _ = fs::remove_dir_all(temp_root);
        }
        sync_res
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.liveness.take();
        self.terminate_verified();
        if let Some(account) = self.account.take() {
            let _ = account.sync_sessions();
        }
        let _ = fs::remove_file(&self.runfile);
        let _ = fs::remove_dir_all(&self.staging);
        if let Some(temp_root) = &self.temp_root {
            let _ = fs::remove_dir_all(temp_root);
        }
    }
}
