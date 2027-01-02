use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use stardust_core::{Action, DiffStat, Problem, Snapshot, WorktreeError, protocol::Branch};
use stardust_system::{files, programs};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

use crate::{
    problem::Because,
    sandbox::{
        ISOLATES, Quota, Running, Sandbox, Stream, Tools,
        paths::{EXCLUDES_NAME, INPUT_NAME, SCRIPT_NAME},
    },
    text,
};

mod plain;
#[cfg(test)]
mod tests;

const CONFIG: &[&str] = &[
    "core.hooksPath=/dev/null",
    "core.fsmonitor=false",
    "core.attributesFile=/dev/null",
    "commit.gpgSign=false",
    "log.showSignature=false",
    "submodule.recurse=false",
    "worktree.useRelativePaths=false",
    "gc.auto=0",
    "maintenance.auto=false",
    "core.bigFileThreshold=10m",
];

const TIMEOUT: Duration = Duration::from_secs(300);
const MAX_OUTPUT: u64 = 64 << 20;

const QUOTA: Quota = Quota { memory_mb: 1024, max_tasks: 64, timeout_secs: 120 };

const MAX_FILE: u64 = 100 << 20;
const MAX_TOTAL: u64 = 300 << 20;

#[cfg(unix)]
const COMMIT_SCRIPT: &str = r#"
set -eu
tmp="${TMPDIR:-/tmp}"
cp -p -- "$GIT_DIR/index" "$tmp/index"
mkdir -p "$tmp/objects/info"
printf '%s\n' "$STARDUST_BASE_OBJECTS" > "$tmp/objects/info/alternates"
export GIT_INDEX_FILE="$tmp/index" GIT_OBJECT_DIRECTORY="$tmp/objects"
git ls-files -z --others --modified --exclude-standard > "$tmp/files"
if [ -s "$tmp/files" ]; then
    if stat -c %s /dev/null >/dev/null 2>&1; then
        xargs -0 stat -c %s -- < "$tmp/files" > "$tmp/sizes" 2>/dev/null || :
    else
        xargs -0 stat -f %z -- < "$tmp/files" > "$tmp/sizes" 2>/dev/null || :
    fi
else
    : > "$tmp/sizes"
fi
awk -v file="$MAX_FILE" -v total="$MAX_TOTAL" \
    '$1 > file { exit 1 } { sum += $1 } sum > total { exit 1 }' "$tmp/sizes" || exit 90
git add --all -- .
tree=$(git write-tree)
echo "$tree"
git rev-list --objects --no-object-names "$tree" --not "$BASE" > "$tmp/list"
git pack-objects --quiet --stdout --window=0 < "$tmp/list"
"#;

#[cfg(windows)]
const COMMIT_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding($false)
$tmp = $env:TMPDIR
Copy-Item -LiteralPath (Join-Path $env:GIT_DIR 'index') -Destination (Join-Path $tmp 'index')
$objInfo = Join-Path $tmp 'objects\info'
New-Item -ItemType Directory -Force -Path $objInfo | Out-Null
[System.IO.File]::WriteAllText((Join-Path $objInfo 'alternates'), $env:STARDUST_BASE_OBJECTS + "`n", $utf8)
$env:GIT_INDEX_FILE = Join-Path $tmp 'index'
$env:GIT_OBJECT_DIRECTORY = Join-Path $tmp 'objects'

function Run-GitRaw([string]$gitArgs, [byte[]]$stdinBytes) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = 'git'
    $psi.Arguments = $gitArgs
    $psi.RedirectStandardInput = ($null -ne $stdinBytes)
    $psi.RedirectStandardOutput = $true
    $psi.UseShellExecute = $false
    $proc = [System.Diagnostics.Process]::Start($psi)
    if ($null -ne $stdinBytes) {
        if ($stdinBytes.Length -gt 0) {
            $proc.StandardInput.BaseStream.Write($stdinBytes, 0, $stdinBytes.Length)
        }
        $proc.StandardInput.Close()
    }
    $ms = New-Object System.IO.MemoryStream
    $proc.StandardOutput.BaseStream.CopyTo($ms)
    $proc.WaitForExit()
    if ($proc.ExitCode -ne 0) { exit $proc.ExitCode }
    return ,$ms.ToArray()
}

$rawFiles = Run-GitRaw 'ls-files -z --others --modified --exclude-standard' $null
$maxFile = [int64]$env:MAX_FILE
$maxTotal = [int64]$env:MAX_TOTAL
$sum = [int64]0
$start = 0
for ($i = 0; $i -lt $rawFiles.Length; $i++) {
    if ($rawFiles[$i] -eq 0) {
        if ($i -gt $start) {
            $rel = $utf8.GetString($rawFiles, $start, $i - $start)
            $full = Join-Path $env:GIT_WORK_TREE $rel
            if (Test-Path -LiteralPath $full -PathType Leaf) {
                $len = (Get-Item -LiteralPath $full).Length
                if ($len -gt $maxFile) { exit 90 }
                $sum += $len
                if ($sum -gt $maxTotal) { exit 90 }
            }
        }
        $start = $i + 1
    }
}

& git add --all -- .
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$treeBytes = Run-GitRaw 'write-tree' $null
$tree = $utf8.GetString($treeBytes).Trim()
$stdout = [Console]::OpenStandardOutput()
$header = $utf8.GetBytes($tree + "`n")
$stdout.Write($header, 0, $header.Length)
$stdout.Flush()

$listBytes = Run-GitRaw ("rev-list --objects --no-object-names " + $tree + " --not " + $env:BASE) $null
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = 'git'
$psi.Arguments = 'pack-objects --quiet --stdout --window=0'
$psi.RedirectStandardInput = $true
$psi.RedirectStandardOutput = $true
$psi.UseShellExecute = $false
$proc = [System.Diagnostics.Process]::Start($psi)
if ($listBytes.Length -gt 0) {
    $proc.StandardInput.BaseStream.Write($listBytes, 0, $listBytes.Length)
}
$proc.StandardInput.Close()
$proc.StandardOutput.BaseStream.CopyTo($stdout)
$stdout.Flush()
$proc.WaitForExit()
exit $proc.ExitCode
"#;

#[cfg(unix)]
const IGNORED_SCRIPT: &str = r#"
set -eu
tmp="${TMPDIR:-/tmp}"
mkdir -p "$tmp/rules"
export GIT_INDEX_FILE="$tmp/index" GIT_WORK_TREE="$tmp/rules"
cd "$tmp/rules"
git read-tree "$BASE"
git ls-files -z -- ':(glob)**/.gitignore' | git checkout-index -z --stdin
git check-ignore -z --no-index --stdin < "$STARDUST_INPUT" || [ $? = 1 ]
"#;

#[cfg(windows)]
const IGNORED_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$tmp = $env:TMPDIR
$rules = Join-Path $tmp 'rules'
New-Item -ItemType Directory -Force -Path $rules | Out-Null
$env:GIT_INDEX_FILE = Join-Path $tmp 'index'
$env:GIT_WORK_TREE = $rules
Set-Location -LiteralPath $rules
& git read-tree $env:BASE
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$lsPsi = New-Object System.Diagnostics.ProcessStartInfo
$lsPsi.FileName = 'git'
$lsPsi.Arguments = 'ls-files -z -- :(glob)**/.gitignore'
$lsPsi.RedirectStandardOutput = $true
$lsPsi.UseShellExecute = $false
$lsProc = [System.Diagnostics.Process]::Start($lsPsi)
$lsMs = New-Object System.IO.MemoryStream
$lsProc.StandardOutput.BaseStream.CopyTo($lsMs)
$lsProc.WaitForExit()
if ($lsProc.ExitCode -ne 0) { exit $lsProc.ExitCode }
$giBytes = $lsMs.ToArray()

if ($giBytes.Length -gt 0) {
    $coPsi = New-Object System.Diagnostics.ProcessStartInfo
    $coPsi.FileName = 'git'
    $coPsi.Arguments = 'checkout-index -z --stdin'
    $coPsi.RedirectStandardInput = $true
    $coPsi.UseShellExecute = $false
    $coProc = [System.Diagnostics.Process]::Start($coPsi)
    $coProc.StandardInput.BaseStream.Write($giBytes, 0, $giBytes.Length)
    $coProc.StandardInput.Close()
    $coProc.WaitForExit()
    if ($coProc.ExitCode -ne 0) { exit $coProc.ExitCode }
}

$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = 'git'
$psi.Arguments = 'check-ignore -z --no-index --stdin'
$psi.RedirectStandardInput = $true
$psi.RedirectStandardOutput = $true
$psi.UseShellExecute = $false
$proc = [System.Diagnostics.Process]::Start($psi)
$inBytes = [System.IO.File]::ReadAllBytes($env:STARDUST_INPUT)
if ($inBytes.Length -gt 0) {
    $proc.StandardInput.BaseStream.Write($inBytes, 0, $inBytes.Length)
}
$proc.StandardInput.Close()
$stdout = [Console]::OpenStandardOutput()
$proc.StandardOutput.BaseStream.CopyTo($stdout)
$stdout.Flush()
$proc.WaitForExit()
if ($proc.ExitCode -eq 0 -or $proc.ExitCode -eq 1) { exit 0 }
exit $proc.ExitCode
"#;

#[cfg(unix)]
const REUSE_SCRIPT: &str = r#"
set -eu
tmp="${TMPDIR:-/tmp}"
cp -p -- "$GIT_DIR/index" "$tmp/index"
if [ "${STARDUST_CLEAN_GIT_DIR:-}" = "1" ]; then
    mkdir -p "$tmp/gitdir/objects/info" "$tmp/gitdir/refs"
    cp -- "$GIT_DIR/HEAD" "$tmp/gitdir/HEAD"
    cp -- "$(git rev-parse --git-common-dir)/config" "$tmp/gitdir/config"
    printf '%s\n' "$STARDUST_BASE_OBJECTS" > "$tmp/gitdir/objects/info/alternates"
    export GIT_DIR="$tmp/gitdir"
fi
export GIT_INDEX_FILE="$tmp/index"
find . -path ./.git -prune -o -name .gitignore ! -type d -exec rm -f -- {} +
find . -path ./.git -prune \
    -o -type d \( -name node_modules -o -name .venv -o -name venv -o -name vendor \) -prune \
    -o \( -iname claude.md -o -iname claude.local.md -o -iname agents.md \
        -o -iname agents.override.md -o -iname agent.md -o -iname gemini.md -o -iname context.md \
        -o -iname .claude -o -iname .codex -o -iname .opencode -o -iname 'opencode.json*' \
        -o -iname .gemini -o -iname .agents -o -iname .agent -o -iname .antigravity \
        -o -iname .mcp.json -o -iname .cursor -o -iname .cursorrules \) \
    -prune -exec rm -rf -- {} +
git read-tree --reset -u "$BASE"
git clean -ffdq
"#;

#[cfg(windows)]
const REUSE_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding($false)
$tmp = $env:TMPDIR
$cleanGit = Join-Path $tmp 'gitdir'
$objInfo = Join-Path $cleanGit 'objects\info'
New-Item -ItemType Directory -Force -Path $objInfo | Out-Null
Copy-Item -LiteralPath (Join-Path $env:GIT_DIR 'HEAD') -Destination (Join-Path $cleanGit 'HEAD')
Copy-Item -LiteralPath (Join-Path $env:GIT_DIR 'index') -Destination (Join-Path $tmp 'index')
[System.IO.File]::WriteAllText((Join-Path $objInfo 'alternates'), $env:STARDUST_BASE_OBJECTS + "`n", $utf8)
$env:GIT_DIR = $cleanGit
$env:GIT_INDEX_FILE = Join-Path $tmp 'index'
$skip = @('.git', 'node_modules', '.venv', 'venv', 'vendor')
$removeNames = @(
    'claude.md','claude.local.md','agents.md','agents.override.md','agent.md',
    'gemini.md','context.md','.claude','.codex','.opencode','.gemini','.agents',
    '.agent','.antigravity','.mcp.json','.cursor','.cursorrules'
)
function Clean-Tree($dir) {
    foreach ($item in Get-ChildItem -LiteralPath $dir -Force -ErrorAction SilentlyContinue) {
        $lower = $item.Name.ToLowerInvariant()
        if ($item.PSIsContainer -and ($skip -contains $lower)) { continue }
        if ((-not $item.PSIsContainer) -and $lower -eq '.gitignore') {
            Remove-Item -LiteralPath $item.FullName -Force -ErrorAction SilentlyContinue
            continue
        }
        if (($removeNames -contains $lower) -or $lower.StartsWith('opencode.json')) {
            Remove-Item -LiteralPath $item.FullName -Recurse -Force -ErrorAction SilentlyContinue
            continue
        }
        if ($item.PSIsContainer) { Clean-Tree $item.FullName }
    }
}
Clean-Tree $env:GIT_WORK_TREE
& git read-tree --reset -u $env:BASE
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& git clean -ffdq
exit $LASTEXITCODE
"#;

pub const OWN: &str = "stardust/";
const MAX_BRANCHES: usize = 300;

#[derive(Clone, Debug)]
pub struct Repo {
    root: PathBuf,
    common: PathBuf,
    git_dir: PathBuf,
    base_branch: String,
    empty_tree: String,
    isolated: bool,
    guard: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    pub base: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Committed {
    pub commit: String,
    pub diff: DiffStat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    pub path: PathBuf,
    pub branch: String,
    pub head: String,
}

pub(crate) struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn ok(self, action: Action) -> Result<String> {
        if self.code == Some(0) {
            return Ok(self.stdout.trim_end_matches('\n').to_owned());
        }
        bail!(Problem::Git {
            action,
            detail: text::truncate(text::clean(self.stderr.trim()), 2000)
        })
    }
}

fn run(command: &str) -> Action {
    Action::Run { command: command.into() }
}

pub(crate) fn command() -> Command {
    let mut cmd = Command::from(programs::command("git"));
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .kill_on_drop(true)
        .arg("--no-pager");
    for entry in CONFIG {
        cmd.args(["-c", entry]);
    }
    cmd
}

pub(crate) async fn output(cmd: &mut Command) -> Result<Output> {
    feed(cmd, &[]).await
}

pub(crate) async fn feed(cmd: &mut Command, input: &[u8]) -> Result<Output> {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().because(Problem::NoGit)?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (mut stdin, stdout, stderr) =
        (stdin.context("git")?, stdout.context("git")?, stderr.context("git")?);
    let work = async {
        let send = async {
            let _ = stdin.write_all(input).await;
            drop(stdin);
        };
        let ((), stdout, stderr) =
            tokio::join!(send, read_capped(stdout, MAX_OUTPUT), read_capped(stderr, 1 << 20));
        anyhow::Ok(Output {
            stdout: String::from_utf8_lossy(&stdout?).into_owned(),
            stderr: String::from_utf8_lossy(&stderr?).into_owned(),
            code: child.wait().await?.code(),
        })
    };
    timeout(TIMEOUT, work).await.because(Problem::GitSlow)?
}

async fn read_capped(stream: impl AsyncRead + Unpin, max: u64) -> Result<Vec<u8>> {
    let mut bytes = vec![];
    stream.take(max + 1).read_to_end(&mut bytes).await?;
    ensure!(bytes.len() as u64 <= max, Problem::GitOutput);
    Ok(bytes)
}

fn special_files(root: &Path) -> Result<Vec<PathBuf>> {
    let (mut pending, mut found) = (vec![root.to_owned()], vec![]);
    while let Some(dir) = pending.pop() {
        let entries =
            std::fs::read_dir(&dir).because(Problem::CannotRead { path: (&dir).into() })?;
        for entry in entries {
            let entry = entry?;
            let (path, kind) = (entry.path(), entry.file_type()?);
            let special = if entry.file_name().as_encoded_bytes().eq_ignore_ascii_case(b".git") {
                !(dir == root && entry.file_name() == ".git" && kind.is_file())
            } else if kind.is_dir() {
                pending.push(path.clone());
                false
            } else {
                !(kind.is_file() || kind.is_symlink()) || is_junction(&path)
            };
            if special {
                ensure!(found.len() < 10_000, Problem::TooManyNested);
                found.push(path.strip_prefix(root)?.to_owned());
            }
        }
    }
    Ok(found)
}

#[cfg(windows)]
fn is_junction(path: &Path) -> bool {
    crate::sandbox::is_junction(path)
}

#[cfg(not(windows))]
fn is_junction(_: &Path) -> bool {
    false
}

pub(crate) async fn squash(common: &Path, commit: &str, base: &str) -> Result<String> {
    let git = async |args: &[&str]| {
        let mut cmd = command();
        cmd.args(["-c", "i18n.logOutputEncoding=UTF-8"]).arg("--git-dir").arg(common).args(args);
        output(&mut cmd).await?.ok(Action::ReadCommit)
    };
    let show = async |format: &str| {
        git(&["show", "-s", "--date=raw", &format!("--format={format}"), commit]).await
    };
    if commit == base || show("%P").await? == base {
        return Ok(commit.into());
    }
    let tree = show("%T").await?;
    let mut cmd = command();
    cmd.args(["-c", "i18n.commitEncoding=UTF-8"]).arg("--git-dir").arg(common);
    cmd.args(["commit-tree", "--no-gpg-sign", "-F", "-", "-p", base, &tree]);
    for (who, key) in [("AUTHOR", "a"), ("COMMITTER", "c")] {
        cmd.env(format!("GIT_{who}_NAME"), show(&format!("%{key}n")).await?);
        cmd.env(format!("GIT_{who}_EMAIL"), show(&format!("%{key}e")).await?);
        cmd.env(format!("GIT_{who}_DATE"), format!("@{}", show(&format!("%{key}d")).await?));
    }
    let message = show("%B").await?;
    let squashed = feed(&mut cmd, message.as_bytes()).await?.ok(Action::Squash)?;
    let check = git(&["show", "-s", "--format=%T %P", &squashed]).await?;
    ensure!(check == format!("{tree} {base}"), Problem::SquashMismatch);
    Ok(squashed)
}

pub(crate) async fn locate(root: &Path) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let root = files::real(root).because(Problem::CannotOpenRepository)?;
    let rev_parse = async |args: &[&str]| {
        let mut cmd = command();
        cmd.arg("-C").arg(&root).args(["rev-parse", "--path-format=absolute"]).args(args);
        output(&mut cmd).await
    };
    let dir = async |arg| -> Result<PathBuf> {
        let path = rev_parse(&[arg]).await?.ok(Action::OpenRepository)?;
        Ok(files::real(Path::new(&path))?)
    };
    let (common, git_dir) = (dir("--git-common-dir").await?, dir("--git-dir").await?);
    let top = match rev_parse(&["--show-toplevel"]).await?.ok(Action::OpenRepository) {
        Ok(top) => files::real(Path::new(&top))?,
        Err(_) => root,
    };
    Ok((common, git_dir, top))
}

pub(crate) async fn common_dir(root: &Path) -> Result<PathBuf> {
    Ok(locate(root).await?.0)
}

pub(crate) async fn identity(root: &Path) -> Vec<(&'static str, String)> {
    let mut found = vec![];
    for (key, names) in [
        ("user.name", ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"]),
        ("user.email", ["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"]),
    ] {
        let mut cmd = command();
        cmd.arg("-C").arg(root).args(["config", key]);
        if let Ok(value) = output(&mut cmd).await.and_then(|out| out.ok(run("config"))) {
            found.extend(names.map(|name| (name, value.clone())));
        }
    }
    found
}

pub(crate) async fn safe_config(file: &Path) -> Result<String> {
    let mut cmd = command();
    cmd.current_dir("/").args(["config", "--no-includes", "--null", "--list", "--file"]).arg(file);
    let mut safe = String::new();
    for entry in output(&mut cmd).await?.ok(Action::ReadSettings)?.split('\0') {
        let (key, value) = entry.split_once('\n').unwrap_or((entry, "true"));
        let Some((section, name)) = key.split_once('.') else { continue };
        let known = match section {
            "core" => ["repositoryformatversion", "bare", "filemode", "symlinks", "ignorecase"]
                .contains(&name),
            "extensions" => name.bytes().all(|b| b.is_ascii_alphanumeric()),
            _ => false,
        };
        let plain = value.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
        if known && plain {
            safe.push_str(&format!("[{section}]\n\t{name} = {value}\n"));
        }
    }
    Ok(safe)
}

pub(crate) fn git_dir_of(common: &Path, path: &Path) -> Result<Option<PathBuf>> {
    let Ok(entries) = std::fs::read_dir(common.join("worktrees")) else {
        return Ok(None);
    };
    let link = path.join(".git");
    for entry in entries {
        let dir = entry?.path();
        let Ok(target) = std::fs::read_to_string(dir.join("gitdir")) else { continue };
        let target = target.trim_end_matches('\n');
        if dir.join(target) == link {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

pub(crate) fn check_name(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("//")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b));
    ensure!(valid, Problem::BadRef { name: name.into() });
    Ok(())
}

fn normalize(path: &Path) -> Result<PathBuf> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        bail!(Problem::BadWorktreePath { path: path.into() });
    };
    ensure!(path.is_absolute(), Problem::BadWorktreePath { path: path.into() });
    std::fs::create_dir_all(parent).because(Problem::CannotCreate { path: parent.into() })?;
    Ok(files::real(parent)?.join(name))
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

impl Repo {
    pub async fn open(root: &Path, base_branch: &str) -> Result<Self> {
        Self::open_as(root, base_branch, ISOLATES).await
    }

    async fn open_as(root: &Path, base_branch: &str, isolated: bool) -> Result<Self> {
        let mut repo = Self::at_as(root, isolated).await?;
        repo.base_branch = base_branch.into();
        repo.empty_tree = repo.git(&["hash-object", "-t", "tree", "--stdin"]).await?;
        ensure!(!repo.common.join("objects/info/alternates").exists(), Problem::SharedObjects);
        repo.head_of(base_branch).await?;
        Ok(repo)
    }

    async fn at(root: &Path) -> Result<Self> {
        Self::at_as(root, ISOLATES).await
    }

    async fn at_as(root: &Path, isolated: bool) -> Result<Self> {
        let (common, git_dir, root) = locate(root).await?;
        let (base_branch, empty_tree) = (String::new(), String::new());
        let guard = match isolated {
            true => vec![],
            false => plain::guard(&common, &git_dir).await?,
        };
        Ok(Self { root, common, git_dir, base_branch, empty_tree, isolated, guard })
    }

    async fn current(&self) -> Option<String> {
        let mut cmd = self.command_in(&self.git_dir, None);
        cmd.args(["symbolic-ref", "--quiet", "--short", "HEAD"]);
        output(&mut cmd).await.ok()?.ok(run("symbolic-ref")).ok()
    }

    pub async fn checkout(root: &Path, wanted: Option<&str>, free: bool) -> Result<Checkout> {
        let mut repo = Self::at(root).await?;
        let current = repo.current().await;
        let branch = match wanted {
            Some(wanted) => wanted.to_owned(),
            None => current.clone().because(Problem::NoActiveBranch)?,
        };
        let head = repo.head_of(&branch).await?;
        if current.as_ref() != Some(&branch) {
            if let Some((_, path)) = repo.checkout_of(&branch).await? {
                repo = Self::at(&path).await?;
            } else {
                ensure!(free, Problem::Worktree(WorktreeError::Busy));
                let mut cmd = command();
                cmd.arg("-C").arg(&repo.root).args(["switch", "--quiet", "--no-guess", &branch]);
                output(&mut cmd).await?.ok(Action::UpdateCheckout { branch: branch.clone() })?;
            }
        }
        Ok(Checkout { path: repo.root, branch, head })
    }

    pub async fn look(root: &Path) -> Result<Snapshot> {
        Self::look_as(root, ISOLATES).await
    }

    async fn look_as(root: &Path, isolated: bool) -> Result<Snapshot> {
        let mut repo = Self::at_as(root, isolated).await?;
        repo.empty_tree = repo.git(&["hash-object", "-t", "tree", "--stdin"]).await?;
        let head = repo.git_at(&repo.git_dir, &["rev-parse", "--verify", "HEAD^{commit}"]).await?;
        let branch = repo.current().await.unwrap_or_else(|| head.chars().take(8).collect());
        let tree = repo.import_tree(&repo.root, &repo.git_dir, &head).await?;
        if tree == repo.git(&["rev-parse", "--verify", &format!("{head}^{{tree}}")]).await? {
            return Ok(Snapshot {
                branch,
                base: head.clone(),
                tip: head,
                diff: Default::default(),
            });
        }
        let tip = repo.commit_tree(&tree, &[&head], "Uncommitted changes").await?;
        let diff = repo.diff_stat(&head, &tip).await?;
        Ok(Snapshot { branch, base: head, tip, diff })
    }

    pub async fn branches(root: &Path) -> Result<Vec<Branch>> {
        let repo = Self::at(root).await?;
        let list = repo.git(&["worktree", "list", "--porcelain", "-z"]).await?;
        let mut places = HashMap::new();
        for (i, entry) in list.split("\0\0").enumerate() {
            let mut fields = entry.split('\0');
            let Some(path) = fields.next().and_then(|f| f.strip_prefix("worktree ")) else {
                continue;
            };
            let mut branch = None;
            let mut gone = false;
            for field in fields {
                branch = field.strip_prefix("branch refs/heads/").or(branch);
                gone |= field.starts_with("prunable");
            }
            let main = i == 0 && repo.git_dir == repo.common;
            let path = if main { repo.root.clone() } else { listed(path) };
            if let Some(branch) = branch.filter(|_| !gone) {
                places.insert(branch.to_owned(), path);
            }
        }
        let format = "--format=%(refname:strip=2)";
        let names =
            repo.git(&["for-each-ref", "--sort=-committerdate", format, "refs/heads"]).await?;
        let usable = names.lines().filter(|n| !n.starts_with(OWN) && check_name(n).is_ok());
        let branch = |name: &str| Branch { name: name.into(), worktree: places.remove(name) };
        Ok(usable.take(MAX_BRANCHES).map(branch).collect())
    }

    async fn contained(
        &self,
        path: &Path,
        git_dir: &Path,
        base: &str,
        writable: bool,
        script: &str,
        input: &[u8],
    ) -> Result<Running> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let tools = Tools::detect()?;
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("git-{}-{count}", std::process::id());
        let mut sandbox = Sandbox::new(&tools, &name, QUOTA)?;
        match path == self.root {
            true => sandbox.checkout(path, None).await?,
            false => sandbox.worktree(&self.root, path, writable).await?,
        }
        let input_path = sandbox.stage_file(INPUT_NAME, input)?;
        let objects = self.common.join("objects");
        let base_objects = sandbox.expose_read_only(&objects, Path::new("/base-objects"))?;
        sandbox.env("STARDUST_INPUT", &input_path);
        sandbox.env("STARDUST_BASE_OBJECTS", &base_objects);
        if path == self.root || cfg!(target_os = "linux") {
            sandbox.env("GIT_DIR", git_dir);
        }
        sandbox.env("GIT_WORK_TREE", path);
        sandbox.env("GIT_ATTR_SOURCE", &self.empty_tree);
        sandbox.env("BASE", base);
        sandbox.env("MAX_FILE", MAX_FILE.to_string());
        sandbox.env("MAX_TOTAL", MAX_TOTAL.to_string());
        let mut config: Vec<String> =
            CONFIG.iter().copied().chain(["core.sparseCheckout=false"]).map(Into::into).collect();
        let exclude = self.common.join("info/exclude");
        if writable {
            config.push("core.excludesFile=/dev/null".into());
            if exclude.is_file() {
                sandbox.hide_file(&exclude)?;
                if !cfg!(target_os = "linux") {
                    sandbox.env("STARDUST_CLEAN_GIT_DIR", "1");
                }
            }
        } else if let Some(excludes) = self.user_excludes().await {
            let excludes_path = sandbox.stage_file(EXCLUDES_NAME, &excludes)?;
            config.push(format!("core.excludesFile={}", excludes_path.display()));
        }
        sandbox.env("GIT_CONFIG_COUNT", config.len().to_string());
        for (i, entry) in config.iter().enumerate() {
            let (key, value) = entry.split_once('=').context("configuración")?;
            sandbox.env(&format!("GIT_CONFIG_KEY_{i}"), key);
            sandbox.env(&format!("GIT_CONFIG_VALUE_{i}"), value);
        }
        let script_path = sandbox.stage_file(SCRIPT_NAME, script.as_bytes())?;
        let program = sandbox.shell_file(&script_path);
        sandbox.spawn(&program, Stream::Null, Stream::Piped, Stream::Piped).await
    }

    async fn user_excludes(&self) -> Option<Vec<u8>> {
        let configured = self.git(&["config", "--type=path", "core.excludesFile"]).await.ok();
        let path = match configured {
            Some(path) => PathBuf::from(path),
            None => match std::env::var_os("XDG_CONFIG_HOME") {
                Some(dir) if !dir.is_empty() => PathBuf::from(dir),
                _ => stardust_system::home().ok()?.join(".config"),
            }
            .join("git/ignore"),
        };
        std::fs::read(path).ok()
    }

    async fn own_branch(&self, path: &Path, branch: &str) -> Result<Option<String>> {
        let read = async |name: &str| -> Result<Option<String>> {
            let out = self.try_git(&["rev-parse", "--verify", "--quiet", name]).await?;
            Ok((out.code == Some(0)).then(|| out.stdout.trim().to_owned()))
        };
        let Some(tip) = read(&format!("refs/heads/{branch}")).await? else { return Ok(None) };
        ensure!(
            read(&self.mark_of(path, branch).await?).await?.as_ref() == Some(&tip),
            Problem::ForeignBranch { branch: branch.into() }
        );
        Ok(Some(tip))
    }

    async fn mark_of(&self, path: &Path, branch: &str) -> Result<String> {
        let owner = path.parent().because(Problem::BadWorktreePath { path: path.into() })?;
        let mut cmd = self.command_in(&self.common, None);
        cmd.args(["hash-object", "--stdin"]);
        let hash =
            feed(&mut cmd, owner.as_os_str().as_encoded_bytes()).await?.ok(run("hash-object"))?;
        Ok(format!("refs/stardust/{hash}/{branch}"))
    }

    async fn set_branch(
        &self,
        path: &Path,
        branch: &str,
        new: Option<&str>,
        old: Option<&str>,
    ) -> Result<()> {
        let zero = "0".repeat(self.empty_tree.len());
        let mark = self.mark_of(path, branch).await?;
        let input = format!(
            "update refs/heads/{branch} {new} {old}\nupdate {mark} {new}\n",
            new = new.unwrap_or(&zero),
            old = old.unwrap_or(&zero),
        );
        let mut cmd = self.command_in(&self.common, None);
        cmd.args(["update-ref", "--stdin"]);
        feed(&mut cmd, input.as_bytes())
            .await?
            .ok(Action::UpdateBranch { branch: branch.into() })?;
        Ok(())
    }

    fn command_in(&self, git_dir: &Path, work_tree: Option<&Path>) -> Command {
        let mut cmd = command();
        cmd.arg("--git-dir").arg(git_dir).current_dir(work_tree.unwrap_or(&self.common));
        if let Some(path) = work_tree {
            cmd.arg("--work-tree").arg(path);
        }
        if !self.empty_tree.is_empty() {
            cmd.env("GIT_ATTR_SOURCE", &self.empty_tree);
        }
        if !self.isolated {
            let guard = self.guard.iter().map(|(key, value)| (key.as_str(), value.as_str()));
            cmd.envs(plain::seal(guard));
        }
        cmd
    }

    async fn try_git(&self, args: &[&str]) -> Result<Output> {
        output(self.command_in(&self.common, None).args(args)).await
    }

    async fn git(&self, args: &[&str]) -> Result<String> {
        self.try_git(args).await?.ok(run(args[0]))
    }

    async fn resolve(&self, rev: &str) -> Result<String> {
        check_name(rev)?;
        let out = self.try_git(&["rev-parse", "--verify", &format!("{rev}^{{commit}}")]).await?;
        out.ok(Action::FindCommit { commit: rev.into() })
    }

    pub async fn head_of(&self, branch: &str) -> Result<String> {
        check_name(branch)?;
        self.resolve(&format!("refs/heads/{branch}"))
            .await
            .because(Problem::NoBranch { branch: branch.into() })
    }

    pub async fn prepare(&self, path: &Path, branch: &str, parents: &[String]) -> Result<Worktree> {
        let Some((first, others)) = parents.split_first() else {
            bail!(Problem::NoStartCommit);
        };
        self.remove(path, branch).await?;
        let path = normalize(path)?;
        let mut base = self.resolve(first).await?;
        for parent in others {
            let parent = self.resolve(parent).await?;
            if self.is_ancestor(&base, &parent).await? {
                base = parent;
            } else {
                let message = format!("Stardust: integrar {parent} en {branch}");
                base = self.merge_commits(&base, &parent, &message).await?;
            }
        }
        let mut cmd = self.command_in(&self.common, None);
        self.set_branch(&path, branch, Some(&base), None).await?;
        cmd.args(["-c", "core.sparseCheckout=false", "worktree", "add", "--quiet"]);
        cmd.arg(&path).arg(branch);
        let added = output(&mut cmd).await.and_then(|out| out.ok(Action::PrepareWorktree));
        if let Err(error) = added {
            let _ = self.remove(&path, branch).await;
            return Err(error);
        }
        Ok(Worktree { path, branch: branch.into(), base })
    }

    pub async fn reuse(&self, path: &Path, branch: &str, parent: &str) -> Result<Worktree> {
        check_name(branch)?;
        ensure!(branch != self.base_branch, Problem::NodeIsBase);
        let path = normalize(path)?;
        let base = self.resolve(parent).await?;
        let old = self.own_branch(&path, branch).await?;
        if let Some((_, other)) = self.checkout_of(branch).await? {
            ensure!(
                other == path,
                Problem::BranchInUse { branch: branch.into(), path: other.into() }
            );
        }
        let cleaned = match git_dir_of(&self.common, &path)? {
            Some(git_dir) => self.clean(&path, &git_dir, &base).await.map(|()| git_dir),
            None => Err(anyhow::anyhow!(Problem::NoWorktree)),
        };
        let Ok(git_dir) = cleaned else {
            return self.prepare(&path, branch, &[base]).await;
        };
        self.set_branch(&path, branch, Some(&base), old.as_deref()).await?;
        let full = format!("refs/heads/{branch}");
        self.git_at(&git_dir, &["symbolic-ref", "HEAD", &full]).await?;
        self.git_at(&git_dir, &["read-tree", &base]).await?;
        Ok(Worktree { path, branch: branch.into(), base })
    }

    async fn check_contents(&self, path: &Path, git_dir: &Path, base: &str) -> Result<()> {
        ensure_dir(path)?;
        let root = path.to_owned();
        let found = tokio::task::spawn_blocking(move || special_files(&root)).await??;
        if found.is_empty() {
            return Ok(());
        }
        let ignored: HashSet<PathBuf> = match self.isolated {
            true => self.ignored(path, git_dir, base, &found).await?,
            false => plain::ignored(self, base, &found).await?,
        }
        .into_iter()
        .collect();
        if let Some(file) = found.iter().find(|file| !ignored.contains(*file)) {
            let is_git = file.file_name().is_some_and(|n| n.eq_ignore_ascii_case(".git"));
            let problem = match file.parent() {
                Some(dir) if is_git => Problem::NestedRepository { path: dir.into() },
                _ => Problem::SpecialFile { path: file.into() },
            };
            bail!(problem);
        }
        Ok(())
    }

    async fn ignored(
        &self,
        path: &Path,
        git_dir: &Path,
        base: &str,
        found: &[PathBuf],
    ) -> Result<Vec<PathBuf>> {
        let mut input = vec![];
        for file in found {
            input.extend_from_slice(file.as_os_str().as_encoded_bytes());
            input.push(0);
        }
        let mut running =
            self.contained(path, git_dir, base, false, IGNORED_SCRIPT, &input).await?;
        let stdout = running.child.stdout.take().context("git sin salida")?;
        let work = async {
            let ignored = read_capped(stdout, MAX_OUTPUT).await?;
            anyhow::Ok((ignored, running.wait().await?))
        };
        let result = timeout(Duration::from_secs(QUOTA.timeout_secs), work).await;
        running.finish().await?;
        let (ignored, code) = result.because(Problem::GitSlow)??;
        ensure!(code == Some(0), Problem::IgnoredUnknown);
        let ignored: HashSet<&[u8]> = ignored.split(|b| *b == 0).collect();
        let named = |file: &&PathBuf| ignored.contains(file.as_os_str().as_encoded_bytes());
        Ok(found.iter().filter(named).cloned().collect())
    }

    async fn clean(&self, path: &Path, git_dir: &Path, base: &str) -> Result<()> {
        ensure_dir(path)?;
        if !self.isolated {
            return plain::clean(self, path, git_dir, base).await;
        }
        let mut running = self.contained(path, git_dir, base, true, REUSE_SCRIPT, b"").await?;
        let code = timeout(TIMEOUT, running.wait()).await;
        running.finish().await?;
        ensure!(code?? == Some(0), Problem::CannotClean);
        Ok(())
    }

    async fn git_at(&self, git_dir: &Path, args: &[&str]) -> Result<String> {
        output(self.command_in(git_dir, None).args(args)).await?.ok(run(args[0]))
    }

    pub async fn commit(&self, worktree: &Worktree, message: &str) -> Result<Committed> {
        let path = normalize(&worktree.path)?;
        check_name(&worktree.branch)?;
        let git_dir = git_dir_of(&self.common, &path)?.because(Problem::ForeignWorktree)?;
        let base = self.resolve(&worktree.base).await?;
        self.check_contents(&path, &git_dir, &base).await?;

        let tree = self.import_tree(&path, &git_dir, &base).await?;
        if tree == self.git(&["rev-parse", "--verify", &format!("{base}^{{tree}}")]).await? {
            return Ok(Committed { commit: base, diff: DiffStat::default() });
        }
        let changes = self
            .git(&[
                "diff-tree",
                "-r",
                "--raw",
                "--no-renames",
                "--ignore-submodules=none",
                &base,
                &tree,
            ])
            .await?;
        ensure!(
            !changes.lines().any(|line| line.split(' ').nth(1) == Some("160000")),
            Problem::Submodule
        );
        let commit = self.commit_tree(&tree, &[&base], message).await?;
        self.set_branch(&path, &worktree.branch, Some(&commit), Some(&base)).await?;
        self.git_at(&git_dir, &["read-tree", &commit]).await?;
        let diff = self.diff_stat(&base, &commit).await?;
        Ok(Committed { commit, diff })
    }

    async fn import_tree(&self, path: &Path, git_dir: &Path, base: &str) -> Result<String> {
        if !self.isolated {
            return plain::import_tree(self, path, git_dir, base).await;
        }
        let mut running = self.contained(path, git_dir, base, false, COMMIT_SCRIPT, b"").await?;
        let stdout = running.child.stdout.take().context("git sin salida")?;
        let stderr = running.child.stderr.take().context("git sin salida")?;
        let work = async {
            let receive = async {
                let mut stdout = BufReader::new(stdout);
                let mut tree = String::new();
                (&mut stdout).take(100).read_line(&mut tree).await?;
                let tree = tree.trim_end().to_owned();
                if stdout.fill_buf().await?.is_empty() {
                    return Ok((tree, None));
                }
                anyhow::Ok((tree, Some(self.index_pack(stdout).await?)))
            };
            let (received, stderr) = tokio::join!(receive, read_capped(stderr, 1 << 20));
            let (tree, imported) = received?;
            anyhow::Ok((tree, imported, stderr?, running.wait().await?))
        };
        let limit = Duration::from_secs(QUOTA.timeout_secs);
        let result = timeout(limit, work).await.because(Problem::GitSlow);
        running.finish().await?;
        let (tree, imported, stderr, code) = result??;
        ensure!(
            code != Some(90),
            Problem::BigFiles { file_mb: MAX_FILE >> 20, total_mb: MAX_TOTAL >> 20 }
        );
        let stderr = String::from_utf8_lossy(&stderr).into_owned();
        Output { code, stdout: String::new(), stderr }.ok(Action::SaveChanges)?;
        if let Some(imported) = imported {
            imported.ok(Action::SaveChanges)?;
        }
        ensure!(
            tree.len() == base.len() && tree.bytes().all(|b| b.is_ascii_hexdigit()),
            Problem::BadTree
        );
        Ok(tree)
    }

    async fn index_pack(&self, pack: impl AsyncRead + Unpin) -> Result<Output> {
        let mut import = self.command_in(&self.common, None);
        import.args(["index-pack", "--stdin", "--strict"]);
        import.arg(format!("--max-input-size={}", 2 * MAX_TOTAL));
        import.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = import.spawn().because(Problem::NoGit)?;
        let mut stdin = child.stdin.take().context("git sin entrada")?;
        let _ = tokio::io::copy_buf(&mut BufReader::new(pack), &mut stdin).await;
        drop(stdin);
        let out = child.wait_with_output().await?;
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        Ok(Output { code: out.status.code(), stdout: String::new(), stderr })
    }

    fn diff_command(&self, format: &str, from: &str, to: &str) -> Command {
        let mut cmd = self.command_in(&self.common, None);
        cmd.args(["diff-tree", "-r", "-M", "--no-ext-diff", "--no-textconv", "--no-color"]);
        cmd.args(["--submodule=short", "--ignore-submodules=none", format, from, to]);
        cmd
    }

    pub async fn diff_stat(&self, from: &str, to: &str) -> Result<DiffStat> {
        let (from, to) = (self.resolve(from).await?, self.resolve(to).await?);
        let out = output(&mut self.diff_command("--numstat", &from, &to)).await?;
        let mut stat = DiffStat::default();
        for line in out.ok(Action::CompareCommits)?.lines() {
            let mut counts = line.split('\t').map(|n| n.parse().unwrap_or(0));
            stat.files += 1;
            stat.added += counts.next().unwrap_or(0);
            stat.removed += counts.next().unwrap_or(0);
        }
        Ok(stat)
    }

    pub async fn diff(&self, from: &str, to: &str, max_bytes: usize) -> Result<(String, bool)> {
        let (from, to) = (self.resolve(from).await?, self.resolve(to).await?);
        let mut cmd = self.diff_command("-p", &from, &to);
        let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let mut bytes = vec![];
        let stdout = child.stdout.take().context("git sin salida")?;
        let read = async { stdout.take(max_bytes as u64 + 1).read_to_end(&mut bytes).await };
        timeout(TIMEOUT, read).await.because(Problem::GitSlow)??;
        let mut cut = bytes.len() > max_bytes;
        if cut {
            child.kill().await?;
        } else {
            ensure!(
                child.wait().await?.success(),
                Problem::Git { action: Action::CompareCommits, detail: "diff".into() }
            );
        }
        let mut diff = text::reveal(&String::from_utf8_lossy(&bytes));
        if diff.len() > max_bytes {
            diff.truncate(diff.floor_char_boundary(max_bytes));
            cut = true;
        }
        Ok((diff, cut))
    }

    pub async fn merge_into_base(
        &self,
        base_branch: &str,
        commit: &str,
        message: &str,
        expected_base: &str,
    ) -> Result<String> {
        let commit = self.resolve(commit).await?;
        let head = self.head_of(base_branch).await?;
        let expected = self.resolve(expected_base).await?;
        ensure!(
            self.is_ancestor(&expected, &head).await?,
            Problem::BaseRewritten { branch: base_branch.into(), commit: expected.clone() }
        );
        ensure!(self.is_ancestor(&expected, &commit).await?, Problem::NotFromBase);
        let commit = squash(&self.common, &commit, &expected).await?;
        let checkout = self.checkout_of(base_branch).await?;
        if let Some((git_dir, path)) = &checkout {
            self.ensure_clean(git_dir, path).await?;
        }
        if self.is_ancestor(&commit, &head).await? {
            return Ok(head);
        }
        let merged = self.merge_commits(&head, &commit, message).await?;
        let Some((git_dir, path)) = checkout else {
            let branch = format!("refs/heads/{base_branch}");
            self.git(&["update-ref", "-m", "stardust: merge", &branch, &merged, &head]).await?;
            return Ok(merged);
        };
        let mut cmd = self.command_in(&git_dir, Some(&path));
        cmd.args(["merge", "--quiet", "--ff-only", "--no-overwrite-ignore", "--no-autostash"]);
        cmd.args(["--no-verify-signatures", "--no-stat", &merged]);
        output(&mut cmd).await?.ok(Action::UpdateCheckout { branch: base_branch.into() })?;
        let now = self.head_of(base_branch).await?;
        ensure!(now == merged, Problem::BaseMoved { branch: base_branch.into() });
        Ok(merged)
    }

    pub async fn remove(&self, path: &Path, branch: &str) -> Result<()> {
        let (path, tip) = self.remove_folder(path, branch).await?;
        if tip.is_some() {
            self.set_branch(&path, branch, None, tip.as_deref()).await?;
        }
        Ok(())
    }

    pub async fn retire(&self, path: &Path, branch: &str) -> Result<()> {
        self.remove_folder(path, branch).await.map(|_| ())
    }

    pub async fn person(&self) -> Option<String> {
        self.git(&["config", "user.name"]).await.ok().filter(|name| !name.is_empty())
    }

    async fn remove_folder(&self, path: &Path, branch: &str) -> Result<(PathBuf, Option<String>)> {
        check_name(branch)?;
        ensure!(branch != self.base_branch, Problem::NodeIsBase);
        let path = normalize(path)?;
        ensure!(
            !self.root.starts_with(&path) && !self.common.starts_with(&path),
            Problem::HoldsRepository { path: path.into() }
        );
        let tip = self.own_branch(&path, branch).await?;
        if tip.is_some()
            && let Some((_, other)) = self.checkout_of(branch).await?
        {
            ensure!(
                other == path,
                Problem::BranchInUse { branch: branch.into(), path: other.into() }
            );
        }
        let registered = git_dir_of(&self.common, &path)?.is_some();
        if exists(&path) {
            let empty = std::fs::read_dir(&path).is_ok_and(|mut d| d.next().is_none());
            ensure!(registered || empty, Problem::NotOurWorktree { path: path.into() });
            remove_dir(&path).await?;
        }
        if registered {
            let mut cmd = self.command_in(&self.common, None);
            cmd.args(["worktree", "remove", "--force", "--force"]).arg(&path);
            output(&mut cmd).await?.ok(Action::RemoveWorktree)?;
        }
        Ok((path, tip))
    }

    async fn checkout_of(&self, branch: &str) -> Result<Option<(PathBuf, PathBuf)>> {
        let full = format!("refs/heads/{branch}");
        let mut git_dirs = vec![self.common.clone()];
        if let Ok(entries) = std::fs::read_dir(self.common.join("worktrees")) {
            git_dirs.extend(entries.filter_map(|e| Some(e.ok()?.path())));
        }
        for dir in &git_dirs {
            for state in ["rebase-merge", "rebase-apply"] {
                let head = std::fs::read_to_string(dir.join(state).join("head-name"));
                ensure!(
                    head.map_or(true, |h| h.trim() != full),
                    Problem::RebaseRunning { branch: branch.into() }
                );
            }
        }
        let list = self.git(&["worktree", "list", "--porcelain", "-z"]).await?;
        for (i, entry) in list.split("\0\0").enumerate() {
            let mut fields = entry.split('\0');
            let path = fields.next().and_then(|f| f.strip_prefix("worktree "));
            let (Some(path), true) =
                (path, fields.any(|f| f.strip_prefix("branch ") == Some(&full)))
            else {
                continue;
            };
            if i > 0 {
                let path = listed(path);
                let dir = git_dir_of(&self.common, &path)?
                    .because(Problem::NoCheckout { branch: branch.into() })?;
                return Ok(Some((dir, path)));
            }
            if self.git_dir == self.common {
                return Ok(Some((self.common.clone(), self.root.clone())));
            }
            ensure!(
                self.common.file_name() == Some(OsStr::new(".git")),
                Problem::NoCheckout { branch: branch.into() }
            );
            return Ok(Some((self.common.clone(), listed(path))));
        }
        Ok(None)
    }

    async fn ensure_clean(&self, git_dir: &Path, path: &Path) -> Result<()> {
        let states = [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "BISECT_START",
            "rebase-merge",
            "rebase-apply",
            "index.lock",
        ];
        for state in states {
            ensure!(
                !git_dir.join(state).exists(),
                Problem::GitBusy { path: path.into(), state: (*state).into() }
            );
        }
        let mut cmd = self.command_in(git_dir, Some(path));
        cmd.args(["status", "--porcelain", "--untracked-files=no", "--ignore-submodules=all"]);
        let changes = output(&mut cmd).await?.ok(Action::CheckCheckout)?;
        ensure!(
            changes.is_empty(),
            Problem::DirtyCheckout {
                path: path.into(),
                files: text::truncate(text::clean(&changes), 1000)
            }
        );
        Ok(())
    }

    async fn is_ancestor(&self, a: &str, b: &str) -> Result<bool> {
        let out = self.try_git(&["merge-base", "--is-ancestor", a, b]).await?;
        match out.code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => out.ok(Action::CompareCommits).map(|_| false),
        }
    }

    async fn merge_commits(&self, ours: &str, theirs: &str, message: &str) -> Result<String> {
        if self.is_ancestor(theirs, ours).await? {
            return Ok(ours.into());
        }
        let args = ["merge-tree", "--write-tree", "--name-only", "--no-messages", ours, theirs];
        let out = self.try_git(&args).await?;
        if out.code == Some(1) {
            let files = out.stdout.lines().skip(1).collect::<Vec<_>>().join(", ");
            bail!(Problem::MergeConflict {
                commit: theirs.into(),
                files: text::one_line(&files, 1000)
            });
        }
        let tree = out.ok(Action::Merge)?;
        self.commit_tree(&tree, &[ours, theirs], message).await
    }

    async fn commit_tree(&self, tree: &str, parents: &[&str], message: &str) -> Result<String> {
        let mut cmd = self.command_in(&self.common, None);
        cmd.args(["commit-tree", "--no-gpg-sign", "-F", "-"]);
        for parent in parents {
            cmd.args(["-p", parent]);
        }
        cmd.arg(tree);
        let has_identity = self.git(&["config", "user.name"]).await.is_ok_and(|v| !v.is_empty())
            && self.git(&["config", "user.email"]).await.is_ok_and(|v| !v.is_empty());
        if !has_identity {
            for who in ["AUTHOR", "COMMITTER"] {
                cmd.env(format!("GIT_{who}_NAME"), "Stardust");
                cmd.env(format!("GIT_{who}_EMAIL"), "stardust@localhost");
            }
        }
        feed(&mut cmd, message.as_bytes()).await?.ok(Action::CreateCommit)
    }
}

fn ensure_dir(path: &Path) -> Result<()> {
    let is_dir = path.symlink_metadata().is_ok_and(|m| m.is_dir());
    ensure!(is_dir, Problem::FolderReplaced { path: path.into() });
    Ok(())
}

#[cfg(unix)]
async fn remove_dir(path: &Path) -> Result<()> {
    let run = async |program: &str, args: &[&str]| {
        let mut cmd = Command::from(stardust_system::process::quiet(program));
        cmd.args(args).arg("--").arg(path).stdin(Stdio::null()).kill_on_drop(true);
        cmd.output().await
    };
    if !run("rm", &["-rf"]).await?.status.success() {
        run("chmod", &["-R", "u+rwX"]).await?;
        run("rm", &["-rf"]).await?;
    }
    ensure!(!exists(path), Problem::CannotDelete { path: path.into() });
    Ok(())
}

#[cfg(windows)]
async fn remove_dir(path: &Path) -> Result<()> {
    let folder = path.to_owned();
    let removed = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(folder)).await?;
    removed.because(Problem::CannotDelete { path: path.into() })?;
    ensure!(!exists(path), Problem::CannotDelete { path: path.into() });
    Ok(())
}

fn listed(path: &str) -> PathBuf {
    Path::new(path).components().collect()
}
