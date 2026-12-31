use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use stardust_core::Problem;

use crate::problem::Because;

const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
const MAX_SHIM_BYTES: u64 = 64 * 1024;

const SYSTEM_TOP_DIRS: &[&str] = &[
    "users",
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "system volume information",
    "perflogs",
    "$recycle.bin",
];

pub const RELAY_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$prefix = $env:STARDUST_RELAY_PREFIX
$port = [int]$env:STARDUST_RELAY_PORT
$ctl = New-Object System.IO.Pipes.NamedPipeClientStream('.', ($prefix + '-ctl'), [System.IO.Pipes.PipeDirection]::In)
$ctl.Connect(15000)
$reader = New-Object System.IO.StreamReader($ctl, [System.Text.Encoding]::ASCII)
$pool = [System.Management.Automation.Runspaces.RunspaceFactory]::CreateRunspacePool(1, 64)
$pool.Open()
try {
    while ($null -ne ($id = $reader.ReadLine())) {
        $id = $id.Trim()
        if (-not $id) { continue }
        $ps = [powershell]::Create()
        $ps.RunspacePool = $pool
        [void]$ps.AddScript({
            param($baseName, $targetPort)
            $pipeIn = $null
            $pipeOut = $null
            $tcp = $null
            try {
                $pipeIn = New-Object System.IO.Pipes.NamedPipeClientStream(
                    '.',
                    ($baseName + '-in'),
                    [System.IO.Pipes.PipeDirection]::In
                )
                $pipeIn.Connect(10000)
                $pipeOut = New-Object System.IO.Pipes.NamedPipeClientStream(
                    '.',
                    ($baseName + '-out'),
                    [System.IO.Pipes.PipeDirection]::Out
                )
                $pipeOut.Connect(10000)
                $tcp = New-Object System.Net.Sockets.TcpClient
                $tcp.Connect('127.0.0.1', $targetPort)
                $net = $tcp.GetStream()
                $t1 = $pipeIn.CopyToAsync($net)
                $t2 = $net.CopyToAsync($pipeOut)
                [void][System.Threading.Tasks.Task]::WhenAny($t1, $t2).GetAwaiter().GetResult()
            } catch {
            } finally {
                if ($tcp) { try { $tcp.Close() } catch {} }
                if ($pipeIn) { try { $pipeIn.Dispose() } catch {} }
                if ($pipeOut) { try { $pipeOut.Dispose() } catch {} }
            }
        }).AddArgument($prefix + '-' + $id).AddArgument($port)
        [void]$ps.BeginInvoke()
    }
} finally {
    $reader.Dispose()
    $ctl.Dispose()
    $pool.Close()
    $pool.Dispose()
}
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AclAccess {
    TraverseOnly,
    ReadOnly,
    ReadExecute,
    ReadWrite,
    DenyWrite,
    DenyDeleteRename,
    DenyDeleteChild,
}

impl AclAccess {
    pub fn is_deny(self) -> bool {
        matches!(self, Self::DenyWrite | Self::DenyDeleteRename | Self::DenyDeleteChild)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AclEntry {
    pub path: PathBuf,
    pub access: AclAccess,
    pub inherit: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AclPlan {
    entries: Vec<AclEntry>,
}

fn normalize_win_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    stripped.replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase()
}

fn is_system_or_protected_ancestor(candidate: &str, home_key: &str) -> bool {
    let norm = candidate.replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
    if norm.len() <= 2 || norm == home_key {
        return true;
    }
    let Some(rest) = norm.get(3..) else {
        return true;
    };
    if SYSTEM_TOP_DIRS.contains(&rest) {
        return true;
    }
    if rest.starts_with("windows\\")
        || rest.starts_with("program files\\")
        || rest.starts_with("program files (x86)\\")
        || rest.starts_with("programdata\\")
    {
        return true;
    }
    if home_key.starts_with(&format!("{norm}\\")) {
        return true;
    }
    false
}

pub fn eligible_traverse_ancestors(path: &Path, user_home: &Path) -> Vec<PathBuf> {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let trimmed = stripped.trim_end_matches(['\\', '/']);
    let home_key = normalize_win_key(user_home);
    let mut ancestors = Vec::new();
    let mut cur = trimmed;
    while let Some(pos) = cur.rfind(['\\', '/']) {
        let parent = &cur[..pos];
        if parent.is_empty() || (parent.len() == 2 && parent.ends_with(':')) {
            break;
        }
        if !is_system_or_protected_ancestor(parent, &home_key) {
            ancestors.push(PathBuf::from(parent));
        }
        cur = parent;
    }
    ancestors.reverse();
    ancestors
}

impl AclPlan {
    pub fn grant(&mut self, path: PathBuf, access: AclAccess, inherit: bool) {
        self.entries.push(AclEntry { path, access, inherit });
    }

    pub fn deny_write(&mut self, path: PathBuf, inherit: bool) {
        self.entries.push(AclEntry { path, access: AclAccess::DenyWrite, inherit });
    }

    pub fn deny_delete_rename(&mut self, path: PathBuf) {
        self.entries.push(AclEntry {
            path,
            access: AclAccess::DenyDeleteRename,
            inherit: false,
        });
    }

    pub fn deny_delete_child(&mut self, path: PathBuf) {
        self.entries.push(AclEntry {
            path,
            access: AclAccess::DenyDeleteChild,
            inherit: false,
        });
    }

    pub fn add_traverse_ancestors(&mut self, path: &Path, user_home: &Path) {
        for dir in eligible_traverse_ancestors(path, user_home) {
            self.entries.push(AclEntry {
                path: dir,
                access: AclAccess::TraverseOnly,
                inherit: false,
            });
        }
    }

    pub fn ordered_entries(&self) -> Vec<AclEntry> {
        let mut allows = BTreeSet::new();
        let mut denies = BTreeSet::new();
        for entry in &self.entries {
            if entry.access.is_deny() {
                denies.insert(entry.clone());
            } else {
                allows.insert(entry.clone());
            }
        }
        allows.into_iter().chain(denies).collect()
    }

    pub fn touched_paths_from(entries: &[AclEntry]) -> Vec<PathBuf> {
        let set: BTreeSet<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
        set.into_iter().collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AclJournal {
    pub container_name: String,
    pub sid: String,
    pub staging: PathBuf,
    pub paths: Vec<PathBuf>,
}

impl AclJournal {
    pub fn write_atomic(&self, path: &Path) -> Result<()> {
        let parent = path.parent().because(Problem::SandboxFiles)?;
        fs::create_dir_all(parent).because(Problem::SandboxFiles)?;
        let bytes = serde_json::to_vec_pretty(self).because(Problem::SandboxFiles)?;
        let mut tmp = tempfile::Builder::new()
            .prefix(".acl-")
            .tempfile_in(parent)
            .because(Problem::SandboxFiles)?;
        tmp.write_all(&bytes).because(Problem::SandboxFiles)?;
        tmp.as_file().sync_all().because(Problem::SandboxFiles)?;
        tmp.persist(path).because(Problem::SandboxFiles)?;
        Ok(())
    }

    pub fn read(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).because(Problem::SandboxFiles)?;
        serde_json::from_slice(&bytes).because(Problem::SandboxFiles)
    }
}

pub fn reject_unc_or_device(path: &Path) -> Result<()> {
    let raw = path.to_string_lossy();
    let lower = raw.to_ascii_lowercase();
    let is_unc = lower.starts_with(r"\\?\unc\")
        || lower.starts_with(r"\\.\")
        || lower.starts_with(r"//./")
        || (lower.starts_with(r"\\") && !lower.starts_with(r"\\?\"))
        || (lower.starts_with("//") && !lower.starts_with("//?/"));
    ensure!(!is_unc, Problem::BadSandboxPath { path: path.into() });
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let bytes = stripped.as_bytes();
    let has_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    ensure!(has_drive, Problem::BadSandboxPath { path: path.into() });
    ensure!(
        !raw.bytes().any(|b| b < 0x20 || b == 0x7f),
        Problem::BadSandboxPath { path: path.into() }
    );
    Ok(())
}

pub fn strip_verbatim(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\")
        && !rest.to_ascii_lowercase().starts_with("unc\\")
    {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

pub fn container_name(run_name: &str, pid: u32, seq: u64) -> String {
    let suffix = format!(".{pid}.{seq}");
    let prefix = "stardust.";
    let max_run = 64usize.saturating_sub(prefix.len() + suffix.len());
    let clean: String = run_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(max_run)
        .collect();
    format!("{prefix}{clean}{suffix}")
}

pub fn with_utf8_bom(bytes: &[u8]) -> Vec<u8> {
    if bytes.starts_with(&UTF8_BOM) {
        return bytes.to_vec();
    }
    let mut out = Vec::with_capacity(UTF8_BOM.len() + bytes.len());
    out.extend_from_slice(&UTF8_BOM);
    out.extend_from_slice(bytes);
    out
}

pub fn build_junction_reparse_buffer(target: &Path) -> Result<Vec<u8>> {
    reject_unc_or_device(target)?;
    let clean = strip_verbatim(target);
    let print_str = clean.to_string_lossy().replace('/', "\\");
    let sub_str = format!(r"\??\{print_str}");

    let sub_u16: Vec<u16> = sub_str.encode_utf16().collect();
    let print_u16: Vec<u16> = print_str.encode_utf16().collect();
    let sub_bytes = sub_u16.len().checked_mul(2).because(Problem::BadSandboxPath { path: target.into() })?;
    let print_bytes = print_u16.len().checked_mul(2).because(Problem::BadSandboxPath { path: target.into() })?;
    let path_buf_bytes = sub_bytes + 2 + print_bytes + 2;
    let reparse_data_len = 8 + path_buf_bytes;
    ensure!(reparse_data_len <= 16 * 1024, Problem::BadSandboxPath { path: target.into() });

    let mut buf = Vec::with_capacity(8 + reparse_data_len);
    buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buf.extend_from_slice(&(reparse_data_len as u16).to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&(sub_bytes as u16).to_le_bytes());
    buf.extend_from_slice(&((sub_bytes + 2) as u16).to_le_bytes());
    buf.extend_from_slice(&(print_bytes as u16).to_le_bytes());
    for unit in sub_u16 {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    for unit in print_u16 {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    Ok(buf)
}

pub fn relay_pipe_sddl(container_sid: &str) -> Result<String> {
    let valid = container_sid.starts_with("S-1-15-2-")
        && container_sid[9..].bytes().all(|b| b.is_ascii_digit() || b == b'-')
        && !container_sid.ends_with('-');
    ensure!(valid, Problem::SandboxContainer);
    Ok(format!("S:(ML;;NW;;;S-1-16-0)D:(A;;GA;;;SY)(A;;GA;;;OW)(A;;GRGW;;;{container_sid})"))
}

pub fn quote_win_arg(arg: &str) -> Result<String> {
    ensure!(!arg.bytes().any(|b| b == 0), Problem::SandboxFailed);
    if !arg.is_empty()
        && !arg.bytes().any(|b| matches!(b, b' ' | b'\t' | b'"' | b'\r' | b'\n'))
    {
        return Ok(arg.to_owned());
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            other => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(other);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    Ok(out)
}

pub fn is_batch_script(program: &Path) -> bool {
    program
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

fn validate_cmd_arg_safe(arg: &str) -> Result<()> {
    let unsafe_char = arg.bytes().any(|b| {
        matches!(
            b,
            0 | b'\r'
                | b'\n'
                | b'&'
                | b'|'
                | b'<'
                | b'>'
                | b'^'
                | b'%'
                | b'!'
                | b'('
                | b')'
                | b'"'
        )
    });
    ensure!(!unsafe_char, Problem::SandboxFailed);
    Ok(())
}

fn extract_dp0_target(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    for marker in ["%dp0%", "%~dp0", "%_prog%"] {
        if marker == "%_prog%" {
            continue;
        }
        let mut search_from = 0;
        while let Some(pos) = lower[search_from..].find(marker) {
            let start = search_from + pos + marker.len();
            let rest = &line[start..];
            let quoted = search_from + pos > 0 && line.as_bytes()[search_from + pos - 1] == b'"';
            let raw = if quoted {
                rest.split('"').next().unwrap_or("")
            } else {
                rest.split_whitespace().next().unwrap_or("")
            };
            let rel = raw.trim_start_matches(['\\', '/']);
            let lower_rel = rel.to_ascii_lowercase();
            if lower_rel.ends_with(".js")
                || lower_rel.ends_with(".mjs")
                || lower_rel.ends_with(".cjs")
                || lower_rel.ends_with(".exe")
                || lower_rel.ends_with(".ps1")
            {
                return Some(rel.to_owned());
            }
            search_from = start;
        }
    }
    None
}

fn join_relative(base: &Path, rel: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for part in rel.split(['\\', '/']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            out.pop();
        } else {
            out.push(part);
        }
    }
    out
}

pub fn resolve_cmd_shim(
    shim: &Path,
    node_candidates: &[PathBuf],
    powershell: Option<&Path>,
) -> Option<Vec<OsString>> {
    if !is_batch_script(shim) {
        return None;
    }
    let meta = fs::metadata(shim).ok()?;
    if !meta.is_file() || meta.len() > MAX_SHIM_BYTES {
        return None;
    }
    let content = fs::read_to_string(shim).ok()?;
    let base = shim.parent()?;
    for line in content.lines() {
        let Some(rel) = extract_dp0_target(line) else {
            continue;
        };
        let target = join_relative(base, &rel);
        if !target.is_file() {
            continue;
        }
        let lower = rel.to_ascii_lowercase();
        if lower.ends_with(".exe") {
            return Some(vec![target.into_os_string()]);
        }
        if lower.ends_with(".ps1") {
            let ps = powershell?;
            return Some(build_powershell_file_args(ps, &target));
        }
        let local_node = base.join("node.exe");
        let node = std::iter::once(&local_node)
            .chain(node_candidates.iter())
            .find(|p| p.is_file())?;
        return Some(vec![
            node.as_os_str().to_owned(),
            OsString::from("--preserve-symlinks"),
            OsString::from("--preserve-symlinks-main"),
            target.into_os_string(),
        ]);
    }
    None
}

pub fn build_command_line(program: &[OsString], comspec: &Path) -> Result<(PathBuf, String)> {
    let (exe, rest) = program.split_first().because(Problem::SandboxFailed)?;
    let exe_path = PathBuf::from(exe);
    let mut parts = Vec::with_capacity(program.len() + 3);
    let batch = is_batch_script(&exe_path);
    let app = if batch {
        let exe_text = exe_path.to_str().because(Problem::SandboxFailed)?;
        validate_cmd_arg_safe(exe_text)?;
        parts.push(quote_win_arg(&comspec.to_string_lossy())?);
        parts.push("/d".into());
        parts.push("/c".into());
        parts.push(quote_win_arg(exe_text)?);
        comspec.to_path_buf()
    } else {
        parts.push(quote_win_arg(&exe_path.to_string_lossy())?);
        exe_path
    };
    for arg in rest {
        let text = arg.to_str().because(Problem::SandboxFailed)?;
        if batch {
            validate_cmd_arg_safe(text)?;
        }
        parts.push(quote_win_arg(text)?);
    }
    Ok((app, parts.join(" ")))
}

pub fn build_powershell_file_args(powershell: &Path, script: &Path) -> Vec<OsString> {
    vec![
        powershell.as_os_str().to_owned(),
        OsString::from("-NoProfile"),
        OsString::from("-NonInteractive"),
        OsString::from("-ExecutionPolicy"),
        OsString::from("Bypass"),
        OsString::from("-File"),
        script.as_os_str().to_owned(),
    ]
}

pub fn build_env_block(env: &BTreeMap<String, OsString>) -> Result<Vec<u16>> {
    let mut pairs: Vec<(&str, String)> = Vec::with_capacity(env.len());
    for (k, v) in env {
        let val = v.to_str().because(Problem::SandboxFailed)?;
        ensure!(!k.contains('\0') && !k.contains('=') && !val.contains('\0'), Problem::SandboxFailed);
        pairs.push((k.as_str(), val.to_owned()));
    }
    pairs.sort_by_key(|(a, _)| a.to_ascii_uppercase());
    let mut wide = Vec::new();
    for (k, v) in pairs {
        wide.extend(k.encode_utf16());
        wide.push(b'=' as u16);
        wide.extend(v.encode_utf16());
        wide.push(0);
    }
    wide.push(0);
    Ok(wide)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unc_wsl_and_device_paths_and_accepts_local_drives() {
        for bad in [
            r"\\server\share\repo",
            r"\\?\UNC\server\share\repo",
            r"\\wsl$\Ubuntu\home\ada\repo",
            r"\\wsl.localhost\Ubuntu\home\ada\repo",
            r"\\.\pipe\docker_engine",
            r"relative\path",
            r"/unix/path",
        ] {
            assert!(reject_unc_or_device(Path::new(bad)).is_err(), "{bad}");
        }
        for good in [r"C:\Users\ada\repo", r"\\?\C:\Users\ada\repo", r"D:\work\wt"] {
            assert!(reject_unc_or_device(Path::new(good)).is_ok(), "{good}");
        }
        assert_eq!(strip_verbatim(Path::new(r"\\?\C:\Users\ada")), PathBuf::from(r"C:\Users\ada"));
        assert_eq!(strip_verbatim(Path::new(r"\\?\UNC\s\p")), PathBuf::from(r"\\?\UNC\s\p"));
    }

    #[test]
    fn traverse_ancestors_never_touches_users_profile_or_system_folders() {
        let home = Path::new(r"C:\Users\ada");
        let under_home = eligible_traverse_ancestors(
            Path::new(r"C:\Users\ada\AppData\Local\stardust-sandbox\run-1"),
            home,
        );
        assert!(!under_home.contains(&PathBuf::from(r"C:\Users")));
        assert!(!under_home.contains(&PathBuf::from(r"C:\Users\ada")));
        assert_eq!(
            under_home,
            [
                PathBuf::from(r"C:\Users\ada\AppData"),
                PathBuf::from(r"C:\Users\ada\AppData\Local"),
                PathBuf::from(r"C:\Users\ada\AppData\Local\stardust-sandbox"),
            ]
        );

        let prog = eligible_traverse_ancestors(Path::new(r"C:\Program Files\Git\cmd"), home);
        assert!(prog.is_empty(), "{prog:?}");

        let win = eligible_traverse_ancestors(Path::new(r"C:\Windows\System32"), home);
        assert!(win.is_empty(), "{win:?}");

        let data_drive = eligible_traverse_ancestors(Path::new(r"D:\work\proj\wt"), home);
        assert_eq!(data_drive, [PathBuf::from(r"D:\work"), PathBuf::from(r"D:\work\proj")]);
    }

    #[test]
    fn acl_plan_orders_allows_before_all_denies_and_journals_atomically() {
        let home = Path::new(r"C:\Users\ada");
        let mut plan = AclPlan::default();
        plan.add_traverse_ancestors(Path::new(r"D:\work\wt"), home);
        plan.deny_write(PathBuf::from(r"D:\work\wt\.git\config"), false);
        plan.deny_delete_rename(PathBuf::from(r"D:\work\wt\.git"));
        plan.deny_delete_child(PathBuf::from(r"D:\work\wt"));
        plan.grant(PathBuf::from(r"D:\work\wt"), AclAccess::ReadWrite, true);
        plan.grant(PathBuf::from(r"D:\tools\bin"), AclAccess::ReadExecute, true);
        plan.grant(PathBuf::from(r"D:\repo\objects"), AclAccess::ReadOnly, true);

        let ordered = plan.ordered_entries();
        let first_deny = ordered.iter().position(|e| e.access.is_deny()).unwrap();
        assert!(ordered[..first_deny].iter().all(|e| !e.access.is_deny()));
        assert!(ordered[first_deny..].iter().all(|e| e.access.is_deny()));
        assert!(ordered.iter().any(|e| e.access == AclAccess::DenyDeleteRename && !e.inherit));
        assert!(ordered.iter().any(|e| e.access == AclAccess::DenyDeleteChild && !e.inherit));

        let dir = tempfile::tempdir().unwrap();
        let journal_path = dir.path().join("acl-run.json");
        let journal = AclJournal {
            container_name: container_name("test-run", 1234, 7),
            sid: "S-1-15-2-1-2-3-4-5-6-7".into(),
            staging: dir.path().join("staging"),
            paths: AclPlan::touched_paths_from(&ordered),
        };
        assert!(journal.container_name.len() <= 64);
        journal.write_atomic(&journal_path).unwrap();
        let loaded = AclJournal::read(&journal_path).unwrap();
        assert_eq!(loaded, journal);
    }

    #[test]
    fn windows_command_line_allows_newlines_for_exe_and_rejects_unsafe_cmd_args() {
        assert_eq!(quote_win_arg("plain").unwrap(), "plain");
        assert_eq!(quote_win_arg("").unwrap(), r#""""#);
        assert_eq!(quote_win_arg("a b").unwrap(), r#""a b""#);
        assert_eq!(quote_win_arg("line1\nline2").unwrap(), "\"line1\nline2\"");
        assert_eq!(quote_win_arg("a&b%c").unwrap(), "a&b%c");
        assert!(quote_win_arg("bad\0nul").is_err());

        let comspec = Path::new(r"C:\Windows\System32\cmd.exe");
        let (app, line) = build_command_line(
            &[OsString::from(r"C:\tools\claude.exe"), OsString::from("hello\nworld & %PATH%")],
            comspec,
        )
        .unwrap();
        assert_eq!(app, PathBuf::from(r"C:\tools\claude.exe"));
        assert!(line.contains("hello\nworld & %PATH%"));

        assert!(build_command_line(
            &[OsString::from(r"C:\tools\shim.cmd"), OsString::from("a&calc")],
            comspec,
        )
        .is_err());
        assert!(build_command_line(
            &[OsString::from(r"C:\tools\shim.cmd"), OsString::from("line1\nline2")],
            comspec,
        )
        .is_err());
        assert!(build_command_line(
            &[OsString::from(r"C:\tools\shim.cmd"), OsString::from("--version")],
            comspec,
        )
        .is_ok());
    }

    #[test]
    fn resolves_npm_cmd_shims_to_node_js_or_real_exe() {
        let dir = tempfile::tempdir().unwrap();
        let npm = dir.path().join("npm");
        let cli = npm.join("node_modules/@anthropic-ai/claude-code/cli.js");
        fs::create_dir_all(cli.parent().unwrap()).unwrap();
        fs::write(&cli, "console.log('hi')").unwrap();
        let node = dir.path().join("nodejs/node.exe");
        fs::create_dir_all(node.parent().unwrap()).unwrap();
        fs::write(&node, "MZ").unwrap();

        let shim = npm.join("claude.cmd");
        fs::write(
            &shim,
            "@ECHO off\r\nSETLOCAL\r\n\"%_prog%\" \"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\cli.js\" %*\r\n",
        )
        .unwrap();
        let resolved = resolve_cmd_shim(&shim, std::slice::from_ref(&node), None).unwrap();
        assert_eq!(
            resolved,
            [
                node.into_os_string(),
                OsString::from("--preserve-symlinks"),
                OsString::from("--preserve-symlinks-main"),
                cli.into_os_string(),
            ]
        );

        let bin = npm.join("bin/tool.exe");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::write(&bin, "MZ").unwrap();
        let exe_shim = npm.join("tool.cmd");
        fs::write(&exe_shim, "@ECHO off\r\n\"%~dp0\\bin\\tool.exe\" %*\r\n").unwrap();
        let resolved_exe = resolve_cmd_shim(&exe_shim, &[], None).unwrap();
        assert_eq!(resolved_exe, [bin.into_os_string()]);

        let ps_script = npm.join("agent.ps1");
        fs::write(&ps_script, "Write-Output ok").unwrap();
        let ps_shim = npm.join("agent.cmd");
        fs::write(&ps_shim, "@ECHO off\r\npowershell -File \"%~dp0\\agent.ps1\" %*\r\n").unwrap();
        let ps_exe = Path::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
        let resolved_ps = resolve_cmd_shim(&ps_shim, &[], Some(ps_exe)).unwrap();
        assert_eq!(resolved_ps.first().unwrap(), ps_exe.as_os_str());
        assert_eq!(resolved_ps.last().unwrap(), ps_script.as_os_str());
    }

    #[test]
    fn builds_valid_junction_reparse_buffer_and_bom_and_sddl() {
        let buf = build_junction_reparse_buffer(Path::new(r"C:\work\a & b %1")).unwrap();
        assert_eq!(u32::from_le_bytes(buf[0..4].try_into().unwrap()), IO_REPARSE_TAG_MOUNT_POINT);
        let data_len = u16::from_le_bytes(buf[4..6].try_into().unwrap()) as usize;
        assert_eq!(buf.len(), 8 + data_len);
        let sub_off = u16::from_le_bytes(buf[8..10].try_into().unwrap()) as usize;
        let sub_len = u16::from_le_bytes(buf[10..12].try_into().unwrap()) as usize;
        let print_off = u16::from_le_bytes(buf[12..14].try_into().unwrap()) as usize;
        let print_len = u16::from_le_bytes(buf[14..16].try_into().unwrap()) as usize;
        assert_eq!(sub_off, 0);
        assert_eq!(print_off, sub_len + 2);
        let sub_u16: Vec<u16> = buf[16..16 + sub_len]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let print_u16: Vec<u16> = buf[16 + print_off..16 + print_off + print_len]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        assert_eq!(String::from_utf16(&sub_u16).unwrap(), r"\??\C:\work\a & b %1");
        assert_eq!(String::from_utf16(&print_u16).unwrap(), r"C:\work\a & b %1");
        assert!(build_junction_reparse_buffer(Path::new(r"\\server\share")).is_err());

        let bom = with_utf8_bom("áéíóú".as_bytes());
        assert_eq!(&bom[..3], &UTF8_BOM);
        assert_eq!(with_utf8_bom(&bom), bom);

        let sddl = relay_pipe_sddl("S-1-15-2-1-2-3-4-5-6-7").unwrap();
        assert!(sddl.contains("S-1-16-0"));
        assert!(sddl.contains("(A;;GRGW;;;S-1-15-2-1-2-3-4-5-6-7)"));
        assert!(relay_pipe_sddl("S-1-1-0").is_err());
        assert!(relay_pipe_sddl("S-1-15-2-1)(A;;GA;;;WD)").is_err());
    }

    #[test]
    fn env_block_is_case_insensitively_sorted_and_double_null_terminated() {
        let mut env = BTreeMap::new();
        env.insert("temp".into(), OsString::from(r"C:\tmp"));
        env.insert("ALPHA".into(), OsString::from("1"));
        env.insert("Path".into(), OsString::from(r"C:\Windows"));
        let block = build_env_block(&env).unwrap();
        assert!(block.ends_with(&[0, 0]));
        let decoded = String::from_utf16(&block[..block.len() - 2]).unwrap();
        let entries: Vec<&str> = decoded.split('\0').collect();
        assert_eq!(entries, ["ALPHA=1", r"Path=C:\Windows", r"temp=C:\tmp"]);
    }

    #[test]
    fn container_name_fits_windows_moniker_limit() {
        let long = "a".repeat(150);
        let name = container_name(&long, 99999, 123456);
        assert!(name.len() <= 64, "len={}", name.len());
        assert!(name.starts_with("stardust."));
    }
}
