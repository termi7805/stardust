use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::Result;
use stardust_core::Problem;
use stardust_system::{files, programs};

use super::{
    Quota, Stream, Tools,
    shared::{LiveAccount, validate_run_name},
};
use crate::{accounts, engines::Launch, keychain, problem::Because};

static COUNTER: AtomicU64 = AtomicU64::new(1);

const STRIPPED_KEYS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
];

pub(crate) struct DirectSandbox {
    tools: Tools,
    #[cfg_attr(not(windows), allow(dead_code))]
    quota: Quota,
    #[cfg_attr(windows, allow(dead_code))]
    tag: String,
    staging: PathBuf,
    staged_home: PathBuf,
    staged_files: PathBuf,
    staged_tmp: PathBuf,
    cwd: PathBuf,
    env: BTreeMap<OsString, OsString>,
    strip_keys: bool,
    #[cfg_attr(windows, allow(dead_code))]
    shared: bool,
    private: bool,
    live_account: Option<LiveAccount>,
}

impl DirectSandbox {
    pub fn private(tools: &Tools, name: &str, quota: Quota) -> Result<Self> {
        let mut direct = Self::new(tools, name, quota)?;
        direct.private = true;
        direct.cwd = direct.staged_home.clone();
        let (home, tmp) = (direct.staged_home.clone(), direct.staged_tmp.clone());
        for (key, value) in base_env() {
            direct.env(key, value);
        }
        for key in ["HOME", "USERPROFILE"] {
            direct.env(key, home.clone());
        }
        for key in ["TMP", "TEMP", "TMPDIR"] {
            direct.env(key, tmp.clone());
        }
        for (key, folder) in [("APPDATA", "AppData/Roaming"), ("LOCALAPPDATA", "AppData/Local")] {
            let folder = home.join(folder);
            files::private_folder(&folder).because(Problem::SandboxFiles)?;
            if cfg!(windows) {
                direct.env(key, folder);
            }
        }
        Ok(direct)
    }

    pub fn apart(tools: &Tools, name: &str, quota: Quota) -> Result<Self> {
        let mut direct = Self::new(tools, name, quota)?;
        direct.cwd = tools.runtime_dir.join("stardust-direct");
        Ok(direct)
    }

    pub fn home(&self) -> &Path {
        &self.staged_home
    }

    pub fn files(&self) -> &Path {
        &self.staged_files
    }

    pub fn chdir(&mut self, folder: &Path) {
        self.cwd = folder.to_owned();
    }

    pub fn new(tools: &Tools, name: &str, quota: Quota) -> Result<Self> {
        validate_run_name(name)?;
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tag = format!("stardust-direct-{pid}-{seq}");
        let root = tools.runtime_dir.join("stardust-direct");
        files::private_folder(&root).because(Problem::SandboxFiles)?;
        let staging = root.join(format!("{name}-{pid}-{seq}"));
        let staged_home = staging.join("home");
        let staged_files = staging.join("files");
        let staged_tmp = staging.join("tmp");
        for dir in [&staging, &staged_home, &staged_files, &staged_tmp] {
            files::private_folder(dir).because(Problem::SandboxFiles)?;
        }
        let mut env = BTreeMap::new();
        env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
        env.insert("STARDOME_AGENT".into(), "1".into());
        env.insert("STARDUST_RUN_TAG".into(), tag.clone().into());
        Ok(Self {
            tools: tools.clone(),
            quota,
            tag,
            staging,
            staged_home,
            staged_files,
            staged_tmp,
            cwd: std::env::current_dir().unwrap_or_else(|_| tools.home.clone()),
            env,
            strip_keys: cfg!(windows),
            shared: false,
            private: false,
            live_account: None,
        })
    }

    pub fn developer(&mut self) -> Result<()> {
        Ok(())
    }

    pub fn publish(&mut self, host_port: u16) -> Result<u16> {
        Ok(host_port)
    }

    pub fn env(&mut self, name: impl Into<OsString>, value: impl Into<OsString>) {
        self.env.insert(name.into(), value.into());
    }

    pub fn stage_file(&mut self, name: &str, content: &[u8]) -> Result<PathBuf> {
        let name = match name {
            super::paths::SCRIPT_NAME if cfg!(windows) => "orden.ps1",
            _ => name,
        };
        let dest = self.staged_files.join(name);
        if let Some(parent) = dest.parent() {
            files::private_folder(parent).because(Problem::SandboxFiles)?;
        }
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        files::private_file(&mut opts);
        let mut file = opts.open(&dest).because(Problem::SandboxFiles)?;
        #[cfg(windows)]
        {
            let data = if name.ends_with(".ps1") {
                super::win_plan::with_utf8_bom(content)
            } else {
                content.to_vec()
            };
            file.write_all(&data).because(Problem::SandboxFiles)?;
        }
        #[cfg(not(windows))]
        {
            file.write_all(content).because(Problem::SandboxFiles)?;
        }
        Ok(dest)
    }

    pub fn shell_file(&self, script: &Path) -> Vec<OsString> {
        #[cfg(windows)]
        {
            super::win_plan::build_powershell_file_args(&self.tools.shell, script)
        }
        #[cfg(not(windows))]
        {
            vec![self.tools.shell.clone().into(), script.as_os_str().to_owned()]
        }
    }

    pub fn shell_script(
        &mut self,
        script: &str,
        program: &Path,
        args: &[String],
    ) -> Result<Vec<OsString>> {
        #[cfg(windows)]
        {
            let path = self.stage_file("inline.ps1", script.as_bytes())?;
            let mut full = super::win_plan::build_powershell_file_args(&self.tools.shell, &path);
            full.push(program.as_os_str().to_owned());
            full.extend(args.iter().map(OsString::from));
            Ok(full)
        }
        #[cfg(not(windows))]
        {
            let mut full = vec![
                self.tools.shell.clone().into(),
                OsString::from("-c"),
                OsString::from(script),
                program.as_os_str().to_owned(),
            ];
            full.extend(args.iter().map(OsString::from));
            Ok(full)
        }
    }

    pub fn agent(&mut self, program: &Path, launch: &Launch) -> Result<()> {
        (self.strip_keys, self.shared) = (true, launch.shared_session);
        let mut uses_gemini_home = false;
        let mut uses_opencode_xdg = false;

        if let Some(account) = &launch.account {
            let staged = LiveAccount::stage(&self.staged_home, account, link_dir)?;
            self.live_account = Some(staged.live);
            match account.target {
                ".stardust" => {
                    self.env(
                        "CLAUDE_CONFIG_DIR",
                        self.staged_home.join(".stardust/.claude").into_os_string(),
                    );
                    self.env(
                        "ANTHROPIC_CONFIG_DIR",
                        self.staged_home.join(".stardust/.anthropic").into_os_string(),
                    );
                }
                ".codex" => {
                    self.env("CODEX_HOME", self.staged_home.join(".codex").into_os_string());
                }
                ".gemini" => {
                    uses_gemini_home = true;
                }
                _ => {}
            }
        }

        for (rel, content) in &launch.files {
            if rel.starts_with(".gemini/") {
                uses_gemini_home = true;
            }
            if rel.starts_with(".config/opencode") || rel.starts_with(".local/share/opencode") {
                uses_opencode_xdg = true;
            }
            let dest = self.staged_home.join(rel);
            if let Some(parent) = dest.parent() {
                files::private_folder(parent).because(Problem::SandboxFiles)?;
            }
            let mut opts = OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            files::private_file(&mut opts);
            let mut file = opts.open(&dest).because(Problem::SandboxFiles)?;
            file.write_all(content).because(Problem::SandboxFiles)?;
        }

        if uses_opencode_xdg {
            self.env("XDG_CONFIG_HOME", self.staged_home.join(".config").into_os_string());
            self.env("XDG_DATA_HOME", self.staged_home.join(".local/share").into_os_string());
        }
        if uses_gemini_home {
            self.env("HOME", self.staged_home.clone().into_os_string());
            #[cfg(windows)]
            self.env("USERPROFILE", self.staged_home.clone().into_os_string());
        }

        for (name, value) in &launch.env {
            let rewritten = self.rewrite_env(name, value);
            self.env(*name, rewritten);
        }
        if cfg!(target_os = "macos") {
            let stand_in = match launch.without_keychain {
                true => Some(keychain::stand_in(&self.staged_files.join("keychain"))?),
                false => None,
            };
            let own = self.env.get(OsStr::new("PATH")).cloned();
            let path = own.or_else(|| std::env::var_os("PATH")).unwrap_or_default();
            let path = self.tools.path_for(program, stand_in, &path)?;
            self.env("PATH", path);
        }
        Ok(())
    }

    fn rewrite_env(&self, name: &str, value: &OsStr) -> OsString {
        if name == "CODEX_SQLITE_HOME" {
            return self.staged_tmp.clone().into_os_string();
        }
        let path = Path::new(value);
        if path.starts_with(&self.staged_home) {
            return value.to_os_string();
        }
        if let Ok(rel) = path.strip_prefix(&self.tools.home) {
            return self.staged_home.join(rel).into_os_string();
        }
        value.to_os_string()
    }

    pub fn allow_read(&mut self, _path: &Path) -> Result<()> {
        Ok(())
    }

    pub fn keep(&mut self, own: &Path, target: &Path) -> Result<()> {
        files::private_folder(own).because(Problem::SandboxFiles)?;
        let link = self.staged_home.join(target);
        if let Some(parent) = link.parent() {
            files::private_folder(parent).because(Problem::SandboxFiles)?;
        }
        if let Ok(meta) = fs::symlink_metadata(&link) {
            if meta.is_symlink() || meta.is_file() {
                let _ = fs::remove_file(&link);
            } else if meta.is_dir() {
                let _ = fs::remove_dir_all(&link);
            }
        }
        link_dir(&link, own)?;
        Ok(())
    }

    pub async fn worktree(&mut self, _repo: &Path, worktree: &Path, _writable: bool) -> Result<()> {
        self.cwd = files::real(worktree).because(Problem::CannotOpenWorktree)?;
        Ok(())
    }

    pub async fn checkout(&mut self, root: &Path, _trees: Option<&Path>) -> Result<()> {
        self.cwd = files::real(root).because(Problem::CannotOpenWorktree)?;
        Ok(())
    }

    #[cfg(unix)]
    pub async fn spawn(
        mut self,
        program: &[OsString],
        stdin: Stream,
        stdout: Stream,
        stderr: Stream,
    ) -> Result<DirectRunning> {
        use tokio::process::Command;

        let mut cmd = Command::from(stardust_system::process::quiet(&program[0]));
        cmd.args(&program[1..])
            .current_dir(&self.cwd)
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr)
            .process_group(0);
        if self.private {
            cmd.env_clear();
        } else if self.strip_keys {
            for key in STRIPPED_KEYS {
                cmd.env_remove(key);
            }
        }
        if self.shared {
            for name in accounts::foreign_variables() {
                cmd.env_remove(name);
            }
        }
        if let Some(path) = programs::completed().filter(|_| !self.private) {
            cmd.env("PATH", path);
        }
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        let child = cmd.spawn().because(Problem::SandboxFailed)?;
        let pid = child.id().map(|p| p as i32);
        if let Some(live) = &self.live_account {
            live.start_watcher();
        }
        let staging = std::mem::take(&mut self.staging);
        let tag = std::mem::take(&mut self.tag);
        let live_account = self.live_account.take();
        Ok(DirectRunning { child, pid, tag, staging, live_account, finished: false })
    }

    #[cfg(windows)]
    pub async fn spawn(
        mut self,
        program: &[OsString],
        stdin: Stream,
        stdout: Stream,
        stderr: Stream,
    ) -> Result<DirectRunning> {
        use super::{
            kind::win32::{DirectSpawnSpec, JobObject, spawn_in_job},
            win_plan::{build_command_line, build_env_block, resolve_cmd_shim, strip_verbatim},
        };

        let mut merged: BTreeMap<String, OsString> = match self.private {
            true => BTreeMap::new(),
            false => std::env::vars_os()
                .filter_map(|(k, v)| k.into_string().ok().map(|k| (k, v)))
                .filter(|(k, _)| !k.eq_ignore_ascii_case("PSModulePath"))
                .collect(),
        };
        if self.strip_keys {
            for key in STRIPPED_KEYS {
                merged.retain(|k, _| !k.eq_ignore_ascii_case(key));
            }
        }
        for (k, v) in &self.env {
            let key = k.to_string_lossy().into_owned();
            merged.retain(|existing, _| !existing.eq_ignore_ascii_case(&key));
            merged.insert(key, v.clone());
        }
        let env_block = build_env_block(&merged)?;
        let node_candidates: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).map(|d| d.join("node.exe")).collect())
            .unwrap_or_default();
        let resolved: Vec<OsString> = match resolve_cmd_shim(
            Path::new(&program[0]),
            &node_candidates,
            Some(&self.tools.shell),
        ) {
            Some(mut head) => {
                head.extend(program[1..].iter().cloned());
                head
            }
            None => program.to_vec(),
        };
        let sys_root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let comspec = PathBuf::from(sys_root).join(r"System32\cmd.exe");
        let (exe, command_line) = build_command_line(&resolved, &comspec)?;
        let cwd = strip_verbatim(&self.cwd);
        let job = JobObject::create(self.quota, 0)?;
        let spec = DirectSpawnSpec {
            app: &exe,
            command_line: &command_line,
            cwd: &cwd,
            env_block: &env_block,
            job: &job,
        };
        let spawned = spawn_in_job(&spec, stdin, stdout, stderr)?;
        if let Some(live) = &self.live_account {
            live.start_watcher();
        }
        let staging = std::mem::take(&mut self.staging);
        let live_account = self.live_account.take();
        Ok(DirectRunning {
            child: spawned.io,
            process: Some(spawned.process),
            job: Some(job),
            staging,
            live_account,
            finished: false,
        })
    }

    #[cfg(not(any(unix, windows)))]
    pub async fn spawn(
        self,
        _program: &[OsString],
        _stdin: Stream,
        _stdout: Stream,
        _stderr: Stream,
    ) -> Result<DirectRunning> {
        let _ = (&self.quota, &self.tag, &self.cwd, &self.tools);
        Err(Problem::SandboxFailed.into())
    }
}

impl Drop for DirectSandbox {
    fn drop(&mut self) {
        if !self.staging.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.staging);
        }
    }
}

#[cfg(windows)]
pub(crate) fn cleanup_stale(tools: &Tools) -> Result<()> {
    let root = tools.runtime_dir.join("stardust-direct");
    let Ok(entries) = fs::read_dir(&root) else { return Ok(()) };
    for entry in entries {
        let path = entry?.path();
        fs::remove_dir_all(&path).because(Problem::CannotDelete { path: (&path).into() })?;
    }
    Ok(())
}

fn base_env() -> Vec<(&'static str, OsString)> {
    #[cfg(unix)]
    {
        let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
        vec![("PATH", path), ("LC_ALL", "C.UTF-8".into()), ("TERM", "dumb".into())]
    }
    #[cfg(not(unix))]
    {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let system = PathBuf::from(&root).join("System32");
        let mut env = vec![
            ("SYSTEMROOT", root.clone()),
            ("WINDIR", root),
            ("COMSPEC", system.join("cmd.exe").into_os_string()),
            ("PATHEXT", ".COM;.EXE;.BAT;.CMD".into()),
            ("TERM", "dumb".into()),
        ];
        for key in [
            "SystemDrive",
            "ProgramData",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramW6432",
            "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE",
            "OS",
            "PATH",
        ] {
            env.extend(std::env::var_os(key).map(|value| (key, value)));
        }
        let modules = std::env::var_os("PSModuleAnalysisCachePath").or_else(|| {
            let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
            Some(local.join(r"Microsoft\Windows\PowerShell\ModuleAnalysisCache").into())
        });
        env.extend(modules.map(|cache| ("PSModuleAnalysisCachePath", cache)));
        env
    }
}

fn link_dir(link: &Path, target: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).because(Problem::SandboxFiles)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        super::kind::win32::create_junction(link, target)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (link, target);
        Err(Problem::SandboxFiles.into())
    }
}

#[cfg(unix)]
pub(crate) struct DirectRunning {
    pub child: tokio::process::Child,
    pid: Option<i32>,
    tag: String,
    staging: PathBuf,
    live_account: Option<LiveAccount>,
    finished: bool,
}

#[cfg(unix)]
impl DirectRunning {
    pub async fn wait(&mut self) -> Result<Option<i32>> {
        let status = self.child.wait().await?;
        Ok(status.code())
    }

    pub async fn finish(mut self) -> Result<()> {
        self.cleanup();
        self.finished = true;
        Ok(())
    }

    fn cleanup(&mut self) {
        terminate_unix_tree(self.pid, &self.tag);
        let _ = self.child.start_kill();
        if let Some(live) = self.live_account.take() {
            let _ = live.sync_sessions();
        }
        if !self.staging.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.staging);
        }
    }
}

#[cfg(unix)]
impl Drop for DirectRunning {
    fn drop(&mut self) {
        if !self.finished {
            self.cleanup();
        }
    }
}

#[cfg(unix)]
fn terminate_unix_tree(pid: Option<i32>, tag: &str) {
    let mut targets = find_tagged_unix_pids(tag);
    stardust_system::process::terminate_group_and_pids(pid, &targets);
    let after = find_tagged_unix_pids(tag);
    targets.retain(|p| !after.contains(p));
    if !after.is_empty() {
        stardust_system::process::terminate_group_and_pids(None, &after);
    }
}

#[cfg(target_os = "linux")]
fn find_tagged_unix_pids(tag: &str) -> Vec<i32> {
    if tag.is_empty() {
        return Vec::new();
    }
    let needle = format!("STARDUST_RUN_TAG={tag}");
    let needle_bytes = needle.as_bytes();
    let self_pid = std::process::id() as i32;
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(pid) = name.parse::<i32>() else {
            continue;
        };
        if pid <= 1 || pid == self_pid {
            continue;
        }
        let Ok(env) = fs::read(entry.path().join("environ")) else {
            continue;
        };
        if env.split(|b| *b == 0).any(|entry| entry == needle_bytes) {
            out.push(pid);
        }
    }
    out
}

#[cfg(all(unix, not(target_os = "linux")))]
fn find_tagged_unix_pids(tag: &str) -> Vec<i32> {
    if tag.is_empty() {
        return Vec::new();
    }
    let needle = format!("STARDUST_RUN_TAG={tag}");
    let self_pid = std::process::id() as i32;
    let uid = stardust_system::process::current_uid().to_string();
    let Ok(out) = stardust_system::process::quiet("/bin/ps")
        .env("LC_ALL", "C")
        .args(["-Eww", "-u", &uid, "-o", "pid=,command="])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let mut pids = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let trimmed = line.trim_start();
        let Some((pid_str, rest)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<i32>() else {
            continue;
        };
        if pid > 1 && pid != self_pid && rest.contains(&needle) {
            pids.push(pid);
        }
    }
    pids
}

#[cfg(windows)]
pub(crate) struct DirectRunning {
    pub child: super::kind::win32::ChildIo,
    process: Option<super::kind::win32::ProcessHandle>,
    job: Option<super::kind::win32::JobObject>,
    staging: PathBuf,
    live_account: Option<LiveAccount>,
    finished: bool,
}

#[cfg(windows)]
impl DirectRunning {
    pub async fn wait(&mut self) -> Result<Option<i32>> {
        let Some(process) = self.process.take() else {
            return Ok(None);
        };
        let code = tokio::task::spawn_blocking(move || process.wait_exit())
            .await
            .because(Problem::SandboxDied)??;
        if self.job.as_ref().is_some_and(|job| job.hit_memory_limit() || job.hit_task_limit()) {
            return Ok(None);
        }
        Ok(code)
    }

    pub async fn finish(mut self) -> Result<()> {
        if let Some(job) = self.job.take() {
            let _ = tokio::task::spawn_blocking(move || job.terminate()).await;
        }
        self.cleanup();
        self.finished = true;
        Ok(())
    }

    fn cleanup(&mut self) {
        if let Some(job) = self.job.take() {
            job.terminate();
            drop(job);
        }
        if let Some(process) = self.process.take() {
            process.terminate();
            drop(process);
        }
        if let Some(live) = self.live_account.take() {
            let _ = live.sync_sessions();
        }
        if !self.staging.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.staging);
        }
    }
}

#[cfg(windows)]
impl Drop for DirectRunning {
    fn drop(&mut self) {
        if !self.finished {
            self.cleanup();
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) struct DirectRunning {
    pub child: tokio::process::Child,
}

#[cfg(not(any(unix, windows)))]
impl DirectRunning {
    pub async fn wait(&mut self) -> Result<Option<i32>> {
        Ok(None)
    }

    pub async fn finish(self) -> Result<()> {
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn direct_runner_kills_detached_descendants_and_isolates_provider_keys() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::detect().unwrap();
        tools.runtime_dir = dir.path().join("rt");
        let quota = Quota { memory_mb: 512, max_tasks: 64, timeout_secs: 30 };

        let mut direct = DirectSandbox::new(&tools, "direct-tree", quota).unwrap();
        let pid_file = dir.path().join("bg.pid");
        let script = format!(
            "setsid sleep 60 </dev/null >/dev/null 2>&1 &\necho $! > '{}'\nprintf 'ok'\n",
            pid_file.display()
        );
        let script_path = direct.stage_file("run.sh", script.as_bytes()).unwrap();
        direct.worktree(dir.path(), dir.path(), true).await.unwrap();
        let program = direct.shell_file(&script_path);
        let mut running =
            direct.spawn(&program, Stream::Null, Stream::Piped, Stream::Null).await.unwrap();
        let mut out = String::new();
        running.child.stdout.take().unwrap().read_to_string(&mut out).await.unwrap();
        assert_eq!(out, "ok");
        assert_eq!(running.wait().await.unwrap(), Some(0));
        let bg_pid: i32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        running.finish().await.unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(
            !stardust_system::process::is_alive(bg_pid),
            "detached child {bg_pid} survived DirectRunning::finish"
        );
    }
}
